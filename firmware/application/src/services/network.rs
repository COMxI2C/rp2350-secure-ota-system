//! ============================================================================
//! File:        firmware/application/src/services/network.rs
//! Module:      rp2350_ota_application::services::network
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.2.0
//! Description: Transport-independent Wi-Fi Network Manager service owning
//!              CYW43439 association, DHCPv4 acquisition, link supervision, and
//!              reconnection while exposing shared `embassy_net::Stack`.
//! Notes:       Zero OTA/GitHub/update logic inside this service (ARCH-ADR-03).
//!              Never logs Wi-Fi passphrases.
//! ============================================================================

use cyw43::{JoinAuth, JoinOptions};
use defmt::{debug, info, warn};
use embassy_executor::Spawner;
use embassy_net::{Ipv4Address, Stack};
use embassy_rp::peripherals::{PIO0, TRNG};
use embassy_rp::{bind_interrupts, pio, trng};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::{Receiver, Watch};
use embassy_time::{Duration, Timer, with_timeout};
use platform_rp2350::drivers::wifi::{
    Pico2WCyw43Runner, Pico2WNetRunner, WifiPeripherals, init_pico2w_net_stack, init_pico2w_radio,
};

use crate::services::build_config as wifi_creds;
use crate::services::console::ConsoleHandle;

bind_interrupts!(struct WifiIrqs {
    PIO0_IRQ_0 => pio::InterruptHandler<PIO0>;
    TRNG_IRQ => trng::InterruptHandler<TRNG>;
});

const NETWORK_WATCH_RECEIVERS: usize = 4;
const RECONNECT_BACKOFF_MS: u64 = 3_000;
const DHCP_ACQUIRE_TIMEOUT_SECS: u64 = 12;

/// Observable connectivity lifecycle exposed by [`NetworkService`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum NetworkStatus {
    Unconfigured,
    Initializing,
    Associating,
    AcquiringDhcp,
    Connected([u8; 4]),
    Reconnecting,
}

static NETWORK_STATUS: Watch<CriticalSectionRawMutex, NetworkStatus, NETWORK_WATCH_RECEIVERS> =
    Watch::new();

/// Cloneable handle consumed by application tasks and higher-level services
/// (including telemetry or OTA transport) without touching wireless hardware.
#[derive(Clone, Copy)]
pub struct NetworkHandle {
    stack: Stack<'static>,
    #[cfg_attr(not(feature = "ota"), allow(dead_code))]
    tls_seed: [u8; 32],
}

impl NetworkHandle {
    /// Returns the shared `embassy-net` network stack handle.
    pub fn stack(&self) -> Stack<'static> {
        self.stack
    }

    /// Returns the 256-bit hardware TRNG root seed for deriving TLS session RNGs.
    #[cfg_attr(not(feature = "ota"), allow(dead_code))]
    pub fn tls_seed(&self) -> [u8; 32] {
        self.tls_seed
    }

    /// Returns the most recent published connectivity state.
    pub fn status(&self) -> NetworkStatus {
        NETWORK_STATUS.try_get().unwrap_or(NetworkStatus::Initializing)
    }

    /// Creates an async watcher receiver for reactive service monitoring.
    pub fn watch(
        &self,
    ) -> Option<Receiver<'static, CriticalSectionRawMutex, NetworkStatus, NETWORK_WATCH_RECEIVERS>>
    {
        NETWORK_STATUS.receiver()
    }

    /// Suspends until Wi-Fi + DHCPv4 reach [`NetworkStatus::Connected`] and
    /// returns the shared `embassy_net::Stack` alongside the assigned IPv4.
    pub async fn wait_ready(&self) -> (Stack<'static>, [u8; 4]) {
        if let NetworkStatus::Connected(ip) = self.status() {
            return (self.stack, ip);
        }
        if let Some(mut rx) = NETWORK_STATUS.receiver() {
            loop {
                if let NetworkStatus::Connected(ip) = rx.changed().await {
                    return (self.stack, ip);
                }
            }
        }
        // Fallback polling path ensures callers never panic if `NETWORK_WATCH_RECEIVERS`
        // slots are saturated by additional upper-layer consumer tasks.
        loop {
            if let NetworkStatus::Connected(ip) = self.status() {
                return (self.stack, ip);
            }
            Timer::after_millis(100).await;
        }
    }
}

/// Independent system Network Manager service (`5A`).
pub struct NetworkService;

impl NetworkService {
    /// Initializes Pico 2 W Wi-Fi once, spawns background CYW43 + TCP/IP +
    /// association supervision tasks, and returns a shareable [`NetworkHandle`].
    pub async fn start(
        spawner: Spawner,
        hw: WifiPeripherals,
        console: ConsoleHandle,
    ) -> NetworkHandle {
        NETWORK_STATUS.sender().send(NetworkStatus::Initializing);
        info!("Initializing Pico 2 W CYW43439 wireless hardware");

        let radio = init_pico2w_radio(hw, WifiIrqs).await;
        let mut control = radio.control;
        spawner.must_spawn(cyw43_driver_task(radio.cyw43_runner));
        control.init(radio.clm_firmware).await;
        control
            .set_power_management(cyw43::PowerManagementMode::None)
            .await;

        let (stack, net_runner, tls_seed) =
            init_pico2w_net_stack(radio.net_device, radio.trng, WifiIrqs);
        spawner.must_spawn(net_stack_task(net_runner));
        spawner.must_spawn(network_manager_task(control, stack, console));

        NetworkHandle { stack, tls_seed }
    }
}

#[embassy_executor::task]
async fn cyw43_driver_task(runner: Pico2WCyw43Runner) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn net_stack_task(mut runner: Pico2WNetRunner) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn network_manager_task(
    mut control: cyw43::Control<'static>,
    stack: Stack<'static>,
    console: ConsoleHandle,
) {
    let status_tx = NETWORK_STATUS.sender();

    if !is_wifi_provisioned(wifi_creds::WIFI_CONFIGURED, wifi_creds::WIFI_SSID) {
        warn!("Wi-Fi credentials not configured (.env.wifi); NetworkService idle");
        status_tx.send(NetworkStatus::Unconfigured);
        console
            .log_line(format_args!(
                "[net] Wi-Fi unconfigured (copy .env.wifi.example -> .env.wifi); idle"
            ))
            .await;
        return;
    }

    loop {
        status_tx.send(NetworkStatus::Associating);
        info!("Associating Wi-Fi SSID={=str}", wifi_creds::WIFI_SSID);
        console
            .log_line(format_args!(
                "[net] Associating Wi-Fi SSID={}...",
                wifi_creds::WIFI_SSID
            ))
            .await;

        let join_res = if is_open_network(wifi_creds::WIFI_PASS) {
            control.join(wifi_creds::WIFI_SSID, JoinOptions::new_open()).await
        } else {
            let mut opts = JoinOptions::new(wifi_creds::WIFI_PASS.as_bytes());
            opts.auth = JoinAuth::Wpa2;
            control.join(wifi_creds::WIFI_SSID, opts).await
        };

        if let Err(err) = join_res {
            warn!("Wi-Fi join failed (status={}); retrying", err.status);
            status_tx.send(NetworkStatus::Reconnecting);
            console
                .log_line(format_args!(
                    "[net] Wi-Fi join failed (status={}); retrying in {} ms",
                    err.status, RECONNECT_BACKOFF_MS
                ))
                .await;
            Timer::after_millis(RECONNECT_BACKOFF_MS).await;
            continue;
        }

        status_tx.send(NetworkStatus::AcquiringDhcp);
        debug!("Wi-Fi associated; waiting for DHCPv4 configuration");
        if with_timeout(
            Duration::from_secs(DHCP_ACQUIRE_TIMEOUT_SECS),
            stack.wait_config_up(),
        )
        .await
        .is_err()
        {
            warn!("DHCPv4 timed out (possible 4-way handshake drop); re-associating");
            status_tx.send(NetworkStatus::Reconnecting);
            console
                .log_line(format_args!(
                    "[net] DHCPv4 timeout; leaving AP and retrying in {} ms",
                    RECONNECT_BACKOFF_MS
                ))
                .await;
            control.leave().await;
            Timer::after_millis(RECONNECT_BACKOFF_MS).await;
            continue;
        }

        if let Some(cfg) = stack.config_v4() {
            let addr: Ipv4Address = cfg.address.address();
            let ip = addr.octets();
            status_tx.send(NetworkStatus::Connected(ip));
            info!(
                "Network UP (DHCPv4 ip={=u8}.{=u8}.{=u8}.{=u8})",
                ip[0], ip[1], ip[2], ip[3]
            );
            console
                .log_line(format_args!(
                    "[net] Wi-Fi CONNECTED ip={}.{}.{}.{}",
                    ip[0], ip[1], ip[2], ip[3]
                ))
                .await;
        }

        stack.wait_config_down().await;
        warn!("Network link or DHCP configuration lost; reconnecting");
        status_tx.send(NetworkStatus::Reconnecting);
        console
            .log_line(format_args!("[net] Network connection lost; reconnecting"))
            .await;
        Timer::after_millis(RECONNECT_BACKOFF_MS).await;
    }
}

#[inline]
fn is_wifi_provisioned(configured: bool, ssid: &str) -> bool {
    configured && !ssid.trim().is_empty()
}

#[inline]
fn is_open_network(pass: &str) -> bool {
    pass.is_empty()
}
