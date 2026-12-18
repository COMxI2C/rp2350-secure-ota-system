//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/mod.rs
//! Module:      platform_rp2350::drivers
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: RP2350 hardware peripheral drivers module registry.
//! Notes:       Keep silicon-specific register logic isolated inside drivers.
//! ============================================================================

pub mod ecdsa;
pub mod flash;
pub mod sha256;
pub mod system;
pub mod uart_console;
#[cfg(feature = "wifi")]
pub mod wifi;
