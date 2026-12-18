//! ============================================================================
//! File:        crates/platform-rp2350/src/transports/sntp.rs
//! Module:      platform_rp2350::transports::sntp
//! Author:      Carlos Daniel Perdomo Vela
//! Date:        2026-12-18
//! Version:     0.1.0
//! Description: Lightweight UDP SNTPv4 wall-clock synchronizer feeding
//!              `embedded_tls::pki::TlsClock` for X.509 certificate validity
//!              verification on devices without a battery-backed RTC.
//! Notes:       Uses 32-bit atomics (safe until year 2106) for Cortex-M33 portability.
//! ============================================================================

use core::sync::atomic::{AtomicU32, Ordering};

use boot_contracts::TransportError;
use defmt::{debug, warn};
use embassy_net::Stack;
use embassy_net::dns::DnsQueryType;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_time::{Duration, Instant, with_timeout};
use embedded_tls::TlsClock;

const NTP_UNIX_EPOCH_OFFSET: u64 = 2_208_988_800;
/// Build-time floor (`2026-01-01T00:00:00Z`) rejecting trivially stale/zero NTP replies.
/// Note: UDP SNTPv4 is unauthenticated; firmware authenticity never relies on TLS
/// transport time alone, as `BootVerification` independently checks ECDSA P-256 + floor.
const MIN_VALID_UNIX_EPOCH: u64 = 1_767_225_600;
const NTP_PORT: u16 = 123;
const NTP_SERVERS: [&str; 2] = ["pool.ntp.org", "time.cloudflare.com"];

static SYNCED_UNIX_SECS: AtomicU32 = AtomicU32::new(0);
static SYNCED_UPTIME_SECS: AtomicU32 = AtomicU32::new(0);

/// Wall-clock source queried by `embedded-tls` `CertVerifier` during handshakes.
pub struct SntpClock;

impl TlsClock for SntpClock {
    fn now() -> Option<u64> {
        let base_unix = SYNCED_UNIX_SECS.load(Ordering::Relaxed);
        if base_unix == 0 {
            return None;
        }
        let base_uptime = SYNCED_UPTIME_SECS.load(Ordering::Relaxed);
        let now_uptime = Instant::now().as_secs() as u32;
        let elapsed = now_uptime.saturating_sub(base_uptime);
        Some(base_unix as u64 + elapsed as u64)
    }
}

/// Returns true once wall-clock time has been synchronized via SNTP.
pub fn is_time_synced() -> bool {
    SYNCED_UNIX_SECS.load(Ordering::Relaxed) != 0
}

/// Synchronizes UTC UNIX time over UDP SNTPv4 (`port 123`).
pub async fn sync_sntp_time(stack: Stack<'static>) -> Result<u64, TransportError> {
    let mut rx_meta = [PacketMetadata::EMPTY; 2];
    let mut tx_meta = [PacketMetadata::EMPTY; 2];
    let mut rx_buf = [0u8; 64];
    let mut tx_buf = [0u8; 64];

    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
    socket.bind(0).map_err(|_| TransportError::IoFault)?;

    for host in NTP_SERVERS {
        let Ok(Ok(ips)) = with_timeout(
            Duration::from_secs(4),
            stack.dns_query(host, DnsQueryType::A),
        )
        .await
        else {
            continue;
        };
        let Some(&ip) = ips.first() else {
            continue;
        };

        let mut req = [0u8; 48];
        req[0] = 0x1B; // LI=0, VN=3, Mode=3 (Client)

        if with_timeout(Duration::from_secs(3), socket.send_to(&req, (ip, NTP_PORT)))
            .await
            .is_err()
        {
            continue;
        }

        let mut resp = [0u8; 48];
        let recv_res = with_timeout(Duration::from_secs(4), socket.recv_from(&mut resp)).await;
        if let Ok(Ok((len, _))) = recv_res
            && len >= 48
        {
            let ntp_secs = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]) as u64;
            if let Some(unix_secs) = ntp_secs.checked_sub(NTP_UNIX_EPOCH_OFFSET)
                && unix_secs >= MIN_VALID_UNIX_EPOCH
                && let Ok(unix_u32) = u32::try_from(unix_secs)
            {
                let uptime_u32 = Instant::now().as_secs() as u32;
                SYNCED_UPTIME_SECS.store(uptime_u32, Ordering::Relaxed);
                SYNCED_UNIX_SECS.store(unix_u32, Ordering::Relaxed);
                debug!("SNTP synced via {=str}: unix={=u64}", host, unix_secs);
                return Ok(unix_secs);
            }
        }
        warn!("SNTP invalid/timeout response from {=str}", host);
    }

    Err(TransportError::Timeout)
}
