//! Main application behavior for the RP2350 firmware.

use defmt::{debug, info, trace};
use embassy_rp::gpio::Output;
use embassy_time::Timer;

use platform_rp2350::drivers::sha256::Sha256;

/// Runs the firmware application.
///
/// Receives the initialized status LED and manages the SHA-256
/// hardware accelerator through the RP2350 platform crate.
pub async fn run(mut led: Output<'static>) {
    let mut sha256 = Sha256::new();
    let mut cycle: u32 = 0;

    info!("Application loop started");

    loop {
        let message = b"abc";

        debug!("Cycle {=u32}: computing SHA-256 digest ({=usize} bytes)", cycle, message.len());

        let mut hasher = sha256.start();
        hasher.update(message);
        let digest = hasher.finalize();

        info!(
            "SHA-256 [cycle={=u32}]: {:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            cycle,
            digest[0], digest[1], digest[2], digest[3],
            digest[4], digest[5], digest[6], digest[7]
        );

        led.toggle();
        trace!("Status LED toggled; sleeping 100ms");
        cycle = cycle.wrapping_add(1);
        Timer::after_millis(100).await;
    }
}
