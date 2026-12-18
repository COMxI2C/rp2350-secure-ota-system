//! ============================================================================
//! File:        firmware/application/src/services/console.rs
//! Module:      rp2350_ota_application::services::console
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Shared serial console service (`ConsoleHandle`) synchronizing
//!              `UART0` diagnostic output across independent services and tasks.
//! Notes:       Uses an async Embassy mutex with bounded static storage.
//! ============================================================================

use core::fmt::Arguments;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use platform_rp2350::drivers::uart_console::UartConsole;

static SHARED_CONSOLE: Mutex<CriticalSectionRawMutex, Option<UartConsole<'static>>> =
    Mutex::new(None);

/// Lightweight `Copy` handle allowing services and tasks to emit synchronized
/// serial log lines without taking exclusive peripheral ownership.
#[derive(Clone, Copy)]
pub struct ConsoleHandle;

impl ConsoleHandle {
    /// Initializes the shared serial console singleton once at service startup.
    pub(crate) async fn init(console: UartConsole<'static>) -> Self {
        let mut guard = SHARED_CONSOLE.lock().await;
        *guard = Some(console);
        Self
    }

    /// Writes a formatted diagnostic line over `UART0` and flushes cleanly.
    pub async fn log_line(&self, args: Arguments<'_>) {
        let mut guard = SHARED_CONSOLE.lock().await;
        if let Some(console) = guard.as_mut() {
            let _ = console.log_line(args);
        }
    }
}
