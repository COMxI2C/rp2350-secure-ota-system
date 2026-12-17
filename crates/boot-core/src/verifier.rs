//! ============================================================================
//! File:        crates/boot-core/src/verifier.rs
//! Module:      boot_core::verifier
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Independent Trusted Boot Domain image verification
//!              (`BootVerification`) checking structure, target, anti-rollback,
//!              SHA-256 digest, and ECDSA P-256 signature.
//! Notes:       Only this component promotes `Unverified` -> `BootEligible`.
//! ============================================================================

use boot_contracts::{
    BootEligible, BootError, CandidateImage, CryptoError, IMAGE_HEADER_SIZE, ImageHeader, SlotId,
    StorageError,
};
use system_ports::{CryptoPort, FlashPort, Sha256Session};

use crate::layout::{BootPolicy, FlashLayout};

/// Fixed stack buffer size for streaming payload hashing without heap allocation.
const VERIFY_CHUNK_SIZE: usize = 256;

/// Stateless independent verifier owned by the Trusted Boot Domain.
pub struct BootVerification;

impl BootVerification {
    /// Independently verifies `slot` against structure, target compatibility,
    /// anti-rollback floor, SHA-256 payload digest, and ECDSA P-256 signature.
    pub fn verify_slot(
        flash: &impl FlashPort,
        crypto: &mut impl CryptoPort,
        layout: &FlashLayout,
        policy: &BootPolicy,
        anti_rollback_floor: u32,
        public_key: &[u8],
        slot: SlotId,
    ) -> Result<CandidateImage<BootEligible>, BootError> {
        let slot_offset = layout.slot_offset(slot);

        let mut raw_header = [0u8; IMAGE_HEADER_SIZE];
        flash.read(slot_offset, &mut raw_header)?;
        let header = ImageHeader::from_bytes(&raw_header);

        header.validate_structure(policy.expected_target_id)?;
        if header.public_key_id != policy.expected_public_key_id
            || header.load_addr != policy.expected_load_addr(slot)
        {
            return Err(BootError::InvalidImageHeader);
        }

        let max_payload = layout
            .slot_size
            .checked_sub(IMAGE_HEADER_SIZE as u32)
            .ok_or(BootError::InvalidImageHeader)?;
        if header.image_size > max_payload {
            return Err(BootError::InvalidImageHeader);
        }

        if header.security_version < anti_rollback_floor {
            return Err(BootError::RollbackRejected);
        }

        // Stream payload bytes after the 128-byte header through SHA-256.
        let mut hasher = crypto.start_sha256()?;
        let mut remaining = header.image_size;
        let mut offset = slot_offset
            .checked_add(IMAGE_HEADER_SIZE as u32)
            .ok_or(BootError::Storage(StorageError::OutOfBounds))?;
        let mut buf = [0u8; VERIFY_CHUNK_SIZE];

        while remaining > 0 {
            let step = (remaining as usize).min(VERIFY_CHUNK_SIZE);
            flash.read(offset, &mut buf[..step])?;
            hasher.update(&buf[..step])?;
            offset = offset
                .checked_add(step as u32)
                .ok_or(BootError::Storage(StorageError::OutOfBounds))?;
            remaining -= step as u32;
        }

        let computed_digest = hasher.finalize()?;
        if computed_digest != header.sha256 {
            return Err(BootError::Crypto(CryptoError::DigestMismatch));
        }

        // Bind signature verification over the canonical header prefix (including sha256).
        let header_digest = crypto.sha256(&header.signed_prefix_bytes())?;
        crypto.verify_ecdsa_p256(public_key, &header_digest, &header.signature)?;

        Ok(CandidateImage::new_unverified(slot, header).mark_boot_eligible())
    }
}
