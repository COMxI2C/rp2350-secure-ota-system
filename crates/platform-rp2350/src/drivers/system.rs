//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/system.rs
//! Module:      platform_rp2350::drivers::system
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: RP2350 hardware `SystemControlPort` implementation wrapping
//!              `WATCHDOG`, `POWMAN.CHIP_RESET`, and physical recovery GPIO `PIN_15`.
//! Notes:       Enforces RP2350 24-bit watchdog ceiling (`16_777 ms`) without
//!              panicking and leaves `PIN_15` active-low with internal pull-up.
//! ============================================================================

use boot_contracts::SystemError;
use defmt::{debug, info};
use embassy_rp::Peri;
use embassy_rp::gpio::{Input, Pull};
use embassy_rp::pac;
use embassy_rp::peripherals::{PIN_15, WATCHDOG};
use embassy_rp::watchdog::{ResetReason as HalWatchdogReason, Watchdog};
use embassy_time::Duration;
use system_ports::{ResetReason, SystemControlPort};

/// RP2350 hardware watchdog maximum countdown (`0xFFFFFF` us = 16,777,215 us).
pub const MAX_RP2350_WATCHDOG_MS: u32 = 16_777;

/// RP2350 implementation of [`SystemControlPort`].
pub struct Rp2350SystemControl<'d> {
    watchdog: Watchdog,
    recovery_pin: Input<'d>,
    boot_reset_reason: ResetReason,
    watchdog_armed: bool,
    pause_on_debug: bool,
}

impl<'d> Rp2350SystemControl<'d> {
    /// Captures the boot reset cause and claims exclusive ownership of
    /// `WATCHDOG` and hardware recovery pin `PIN_15` (active-low, internal pull-up).
    pub fn new(watchdog_peri: Peri<'static, WATCHDOG>, recovery_pin_peri: Peri<'d, PIN_15>) -> Self {
        let watchdog = Watchdog::new(watchdog_peri);
        let recovery_pin = Input::new(recovery_pin_peri, Pull::Up);

        // Allow internal pull-up on PIN_15 a short settling window before sampling.
        for _ in 0..64 {
            cortex_m::asm::nop();
        }

        let boot_reset_reason = read_rp2350_reset_reason(&watchdog);
        debug!(
            "Rp2350SystemControl initialized (reason={}, recovery_low={=bool})",
            boot_reset_reason,
            recovery_pin.is_low()
        );

        Self {
            watchdog,
            recovery_pin,
            boot_reset_reason,
            watchdog_armed: false,
            pause_on_debug: true,
        }
    }

    /// Configures whether an attached SWD debugger pauses the armed watchdog.
    pub fn set_pause_on_debug(&mut self, pause: bool) {
        self.pause_on_debug = pause;
        self.watchdog.pause_on_debug(pause);
    }

    /// Consumes this controller after boot policy evaluation so downstream boot
    /// handoff or application tasks regain free peripherals when needed.
    ///
    /// Leaving an armed watchdog running across jump intentionally preserves
    /// `TRIAL` supervision until the application refreshes or resets.
    pub fn release_recovery_pin(self) -> (Watchdog, Input<'d>) {
        (self.watchdog, self.recovery_pin)
    }
}

impl SystemControlPort for Rp2350SystemControl<'_> {
    fn reset_reason(&self) -> ResetReason {
        self.boot_reset_reason
    }

    fn recovery_requested(&self) -> bool {
        self.recovery_pin.is_low()
    }

    fn arm_watchdog(&mut self, timeout_ms: u32) -> Result<(), SystemError> {
        if timeout_ms == 0 || timeout_ms > MAX_RP2350_WATCHDOG_MS {
            return Err(SystemError::WatchdogFault);
        }

        self.watchdog.pause_on_debug(self.pause_on_debug);
        self.watchdog.start(Duration::from_millis(u64::from(timeout_ms)));
        self.watchdog_armed = true;
        info!(
            "RP2350 watchdog armed (timeout_ms={=u32}, pause_on_debug={=bool})",
            timeout_ms, self.pause_on_debug
        );
        Ok(())
    }

    fn feed_watchdog(&mut self) -> Result<(), SystemError> {
        if !self.watchdog_armed {
            return Err(SystemError::InvalidState);
        }
        self.watchdog.feed();
        Ok(())
    }

    fn request_reset(&mut self) -> ! {
        info!("Executing controlled RP2350 reset via watchdog trigger");
        self.watchdog.trigger_reset();
        cortex_m::asm::dsb();
        loop {
            cortex_m::asm::wfi();
        }
    }
}

fn read_rp2350_reset_reason(watchdog: &Watchdog) -> ResetReason {
    if let Some(reason) = watchdog.reset_reason() {
        return match reason {
            HalWatchdogReason::TimedOut => ResetReason::Watchdog,
            HalWatchdogReason::Forced => ResetReason::Software,
        };
    }

    let chip_reset = pac::POWMAN.chip_reset().read();
    if chip_reset.had_watchdog_reset_swcore()
        || chip_reset.had_watchdog_reset_powman()
        || chip_reset.had_watchdog_reset_powman_async()
        || chip_reset.had_watchdog_reset_rsm()
    {
        ResetReason::Watchdog
    } else if chip_reset.had_dp_reset_req() {
        ResetReason::Software
    } else if chip_reset.had_run_low() {
        ResetReason::ExternalPin
    } else if chip_reset.had_por() || chip_reset.had_bor() {
        ResetReason::PowerOn
    } else {
        ResetReason::Unknown
    }
}
