<!--
File:        docs/adr/ADR-007-https-tls13-github-releases-and-sntp-verification.md
Title:       ADR-007: HTTPS/TLS 1.3 Transport, X.509 Chain Verification, SNTP Clock, and GitHub Releases Integration
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-18
Version:     0.5.0
Description: Architectural decision resolving PLT-ADR-05 and narrowing PLT-ADR-03
             with verified TLS 1.3, dual-CA verification, SNTP wall-clock sync,
             and 3xx redirect handling for GitHub Releases distribution.
Notes:       Validated live on RP2350A Pico 2 W against GitHub Releases (`github.com`
             ECDSA P-256/P-384 + `release-assets.githubusercontent.com` RSA-PSS).
-->

# ADR-007: HTTPS/TLS 1.3 Transport, X.509 Chain Verification, SNTP Clock, and GitHub Releases Integration

## Status

Accepted

---

## Context

Transitioning OTA artifact distribution from the temporary local Python HTTP server to public **GitHub Releases** (`OTA-NFR-004`) exposed four concrete platform constraints observed directly against live TLS handshakes and `embedded-tls 0.19.0`:

1. **Dual-CA & RSA-PSS CDN Chains:** `github.com:443` serves an ECDSA P-256/P-384 chain under `USERTrust ECC`, whereas release asset downloads redirect (`302 Found`, ~996-byte `Location` URL accompanied by a ~4.2 KiB `content-security-policy` header) to `release-assets.githubusercontent.com:443`, which serves a 4,119-byte DER chain using **RSA-2048/4096 + RSA-PSS** under `ISRG Root X1`.
2. **Allocator Justification (`ENGINEERING_STANDARDS.md` §7):** `embedded-tls 0.19.0` requires `alloc` when enabling `rsa` verification, while core domain crates (`boot-contracts`, `system-ports`, `boot-core`, `update-core`) and `firmware/bootloader` must remain strictly allocation-free.
3. **Certificate Validity Window (`not_before` / `not_after`):** RP2350 lacks a battery-backed RTC; `embedded-tls` `rustpki` skips expiration checks if `TlsClock::now()` returns `None` (`NoClock`).
4. **Oversized HTTP Redirect Headers:** A naive fixed 2 KiB HTTP header buffer fails on GitHub's ~5.8 KiB `302` response headers.

---

## Decision

1. **Keep Core Crates & Bootloader Strictly Heap-Free; Bound Application Heap (`PLT-ADR-03`):**
   - Enable `embedded-alloc::LlffHeap` with a dedicated static **`32 KiB`** buffer (`TLS_HEAP_MEM`) exclusively inside `firmware/application` for `embedded-tls` RSA verification.
   - Measure total `slot-b` release footprint with TLS + Wi-Fi blobs + heap: **`855,144 B` framed (`~835 KiB` within `1,920 KiB` slot)** and static SRAM well under the `520 KiB` ceiling.

2. **Authenticated TLS 1.3 via `rustpki` + Embedded Root CAs + SNTP (`PLT-ADR-05`, `OTA-NFR-004`):**
   - Implement `crates/platform-rp2350/src/transports/sntp.rs` (`SntpClock` over UDP port 123 against `pool.ntp.org` / `time.cloudflare.com`) so X.509 validity dates are verified on every TLS handshake.
   - Embed `USERTrust ECC` and `ISRG Root X1` DER anchors in `platform-rp2350` (`CertVerifier<..., 6144>`) seeded from RP2350 hardware `TRNG` (`ChaCha20Rng`).

3. **Streaming HTTP Header Scanner & Safe Redirects (`http.rs`):**
   - Replace full-buffer `httparse` header accumulation with `StreamingHeaderParser` (skipping unrelated oversized lines such as `content-security-policy` while preserving `Location` up to `1280 B` and exact `Content-Length` framing).
   - Follow up to `3` `301/302/303/307/308` redirects via `AsyncFnOnce` scoped stream lifetimes (`stream_url_with_transport`), explicitly rejecting `https -> http` downgrades.

---

## Alternatives

- **Disabling TLS Certificate Verification (`UnsecureProvider`):** Rejected; violates `OTA-NFR-004` and exposes manifest discovery to MITM attacks.
- **Buffering Entire 8 KiB HTTP Headers in RAM:** Rejected in favor of `StreamingHeaderParser` to conserve SRAM alongside TLS record buffers (`16,640 + 4,096 B`).

---

## Consequences

- **Benefits:**
  - Verified on RP2350A silicon: synced UTC epoch via SNTP, completed dual-hop TLS 1.3 handshakes against `github.com:443` (`USERTrust ECC`, ECDSA) and `release-assets.githubusercontent.com:443` (`ISRG Root X1`, `RSA-PSS`), parsed `302` redirects cleanly, and kept `update-core` / `OtaService` transport-agnostic.
- **Trade-offs:**
  - Adds a bounded `32 KiB` static heap and `20.25 KiB` TLS record buffers in `firmware/application` (zero impact on Stage 2 bootloader).
  - Relies on `embedded-tls 0.19.0` `MAX_SAN_DNS_NAMES = 3` (documented in `docs/ECOSYSTEM_GAPS.md`), which currently includes `*.githubusercontent.com` at index 2 of GitHub's CDN SAN list.
