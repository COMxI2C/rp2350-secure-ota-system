//! ============================================================================
//! File:        firmware/application/src/boot_health.rs
//! Module:      rp2350_ota_application::boot_health
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.1.0
//! Description: Early local boot health verification policy and `TRIAL`
//!              confirmation gate executing BEFORE wireless/network bring-up
//!              (`ADR-005`).
//! Notes:       Keeps `TRIAL -> CONFIRMED` supervision strictly decoupled from
//!              `CYW43439`, DHCP, SNTP, and remote availability, leaving >14 s of
//!              margin on the 15 s RP2350 hardware watchdog.
//! ============================================================================

use boot_contracts::{
    BootError, BootState, CryptoError, IMAGE_HEADER_SIZE, ImageHeader, SemVer, SlotId,
};
use boot_core::{BootMetadataManager, BootMetadataState};
use defmt::{error, info, trace, warn};
use embassy_futures::yield_now;
#[cfg(feature = "fault-hang-trial")]
use embassy_time::Timer;
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::{Enabled, Sha256};
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::partitions::{PICO2W_FLASH_LAYOUT, PICO2W_FLASH_SIZE, PICO2W_TARGET_ID};
use system_ports::{CryptoPort, FlashPort, Sha256Session, SystemControlPort};
#[cfg(not(feature = "fault-hang-trial"))]
use update_core::{ApplicationConfirmation, StagingConfig};

use crate::services::console::ConsoleHandle;

/// Verified local boot identity passed onward to optional system services (such
/// as OTA polling) once local platform health checks succeed.
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "ota"), allow(dead_code))]
pub struct ActiveSlotContext {
    pub slot: SlotId,
    pub version: SemVer,
    pub security_version: u32,
    pub anti_rollback_floor: u32,
}

/// Evaluates local MCU/crypto/storage health immediately after task runtime
/// startup and prior to initializing `CYW43439` Wi-Fi or network tasks.
///
/// If the running image is in [`BootState::Trial`], confirms via
/// `ApplicationConfirmation` and triggers a controlled hardware reset without
/// ever blocking behind wireless bring-up.
pub async fn evaluate_local_boot_health(
    flash: &mut Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    crypto: &mut Sha256<Enabled>,
    sys: &mut Rp2350SystemControl<'static>,
    console: &ConsoleHandle,
) -> Option<ActiveSlotContext> {
    if let Err(err) = run_crypto_selftest(crypto).await {
        error!("CryptoPort SHA-256 self-test failed: {}", err);
        console
            .log_line(format_args!("[app] CryptoPort self-test FAILED: {err:?}"))
            .await;
        return None;
    }

    info!("CryptoPort SHA-256 boundary self-test passed (5/5 vectors)");
    console
        .log_line(format_args!("[app] CryptoPort self-test OK (5/5 vectors)"))
        .await;

    let meta = match inspect_boot_state(flash) {
        Ok(Some(meta)) => meta,
        Ok(None) => {
            warn!("Boot metadata unprovisioned on flash (standalone/dev mode)");
            console
                .log_line(format_args!(
                    "[app] Boot metadata unprovisioned (standalone dev mode)"
                ))
                .await;
            return None;
        }
        Err(err) => {
            error!("Failed inspecting boot metadata: {}", err);
            return None;
        }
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

    match meta.boot_state {
        BootState::Trial => {
            if let Some(trial_slot) = meta.trial_slot {
                confirm_active_trial(flash, sys, console, trial_slot, meta.seq).await;
            } else {
                error!("Metadata in TRIAL without trial_slot; withholding confirmation");
            }
            None
        }
        BootState::Confirmed => match read_slot_header(flash, meta.confirmed_slot) {
            Ok(hdr) => Some(ActiveSlotContext {
                slot: meta.confirmed_slot,
                version: hdr.version,
                security_version: hdr.security_version,
                anti_rollback_floor: meta.anti_rollback_floor,
            }),
            Err(err) => {
                error!("Failed reading active slot header: {}", err);
                None
            }
        },
        _ => None,
    }
}

fn read_slot_header(flash: &impl FlashPort, slot: SlotId) -> Result<ImageHeader, BootError> {
    let slot_offset = PICO2W_FLASH_LAYOUT.slot_offset(slot);
    let mut raw_header = [0u8; IMAGE_HEADER_SIZE];
    flash.read(slot_offset, &mut raw_header)?;
    let header = ImageHeader::from_bytes(&raw_header);
    header.validate_structure(PICO2W_TARGET_ID)?;
    Ok(header)
}

fn inspect_boot_state(flash: &impl FlashPort) -> Result<Option<BootMetadataState>, BootError> {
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
    trial_slot: SlotId,
    trial_seq: u64,
) {
    #[cfg(feature = "fault-hang-trial")]
    {
        let _ = (flash, sys);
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
        let header = match read_slot_header(flash, trial_slot) {
            Ok(hdr) => hdr,
            Err(err) => {
                error!("Active TRIAL header validation failed: {}", err);
                return;
            }
        };

        let staging = StagingConfig {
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
