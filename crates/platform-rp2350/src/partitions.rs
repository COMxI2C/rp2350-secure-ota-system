//! ============================================================================
//! File:        crates/platform-rp2350/src/partitions.rs
//! Module:      platform_rp2350::partitions
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Physical 4 MiB QSPI flash partition map for Raspberry Pi
//!              Pico 2 W / RP2350A (STO-ADR-01 / PLT-ADR-03).
//! Notes:       All region offsets are 4 KiB erase-sector aligned and verified
//!              at compile time against the 4 MiB device ceiling.
//! ============================================================================

use boot_contracts::IMAGE_HEADER_SIZE;
use boot_core::{BootPolicy, FlashLayout};

/// Base XIP flash mapping address on RP2350 (`0x1000_0000`).
pub const FLASH_BASE_ADDR: u32 = 0x1000_0000;
/// Total QSPI flash capacity on the Raspberry Pi Pico 2 W (4 MiB).
pub const PICO2W_FLASH_SIZE: usize = 4 * 1024 * 1024;
/// QSPI NOR flash erase sector size (4 KiB).
pub const RP2350_ERASE_SIZE: u32 = 4096;
/// QSPI NOR flash programming page size (256 B).
pub const RP2350_PAGE_SIZE: u32 = 256;

/// Target platform identifier (`"RP2350"` family + Pico 2 W board variant).
pub const PICO2W_TARGET_ID: u32 = 0x2350_0001;
/// Active signing public key identifier expected by default policy.
pub const DEFAULT_PUBLIC_KEY_ID: u16 = 1;
/// Hardware-bounded `TRIAL` watchdog supervision timeout (15 s <= 16.77 s RP2350 limit).
pub const TRIAL_WATCHDOG_TIMEOUT_MS: u32 = 15_000;
/// Maximum failed trial reboots before automatic rollback to confirmed image.
pub const MAX_TRIAL_ATTEMPTS: u8 = 3;

/// Stage 2 bootloader partition offset (`0x1000_0000`, 128 KiB).
pub const BOOTLOADER_OFFSET: u32 = 0x0000_0000;
/// Stage 2 bootloader partition capacity (128 KiB).
pub const BOOTLOADER_SIZE: u32 = 128 * 1024;

/// Ping-Pong persistent boot metadata sector A (`0x1002_0000`, 4 KiB).
pub const META_A_OFFSET: u32 = 0x0002_0000;
/// Ping-Pong persistent boot metadata sector B (`0x1002_1000`, 4 KiB).
pub const META_B_OFFSET: u32 = 0x0002_1000;
/// Untrusted application handoff descriptor sector (`0x1002_2000`, 4 KiB).
pub const UPDATE_REQUEST_OFFSET: u32 = 0x0002_2000;

/// Executable A/B firmware slot size (1,920 KiB each).
pub const SLOT_SIZE: u32 = 1920 * 1024;
/// Firmware Slot A offset (`0x1004_0000`).
pub const SLOT_A_OFFSET: u32 = 0x0004_0000;
/// Firmware Slot B offset (`0x1022_0000`).
pub const SLOT_B_OFFSET: u32 = 0x0022_0000;

/// Expected linked entry (`VTOR` base) address for Slot A images (`0x1004_0080`).
pub const SLOT_A_LOAD_ADDR: u32 = FLASH_BASE_ADDR + SLOT_A_OFFSET + IMAGE_HEADER_SIZE as u32;
/// Expected linked entry (`VTOR` base) address for Slot B images (`0x1022_0080`).
pub const SLOT_B_LOAD_ADDR: u32 = FLASH_BASE_ADDR + SLOT_B_OFFSET + IMAGE_HEADER_SIZE as u32;

/// Canonical 4 MiB Pico 2 W [`FlashLayout`] consumed by `boot-core`.
pub const PICO2W_FLASH_LAYOUT: FlashLayout = FlashLayout {
    meta_a_offset: META_A_OFFSET,
    meta_b_offset: META_B_OFFSET,
    update_request_offset: UPDATE_REQUEST_OFFSET,
    slot_a_offset: SLOT_A_OFFSET,
    slot_b_offset: SLOT_B_OFFSET,
    slot_size: SLOT_SIZE,
};

/// Default [`BootPolicy`] for Raspberry Pi Pico 2 W (Option B slot-linked images).
pub const PICO2W_BOOT_POLICY: BootPolicy = BootPolicy {
    expected_target_id: PICO2W_TARGET_ID,
    expected_public_key_id: DEFAULT_PUBLIC_KEY_ID,
    slot_a_load_addr: SLOT_A_LOAD_ADDR,
    slot_b_load_addr: SLOT_B_LOAD_ADDR,
    max_trial_attempts: MAX_TRIAL_ATTEMPTS,
    trial_watchdog_ms: TRIAL_WATCHDOG_TIMEOUT_MS,
};

// Compile-time invariants verifying non-overlapping, erase-aligned 4 MiB budget.
const _: () = assert!(BOOTLOADER_OFFSET + BOOTLOADER_SIZE <= META_A_OFFSET);
const _: () = assert!(META_A_OFFSET + RP2350_ERASE_SIZE <= META_B_OFFSET);
const _: () = assert!(META_B_OFFSET + RP2350_ERASE_SIZE <= UPDATE_REQUEST_OFFSET);
const _: () = assert!(UPDATE_REQUEST_OFFSET + RP2350_ERASE_SIZE <= SLOT_A_OFFSET);
const _: () = assert!(SLOT_A_OFFSET + SLOT_SIZE <= SLOT_B_OFFSET);
const _: () = assert!(SLOT_B_OFFSET + SLOT_SIZE == PICO2W_FLASH_SIZE as u32);
const _: () = assert!(SLOT_SIZE % RP2350_ERASE_SIZE == 0);
