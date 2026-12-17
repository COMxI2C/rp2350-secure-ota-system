#![no_std]
#![no_main]

//! ============================================================================
//! File:        firmware/bootloader/src/main.rs
//! Module:      rp2350_ota_bootloader
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Synchronous RP2350A Stage 2 Trusted Boot Domain bootloader
//!              evaluating persistent metadata, verifying slot integrity and
//!              ECDSA P-256 authenticity, arming TRIAL watchdog, and jumping.
//! Notes:       Runs without Embassy executor or wireless stack inside 128 KiB.
//! ============================================================================

use boot_contracts::BootState;
#[cfg(feature = "factory-provision")]
use boot_contracts::{BootError, SlotId};
use boot_core::{BootManager, BootOutcome};
#[cfg(feature = "factory-provision")]
use boot_core::{BootMetadataManager, BootVerification, RecoveryReason};
use defmt::{error, info, warn};
use embassy_rp as hal;
use embassy_rp::block::ImageDef;
use embassy_rp::gpio::{Level, Output};
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::Sha256;
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::drivers::uart_console::UartConsole;
use platform_rp2350::partitions::{
    PICO2W_BOOT_POLICY, PICO2W_FLASH_LAYOUT, PICO2W_FLASH_SIZE,
};
#[cfg(feature = "factory-provision")]
use system_ports::FlashPort;
use system_ports::SystemControlPort;

use defmt_rtt as _;
use panic_probe as _;

mod jump;

mod signing_key {
    include!(concat!(env!("OUT_DIR"), "/pubkey.rs"));
}

/// Tell the RP2350 BootROM that this Stage 2 bootloader is a secure executable.
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: ImageDef = hal::block::ImageDef::secure_exe();

#[cortex_m_rt::entry]
fn main() -> ! {
    let peripherals = hal::init(Default::default());
    let mut console = UartConsole::new(peripherals.UART0, peripherals.PIN_0);
    let _ = console.log_line(format_args!(
        "[boot] rp2350-ota-bootloader v{} starting",
        env!("CARGO_PKG_VERSION")
    ));
    info!(
        "Booting rp2350-ota-bootloader v{=str} (pubkey_configured={=bool})",
        env!("CARGO_PKG_VERSION"),
        signing_key::BOOT_SIGNING_PUBKEY_CONFIGURED
    );

    let mut flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE> = Rp2350Flash::new(peripherals.FLASH);
    let mut sha256 = match Sha256::take().and_then(Sha256::enable) {
        Ok(drv) => drv,
        Err(err) => {
            error!("SHA-256 initialization failed: {}", err);
            let _ = console.log_line(format_args!("[boot] FATAL: SHA-256 init failed: {err:?}"));
            recovery_halt(console, Output::new(peripherals.PIN_6, Level::Low), 120_000_000);
        }
    };

    let mut sys = Rp2350SystemControl::new(peripherals.WATCHDOG, peripherals.PIN_15);
    let _ = console.log_line(format_args!(
        "[boot] reset_reason={:?} recovery_pin_low={}",
        sys.reset_reason(),
        sys.recovery_requested()
    ));

    let boot_mgr = BootManager::new(
        PICO2W_FLASH_LAYOUT,
        PICO2W_BOOT_POLICY,
        &signing_key::BOOT_SIGNING_PUBKEY,
    );

    #[cfg_attr(not(feature = "factory-provision"), allow(unused_mut))]
    let mut outcome = boot_mgr.evaluate_boot(&mut flash, &mut sha256, &mut sys);

    #[cfg(feature = "factory-provision")]
    if let Ok(BootOutcome::RecoveryRequired(RecoveryReason::MetadataUnrecoverable)) = outcome {
        if let Err(err) = try_factory_provision_slot_a(&mut flash, &mut sha256, &mut console) {
            warn!("Factory SlotA provisioning declined: {}", err);
            let _ = console.log_line(format_args!(
                "[boot] Factory SlotA provisioning declined: {err:?}"
            ));
        } else {
            outcome = boot_mgr.evaluate_boot(&mut flash, &mut sha256, &mut sys);
        }
    }

    match outcome {
        Ok(BootOutcome::Boot(target)) => match jump::validate_vector_table(target.load_addr) {
            Ok(vt) => {
                info!(
                    "Authorized boot: slot={}, state={}, load_addr=0x{=u32:08x}, rolled_back={=bool}",
                    target.slot, target.state, target.load_addr, target.rolled_back
                );
                let _ = console.log_line(format_args!(
                    "[boot] Jumping -> slot={:?} state={:?} vtor=0x{:08x} sp=0x{:08x} entry=0x{:08x}",
                    target.slot, target.state, vt.vtor_addr, vt.initial_sp, vt.reset_vector
                ));
                if target.state == BootState::Trial {
                    let _ = console.log_line(format_args!(
                        "[boot] TRIAL watchdog active ({} ms)",
                        PICO2W_BOOT_POLICY.trial_watchdog_ms
                    ));
                }
                let _ = console.flush();

                // SAFETY: `vt` passed `validate_vector_table` after `BootVerification`
                // promoted `target.candidate` to `BootEligible`.
                unsafe {
                    jump::quiesce_and_jump(vt);
                }
            }
            Err(err) => {
                error!("Target vector table invalid at 0x{=u32:08x}: {}", target.load_addr, err);
                let _ = console.log_line(format_args!(
                    "[boot] RECOVERY: invalid vector table at 0x{:08x}",
                    target.load_addr
                ));
                recovery_halt(console, Output::new(peripherals.PIN_6, Level::Low), 40_000_000);
            }
        },
        Ok(BootOutcome::RecoveryRequired(reason)) => {
            warn!("Bootloader entered RECOVERY mode: {}", reason);
            let _ = console.log_line(format_args!("[boot] RECOVERY REQUIRED: {reason:?}"));
            recovery_halt(console, Output::new(peripherals.PIN_6, Level::Low), 50_000_000);
        }
        Err(err) => {
            error!("Boot evaluation fatal error: {}", err);
            let _ = console.log_line(format_args!("[boot] FATAL BOOT ERROR: {err:?}"));
            recovery_halt(console, Output::new(peripherals.PIN_6, Level::Low), 15_000_000);
        }
    }
}

#[cfg(feature = "factory-provision")]
fn try_factory_provision_slot_a(
    flash: &mut impl FlashPort,
    crypto: &mut impl system_ports::CryptoPort,
    console: &mut UartConsole<'_>,
) -> Result<(), BootError> {
    let mut mgr = BootMetadataManager::new(
        PICO2W_FLASH_LAYOUT.meta_a_offset,
        PICO2W_FLASH_LAYOUT.meta_b_offset,
    );
    let candidate = BootVerification::verify_slot(
        flash,
        crypto,
        &PICO2W_FLASH_LAYOUT,
        &PICO2W_BOOT_POLICY,
        1,
        &signing_key::BOOT_SIGNING_PUBKEY,
        SlotId::SlotA,
    )?;
    let seeded = mgr.provision_initial(flash, SlotId::SlotA, candidate.header().security_version)?;
    info!(
        "Factory provisioned MetaA seq={=u64} for verified SlotA (sec_ver={=u32})",
        seeded.seq, seeded.anti_rollback_floor
    );
    let _ = console.log_line(format_args!(
        "[boot] Factory provisioned MetaA seq={} for verified SlotA",
        seeded.seq
    ));
    Ok(())
}

fn recovery_halt(mut console: UartConsole<'_>, mut led: Output<'_>, delay_cycles: u32) -> ! {
    let _ = console.flush();
    loop {
        led.toggle();
        cortex_m::asm::delay(delay_cycles);
    }
}

/// Program metadata exposed through picotool.
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [embassy_rp::binary_info::EntryAddr; 4] = [
    embassy_rp::binary_info::rp_program_name!(c"rp2350-ota-bootloader"),
    embassy_rp::binary_info::rp_program_description!(
        c"RP2350A Stage 2 Secure Bootloader (ECDSA P-256 + HW SHA-256)"
    ),
    embassy_rp::binary_info::rp_cargo_version!(),
    embassy_rp::binary_info::rp_program_build_attribute!(),
];
