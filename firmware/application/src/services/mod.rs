//! ============================================================================
//! File:        firmware/application/src/services/mod.rs
//! Module:      rp2350_ota_application::services
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.2.0
//! Description: Optional pluggable system services registry (`console`,
//!              `network` under `wifi`, and `ota` + `ota_source` under `ota`)
//!              consumed by upper-layer application tasks via lightweight handles.
//! Notes:       Each service is cleanly gated behind Cargo features so a minimal
//!              product builds without Wi-Fi, TLS, heap allocation, or OTA.
//! ============================================================================

pub mod console;
#[cfg(feature = "ota")]
pub mod github_source;
#[cfg(feature = "wifi")]
pub mod network;
#[cfg(feature = "ota")]
pub mod ota;
#[cfg(feature = "ota")]
pub mod ota_source;

#[cfg(feature = "wifi")]
pub(crate) mod build_config {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/wifi_config.rs"));
}

#[cfg(feature = "ota")]
pub(crate) mod pubkey_config {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/pubkey.rs"));
}

#[cfg(any(feature = "slot-a", feature = "slot-b"))]
use defmt::error;
use embassy_executor::Spawner;
#[cfg(any(feature = "slot-a", feature = "slot-b"))]
use platform_rp2350::drivers::sha256::Sha256;

#[cfg(any(feature = "slot-a", feature = "slot-b"))]
use crate::boot_health::{ActiveSlotContext, evaluate_local_boot_health};
use crate::bsp::PlatformResources;
#[cfg(feature = "wifi")]
use platform_rp2350::drivers::wifi::WifiPeripherals;
#[cfg(feature = "ota")]
use crate::services::github_source::GitHubReleasesSource;
#[cfg(feature = "wifi")]
use crate::services::network::{NetworkHandle, NetworkService};
#[cfg(feature = "ota")]
use crate::services::ota::{OtaHandle, OtaService};

use self::console::ConsoleHandle;

/// Grouped handles to enabled system services delivered to the product layer (`app`).
#[derive(Clone, Copy)]
pub struct SystemServices {
    pub console: ConsoleHandle,
    #[cfg(feature = "wifi")]
    pub network: NetworkHandle,
    #[cfg(feature = "ota")]
    pub ota: Option<OtaHandle>,
}

/// Initializes local boot health (`ADR-005` in A/B slot builds: confirms `TRIAL`
/// prior to starting Wi-Fi), then spawns only the system services enabled by Cargo
/// features (`console` always; `network` on `wifi`; `ota` on `ota`).
pub async fn start_system_services(
    #[cfg_attr(not(feature = "wifi"), allow(unused_variables))] spawner: Spawner,
    platform: PlatformResources,
    #[cfg(feature = "wifi")] wifi: WifiPeripherals,
) -> SystemServices {

    let console = ConsoleHandle::init(platform.uart_console).await;

    #[cfg(any(feature = "slot-a", feature = "slot-b"))]
    let mut flash = platform.flash;
    #[cfg(any(feature = "slot-a", feature = "slot-b"))]
    let mut sys = platform.sys;

    #[cfg(any(feature = "slot-a", feature = "slot-b"))]
    let (sha256, active_context): (Option<_>, Option<ActiveSlotContext>) =
        match Sha256::take().and_then(Sha256::enable) {
            Ok(mut crypto) => {
                let ctx = evaluate_local_boot_health(&mut flash, &mut crypto, &mut sys, &console)
                    .await;
                (Some(crypto), ctx)
            }
            Err(err) => {
                error!(
                    "Failed to initialize SHA-256 for local boot health ({}); withholding TRIAL confirm",
                    err
                );
                console
                    .log_line(format_args!(
                        "[app] Boot health/OTA disabled (SHA-256 init error: {err:?})"
                    ))
                    .await;
                (None, None)
            }
        };

    #[cfg(all(any(feature = "slot-a", feature = "slot-b"), not(feature = "ota")))]
    let _ = (sha256, active_context, flash, sys);

    #[cfg(feature = "wifi")]
    let network = NetworkService::start(spawner, wifi, console).await;

    #[cfg(feature = "ota")]
    let ota = sha256.map(|sha| {
        // Default OTA front-door source: GitHub Releases (or HTTP dev server via OTA_MANIFEST_URL).
        // Replace this instantiation to switch to MQTT, UART, USB, or a private REST API.
        let source = GitHubReleasesSource::new(network, console, build_config::OTA_MANIFEST_URL);
        OtaService::start(spawner, sha, flash, sys, source, console, active_context)
    });

    SystemServices {
        console,
        #[cfg(feature = "wifi")]
        network,
        #[cfg(feature = "ota")]
        ota,
    }
}
