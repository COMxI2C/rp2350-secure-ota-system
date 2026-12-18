//! ============================================================================
//! File:        firmware/application/src/app.rs
//! Module:      rp2350_ota_application::app
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.4.0
//! Description: Upper-layer product workload entry point (`start`), decoupled
//!              from bootloader, flash layout, and OTA implementation details.
//!              Runs status LED on `PIN_6` and optionally observes shared
//!              network connectivity when `feature = "wifi"` is enabled.
//! Notes:       Replace or extend `start(...)` and `ProductResources` in `bsp.rs`
//!              to implement your end product (sensors, actuators, state machines).
//! ============================================================================

use defmt::{info, trace};
use embassy_executor::Spawner;
use embassy_rp::gpio::Output;
use embassy_time::Timer;

use crate::bsp::ProductResources;
use crate::services::SystemServices;
use crate::services::console::ConsoleHandle;
#[cfg(feature = "wifi")]
use crate::services::network::{NetworkHandle, NetworkStatus};

/// LED toggle half-period in milliseconds (`100 ms` = 5 Hz v1 baseline, `1000 ms` = 0.5 Hz for `demo-v2`).
#[cfg(not(feature = "demo-v2"))]
pub const BLINK_PERIOD_MS: u64 = 100;
#[cfg(feature = "demo-v2")]
pub const BLINK_PERIOD_MS: u64 = 1000;

/// Human-readable application workload variant identifier.
#[cfg(not(feature = "demo-v2"))]
pub const APP_VARIANT: &str = "v1";
#[cfg(feature = "demo-v2")]
pub const APP_VARIANT: &str = "v2";

/// Product logic entry point invoked by the Composition Root (`main.rs`).
pub fn start(spawner: Spawner, product: ProductResources, services: SystemServices) {
    spawner.must_spawn(blinky_task(product.status_led, services.console));

    #[cfg(feature = "wifi")]
    spawner.must_spawn(network_observer_task(services.network, services.console));

    #[cfg(feature = "ota")]
    let _ = services.ota;
}

/// Runs the user application workload (status LED blinking on `PIN_6`).
#[embassy_executor::task]
async fn blinky_task(mut led: Output<'static>, console: ConsoleHandle) {
    info!(
        "User application task started (variant={=str}, PIN_6 @ {=u64}ms)",
        APP_VARIANT, BLINK_PERIOD_MS
    );
    console
        .log_line(format_args!(
            "[user-app] Workload started ({APP_VARIANT}, PIN_6 @ {BLINK_PERIOD_MS}ms)"
        ))
        .await;

    loop {
        led.toggle();
        trace!("User LED toggled; sleeping {=u64}ms", BLINK_PERIOD_MS);
        Timer::after_millis(BLINK_PERIOD_MS).await;
    }
}

/// Demonstrates upper-layer user code consuming shared `NetworkService` status
/// without owning wireless hardware or interfering with `OtaService`.
#[cfg(feature = "wifi")]
#[embassy_executor::task]
async fn network_observer_task(network: NetworkHandle, console: ConsoleHandle) {
    if let Some(mut rx) = network.watch() {
        loop {
            match rx.changed().await {
                NetworkStatus::Connected(ip) => {
                    let link_up = network.stack().is_link_up();
                    info!(
                        "Application layer observed network UP (ip={=u8}.{=u8}.{=u8}.{=u8}, link_up={=bool})",
                        ip[0], ip[1], ip[2], ip[3], link_up
                    );
                    console
                        .log_line(format_args!(
                            "[user-app] Shared network ready (ip={}.{}.{}.{}, link_up={link_up})",
                            ip[0], ip[1], ip[2], ip[3]
                        ))
                        .await;
                }
                NetworkStatus::Unconfigured => {
                    info!("Application observer: Wi-Fi unconfigured; user workload remains active");
                    return;
                }
                other => {
                    trace!("Network status transition: {}", other);
                }
            }
        }
    } else {
        let (stack, ip) = network.wait_ready().await;
        info!(
            "Application layer observed network UP (ip={=u8}.{=u8}.{=u8}.{=u8}, link_up={=bool})",
            ip[0], ip[1], ip[2], ip[3], stack.is_link_up()
        );
    }
}
