//! ============================================================================
//! File:        crates/update-core/src/confirmation.rs
//! Module:      update_core::confirmation
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Application trial health reporting (`ApplicationConfirmation`)
//!              emitting untrusted `ConfirmTrial` descriptors (ARCH-ADR-05).
//! Notes:       Requires controlled reset so `BootManager` commits `CONFIRMED`.
//! ============================================================================

use boot_contracts::{SlotId, UpdateError, UpdateRequest};
use system_ports::FlashPort;

use crate::staging::{ImageManager, StagingConfig};

/// Submits trial health confirmation requests from the Application Environment.
pub struct ApplicationConfirmation;

impl ApplicationConfirmation {
    /// Writes a [`UpdateRequest::confirm_trial`] descriptor into the untrusted
    /// update request sector after the running trial passes application health checks.
    pub fn submit_confirmation(
        flash: &mut impl FlashPort,
        staging: &StagingConfig,
        running_slot: SlotId,
        image_size: u32,
        image_sha256: [u8; 32],
    ) -> Result<UpdateRequest, UpdateError> {
        let images = ImageManager::new(*staging);
        let req = UpdateRequest::confirm_trial(running_slot, image_size, image_sha256);
        images.write_update_request(flash, &req)?;
        Ok(req)
    }
}
