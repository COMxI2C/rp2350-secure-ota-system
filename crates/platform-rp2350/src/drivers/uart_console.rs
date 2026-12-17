//! ============================================================================
//! File:        crates/platform-rp2350/src/drivers/uart_console.rs
//! Module:      platform_rp2350::drivers::uart_console
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-17
//! Version:     0.1.0
//! Description: Blocking `UART0` serial console adapter (`115200 8N1`) for
//!              continuous bootloader and application diagnostics over SWD probe.
//! Notes:       Uses `embassy_rp::uart::UartTx<Blocking>` on `PIN_0` (`GP0`).
//! ============================================================================

use core::fmt::{self, Arguments, Write};

use embassy_rp::Peri;
use embassy_rp::peripherals::{PIN_0, UART0};
use embassy_rp::uart::{self, Blocking, Config, UartTx};

/// Blocking serial telemetry console bound to RP2350 `UART0` TX (`PIN_0`).
pub struct UartConsole<'d> {
    tx: UartTx<'d, Blocking>,
}

impl<'d> UartConsole<'d> {
    /// Initializes `UART0` TX on `PIN_0` (`GP0`) at `115200 8N1`.
    pub fn new(uart: Peri<'d, UART0>, tx_pin: Peri<'d, PIN_0>) -> Self {
        let mut config = Config::default();
        config.baudrate = 115_200;
        let tx = UartTx::new_blocking(uart, tx_pin, config);
        Self { tx }
    }

    /// Writes a formatted line terminated with `\r\n` and flushes through the
    /// PL011 shift register before returning.
    pub fn log_line(&mut self, args: Arguments<'_>) -> Result<(), uart::Error> {
        // `fmt::Write` never drops data locally except on a UART FIFO write error.
        let _ = self.write_fmt(args);
        self.tx.blocking_write(b"\r\n")?;
        self.flush()
    }

    /// Flushes the `UART0` TX FIFO and waits until the shift register finishes
    /// driving the final stop bit (`!UARTFR.BUSY`).
    pub fn flush(&mut self) -> Result<(), uart::Error> {
        self.tx.blocking_flush()?;
        while self.tx.busy() {
            core::hint::spin_loop();
        }
        Ok(())
    }

    /// Releases ownership of the underlying `UartTx` driver (`C-FREE`).
    pub fn free(self) -> UartTx<'d, Blocking> {
        self.tx
    }
}

impl Write for UartConsole<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.tx.blocking_write(s.as_bytes()).map_err(|_| fmt::Error)
    }
}
