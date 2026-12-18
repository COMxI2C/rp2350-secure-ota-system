#![no_std]

//! ============================================================================
//! File:        crates/platform-rp2350/src/lib.rs
//! Module:      platform_rp2350
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: RP2350A hardware platform drivers and `system-ports` adapters.
//! Notes:       Single HAL stack (`embassy-rp` + `embassy_rp::pac`).
//! ============================================================================

pub mod drivers;
pub mod partitions;
#[cfg(feature = "ota-https")]
pub mod transports;
