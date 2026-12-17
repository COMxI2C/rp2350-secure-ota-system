//! ============================================================================
//! File:        crates/update-core/src/verifier.rs
//! Module:      update_core::verifier
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Advisory application-level candidate validation
//!              (`ImageVerifier`) before requesting boot evaluation.
//! Notes:       Advisory only (INV-03); never replaces `BootVerification`.
//! ============================================================================

use boot_contracts::{
    CryptoError, IMAGE_HEADER_SIZE, ImageHeader, StorageError, UpdateError,
};
use system_ports::{CryptoPort, FlashPort, Sha256Session};

use crate::staging::StagingConfig;

/// Fixed chunk size for non-allocating candidate hashing.
const VERIFY_CHUNK_SIZE: usize = 256;

/// Stateless advisory verifier running inside the Application Environment.
pub struct ImageVerifier;

impl ImageVerifier {
    /// Reads back the staged candidate, validates structure, payload digest,
    /// and signature, and returns the parsed header for handoff preparation.
    pub fn verify_staged(
        flash: &impl FlashPort,
        crypto: &mut impl CryptoPort,
        staging: &StagingConfig,
        expected_target_id: u32,
        expected_total_bytes: u32,
        public_key: &[u8],
    ) -> Result<ImageHeader, UpdateError> {
        let mut raw_header = [0u8; IMAGE_HEADER_SIZE];
        flash.read(staging.staging_offset, &mut raw_header)?;
        let header = ImageHeader::from_bytes(&raw_header);

        header
            .validate_structure(expected_target_id)
            .map_err(|_| UpdateError::PolicyRejected)?;

        let expected_framed = header
            .image_size
            .checked_add(IMAGE_HEADER_SIZE as u32)
            .ok_or(UpdateError::ImageTooLarge)?;
        if expected_framed != expected_total_bytes || expected_framed > staging.staging_max_size {
            return Err(UpdateError::ImageTooLarge);
        }

        let mut hasher = crypto.start_sha256()?;
        let mut remaining = header.image_size;
        let mut offset = staging
            .staging_offset
            .checked_add(IMAGE_HEADER_SIZE as u32)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        let mut buf = [0u8; VERIFY_CHUNK_SIZE];

        while remaining > 0 {
            let step = (remaining as usize).min(VERIFY_CHUNK_SIZE);
            flash.read(offset, &mut buf[..step])?;
            hasher.update(&buf[..step])?;
            offset = offset
                .checked_add(step as u32)
                .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
            remaining -= step as u32;
        }

        let computed = hasher.finalize()?;
        if computed != header.sha256 {
            return Err(UpdateError::Crypto(CryptoError::DigestMismatch));
        }

        let header_digest = crypto.sha256(&header.signed_prefix_bytes())?;
        crypto.verify_ecdsa_p256(public_key, &header_digest, &header.signature)?;

        Ok(header)
    }
}
