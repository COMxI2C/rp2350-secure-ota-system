#![cfg_attr(not(test), no_std)]

//! ============================================================================
//! File:        crates/system-ports/src/lib.rs
//! Module:      system_ports
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Platform-independent trait boundaries decoupling core domain
//!              logic from silicon drivers and host simulation doubles.
//! Notes:       Follows ADR-002 hybrid sync/async port design (ARCH-ADR-01).
//! ============================================================================

pub mod crypto;
pub mod flash;
pub mod system;
pub mod transport;

pub use crypto::{CryptoPort, Sha256Session};
pub use flash::{FlashGeometry, FlashPort};
pub use system::{ResetReason, SystemControlPort};
pub use transport::TransportPort;
