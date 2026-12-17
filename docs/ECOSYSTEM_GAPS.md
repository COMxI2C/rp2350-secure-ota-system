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

## Tracking Log

| Date | Crate / Version | Finding | Project Impact | Upstream Status |
| :--- | :--- | :--- | :--- | :--- |
| 2026-12-17 | `embassy-rp 0.9.0` | No `SHA256` HAL driver | Custom PAC driver in `platform-rp2350` | Open candidate |
| 2026-12-17 | `embassy-rp 0.9.0` | No managed `QMI ATRANS` API | Slot-specific linked images (`SlotA`/`SlotB`) | Open candidate |
| 2026-12-17 | `embassy-rp 0.9.0` | Watchdog `16.77 s` cap (`panic!`) + partial `ResetReason` | `15 s` trial watchdog + `POWMAN` PAC adapter | Open candidate |
