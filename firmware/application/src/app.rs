//! ============================================================================
//! File:        firmware/application/src/app.rs
//! Module:      rp2350_ota_application::app
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.3.1
//! Description: Upper-layer user workload consuming system service handles
//!              (`NetworkHandle`, `ConsoleHandle`) while running status LED on
//!              `PIN_6` (`100 ms` v1 baseline vs `1000 ms` / 0.5 Hz v2 demo).
//! Notes:       Zero direct peripheral register or CYW43/Flash coupling here.
//! ============================================================================

use defmt::{info, trace};
use embassy_rp::gpio::Output;
use embassy_time::Timer;

use crate::services::console::ConsoleHandle;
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

/// Runs the user application workload (status LED blinking on `PIN_6`).
#[embassy_executor::task]
pub async fn blinky_task(mut led: Output<'static>) {
    info!(
        "User application task started (variant={=str}, PIN_6 @ {=u64}ms)",
        APP_VARIANT, BLINK_PERIOD_MS
    );

    loop {
        led.toggle();
        trace!("User LED toggled; sleeping {=u64}ms", BLINK_PERIOD_MS);
        Timer::after_millis(BLINK_PERIOD_MS).await;
    }
}

/// Demonstrates upper-layer user code consuming shared `NetworkService` status
/// without owning wireless hardware or interfering with `OtaService`.
#[embassy_executor::task]
pub async fn network_observer_task(network: NetworkHandle, console: ConsoleHandle) {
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
