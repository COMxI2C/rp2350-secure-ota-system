//! ============================================================================
//! File:        firmware/application/src/services/ota_source.rs
//! Module:      rp2350_ota_application::services::ota_source
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.1.0
//! Description: Interchangeable OTA entry-point contract (`OtaUpdateSource`).
//!              Implement this trait to replace GitHub Releases + HTTPS with a
//!              custom HTTP server, MQTT, UART, USB, or BLE update source
//!              without altering `OtaService`, `update-core`, `boot-core`, or
//!              your application logic.
//! Notes:       Trust boundary: any metadata or bytes returned by an
//!              `OtaUpdateSource` are untrusted advisory inputs. Authenticity,
//!              anti-rollback, and boot eligibility remain strictly enforced by
//!              `PreflightHeaderTransport`, `UpdateCoordinator`, and the Stage 2
//!              bootloader (`BootVerification`).
//! ============================================================================

use boot_contracts::{SemVer, SlotId, TransportError, UpdateError, UpdateRequest};
use system_ports::TransportPort;

/// Maximum stack-allocated locator string length (e.g. relative artifact path or topic).
pub const MAX_LOCATOR_LEN: usize = 160;

/// Trusted identity of the currently confirmed firmware running on the MCU.
#[derive(Debug, Clone, Copy)]
pub struct ActiveFirmwareInfo {
    pub slot: SlotId,
    pub version: SemVer,
    #[allow(dead_code)]
    pub security_version: u32,
    pub anti_rollback_floor: u32,
}

/// Advisory update offer discovered by an [`OtaUpdateSource`].
#[derive(Debug, Clone, Copy)]
pub struct CandidateOffer {
    pub target_slot: SlotId,
    pub version: SemVer,
    pub security_version: u32,
    pub total_bytes: u32,
    locator: [u8; MAX_LOCATOR_LEN],
    locator_len: usize,
}

impl CandidateOffer {
    /// Builds a candidate offer backed by a bounded stack locator string.
    pub fn new(
        target_slot: SlotId,
        version: SemVer,
        security_version: u32,
        total_bytes: u32,
        locator_str: &str,
    ) -> Result<Self, TransportError> {
        let bytes = locator_str.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_LOCATOR_LEN {
            return Err(TransportError::InvalidFrame);
        }
        let mut locator = [0u8; MAX_LOCATOR_LEN];
        locator[..bytes.len()].copy_from_slice(bytes);
        Ok(Self {
            target_slot,
            version,
            security_version,
            total_bytes,
            locator,
            locator_len: bytes.len(),
        })
    }

    /// Returns the source-specific locator (e.g. filename, path, or stream ID).
    pub fn locator(&self) -> &str {
        core::str::from_utf8(&self.locator[..self.locator_len]).unwrap_or("")
    }
}

/// Error surfaced while opening or streaming an update candidate from an [`OtaUpdateSource`].
#[derive(Debug, Clone, Copy)]
pub enum OtaSourceError {
    Transport(TransportError),
    Update(UpdateError),
}

/// Callback implemented by [`crate::services::ota`] to validate the 128-byte
/// `ImageHeader` in flight and stage payload chunks into `UpdateCoordinator`.
pub trait CandidateStreamConsumer {
    /// Consumes a raw `TransportPort` byte stream for a framed `.ota.bin` candidate.
    async fn consume<T: TransportPort>(&mut self, stream: T) -> Result<UpdateRequest, UpdateError>;
}

/// Pluggable front door ("puerta de entrada") for OTA update discovery and transport.
///
/// # How to swap update origins
/// 1. Create a module implementing `OtaUpdateSource` (e.g. `mqtt_source.rs`,
///    `uart_source.rs`, or a custom REST server adapter).
/// 2. Change `ActiveOtaSource` / construction in `firmware/application/src/services/mod.rs`.
/// 3. Keep `ota.rs`, `update-core`, `boot-core`, and `app.rs` untouched.
pub trait OtaUpdateSource {
    /// Checks whether an eligible update exists relative to `active`.
    ///
    /// Return `Ok(None)` when the device is already up-to-date.
    async fn check_for_update(
        &mut self,
        active: &ActiveFirmwareInfo,
    ) -> Result<Option<CandidateOffer>, TransportError>;

    /// Opens a transport stream for `offer` and hands it to `consumer`.
    async fn stream_candidate<C: CandidateStreamConsumer>(
        &mut self,
        offer: &CandidateOffer,
        consumer: C,
    ) -> Result<UpdateRequest, OtaSourceError>;
}
