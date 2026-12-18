# RP2350 Secure OTA System

A portable, fault-tolerant **Secure Over-The-Air (OTA) firmware update and trusted boot platform** in **`#![no_std]` Embedded Rust**, with a reference implementation targeting the **Raspberry Pi RP2350A (Pico 2 W)** and the **Embassy** async runtime.

This repository serves two purposes cleanly:
1. **Verified Reference Architecture:** A complete Stage 2 trusted bootloader + A/B dual-slot OTA system proven on RP2350A hardware over Wi-Fi + TLS 1.3 HTTPS (`GitHub Releases`) + SNTP.
2. **Modular Embedded Product Template:** Clean separation between Composition Root (`main.rs`), Board Support Package (`bsp.rs`), optional `services` (`console`, `network`, interchangeable `ota`), and pure product logic (`app.rs`), allowing products to compile **without Wi-Fi, TLS, or OTA** or adopt OTA as an optional capability.

> **Milestone Note:** Release **`v0.4.0`** (`2647ea4`) is preserved in Git history as the verified end-to-end OTA baseline. Version **`0.5.0`** adds modular Cargo feature gating, `bsp.rs` Composition Root separation, interchangeable `OtaUpdateSource` discovery, and `ADR-005`-compliant pre-Wi-Fi `TRIAL` local health confirmation.
>
> **Companion Project:** I designed and implemented this project as the firmware platform for my home automation system — you can find it at: **[ ]()** *(repository link pending)*.

---

## Documentation Index

- **Development & Product Template Guide:** [`docs/DEVELOPMENT_GUIDE.md`](docs/DEVELOPMENT_GUIDE.md) — start here when building a new product, checking the **system operating envelope & reserved peripherals**, adding SPI/I2C drivers, disabling OTA, or swapping the OTA update origin.
- **Architecture Decision Records (ADRs):** [`docs/adr/`](docs/adr/) — formal decisions (`ADR-001` through `ADR-007`) across Security, Architecture, Storage, and RP2350A Platform.
- **Upstream Ecosystem Gaps Log:** [`docs/ECOSYSTEM_GAPS.md`](docs/ECOSYSTEM_GAPS.md) — documented third-party crate limitations (`embassy-rp`, `cyw43`, `embedded-tls`, `reqwless`) and project workarounds.
- **Technical Design Specification Overview (Pages 1–24):** [`docs/TECHNICAL_DESIGN_SPECIFICATION_V1.pdf`](docs/TECHNICAL_DESIGN_SPECIFICATION_V1.pdf) — project scope, system & security requirements, threat model, and domain architecture.
- **Implementation Reference Document (`PE-OTA-IMP-001`):** [`docs/PE-OTA-IMP-001.pdf`](docs/PE-OTA-IMP-001.pdf) — complete crate architecture, end-to-end flow, 4 MiB flash layout, UML sequence/state diagrams, and measured footprint.
- **Verification & Acceptance Report (`PE-OTA-VER-001`):** [`docs/PE-OTA-VER-001.pdf`](docs/PE-OTA-VER-001.pdf) — host fault-injection (`25/25`), cross-compilation checks (`11/11`), RP2350A hardware bench evidence, and `v0.5.0` sign-off.

---

## System Architecture

The architecture enforces a strict trust boundary between the **Application Environment** (untrusted update staging, networking, and product logic) and the **Trusted Boot Domain** (independent SHA-256 + ECDSA P-256 verification, dual-sector ping-pong metadata, watchdog trial supervision, and automatic recovery).

![System Architecture](./docs/Bootloader_Structural_Architecture_v2.drawio.svg)

### End-to-End Update & Execution Flow

```mermaid
flowchart LR
    H["1. Host CI (firmware-signer)<br/>Build + SHA-256 + ECDSA P-256 Sign<br/>Publish .ota.bin + manifest.json"] -->|"HTTPS / TLS 1.3 (OtaUpdateSource)"| A1
    subgraph APP["Application Environment (Untrusted Staging)"]
        A1["2. Poll & Eligibility<br/>Compare version & sec_ver"] --> A2["3. Stream & Preflight<br/>Validate 128 B ImageHeader<br/>before touching Flash"]
        A2 --> A3["4. Incremental Stage<br/>Erase 4 KiB on demand in inactive slot<br/>Write ActivateCandidate + Reset"]
    end
    A3 -->|"SCB::sys_reset()"| B1
    subgraph BL["Trusted Boot Domain (Stage 2 Bootloader)"]
        B1["5. Independent Verify<br/>HW SHA-256 + ECDSA Low-S<br/>Slot load_addr + anti_rollback_floor"] --> B2["6. TRIAL Handoff<br/>Persist Trial (attempts=3)<br/>Arm 15 s WDT + Jump (VTOR/MSP)"]
    end
    B2 -->|"Handoff"| C1
    subgraph PROMO["New Embedded Application"]
        C1["7. Local Health Gate (~30 ms)<br/>Pre-Wi-Fi self-test<br/>Write ConfirmTrial + Reset"] -->|"Reset to Bootloader"| B3["8. Bootloader Confirms<br/>Persist CONFIRMED (MetaA/B)"]
        B3 --> C2["9. Embedded App Active<br/>Embassy Tasks + Wi-Fi + OTA"]
    end
    B2 -.->|"WDT Timeout / 0 attempts left"| RB["Auto-Rollback<br/>to Prior CONFIRMED Slot"]
```

### Core Portability & Security Invariants

- **Independent Boot Verification:** Application-side staging never authorizes execution; `firmware/bootloader` independently verifies 128-byte header binding (`load_addr`, `public_key_id`, `target_id`), hardware SHA-256 payload digest, Low-S canonical ECDSA P-256 signature, and `anti_rollback_floor` at every boot.
- **Preservation of Confirmed Firmware:** Staging targets strictly the inactive slot (`Slot A ↔ Slot B`) and validates header compatibility *before* erasing sector `0`.
- **Power-Loss Resilient Metadata:** `BootMetadataManager` alternates `MetaA` / `MetaB` `4 KiB` sectors using monotonic `seq`, `CRC-32`, and an explicit commit sentinel (`"CMIT"`).
- **Decoupled Pre-Network `TRIAL` Confirmation:** `boot_health.rs` executes local MCU/crypto/storage checks and commits `ConfirmTrial` (`~30 ms` measured on silicon) *before* bringing up `CYW43439`, preserving `>14.9 s` margin on the `15 s` hardware watchdog (`ADR-005`).
- **Interchangeable OTA Entry Point:** `OtaUpdateSource` decouples manifest discovery and transport (`GitHubReleasesSource` by default) from `UpdateCoordinator` (`update-core`).

---

## Measured Target Footprint (RP2350A `--release`)

Measured via `size` on `thumbv8m.main-none-eabihf` release ELFs:

| Binary / Profile | Flash (`.text` + `.data`) | Static SRAM (`.data` + `.bss`) | Included Capabilities |
| :--- | :---: | :---: | :--- |
| `rp2350-ota-bootloader` | `90,796 B` (`88.7 KiB`) | `1,468 B` (`1.4 KiB`) | Stage 2 verifier (HW SHA-256 + ECDSA P-256 + Ping-Pong flash, `128 KiB` budget) |
| `application` (`standalone`, default) | `21,088 B` (`20.6 KiB`) | `1,772 B` (`1.7 KiB`) | Bare Embassy product (`bsp` + `console` + `app`), zero Wi-Fi/TLS/heap/OTA |
| `application` (`standalone,wifi`) | `368,072 B` (`359.4 KiB`) | `25,088 B` (`24.5 KiB`) | Adds `CYW43439` + `embassy-net` DHCPv4, zero TLS/heap/OTA |
| `application` (`slot-a,ota`) | `858,208 B` (`838.1 KiB`) | `107,312 B` (`104.8 KiB`) | Full Secure OTA (`1,920 KiB` slot, TLS 1.3 + SNTP + `32 KiB` bounded RSA heap) |

---

## Hardware Verification Bench

Physical RP2350A validation setup on a dual-Pico breadboard (Raspberry Pi Debugprobe on Pico on the left, target Raspberry Pi Pico 2 W on the right):

![RP2350A Debugprobe and Target Hardware Verification Bench](./docs/connections_probe_and_target.jpeg)

| Signal / Line | Probe / Bench Connection | Target RP2350A Pin | Role |
| :--- | :--- | :--- | :--- |
| **SWD (`SWCLK`, `SWDIO`, `GND`)** | Debugprobe SWD 3-pin header | `SWCLK`, `SWDIO`, `GND` | Flashing, `defmt` RTT inspection, target reset |
| **UART0 (`TX`, `RX`, `GND`)** | Debugprobe UART bridge (`115200 8N1`) | `GP0` (`TX`), `GP1` (`RX`), `GND` | Stage 2 Bootloader diagnostic serial console |
| **Status LED** | Breadboard LED + current-limiting resistor | `GP6` (`PIN_6`) | Visual slot proof (`Slot A: 100 ms / 5 Hz`, `Slot B: 1000 ms / 0.5 Hz`) |
| **Physical Recovery Strap** | Active-low jumper / pull to `GND` | `GP15` (`PIN_15`) | Forces Stage 2 `RECOVERY` hold when strapped low at boot |

---

## Repository Structure

```text
rp2350-secure-ota-system/
├── Cargo.toml                  # Workspace manifest (default RP2350 target in .cargo/config.toml)
├── crates/
│   ├── boot-contracts/         # #![no_std] #[repr(C)] headers, UpdateRequest, error & state enums
│   ├── system-ports/           # Hardware abstraction traits (FlashPort, CryptoPort, SystemControlPort, TransportPort)
│   ├── boot-core/              # Trusted Boot Domain state machine, metadata Ping-Pong & host fault-injection tests
│   ├── update-core/            # Transport-agnostic staging coordinator, incremental 4 KiB erase & host tests
│   └── platform-rp2350/        # RP2350A HAL/PAC drivers (XIP Flash, HW SHA-256, ECDSA P-256, WDT, CYW43, HTTP/TLS 1.3, SNTP)
├── firmware/
│   ├── bootloader/             # Synchronous Stage 2 bootloader (0x1000_0000, 128 KiB, zero RTOS/Wi-Fi/heap)
│   └── application/            # Product template: main.rs (Composition Root), bsp.rs, boot_health.rs, app.rs, services/
├── tools/
│   ├── firmware-signer/        # Host CLI for ECDSA P-256 keygen, ELF32 packaging/signing, and verification
│   ├── ota-dev-server/         # LAN Python HTTP/1.1 artifact server with fault-injection options
│   └── fetch-cyw43-firmware.sh # Fetches local Pico 2 W CYW43439 firmware blobs (gitignored)
└── docs/
    ├── adr/                    # Formal Architecture Decision Records (ADR-001..ADR-007)
    ├── DEVELOPMENT_GUIDE.md    # Product template & driver integration guide
    ├── ECOSYSTEM_GAPS.md       # Third-party crate issues and upstream PR candidates
    ├── TECHNICAL_DESIGN_SPECIFICATION_V1.pdf  # Public Design Overview (Pages 1-24)
    ├── PE-OTA-IMP-001.pdf      # Complete Implementation Document
    ├── PE-OTA-VER-001.pdf      # Complete Verification & Acceptance Report
    └── connections_probe_and_target.jpeg      # RP2350A SWD + UART0 hardware bench photo
```

---

## Quick Start

### 1. Host Unit & Fault-Injection Verification (`25 / 25` tests)

```bash
cargo test --target x86_64-unknown-linux-gnu -p boot-contracts -p system-ports -p boot-core -p update-core
cargo test --target x86_64-unknown-linux-gnu --manifest-path tools/firmware-signer/Cargo.toml
```

### 2. Build Application Profiles

```bash
# Minimal bare product (no Wi-Fi, no TLS, no OTA)
cargo build -p rp2350-ota-application --release

# Product with Wi-Fi only (no OTA/TLS)
cargo build -p rp2350-ota-application --no-default-features --features "standalone,wifi" --release

# Full Stage 2 Bootloader + Dual-Slot Secure OTA binaries
cargo build -p rp2350-ota-bootloader --release
cargo build -p rp2350-ota-application --no-default-features --features "slot-a,ota" --release
cargo build -p rp2350-ota-application --no-default-features --features "slot-b,ota,demo-v2" --release
```

### 3. Provision Local Keys, Wi-Fi, & Sign Releases

```bash
# 1) Generate local ECDSA P-256 keys in .keys/ (gitignored)
cargo run --target x86_64-unknown-linux-gnu --manifest-path tools/firmware-signer/Cargo.toml -- keygen

# 2) Fetch CYW43439 blobs (gitignored) and configure .env.wifi from .env.wifi.example
./tools/fetch-cyw43-firmware.sh
cp .env.wifi.example .env.wifi

# 3) Package signed .ota.bin images for Slot A and Slot B
cargo run --target x86_64-unknown-linux-gnu --manifest-path tools/firmware-signer/Cargo.toml -- \
  sign --input target/thumbv8m.main-none-eabihf/release/rp2350-ota-application \
  --output target/ota-release/slot-a.ota.bin --key .keys/dev-p256.key --slot a --version 0.5.0 --sec-ver 3
```

See [`docs/DEVELOPMENT_GUIDE.md`](docs/DEVELOPMENT_GUIDE.md) for BSP pin mapping, `embedded-hal` device drivers, SWD/UART0 flashing, and swapping `OtaUpdateSource`.

---

## Engineering Milestones

- [x] **Phase 1 — Architecture & Specification:** Requirements, threat model, trust boundaries, storage invariants, and RP2350A constraints.
- [x] **Phase 2 — Workspace, Contracts & Hybrid Ports (`ADR-002`):** `#![no_std]` core crates, `system-ports`, hardware SHA-256 driver, SWD + RTT/UART0 telemetry.
- [x] **Phase 3 — Host-Verified Core Logic (`ADR-003`):** `boot-core` Ping-Pong metadata & `update-core` state machine with simulated power-loss fault injection.
- [x] **Phase 4 — RP2350A Bootloader & Hardware Signing (`ADR-004`, `ADR-005`):** 4 MiB flash map, XIP-safe `Rp2350Flash`, Stage 2 Cortex-M33 handoff, canonical Low-S ECDSA P-256 + `firmware-signer`, `15 s` watchdog, physical recovery (`PIN_15`).
- [x] **Phase 5 — Wireless HTTPS OTA & Hardware Fault Validation (`ADR-006`, `ADR-007`):** Shared `CYW43439` services, `4 KiB` incremental XIP staging, TLS 1.3 + SNTP + `302` redirects against GitHub Releases, full `TRIAL` → `CONFIRMED` & watchdog rollback verified on silicon (`v0.4.0`).
- [x] **Phase 6 — Modular Product Template Hardening (`v0.5.0`):** Pre-Wi-Fi `boot_health` (`~30 ms` `TRIAL` confirmation), Cargo-feature-gated services (`wifi` / `ota`), `bsp.rs` Composition Root, and interchangeable `OtaUpdateSource`.

---

## Known Limitations & Field Maturity Notice

This `v0.5.0` baseline has passed host fault-injection (`25/25`) and bench RP2350A hardware-in-the-loop verification (`v0.4.0` / `v0.5.0`), but it has **not yet undergone long-term field burn-in**. Like any production bootloader/OTA stack, real-world deployments can still uncover edge cases beyond bench testing (for example prolonged brownout/power-ramp profiles, RF congestion or weak-signal retries, long-term QSPI sector endurance, and OTP trust-anchor provisioning). Downstream products built on this baseline—starting with the companion home automation controller—are expected to feed real-world operational findings and fixes back into this repository.

---

## License

Licensed under the **MIT License** ([`Cargo.toml`](Cargo.toml)).
