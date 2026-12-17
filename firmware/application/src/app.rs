//! User application task demonstrating independent execution alongside the
//! pluggable OTA middleware service.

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
