//! ============================================================================
//! File:        firmware/application/src/ota_task.rs
//! Module:      rp2350_ota_application::ota_task
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Pluggable cooperative Embassy task hosting the OTA service,
//!              `CryptoPort` self-test, and real QSPI Flash Ping-Pong metadata
//!              persistence check (`BootMetadataManager` + `Rp2350Flash`).
//! Notes:       Yields between 16-byte hashing chunks so user tasks run smoothly.
//! ============================================================================

use boot_contracts::{BootError, CryptoError, SlotId, UpdateOpState};
use boot_core::BootMetadataManager;
use defmt::{debug, error, info, trace, warn};
use embassy_futures::yield_now;
use embassy_time::Timer;
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::{Enabled, Sha256};
use platform_rp2350::partitions::{PICO2W_FLASH_LAYOUT, PICO2W_FLASH_SIZE};
use system_ports::{CryptoPort, FlashPort, Sha256Session};

/// Cooperative OTA service task decoupled from the user application loop.
#[embassy_executor::task]
pub async fn ota_service_task(
    mut crypto: Sha256<Enabled>,
    mut flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
) {
    let state = UpdateOpState::Idle;
    info!("OTA service task started (state={})", state);

    match run_crypto_selftest(&mut crypto).await {
        Ok(()) => info!("CryptoPort SHA-256 boundary self-test passed (5/5 vectors)"),
        Err(err) => error!("CryptoPort SHA-256 self-test failed: {}", err),
    }

    match exercise_physical_metadata(&mut flash) {
        Ok((recovered_seq, committed_seq)) => info!(
            "Physical QSPI Ping-Pong verified: recovered seq={=u64} -> committed seq={=u64}",
            recovered_seq, committed_seq
        ),
        Err(err) => error!("Physical QSPI metadata test failed: {}", err),
    }

    loop {
        debug!("OTA service idle heartbeat (state={})", state);
        Timer::after_secs(5).await;
    }
}

/// Loads persistent boot metadata from RP2350 QSPI flash (`MetaA`/`MetaB`),
/// provisions `seq=1` on first boot, and commits `seq + 1` to the alternate sector.
fn exercise_physical_metadata(flash: &mut impl FlashPort) -> Result<(u64, u64), BootError> {
    PICO2W_FLASH_LAYOUT.validate(&flash.geometry())?;

    let mut mgr = BootMetadataManager::new(
        PICO2W_FLASH_LAYOUT.meta_a_offset,
        PICO2W_FLASH_LAYOUT.meta_b_offset,
    );

    let recovered = match mgr.load(flash) {
        Ok(state) => {
            info!(
                "Flash boot metadata recovered: seq={=u64}, state={}, slot={}, floor={=u32}",
                state.seq, state.boot_state, state.confirmed_slot, state.anti_rollback_floor
            );
            state
        }
        Err(BootError::MetadataUnrecoverable) => {
            info!("No valid metadata in QSPI flash; provisioning factory seq=1 into MetaA");
            let seeded = mgr.provision_initial(flash, SlotId::SlotA, 1)?;
            return Ok((0, seeded.seq));
        }
        Err(err) => return Err(err),
    };

    let committed = mgr.commit(flash, recovered.seq, recovered)?;

    // Re-open with a fresh manager to confirm persistence via independent read-back.
    let mut verifier = BootMetadataManager::new(
        PICO2W_FLASH_LAYOUT.meta_a_offset,
        PICO2W_FLASH_LAYOUT.meta_b_offset,
    );
    let readback = verifier.load(flash)?;
    if readback.seq != committed.seq {
        return Err(BootError::MetadataUnrecoverable);
    }

    Ok((recovered.seq, readback.seq))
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
        trace!("SHA-256 vector {=str} ({=usize} B) verified", label, input.len());
    }

    Ok(())
}
