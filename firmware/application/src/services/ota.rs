//! ============================================================================
//! File:        firmware/application/src/services/ota.rs
//! Module:      rp2350_ota_application::services::ota
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.5.0
//! Description: Source-agnostic OTA middleware service consuming any
//!              [`OtaUpdateSource`], applying early 128-byte `ImageHeader`
//!              preflight validation, staging via `UpdateCoordinator`, and
//!              requesting reboot into `BootState::Trial`.
//! Notes:       Zero HTTP, TLS, URL, SNTP, GitHub, or Wi-Fi coupling here.
//! ============================================================================

use boot_contracts::{
    IMAGE_HEADER_SIZE, ImageHeader, SemVer, SlotId, TransportError, UpdateError, UpdateOpState,
    UpdateRequest,
};
use defmt::{debug, info, warn};
use embassy_executor::Spawner;
use embassy_time::Timer;
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::{Enabled, Sha256};
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::partitions::{
    DEFAULT_PUBLIC_KEY_ID, PICO2W_FLASH_LAYOUT, PICO2W_FLASH_SIZE, PICO2W_TARGET_ID,
    SLOT_A_LOAD_ADDR, SLOT_B_LOAD_ADDR,
};
use system_ports::{SystemControlPort, TransportPort};
use update_core::{StagingConfig, UpdateConfig, UpdateCoordinator};

use crate::boot_health::ActiveSlotContext;
use crate::services::console::ConsoleHandle;
use crate::services::ota_source::{
    ActiveFirmwareInfo, CandidateOffer, CandidateStreamConsumer, OtaSourceError, OtaUpdateSource,
};
use crate::services::{build_config, pubkey_config};

/// Active update origin plugged into [`OtaService`].
///
/// To switch away from GitHub Releases (e.g. private LAN server, MQTT, UART,
/// or USB host loader), swap this type alias and its constructor in
/// `services/mod.rs` without changing `ota.rs`, `update-core`, or `app.rs`.
pub type ActiveOtaSource = crate::services::github_source::GitHubReleasesSource;

/// Cloneable handle representing the active OTA service for upper layers.
#[derive(Clone, Copy)]
pub struct OtaHandle;

/// Pluggable OTA application service grouped inside [`crate::services::SystemServices`].
pub struct OtaService;

impl OtaService {
    /// Spawns the cooperative OTA service task driven by `source`.
    pub fn start(
        spawner: Spawner,
        crypto: Sha256<Enabled>,
        flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
        sys: Rp2350SystemControl<'static>,
        source: ActiveOtaSource,
        console: ConsoleHandle,
        active_context: Option<ActiveSlotContext>,
    ) -> OtaHandle {
        spawner.must_spawn(ota_service_task(
            crypto,
            flash,
            sys,
            source,
            console,
            active_context,
        ));
        OtaHandle
    }
}

#[embassy_executor::task]
async fn ota_service_task(
    mut crypto: Sha256<Enabled>,
    mut flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    mut sys: Rp2350SystemControl<'static>,
    source: ActiveOtaSource,
    console: ConsoleHandle,
    active_context: Option<ActiveSlotContext>,
) {
    let state = UpdateOpState::Idle;
    info!("OTA service task started (state={})", state);

    if let Some(ctx) = active_context {
        info!(
            "Active firmware header: slot={}, ver={=u16}.{=u16}.{=u16}, sec_ver={=u32}",
            ctx.slot, ctx.version.major, ctx.version.minor, ctx.version.patch, ctx.security_version
        );
        console
            .log_line(format_args!(
                "[ota] Active image {:?} v{}.{}.{} (sec_ver={})",
                ctx.slot,
                ctx.version.major,
                ctx.version.minor,
                ctx.version.patch,
                ctx.security_version
            ))
            .await;
    }

    let manifest_url = build_config::OTA_MANIFEST_URL;
    let poll_secs = build_config::OTA_POLL_INTERVAL_SECS;

    if let Some(ctx) = active_context
        && !is_blank(manifest_url)
        && is_flag_set(pubkey_config::OTA_SIGNING_PUBKEY_CONFIGURED)
    {
        let active = ActiveFirmwareInfo {
            slot: ctx.slot,
            version: ctx.version,
            security_version: ctx.security_version,
            anti_rollback_floor: ctx.anti_rollback_floor,
        };
        run_ota_loop(
            source,
            &mut flash,
            &mut crypto,
            &mut sys,
            &console,
            active,
            poll_secs,
        )
        .await;
    }

    if !is_flag_set(pubkey_config::OTA_SIGNING_PUBKEY_CONFIGURED) {
        warn!("OTA public key not provisioned; remote updates disabled");
    }

    loop {
        debug!("OTA service idle heartbeat (state={})", state);
        Timer::after_secs(10).await;
    }
}

/// Source-agnostic polling and staging loop enforced statically through [`OtaUpdateSource`].
async fn run_ota_loop<S: OtaUpdateSource>(
    mut source: S,
    flash: &mut Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    crypto: &mut Sha256<Enabled>,
    sys: &mut Rp2350SystemControl<'static>,
    console: &ConsoleHandle,
    active: ActiveFirmwareInfo,
    poll_secs: u64,
) -> ! {
    loop {
        match source.check_for_update(&active).await {
            Ok(Some(offer)) => {
                process_offer(&mut source, flash, crypto, sys, console, &active, &offer).await;
            }
            Ok(None) => {}
            Err(err) => {
                warn!("OTA update source poll failed: {}", err);
            }
        }

        Timer::after_secs(poll_secs).await;
    }
}

async fn process_offer<S: OtaUpdateSource>(
    source: &mut S,
    flash: &mut Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    crypto: &mut Sha256<Enabled>,
    sys: &mut Rp2350SystemControl<'static>,
    console: &ConsoleHandle,
    active: &ActiveFirmwareInfo,
    offer: &CandidateOffer,
) {
    info!(
        "Eligible OTA candidate found: {} -> {} v{=u16}.{=u16}.{=u16} (sec_ver={=u32}, {=u32} B)",
        active.slot,
        offer.target_slot,
        offer.version.major,
        offer.version.minor,
        offer.version.patch,
        offer.security_version,
        offer.total_bytes
    );
    console
        .log_line(format_args!(
            "[ota] Update available -> {:?} v{}.{}.{} ({} B); staging...",
            offer.target_slot,
            offer.version.major,
            offer.version.minor,
            offer.version.patch,
            offer.total_bytes
        ))
        .await;

    let expected_load_addr = match offer.target_slot {
        SlotId::SlotA => SLOT_A_LOAD_ADDR,
        SlotId::SlotB => SLOT_B_LOAD_ADDR,
    };
    let update_cfg = UpdateConfig {
        expected_target_id: PICO2W_TARGET_ID,
        staging: StagingConfig {
            staging_slot: offer.target_slot,
            staging_offset: PICO2W_FLASH_LAYOUT.slot_offset(offer.target_slot),
            staging_max_size: PICO2W_FLASH_LAYOUT.slot_size,
            update_request_offset: PICO2W_FLASH_LAYOUT.update_request_offset,
        },
    };

    let consumer = CoordinatorConsumer {
        flash,
        crypto,
        update_cfg,
        expected_total_bytes: offer.total_bytes,
        expected_load_addr,
        active_ver: active.version,
        floor: active.anti_rollback_floor,
    };

    match source.stream_candidate(offer, consumer).await {
        Ok(_request) => {
            info!(
                "Staged & verified {} ({=u32} B); UpdateRequest written, rebooting into TRIAL",
                offer.target_slot, offer.total_bytes
            );
            console
                .log_line(format_args!(
                    "[ota] Staged & ECDSA-verified {:?} ({} B); rebooting into TRIAL",
                    offer.target_slot, offer.total_bytes
                ))
                .await;
            sys.request_reset();
        }
        Err(OtaSourceError::Transport(err)) => {
            warn!("Candidate stream open failed: {}", err);
            console
                .log_line(format_args!("[ota] Download/TLS FAILED: {err:?}"))
                .await;
        }
        Err(OtaSourceError::Update(err)) => {
            warn!(
                "OTA staging/verification failed ({}); confirmed {} preserved",
                err, active.slot
            );
            console
                .log_line(format_args!(
                    "[ota] Update aborted ({err:?}); confirmed {:?} preserved",
                    active.slot
                ))
                .await;
        }
    }
}

struct CoordinatorConsumer<'a> {
    flash: &'a mut Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    crypto: &'a mut Sha256<Enabled>,
    update_cfg: UpdateConfig,
    expected_total_bytes: u32,
    expected_load_addr: u32,
    active_ver: SemVer,
    floor: u32,
}

impl CandidateStreamConsumer for CoordinatorConsumer<'_> {
    async fn consume<T: TransportPort>(
        &mut self,
        mut stream: T,
    ) -> Result<UpdateRequest, UpdateError> {
        let mut preflight = PreflightHeaderTransport::new(
            &mut stream,
            self.expected_total_bytes,
            self.expected_load_addr,
            self.active_ver,
            self.floor,
        );
        let mut coordinator =
            UpdateCoordinator::new(self.update_cfg, &pubkey_config::OTA_SIGNING_PUBKEY);
        coordinator
            .run_update(self.flash, self.crypto, &mut preflight, self.expected_total_bytes)
            .await
    }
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

#[inline]
fn is_blank(s: &str) -> bool {
    s.trim().is_empty()
}

#[inline]
fn is_flag_set(flag: bool) -> bool {
    flag
}
