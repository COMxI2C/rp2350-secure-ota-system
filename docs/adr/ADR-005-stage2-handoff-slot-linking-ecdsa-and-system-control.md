<!--
File:        docs/adr/ADR-005-stage2-handoff-slot-linking-ecdsa-and-system-control.md
Title:       ADR-005: Stage 2 Bootloader Handoff, Slot-Linked Execution, Canonical ECDSA P-256, and RP2350 System Control
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-17
Version:     0.3.0
Description: Architectural decision resolving SEC-ADR-01, PLT-ADR-02, PLT-ADR-04,
             and PLT-ADR-06 for the RP2350A Stage 2 bootloader and application bring-up.
Notes:       Validated on RP2350A silicon via SWD and UART0 (`Bootloader -> Slot A`).
-->

# ADR-005: Stage 2 Bootloader Handoff, Slot-Linked Execution, Canonical ECDSA P-256, and RP2350 System Control

## Status

Accepted

---

## Context

Completing an independently verifiable Stage 2 boot path (`Bootloader -> Slot A/B Application`) on the Raspberry Pi Pico 2 W (RP2350A) requires resolving four tightly coupled design questions across security, platform supervision, linker layout, and third-party ecosystem constraints:

1. **Image Execution Addressing Across Dual Slots (`PLT-ADR-02`, `PLT-ADR-06`):** Static Cortex-M33 binaries contain absolute vector and constant addresses. Executing a single binary across both physical slots requires managed QMI XIP address translation (`ATRANS0..ATRANS7`), which currently has no safe high-level driver abstraction in `embassy-rp 0.9.0`.
2. **Stage 2 / BootROM Boundary & Handoff Hygiene (`PLT-ADR-02`, `PLT-ADR-06`):** The synchronous Stage 2 bootloader (`0x1000_0000`, `128 KiB`) and asynchronous Embassy application (`SlotA` at `0x1004_0080` / `SlotB` at `0x1022_0080` plus a standalone development profile) must exchange control deterministically without leaking inherited IRQ flags, peripheral state, or masked interrupt state (`PRIMASK`).
3. **RP2350 Hardware Watchdog & Recovery Control (`PLT-ADR-04`):** `embassy-rp` enforces the RP2350 24-bit watchdog countdown limit (`16_777_215 us` ~ `16.77 s`), panicking if configured above this ceiling (e.g., `30 s`). Meanwhile, an application booting into `TRIAL` must confirm local health before depending on wireless connectivity.
4. **Real Cryptographic Authentication & Tooling (`SEC-ADR-01`):** `BootVerification` and `UpdateCoordinator` require real `no_std` ECDSA P-256 verification paired with deterministic host packaging (`tools/firmware-signer`). Crucially, `p256::NistP256` sets `NORMALIZE_S = false`, allowing malleable high-S signatures unless explicitly rejected.

---

## Decision

1. **Slot-Linked Images with Strict `load_addr` Binding (`PLT-ADR-02`, `PLT-ADR-06`):**
   - Adopt **slot-specific linked binaries** rather than custom raw-PAC QMI `ATRANS` manipulation: `firmware/application` shares 100% of application/middleware source code across three link profiles (`standalone` @ `0x1000_0000` with `IMAGE_DEF`, `slot-a` @ `0x1004_0080`, and `slot-b` @ `0x1022_0080`, omitting `.start_block` after the 128-byte `ImageHeader`).
   - `BootPolicy` stores explicit `slot_a_load_addr`, `slot_b_load_addr`, and `expected_public_key_id`, and `BootVerification` rejects any candidate whose signed `header.load_addr` or `header.public_key_id` mismatches the target slot policy.
2. **Synchronous Stage 2 Bootloader & Explicit Cortex-M33 Handoff (`PLT-ADR-02`, `PLT-ADR-06`):**
   - RP2350 BootROM boots `firmware/bootloader` (`cortex-m-rt` blocking, no Embassy executor, `~89.3 KiB` Flash release footprint within the `128 KiB` budget).
   - Before jumping to a `BootEligible` candidate, `firmware/bootloader` validates `SCB.VTOR` alignment (`128 B` on ARMv8-M), SRAM `SP`, and Thumb `Reset` vector bounds, flushes `UART0` through `!UARTFR.BUSY`, masks `PRIMASK`, clears all `NVIC` `ICER`/`ICPR` registers and `SysTick`, resets bootloader peripherals (`SHA256`, `UART0`, `DMA`, `IO_BANK0`, `PADS_BANK0`, `TIMER0` via `RESETS`), updates `SCB.VTOR`, sets `MSP`, and branches to `Reset`.
   - On application startup, `firmware/application` runs `embassy_rp::init(...)` and then explicitly executes `cortex_m::interrupt::enable()` (`PRIMASK = 0`) because neither `cortex-m-rt` nor `embassy-executor` clears `PRIMASK` after a bootloader handoff.
3. **RP2350 `SystemControlPort` (`PLT-ADR-04`):**
   - Implement `Rp2350SystemControl` over `WATCHDOG`, `POWMAN.CHIP_RESET`, and active-low `PIN_15` (`Pull::Up`) for field hardware recovery.
   - Set `trial_watchdog_ms = 15_000` (`15 s`, safely below the `16_777 ms` RP2350 hardware limit) with non-panicking bounds validation in `arm_watchdog`, pairing local health self-checks -> `ApplicationConfirmation` -> controlled reset *before* wireless/OTA networking.
4. **Canonical Low-S ECDSA P-256 & `firmware-signer` (`SEC-ADR-01`):**
   - Reassign bytes `22..24` of the 128-byte `ImageHeader` to explicit `public_key_id: u16` (keeping `IMAGE_HEADER_SIZE == 128` and binding `magic`, `header_version`, `flags`, `image_size`, `load_addr`, `version`, `public_key_id`, `security_version`, `target_id`, and `sha256` inside `signed_prefix_bytes` `0..64`).
   - Implement `CryptoPort::verify_ecdsa_p256` in `platform-rp2350` using `p256` (`no_std`), enforcing 65/33-byte SEC1 keys, 64-byte big-endian `r || s`, non-zero scalar checks, and **explicit rejection of non-canonical high-S signatures**.
   - Provide `tools/firmware-signer` (host CLI supporting `keygen`, ELF32/binary `sign` with `.normalize_s()`, and `verify`).

---

## Alternatives Considered

- **QMI `ATRANS` XIP Aliasing for Position-Uniform Images:** Deferred until upstream `embassy-rp` exposes managed XIP translation primitives coordinating virtual XIP reads with physical BootROM flash erase/program offsets (`docs/ECOSYSTEM_GAPS.md`).
- **30-Second Software Watchdog Extension:** Rejected for `TRIAL` supervision because decoupling local health confirmation from Wi-Fi initialization removes any need to exceed the `16.77 s` hardware watchdog ceiling and avoids weakening hardware-enforced recovery.
- **Accepting High-S ECDSA Signatures:** Rejected to eliminate signature malleability (`(r, n - s)`) between host packaging and target verification.

---

## Consequences

- **Positive:**
  - Full cryptographic end-to-end boot chain (`Bootloader -> HW SHA-256 + ECDSA P-256 -> Slot A`) verified on RP2350 silicon alongside live UART0 + SWD telemetry.
  - Slot confusion attacks are blocked by binding `load_addr` and `public_key_id` inside the signed header prefix.
  - `standalone` development builds remain seamless for rapid SWD peripheral debugging without maintaining duplicate application logic.
- **Trade-offs / Follow-ups:**
  - OTA distribution must deliver slot-targeted binaries (`slot-a` vs `slot-b`) unless XIP translation is later adopted.
  - Public trust-anchor storage/rotation in RP2350 OTP (`SEC-ADR-02`, `SEC-ADR-03`, `SEC-ADR-04`) and wireless OTA transport (`PLT-ADR-05`) remain for subsequent phases.
