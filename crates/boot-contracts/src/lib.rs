#![cfg_attr(not(test), no_std)]

//! Platform-independent contracts, state definitions, image layouts, and error
//! types shared across the Trusted Boot Domain and the OTA Application Middleware.
//!
//! This crate contains zero silicon or runtime dependencies so it can be
//! verified on the host via `cargo test`.

pub mod error;
pub mod image;
pub mod lifecycle;

pub use error::{
    BootError, CryptoError, ErrorSeverity, StorageError, SystemError, TransportError, UpdateError,
};
pub use image::{
    BootEligible, CandidateImage, IMAGE_HEADER_MAGIC, IMAGE_HEADER_VERSION, ImageHeader, SemVer,
    UPDATE_REQUEST_MAGIC, Unverified, UpdateRequest,
};
pub use lifecycle::{BootState, FirmwareTrustState, SlotId, UpdateOpState};
