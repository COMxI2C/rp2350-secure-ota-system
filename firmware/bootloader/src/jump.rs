//! ============================================================================
//! File:        firmware/bootloader/src/jump.rs
//! Module:      rp2350_ota_bootloader::jump
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Controlled ARMv8-M (Cortex-M33) handoff routine transferring
//!              execution from the verified bootloader to Slot A or Slot B.
//! Notes:       Validates target vector table bounds before masking IRQs,
//!              resets bootloader-touched peripherals, sets `SCB.VTOR`, loads
//!              `MSP`, and branches to the application `Reset` handler.
//! ============================================================================

use boot_contracts::BootError;
use core::arch::asm;
use cortex_m::peripheral::{NVIC, SCB, SYST};
use embassy_rp::pac;
use platform_rp2350::partitions::{FLASH_BASE_ADDR, PICO2W_FLASH_SIZE, SLOT_A_LOAD_ADDR};

const SRAM_START: u32 = 0x2000_0000;
const SRAM_END_EXCLUSIVE: u32 = 0x2008_2000;
const FLASH_END_EXCLUSIVE: u32 = FLASH_BASE_ADDR + PICO2W_FLASH_SIZE as u32;

/// Validated Cortex-M33 initial vector table pair `(initial_sp, reset_vector)`.
#[derive(Debug, Clone, Copy)]
pub struct ValidatedVectorTable {
    pub vtor_addr: u32,
    pub initial_sp: u32,
    pub reset_vector: u32,
}

/// Validates that `vtor_addr` meets ARMv8-M `SCB.VTOR` alignment (`128 B`),
/// resides inside executable application slots, and holds a sane SRAM stack
/// pointer and Thumb `Reset` vector.
pub fn validate_vector_table(vtor_addr: u32) -> Result<ValidatedVectorTable, BootError> {
    if (vtor_addr & 0x7F) != 0
        || vtor_addr < SLOT_A_LOAD_ADDR
        || vtor_addr.saturating_add(8) > FLASH_END_EXCLUSIVE
    {
        return Err(BootError::InvalidImageHeader);
    }

    // SAFETY: `vtor_addr..vtor_addr + 8` was verified above to lie within
    // XIP-mapped flash (`[SLOT_A_LOAD_ADDR, FLASH_END_EXCLUSIVE)`) at 4-byte
    // alignment (128-byte aligned), and BootVerification already confirmed the
    // slot contents before this function is invoked.
    let (initial_sp, reset_vector) = unsafe {
        let vt = vtor_addr as *const u32;
        (vt.read(), vt.add(1).read())
    };

    if (initial_sp & 0x3) != 0 || !(SRAM_START..=SRAM_END_EXCLUSIVE).contains(&initial_sp) {
        return Err(BootError::InvalidImageHeader);
    }

    let reset_addr = reset_vector & !1;
    if (reset_vector & 1) == 0 || reset_addr < vtor_addr || reset_addr >= FLASH_END_EXCLUSIVE {
        return Err(BootError::InvalidImageHeader);
    }

    Ok(ValidatedVectorTable {
        vtor_addr,
        initial_sp,
        reset_vector,
    })
}

/// Quiesces interrupts/peripherals used by the bootloader, relocates `SCB.VTOR`
/// to `vt.vtor_addr`, sets `MSP`, and jumps permanently to `vt.reset_vector`.
///
/// # Safety
/// Caller must guarantee `vt` came from [`validate_vector_table`] on a candidate
/// slot that passed independent `BootVerification` (`BootEligible`).
pub unsafe fn quiesce_and_jump(vt: ValidatedVectorTable) -> ! {
    // 1. Mask all configurable interrupts before tearing down shared peripherals.
    cortex_m::interrupt::disable();

    // 2. Disable SysTick and clear any pending SysTick / PendSV exceptions.
    // SAFETY: Global interrupts are disabled, Core 1 is inactive, and only the
    // single-threaded bootloader executes before application startup.
    unsafe {
        let syst = &*SYST::PTR;
        syst.csr.write(0);
        syst.rvr.write(0);
        syst.cvr.write(0);

        let nvic = &*NVIC::PTR;
        for i in 0..nvic.icer.len() {
            nvic.icer[i].write(0xFFFF_FFFF);
            nvic.icpr[i].write(0xFFFF_FFFF);
        }

        let scb = &*SCB::PTR;
        scb.icsr.write((1 << 27) | (1 << 25)); // PENDSVCLR | PENDSTCLR
    }

    // 3. Return bootloader-touched peripherals to reset defaults without disturbing
    // QSPI XIP flash pads/controller, clocks/PLLs, SYSCFG, or an armed WATCHDOG.
    pac::RESETS.reset().modify(|w| {
        w.set_sha256(true);
        w.set_uart0(true);
        w.set_dma(true);
        w.set_io_bank0(true);
        w.set_pads_bank0(true);
        w.set_timer0(true);
    });

    // 4. Relocate Vector Table Offset Register and serialize pipeline/memory.
    // SAFETY: `vt.vtor_addr` is 128-byte aligned in validated XIP flash.
    unsafe {
        (*SCB::PTR).vtor.write(vt.vtor_addr);
    }
    cortex_m::asm::dsb();
    cortex_m::asm::isb();

    // 5. Commit application MSP and jump to the application Reset handler.
    // SAFETY: `vt.initial_sp` is valid 4-byte aligned SRAM and `vt.reset_vector`
    // is an odd Thumb target inside verified executable flash. Control never
    // returns to this stack frame (`noreturn`).
    unsafe {
        asm!(
            "msr msp, {sp}",
            "dsb",
            "isb",
            "bx {entry}",
            sp = in(reg) vt.initial_sp,
            entry = in(reg) vt.reset_vector,
            options(noreturn)
        );
    }
}
