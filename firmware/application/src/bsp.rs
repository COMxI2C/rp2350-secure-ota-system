//! ============================================================================
//! File:        firmware/application/src/bsp.rs
//! Module:      rp2350_ota_application::bsp
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.1.0
//! Description: Board Support Package (BSP) for Raspberry Pi Pico 2 W (RP2350A)
//!              partitioning hardware singletons into `product`, `platform`,
//!              and optional `wifi` resource ownership groups.
//! Notes:       Assign new application peripherals (SPI, I2C, GPIO, ADC) inside
//!              `ProductResources` without modifying bootloader, OTA, or Wi-Fi.
//! ============================================================================

use embassy_rp::Peripherals;
use embassy_rp::gpio::{Level, Output};
#[cfg(any(feature = "slot-a", feature = "slot-b"))]
use platform_rp2350::drivers::flash::Rp2350Flash;
#[cfg(any(feature = "slot-a", feature = "slot-b"))]
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::drivers::uart_console::UartConsole;
#[cfg(feature = "wifi")]
use platform_rp2350::drivers::wifi::WifiPeripherals;
#[cfg(any(feature = "slot-a", feature = "slot-b"))]
use platform_rp2350::partitions::PICO2W_FLASH_SIZE;

/// Hardware pins and peripherals owned exclusively by your product (`app.rs`).
///
/// Extend this struct with the SPI, I2C, PWM, ADC, or GPIO resources required
/// by your end application (e.g. sensors, actuators, displays) while leaving
/// platform OTA/bootloader and on-board radio pins isolated.
pub struct ProductResources {
    pub status_led: Output<'static>,
}

/// Platform infrastructure peripherals managed by system services and boot health.
pub struct PlatformResources {
    pub uart_console: UartConsole<'static>,
    #[cfg(any(feature = "slot-a", feature = "slot-b"))]
    pub flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    #[cfg(any(feature = "slot-a", feature = "slot-b"))]
    pub sys: Rp2350SystemControl<'static>,
}

/// Complete partitioned board hardware ownership produced once at boot.
pub struct BoardResources {
    pub product: ProductResources,
    pub platform: PlatformResources,
    #[cfg(feature = "wifi")]
    pub wifi: WifiPeripherals,
}

impl BoardResources {
    /// Consumes `embassy_rp::Peripherals` once and separates board wiring by domain:
    /// - `product`: GPIO/bus peripherals owned by user logic (`PIN_6` status LED; add SPI/I2C here).
    /// - `platform`: `UART0` (`PIN_0`) diagnostic console, plus `FLASH`, `WATCHDOG`, and
    ///   hardware recovery (`PIN_15`) in A/B slot profiles.
    /// - `wifi`: Pico 2 W RM2 (`CYW43439`) `PIO0`/`DMA_CH0`/`TRNG`/pins when `feature = "wifi"` is enabled.
    pub fn take(p: Peripherals) -> Self {
        let status_led = Output::new(p.PIN_6, Level::Low);
        let uart_console = UartConsole::new(p.UART0, p.PIN_0);

        #[cfg(any(feature = "slot-a", feature = "slot-b"))]
        let flash = Rp2350Flash::new(p.FLASH);
        #[cfg(any(feature = "slot-a", feature = "slot-b"))]
        let sys = Rp2350SystemControl::new(p.WATCHDOG, p.PIN_15);

        #[cfg(feature = "wifi")]
        let wifi = WifiPeripherals {
            pwr_pin: p.PIN_23,
            dio_pin: p.PIN_24,
            cs_pin: p.PIN_25,
            clk_pin: p.PIN_29,
            pio0: p.PIO0,
            dma_ch0: p.DMA_CH0,
            trng: p.TRNG,
        };

        Self {
            product: ProductResources { status_led },
            platform: PlatformResources {
                uart_console,
                #[cfg(any(feature = "slot-a", feature = "slot-b"))]
                flash,
                #[cfg(any(feature = "slot-a", feature = "slot-b"))]
                sys,
            },
            #[cfg(feature = "wifi")]
            wifi,
        }
    }
}
