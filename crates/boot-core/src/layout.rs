//! ============================================================================
//! File:        crates/boot-core/src/layout.rs
//! Module:      boot_core::layout
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Non-overlapping persistent storage partition offsets
//!              (`FlashLayout`) and configurable supervision policy (`BootPolicy`).
//! Notes:       Validates erase alignment and region isolation before boot eval.
//! ============================================================================

use boot_contracts::{BootError, SlotId, StorageError};
use system_ports::FlashGeometry;

/// Byte offsets (relative to `FlashPort` origin) of persistent boot domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FlashLayout {
    pub meta_a_offset: u32,
    pub meta_b_offset: u32,
    pub update_request_offset: u32,
    pub slot_a_offset: u32,
    pub slot_b_offset: u32,
    pub slot_size: u32,
}

impl FlashLayout {
    /// Returns the starting flash offset of `slot`.
    pub const fn slot_offset(&self, slot: SlotId) -> u32 {
        match slot {
            SlotId::SlotA => self.slot_a_offset,
            SlotId::SlotB => self.slot_b_offset,
        }
    }

    /// Validates that metadata, update request, and A/B slots respect erase
    /// boundaries, remain inside `geometry`, and do not overlap.
    pub fn validate(&self, geometry: &FlashGeometry) -> Result<(), BootError> {
        if self.slot_size == 0 || geometry.erase_size == 0 {
            return Err(BootError::Storage(StorageError::HardwareFault));
        }

        geometry.validate_erase(self.meta_a_offset, geometry.erase_size)?;
        geometry.validate_erase(self.meta_b_offset, geometry.erase_size)?;
        geometry.validate_erase(self.update_request_offset, geometry.erase_size)?;
        geometry.validate_erase(self.slot_a_offset, self.slot_size)?;
        geometry.validate_erase(self.slot_b_offset, self.slot_size)?;

        let regions = [
            (self.meta_a_offset, geometry.erase_size),
            (self.meta_b_offset, geometry.erase_size),
            (self.update_request_offset, geometry.erase_size),
            (self.slot_a_offset, self.slot_size),
            (self.slot_b_offset, self.slot_size),
        ];

        for (i, &(start_a, len_a)) in regions.iter().enumerate() {
            let end_a = start_a + len_a;
            for &(start_b, len_b) in regions.iter().skip(i + 1) {
                let end_b = start_b + len_b;
                if start_a < end_b && start_b < end_a {
                    return Err(BootError::Storage(StorageError::OutOfBounds));
                }
            }
        }

        Ok(())
    }
}

/// Configurable boot supervision and compatibility policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BootPolicy {
    pub expected_target_id: u32,
    pub expected_public_key_id: u16,
    pub slot_a_load_addr: u32,
    pub slot_b_load_addr: u32,
    pub max_trial_attempts: u8,
    pub trial_watchdog_ms: u32,
}

impl BootPolicy {
    /// Returns the expected linked entry address (`VTOR` base) for `slot`.
    pub const fn expected_load_addr(&self, slot: SlotId) -> u32 {
        match slot {
            SlotId::SlotA => self.slot_a_load_addr,
            SlotId::SlotB => self.slot_b_load_addr,
        }
    }
}
