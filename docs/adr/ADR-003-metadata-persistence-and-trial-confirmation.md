<!--
File:        docs/adr/ADR-003-metadata-persistence-and-trial-confirmation.md
Title:       ADR-003: Dual-Sector Ping-Pong Metadata & Handoff-Based Trial Confirmation
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-16
Version:     0.2.0
Description: Architectural decision resolving STO-ADR-02 and ARCH-ADR-05 for
             power-loss-resilient boot metadata and trust-boundary confirmation.
Notes:       Validated on host via deterministic power-cut fault injection.
-->

# ADR-003: Dual-Sector Ping-Pong Metadata and Handoff-Based Trial Confirmation

## Status

Accepted

---

## Context

To guarantee brick-free OTA updates across sudden power loss and preserve the strict trust boundary between the **Application Environment** and the **Trusted Boot Domain**, two core design decisions are required before hardware bring-up:

1. **Persistent Boot Metadata Protocol (`STO-ADR-02`):** How `BootMetadataManager` updates boot state (`CONFIRMED`, `TRIAL`, remaining trial attempts, active/trial slots, anti-rollback floor) on NOR flash without risking a torn or unrecoverable state if power fails during erase or programming.
2. **Trial Confirmation Handoff (`ARCH-ADR-05`):** How an application executing in `TRIAL` reports operational health so `TRIAL` promotes to `CONFIRMED` without granting the Application Environment direct write authority over trusted boot metadata.

---

## Decision

### 1. Dual-Sector Ping-Pong Persistent Metadata (`STO-ADR-02`)

We adopt a **dual-sector alternating Ping-Pong protocol** across two dedicated erase-aligned sectors (`MetaA` and `MetaB`):

- Each persistent record uses an explicit `#[repr(C)]` fixed `32`-byte encoding containing magic, format version, `BootState`, `confirmed_slot`, `trial_slot`, `trial_attempts_left`, a strictly increasing monotonic sequence counter (`seq: u64`), `anti_rollback_floor`, an IEEE 802.3 `CRC-32` over the payload, and a trailing commit sentinel (`0x434D_4954`) placed at the end of the record.
- Every state commit erases and programs **only the inactive sector** with `seq + 1` and performs a read-back verification before completing, leaving the last committed sector untouched.
- On startup, `BootMetadataManager::load()` inspects both sectors, ignores any erased or torn record, and selects the valid committed record with the highest `seq`. If neither sector is valid, it reports `MetadataUnrecoverable` rather than inferring boot state from untrusted application data.

### 2. Untrusted Handoff + Controlled Reset for Trial Confirmation (`ARCH-ADR-05`)

We enforce strict domain separation for `TRIAL -> CONFIRMED` promotion:

- After passing application-level health checks during `TRIAL`, `ApplicationConfirmation` writes an untrusted `UpdateRequest` descriptor (`kind = ConfirmTrial`, `target_slot`, `trial_seq`, `image_size`, `expected_sha256`) into the application-owned handoff sector and requests a controlled system reset.
- Upon reboot, `BootManager` treats the descriptor as untrusted input: it verifies that `boot_state == BootState::Trial`, `trial_slot` matches the requested slot, `trial_seq == state.seq` (anti-replay against stale trial descriptors), and the image passes independent `BootVerification`.
- Only after verification succeeds does `BootMetadataManager` commit `BootState::Confirmed` and advance `anti_rollback_floor`, after which `BootManager` consumes (erases) the handoff descriptor.

---

## Alternatives Considered

### 1. Append-Only Journal Within Metadata Sectors (`STO-ADR-02`)

- **Pros:** Reduces sector erase cycles across frequent writes.
- **Cons:** Requires variable-offset scanning, write-alignment padding across records, and sector compaction logic on wraparound. Since boot metadata transitions occur only on OTA activation, trial attempts, confirmation, or rollback, erase endurance is low-frequency.
- **Outcome:** Rejected in favor of Dual-Sector Ping-Pong simplicity and auditability.

### 2. Direct Metadata Write from Application Runtime (`ARCH-ADR-05`)

- **Pros:** Avoids one controlled reboot upon first confirmation of a `TRIAL` image.
- **Cons:** Weakens the logical trust boundary by requiring application firmware to write directly to `Boot Metadata`. *(Note: If future hardware revisions introduce TrustZone-M runtime services via a Non-Secure Callable gateway, runtime confirmation can be revisited without changing core state-machine invariants.)*
- **Outcome:** Rejected in favor of strict Boot Manager commit authority.

---

## Consequences

### Positive

- Power interruption at any point during erase, partial page write, or before descriptor consumption leaves a valid recoverable state (verified via host fault-injection sweeps).
- `BootManager` remains the single commit authority for `BootState::Confirmed` and monotonic `anti_rollback_floor` advancement.
- Simple, deterministic recovery logic with minimal Trusted Computing Base footprint.

### Negative / Trade-offs

- Confirming a new `TRIAL` firmware requires one controlled reboot after application self-tests pass.
- Requires reserving two dedicated erase sectors (`2 x 4 KB` on RP2350) for Ping-Pong boot metadata.
