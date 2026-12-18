#![no_std]
#![no_main]

//! ============================================================================
//! File:        firmware/application/src/main.rs
//! Module:      rp2350_ota_application
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.5.0
//! Description: Composition Root initializing RP2350 HAL, partitioning board
//!              resources via `bsp::BoardResources`, starting enabled system
//!              services (`console`, optional `network` & `ota`), and handing
//!              control to the product workload (`app::start`).
//! Notes:       Explicitly re-enables global interrupts (`PRIMASK`) after
//!              `hal::init` because Stage 2 bootloader hands off masked.
//! ============================================================================

#[cfg(all(feature = "ota", feature = "standalone"))]
compile_error!(
    "Feature `ota` requires a dual-slot bootloader memory profile (`slot-a` or `slot-b`), not `standalone`."
);

#[cfg(all(feature = "fault-hang-trial", feature = "standalone"))]
compile_error!(
    "Feature `fault-hang-trial` is a hardware-in-the-loop test flag for `slot-a` / `slot-b` builds, not `standalone`."
);

#[cfg(feature = "ota")]
use core::cell::UnsafeCell;
#[cfg(feature = "ota")]
use core::mem::MaybeUninit;

use defmt::info;
use embassy_executor::Spawner;
use embassy_rp as hal;
#[cfg(feature = "standalone")]
use embassy_rp::block::ImageDef;
#[cfg(feature = "ota")]
use embedded_alloc::LlffHeap as Heap;

use defmt_rtt as _;
use panic_probe as _;

mod app;
#[cfg(any(feature = "slot-a", feature = "slot-b"))]
mod boot_health;
mod bsp;
mod services;

#[cfg(feature = "ota")]
const TLS_HEAP_SIZE: usize = 32 * 1024;
#[cfg(feature = "ota")]
#[global_allocator]
static HEAP: Heap = Heap::empty();

#[cfg(feature = "ota")]
struct TlsHeapArena(UnsafeCell<[MaybeUninit<u8>; TLS_HEAP_SIZE]>);

// SAFETY: `TLS_HEAP_MEM` is initialized exactly once at startup in `main` before
// any task spawns or allocates, and `embedded_alloc::LlffHeap` synchronizes all
// subsequent accesses via critical sections.
#[cfg(feature = "ota")]
unsafe impl Sync for TlsHeapArena {}

#[cfg(feature = "ota")]
static TLS_HEAP_MEM: TlsHeapArena =
    TlsHeapArena(UnsafeCell::new([MaybeUninit::uninit(); TLS_HEAP_SIZE]));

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
    #[cfg(feature = "ota")]
    // SAFETY: `TLS_HEAP_MEM` is a dedicated static 32 KiB buffer in `.bss` initialized
    // exactly once before any task or `embedded-tls` RSA verification allocates.
    unsafe {
        HEAP.init(TLS_HEAP_MEM.0.get() as usize, TLS_HEAP_SIZE);
    }

    let peripherals = hal::init(Default::default());

    // SAFETY: When launched from Stage 2 bootloader, `PRIMASK` is masked (`1`)
    // across the jump until `hal::init` resets shared peripherals cleanly.
    unsafe {
        cortex_m::interrupt::enable();
    }

    let bsp::BoardResources {
        product,
        mut platform,
        #[cfg(feature = "wifi")]
        wifi,
    } = bsp::BoardResources::take(peripherals);

    // SAFETY: Reading `SCB.VTOR` is a side-effect-free inspection of the System
    // Control Block MMR (`0xE000_ED08`) during single-core startup diagnostics.
    let vtor = unsafe { (*cortex_m::peripheral::SCB::PTR).vtor.read() };
    let _ = platform.uart_console.log_line(format_args!(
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

    let sys_services = services::start_system_services(
        spawner,
        platform,
        #[cfg(feature = "wifi")]
        wifi,
    )
    .await;

    app::start(spawner, product, sys_services);
}

/// Program metadata exposed through picotool.
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [embassy_rp::binary_info::EntryAddr; 4] = [
    embassy_rp::binary_info::rp_program_name!(c"rp2350-secure-ota-system"),
    embassy_rp::binary_info::rp_program_description!(
        c"RP2350 firmware platform template with optional Wi-Fi and Secure OTA services"
    ),
    embassy_rp::binary_info::rp_cargo_version!(),
    embassy_rp::binary_info::rp_program_build_attribute!(),
];
