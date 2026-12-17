#![no_std]
#![no_main]

//! ============================================================================
//! File:        firmware/application/src/main.rs
//! Module:      rp2350_ota_application
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: RP2350A reference application entry point spawning the user
//!              workload alongside the cooperative OTA middleware task.
//! Notes:       Includes RP2350 BootROM `IMAGE_DEF` and `picotool` binary info.
//! ============================================================================

use defmt::{debug, error, info};
use embassy_executor::Spawner;
use embassy_rp as hal;
use embassy_rp::block::ImageDef;
use embassy_rp::gpio::{Level, Output};
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::Sha256;
use platform_rp2350::partitions::PICO2W_FLASH_SIZE;

use defmt_rtt as _;
use panic_probe as _;

mod app;
mod ota_task;

/// Tell the RP2350 Boot ROM that this is a secure executable.
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: ImageDef = hal::block::ImageDef::secure_exe();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    info!(
        "Booting rp2350-ota-application v{=str}",
        env!("CARGO_PKG_VERSION")
    );

    let peripherals = hal::init(Default::default());
    debug!("HAL initialized; spawning user application task on PIN_6");

    let status_led = Output::new(peripherals.PIN_6, Level::Low);
    spawner.must_spawn(app::blinky_task(status_led));

    let flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE> = Rp2350Flash::new(peripherals.FLASH);

    // Pluggable OTA service: acquires exclusive hardware SHA-256 and Flash ownership.
    match Sha256::take().and_then(Sha256::enable) {
        Ok(sha256) => {
            debug!("Spawning cooperative OTA service task");
            spawner.must_spawn(ota_task::ota_service_task(sha256, flash));
        }
        Err(err) => {
            error!(
                "Failed to initialize SHA-256 for OTA service ({}); continuing user app only",
                err
            );
        }
    }
}

/// Program metadata exposed through picotool.
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [embassy_rp::binary_info::EntryAddr; 4] = [
    embassy_rp::binary_info::rp_program_name!(c"rp2350-secure-ota-system"),
    embassy_rp::binary_info::rp_program_description!(
        c"RP2350 firmware platform with hardware-accelerated SHA-256"
    ),
    embassy_rp::binary_info::rp_cargo_version!(),
    embassy_rp::binary_info::rp_program_build_attribute!(),
];
