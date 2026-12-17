#![cfg_attr(not(test), no_std)]

//! ============================================================================
//! File:        crates/boot-contracts/src/lib.rs
//! Module:      boot_contracts
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Platform-independent contracts, lifecycle states, image layouts,
//!              and error taxonomy shared across Boot and Application domains.
//! Notes:       Contains zero silicon or runtime dependencies for host testing.
//! ============================================================================

pub mod error;
pub mod image;
pub mod lifecycle;

pub use error::{
    BootError, CryptoError, ErrorSeverity, StorageError, SystemError, TransportError, UpdateError,
};
pub use image::{
    BootEligible, CandidateImage, IMAGE_HEADER_MAGIC, IMAGE_HEADER_SIZE, IMAGE_HEADER_VERSION,
    ImageHeader, SemVer, UPDATE_REQUEST_MAGIC, UPDATE_REQUEST_SIZE, Unverified, UpdateRequest,
    UpdateRequestKind,
};
pub use lifecycle::{BootState, FirmwareTrustState, SlotId, UpdateOpState};
