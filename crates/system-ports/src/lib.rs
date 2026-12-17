#![cfg_attr(not(test), no_std)]

//! Platform-independent service port traits decoupling core OTA and boot logic
//! from microcontroller drivers and host test mocks.
//!
//! Uses a hybrid execution contract (`ARCH-ADR-01`): synchronous ports for
//! flash, cryptography, and system control (shared with the synchronous Stage 2
//! bootloader), and an asynchronous port for OTA payload transport.

pub mod crypto;
pub mod flash;
pub mod system;
pub mod transport;

pub use crypto::{CryptoPort, Sha256Session};
pub use flash::{FlashGeometry, FlashPort};
pub use system::{ResetReason, SystemControlPort};
pub use transport::TransportPort;
