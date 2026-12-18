<!--
File:        docs/adr/ADR-006-wireless-services-http-transport-and-incremental-xip-staging.md
Title:       ADR-006: Extensible System Services, Bounded HTTP/1.1 TransportPort, and Incremental XIP Staging
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-18
Version:     0.4.0
Description: Architectural decision narrowing ARCH-ADR-02, ARCH-ADR-03,
             STO-ADR-04, and PLT-ADR-05 for shared Wi-Fi services, decoupled
             HTTP transport, and sector-by-sector flash staging on RP2350A.
Notes:       Validated end-to-end on Pico 2 W silicon (`SlotA v0.2.0 -> SlotB v0.3.0`,
             TRIAL -> CONFIRMED with anti-rollback advancement to floor 2).
-->

# ADR-006: Extensible System Services, Bounded HTTP/1.1 TransportPort, and Incremental XIP Staging

## Status

Accepted

---

## Context

Extending the RP2350 Secure OTA System from verified local `Stage 2 Bootloader -> Slot A` execution to live wireless OTA updates over Pico 2 W Wi-Fi introduced four architectural constraints across concurrency, transport decoupling, and single-bank QSPI XIP flash execution:

1. **Shared Wireless Hardware vs. Application Extensibility (`ARCH-ADR-02`):** Both the user workload (`blinky_task` and future application tasks) and the OTA middleware require network connectivity without re-initializing CYW43439 pins/PIO or coupling `update-core` to Wi-Fi, TCP sockets, or URLs.
2. **Ecosystem `no_std` HTTP Client Alignment (`PLT-ADR-05`):** On `embassy-net 0.8.0` (`embedded-nal-async 0.9.0`, `embedded-io-async 0.7.0`), `reqwless 0.13.0` depends on older `0.8`/`0.6` traits while `reqwless 0.14.0` raises MSRV to `rustc 1.91` (above workspace toolchain `rustc 1.89.0`). Meanwhile, OTA transfers require explicit truncation detection so a mid-stream TCP FIN never masquerades as clean EOF (`Ok(0)`).
3. **Single-Bank QSPI XIP Stalls During Bulk Flash Erase (`ARCH-ADR-03`, `STO-ADR-04`, `PLT-ADR-05`):** Erasing an entire ~488 KiB candidate image upfront in `SessionCore::begin()` stalls XIP fetches and masks interrupts for seconds, risking Wi-Fi gSPI/TCP drops and wasting flash erase cycles on aborted transfers.
4. **Preventing Wasted Flash Wear & Self-Update Loops:** A booted firmware image must validate manifest eligibility (`version > active`, `security_version >= floor`) and inspect the 128-byte `ImageHeader` (`load_addr`, `public_key_id`, `target_id`) *before* erasing sector 0 of the staging slot.

---

## Decision

1. **Pluggable `services/` Registry & Hardware Ownership (`ARCH-ADR-02`):**
   - Group platform-side background services under `firmware/application/src/services/` (`console`, `network`, `ota`) initialized once by `start_system_services(...)` and exposed as lightweight `Copy` handles (`ConsoleHandle`, `NetworkHandle`, `OtaHandle`).
   - `NetworkService` owns CYW43439 PIO0/DMA/TRNG peripherals once (retaining `PIO0_COMMON` statically as documented in `docs/ECOSYSTEM_GAPS.md`, running `PowerManagementMode::None`, `JoinAuth::Wpa2`, and 12 s DHCPv4 timeout recovery) and remains completely blind to OTA, HTTP, and flash.
   - `OtaService` consumes `NetworkHandle` without touching Wi-Fi registers and reads the active slot `ImageHeader` from flash to establish authoritative running `SemVer`.

2. **Zero-Alloc HTTP/1.1 `TransportPort` Adapter (`PLT-ADR-05`):**
   - Implement `HttpResponseStream` in `platform-rp2350::transports::http` over `embassy_net::tcp::TcpSocket` and `httparse` (`default-features = false`, feature-gated behind `wifi`), keeping `update-core` strictly transport-agnostic.
   - Enforce HTTP `200 OK`, reject `Transfer-Encoding: chunked` for OTA payloads, require explicit `Content-Length` on binary streams, and return `Err(TransportError::Disconnected)` whenever TCP EOF occurs before `bytes_read == content_length`.
   - Keep `OTA_MANIFEST_URL` and `OTA_POLL_INTERVAL_SECS` build-time configurable from `.env.wifi` (`OTA-NFR-003`), supporting a local Python LAN server (`tools/ota-dev-server/server.py`) before adding TLS (`embedded-tls`) for GitHub Releases.

3. **On-Demand Incremental `4 KiB` Sector Erase & Header Preflight (`ARCH-ADR-03`, `STO-ADR-04`, `PLT-ADR-05`):**
   - Refactor `SessionCore` in `update-core` so `begin()` validates region bounds/non-overlap without bulk-erasing, while `flush_current_page()` erases each `4 KiB` sector via `ImageManager::erase_staging_sector()` immediately before programming its first `256 B` page, yielding cooperatively (`yield_once()`) between `256 B` chunks.
   - Wrap the transport in `PreflightHeaderTransport` inside `OtaService` to validate the initial 128-byte `ImageHeader` (`target_id`, slot `load_addr`, `public_key_id`, `version > active`, `security_version >= floor`, framed length) before sector 0 is erased.

---

## Alternatives

- **Bulk Erase in `SessionCore::begin()`:** Rejected on RP2350 single-bank QSPI due to multi-second continuous XIP stalls during wireless transfers and unnecessary wear on early disconnects.
- **Forcing Toolchain Upgrade for `reqwless 0.14.0`:** Deferred; wrapping `TcpSocket` + `httparse` behind `TransportPort` compiles cleanly on `rustc 1.89.0` and allows dropping in `embedded-tls` later without changing `update-core`.
- **Embedded HTTP Server on Pico 2 W:** Rejected in favor of an outbound pull client matching GitHub Releases distribution and minimizing attack surface on the device.

---

## Consequences

- **Benefits:**
  - Verified on RP2350A silicon: `SlotA v0.2.0` (`100 ms` blink) polled the LAN server, downloaded and incrementally staged `498,408 B` to `SlotB` over Wi-Fi without TCP drops, rebooted into `BootState::Trial` (`15 s` watchdog, `PIN_6` at `0.5 Hz`), submitted `ConfirmTrial`, persisted `CONFIRMED` with `anti_rollback_floor = 2`, and stayed `Up-to-date` without re-flashing.
  - Truncated downloads (`--truncate-after 65536`) aborted cleanly with `TransportError::Disconnected` and host fault-injection tests (`update_lifecycle.rs`) verified sector-by-sector erase invariants.
- **Deferred Scope:**
  - HTTPS/TLS (`embedded-tls` + certificate validation + `302` redirect handling for GitHub Releases) remains scheduled for the GitHub distribution phase (`OTA-NFR-004`).
