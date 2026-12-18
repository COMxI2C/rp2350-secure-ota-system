<!--
File:        docs/ECOSYSTEM_GAPS.md
Title:       RP2350 Embedded Rust Upstream Ecosystem Gaps & Contribution Notes
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-17
Version:     0.1.0
Description: Factual public log of missing HAL wrappers, hardware constraints,
             and ergonomics gaps encountered in third-party Embedded Rust crates
             while building the RP2350 Secure OTA System.
Notes:       Intended as an engineering reference and a shortlist of potential
             upstream open-source contributions (PRs / issues / documentation).
-->

# RP2350 Embedded Rust Ecosystem Gaps & Contribution Notes

This public log records third-party crate limitations and missing abstractions discovered directly against crate sources during the design and bring-up of the **RP2350 Secure OTA System** (`embassy-rp = "0.9.0"`, `rp-pac = "7.0.0"`). Every entry separates **observed upstream behavior** from **project workarounds** and **candidate upstream contributions**.

---

## 1. `embassy-rp` `0.9.0` — Missing RP2350 Hardware `SHA256` Peripheral Driver

- **Observed Upstream State:**
  - `rp-pac` (`rp235x`) defines the hardware SHA-256 accelerator register block (`SHA256`) and reset bit (`resets::Sha256`), whereas `embassy-rp` (`src/lib.rs`) exposes RP235x drivers for `flash`, `watchdog`, `otp`, `trng`, `qmi_cs1`, and `psram`, **without** a `sha256` driver module or `SHA256` peripheral singleton.
- **Project Workaround:**
  - Implemented a custom `no_std` driver in [`crates/platform-rp2350/src/drivers/sha256.rs`](../crates/platform-rp2350/src/drivers/sha256.rs) using `embassy_rp::pac::SHA256` and `pac::RESETS`, guarded by an atomic singleton (`SHA256_TAKEN`), typestate transitions (`Disabled` / `Enabled`), `critical_section` reset control, and bounded status polling.
- **Upstream Contribution Opportunity:**
  - Contribute a `sha256` HAL module to `embassy-rp` (gated for `_rp235x`) using native `Peri<'d, peripherals::SHA256>` ownership so no custom atomic take flag is needed and applications/bootloaders can safely share ecosystem abstractions (including optional `digest::Digest` traits).

---

## 2. `embassy-rp` `0.9.0` — No Managed High-Level API for QMI XIP Address Translation (`ATRANS0..ATRANS7`)

- **Observed Upstream State:**
  - RP2350 hardware provides 8 QMI XIP address translation registers (`ATRANS0..ATRANS7` in `rp-pac::rp235x::qmi`) designed to execute A/B firmware images compiled for the same virtual address from two distinct physical flash slots.
  - `embassy-rp` exposes raw BootROM bindings in `rom_data::rp235x` (`flash_reset_address_trans`, `flash_runtime_to_storage_addr`), while `embassy_rp::flash::Flash` calls `flash_range_erase` / `flash_range_program` on storage offsets and flushes XIP cache without any safe slot-remapping or virtual-vs-physical read coordination API.
- **Impact:**
  - Projects adopting `embassy-rp` for dual-slot A/B OTA must either write custom `unsafe` PAC/BootROM QMI translation code (carefully separating cached XIP reads from physical flash writes and flushing cache atomically) or build slot-specific linked binaries (`SlotA` and `SlotB`).
- **Upstream Contribution Opportunity:**
  - Design and propose a safe RP235x XIP translation helper / flash-window abstraction in `embassy-rp` (with cache flush and `flash_runtime_to_storage_addr` safety invariants documented).

---

## 3. `embassy-rp` `0.9.0` — `Watchdog::start` 24-bit Ceiling (`~16.77 s`) and Partial Reset Diagnostics

- **Observed Upstream State:**
  - In `embassy-rp` (`src/watchdog.rs`), `Watchdog::start` enforces `MAX_PERIOD = 0xFFFFFF` microseconds (`16_777_215 µs`, ~`16.77 s`) on `_rp235x` and unconditionally `panic!()`s if a caller passes a longer `Duration` (no fallible `try_start` variant).
  - `Watchdog::reset_reason()` reads only `WATCHDOG.REASON` (`Forced` / `TimedOut`), leaving chip-wide reset latches in `pac::POWMAN.chip_reset()` (`had_por`, `had_bor`, `had_run_low`, `had_dp_reset_req`, `had_watchdog_reset_swcore`, `had_watchdog_reset_powman`) unexposed by a HAL wrapper.
- **Impact:**
  - OTA trial windows supervised solely by the hardware watchdog cannot exceed `~16.77 s` without intermediate feeding; systems wanting longer network bring-up before confirming must decouple local boot health confirmation (`CONFIRMED` after local task/service checks) from later Wi-Fi/OTA connectivity, or fall back to software-assisted timing.
- **Upstream Contribution Opportunity:**
  - Propose a non-panicking `Watchdog::try_start` / `Watchdog::MAX_PERIOD` public constant and a thin `powman::reset_reason()` HAL helper in `embassy-rp`.

---

### 4. `embassy-rp 0.9.0`: Premature PIO Pin Reset in `on_pio_drop()`

- **Symptom:** Returning only `StateMachine<'d, PIO0, 0>` (inside `cyw43_pio::PioSpi`) from a helper function and dropping `pio::Common` or unused state machines caused every subsequent CYW43 gSPI read to return `0x00000000` (`TX stalled`).
- **Root Cause:** In `embassy-rp 0.9.0` (`src/pio/mod.rs`), `Pio::new()` initializes `state.users = 5` (`Common` + `SM0..SM3`), and `on_pio_drop()` compared the *post-decrement* count against `1` (`if users_state == 1`) instead of checking pre-decrement `val == 1`. Dropping `Common` + `SM1..SM3` lowered the counter to `1`, prematurely clearing `GPIO24`/`GPIO29` `FUNCSEL` to `NULL` while `SM0` was still running (fixed upstream on `embassy` `main`).
- **Project Workaround:** `crates/platform-rp2350/src/drivers/wifi.rs` retains `pio::Common<'static, PIO0>` in a `StaticCell` (`PIO0_COMMON`) for `'static` lifetime — zero `unsafe` and zero dependency patches.

### 5. `cyw43-pio 0.9.0` + `cyw43 0.6.0`: Pico 2 W Clock Divider & Default `JoinAuth`

- **Clock Divider:** `cyw43_pio::DEFAULT_CLOCK_DIVIDER` (75 MHz PIO / 37.5 MHz gSPI) fails gSPI backplane bring-up on RP2350 Pico 2 W RM2; upstream examples switch to `RM2_CLOCK_DIVIDER` (50 MHz PIO / 25 MHz gSPI).
- **Default `JoinOptions::new()`:** Defaults to `JoinAuth::Wpa2Wpa3` (`AUTH_SAE` + `WPA_AUTH_WPA3_SAE_PSK`), which intermittently stalled 4-way EAPOL handshakes (`EVENT PSK_SUP status=4 reason=15`) against WPA2-PSK-only access points until explicitly narrowed to `JoinAuth::Wpa2`. Also `cyw43` asserts `LinkState::Up` upon `SET_SSID` before `PSK_SUP` completes keying, delaying DHCPv4 until the second `DISCOVER` retry.

### 6. `reqwless 0.13.0` / `0.14.0` vs `embassy-net 0.8.0` & Toolchain MSRV (`rustc 1.89.0`)

- **Observed Upstream State:** `embassy-net 0.8.0` depends on `embedded-nal-async 0.9.0` + `embedded-io-async 0.7.0`. `reqwless 0.13.0` targets `embedded-nal-async 0.8.0` / `embedded-io-async 0.6`, whereas `reqwless 0.14.0` aligns with `embedded-nal-async 0.9.0` / `embedded-io-async 0.7` but bumps MSRV to `rust-version = "1.91"`.
- **Project Workaround:** Implemented bounded zero-alloc HTTP/1.1 streaming in `crates/platform-rp2350/src/transports/http.rs` using `embassy_net::tcp::TcpSocket` + `httparse` (`default-features = false`) behind `TransportPort`, compatible with `rustc 1.89.0` and ready to wrap `embedded-tls` when transitioning to HTTPS.

### 7. `embedded-tls 0.19.0`: SAN Capacity Cap (`MAX_SAN_DNS_NAMES = 3`) & RSA `alloc` Dependency

- **Observed Upstream State:**
  - `embedded-tls::pki` sets `pub const MAX_SAN_DNS_NAMES: usize = 3` in `src/der_certificate.rs` and truncates SAN parsing once full; GitHub's CDN (`release-assets.githubusercontent.com`) happens to place `*.githubusercontent.com` at index 2 of 6 SANs.
  - `embedded-tls` `webpki` backend omits intermediate chain traversal (`// TODO: Support intermediates...`) and rejects `NoClock`, whereas `rustpki` traverses `CertificateChain` cleanly and supports optional `TlsClock`. However, enabling `rsa` (required by GitHub Release CDN certificates) mandates `alloc`.
- **Project Workaround:** Enabled `rustpki + rsa + p384` paired with a dedicated `32 KiB` static `embedded-alloc` heap solely inside `firmware/application` (leaving all core crates and Stage 2 bootloader 100% allocation-free), plus UDP SNTP wall-clock sync (`SntpClock`).

## Tracking Log

| Date | Crate / Version | Finding | Project Impact | Upstream Status |
| :--- | :--- | :--- | :--- | :--- |
| 2026-12-17 | `embassy-rp 0.9.0` | No `SHA256` HAL driver | Custom PAC driver in `platform-rp2350` | Open candidate |
| 2026-12-17 | `embassy-rp 0.9.0` | No managed `QMI ATRANS` API | Slot-specific linked images (`SlotA`/`SlotB`) | Open candidate |
| 2026-12-17 | `embassy-rp 0.9.0` | Watchdog `16.77 s` cap (`panic!`) + partial `ResetReason` | `15 s` trial watchdog + `POWMAN` PAC adapter | Open candidate |
| 2026-12-18 | `embassy-rp 0.9.0` | `on_pio_drop()` off-by-one resets PIO pin `FUNCSEL` | `PIO0_COMMON` retained in `StaticCell` | Fixed on upstream `main` |
| 2026-12-18 | `cyw43-pio 0.9.0` / `cyw43 0.6.0` | `RM2_CLOCK_DIVIDER` + `JoinAuth::Wpa2Wpa3` on WPA2 APs | Explicit `RM2_CLOCK_DIVIDER`, `JoinAuth::Wpa2`, DHCP timeout retry | Upstream example / quirk |
| 2026-12-18 | `reqwless 0.13/0.14` | `0.13` `embedded-nal-async 0.8` mismatch; `0.14` requires `rustc 1.91` | Bounded `TcpSocket` + `StreamingHeaderParser` | Expected ecosystem churn |
| 2026-12-18 | `embedded-tls 0.19.0` | `MAX_SAN_DNS_NAMES = 3`; `rsa` requires `alloc`; `webpki` lacks intermediates | `rustpki + rsa + p384`, bounded `32 KiB` app heap, SNTP `TlsClock` | Open candidate |
