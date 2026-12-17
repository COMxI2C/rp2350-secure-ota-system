<!--
File:        docs/adr/ADR-004-flash-partition-map-and-xip-driver.md
Title:       ADR-004: 4 MiB QSPI Flash Partition Map and XIP-Safe Flash Driver
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-16
Version:     0.2.0
Description: Architectural decision resolving STO-ADR-01 and narrowing
             PLT-ADR-03 / STO-ADR-04 for the Raspberry Pi Pico 2 W (RP2350A).
Notes:       Validated physically across consecutive boots via SWD RTT.
-->

# ADR-004: 4 MiB QSPI Flash Partition Map and XIP-Safe Flash Driver

## Status

Accepted

---

## Context

The Raspberry Pi Pico 2 W provides `4 MiB` (`0x1000_0000 .. 0x1040_0000`) of single-bank external QSPI NOR flash without Read-While-Write (RWW) hardware support, with `4 KiB` erase sectors and `256 B` programming pages.

To enable A/B firmware updates, power-loss-resilient Ping-Pong metadata (`ADR-003`), untrusted handoff descriptors, and wireless firmware assets (CYW43439), we must finalize the physical partition layout (`STO-ADR-01` / `PLT-ADR-03`) and define the XIP-safe `FlashPort` adapter (`STO-ADR-04`).

---

## Decision

### 1. Physical 4 MiB Partition Map (`platform_rp2350::partitions`)

All regions are aligned to `4 KiB` erase boundaries and verified at compile time:

| Region | Address Range | Size | Role |
| :--- | :--- | :--- | :--- |
| Bootloader Stage 2 | `0x1000_0000 .. 0x1002_0000` | `128 KiB` | Trusted Boot Domain (`boot-core` + `platform-rp2350`) |
| `MetaA` | `0x1002_0000 .. 0x1002_1000` | `4 KiB` | Ping-Pong boot metadata sector A |
| `MetaB` | `0x1002_1000 .. 0x1002_2000` | `4 KiB` | Ping-Pong boot metadata sector B |
| `UpdateRequest` | `0x1002_2000 .. 0x1002_3000` | `4 KiB` | Untrusted application handoff descriptor |
| Reserved / App Data | `0x1002_3000 .. 0x1004_0000` | `116 KiB` | Reserved / auxiliary storage |
| `SlotA` | `0x1004_0000 .. 0x1022_0000` | `1,920 KiB` | Firmware image slot A |
| `SlotB` | `0x1022_0000 .. 0x1040_0000` | `1,920 KiB` | Firmware image slot B |

Because this layout allocates **two** executable firmware slots (`SlotA` and `SlotB`) rather than a third independent staging slot, **receiving/staging new updates while executing in `TRIAL` is disabled** to preserve the confirmed fallback image at all times (`STO-ADR-01`).

### 2. XIP-Safe `FlashPort` Implementation (`Rp2350Flash`)

- `Rp2350Flash<'d, FLASH_SIZE>` takes exclusive ownership of `Peri<'d, FLASH>` via `embassy_rp::flash::Flash::new_blocking` and exposes `free(self)`.
- `erase` and `program` enforce `4096 B` sector and `256 B` page alignment and execute from SRAM (`embassy-rp` `.data.ram_func`) with Core 1 paused, interrupts masked via `critical_section`, active flash DMAs drained, and the XIP cache flushed before returning to XIP execution.
- `read(&self, ...)` performs bounds-checked XIP memory-mapped reads (`0x1000_0000 + offset`), relying on Rust's `&self` vs. `&mut self` aliasing rules to preclude concurrent flash writes.

---

## Alternatives Considered

### 1. Three-Slot Layout on 4 MiB Flash

- **Pros:** Would permit receiving a new candidate while executing in `TRIAL`.
- **Cons:** Shrinks each slot below `~1.2 MiB` once bootloader, metadata, and CYW43439 firmware blobs are accounted for, leaving tight headroom for TLS/networking features.
- **Outcome:** Rejected; two `1,920 KiB` slots provide ample headroom while enforcing `TRIAL`-time update prohibition.

### 2. Custom Assembly/ROM Flash Routines Bypassing `embassy-rp`

- **Pros:** Marginally smaller abstraction wrapper.
- **Cons:** Reimplements complex BootROM/XIP/Core-1/DMA synchronization already maintained and tested in `embassy-rp`.
- **Outcome:** Rejected; wrap `embassy_rp::flash::Flash` behind `system_ports::FlashPort`.

---

## Consequences

### Positive

- Each firmware slot provides `1,920 KiB` of aligned flash, comfortably accommodating Embassy networking, OTA middleware, and CYW43439 firmware blobs.
- Physical Ping-Pong metadata persistence (`MetaA` ↔ `MetaB`) is verified directly on RP2350 silicon across consecutive resets.

### Negative / Trade-offs

- OTA update downloads are rejected while the system is in unconfirmed `TRIAL` state; the trial must reach `CONFIRMED` (or roll back) first.
- Single-bank XIP stalls still pause instruction fetches and interrupts during sector erases; future Wi-Fi transport integration must bound chunk pacing accordingly (`PLT-ADR-05`).
