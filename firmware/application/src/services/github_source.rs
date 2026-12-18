//! ============================================================================
//! File:        firmware/application/src/services/github_source.rs
//! Module:      rp2350_ota_application::services::github_source
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.1.0
//! Description: Default [`OtaUpdateSource`] implementation polling a remote
//!              JSON `manifest.json` feed (GitHub Releases HTTPS/TLS 1.3 or HTTP
//!              dev server) with SNTP clock sync and bounded 302 redirects.
//! Notes:       Replace this module's wiring in `services/mod.rs` to adopt a
//!              custom server, MQTT, UART, or BLE source without touching `ota.rs`.
//! ============================================================================

use core::fmt::Write as _;

use boot_contracts::{IMAGE_HEADER_SIZE, SemVer, SlotId, TransportError, UpdateError, UpdateRequest};
use defmt::{debug, info, warn};
use platform_rp2350::partitions::PICO2W_FLASH_LAYOUT;
use platform_rp2350::transports::http::{
    HttpClientBuffers, HttpClientConfig, HttpResponseReader, HttpScheme, StreamError,
    fetch_url_bounded, parse_http_url, stream_url_with_transport,
};
use platform_rp2350::transports::sntp;
use serde::Deserialize;
use static_cell::StaticCell;

use crate::services::console::ConsoleHandle;
use crate::services::network::NetworkHandle;
use crate::services::ota_source::{
    ActiveFirmwareInfo, CandidateOffer, CandidateStreamConsumer, OtaSourceError, OtaUpdateSource,
};

static HTTP_CLIENT_BUFS: StaticCell<HttpClientBuffers<2048, 1024>> = StaticCell::new();

#[derive(Deserialize)]
struct FeedManifest<'a> {
    manifest_version: u32,
    #[serde(borrow)]
    target_id: &'a str,
    #[serde(borrow)]
    version: &'a str,
    security_version: u32,
    #[serde(borrow)]
    artifacts: FeedArtifacts<'a>,
}

#[derive(Deserialize)]
struct FeedArtifacts<'a> {
    #[serde(borrow)]
    slot_a: Option<FeedArtifact<'a>>,
    #[serde(borrow)]
    slot_b: Option<FeedArtifact<'a>>,
}

#[derive(Deserialize)]
struct FeedArtifact<'a> {
    #[serde(borrow)]
    file: &'a str,
    size: u64,
}

/// [`OtaUpdateSource`] backed by a GitHub Releases (or compatible HTTP/HTTPS)
/// `manifest.json` feed and relative signed `.ota.bin` release assets.
pub struct GitHubReleasesSource {
    network: NetworkHandle,
    console: ConsoleHandle,
    manifest_url: &'static str,
    client_bufs: &'static mut HttpClientBuffers<2048, 1024>,
    reported_up_to_date: bool,
}

impl GitHubReleasesSource {
    /// Creates the default HTTPS/HTTP release source using static transport buffers.
    pub fn new(
        network: NetworkHandle,
        console: ConsoleHandle,
        manifest_url: &'static str,
    ) -> Self {
        Self {
            network,
            console,
            manifest_url,
            client_bufs: HTTP_CLIENT_BUFS.init(HttpClientBuffers::new()),
            reported_up_to_date: false,
        }
    }
}

impl OtaUpdateSource for GitHubReleasesSource {
    async fn check_for_update(
        &mut self,
        active: &ActiveFirmwareInfo,
    ) -> Result<Option<CandidateOffer>, TransportError> {
        let (stack, _) = self.network.wait_ready().await;

        let manifest_url = parse_http_url(self.manifest_url)?;

        if manifest_url.scheme == HttpScheme::Https && !sntp::is_time_synced() {
            match sntp::sync_sntp_time(stack).await {
                Ok(unix_secs) => {
                    info!("SNTP UTC time synced (unix={=u64})", unix_secs);
                    self.console
                        .log_line(format_args!("[ota] SNTP synced (unix={unix_secs})"))
                        .await;
                }
                Err(err) => {
                    warn!("SNTP sync failed ({}); deferring HTTPS poll", err);
                    return Err(err);
                }
            }
        }

        let mut manifest_buf = [0u8; 1024];
        let cfg = HttpClientConfig::default();
        let tls_seed = self.network.tls_seed();

        let manifest_len = fetch_url_bounded(
            stack,
            tls_seed,
            self.manifest_url,
            self.client_bufs,
            &mut manifest_buf,
            cfg,
        )
        .await?;

        let Ok((manifest, _)) =
            serde_json_core::from_slice::<FeedManifest<'_>>(&manifest_buf[..manifest_len])
        else {
            warn!("Failed parsing manifest.json ({=usize} B)", manifest_len);
            return Err(TransportError::InvalidFrame);
        };

        if manifest.manifest_version != 1 || manifest.target_id != "rp2350" {
            warn!(
                "Manifest target/version incompatible (target={=str})",
                manifest.target_id
            );
            return Err(TransportError::InvalidFrame);
        }
        let Some(candidate_ver) = parse_semver(manifest.version) else {
            warn!("Manifest invalid SemVer: {=str}", manifest.version);
            return Err(TransportError::InvalidFrame);
        };

        if candidate_ver <= active.version
            || manifest.security_version < active.anti_rollback_floor
        {
            if !self.reported_up_to_date {
                info!(
                    "Firmware up-to-date (slot={}, active={=u16}.{=u16}.{=u16}, feed={=u16}.{=u16}.{=u16}, floor={=u32})",
                    active.slot,
                    active.version.major,
                    active.version.minor,
                    active.version.patch,
                    candidate_ver.major,
                    candidate_ver.minor,
                    candidate_ver.patch,
                    active.anti_rollback_floor
                );
                self.console
                    .log_line(format_args!(
                        "[ota] Up-to-date ({:?} v{}.{}.{}, feed v{}.{}.{})",
                        active.slot,
                        active.version.major,
                        active.version.minor,
                        active.version.patch,
                        candidate_ver.major,
                        candidate_ver.minor,
                        candidate_ver.patch
                    ))
                    .await;
                self.reported_up_to_date = true;
            } else {
                debug!(
                    "Manifest poll: up-to-date (v{=u16}.{=u16}.{=u16})",
                    active.version.major, active.version.minor, active.version.patch
                );
            }
            return Ok(None);
        }

        let target_slot = active.slot.other();
        let artifact = match target_slot {
            SlotId::SlotA => manifest.artifacts.slot_a.as_ref(),
            SlotId::SlotB => manifest.artifacts.slot_b.as_ref(),
        };
        let Some(artifact) = artifact else {
            warn!("Manifest missing artifact for inactive slot {}", target_slot);
            return Err(TransportError::InvalidFrame);
        };
        if artifact.size < IMAGE_HEADER_SIZE as u64
            || artifact.size > PICO2W_FLASH_LAYOUT.slot_size as u64
        {
            warn!("Candidate size {=u64} out of slot bounds", artifact.size);
            return Err(TransportError::InvalidFrame);
        }

        let offer = CandidateOffer::new(
            target_slot,
            candidate_ver,
            manifest.security_version,
            artifact.size as u32,
            artifact.file,
        )?;
        Ok(Some(offer))
    }

    async fn stream_candidate<C: CandidateStreamConsumer>(
        &mut self,
        offer: &CandidateOffer,
        mut consumer: C,
    ) -> Result<UpdateRequest, OtaSourceError> {
        let (stack, _) = self.network.wait_ready().await;

        let manifest_url = parse_http_url(self.manifest_url).map_err(OtaSourceError::Transport)?;
        let mut path_buf = FixedPathBuf::new();
        let artifact_path = resolve_relative_path(manifest_url.path, offer.locator(), &mut path_buf)
            .map_err(OtaSourceError::Transport)?;

        let mut full_url_raw = [0u8; 320];
        let full_url_len = build_artifact_url(&manifest_url, artifact_path, &mut full_url_raw)
            .map_err(OtaSourceError::Transport)?;
        let artifact_url = core::str::from_utf8(&full_url_raw[..full_url_len])
            .map_err(|_| OtaSourceError::Transport(TransportError::InvalidFrame))?;

        let cfg = HttpClientConfig::default();
        let tls_seed = self.network.tls_seed();
        let expected_size = u64::from(offer.total_bytes);

        match stream_url_with_transport(
            stack,
            tls_seed,
            artifact_url,
            self.client_bufs,
            cfg,
            true,
            async |info, bin_reader: HttpResponseReader<'_>| {
                if info.content_length != Some(expected_size) {
                    return Err(UpdateError::Transport(TransportError::InvalidFrame));
                }
                consumer.consume(bin_reader).await
            },
        )
        .await
        {
            Ok(req) => Ok(req),
            Err(StreamError::Transport(err)) => Err(OtaSourceError::Transport(err)),
            Err(StreamError::Handler(err)) => Err(OtaSourceError::Update(err)),
        }
    }
}

struct FixedPathBuf {
    buf: [u8; 160],
    len: usize,
}

impl FixedPathBuf {
    fn new() -> Self {
        Self {
            buf: [0u8; 160],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("/")
    }
}

impl core::fmt::Write for FixedPathBuf {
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

fn resolve_relative_path<'a>(
    base_path: &str,
    file: &str,
    out: &'a mut FixedPathBuf,
) -> Result<&'a str, TransportError> {
    if file.starts_with('/') {
        write!(out, "{file}").map_err(|_| TransportError::InvalidFrame)?;
        return Ok(out.as_str());
    }
    let prefix = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    write!(out, "{prefix}{file}").map_err(|_| TransportError::InvalidFrame)?;
    Ok(out.as_str())
}

fn build_artifact_url(
    base: &platform_rp2350::transports::http::HttpUrl<'_>,
    artifact_path: &str,
    out: &mut [u8; 320],
) -> Result<usize, TransportError> {
    struct BufWriter<'a> {
        buf: &'a mut [u8],
        len: usize,
    }
    impl core::fmt::Write for BufWriter<'_> {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let b = s.as_bytes();
            if self.len + b.len() > self.buf.len() {
                return Err(core::fmt::Error);
            }
            self.buf[self.len..self.len + b.len()].copy_from_slice(b);
            self.len += b.len();
            Ok(())
        }
    }

    let scheme_str = match base.scheme {
        HttpScheme::Http => "http",
        HttpScheme::Https => "https",
    };
    let default_port = match base.scheme {
        HttpScheme::Http => 80u16,
        HttpScheme::Https => 443u16,
    };

    let mut w = BufWriter { buf: out, len: 0 };
    let res = if base.port == default_port {
        write!(w, "{}://{}{}", scheme_str, base.host, artifact_path)
    } else {
        write!(
            w,
            "{}://{}:{}{}",
            scheme_str, base.host, base.port, artifact_path
        )
    };
    res.map_err(|_| TransportError::InvalidFrame)?;
    Ok(w.len)
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let mut parts = raw.trim().split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts.next()?.parse::<u16>().ok()?;
    let patch = parts.next()?.parse::<u16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer::new(major, minor, patch))
}
