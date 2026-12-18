//! ============================================================================
//! File:        firmware/application/src/services/ota.rs
//! Module:      rp2350_ota_application::services::ota
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.4.0
//! Description: Transport-agnostic OTA middleware service performing CryptoPort
//!              self-test, metadata audit, manifest polling, incremental
//!              A/B staging via `UpdateCoordinator`, and TRIAL confirmation.
//! Notes:       Enforces INV-01 (no direct `MetaA`/`MetaB` writes) and early
//!              header validation before erasing any staging sector.
//! ============================================================================

use core::fmt::Write as _;

use boot_contracts::{
    BootError, BootState, CryptoError, IMAGE_HEADER_SIZE, ImageHeader, SemVer, SlotId,
    TransportError, UpdateError, UpdateOpState,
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
    DEFAULT_PUBLIC_KEY_ID, PICO2W_FLASH_LAYOUT, PICO2W_FLASH_SIZE, PICO2W_TARGET_ID,
    SLOT_A_LOAD_ADDR, SLOT_B_LOAD_ADDR,
};
use platform_rp2350::transports::http::{
    HttpClientBuffers, HttpClientConfig, HttpResponseReader, HttpScheme, StreamError,
    fetch_url_bounded, parse_http_url, stream_url_with_transport,
};
use platform_rp2350::transports::sntp;
use serde::Deserialize;
use static_cell::StaticCell;
use system_ports::{CryptoPort, FlashPort, Sha256Session, SystemControlPort, TransportPort};
#[cfg(not(feature = "fault-hang-trial"))]
use update_core::ApplicationConfirmation;
use update_core::{StagingConfig, UpdateConfig, UpdateCoordinator};

use crate::services::console::ConsoleHandle;
use crate::services::network::NetworkHandle;
use crate::services::{build_config, pubkey_config};

static HTTP_CLIENT_BUFS: StaticCell<HttpClientBuffers<2048, 1024>> = StaticCell::new();

#[derive(Deserialize)]
struct FeedManifest<'a> {
    manifest_version: u32,
    #[serde(borrow)]
    target_id: &'a str,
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

    let mut active_context: Option<(SlotId, SemVer, u32)> = None;
    if crypto_ok {
        match inspect_boot_state(&flash) {
            Ok(Some(meta)) => {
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
                } else if meta.boot_state == BootState::Confirmed {
                    match read_active_slot_header(&flash, meta.confirmed_slot) {
                        Ok(hdr) => {
                            info!(
                                "Active firmware header: slot={}, ver={=u16}.{=u16}.{=u16}, sec_ver={=u32}",
                                meta.confirmed_slot,
                                hdr.version.major,
                                hdr.version.minor,
                                hdr.version.patch,
                                hdr.security_version
                            );
                            console
                                .log_line(format_args!(
                                    "[ota] Active image {:?} v{}.{}.{} (sec_ver={})",
                                    meta.confirmed_slot,
                                    hdr.version.major,
                                    hdr.version.minor,
                                    hdr.version.patch,
                                    hdr.security_version
                                ))
                                .await;
                            active_context = Some((
                                meta.confirmed_slot,
                                hdr.version,
                                meta.anti_rollback_floor,
                            ));
                        }
                        Err(err) => {
                            error!("Failed reading active slot header: {}", err);
                        }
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
    let poll_secs = build_config::OTA_POLL_INTERVAL_SECS;

    if let Some((active_slot, active_ver, floor)) = active_context
        && !manifest_url.is_empty()
        && pubkey_config::OTA_SIGNING_PUBKEY_CONFIGURED
    {
        let client_bufs = HTTP_CLIENT_BUFS.init(HttpClientBuffers::new());
        let mut reported_up_to_date = false;

        loop {
            let _ = network.wait_ready().await;
            poll_and_apply_update(
                &mut flash,
                &mut crypto,
                &mut sys,
                network,
                &console,
                client_bufs,
                active_slot,
                active_ver,
                floor,
                manifest_url,
                &mut reported_up_to_date,
            )
            .await;

            Timer::after_secs(poll_secs).await;
        }
    }

    if !pubkey_config::OTA_SIGNING_PUBKEY_CONFIGURED {
        warn!("OTA public key not provisioned; remote updates disabled");
    }

    loop {
        debug!("OTA service idle heartbeat (state={})", state);
        Timer::after_secs(10).await;
    }
}

fn read_active_slot_header(flash: &impl FlashPort, slot: SlotId) -> Result<ImageHeader, BootError> {
    let slot_offset = PICO2W_FLASH_LAYOUT.slot_offset(slot);
    let mut raw_header = [0u8; IMAGE_HEADER_SIZE];
    flash.read(slot_offset, &mut raw_header)?;
    let header = ImageHeader::from_bytes(&raw_header);
    header.validate_structure(PICO2W_TARGET_ID)?;
    Ok(header)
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
    #[cfg(feature = "fault-hang-trial")]
    {
        let _ = (flash, sys, trial_slot, trial_seq);
        warn!("fault-hang-trial active: withholding ConfirmTrial to trigger watchdog rollback");
        console
            .log_line(format_args!(
                "[fault-test] Simulating TRIAL hang for {trial_slot:?} seq={trial_seq}; waiting for watchdog"
            ))
            .await;
        loop {
            Timer::after_secs(60).await;
        }
    }

    #[cfg(not(feature = "fault-hang-trial"))]
    {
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

fn parse_semver(raw: &str) -> Option<SemVer> {
    let mut parts = raw.trim().split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts.next()?.parse::<u16>().ok()?;
    let patch = parts.next()?.parse::<u16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer::new(major, minor, patch))
}

/// Validates the 128-byte [`ImageHeader`] in-flight before `UpdateCoordinator`
/// erases or programs sector 0 of the staging slot.
struct PreflightHeaderTransport<'a, T: TransportPort> {
    inner: &'a mut T,
    expected_total_bytes: u32,
    expected_load_addr: u32,
    active_ver: SemVer,
    floor: u32,
    hdr: [u8; IMAGE_HEADER_SIZE],
    hdr_checked: bool,
    hdr_sent: usize,
}

impl<'a, T: TransportPort> PreflightHeaderTransport<'a, T> {
    fn new(
        inner: &'a mut T,
        expected_total_bytes: u32,
        expected_load_addr: u32,
        active_ver: SemVer,
        floor: u32,
    ) -> Self {
        Self {
            inner,
            expected_total_bytes,
            expected_load_addr,
            active_ver,
            floor,
            hdr: [0u8; IMAGE_HEADER_SIZE],
            hdr_checked: false,
            hdr_sent: 0,
        }
    }
}

impl<T: TransportPort> TransportPort for PreflightHeaderTransport<'_, T> {
    async fn next_chunk(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        if buf.is_empty() {
            return Ok(0);
        }

        if !self.hdr_checked {
            let mut pos = 0usize;
            while pos < IMAGE_HEADER_SIZE {
                let n = self.inner.next_chunk(&mut self.hdr[pos..]).await?;
                if n == 0 {
                    return Err(TransportError::InvalidFrame);
                }
                pos += n;
            }

            let header = ImageHeader::from_bytes(&self.hdr);
            if header.validate_structure(PICO2W_TARGET_ID).is_err()
                || header.load_addr != self.expected_load_addr
                || header.public_key_id != DEFAULT_PUBLIC_KEY_ID
                || header.version <= self.active_ver
                || header.security_version < self.floor
                || header.image_size.checked_add(IMAGE_HEADER_SIZE as u32)
                    != Some(self.expected_total_bytes)
            {
                warn!("Preflight rejected candidate ImageHeader before staging erase");
                return Err(TransportError::InvalidFrame);
            }
            self.hdr_checked = true;
        }

        if self.hdr_sent < IMAGE_HEADER_SIZE {
            let avail = &self.hdr[self.hdr_sent..];
            let copy_len = avail.len().min(buf.len());
            buf[..copy_len].copy_from_slice(&avail[..copy_len]);
            self.hdr_sent += copy_len;
            return Ok(copy_len);
        }

        self.inner.next_chunk(buf).await
    }
}

#[allow(clippy::too_many_arguments)]
async fn poll_and_apply_update(
    flash: &mut Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    crypto: &mut Sha256<Enabled>,
    sys: &mut Rp2350SystemControl<'static>,
    network: NetworkHandle,
    console: &ConsoleHandle,
    client_bufs: &mut HttpClientBuffers<2048, 1024>,
    active_slot: SlotId,
    active_ver: SemVer,
    floor: u32,
    manifest_url_str: &str,
    reported_up_to_date: &mut bool,
) {
    let Ok(manifest_url) = parse_http_url(manifest_url_str) else {
        warn!("Invalid OTA_MANIFEST_URL: {=str}", manifest_url_str);
        return;
    };

    if manifest_url.scheme == HttpScheme::Https && !sntp::is_time_synced() {
        match sntp::sync_sntp_time(network.stack()).await {
            Ok(unix_secs) => {
                info!("SNTP UTC time synced (unix={=u64})", unix_secs);
                console
                    .log_line(format_args!("[ota] SNTP synced (unix={unix_secs})"))
                    .await;
            }
            Err(err) => {
                warn!("SNTP sync failed ({}); deferring HTTPS poll", err);
                return;
            }
        }
    }

    let mut manifest_buf = [0u8; 1024];
    let cfg = HttpClientConfig::default();
    let tls_seed = network.tls_seed();

    let manifest_len = match fetch_url_bounded(
        network.stack(),
        tls_seed,
        manifest_url_str,
        client_bufs,
        &mut manifest_buf,
        cfg,
    )
    .await
    {
        Ok(n) => n,
        Err(err) => {
            warn!("OTA manifest poll failed: {}", err);
            return;
        }
    };

    let Ok((manifest, _)) =
        serde_json_core::from_slice::<FeedManifest<'_>>(&manifest_buf[..manifest_len])
    else {
        warn!("Failed parsing manifest.json ({=usize} B)", manifest_len);
        return;
    };

    if manifest.manifest_version != 1 || manifest.target_id != "rp2350" {
        warn!("Manifest target/version incompatible (target={=str})", manifest.target_id);
        return;
    }
    let Some(candidate_ver) = parse_semver(manifest.version) else {
        warn!("Manifest invalid SemVer: {=str}", manifest.version);
        return;
    };

    if candidate_ver <= active_ver || manifest.security_version < floor {
        if !*reported_up_to_date {
            info!(
                "Firmware up-to-date (slot={}, active={=u16}.{=u16}.{=u16}, feed={=u16}.{=u16}.{=u16}, floor={=u32})",
                active_slot,
                active_ver.major,
                active_ver.minor,
                active_ver.patch,
                candidate_ver.major,
                candidate_ver.minor,
                candidate_ver.patch,
                floor
            );
            console
                .log_line(format_args!(
                    "[ota] Up-to-date ({:?} v{}.{}.{}, feed v{}.{}.{})",
                    active_slot,
                    active_ver.major,
                    active_ver.minor,
                    active_ver.patch,
                    candidate_ver.major,
                    candidate_ver.minor,
                    candidate_ver.patch
                ))
                .await;
            *reported_up_to_date = true;
        } else {
            debug!(
                "Manifest poll: up-to-date (v{=u16}.{=u16}.{=u16})",
                active_ver.major, active_ver.minor, active_ver.patch
            );
        }
        return;
    }

    let target_slot = active_slot.other();
    let artifact = match target_slot {
        SlotId::SlotA => manifest.artifacts.slot_a.as_ref(),
        SlotId::SlotB => manifest.artifacts.slot_b.as_ref(),
    };
    let Some(artifact) = artifact else {
        warn!("Manifest missing artifact for inactive slot {}", target_slot);
        return;
    };
    if artifact.size < IMAGE_HEADER_SIZE as u64
        || artifact.size > PICO2W_FLASH_LAYOUT.slot_size as u64
    {
        warn!("Candidate size {=u64} out of slot bounds", artifact.size);
        return;
    }
    let expected_total_bytes = artifact.size as u32;

    info!(
        "Eligible OTA candidate found: {} -> {} v{=u16}.{=u16}.{=u16} (sec_ver={=u32}, {=u32} B)",
        active_slot,
        target_slot,
        candidate_ver.major,
        candidate_ver.minor,
        candidate_ver.patch,
        manifest.security_version,
        expected_total_bytes
    );
    console
        .log_line(format_args!(
            "[ota] Update available -> {:?} v{}.{}.{} ({} B); staging...",
            target_slot,
            candidate_ver.major,
            candidate_ver.minor,
            candidate_ver.patch,
            expected_total_bytes
        ))
        .await;

    let mut path_buf = FixedPathBuf::new();
    let Ok(artifact_path) = resolve_relative_path(manifest_url.path, artifact.file, &mut path_buf)
    else {
        warn!("Artifact path overflowed buffer");
        return;
    };

    let mut full_url_raw = [0u8; 320];
    let mut full_url_len = 0usize;
    {
        let scheme_str = match manifest_url.scheme {
            HttpScheme::Http => "http",
            HttpScheme::Https => "https",
        };
        let default_port = match manifest_url.scheme {
            HttpScheme::Http => 80u16,
            HttpScheme::Https => 443u16,
        };
        struct UrlWriter<'a> {
            buf: &'a mut [u8],
            len: &'a mut usize,
        }
        impl core::fmt::Write for UrlWriter<'_> {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                let b = s.as_bytes();
                if *self.len + b.len() > self.buf.len() {
                    return Err(core::fmt::Error);
                }
                self.buf[*self.len..*self.len + b.len()].copy_from_slice(b);
                *self.len += b.len();
                Ok(())
            }
        }
        let mut w = UrlWriter {
            buf: &mut full_url_raw,
            len: &mut full_url_len,
        };
        let fmt_ok = if manifest_url.port == default_port {
            write!(w, "{}://{}{}", scheme_str, manifest_url.host, artifact_path)
        } else {
            write!(
                w,
                "{}://{}:{}{}",
                scheme_str, manifest_url.host, manifest_url.port, artifact_path
            )
        };
        if fmt_ok.is_err() {
            warn!("Artifact URL overflowed buffer");
            return;
        }
    }
    let Ok(artifact_url_str) = core::str::from_utf8(&full_url_raw[..full_url_len]) else {
        return;
    };

    let expected_load_addr = match target_slot {
        SlotId::SlotA => SLOT_A_LOAD_ADDR,
        SlotId::SlotB => SLOT_B_LOAD_ADDR,
    };
    let update_cfg = UpdateConfig {
        expected_target_id: PICO2W_TARGET_ID,
        staging: StagingConfig {
            staging_slot: target_slot,
            staging_offset: PICO2W_FLASH_LAYOUT.slot_offset(target_slot),
            staging_max_size: PICO2W_FLASH_LAYOUT.slot_size,
            update_request_offset: PICO2W_FLASH_LAYOUT.update_request_offset,
        },
    };

    let res = stream_url_with_transport(
        network.stack(),
        tls_seed,
        artifact_url_str,
        client_bufs,
        cfg,
        true,
        async |info, mut bin_reader: HttpResponseReader<'_>| {
            if info.content_length != Some(artifact.size) {
                return Err(UpdateError::Transport(TransportError::InvalidFrame));
            }
            let mut preflight = PreflightHeaderTransport::new(
                &mut bin_reader,
                expected_total_bytes,
                expected_load_addr,
                active_ver,
                floor,
            );
            let mut coordinator =
                UpdateCoordinator::new(update_cfg, &pubkey_config::OTA_SIGNING_PUBKEY);
            coordinator
                .run_update(flash, crypto, &mut preflight, expected_total_bytes)
                .await
        },
    )
    .await;

    match res {
        Ok(_request) => {
            info!(
                "Staged & verified {} ({=u32} B); UpdateRequest written, rebooting into TRIAL",
                target_slot, expected_total_bytes
            );
            console
                .log_line(format_args!(
                    "[ota] Staged & ECDSA-verified {:?} ({} B); rebooting into TRIAL",
                    target_slot, expected_total_bytes
                ))
                .await;
            sys.request_reset();
        }
        Err(StreamError::Transport(err)) => {
            warn!("Candidate HTTP/TLS open failed: {}", err);
            console
                .log_line(format_args!("[ota] Download/TLS FAILED: {err:?}"))
                .await;
        }
        Err(StreamError::Handler(err)) => {
            warn!(
                "OTA staging/verification failed ({}); confirmed {} preserved",
                err, active_slot
            );
            console
                .log_line(format_args!(
                    "[ota] Update aborted ({err:?}); confirmed {:?} preserved",
                    active_slot
                ))
                .await;
        }
    }
}
