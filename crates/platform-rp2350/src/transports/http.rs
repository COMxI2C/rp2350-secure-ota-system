//! ============================================================================
//! File:        crates/platform-rp2350/src/transports/http.rs
//! Module:      platform_rp2350::transports::http
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.1.0
//! Description: Bounded, no_std HTTP/1.1 streaming client over `embassy_net`
//!              implementing `system_ports::TransportPort` for OTA transfers.
//! Notes:       Enforces explicit `Content-Length` on binary streams so early
//!              TCP FIN returns `TransportError::Disconnected` rather than EOF.
//!              Plain HTTP only in 5B; HTTPS/TLS wraps this boundary in 5C/5D.
//! ============================================================================

use core::fmt::Write as _;

use boot_contracts::TransportError;
use defmt::{debug, trace, warn};
use embassy_net::Stack;
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, with_timeout};
use system_ports::TransportPort;

const MAX_HTTP_HEADERS: usize = 24;
const REQUEST_BUF_LEN: usize = 320;

/// Parsed components of an `http://host[:port]/path` endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpUrl<'a> {
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
}

/// Parses an HTTP URL (`http://host[:port]/path`), rejecting `https://` until TLS
/// support is enabled in subsequent phases.
pub fn parse_http_url(raw: &str) -> Result<HttpUrl<'_>, TransportError> {
    let rest = raw.strip_prefix("http://").ok_or(TransportError::InvalidFrame)?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(TransportError::InvalidFrame);
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let parsed = p.parse::<u16>().map_err(|_| TransportError::InvalidFrame)?;
            if parsed == 0 {
                return Err(TransportError::InvalidFrame);
            }
            (h, parsed)
        }
        None => (authority, 80),
    };
    if host.is_empty() {
        return Err(TransportError::InvalidFrame);
    }
    Ok(HttpUrl { host, port, path })
}

/// Reusable TX/RX ring storage for one TCP HTTP transfer without heap usage.
pub struct HttpSocketBuffers<const RX: usize, const TX: usize> {
    pub rx: [u8; RX],
    pub tx: [u8; TX],
}

impl<const RX: usize, const TX: usize> HttpSocketBuffers<RX, TX> {
    pub const fn new() -> Self {
        Self {
            rx: [0u8; RX],
            tx: [0u8; TX],
        }
    }
}

/// Tuning parameters for outbound HTTP requests.
#[derive(Debug, Clone, Copy)]
pub struct HttpClientConfig {
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
}

impl Default for HttpClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(10),
        }
    }
}

struct ParsedHead {
    content_length: Option<u64>,
    body_offset: usize,
}

fn parse_http_head(buf: &[u8]) -> Result<Option<ParsedHead>, TransportError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HTTP_HEADERS];
    let mut resp = httparse::Response::new(&mut headers);
    let body_offset = match resp.parse(buf) {
        Ok(httparse::Status::Partial) => return Ok(None),
        Ok(httparse::Status::Complete(offset)) => offset,
        Err(_) => return Err(TransportError::InvalidFrame),
    };

    let status = resp.code.ok_or(TransportError::InvalidFrame)?;
    if status != 200 {
        warn!("HTTP GET rejected unexpected status={=u16}", status);
        return Err(TransportError::InvalidFrame);
    }

    let mut content_length = None;
    for header in resp.headers.iter() {
        if header.name.eq_ignore_ascii_case("content-length") {
            let val = core::str::from_utf8(header.value)
                .map_err(|_| TransportError::InvalidFrame)?
                .trim();
            let parsed = val
                .parse::<u64>()
                .map_err(|_| TransportError::InvalidFrame)?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err(TransportError::InvalidFrame);
            }
            content_length = Some(parsed);
        } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
            let val = core::str::from_utf8(header.value)
                .map_err(|_| TransportError::InvalidFrame)?;
            if val.as_bytes().windows(7).any(|w| w.eq_ignore_ascii_case(b"chunked")) {
                return Err(TransportError::InvalidFrame);
            }
        }
    }

    Ok(Some(ParsedHead {
        content_length,
        body_offset,
    }))
}

struct StackBufWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> StackBufWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl core::fmt::Write for StackBufWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

/// Active HTTP/1.1 streaming response implementing `system_ports::TransportPort`.
pub struct HttpResponseStream<'a, const RX: usize, const TX: usize> {
    socket: TcpSocket<'a>,
    prefetch: &'a [u8],
    prefetch_pos: usize,
    content_length: Option<u64>,
    bytes_read: u64,
    io_timeout: Duration,
}

impl<'a, const RX: usize, const TX: usize> HttpResponseStream<'a, RX, TX> {
    /// Opens an HTTP/1.1 `GET` stream. When `require_content_length` is true,
    /// responses lacking `Content-Length` are rejected with `InvalidFrame`.
    pub async fn open(
        stack: Stack<'static>,
        url: HttpUrl<'_>,
        buffers: &'a mut HttpSocketBuffers<RX, TX>,
        hdr_buf: &'a mut [u8],
        cfg: HttpClientConfig,
        require_content_length: bool,
    ) -> Result<Self, TransportError> {
        let ips = with_timeout(
            cfg.connect_timeout,
            stack.dns_query(url.host, DnsQueryType::A),
        )
        .await
        .map_err(|_| TransportError::Timeout)?
        .map_err(|_| TransportError::IoFault)?;
        let remote_ip = *ips.first().ok_or(TransportError::IoFault)?;

        let mut socket = TcpSocket::new(stack, &mut buffers.rx, &mut buffers.tx);
        socket.set_timeout(Some(cfg.io_timeout));

        debug!(
            "HTTP GET connecting http://{=str}:{=u16}{=str}",
            url.host, url.port, url.path
        );
        with_timeout(cfg.connect_timeout, socket.connect((remote_ip, url.port)))
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(|_| TransportError::IoFault)?;

        let mut req_raw = [0u8; REQUEST_BUF_LEN];
        let mut req = StackBufWriter::new(&mut req_raw);
        write!(
            req,
            "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nUser-Agent: rp2350-ota/0.2\r\n\r\n",
            url.path, url.host, url.port
        )
        .map_err(|_| TransportError::InvalidFrame)?;

        write_all_with_timeout(&mut socket, req.as_bytes(), cfg.io_timeout).await?;

        let mut hdr_len = 0usize;
        let head = loop {
            if hdr_len >= hdr_buf.len() {
                return Err(TransportError::InvalidFrame);
            }
            let n = with_timeout(cfg.io_timeout, socket.read(&mut hdr_buf[hdr_len..]))
                .await
                .map_err(|_| TransportError::Timeout)?
                .map_err(|_| TransportError::Disconnected)?;
            if n == 0 {
                return Err(TransportError::Disconnected);
            }
            hdr_len += n;
            if let Some(parsed) = parse_http_head(&hdr_buf[..hdr_len])? {
                break parsed;
            }
        };

        if require_content_length && head.content_length.is_none() {
            return Err(TransportError::InvalidFrame);
        }

        let mut prefetch_end = hdr_len;
        if let Some(expected) = head.content_length {
            let max_end = head.body_offset.saturating_add(expected as usize);
            if prefetch_end > max_end {
                prefetch_end = max_end;
            }
        }

        trace!(
            "HTTP 200 OK (content_length={}, prefetch={=usize} B)",
            head.content_length,
            prefetch_end.saturating_sub(head.body_offset)
        );

        Ok(Self {
            socket,
            prefetch: &hdr_buf[head.body_offset..prefetch_end],
            prefetch_pos: 0,
            content_length: head.content_length,
            bytes_read: 0,
            io_timeout: cfg.io_timeout,
        })
    }

    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Reads an entire bounded response payload (e.g. `manifest.json`) into `out`.
    pub async fn read_all_bounded(&mut self, out: &mut [u8]) -> Result<usize, TransportError> {
        if let Some(expected) = self.content_length
            && expected > out.len() as u64
        {
            return Err(TransportError::InvalidFrame);
        }

        let mut pos = 0usize;
        loop {
            if pos >= out.len() {
                let mut probe = [0u8; 1];
                let extra = self.next_chunk(&mut probe).await?;
                return if extra == 0 {
                    Ok(pos)
                } else {
                    Err(TransportError::InvalidFrame)
                };
            }
            let n = self.next_chunk(&mut out[pos..]).await?;
            if n == 0 {
                return Ok(pos);
            }
            pos += n;
        }
    }
}

impl<const RX: usize, const TX: usize> TransportPort for HttpResponseStream<'_, RX, TX> {
    async fn next_chunk(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(expected) = self.content_length
            && self.bytes_read >= expected
        {
            return Ok(0);
        }

        let cap = match self.content_length {
            Some(expected) => {
                let remaining = (expected - self.bytes_read).min(usize::MAX as u64) as usize;
                buf.len().min(remaining)
            }
            None => buf.len(),
        };

        if self.prefetch_pos < self.prefetch.len() {
            let avail = &self.prefetch[self.prefetch_pos..];
            let copy_len = avail.len().min(cap);
            buf[..copy_len].copy_from_slice(&avail[..copy_len]);
            self.prefetch_pos += copy_len;
            self.bytes_read += copy_len as u64;
            return Ok(copy_len);
        }

        let n = with_timeout(self.io_timeout, self.socket.read(&mut buf[..cap]))
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(|_| TransportError::Disconnected)?;

        if n == 0 {
            if let Some(expected) = self.content_length
                && self.bytes_read < expected
            {
                warn!(
                    "HTTP stream truncated ({=u64}/{=u64} bytes received)",
                    self.bytes_read, expected
                );
                return Err(TransportError::Disconnected);
            }
            return Ok(0);
        }

        self.bytes_read += n as u64;
        Ok(n)
    }
}

async fn write_all_with_timeout(
    socket: &mut TcpSocket<'_>,
    mut data: &[u8],
    io_timeout: Duration,
) -> Result<(), TransportError> {
    while !data.is_empty() {
        let written = with_timeout(io_timeout, socket.write(data))
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(|_| TransportError::IoFault)?;
        if written == 0 {
            return Err(TransportError::Disconnected);
        }
        data = &data[written..];
    }
    with_timeout(io_timeout, socket.flush())
        .await
        .map_err(|_| TransportError::Timeout)?
        .map_err(|_| TransportError::IoFault)?;
    Ok(())
}
