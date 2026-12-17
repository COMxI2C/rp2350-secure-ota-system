//! ============================================================================
//! File:        firmware/application/src/app.rs
//! Module:      rp2350_ota_application::app
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Reference user application task (100 ms status LED on PIN_6)
//!              isolated from OTA update logic.
//! Notes:       Demonstrates non-blocking coexistence with `ota_service_task`.
//! ============================================================================

use defmt::{info, trace};
use embassy_rp::gpio::Output;
use embassy_time::Timer;

/// Runs the user application workload (status LED blinking at 100 ms cadence).
#[embassy_executor::task]
pub async fn blinky_task(mut led: Output<'static>) {
    info!("User application task started (PIN_6 @ 100ms)");

    loop {
        led.toggle();
        trace!("User LED toggled; sleeping 100ms");
        Timer::after_millis(1000).await;
    }
}
