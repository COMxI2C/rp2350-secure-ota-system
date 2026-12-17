#![cfg_attr(not(test), no_std)]

//! ============================================================================
//! File:        crates/update-core/src/lib.rs
//! Module:      update_core
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Pluggable Application OTA Middleware (`UpdateCoordinator`,
//!              `SessionCore`, `ImageManager`, `ImageVerifier`,
//!              `ApplicationConfirmation`).
//! Notes:       Untrusted domain: never modifies trusted boot metadata directly.
//! ============================================================================

pub mod confirmation;
pub mod coordinator;
pub mod staging;
pub mod verifier;

pub use confirmation::ApplicationConfirmation;
pub use coordinator::{UpdateConfig, UpdateCoordinator};
pub use staging::{ImageManager, SessionCore, StagingConfig};
pub use verifier::ImageVerifier;
