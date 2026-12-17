//! ============================================================================
//! File:        crates/system-ports/src/system.rs
//! Module:      system_ports::system
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: System control, advisory reset diagnostics, watchdog, and
//!              hardware recovery input port (`SystemControlPort`).
//! Notes:       Reset causes are advisory and never grant boot authority.
//! ============================================================================

use boot_contracts::SystemError;

/// Advisory hardware reset cause reported by the platform.
///
/// Reset causes support diagnostics and trial supervision, but never
/// confer boot or confirmation authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ResetReason {
    PowerOn,
    ExternalPin,
    Watchdog,
    Software,
    Unknown,
}

/// Synchronous platform abstraction for reset, watchdog, and recovery triggers.
pub trait SystemControlPort {
    /// Returns the advisory reset reason captured at boot.
    fn reset_reason(&self) -> ResetReason;

    /// Returns `true` if a hardware recovery input (e.g. strap/button) is asserted.
    fn recovery_requested(&self) -> bool;

    /// Arms the hardware watchdog with a timeout in milliseconds.
    fn arm_watchdog(&mut self, timeout_ms: u32) -> Result<(), SystemError>;

    /// Refreshes the active watchdog countdown.
    fn feed_watchdog(&mut self) -> Result<(), SystemError>;

    /// Initiates a controlled full-chip reset.
    fn request_reset(&mut self) -> !;
}
