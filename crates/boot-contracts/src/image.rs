//! ============================================================================
//! File:        crates/boot-contracts/src/image.rs
//! Module:      boot_contracts::image
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Canonical `#[repr(C)]` image header, untrusted handoff
//!              descriptor, little-endian codecs, and verification typestate.
//! Notes:       Uses sealed zero-cost markers (`Unverified`, `BootEligible`).
//! ============================================================================

use core::marker::PhantomData;

use crate::error::BootError;
use crate::lifecycle::SlotId;

/// ASCII `"RPOT"` magic identifying a canonical OTA firmware image header.
pub const IMAGE_HEADER_MAGIC: u32 = 0x5250_4F54;
/// Serialized byte size of [`ImageHeader`].
pub const IMAGE_HEADER_SIZE: usize = 128;
/// Current canonical image header format version.
pub const IMAGE_HEADER_VERSION: u16 = 1;
/// ASCII `"UPRQ"` magic identifying an untrusted application update request.
pub const UPDATE_REQUEST_MAGIC: u32 = 0x5550_5251;
/// Serialized byte size of [`UpdateRequest`].
pub const UPDATE_REQUEST_SIZE: usize = 44;

/// Semantic version carried in persistent image metadata.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SemVer {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl SemVer {
    /// Creates a new semantic version record.
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

/// Canonical fixed-size image header stored alongside firmware images.
///
/// Layout is `#[repr(C)]` with natural 4-byte alignment (128 bytes total) so
/// persistent flash representation never depends on Rust struct reordering.
/// Bytes `0..64` are authenticated by the ECDSA P-256 signature in `64..128`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageHeader {
    pub magic: u32,
    pub header_version: u16,
    pub flags: u16,
    pub image_size: u32,
    pub load_addr: u32,
    pub version: SemVer,
    pub public_key_id: u16,
    pub security_version: u32,
    pub target_id: u32,
    pub sha256: [u8; 32],
    pub signature: [u8; 64],
}

const _: () = assert!(core::mem::size_of::<SemVer>() == 6);
const _: () = assert!(core::mem::size_of::<ImageHeader>() == 128);
const _: () = assert!(core::mem::align_of::<ImageHeader>() == 4);

impl ImageHeader {
    /// Performs structural sanity checks on header magic, format version,
    /// non-zero payload length, and target compatibility.
    ///
    /// Passing structural validation does **not** establish integrity,
    /// authenticity, or anti-rollback eligibility.
    pub const fn validate_structure(&self, expected_target_id: u32) -> Result<(), BootError> {
        if self.magic != IMAGE_HEADER_MAGIC || self.header_version != IMAGE_HEADER_VERSION {
            return Err(BootError::InvalidImageHeader);
        }
        if self.image_size == 0 || self.target_id != expected_target_id {
            return Err(BootError::InvalidImageHeader);
        }
        Ok(())
    }

    /// Serializes this header into canonical little-endian wire/flash bytes.
    pub fn to_bytes(&self) -> [u8; IMAGE_HEADER_SIZE] {
        let mut buf = [0u8; IMAGE_HEADER_SIZE];
        buf[0..4].copy_from_slice(&self.magic.to_le_bytes());
        buf[4..6].copy_from_slice(&self.header_version.to_le_bytes());
        buf[6..8].copy_from_slice(&self.flags.to_le_bytes());
        buf[8..12].copy_from_slice(&self.image_size.to_le_bytes());
        buf[12..16].copy_from_slice(&self.load_addr.to_le_bytes());
        buf[16..18].copy_from_slice(&self.version.major.to_le_bytes());
        buf[18..20].copy_from_slice(&self.version.minor.to_le_bytes());
        buf[20..22].copy_from_slice(&self.version.patch.to_le_bytes());
        buf[22..24].copy_from_slice(&self.public_key_id.to_le_bytes());
        buf[24..28].copy_from_slice(&self.security_version.to_le_bytes());
        buf[28..32].copy_from_slice(&self.target_id.to_le_bytes());
        buf[32..64].copy_from_slice(&self.sha256);
        buf[64..128].copy_from_slice(&self.signature);
        buf
    }

    /// Parses a header from canonical little-endian bytes without `unsafe`.
    pub fn from_bytes(buf: &[u8; IMAGE_HEADER_SIZE]) -> Self {
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&buf[32..64]);
        let mut signature = [0u8; 64];
        signature.copy_from_slice(&buf[64..128]);

        Self {
            magic: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            header_version: u16::from_le_bytes([buf[4], buf[5]]),
            flags: u16::from_le_bytes([buf[6], buf[7]]),
            image_size: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            load_addr: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            version: SemVer {
                major: u16::from_le_bytes([buf[16], buf[17]]),
                minor: u16::from_le_bytes([buf[18], buf[19]]),
                patch: u16::from_le_bytes([buf[20], buf[21]]),
            },
            public_key_id: u16::from_le_bytes([buf[22], buf[23]]),
            security_version: u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]),
            target_id: u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]),
            sha256,
            signature,
        }
    }

    /// Returns the authenticated header prefix bytes (`0..64`, excluding `signature`)
    /// bound by the cryptographic signature alongside the image payload.
    pub fn signed_prefix_bytes(&self) -> [u8; 64] {
        let full = self.to_bytes();
        let mut prefix = [0u8; 64];
        prefix.copy_from_slice(&full[0..64]);
        prefix
    }
}

/// Purpose encoded in an untrusted [`UpdateRequest`] handoff record.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum UpdateRequestKind {
    /// Request boot evaluation and trial activation of a newly staged slot.
    ActivateCandidate = 1,
    /// Report application health during an active `TRIAL` to request confirmation.
    ConfirmTrial = 2,
}

/// Untrusted update handoff descriptor written by the Application Environment.
///
/// The Trusted Boot Domain treats all fields in this record as untrusted input
/// and must independently verify the referenced candidate image before boot.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UpdateRequest {
    pub magic: u32,
    pub kind: u8,
    pub target_slot: u8,
    pub consumed: u8,
    pub _reserved: u8,
    pub image_size: u32,
    pub expected_sha256: [u8; 32],
}

const _: () = assert!(core::mem::size_of::<UpdateRequest>() == 44);
const _: () = assert!(core::mem::align_of::<UpdateRequest>() == 4);

impl UpdateRequest {
    /// Constructs a pending candidate activation request for `slot`.
    pub const fn activate_candidate(
        slot: SlotId,
        image_size: u32,
        expected_sha256: [u8; 32],
    ) -> Self {
        Self {
            magic: UPDATE_REQUEST_MAGIC,
            kind: UpdateRequestKind::ActivateCandidate as u8,
            target_slot: slot as u8,
            consumed: 0,
            _reserved: 0,
            image_size,
            expected_sha256,
        }
    }

    /// Constructs a pending trial confirmation request for the running `slot`.
    pub const fn confirm_trial(slot: SlotId, image_size: u32, expected_sha256: [u8; 32]) -> Self {
        Self {
            magic: UPDATE_REQUEST_MAGIC,
            kind: UpdateRequestKind::ConfirmTrial as u8,
            target_slot: slot as u8,
            consumed: 0,
            _reserved: 0,
            image_size,
            expected_sha256,
        }
    }

    /// Parses `(kind, slot)` if the descriptor is well-formed and unconsumed.
    pub const fn parse_pending(&self) -> Option<(UpdateRequestKind, SlotId)> {
        if self.magic != UPDATE_REQUEST_MAGIC || self.consumed != 0 || self.image_size == 0 {
            return None;
        }
        let kind = match self.kind {
            1 => UpdateRequestKind::ActivateCandidate,
            2 => UpdateRequestKind::ConfirmTrial,
            _ => return None,
        };
        let slot = match self.target_slot {
            0 => SlotId::SlotA,
            1 => SlotId::SlotB,
            _ => return None,
        };
        Some((kind, slot))
    }

    /// Serializes this descriptor into canonical little-endian bytes.
    pub fn to_bytes(&self) -> [u8; UPDATE_REQUEST_SIZE] {
        let mut buf = [0u8; UPDATE_REQUEST_SIZE];
        buf[0..4].copy_from_slice(&self.magic.to_le_bytes());
        buf[4] = self.kind;
        buf[5] = self.target_slot;
        buf[6] = self.consumed;
        buf[7] = self._reserved;
        buf[8..12].copy_from_slice(&self.image_size.to_le_bytes());
        buf[12..44].copy_from_slice(&self.expected_sha256);
        buf
    }

    /// Parses a descriptor from canonical little-endian bytes without `unsafe`.
    pub fn from_bytes(buf: &[u8; UPDATE_REQUEST_SIZE]) -> Self {
        let mut expected_sha256 = [0u8; 32];
        expected_sha256.copy_from_slice(&buf[12..44]);
        Self {
            magic: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            kind: buf[4],
            target_slot: buf[5],
            consumed: buf[6],
            _reserved: buf[7],
            image_size: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            expected_sha256,
        }
    }
}

mod sealed {
    pub trait Sealed {}
}

/// Zero-sized typestate marker: candidate has not passed independent verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unverified;
/// Zero-sized typestate marker: candidate passed integrity, signature, and
/// anti-rollback verification in the Trusted Boot Domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootEligible;

impl sealed::Sealed for Unverified {}
impl sealed::Sealed for BootEligible {}

/// Sealed trait restricting candidate image typestate markers.
pub trait ImageTrustMarker: sealed::Sealed {}
impl ImageTrustMarker for Unverified {}
impl ImageTrustMarker for BootEligible {}

/// Zero-cost typestate handle preventing unverified candidates from being
/// passed to boot handoff APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateImage<State: ImageTrustMarker> {
    slot: SlotId,
    header: ImageHeader,
    _state: PhantomData<State>,
}

impl CandidateImage<Unverified> {
    /// Wraps a candidate read from staging or flash before verification.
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

    /// Returns the unverified header for independent verification.
    pub const fn header(&self) -> &ImageHeader {
        &self.header
    }

    /// Promotes a candidate to [`BootEligible`] once verification passes.
    pub const fn mark_boot_eligible(self) -> CandidateImage<BootEligible> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header(target_id: u32) -> ImageHeader {
        ImageHeader {
            magic: IMAGE_HEADER_MAGIC,
            header_version: IMAGE_HEADER_VERSION,
            flags: 0,
            image_size: 4096,
            load_addr: 0x1004_0080,
            version: SemVer::new(0, 2, 0),
            public_key_id: 1,
            security_version: 1,
            target_id,
            sha256: [0xAA; 32],
            signature: [0x55; 64],
        }
    }

    #[test]
    fn image_header_validation_checks_magic_size_and_target() {
        let valid = sample_header(0x2350_0001);
        assert_eq!(valid.validate_structure(0x2350_0001), Ok(()));
        assert_eq!(
            valid.validate_structure(0x2350_0002),
            Err(BootError::InvalidImageHeader)
        );

        let mut zero_size = valid;
        zero_size.image_size = 0;
        assert_eq!(
            zero_size.validate_structure(0x2350_0001),
            Err(BootError::InvalidImageHeader)
        );
    }

    #[test]
    fn update_request_rejects_consumed_or_unknown_slot() {
        let mut req = UpdateRequest::activate_candidate(SlotId::SlotB, 8192, [0x11; 32]);
        assert_eq!(
            req.parse_pending(),
            Some((UpdateRequestKind::ActivateCandidate, SlotId::SlotB))
        );

        let confirm = UpdateRequest::confirm_trial(SlotId::SlotA, 4096, [0x22; 32]);
        assert_eq!(
            confirm.parse_pending(),
            Some((UpdateRequestKind::ConfirmTrial, SlotId::SlotA))
        );

        req.consumed = 1;
        assert_eq!(req.parse_pending(), None);

        req.consumed = 0;
        req.target_slot = 7;
        assert_eq!(req.parse_pending(), None);

        req.target_slot = 1;
        req.kind = 9;
        assert_eq!(req.parse_pending(), None);
    }

    #[test]
    fn candidate_typestate_is_zero_cost_wrapper() {
        assert_eq!(
            core::mem::size_of::<CandidateImage<Unverified>>(),
            core::mem::size_of::<CandidateImage<BootEligible>>()
        );
        let unverified = CandidateImage::new_unverified(SlotId::SlotA, sample_header(1));
        let eligible = unverified.mark_boot_eligible();
        assert_eq!(eligible.slot(), SlotId::SlotA);
    }
}
