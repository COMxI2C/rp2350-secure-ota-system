//! ============================================================================
//! File:        crates/platform-rp2350/src/transports/http.rs
//! Module:      platform_rp2350::transports::http
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.2.0
//! Description: Bounded, no_std HTTP/1.1 + HTTPS (TLS 1.3) streaming client
//!              over `embassy_net` implementing `system_ports::TransportPort`.
//! Notes:       Supports bounded 3xx redirects (`Location` <= 1280 B for GitHub
//!              Releases CDN URLs), forbids `https -> http` downgrades, enforces
//!              explicit `Content-Length` on binary payloads, and validates X.509
//!              chains with embedded Root CAs + `SntpClock`.
//! ============================================================================

use core::fmt::Write as _;

use boot_contracts::TransportError;
use defmt::{debug, trace, warn};
use embassy_net::Stack;
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Instant, with_timeout};
use embedded_io_async::Write as _;
use embedded_tls::pki::CertVerifier;
use embedded_tls::{
    Aes128GcmSha256, Certificate, CryptoProvider, CryptoRngCore, TlsConfig, TlsConnection,
    TlsContext, TlsError, TlsVerifier,
};
use p256::ecdsa::DerSignature;
use rand_chacha::ChaCha20Rng;
use rand_core::SeedableRng as _;
use system_ports::TransportPort;

use crate::transports::sntp::SntpClock;

const MAX_REDIRECTS: usize = 3;
const MAX_LOCATION_LEN: usize = 1280;
const REQUEST_BUF_LEN: usize = 1536;
const HEADER_LINE_BUF_LEN: usize = 1536;
const HEADER_READ_CHUNK_LEN: usize = 512;
const TLS_CERT_BUF_SIZE: usize = 6144;
pub const TLS_RX_RECORD_LEN: usize = 16640;
pub const TLS_TX_RECORD_LEN: usize = 4096;

static CA_USERTRUST_ECC: &[u8] = include_bytes!("../../certs/usertrust_ecc_root.der");
static CA_ISRG_ROOT_X1: &[u8] = include_bytes!("../../certs/isrg_root_x1.der");

/// Transport URL scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpScheme {
    Http,
    Https,
}

/// Parsed components of an `http(s)://host[:port]/path` endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpUrl<'a> {
    pub scheme: HttpScheme,
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
}

/// Parses an `http://` or `https://` URL.
pub fn parse_http_url(raw: &str) -> Result<HttpUrl<'_>, TransportError> {
    let (scheme, default_port, rest) = if let Some(r) = raw.strip_prefix("https://") {
        (HttpScheme::Https, 443u16, r)
    } else if let Some(r) = raw.strip_prefix("http://") {
        (HttpScheme::Http, 80u16, r)
    } else {
        return Err(TransportError::InvalidFrame);
    };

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
        None => (authority, default_port),
    };
    if host.is_empty() {
        return Err(TransportError::InvalidFrame);
    }

    Ok(HttpUrl {
        scheme,
        host,
        port,
        path,
    })
}

/// Reusable TCP + TLS 1.3 record buffers owned by the caller in static storage.
pub struct HttpClientBuffers<const RX: usize, const TX: usize> {
    pub tcp_rx: [u8; RX],
    pub tcp_tx: [u8; TX],
    pub tls_rx: [u8; TLS_RX_RECORD_LEN],
    pub tls_tx: [u8; TLS_TX_RECORD_LEN],
}

impl<const RX: usize, const TX: usize> Default for HttpClientBuffers<RX, TX> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const RX: usize, const TX: usize> HttpClientBuffers<RX, TX> {
    pub const fn new() -> Self {
        Self {
            tcp_rx: [0u8; RX],
            tcp_tx: [0u8; TX],
            tls_rx: [0u8; TLS_RX_RECORD_LEN],
            tls_tx: [0u8; TLS_TX_RECORD_LEN],
        }
    }
}

/// Tuning parameters for outbound HTTP/HTTPS requests.
#[derive(Debug, Clone, Copy)]
pub struct HttpClientConfig {
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
}

impl Default for HttpClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(8),
            io_timeout: Duration::from_secs(15),
        }
    }
}

/// Metadata reported for an opened `200 OK` HTTP/HTTPS response stream.
#[derive(Debug, Clone, Copy)]
pub struct HttpStreamInfo {
    pub content_length: Option<u64>,
    pub used_tls: bool,
}

/// Distinguishes transport/network errors from consumer closure errors.
#[derive(Debug, Clone, Copy)]
pub enum StreamError<E> {
    Transport(TransportError),
    Handler(E),
}

struct RustPkiProvider<'a> {
    rng: ChaCha20Rng,
    verifier: CertVerifier<'a, Aes128GcmSha256, SntpClock, TLS_CERT_BUF_SIZE>,
}

impl CryptoProvider for RustPkiProvider<'_> {
    type CipherSuite = Aes128GcmSha256;
    type Signature = DerSignature;

    fn rng(&mut self) -> impl CryptoRngCore {
        &mut self.rng
    }

    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> {
        Ok(&mut self.verifier)
    }
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    if host.eq_ignore_ascii_case(domain) {
        return true;
    }
    let Some(prefix_len) = host.len().checked_sub(domain.len()) else {
        return false;
    };
    prefix_len > 0
        && host.as_bytes()[prefix_len - 1] == b'.'
        && host[prefix_len..].eq_ignore_ascii_case(domain)
}

fn select_ca_for_host(host: &str) -> &'static [u8] {
    if host_matches_domain(host, "githubusercontent.com")
        || host_matches_domain(host, "github.io")
    {
        CA_ISRG_ROOT_X1
    } else if host_matches_domain(host, "github.com") {
        CA_USERTRUST_ECC
    } else {
        // Fallback anchor for non-GitHub HTTPS endpoints; customize CA mapping
        // alongside any custom `OtaUpdateSource` endpoint.
        CA_ISRG_ROOT_X1
    }
}

enum HeadAction {
    Ok {
        content_length: Option<u64>,
    },
    Redirect {
        status: u16,
        loc_len: usize,
    },
}

/// Streaming HTTP/1.x response header scanner that skips oversized unrelated
/// headers (such as GitHub's 4+ KiB `content-security-policy`) with bounded RAM.
struct StreamingHeaderParser {
    line: [u8; HEADER_LINE_BUF_LEN],
    line_len: usize,
    line_overflow: bool,
    saw_status: bool,
    status: u16,
    is_redirect: bool,
    content_length: Option<u64>,
    loc_len: usize,
}

impl StreamingHeaderParser {
    const fn new() -> Self {
        Self {
            line: [0u8; HEADER_LINE_BUF_LEN],
            line_len: 0,
            line_overflow: false,
            saw_status: false,
            status: 0,
            is_redirect: false,
            content_length: None,
            loc_len: 0,
        }
    }

    /// Feeds bytes from `chunk`; when `\r\n\r\n` completes, returns
    /// `Ok(Some((action, body_start_index_within_chunk)))`.
    fn feed(
        &mut self,
        chunk: &[u8],
        loc_out: &mut [u8; MAX_LOCATION_LEN],
    ) -> Result<Option<(HeadAction, usize)>, TransportError> {
        for (idx, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                let mut len = self.line_len;
                if len > 0 && self.line[len - 1] == b'\r' {
                    len -= 1;
                }
                let overflow = self.line_overflow;
                self.line_len = 0;
                self.line_overflow = false;

                if len == 0 && !overflow {
                    if !self.saw_status {
                        return Err(TransportError::InvalidFrame);
                    }
                    let action = if self.is_redirect {
                        if self.loc_len == 0 {
                            return Err(TransportError::InvalidFrame);
                        }
                        HeadAction::Redirect {
                            status: self.status,
                            loc_len: self.loc_len,
                        }
                    } else {
                        HeadAction::Ok {
                            content_length: self.content_length,
                        }
                    };
                    return Ok(Some((action, idx + 1)));
                }

                self.process_line(len, overflow, loc_out)?;
            } else if self.line_len < self.line.len() {
                self.line[self.line_len] = b;
                self.line_len += 1;
            } else {
                self.line_overflow = true;
            }
        }
        Ok(None)
    }

    fn process_line(
        &mut self,
        len: usize,
        overflow: bool,
        loc_out: &mut [u8; MAX_LOCATION_LEN],
    ) -> Result<(), TransportError> {
        if !self.saw_status {
            if overflow {
                return Err(TransportError::InvalidFrame);
            }
            let status_line =
                core::str::from_utf8(&self.line[..len]).map_err(|_| TransportError::InvalidFrame)?;
            let mut parts = status_line.split_ascii_whitespace();
            let proto = parts.next().ok_or(TransportError::InvalidFrame)?;
            let code_str = parts.next().ok_or(TransportError::InvalidFrame)?;
            if !proto.starts_with("HTTP/1.") {
                return Err(TransportError::InvalidFrame);
            }
            let status = code_str
                .parse::<u16>()
                .map_err(|_| TransportError::InvalidFrame)?;
            let is_redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
            if status != 200 && !is_redirect {
                warn!("HTTP GET rejected unexpected status={=u16}", status);
                return Err(TransportError::InvalidFrame);
            }
            self.saw_status = true;
            self.status = status;
            self.is_redirect = is_redirect;
            return Ok(());
        }

        if overflow {
            // Safely skip oversized non-essential headers (e.g., Content-Security-Policy).
            return Ok(());
        }

        let raw = &self.line[..len];
        let Some(colon) = raw.iter().position(|&c| c == b':') else {
            return Err(TransportError::InvalidFrame);
        };
        let name = core::str::from_utf8(&raw[..colon])
            .map_err(|_| TransportError::InvalidFrame)?
            .trim();
        let value = core::str::from_utf8(&raw[colon + 1..])
            .map_err(|_| TransportError::InvalidFrame)?
            .trim();

        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .parse::<u64>()
                .map_err(|_| TransportError::InvalidFrame)?;
            if let Some(prev) = self.content_length
                && prev != parsed
            {
                return Err(TransportError::InvalidFrame);
            }
            self.content_length = Some(parsed);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if value
                .as_bytes()
                .windows(7)
                .any(|w| w.eq_ignore_ascii_case(b"chunked"))
            {
                return Err(TransportError::InvalidFrame);
            }
        } else if self.is_redirect && name.eq_ignore_ascii_case("location") {
            let b = value.as_bytes();
            if b.is_empty() || b.len() > loc_out.len() {
                return Err(TransportError::InvalidFrame);
            }
            loc_out[..b.len()].copy_from_slice(b);
            self.loc_len = b.len();
        }
        Ok(())
    }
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

// Keeping `TlsConnection` inline on the call stack avoids heap-boxing `ConnIo` in `no_std`.
#[allow(clippy::large_enum_variant)]
enum ConnIo<'a> {
    Plain(TcpSocket<'a>),
    Tls(TlsConnection<'a, TcpSocket<'a>, Aes128GcmSha256>),
}

impl ConnIo<'_> {
    async fn write_all_timeout(
        &mut self,
        data: &[u8],
        io_timeout: Duration,
    ) -> Result<(), TransportError> {
        match self {
            Self::Plain(sock) => {
                let mut rest = data;
                while !rest.is_empty() {
                    let n = with_timeout(io_timeout, sock.write(rest))
                        .await
                        .map_err(|_| TransportError::Timeout)?
                        .map_err(|_| TransportError::IoFault)?;
                    if n == 0 {
                        return Err(TransportError::Disconnected);
                    }
                    rest = &rest[n..];
                }
                with_timeout(io_timeout, sock.flush())
                    .await
                    .map_err(|_| TransportError::Timeout)?
                    .map_err(|_| TransportError::IoFault)
            }
            Self::Tls(tls) => {
                with_timeout(io_timeout, tls.write_all(data))
                    .await
                    .map_err(|_| TransportError::Timeout)?
                    .map_err(|_| TransportError::IoFault)?;
                with_timeout(io_timeout, tls.flush())
                    .await
                    .map_err(|_| TransportError::Timeout)?
                    .map_err(|_| TransportError::IoFault)
            }
        }
    }

    async fn read_timeout(
        &mut self,
        dst: &mut [u8],
        io_timeout: Duration,
    ) -> Result<usize, TransportError> {
        match self {
            Self::Plain(sock) => with_timeout(io_timeout, sock.read(dst))
                .await
                .map_err(|_| TransportError::Timeout)?
                .map_err(|_| TransportError::Disconnected),
            Self::Tls(tls) => match with_timeout(io_timeout, tls.read(dst))
                .await
                .map_err(|_| TransportError::Timeout)?
            {
                Ok(n) => Ok(n),
                Err(TlsError::ConnectionClosed | TlsError::MissingHandshake) => Ok(0),
                Err(_) => Err(TransportError::Disconnected),
            },
        }
    }
}

/// Active HTTP/HTTPS streaming response implementing `system_ports::TransportPort`.
pub struct HttpResponseReader<'a> {
    conn: ConnIo<'a>,
    prefetch: &'a [u8],
    prefetch_pos: usize,
    content_length: Option<u64>,
    bytes_read: u64,
    io_timeout: Duration,
}

impl HttpResponseReader<'_> {
    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Reads an entire bounded response body (e.g. `manifest.json`) into `out`.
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

impl TransportPort for HttpResponseReader<'_> {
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

        let n = self.conn.read_timeout(&mut buf[..cap], self.io_timeout).await?;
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

/// Fetches a small bounded HTTP/HTTPS resource (`manifest.json`), following up
/// to `MAX_REDIRECTS` `3xx` redirects cleanly without heap-allocating streams.
pub async fn fetch_url_bounded<const RX: usize, const TX: usize>(
    stack: Stack<'static>,
    tls_seed: [u8; 32],
    url_str: &str,
    buffers: &mut HttpClientBuffers<RX, TX>,
    out: &mut [u8],
    cfg: HttpClientConfig,
) -> Result<usize, TransportError> {
    match stream_url_with_transport(
        stack,
        tls_seed,
        url_str,
        buffers,
        cfg,
        false,
        async |_info, mut reader: HttpResponseReader<'_>| reader.read_all_bounded(out).await,
    )
    .await
    {
        Ok(len) => Ok(len),
        Err(StreamError::Transport(e)) | Err(StreamError::Handler(e)) => Err(e),
    }
}

/// Opens an HTTP/HTTPS stream (following bounded `3xx` redirects) and passes
/// the active `200 OK` [`HttpResponseReader`] (`impl TransportPort`) into `f`.
pub async fn stream_url_with_transport<const RX: usize, const TX: usize, F, R, E>(
    stack: Stack<'static>,
    tls_seed: [u8; 32],
    initial_url: &str,
    buffers: &mut HttpClientBuffers<RX, TX>,
    cfg: HttpClientConfig,
    require_content_length: bool,
    handler: F,
) -> Result<R, StreamError<E>>
where
    F: AsyncFnOnce(HttpStreamInfo, HttpResponseReader<'_>) -> Result<R, E>,
{
    let mut active_url_buf = [0u8; MAX_LOCATION_LEN];
    let raw_bytes = initial_url.as_bytes();
    if raw_bytes.len() > active_url_buf.len() {
        return Err(StreamError::Transport(TransportError::InvalidFrame));
    }
    active_url_buf[..raw_bytes.len()].copy_from_slice(raw_bytes);
    let mut active_url_len = raw_bytes.len();
    let mut had_tls = false;

    for hop in 0..=MAX_REDIRECTS {
        let cur_url_str = core::str::from_utf8(&active_url_buf[..active_url_len])
            .map_err(|_| StreamError::Transport(TransportError::InvalidFrame))?;
        let url = parse_http_url(cur_url_str).map_err(StreamError::Transport)?;

        if had_tls && url.scheme == HttpScheme::Http {
            warn!("Refusing HTTPS -> HTTP downgrade redirect");
            return Err(StreamError::Transport(TransportError::InvalidFrame));
        }
        if url.scheme == HttpScheme::Https {
            had_tls = true;
        }

        let ips = with_timeout(
            cfg.connect_timeout,
            stack.dns_query(url.host, DnsQueryType::A),
        )
        .await
        .map_err(|_| StreamError::Transport(TransportError::Timeout))?
        .map_err(|_| StreamError::Transport(TransportError::IoFault))?;
        let remote_ip = *ips.first().ok_or(StreamError::Transport(TransportError::IoFault))?;

        let mut prefetch_buf = [0u8; HEADER_READ_CHUNK_LEN];
        let mut next_loc_buf = [0u8; MAX_LOCATION_LEN];

        let mut sock = TcpSocket::new(stack, &mut buffers.tcp_rx, &mut buffers.tcp_tx);
        sock.set_timeout(Some(cfg.io_timeout));

        debug!(
            "HTTP hop {=usize} connecting {=str}:{=u16} (tls={=bool})",
            hop,
            url.host,
            url.port,
            url.scheme == HttpScheme::Https
        );
        with_timeout(cfg.connect_timeout, sock.connect((remote_ip, url.port)))
            .await
            .map_err(|_| StreamError::Transport(TransportError::Timeout))?
            .map_err(|_| StreamError::Transport(TransportError::IoFault))?;

        let mut conn = match url.scheme {
            HttpScheme::Http => ConnIo::Plain(sock),
            HttpScheme::Https => {
                let ca = select_ca_for_host(url.host);
                let mut tls = TlsConnection::new(sock, &mut buffers.tls_rx, &mut buffers.tls_tx);
                let mut seed = tls_seed;
                let salt = (Instant::now().as_ticks() as u32 ^ (hop as u32).wrapping_mul(0x9E37_79B9))
                    .to_le_bytes();
                for (i, b) in salt.iter().enumerate() {
                    seed[i] ^= *b;
                }
                let rng = ChaCha20Rng::from_seed(seed);
                let config = TlsConfig::new().with_server_name(url.host);
                let verifier = CertVerifier::new(Certificate::X509(ca));
                let provider = RustPkiProvider { rng, verifier };

                with_timeout(cfg.io_timeout, tls.open(TlsContext::new(&config, provider)))
                    .await
                    .map_err(|_| StreamError::Transport(TransportError::Timeout))?
                    .map_err(|e| {
                        warn!("TLS handshake failed for {=str}: {}", url.host, e);
                        StreamError::Transport(TransportError::IoFault)
                    })?;
                ConnIo::Tls(tls)
            }
        };

        let mut req_raw = [0u8; REQUEST_BUF_LEN];
        let mut req = StackBufWriter::new(&mut req_raw);
        let write_fmt_res = if (url.scheme == HttpScheme::Http && url.port == 80)
            || (url.scheme == HttpScheme::Https && url.port == 443)
        {
            write!(
                req,
                "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: rp2350-ota/0.2\r\n\r\n",
                url.path, url.host
            )
        } else {
            write!(
                req,
                "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nUser-Agent: rp2350-ota/0.2\r\n\r\n",
                url.path, url.host, url.port
            )
        };
        write_fmt_res.map_err(|_| StreamError::Transport(TransportError::InvalidFrame))?;

        conn.write_all_timeout(req.as_bytes(), cfg.io_timeout)
            .await
            .map_err(StreamError::Transport)?;

        let mut parser = StreamingHeaderParser::new();
        let mut rx_chunk = [0u8; HEADER_READ_CHUNK_LEN];
        let (action, prefetch_len) = loop {
            let n = conn
                .read_timeout(&mut rx_chunk, cfg.io_timeout)
                .await
                .map_err(StreamError::Transport)?;
            if n == 0 {
                return Err(StreamError::Transport(TransportError::Disconnected));
            }
            if let Some((parsed, body_start)) = parser
                .feed(&rx_chunk[..n], &mut next_loc_buf)
                .map_err(StreamError::Transport)?
            {
                let rem = n - body_start;
                if rem > 0 {
                    prefetch_buf[..rem].copy_from_slice(&rx_chunk[body_start..n]);
                }
                break (parsed, rem);
            }
        };

        match action {
            HeadAction::Redirect { status, loc_len } => {
                if hop == MAX_REDIRECTS {
                    warn!("Exceeded MAX_REDIRECTS ({=usize})", MAX_REDIRECTS);
                    return Err(StreamError::Transport(TransportError::InvalidFrame));
                }
                trace!("Following HTTP {=u16} redirect ({=usize} B)", status, loc_len);
                active_url_buf[..loc_len].copy_from_slice(&next_loc_buf[..loc_len]);
                active_url_len = loc_len;
                drop(conn);
                continue;
            }
            HeadAction::Ok { content_length } => {
                if require_content_length && content_length.is_none() {
                    return Err(StreamError::Transport(TransportError::InvalidFrame));
                }

                let mut prefetch_end = prefetch_len;
                if let Some(expected) = content_length
                    && (prefetch_end as u64) > expected
                {
                    prefetch_end = expected as usize;
                }

                let info = HttpStreamInfo {
                    content_length,
                    used_tls: url.scheme == HttpScheme::Https,
                };
                let reader = HttpResponseReader {
                    conn,
                    prefetch: &prefetch_buf[..prefetch_end],
                    prefetch_pos: 0,
                    content_length,
                    bytes_read: 0,
                    io_timeout: cfg.io_timeout,
                };
                return handler(info, reader).await.map_err(StreamError::Handler);
            }
        }
    }

    Err(StreamError::Transport(TransportError::InvalidFrame))
}
