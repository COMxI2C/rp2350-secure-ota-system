//! ============================================================================
//! File:        crates/update-core/src/staging.rs
//! Module:      update_core::staging
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Bounded candidate staging (`ImageManager`) and page-aligned
//!              transfer session tracking (`SessionCore`).
//! Notes:       Enforces strict staging slot bounds (INV-04) and exact byte
//!              completeness (INV-01) using fixed stack buffers.
//! ============================================================================

use boot_contracts::{
    IMAGE_HEADER_SIZE, SlotId, StorageError, TransportError, UPDATE_REQUEST_SIZE, UpdateError,
    UpdateRequest,
};
use system_ports::FlashPort;

/// Maximum flash `write_align` supported for bounded staging buffers.
const MAX_WRITE_ALIGN: usize = 256;

/// Non-overlapping staging and untrusted handoff offsets supplied to `update-core`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct StagingConfig {
    pub staging_slot: SlotId,
    pub staging_offset: u32,
    pub staging_max_size: u32,
    pub update_request_offset: u32,
}

/// Manages erase/program operations strictly within the assigned staging slot (`INV-04`).
pub struct ImageManager {
    config: StagingConfig,
}

impl ImageManager {
    /// Creates an [`ImageManager`] confined to `config`.
    pub const fn new(config: StagingConfig) -> Self {
        Self { config }
    }

    /// Returns the staging configuration.
    pub const fn config(&self) -> &StagingConfig {
        &self.config
    }

    /// Validates staging bounds, flash alignment, and non-overlap with `UpdateRequest`.
    pub fn validate_staging_region(
        &self,
        flash: &impl FlashPort,
        total_bytes: u32,
    ) -> Result<u32, UpdateError> {
        if total_bytes < IMAGE_HEADER_SIZE as u32 || total_bytes > self.config.staging_max_size {
            return Err(UpdateError::ImageTooLarge);
        }

        let geom = flash.geometry();
        if geom.erase_size == 0 || geom.write_align == 0 || geom.write_align as usize > MAX_WRITE_ALIGN
        {
            return Err(UpdateError::Storage(StorageError::Unaligned));
        }
        if !self.config.staging_offset.is_multiple_of(geom.erase_size)
            || !self.config.staging_max_size.is_multiple_of(geom.erase_size)
        {
            return Err(UpdateError::Storage(StorageError::Unaligned));
        }

        // Prevent staging region from overlapping update request region.
        let staging_end = self
            .config
            .staging_offset
            .checked_add(self.config.staging_max_size)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        let req_end = self
            .config
            .update_request_offset
            .checked_add(geom.erase_size)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        if self.config.staging_offset < req_end && self.config.update_request_offset < staging_end
        {
            return Err(UpdateError::Storage(StorageError::OutOfBounds));
        }

        let erase_len = total_bytes
            .div_ceil(geom.erase_size)
            .checked_mul(geom.erase_size)
            .ok_or(UpdateError::ImageTooLarge)?;
        if erase_len > self.config.staging_max_size {
            return Err(UpdateError::ImageTooLarge);
        }

        Ok(geom.erase_size)
    }

    /// Erases a single `erase_size` sector inside the staging slot on demand.
    pub fn erase_staging_sector(
        &self,
        flash: &mut impl FlashPort,
        sector_rel_offset: u32,
    ) -> Result<(), UpdateError> {
        let erase_size = flash.geometry().erase_size;
        if erase_size == 0 || !sector_rel_offset.is_multiple_of(erase_size) {
            return Err(UpdateError::Storage(StorageError::Unaligned));
        }
        let end_rel = sector_rel_offset
            .checked_add(erase_size)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        if end_rel > self.config.staging_max_size {
            return Err(UpdateError::ImageTooLarge);
        }
        let phys_offset = self
            .config
            .staging_offset
            .checked_add(sector_rel_offset)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        flash.erase(phys_offset, erase_size)?;
        Ok(())
    }

    /// Erases only the sectors needed for `total_bytes` inside the staging slot.
    pub fn prepare_staging(
        &self,
        flash: &mut impl FlashPort,
        total_bytes: u32,
    ) -> Result<(), UpdateError> {
        let erase_size = self.validate_staging_region(flash, total_bytes)?;
        let erase_len = total_bytes.div_ceil(erase_size) * erase_size;
        flash.erase(self.config.staging_offset, erase_len)?;
        Ok(())
    }

    /// Programs a `write_align`-aligned page strictly inside the staging slot.
    pub fn write_staging_page(
        &self,
        flash: &mut impl FlashPort,
        rel_offset: u32,
        data: &[u8],
    ) -> Result<(), UpdateError> {
        let len = u32::try_from(data.len()).map_err(|_| UpdateError::ImageTooLarge)?;
        let end_rel = rel_offset
            .checked_add(len)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        if end_rel > self.config.staging_max_size {
            return Err(UpdateError::ImageTooLarge);
        }

        let phys_offset = self
            .config
            .staging_offset
            .checked_add(rel_offset)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        flash.program(phys_offset, data)?;
        Ok(())
    }

    /// Writes an untrusted [`UpdateRequest`] handoff record into its dedicated sector.
    pub fn write_update_request(
        &self,
        flash: &mut impl FlashPort,
        request: &UpdateRequest,
    ) -> Result<(), UpdateError> {
        let geom = flash.geometry();
        let write_align = geom.write_align as usize;
        if write_align == 0 || write_align > MAX_WRITE_ALIGN {
            return Err(UpdateError::Storage(StorageError::Unaligned));
        }
        let prog_len = UPDATE_REQUEST_SIZE.div_ceil(write_align) * write_align;
        if prog_len > MAX_WRITE_ALIGN {
            return Err(UpdateError::Storage(StorageError::Unaligned));
        }

        flash.erase(self.config.update_request_offset, geom.erase_size)?;
        let mut page = [0xFFu8; MAX_WRITE_ALIGN];
        page[..UPDATE_REQUEST_SIZE].copy_from_slice(&request.to_bytes());
        flash.program(self.config.update_request_offset, &page[..prog_len])?;
        Ok(())
    }
}

/// Tracks individual transfer progress and page-aligned buffering (`SessionCore`).
pub struct SessionCore {
    expected_total_bytes: u32,
    bytes_received: u32,
    write_cursor: u32,
    erase_size: u32,
    erased_until: u32,
    write_align: usize,
    page_buf: [u8; MAX_WRITE_ALIGN],
    page_fill: usize,
}

impl SessionCore {
    /// Initializes an idle transfer session.
    pub const fn new() -> Self {
        Self {
            expected_total_bytes: 0,
            bytes_received: 0,
            write_cursor: 0,
            erase_size: 4096,
            erased_until: 0,
            write_align: MAX_WRITE_ALIGN,
            page_buf: [0xFF; MAX_WRITE_ALIGN],
            page_fill: 0,
        }
    }

    /// Starts a transfer session and validates the staging slot without bulk-erasing.
    ///
    /// Sectors are erased on demand in [`Self::push_bytes`] / [`Self::finish`] so
    /// XIP flash pauses remain bounded per sector (`4 KiB`) instead of stalling
    /// network interrupts for the entire image duration.
    pub fn begin(
        &mut self,
        flash: &mut impl FlashPort,
        images: &ImageManager,
        expected_total_bytes: u32,
    ) -> Result<(), UpdateError> {
        let write_align = flash.geometry().write_align as usize;
        if write_align == 0 || write_align > MAX_WRITE_ALIGN {
            return Err(UpdateError::Storage(StorageError::Unaligned));
        }
        let erase_size = images.validate_staging_region(flash, expected_total_bytes)?;

        self.expected_total_bytes = expected_total_bytes;
        self.bytes_received = 0;
        self.write_cursor = 0;
        self.erase_size = erase_size;
        self.erased_until = 0;
        self.write_align = write_align;
        self.page_buf = [0xFF; MAX_WRITE_ALIGN];
        self.page_fill = 0;
        Ok(())
    }

    fn flush_current_page(
        &mut self,
        flash: &mut impl FlashPort,
        images: &ImageManager,
    ) -> Result<(), UpdateError> {
        let page_end = self
            .write_cursor
            .checked_add(self.write_align as u32)
            .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        while page_end > self.erased_until {
            images.erase_staging_sector(flash, self.erased_until)?;
            self.erased_until = self
                .erased_until
                .checked_add(self.erase_size)
                .ok_or(UpdateError::Storage(StorageError::OutOfBounds))?;
        }

        images.write_staging_page(
            flash,
            self.write_cursor,
            &self.page_buf[..self.write_align],
        )?;
        self.write_cursor = page_end;
        self.page_buf = [0xFF; MAX_WRITE_ALIGN];
        self.page_fill = 0;
        Ok(())
    }

    /// Appends received payload bytes and flushes complete aligned pages to flash.
    pub fn push_bytes(
        &mut self,
        flash: &mut impl FlashPort,
        images: &ImageManager,
        chunk: &[u8],
    ) -> Result<(), UpdateError> {
        let chunk_len = u32::try_from(chunk.len()).map_err(|_| UpdateError::ImageTooLarge)?;
        let next_total = self
            .bytes_received
            .checked_add(chunk_len)
            .ok_or(UpdateError::ImageTooLarge)?;
        if next_total > self.expected_total_bytes {
            return Err(UpdateError::ImageTooLarge);
        }

        let mut pos = 0;
        while pos < chunk.len() {
            let space = self.write_align - self.page_fill;
            let take = space.min(chunk.len() - pos);
            self.page_buf[self.page_fill..self.page_fill + take]
                .copy_from_slice(&chunk[pos..pos + take]);
            self.page_fill += take;
            pos += take;

            if self.page_fill == self.write_align {
                self.flush_current_page(flash, images)?;
            }
        }

        self.bytes_received = next_total;
        Ok(())
    }

    /// Flushes any trailing partial page (`0xFF` padded) and enforces exact
    /// transfer completeness (`INV-01`).
    pub fn finish(
        &mut self,
        flash: &mut impl FlashPort,
        images: &ImageManager,
    ) -> Result<(), UpdateError> {
        if self.bytes_received != self.expected_total_bytes {
            return Err(UpdateError::Transport(TransportError::InvalidFrame));
        }

        if self.page_fill > 0 {
            self.flush_current_page(flash, images)?;
        }

        Ok(())
    }

    /// Returns total bytes accepted in the current session.
    pub const fn bytes_received(&self) -> u32 {
        self.bytes_received
    }
}

impl Default for SessionCore {
    fn default() -> Self {
        Self::new()
    }
}
