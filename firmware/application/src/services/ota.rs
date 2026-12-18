//! ============================================================================
//! File:        firmware/application/src/services/ota.rs
//! Module:      rp2350_ota_application::services::ota
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.3.1
//! Description: Transport-agnostic OTA middleware service performing CryptoPort
//!              self-test, read-only metadata audit, and trial confirmation.
//! Notes:       Isolated from Wi-Fi/TCP specifics; receives `TransportPort` in
//!              Phase 5D while enforcing INV-01 (no direct `MetaA`/`MetaB` writes).
//! ============================================================================

use core::fmt::Write as _;

use boot_contracts::{
    BootError, BootState, CryptoError, IMAGE_HEADER_SIZE, ImageHeader, SlotId, TransportError,
    UpdateOpState,
};
use boot_core::BootMetadataManager;
use defmt::{debug, error, info, trace, warn};
use embassy_executor::Spawner;
use embassy_futures::yield_now;
use embassy_time::Timer;
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::{Enabled, Sha256};
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::partitions::{
    PICO2W_FLASH_LAYOUT, PICO2W_FLASH_SIZE, PICO2W_TARGET_ID, SLOT_A_LOAD_ADDR, SLOT_B_LOAD_ADDR,
};
use platform_rp2350::transports::http::{
    HttpClientConfig, HttpResponseStream, HttpSocketBuffers, HttpUrl, parse_http_url,
};
use serde::Deserialize;
use static_cell::StaticCell;
use system_ports::{CryptoPort, FlashPort, Sha256Session, SystemControlPort, TransportPort};
use update_core::ApplicationConfirmation;

use crate::services::build_config;
use crate::services::console::ConsoleHandle;
use crate::services::network::NetworkHandle;

static HTTP_SOCK_BUFS: StaticCell<HttpSocketBuffers<2048, 1024>> = StaticCell::new();

#[derive(Deserialize)]
struct FeedManifest<'a> {
    manifest_version: u32,
    #[serde(borrow)]
    version: &'a str,
    security_version: u32,
    #[serde(borrow)]
    artifacts: FeedArtifacts<'a>,
}

#[derive(Deserialize)]
struct FeedArtifacts<'a> {
    #[serde(borrow)]
    slot_a: Option<FeedArtifact<'a>>,
    #[serde(borrow)]
    slot_b: Option<FeedArtifact<'a>>,
}

#[derive(Deserialize)]
struct FeedArtifact<'a> {
    #[serde(borrow)]
    file: &'a str,
    size: u64,
}

/// Cloneable handle representing the active OTA service for upper layers.
#[derive(Clone, Copy)]
pub struct OtaHandle;

/// Pluggable OTA application service grouped inside [`crate::services::SystemServices`].
pub struct OtaService;

impl OtaService {
    /// Spawns the cooperative OTA service task detached from network specifics.
    pub fn start(
        spawner: Spawner,
        crypto: Sha256<Enabled>,
        flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
        sys: Rp2350SystemControl<'static>,
        network: NetworkHandle,
        console: ConsoleHandle,
    ) -> OtaHandle {
        spawner.must_spawn(ota_service_task(crypto, flash, sys, network, console));
        OtaHandle
    }
}

#[embassy_executor::task]
async fn ota_service_task(
    mut crypto: Sha256<Enabled>,
    mut flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    mut sys: Rp2350SystemControl<'static>,
    network: NetworkHandle,
    console: ConsoleHandle,
) {
    let state = UpdateOpState::Idle;
    info!("OTA service task started (state={})", state);

    let crypto_ok = match run_crypto_selftest(&mut crypto).await {
        Ok(()) => {
            info!("CryptoPort SHA-256 boundary self-test passed (5/5 vectors)");
            console
                .log_line(format_args!("[app] CryptoPort self-test OK (5/5 vectors)"))
                .await;
            true
        }
        Err(err) => {
            error!("CryptoPort SHA-256 self-test failed: {}", err);
            console
                .log_line(format_args!("[app] CryptoPort self-test FAILED: {err:?}"))
                .await;
            false
        }
    };

    let mut active_slot = SlotId::SlotA;
    if crypto_ok {
        match inspect_boot_state(&flash) {
            Ok(Some(meta)) => {
                active_slot = match meta.boot_state {
                    BootState::Trial => meta.trial_slot.unwrap_or(meta.confirmed_slot),
                    _ => meta.confirmed_slot,
                };
                info!(
                    "Active boot metadata (read-only): seq={=u64}, state={}, slot={}, floor={=u32}",
                    meta.seq, meta.boot_state, meta.confirmed_slot, meta.anti_rollback_floor
                );
                console
                    .log_line(format_args!(
                        "[app] Metadata seq={} state={:?} confirmed={:?} floor={}",
                        meta.seq, meta.boot_state, meta.confirmed_slot, meta.anti_rollback_floor
                    ))
                    .await;

                if meta.boot_state == BootState::Trial {
                    if let Some(trial_slot) = meta.trial_slot {
                        confirm_active_trial(
                            &mut flash,
                            &mut sys,
                            &console,
                            trial_slot,
                            meta.seq,
                        )
                        .await;
                    }
                }
            }
            Ok(None) => {
                warn!("Boot metadata unprovisioned on flash (standalone/dev mode)");
                console
                    .log_line(format_args!(
                        "[app] Boot metadata unprovisioned (standalone dev mode)"
                    ))
                    .await;
            }
            Err(err) => {
                error!("Failed inspecting boot metadata: {}", err);
            }
        }
    }

    let manifest_url = build_config::OTA_MANIFEST_URL;
    if crypto_ok && !manifest_url.is_empty() {
        let _ = network.wait_ready().await;
        run_http_stream_probe_5b(&mut crypto, network, &console, active_slot, manifest_url).await;
    }

    loop {
        debug!("OTA service idle heartbeat (state={})", state);
        Timer::after_secs(10).await;
    }
}

fn inspect_boot_state(flash: &impl FlashPort) -> Result<Option<boot_core::BootMetadataState>, BootError> {
    PICO2W_FLASH_LAYOUT.validate(&flash.geometry())?;
    let mut mgr = BootMetadataManager::new(
        PICO2W_FLASH_LAYOUT.meta_a_offset,
        PICO2W_FLASH_LAYOUT.meta_b_offset,
    );
    match mgr.load(flash) {
        Ok(state) => Ok(Some(state)),
        Err(BootError::MetadataUnrecoverable) => Ok(None),
        Err(err) => Err(err),
    }
}

async fn confirm_active_trial(
    flash: &mut impl FlashPort,
    sys: &mut impl SystemControlPort,
    console: &ConsoleHandle,
    trial_slot: boot_contracts::SlotId,
    trial_seq: u64,
) {
    let slot_offset = PICO2W_FLASH_LAYOUT.slot_offset(trial_slot);
    let mut raw_header = [0u8; IMAGE_HEADER_SIZE];
    if let Err(err) = flash.read(slot_offset, &mut raw_header) {
        error!("Failed reading active TRIAL header: {}", err);
        return;
    }
    let header = ImageHeader::from_bytes(&raw_header);

    let staging = update_core::StagingConfig {
        staging_slot: trial_slot.other(),
        staging_offset: PICO2W_FLASH_LAYOUT.slot_offset(trial_slot.other()),
        staging_max_size: PICO2W_FLASH_LAYOUT.slot_size,
        update_request_offset: PICO2W_FLASH_LAYOUT.update_request_offset,
    };

    match ApplicationConfirmation::submit_confirmation(
        flash,
        &staging,
        trial_slot,
        trial_seq,
        header.image_size,
        header.sha256,
    ) {
        Ok(_) => {
            info!(
                "Local health checks passed; submitted ConfirmTrial (seq={=u64}) for {} and resetting",
                trial_seq, trial_slot
            );
            console
                .log_line(format_args!(
                    "[app] Local checks passed; confirming TRIAL seq={trial_seq} for {trial_slot:?} via reset"
                ))
                .await;
            sys.request_reset();
        }
        Err(err) => {
            error!("Failed submitting ConfirmTrial request: {}", err);
        }
    }
}

/// Verifies `CryptoPort` across 0, 3, 55, 56, and 128-byte boundaries while
/// yielding cooperatively between streamed chunks so user tasks are not starved.
async fn run_crypto_selftest<C: CryptoPort>(crypto: &mut C) -> Result<(), CryptoError> {
    const VEC_EMPTY: [u8; 32] = [
        0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9,
        0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52,
        0xb8, 0x55,
    ];
    const VEC_ABC: [u8; 32] = [
        0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22,
        0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00,
        0x15, 0xad,
    ];
    const VEC_55A: [u8; 32] = [
        0x9f, 0x43, 0x90, 0xf8, 0xd3, 0x0c, 0x2d, 0xd9, 0x2e, 0xc9, 0xf0, 0x95, 0xb6, 0x5e, 0x2b,
        0x9a, 0xe9, 0xb0, 0xa9, 0x25, 0xa5, 0x25, 0x8e, 0x24, 0x1c, 0x9f, 0x1e, 0x91, 0x0f, 0x73,
        0x43, 0x18,
    ];
    const VEC_56A: [u8; 32] = [
        0xb3, 0x54, 0x39, 0xa4, 0xac, 0x6f, 0x09, 0x48, 0xb6, 0xd6, 0xf9, 0xe3, 0xc6, 0xaf, 0x0f,
        0x5f, 0x59, 0x0c, 0xe2, 0x0f, 0x1b, 0xde, 0x70, 0x90, 0xef, 0x79, 0x70, 0x68, 0x6e, 0xc6,
        0x73, 0x8a,
    ];
    const VEC_128A: [u8; 32] = [
        0x68, 0x36, 0xcf, 0x13, 0xba, 0xc4, 0x00, 0xe9, 0x10, 0x50, 0x71, 0xcd, 0x6a, 0xf4, 0x70,
        0x84, 0xdf, 0xac, 0xad, 0x4e, 0x5e, 0x30, 0x2c, 0x94, 0xbf, 0xed, 0x24, 0xe0, 0x13, 0xaf,
        0xb7, 0x3e,
    ];

    let a_55 = [b'a'; 55];
    let a_56 = [b'a'; 56];
    let a_128 = [b'a'; 128];

    let cases: [(&str, &[u8], &[u8; 32]); 5] = [
        ("empty", b"", &VEC_EMPTY),
        ("abc", b"abc", &VEC_ABC),
        ("55xA", &a_55, &VEC_55A),
        ("56xA", &a_56, &VEC_56A),
        ("128xA", &a_128, &VEC_128A),
    ];

    for (label, input, expected) in cases {
        let mut hasher = crypto.start_sha256()?;
        for chunk in input.chunks(16) {
            hasher.update(chunk)?;
            yield_now().await;
        }
        let digest = hasher.finalize()?;
        if &digest != expected {
            warn!(
                "SHA-256 mismatch for {=str}: got={=[u8]:x} expected={=[u8]:x}",
                label, digest, *expected
            );
            return Err(CryptoError::DigestMismatch);
        }
        trace!(
            "SHA-256 vector {=str} ({=usize} B) verified",
            label,
            input.len()
        );
    }

    Ok(())
}

struct FixedPathBuf {
    buf: [u8; 128],
    len: usize,
}

impl FixedPathBuf {
    fn new() -> Self {
        Self {
            buf: [0u8; 128],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("/")
    }
}

impl core::fmt::Write for FixedPathBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

fn resolve_relative_path<'a>(base_path: &str, file: &str, out: &'a mut FixedPathBuf) -> Result<&'a str, TransportError> {
    if file.starts_with('/') {
        write!(out, "{file}").map_err(|_| TransportError::InvalidFrame)?;
        return Ok(out.as_str());
    }
    let prefix = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    write!(out, "{prefix}{file}").map_err(|_| TransportError::InvalidFrame)?;
    Ok(out.as_str())
}

/// Phase 5B LAN probe: fetches `manifest.json` and verifies an inactive-slot
/// `.ota.bin` stream over `TransportPort` + hardware SHA-256 without writing flash.
async fn run_http_stream_probe_5b(
    crypto: &mut Sha256<Enabled>,
    network: NetworkHandle,
    console: &ConsoleHandle,
    active_slot: SlotId,
    manifest_url_str: &str,
) {
    let Ok(manifest_url) = parse_http_url(manifest_url_str) else {
        warn!("Invalid OTA_MANIFEST_URL: {=str}", manifest_url_str);
        return;
    };

    let sock_bufs = HTTP_SOCK_BUFS.init(HttpSocketBuffers::new());
    let mut hdr_buf = [0u8; 1024];
    let mut manifest_buf = [0u8; 1024];
    let cfg = HttpClientConfig::default();

    console
        .log_line(format_args!("[ota-5b] Fetching {manifest_url_str}"))
        .await;

    let manifest_len = {
        let mut stream = match HttpResponseStream::open(
            network.stack(),
            manifest_url,
            sock_bufs,
            &mut hdr_buf,
            cfg,
            false,
        )
        .await
        {
            Ok(s) => s,
            Err(err) => {
                warn!("HTTP manifest open failed: {}", err);
                console
                    .log_line(format_args!("[ota-5b] Manifest fetch FAILED: {err:?}"))
                    .await;
                return;
            }
        };

        match stream.read_all_bounded(&mut manifest_buf).await {
            Ok(n) => n,
            Err(err) => {
                warn!("HTTP manifest read failed: {}", err);
                console
                    .log_line(format_args!("[ota-5b] Manifest read FAILED: {err:?}"))
                    .await;
                return;
            }
        }
    };

    let Ok((manifest, _)) = serde_json_core::from_slice::<FeedManifest<'_>>(&manifest_buf[..manifest_len]) else {
        warn!("Failed parsing manifest.json ({=usize} B)", manifest_len);
        console
            .log_line(format_args!("[ota-5b] Manifest JSON parse FAILED"))
            .await;
        return;
    };

    let target_slot = active_slot.other();
    let artifact = match target_slot {
        SlotId::SlotA => manifest.artifacts.slot_a.as_ref(),
        SlotId::SlotB => manifest.artifacts.slot_b.as_ref(),
    };
    let Some(artifact) = artifact else {
        warn!("Manifest missing artifact for inactive slot {}", target_slot);
        return;
    };

    info!(
        "Manifest v{=u32}: version={=str}, sec_ver={=u32}, candidate={} ({=str}, {=u64} B)",
        manifest.manifest_version,
        manifest.version,
        manifest.security_version,
        target_slot,
        artifact.file,
        artifact.size
    );

    let mut path_buf = FixedPathBuf::new();
    let Ok(artifact_path) = resolve_relative_path(manifest_url.path, artifact.file, &mut path_buf) else {
        warn!("Artifact path overflowed buffer");
        return;
    };
    let artifact_url = HttpUrl {
        host: manifest_url.host,
        port: manifest_url.port,
        path: artifact_path,
    };

    let mut bin_stream = match HttpResponseStream::open(
        network.stack(),
        artifact_url,
        sock_bufs,
        &mut hdr_buf,
        cfg,
        true,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            warn!("Artifact HTTP open failed: {}", err);
            console
                .log_line(format_args!("[ota-5b] Artifact open FAILED: {err:?}"))
                .await;
            return;
        }
    };

    match verify_ota_stream(&mut bin_stream, crypto, target_slot).await {
        Ok((hdr, total_bytes)) => {
            info!(
                "Phase 5B stream verified OK: slot={}, ver={=u16}.{=u16}.{=u16}, sec_ver={=u32}, total={=u64} B, sha256=MATCH (flash untouched)",
                target_slot,
                hdr.version.major,
                hdr.version.minor,
                hdr.version.patch,
                hdr.security_version,
                total_bytes
            );
            console
                .log_line(format_args!(
                    "[ota-5b] Stream verified OK (file={} ver={}.{}.{} total={} B sha256=MATCH flash_untouched=true)",
                    artifact.file,
                    hdr.version.major,
                    hdr.version.minor,
                    hdr.version.patch,
                    total_bytes
                ))
                .await;
        }
        Err(err) => {
            warn!(
                "Phase 5B stream check FAILED after {=u64} B: {}",
                bin_stream.bytes_read(),
                err
            );
            console
                .log_line(format_args!(
                    "[ota-5b] Stream check FAILED at {} B: {err:?}",
                    bin_stream.bytes_read()
                ))
                .await;
        }
    }
}

#[derive(Debug, Clone, Copy, defmt::Format)]
enum StreamCheckError {
    Transport(TransportError),
    Crypto(CryptoError),
    InvalidHeader(BootError),
    LoadAddrMismatch,
    LengthMismatch,
    DigestMismatch,
}

async fn verify_ota_stream<T: TransportPort, C: CryptoPort>(
    transport: &mut T,
    crypto: &mut C,
    expected_slot: SlotId,
) -> Result<(ImageHeader, u64), StreamCheckError> {
    let mut raw_header = [0u8; IMAGE_HEADER_SIZE];
    let mut header_pos = 0usize;
    let mut hasher = crypto.start_sha256().map_err(StreamCheckError::Crypto)?;
    let mut payload_bytes = 0u64;
    let mut buf = [0u8; 512];

    loop {
        let n = transport
            .next_chunk(&mut buf)
            .await
            .map_err(StreamCheckError::Transport)?;
        if n == 0 {
            break;
        }

        let mut slice = &buf[..n];
        if header_pos < IMAGE_HEADER_SIZE {
            let take = (IMAGE_HEADER_SIZE - header_pos).min(slice.len());
            raw_header[header_pos..header_pos + take].copy_from_slice(&slice[..take]);
            header_pos += take;
            slice = &slice[take..];
        }

        if !slice.is_empty() {
            hasher.update(slice).map_err(StreamCheckError::Crypto)?;
            payload_bytes += slice.len() as u64;
        }
        yield_now().await;
    }

    if header_pos < IMAGE_HEADER_SIZE {
        return Err(StreamCheckError::LengthMismatch);
    }

    let header = ImageHeader::from_bytes(&raw_header);
    header
        .validate_structure(PICO2W_TARGET_ID)
        .map_err(StreamCheckError::InvalidHeader)?;

    let expected_load_addr = match expected_slot {
        SlotId::SlotA => SLOT_A_LOAD_ADDR,
        SlotId::SlotB => SLOT_B_LOAD_ADDR,
    };
    if header.load_addr != expected_load_addr {
        return Err(StreamCheckError::LoadAddrMismatch);
    }
    if payload_bytes != header.image_size as u64 {
        return Err(StreamCheckError::LengthMismatch);
    }

    let digest = hasher.finalize().map_err(StreamCheckError::Crypto)?;
    if digest != header.sha256 {
        return Err(StreamCheckError::DigestMismatch);
    }

    Ok((header, IMAGE_HEADER_SIZE as u64 + payload_bytes))
}
