#![cfg_attr(not(test), no_std)]

//! ============================================================================
//! File:        crates/boot-core/src/lib.rs
//! Module:      boot_core
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Platform-independent Trusted Boot Domain core (`BootManager`,
//!              `BootVerification`, `RecoveryManager`, `BootMetadataManager`).
//! Notes:       Zero silicon dependencies; verified via host fault injection.
//! ============================================================================

pub mod crc32;
pub mod layout;
pub mod manager;
pub mod metadata;
pub mod verifier;

pub use layout::{BootPolicy, FlashLayout};
pub use manager::{BootManager, BootOutcome, BootTarget, RecoveryReason};
pub use metadata::{BootMetadataManager, BootMetadataState, METADATA_RECORD_SIZE};
pub use verifier::{BootEligible, BootVerification, CandidateImage, ImageTrustMarker, Unverified};
