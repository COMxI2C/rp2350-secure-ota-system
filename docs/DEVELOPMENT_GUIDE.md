<!--
File:        docs/DEVELOPMENT_GUIDE.md
Title:       RP2350 Embedded Rust Platform & OTA Integration Guide
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-18
Version:     0.5.0
Description: Practical engineering guide for building standalone or connected
             RP2350 products on top of this layered template, adding board
             peripherals and device drivers, and swapping OTA update sources.
Notes:       Follows standard Embedded Rust layering (embassy-rp + embedded-hal)
             without wrapping HAL peripherals unnecessarily.
-->

# Development & Product Integration Guide

This repository is structured as both a **verified Secure OTA reference architecture** (`v0.4.0` baseline) and a **modular Embedded Rust product template** (`v0.5.0+`). You can build an ordinary MCU product with zero networking or OTA dependencies, or enable Wi-Fi and dual-slot Secure OTA selectively via Cargo features.

---

## 1. Layered Architecture & Composition Root

```text
  +-------------------------------------------------------------------+
  |  Composition Root: firmware/application/src/main.rs               |
  |  hal::init -> BoardResources::take -> services::start -> app      |
  +-------------------------------------------------------------------+
           |                                      |
           v                                      v
  +--------------------------+      +---------------------------------+
  | Application / Product    |      | System Services (Optional)      |
  | firmware/.../src/app.rs  |<-----| console  (always)               |
  | State machines, sensors, |      | network  (feature = "wifi")     |
  | actuators, user tasks    |      | ota      (feature = "ota")      |
  +--------------------------+      |   └─ OtaUpdateSource front door |
           |                        +---------------------------------+
           |                                      |
           v                                      v
  +--------------------------+      +---------------------------------+
  | External Device Drivers  |      | BSP & Platform Adapters         |
  | embedded-hal(-async)     |      | firmware/.../src/bsp.rs         |
  | SpiDevice / I2c drivers  |      | crates/platform-rp2350/         |
  +--------------------------+      +---------------------------------+
           |                                      |
           +------------------+-------------------+
                              |
                              v
  +-------------------------------------------------------------------+
  | HAL & Hardware: embassy-rp, rp-pac, RP2350A (4 MiB QSPI / 520 KiB)|
  | Linker scripts: memory_standalone.x / slot_a.x / slot_b.x        |
  +-------------------------------------------------------------------+
```

### Layer Responsibilities

| Layer | Location | What Belongs Here |
| :--- | :--- | :--- |
| **Composition Root** | `firmware/application/src/main.rs` | Runtime/heap setup (`ota` only), HAL init, `PRIMASK` unlock after bootloader handoff, BSP split, starting enabled services, invoking `app::start`. Keep free of business logic. |
| **BSP** | `firmware/application/src/bsp.rs` | Splits `embassy_rp::Peripherals` once into `product` (user pins/buses), `platform` (`UART0`, `FLASH`, `WATCHDOG`, `PIN_15` recovery), and `wifi` (`CYW43` RM2 pins under `feature = "wifi"`). |
| **Platform Drivers** | `crates/platform-rp2350/src/` | Silicon gaps and `system-ports` adapters (`sha256`, `flash`, `system`, `ecdsa`, `uart_console`, `wifi`, `http`/`sntp`). |
| **Device Drivers** | Your product driver module/crate | External sensors, displays, I/O expanders written against **`embedded-hal` / `embedded-hal-async`** traits (`SpiDevice`, `I2c`) so they never depend on `embassy-rp`. |
| **System Services** | `firmware/application/src/services/` | Cooperative background tasks exposed via lightweight `Copy` handles (`ConsoleHandle`, `NetworkHandle`, `OtaHandle`). |
| **Application** | `firmware/application/src/app.rs` | Your product workload, control loops, and state machines receiving `ProductResources` and `SystemServices`. |
| **Trusted Boot Domain** | `firmware/bootloader/`, `crates/boot-core` | Synchronous Stage 2 verification, ping-pong metadata, ECDSA P-256 + SHA-256, `15 s` `TRIAL` watchdog, recovery mode. |

---

## 2. Build Profiles & Feature Matrix

Two orthogonal dimensions govern compilation of `rp2350-ota-application`:

1. **Memory / Boot Placement (select exactly one):**
   - `standalone` *(default)* — Links directly at `0x1000_0000` with RP2350 `IMAGE_DEF` for SWD bring-up or non-OTA products.
   - `slot-a` — Links at `0x1004_0080` behind a 128-byte `ImageHeader` for Stage 2 bootloader handoff.
   - `slot-b` — Links at `0x1022_0080` behind a 128-byte `ImageHeader` for Stage 2 bootloader handoff.
2. **Optional System Services:**
   - `wifi` — Enables `cyw43`, `embassy-net`, and `NetworkService` (valid in `standalone`, `slot-a`, and `slot-b`).
   - `ota` — Enables `wifi` + TLS 1.3 + SNTP + `32 KiB` bounded heap + `update-core` + `OtaService`. Forbidden in `standalone` via `compile_error!`.

| Profile Command (`-p rp2350-ota-application`) | Wi-Fi | TLS / Heap | Bootloader A/B | Typical Use Case |
| :--- | :---: | :---: | :---: | :--- |
| `cargo build --release` *(default `standalone`)* | No | No | No | Minimal bare product (`~21 KiB` Flash) |
| `--no-default-features --features "standalone,wifi"` | Yes | No | No | Connected product bring-up via SWD |
| `--no-default-features --features slot-a` | No | No | Yes | Minimal A/B slot product (`TRIAL` self-confirmed locally) |
| `--no-default-features --features "slot-a,ota"` | Yes | Yes | Yes | Full Secure OTA Slot A image (`100 ms` demo LED) |
| `--no-default-features --features "slot-b,ota,demo-v2"` | Yes | Yes | Yes | Full Secure OTA Slot B image (`0.5 Hz` demo LED) |

---

## 3. Starting a New Product (Without Touching OTA)

### Step 1 — Claim Board Pins in `bsp.rs`
Open [`firmware/application/src/bsp.rs`](../firmware/application/src/bsp.rs) and add the peripherals owned by your product to `ProductResources` (leaving `platform` and `wifi` untouched):

```rust
pub struct ProductResources {
    pub status_led: Output<'static>,
    // Example additions for a custom board:
    // pub sensor_spi: embassy_rp::spi::Spi<'static, embassy_rp::peripherals::SPI0, embassy_rp::spi::Async>,
    // pub sensor_cs: Output<'static>,
}
```

### Step 2 — Add MCU-Agnostic Device Drivers (`embedded-hal`)
Do **not** create pass-through wrappers over `embassy_rp::spi::Spi` or `embassy_rp::i2c::I2c` — `embassy-rp` already implements `embedded-hal` and `embedded-hal-async`. Write external chip drivers directly against generic traits (for example `embedded_hal_async::spi::SpiDevice` or `embedded_hal_async::i2c::I2c`) so they stay unit-testable on the host with mocks and portable across MCUs.

### Step 3 — Implement Your Business Logic in `app.rs`
Edit [`firmware/application/src/app.rs`](../firmware/application/src/app.rs) inside `app::start(spawner, product, services)`:
- Consume `product` peripherals directly.
- Use `services.console` for diagnostic logs.
- Optionally gate networking tasks with `#[cfg(feature = "wifi")]` using `services.network`.
- Ignore OTA entirely — if a build uses `--no-default-features --features standalone`, OTA code and dependencies are completely compiled out.

---

## 4. Swapping the OTA Entry Point (`OtaUpdateSource`)

By default, `services/mod.rs` wires `GitHubReleasesSource` (SNTP + TLS 1.3 + `manifest.json`). However, `services/ota.rs` and `crates/update-core` have **zero dependency on GitHub, HTTP, URLs, or Wi-Fi**.

To deliver updates over a private LAN server, MQTT, UART, USB CDC, or BLE:
1. Inspect the documented front-door contract in [`firmware/application/src/services/ota_source.rs`](../firmware/application/src/services/ota_source.rs) (`OtaUpdateSource` + `CandidateStreamConsumer`).
2. Create a new module implementing `OtaUpdateSource` (using [`github_source.rs`](../firmware/application/src/services/github_source.rs) as a template) that yields any `TransportPort` byte stream producing `[128 B ImageHeader][Payload]`.
3. Update `ActiveOtaSource` in [`ota.rs`](../firmware/application/src/services/ota.rs) and instantiate it in [`services/mod.rs`](../firmware/application/src/services/mod.rs).

All security invariants (`PreflightHeaderTransport`, ECDSA P-256 Low-S, SHA-256, anti-rollback `floor`, `TRIAL` watchdog supervision, and automatic fallback) remain intact regardless of transport.

---

## 5. Local Boot Health Gate (`TRIAL -> CONFIRMED`)

In `slot-a` and `slot-b` builds, [`firmware/application/src/boot_health.rs`](../firmware/application/src/boot_health.rs) executes **immediately at startup before `NetworkService::start`** (per `ADR-005`):
1. Runs `CryptoPort` 5-vector SHA-256 hardware boundary self-test.
2. Validates `BootMetadataManager` and the active slot `ImageHeader`.
3. If `BootState::Trial`, emits `ConfirmTrial` and performs a controlled reset in ~30 ms (`>14.9 s` margin remaining on the `15 s` RP2350 hardware watchdog).

`CYW43439`, DHCP, SNTP, and remote server reachability are intentionally checked **after** transitioning to `CONFIRMED` so network outages never trigger false rollbacks.

---

## 6. System Operating Envelope & Compatibility

Treat this section as the **hardware/software operating datasheet** for products built on this baseline. Violating these boundaries is unsupported by `firmware/application` and `platform-rp2350` unless you replace the corresponding adapter layer.

### 6.1 Runtime & Ecosystem Compatibility Matrix

| Scope | Supported Configuration | Incompatible / Unsupported Without Custom Adapter |
| :--- | :--- | :--- |
| **Target MCU / Board** | **RP2350A (Cortex-M33, `thumbv8m.main-none-eabihf`)** on **Pico 2 W** (`4 MiB` QSPI flash, `520 KiB` SRAM). | Other RP2xxx boards with `< 4 MiB` flash, external non-XIP boot layouts, or non-Cortex-M33 targets without a new `platform-*` crate. |
| **Application HAL & Executor** | `embassy-rp 0.9.0` + `embassy-executor 0.9` + `embedded-hal` / `embedded-hal-async` external device drivers. | Mixing `rp235x-hal`, external `rp-rs` BSPs, or spawning a second conflicting RTOS/executor (`RTIC`, FreeRTOS) inside `firmware/application`. |
| **Portable Core Crates** | `boot-contracts`, `system-ports`, `boot-core`, `update-core` (`#![no_std]`, zero Embassy dependency). | Direct hardware assumptions inside core crates. **Supported elsewhere:** these 4 crates can run on `RTIC`, bare-metal, or C via FFI by implementing `FlashPort`, `CryptoPort`, `SystemControlPort`, and `TransportPort`. |

### 6.2 Reserved Silicon & Boot Resources ("Do Not Touch" in `app.rs`)

When `BoardResources::take(peripherals)` executes in `src/bsp.rs`, the following resources are claimed exclusively by platform/boot services and **must not** be re-claimed or driven directly by user code:

| Resource | Active Profiles | Reservation & Reason |
| :--- | :--- | :--- |
| **Flash `0x1000_0000..0x1004_0000`** | `slot-a`, `slot-b` | Stage 2 Bootloader (`128 KiB`), `MetaA`/`MetaB`/`UpdateRequest` (`3 × 4 KiB`), reserved `116 KiB`. User code must never write QSPI flash outside `Rp2350Flash` / `SessionCore`. |
| **`UART0` + `PIN_0` (`GP0`)** | All | `defmt` / serial console bridge (`UartConsole` — `115200 8N1`). Bootloader resets `UART0` on handoff. |
| **`FLASH` peripheral** | `slot-a`, `slot-b` | Exclusive XIP-safe flash erase/program driver (`Rp2350Flash`). |
| **`WATCHDOG` & `PIN_15` (`GP15`)** | `slot-a`, `slot-b` | `15,000 ms` `TRIAL` supervision watchdog (`boot-core`) and active-low physical recovery strap (`bootloader`). |
| **`SHA256` HW block** | `slot-a`, `slot-b` | Managed by atomic singleton (`SHA256_TAKEN` in `platform_rp2350::drivers::sha256`). Only one `Sha256` driver instance may exist. |
| **`PIN_23..25`, `PIN_29`, `PIO0`, `DMA_CH0`, `TRNG`** | `wifi`, `ota` | Reserved for Pico 2 W RM2 (`CYW43439`) wireless SPI (`PIO0` SM0 @ `RM2_CLOCK_DIVIDER`) and TLS/net seeding. `PIO1` / `PIO2` and `DMA_CH1+` remain available for user peripherals. |
| **`SCB.VTOR` & `PRIMASK`** | `slot-a`, `slot-b` | Bootloader enters slot with `PRIMASK` masked and `VTOR = SlotBase + 0x80`. `main.rs` enables interrupts after `hal::init`; application code must not alter `VTOR`. |

### 6.3 Absolute Operational Bounds & Timing Envelope

- **Flash Partition Geometry (`platform_rp2350::partitions`):** Exactly `4 MiB` (`4,194,304 B`) total; **`1,920 KiB` (`1,966,080 B`) max binary+header per slot**; `4 KiB` erase alignment; `256 B` page alignment. Compile-time `const assert!` guards verify non-overlapping layout.
- **`TRIAL` Watchdog Margin:** Hardware ceiling on RP2350 is `<= 16,777 ms`; policy enforces **`15,000 ms`** across at most **`3` trial attempts**. Any custom pre-confirmation check in `boot_health.rs` runs *before* Wi-Fi and must stay comfortably inside that window (`~30 ms` measured baseline).
- **Network & TLS 1.3 Stack (`ota` / `wifi`):** `MAX_NETWORK_SOCKETS = 5` in `embassy-net`; `TLS_HEAP_SIZE = 32 KiB` static heap (`LlffHeap`); SNTP clock validity floor `2026-01-01T00:00:00Z` (`1_767_225_600`); bounded HTTP redirects (`MAX_REDIRECTS = 3`, `MAX_LOCATION_LEN = 1280 B`, no `https -> http` downgrade); TLS RX/TX record buffers `16,640 B` / `4,096 B`.
- **Compile-Time Guardrails:** Invalid combinations (`standalone` + `ota`, `standalone` + `fault-hang-trial`, or selecting multiple placement slots) are rejected at compile time via `compile_error!`.

---

## 7. Production vs. Lab / Verification Assets

| Asset | Classification | Notes |
| :--- | :--- | :--- |
| `firmware/bootloader`, `crates/*`, `tools/firmware-signer` | **Production Core** | Core boot domain, portable ports, RP2350 drivers, host signing CLI. |
| `firmware/application` (`standalone` / `slot-a` / `slot-b` + `ota`) | **Production Template** | Reference product wiring; disable `ota` or `wifi` when unused. |
| `crates/*/tests/` (`cargo test --target <host>`) | **Host Verification** | Unit and simulated power-loss fault-injection harnesses. |
| `tools/ota-dev-server/server.py` | **Lab Tooling** | Local HTTP/1.1 LAN test server with deterministic TCP truncation flags. |
| `feature = "fault-hang-trial"` | **Lab / HIL Only** | Intentionally stalls `TRIAL` confirmation to test watchdog rollback on silicon. **Never enable in production builds.** |

---

## 8. Companion Downstream Projects

Real-world products built on top of this template feed improvements back into this baseline:

- *Home Automation Controller (RP2350 / Pico 2 W — Planned)*: Downstream product repository integrating SPI/I2C field peripherals and remote OTA updates *(link to be added upon repository publication)*.
