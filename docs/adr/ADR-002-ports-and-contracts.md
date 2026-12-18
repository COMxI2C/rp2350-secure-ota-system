<!--
File:        docs/adr/ADR-002-ports-and-contracts.md
Title:       ADR-002: Hybrid Platform Ports, Contracts, and Peripheral Ownership
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-16
Version:     0.2.0
Description: Architectural decision resolving ARCH-ADR-01 via silicon-agnostic
             contracts, hybrid sync/async ports, and atomic peripheral ownership.
-->

# ADR-002: Hybrid Platform Ports, Contracts, and Peripheral Ownership

## Status

Accepted

---

## Context

The RP2350 Secure OTA System spans two distinct execution environments with different runtime models:

1. **Trusted Boot Domain (Stage 2 Bootloader):** Runs synchronously at startup without an async executor or heap, prioritizing a minimal, deterministic Trusted Computing Base (TCB).
2. **Application Environment (OTA Middleware + User Tasks):** Runs cooperatively under the Embassy async executor alongside user application tasks (such as periodic I/O, telemetry, or networking).
3. **Host Verification Environment (`x86_64`):** Executes core lifecycle, verification, and power-loss fault-injection tests via `cargo test` without target silicon.

Additionally, hardware peripherals on the RP2350 (such as the hardware SHA-256 accelerator when not yet owned by `embassy-rp` singletons) require strict compile-time and runtime exclusivity so multiple tasks or drivers cannot corrupt shared peripheral state.

We need to define the crate boundaries, trait execution model (sync vs. async), data layout guarantees, and error propagation contracts (`ARCH-ADR-01`) before implementing `boot-core` and `update-core`.

---

## Decision

We adopt a **two-crate silicon-agnostic boundary (`boot-contracts` + `system-ports`)** with a **hybrid synchronous/asynchronous port contract**:

### 1. Silicon-Agnostic Contracts (`boot-contracts`)

- Built as `#![cfg_attr(not(test), no_std)]` with zero silicon or async-runtime dependencies (`defmt` behind an optional feature flag).
- Defines lifecycle state enums (`SlotId`, `UpdateOpState`, `BootState`, `FirmwareTrustState`) with explicit transition validation helpers.
- Defines fixed `#[repr(C)]` persistent/handoff structures (`SemVer`, `ImageHeader`, `UpdateRequest`) guarded by compile-time size and alignment assertions.
- Uses zero-cost typestate (`CandidateImage<Unverified>` vs. `CandidateImage<BootEligible>`, sealed inside `boot-core::verifier`) so unverified candidates cannot be promoted or passed to boot handoff interfaces outside the verifier module.
- Classifies errors explicitly (`StorageError`, `CryptoError`, `SystemError`, `TransportError`, `BootError`, `UpdateError`) with recoverable vs. fatal severity separation (`ErrorSeverity`).

### 2. Hybrid Service Port Traits (`system-ports`)

- **Synchronous Ports (`FlashPort`, `CryptoPort`, `SystemControlPort`):**
  - Shared directly between the synchronous Stage 2 Bootloader, host unit tests, and the Application Environment without requiring an async executor or `block_on` wrapper in the bootloader.
  - `CryptoPort` exposes a streaming `Sha256Session` (`start_sha256` -> `update` -> `finalize`) so long hashing workloads in the async application can process bounded chunks and yield cooperatively (`yield_now().await`) without starving user tasks.
  - `FlashPort` enforces `&self` for reads and `&mut self` for erase/program, paired with `FlashGeometry` bounds/alignment validators.
- **Asynchronous Port (`TransportPort`):**
  - Uses native async trait methods (`next_chunk`) so OTA transport adapters (e.g., `embassy-net` TCP/HTTP, UART, or host stream mocks) suspend cleanly while waiting on I/O.

### 3. Peripheral Singleton & Typestate Ownership (`platform-rp2350`)

- Where `embassy-rp` does not yet provide a peripheral singleton (such as `SHA256`), `platform-rp2350` enforces exclusive ownership via an atomic acquisition flag (`Sha256::take()`), sealed initialization typestates (`Disabled` -> `Enabled`), critical-section protection on shared `RESETS` updates, bounded hardware polling, and a `free(self)` destructor.

---

## Alternatives Considered

### 1. Fully Asynchronous Ports Across All Traits

- **Pros:** Uniform `async fn` signature across every port.
- **Cons:** Forces the synchronous Stage 2 Bootloader to pull in futures/polling machinery (`block_on`), complicating the minimal TCB and host unit tests for synchronous boot logic.
- **Outcome:** Rejected in favor of the hybrid model.

### 2. Monolithic Platform Crate Without `boot-contracts` / `system-ports`

- **Pros:** Fewer workspace crates initially.
- **Cons:** Couples core OTA state machines to `embassy-rp`, prevents host-based verification, and blocks reusing the OTA middleware as a standalone service.
- **Outcome:** Rejected; violates host-first portability and trust-boundary separation.

---

## Consequences

### Positive

- `boot-contracts` and `system-ports` compile and execute unit tests natively on `x86_64` with zero hardware dependencies.
- The OTA middleware can run in its own cooperative Embassy task (`ota_service_task`) without blocking user tasks (verified on RP2350 hardware with a `100 ms` user LED task and chunked SHA-256 self-test).
- Explicit `#[repr(C)]` layouts and typestates eliminate whole classes of serialization and verification-bypass bugs at compile time.

### Negative / Trade-offs

- Long-running synchronous operations inside the Application Environment (such as hashing large images or erasing flash sectors) must explicitly chunk work and yield between chunks.
- Single-bank QSPI XIP erase stalls on RP2350 still require physical flash-stall coordination (`STO-ADR-04` / `ARCH-ADR-02`), which software task separation alone cannot eliminate.
