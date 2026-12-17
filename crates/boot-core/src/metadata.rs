//! ============================================================================
//! File:        crates/boot-core/src/metadata.rs
//! Module:      boot_core::metadata
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Dual-sector Ping-Pong persistent boot metadata manager
//!              tolerating power loss across erase, program, and commit bounds.
//! Notes:       Implements STO-ADR-02 with monotonic `seq`, CRC-32, and
//!              read-back verification on the inactive sector only.
//! ============================================================================

use boot_contracts::{BootError, BootState, SlotId, StorageError};
use system_ports::FlashPort;

use crate::crc32::crc32;

/// ASCII `"BMET"` magic identifying a boot metadata record.
const METADATA_MAGIC: u32 = 0x424D_4554;
/// Current metadata binary format version.
const METADATA_VERSION: u16 = 1;
/// Trailing commit sentinel `"CMIT"` verifying programming completed to the end.
const COMMIT_MAGIC: u32 = 0x434D_4954;
/// Encoded byte size of a single persistent metadata record.
pub const METADATA_RECORD_SIZE: usize = 32;
/// Maximum flash `write_align` supported without dynamic allocation.
const MAX_WRITE_ALIGN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveSector {
    A,
    B,
}

impl ActiveSector {
    const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Decoded logical boot state recovered from persistent storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BootMetadataState {
    pub boot_state: BootState,
    pub confirmed_slot: SlotId,
    pub trial_slot: Option<SlotId>,
    pub trial_attempts_left: u8,
    pub anti_rollback_floor: u32,
    pub seq: u64,
}

impl BootMetadataState {
    /// Constructs an initial factory-provisioned confirmed boot state.
    pub const fn initial_confirmed(confirmed_slot: SlotId, anti_rollback_floor: u32) -> Self {
        Self {
            boot_state: BootState::Confirmed,
            confirmed_slot,
            trial_slot: None,
            trial_attempts_left: 0,
            anti_rollback_floor,
            seq: 1,
        }
    }

    fn encode(&self) -> [u8; METADATA_RECORD_SIZE] {
        let mut buf = [0u8; METADATA_RECORD_SIZE];
        buf[0..4].copy_from_slice(&METADATA_MAGIC.to_le_bytes());
        buf[4..6].copy_from_slice(&METADATA_VERSION.to_le_bytes());
        buf[6] = self.boot_state as u8;
        buf[7] = self.confirmed_slot as u8;
        buf[8] = match self.trial_slot {
            Some(s) => s as u8,
            None => 0xFF,
        };
        buf[9] = self.trial_attempts_left;
        buf[10..12].copy_from_slice(&0u16.to_le_bytes());
        buf[12..20].copy_from_slice(&self.seq.to_le_bytes());
        buf[20..24].copy_from_slice(&self.anti_rollback_floor.to_le_bytes());

        let checksum = crc32(&buf[0..24]);
        buf[24..28].copy_from_slice(&checksum.to_le_bytes());
        buf[28..32].copy_from_slice(&COMMIT_MAGIC.to_le_bytes());
        buf
    }

    fn decode(buf: &[u8; METADATA_RECORD_SIZE]) -> Option<Self> {
        let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        let commit = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);
        if magic != METADATA_MAGIC || version != METADATA_VERSION || commit != COMMIT_MAGIC {
            return None;
        }

        let stored_crc = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
        if crc32(&buf[0..24]) != stored_crc {
            return None;
        }

        let boot_state = match buf[6] {
            0 => BootState::Confirmed,
            1 => BootState::Trial,
            2 => BootState::Recovery,
            3 => BootState::BootFailed,
            _ => return None,
        };

        let confirmed_slot = decode_slot(buf[7])?;
        let trial_slot = match buf[8] {
            0xFF => None,
            v => Some(decode_slot(v)?),
        };
        let trial_attempts_left = buf[9];
        let seq = u64::from_le_bytes([
            buf[12], buf[13], buf[14], buf[15], buf[16], buf[17], buf[18], buf[19],
        ]);
        if seq == 0 {
            return None;
        }

        let anti_rollback_floor = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);

        if boot_state == BootState::Trial && trial_slot.is_none() {
            return None;
        }

        Some(Self {
            boot_state,
            confirmed_slot,
            trial_slot,
            trial_attempts_left,
            anti_rollback_floor,
            seq,
        })
    }
}

const fn decode_slot(raw: u8) -> Option<SlotId> {
    match raw {
        0 => Some(SlotId::SlotA),
        1 => Some(SlotId::SlotB),
        _ => None,
    }
}

/// Manages dual-sector Ping-Pong persistent boot metadata.
pub struct BootMetadataManager {
    meta_a_offset: u32,
    meta_b_offset: u32,
    active_sector: ActiveSector,
}

impl BootMetadataManager {
    /// Creates a metadata manager bound to two erase-aligned sectors.
    pub const fn new(meta_a_offset: u32, meta_b_offset: u32) -> Self {
        Self {
            meta_a_offset,
            meta_b_offset,
            active_sector: ActiveSector::A,
        }
    }

    /// Loads the newest valid committed metadata record across sectors A and B.
    ///
    /// Returns [`BootError::MetadataUnrecoverable`] if neither sector contains
    /// a valid committed record.
    pub fn load(&mut self, flash: &impl FlashPort) -> Result<BootMetadataState, BootError> {
        let rec_a = read_record(flash, self.meta_a_offset)?;
        let rec_b = read_record(flash, self.meta_b_offset)?;

        match (rec_a, rec_b) {
            (Some(a), Some(b)) => {
                if a.seq >= b.seq {
                    self.active_sector = ActiveSector::A;
                    Ok(a)
                } else {
                    self.active_sector = ActiveSector::B;
                    Ok(b)
                }
            }
            (Some(a), None) => {
                self.active_sector = ActiveSector::A;
                Ok(a)
            }
            (None, Some(b)) => {
                self.active_sector = ActiveSector::B;
                Ok(b)
            }
            (None, None) => Err(BootError::MetadataUnrecoverable),
        }
    }

    /// Provisions initial factory boot state into sector A.
    pub fn provision_initial(
        &mut self,
        flash: &mut impl FlashPort,
        confirmed_slot: SlotId,
        anti_rollback_floor: u32,
    ) -> Result<BootMetadataState, BootError> {
        let state = BootMetadataState::initial_confirmed(confirmed_slot, anti_rollback_floor);
        write_sector_record(flash, self.meta_a_offset, &state)?;
        self.active_sector = ActiveSector::A;
        Ok(state)
    }

    /// Atomically commits `next_state` to the inactive sector with `seq + 1`.
    pub fn commit(
        &mut self,
        flash: &mut impl FlashPort,
        current_seq: u64,
        mut next_state: BootMetadataState,
    ) -> Result<BootMetadataState, BootError> {
        let next_seq = current_seq
            .checked_add(1)
            .ok_or(BootError::InvalidStateTransition)?;
        next_state.seq = next_seq;

        let target_sector = self.active_sector.other();
        let target_offset = match target_sector {
            ActiveSector::A => self.meta_a_offset,
            ActiveSector::B => self.meta_b_offset,
        };

        write_sector_record(flash, target_offset, &next_state)?;
        self.active_sector = target_sector;
        Ok(next_state)
    }
}

fn read_record(
    flash: &impl FlashPort,
    offset: u32,
) -> Result<Option<BootMetadataState>, BootError> {
    let mut raw = [0u8; METADATA_RECORD_SIZE];
    flash.read(offset, &mut raw)?;
    Ok(BootMetadataState::decode(&raw))
}

fn write_sector_record(
    flash: &mut impl FlashPort,
    offset: u32,
    state: &BootMetadataState,
) -> Result<(), BootError> {
    let geom = flash.geometry();
    let write_align = geom.write_align as usize;
    if write_align == 0 || write_align > MAX_WRITE_ALIGN {
        return Err(BootError::Storage(StorageError::Unaligned));
    }

    let prog_len = METADATA_RECORD_SIZE.div_ceil(write_align) * write_align;
    if prog_len > MAX_WRITE_ALIGN {
        return Err(BootError::Storage(StorageError::Unaligned));
    }

    flash.erase(offset, geom.erase_size)?;

    let encoded = state.encode();
    let mut page = [0xFFu8; MAX_WRITE_ALIGN];
    page[..METADATA_RECORD_SIZE].copy_from_slice(&encoded);
    flash.program(offset, &page[..prog_len])?;

    let mut verify_buf = [0u8; METADATA_RECORD_SIZE];
    flash.read(offset, &mut verify_buf)?;
    if verify_buf != encoded {
        return Err(BootError::Storage(StorageError::CorruptedData));
    }

    Ok(())
}
