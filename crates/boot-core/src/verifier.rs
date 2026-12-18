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

use core::marker::PhantomData;

use boot_contracts::{
    BootError, CryptoError, IMAGE_HEADER_SIZE, ImageHeader, SlotId, StorageError,
};
use system_ports::{CryptoPort, FlashPort, Sha256Session};

use crate::layout::{BootPolicy, FlashLayout};

/// Fixed stack buffer size for streaming payload hashing without heap allocation.
const VERIFY_CHUNK_SIZE: usize = 256;

mod sealed {
    pub trait Sealed {}
}

/// Zero-sized typestate marker: candidate has not passed independent verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unverified;
/// Zero-sized typestate marker: candidate passed integrity, signature, and
/// anti-rollback verification inside `boot_core::verifier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootEligible;

impl sealed::Sealed for Unverified {}
impl sealed::Sealed for BootEligible {}

/// Sealed trait restricting candidate image typestate markers.
pub trait ImageTrustMarker: sealed::Sealed {}
impl ImageTrustMarker for Unverified {}
impl ImageTrustMarker for BootEligible {}

/// Zero-cost typestate handle whose [`BootEligible`] state can only be
/// constructed by [`BootVerification::verify_slot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateImage<State: ImageTrustMarker> {
    slot: SlotId,
    header: ImageHeader,
    _state: PhantomData<State>,
}

impl CandidateImage<Unverified> {
    /// Wraps a candidate read from flash before independent verification.
    pub const fn new_unverified(slot: SlotId, header: ImageHeader) -> Self {
        Self {
            slot,
            header,
            _state: PhantomData,
        }
    }

    /// Returns the slot holding this unverified candidate.
    pub const fn slot(&self) -> SlotId {
        self.slot
    }

    /// Returns the unverified header before validation.
    pub const fn header(&self) -> &ImageHeader {
        &self.header
    }

    /// Module-private promotion callable solely by [`BootVerification::verify_slot`].
    const fn promote_boot_eligible(self) -> CandidateImage<BootEligible> {
        CandidateImage {
            slot: self.slot,
            header: self.header,
            _state: PhantomData,
        }
    }
}

impl CandidateImage<BootEligible> {
    /// Returns the verified boot target slot.
    pub const fn slot(&self) -> SlotId {
        self.slot
    }

    /// Returns the verified image header.
    pub const fn header(&self) -> &ImageHeader {
        &self.header
    }
}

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

        Ok(CandidateImage::new_unverified(slot, header).promote_boot_eligible())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boot_contracts::{IMAGE_HEADER_MAGIC, IMAGE_HEADER_VERSION, SemVer};

    #[test]
    fn candidate_typestate_is_zero_cost_wrapper() {
        assert_eq!(
            core::mem::size_of::<CandidateImage<Unverified>>(),
            core::mem::size_of::<CandidateImage<BootEligible>>()
        );
        let unverified = CandidateImage::new_unverified(
            SlotId::SlotA,
            ImageHeader {
                magic: IMAGE_HEADER_MAGIC,
                header_version: IMAGE_HEADER_VERSION,
                flags: 0,
                image_size: 4096,
                load_addr: 0x1004_0080,
                version: SemVer::new(0, 2, 0),
                public_key_id: 1,
                security_version: 1,
                target_id: 0x2350_0001,
                sha256: [0xAA; 32],
                signature: [0x55; 64],
            },
        );
        let eligible = unverified.promote_boot_eligible();
        assert_eq!(eligible.slot(), SlotId::SlotA);
    }
}
