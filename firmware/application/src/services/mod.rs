//! ============================================================================
//! File:        firmware/application/src/services/mod.rs
//! Module:      rp2350_ota_application::services
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Extensible system services registry grouping independent
//!              background services (`console`, `network`, `ota`) consumed by
//!              upper-layer application tasks via lightweight handles.
//! Notes:       Each service owns its hardware/domain slice without cross-coupling.
//! ============================================================================

pub mod console;
pub mod network;
pub mod ota;

pub(crate) mod build_config {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/wifi_config.rs"));
}

pub(crate) mod pubkey_config {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/pubkey.rs"));
}

use defmt::error;
use embassy_executor::Spawner;
use platform_rp2350::drivers::flash::Rp2350Flash;
use platform_rp2350::drivers::sha256::Sha256;
use platform_rp2350::drivers::system::Rp2350SystemControl;
use platform_rp2350::drivers::uart_console::UartConsole;
use platform_rp2350::drivers::wifi::WifiPeripherals;
use platform_rp2350::partitions::PICO2W_FLASH_SIZE;

use self::console::ConsoleHandle;
use self::network::{NetworkHandle, NetworkService};
use self::ota::{OtaHandle, OtaService};

/// Grouped handles to active platform/system services available to the
/// upper-layer application and user tasks.
#[derive(Clone, Copy)]
pub struct SystemServices {
    pub console: ConsoleHandle,
    pub network: NetworkHandle,
    pub ota: Option<OtaHandle>,
}

/// Starts all independent system services once and returns cloneable handles.
pub async fn start_system_services(
    spawner: Spawner,
    uart_console: UartConsole<'static>,
    wifi_hw: WifiPeripherals,
    flash: Rp2350Flash<'static, PICO2W_FLASH_SIZE>,
    sys: Rp2350SystemControl<'static>,
) -> SystemServices {
    let console = ConsoleHandle::init(uart_console).await;
    let network = NetworkService::start(spawner, wifi_hw, console).await;

    let ota = match Sha256::take().and_then(Sha256::enable) {
        Ok(sha256) => Some(OtaService::start(
            spawner,
            sha256,
            flash,
            sys,
            network,
            console,
        )),
        Err(err) => {
            error!(
                "Failed to initialize SHA-256 for OTA service ({}); continuing without OTA",
                err
            );
            console
                .log_line(format_args!(
                    "[app] OTA disabled (SHA-256 init error: {err:?})"
                ))
                .await;
            None
        }
    };

    SystemServices {
        console,
        network,
        ota,
    }
}
