//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/flash.rs
//! Module:      platform_rp2350::drivers::flash
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: RP2350 QSPI NOR flash driver wrapping `embassy_rp::flash::Flash`
//!              and implementing `system_ports::FlashPort` with XIP safety.
//! Notes:       Erase/program execute from SRAM via `embassy-rp` `in_ram` with
//!              Core 1 paused, critical section active, and XIP cache flushed.
//! ============================================================================

use boot_contracts::StorageError;
use defmt::trace;
use embassy_rp::Peri;
use embassy_rp::flash::{self, Blocking, ERASE_SIZE, FLASH_BASE, Flash, PAGE_SIZE};
use embassy_rp::peripherals::FLASH;
use system_ports::{FlashGeometry, FlashPort};

/// Exclusive RP2350 QSPI flash adapter implementing [`FlashPort`].
pub struct Rp2350Flash<'d, const FLASH_SIZE: usize> {
    inner: Flash<'d, FLASH, Blocking, FLASH_SIZE>,
}

impl<'d, const FLASH_SIZE: usize> Rp2350Flash<'d, FLASH_SIZE> {
    /// Claims exclusive ownership of the RP2350 `FLASH` peripheral.
    pub fn new(flash: Peri<'d, FLASH>) -> Self {
        Self {
            inner: Flash::new_blocking(flash),
        }
    }

    /// Releases the underlying `embassy-rp` blocking flash driver (`C-FREE`).
    pub fn free(self) -> Flash<'d, FLASH, Blocking, FLASH_SIZE> {
        self.inner
    }
}

impl<const FLASH_SIZE: usize> FlashPort for Rp2350Flash<'_, FLASH_SIZE> {
    fn geometry(&self) -> FlashGeometry {
        FlashGeometry {
            base_addr: FLASH_BASE as u32,
            total_size: FLASH_SIZE as u32,
            erase_size: ERASE_SIZE as u32,
            write_align: PAGE_SIZE as u32,
            read_align: 1,
        }
    }

    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), StorageError> {
        let len = u32::try_from(buf.len()).map_err(|_| StorageError::OutOfBounds)?;
        self.geometry().validate_read(offset, len)?;

        let addr = (FLASH_BASE as u32)
            .checked_add(offset)
            .ok_or(StorageError::OutOfBounds)?;

        // SAFETY:
        // 1. `validate_read` verified `offset + len <= FLASH_SIZE` within XIP
        //    mapped QSPI flash (`0x1000_0000..0x1000_0000 + FLASH_SIZE`).
        // 2. Exclusive `&self` borrowing of `Rp2350Flash` guarantees no
        //    concurrent `erase(&mut self)` or `program(&mut self)` executes
        //    while XIP memory is read.
        // 3. `embassy-rp` flushes the XIP cache before exiting `blocking_erase`
        //    and `blocking_write`, ensuring read coherence after writes.
        let xip_slice = unsafe { core::slice::from_raw_parts(addr as *const u8, buf.len()) };
        buf.copy_from_slice(xip_slice);
        Ok(())
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), StorageError> {
        self.geometry().validate_erase(offset, len)?;
        let end = offset.checked_add(len).ok_or(StorageError::OutOfBounds)?;
        trace!("Flash erase offset=0x{=u32:08x} len={=u32}", offset, len);

        self.inner
            .blocking_erase(offset, end)
            .map_err(map_flash_error)
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), StorageError> {
        let len = u32::try_from(data.len()).map_err(|_| StorageError::OutOfBounds)?;
        self.geometry().validate_program(offset, len)?;
        trace!("Flash program offset=0x{=u32:08x} len={=u32}", offset, len);

        self.inner
            .blocking_write(offset, data)
            .map_err(map_flash_error)
    }
}

#[inline]
const fn map_flash_error(err: flash::Error) -> StorageError {
    match err {
        flash::Error::OutOfBounds => StorageError::OutOfBounds,
        flash::Error::Unaligned => StorageError::Unaligned,
        flash::Error::InvalidCore | flash::Error::Other => StorageError::HardwareFault,
    }
}
