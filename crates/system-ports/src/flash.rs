//! ============================================================================
//! File:        crates/system-ports/src/flash.rs
//! Module:      system_ports::flash
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Non-volatile storage port contract (`FlashPort`) and flash
//!              geometry alignment/bounds validation helpers (`FlashGeometry`).
//! Notes:       Implementations own target XIP safety during erase/program.
//! ============================================================================

use boot_contracts::StorageError;

/// Physical geometry and alignment constraints of a flash region or device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FlashGeometry {
    /// Physical base address (or logical offset zero) of this storage region.
    pub base_addr: u32,
    /// Total usable size in bytes.
    pub total_size: u32,
    /// Minimum erase unit size in bytes (must be non-zero).
    pub erase_size: u32,
    /// Minimum programming alignment/granularity in bytes (must be non-zero).
    pub write_align: u32,
    /// Minimum read alignment in bytes (must be non-zero).
    pub read_align: u32,
}

impl FlashGeometry {
    /// Validates alignment and bounds for a read operation.
    pub const fn validate_read(&self, offset: u32, len: u32) -> Result<(), StorageError> {
        self.validate_range(offset, len, self.read_align)
    }

    /// Validates alignment and bounds for an erase operation.
    pub const fn validate_erase(&self, offset: u32, len: u32) -> Result<(), StorageError> {
        self.validate_range(offset, len, self.erase_size)
    }

    /// Validates alignment and bounds for a program operation.
    pub const fn validate_program(&self, offset: u32, len: u32) -> Result<(), StorageError> {
        self.validate_range(offset, len, self.write_align)
    }

    const fn validate_range(&self, offset: u32, len: u32, align: u32) -> Result<(), StorageError> {
        if align == 0 {
            return Err(StorageError::HardwareFault);
        }
        if offset % align != 0 || len % align != 0 {
            return Err(StorageError::Unaligned);
        }
        match offset.checked_add(len) {
            Some(end) if end <= self.total_size => Ok(()),
            _ => Err(StorageError::OutOfBounds),
        }
    }
}

/// Synchronous platform abstraction for non-volatile flash access.
///
/// Implementations are responsible for target-specific execution safety
/// (such as running QSPI erase/program routines from SRAM with XIP paused).
pub trait FlashPort {
    /// Returns the physical geometry and alignment rules of this port.
    fn geometry(&self) -> FlashGeometry;

    /// Reads `buf.len()` bytes starting at `offset`.
    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), StorageError>;

    /// Erases `len` bytes starting at `offset` (must align to `erase_size`).
    fn erase(&mut self, offset: u32, len: u32) -> Result<(), StorageError>;

    /// Programs `data` starting at `offset` (must align to `write_align`).
    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), StorageError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_GEOM: FlashGeometry = FlashGeometry {
        base_addr: 0x1000_0000,
        total_size: 64 * 1024,
        erase_size: 4096,
        write_align: 256,
        read_align: 1,
    };

    #[test]
    fn validates_alignment_and_bounds() {
        assert_eq!(TEST_GEOM.validate_erase(0, 4096), Ok(()));
        assert_eq!(TEST_GEOM.validate_erase(512, 4096), Err(StorageError::Unaligned));
        assert_eq!(TEST_GEOM.validate_program(256, 512), Ok(()));
        assert_eq!(TEST_GEOM.validate_program(256, 100), Err(StorageError::Unaligned));
        assert_eq!(
            TEST_GEOM.validate_read(64 * 1024, 4),
            Err(StorageError::OutOfBounds)
        );
        assert_eq!(
            TEST_GEOM.validate_read(u32::MAX, 16),
            Err(StorageError::OutOfBounds)
        );
    }
}
