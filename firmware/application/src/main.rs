#![no_std]
#![no_main]

//! ============================================================================
//! File:        firmware/application/src/main.rs
//! Module:      rp2350_ota_application
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.4.0
//! Description: RP2350A reference application entry point initializing HAL,
//!              starting grouped system services (`console`, `network`, `ota`),
//!              and spawning upper-layer user tasks.
//! Notes:       Explicitly re-enables global interrupts (`PRIMASK`) after
//!              `hal::init` because Stage 2 bootloader hands off masked.
//! ============================================================================

use core::mem::MaybeUninit;

use defmt::info;
use embassy_executor::Spawner;
use embedded_alloc::LlffHeap as Heap;
use embassy_rp as hal;
#[cfg(feature = "standalone")]
use embassy_rp::block::ImageDef;
use embassy_rp::gpio::{Level, Output};
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::drivers::uart_console::UartConsole;
use platform_rp2350::drivers::wifi::WifiPeripherals;
use platform_rp2350::partitions::PICO2W_FLASH_SIZE;

use defmt_rtt as _;
use panic_probe as _;

mod app;
mod services;

const TLS_HEAP_SIZE: usize = 32 * 1024;
#[global_allocator]
static HEAP: Heap = Heap::empty();
static mut TLS_HEAP_MEM: [MaybeUninit<u8>; TLS_HEAP_SIZE] = [MaybeUninit::uninit(); TLS_HEAP_SIZE];

#[cfg(feature = "standalone")]
const BUILD_PROFILE: &str = "standalone";
#[cfg(feature = "slot-a")]
const BUILD_PROFILE: &str = "slot-a";
#[cfg(feature = "slot-b")]
const BUILD_PROFILE: &str = "slot-b";

/// Tell the RP2350 BootROM that standalone development builds are secure executables.
/// Slot A / Slot B builds omit `.start_block` so the vector table sits directly after
/// the 128-byte canonical `ImageHeader`.
#[cfg(feature = "standalone")]
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: ImageDef = hal::block::ImageDef::secure_exe();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    // SAFETY: `TLS_HEAP_MEM` is a dedicated static 32 KiB buffer in `.bss` initialized
    // exactly once before any task or `embedded-tls` RSA verification allocates.
    unsafe {
        HEAP.init(core::ptr::addr_of_mut!(TLS_HEAP_MEM) as usize, TLS_HEAP_SIZE);
    }

    let peripherals = hal::init(Default::default());

    // SAFETY: When launched from Stage 2 bootloader, `PRIMASK` is masked (`1`)
    // across the jump until `hal::init` resets shared peripherals and initializes
    // clocks, timers, DMA, and GPIO cleanly. Standalone boots start with interrupts
    // enabled; calling `enable()` here guarantees a uniform runtime state.
    unsafe {
        cortex_m::interrupt::enable();
    }

    // Spawn the user workload immediately so hardware LED cadence never stalls
    // behind wireless firmware upload or DHCP association.
    let status_led = Output::new(peripherals.PIN_6, Level::Low);
    spawner.must_spawn(app::blinky_task(status_led));

    let mut uart_console = UartConsole::new(peripherals.UART0, peripherals.PIN_0);
    // SAFETY: Reading `SCB.VTOR` is a side-effect-free inspection of the System
    // Control Block MMR (`0xE000_ED08`) during single-core startup diagnostics.
    let vtor = unsafe { (*cortex_m::peripheral::SCB::PTR).vtor.read() };
    let _ = uart_console.log_line(format_args!(
        "[app] rp2350-ota-application v{} ({}, PIN_6 @ {}ms) booted (profile={}, vtor=0x{:08x})",
        env!("CARGO_PKG_VERSION"),
        app::APP_VARIANT,
        app::BLINK_PERIOD_MS,
        BUILD_PROFILE,
        vtor
    ));
    info!(
        "Booting rp2350-ota-application v{=str} (profile={=str}, vtor=0x{=u32:08x})",
        env!("CARGO_PKG_VERSION"),
        BUILD_PROFILE,
        vtor
    );

    let flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE> = Rp2350Flash::new(peripherals.FLASH);
    let sys = Rp2350SystemControl::new(peripherals.WATCHDOG, peripherals.PIN_15);
    let wifi_hw = WifiPeripherals {
        pwr_pin: peripherals.PIN_23,
        dio_pin: peripherals.PIN_24,
        cs_pin: peripherals.PIN_25,
        clk_pin: peripherals.PIN_29,
        pio0: peripherals.PIO0,
        dma_ch0: peripherals.DMA_CH0,
        trng: peripherals.TRNG,
    };

    let sys_services = services::start_system_services(
        spawner,
        uart_console,
        wifi_hw,
        flash,
        sys,
    )
    .await;

    info!(
        "System services active (ota_ready={=bool})",
        sys_services.ota.is_some()
    );
    spawner.must_spawn(app::network_observer_task(
        sys_services.network,
        sys_services.console,
    ));
}

/// Program metadata exposed through picotool.
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [embassy_rp::binary_info::EntryAddr; 4] = [
    embassy_rp::binary_info::rp_program_name!(c"rp2350-secure-ota-system"),
    embassy_rp::binary_info::rp_program_description!(
        c"RP2350 firmware application with grouped Network and OTA services"
    ),
    embassy_rp::binary_info::rp_cargo_version!(),
    embassy_rp::binary_info::rp_program_build_attribute!(),
];
