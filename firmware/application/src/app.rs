//! ============================================================================
//! File:        firmware/application/src/app.rs
//! Module:      rp2350_ota_application::app
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.3.0
//! Description: Reference user application task (status LED on PIN_6) isolated
//!              from OTA update logic, with distinct cadence for v1 vs v2 OTA
//!              visual verification (`100 ms` default vs `500 ms` with `demo-v2`).
//! Notes:       Demonstrates non-blocking coexistence with `ota_service_task`.
//! ============================================================================

use defmt::{info, trace};
use embassy_rp::gpio::Output;
use embassy_time::Timer;

/// LED toggle half-period in milliseconds (`100 ms` for v1 baseline, `500 ms` for `demo-v2`).
#[cfg(not(feature = "demo-v2"))]
pub const BLINK_PERIOD_MS: u64 = 100;
#[cfg(feature = "demo-v2")]
pub const BLINK_PERIOD_MS: u64 = 500;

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
