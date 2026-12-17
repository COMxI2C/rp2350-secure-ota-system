//! ============================================================================
//! File:        crates/system-ports/src/transport.rs
//! Module:      system_ports::transport
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-16
//! Version:     0.2.0
//! Description: Asynchronous OTA payload transport trait (`TransportPort`).
//! Notes:       Decouples `update-core` from Wi-Fi, UART, USB, or host mocks.
//! ============================================================================

use boot_contracts::TransportError;

/// Asynchronous source of firmware update payload chunks.
///
/// Decouples `update-core` from concrete communication mechanisms (Wi-Fi TCP/HTTP
/// over `embassy-net`, UART framing, USB, or in-memory host test streams).
#[allow(async_fn_in_trait)]
pub trait TransportPort {
    /// Reads the next payload chunk into `buf`.
    ///
    /// Returns the number of bytes written into `buf`, or `Ok(0)` when the
    /// transfer reaches end-of-stream cleanly.
    async fn next_chunk(&mut self, buf: &mut [u8]) -> Result<usize, TransportError>;
}

#[cfg(test)]
mod tests {
    use core::future::Future;
    use core::pin::pin;
    use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    use super::*;

    struct SliceTransport<'a> {
        data: &'a [u8],
        offset: usize,
    }

    impl TransportPort for SliceTransport<'_> {
        async fn next_chunk(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
            let remaining = self.data.len().saturating_sub(self.offset);
            let n = remaining.min(buf.len());
            buf[..n].copy_from_slice(&self.data[self.offset..self.offset + n]);
            self.offset += n;
            Ok(n)
        }
    }

    fn noop_waker() -> Waker {
        const VTABLE: RawWakerVTable = RawWakerVTable::new(
            |p| RawWaker::new(p, &VTABLE),
            |_| {},
            |_| {},
            |_| {},
        );
        // SAFETY: VTABLE functions are stateless no-ops and the null pointer is never dereferenced.
        unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) }
    }

    #[test]
    fn transport_streams_chunks_until_eof() {
        let mut transport = SliceTransport {
            data: b"OTA-PAYLOAD",
            offset: 0,
        };
        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        let mut buf = [0u8; 4];

        let mut total = [0u8; 11];
        let mut pos = 0;

        loop {
            let n = {
                let fut = pin!(transport.next_chunk(&mut buf));
                let Poll::Ready(res) = fut.poll(&mut cx) else {
                    panic!("slice transport must resolve immediately");
                };
                res.expect("chunk read succeeds")
            };
            if n == 0 {
                break;
            }
            total[pos..pos + n].copy_from_slice(&buf[..n]);
            pos += n;
        }

        assert_eq!(&total[..pos], b"OTA-PAYLOAD");
    }
}
