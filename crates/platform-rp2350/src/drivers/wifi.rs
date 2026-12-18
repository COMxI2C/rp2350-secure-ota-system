//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/wifi.rs
//! Module:      platform_rp2350::drivers::wifi
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Raspberry Pi Pico 2 W (RP2350A + CYW43439) wireless BSP driver
//!              encapsulating PIO0 SPI, TRNG seeding, `cyw43`, and `embassy-net`.
//! Notes:       Gated behind Cargo feature `wifi` so Stage 2 bootloader never
//!              links wireless dependencies or blobs.
//! ============================================================================

use cyw43::{Control, NetDriver, Runner as Cyw43Runner, State as Cyw43State};
use cyw43_pio::{PioSpi, RM2_CLOCK_DIVIDER};
use embassy_net::{Config as NetConfig, Runner as NetRunner, Stack, StackResources};
use embassy_rp::Peri;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::interrupt::typelevel::Binding;
use embassy_rp::peripherals::{DMA_CH0, PIN_23, PIN_24, PIN_25, PIN_29, PIO0, TRNG};
use embassy_rp::pio::{self, Pio};
use embassy_rp::trng::{self, Trng};
use static_cell::StaticCell;

/// Maximum concurrent sockets allocated in the shared `embassy-net` stack
/// (DHCP + DNS + SNTP + user application + OTA HTTP/TLS).
pub const MAX_NETWORK_SOCKETS: usize = 5;

static CYW43_FW: &[u8] = include_bytes!("../../../../assets/cyw43-firmware/43439A0.bin");
static CYW43_CLM: &[u8] = include_bytes!("../../../../assets/cyw43-firmware/43439A0_clm.bin");

static CYW43_STATE: StaticCell<Cyw43State> = StaticCell::new();
static NET_RESOURCES: StaticCell<StackResources<MAX_NETWORK_SOCKETS>> = StaticCell::new();
// Keep `Common<'static, PIO0>` alive for `'static` to work around `embassy-rp 0.9.0`
// `on_pio_drop` clearing PIO GPIO `FUNCSEL` at `users == 1` while `sm0` still runs.
static PIO0_COMMON: StaticCell<pio::Common<'static, PIO0>> = StaticCell::new();

/// Concrete `cyw43` runner type wired to Pico 2 W `PIO0` SM0 and `DMA_CH0`.
pub type Pico2WCyw43Runner =
    Cyw43Runner<'static, Output<'static>, PioSpi<'static, PIO0, 0, DMA_CH0>>;

/// Concrete `embassy-net` runner type backed by `cyw43::NetDriver`.
pub type Pico2WNetRunner = NetRunner<'static, NetDriver<'static>>;

/// Hardware pins and peripherals required to initialize Pico 2 W Wi-Fi once.
pub struct WifiPeripherals {
    pub pwr_pin: Peri<'static, PIN_23>,
    pub dio_pin: Peri<'static, PIN_24>,
    pub cs_pin: Peri<'static, PIN_25>,
    pub clk_pin: Peri<'static, PIN_29>,
    pub pio0: Peri<'static, PIO0>,
    pub dma_ch0: Peri<'static, DMA_CH0>,
    pub trng: Peri<'static, TRNG>,
}

/// Initialized Pico 2 W CYW43439 radio awaiting CLM load before TCP/IP stack creation.
pub struct InitializedRadio {
    pub net_device: NetDriver<'static>,
    pub control: Control<'static>,
    pub clm_firmware: &'static [u8],
    pub cyw43_runner: Pico2WCyw43Runner,
    pub trng: Peri<'static, TRNG>,
}

/// Initializes the CYW43439 radio over `PIO0` SPI without creating the TCP/IP
/// stack yet (`embassy_net::new` must run after `control.init` so the hardware
/// MAC address is populated).
///
/// Must be called at most once at application startup (`StaticCell` panics on
/// duplicate initialization, preventing double ownership of wireless pins).
pub async fn init_pico2w_radio(
    hw: WifiPeripherals,
    pio_irq: impl Binding<embassy_rp::interrupt::typelevel::PIO0_IRQ_0, pio::InterruptHandler<PIO0>>,
) -> InitializedRadio {
    let pwr = Output::new(hw.pwr_pin, Level::Low);
    let cs = Output::new(hw.cs_pin, Level::High);

    let pio = Pio::new(hw.pio0, pio_irq);
    let common = PIO0_COMMON.init(pio.common);
    // Pico 2 W integrates Raspberry Pi Radio Module 2 (RM2), whose GSPI bus
    // fails at `DEFAULT_CLOCK_DIVIDER` (75 MHz PIO / 37.5 MHz SPI on RP2350);
    // `RM2_CLOCK_DIVIDER` (50 MHz PIO / 25 MHz SPI) matches upstream Embassy.
    let spi = PioSpi::new(
        common,
        pio.sm0,
        RM2_CLOCK_DIVIDER,
        pio.irq0,
        cs,
        hw.dio_pin,
        hw.clk_pin,
        hw.dma_ch0,
    );

    let state = CYW43_STATE.init(Cyw43State::new());
    let (net_device, control, cyw43_runner) = cyw43::new(state, pwr, spi, CYW43_FW).await;

    InitializedRadio {
        net_device,
        control,
        clm_firmware: CYW43_CLM,
        cyw43_runner,
        trng: hw.trng,
    }
}

/// Creates the single shared DHCPv4 `embassy_net::Stack` seeded from RP2350
/// hardware `TRNG` after `control.init` has populated the radio's MAC address.
///
/// Also returns a fresh 256-bit hardware TRNG seed (`tls_seed`) for TLS handshakes.
pub fn init_pico2w_net_stack(
    net_device: NetDriver<'static>,
    trng_peri: Peri<'static, TRNG>,
    trng_irq: impl Binding<embassy_rp::interrupt::typelevel::TRNG_IRQ, trng::InterruptHandler<TRNG>>
        + 'static,
) -> (Stack<'static>, Pico2WNetRunner, [u8; 32]) {
    let mut trng = Trng::new(trng_peri, trng_irq, Default::default());
    let mut tls_seed = [0u8; 32];
    trng.blocking_fill_bytes(&mut tls_seed);
    let random_seed = u64::from_le_bytes(tls_seed[..8].try_into().unwrap_or([0; 8]));

    let resources = NET_RESOURCES.init(StackResources::new());
    let (stack, runner) = embassy_net::new(
        net_device,
        NetConfig::dhcpv4(Default::default()),
        resources,
        random_seed,
    );
    (stack, runner, tls_seed)
}
