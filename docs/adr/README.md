# Architecture Decision Records

This directory contains the Architecture Decision Records (ADRs)
that document significant architectural and technical decisions
for the RP2350 Secure OTA System.

## Decision Records

| ID | Title | Status |
|---|---|---|
| ADR-001 | Boot Strategy using RP2350 Secure Boot and Stage 2 OTA Bootloader | Accepted |
| ADR-002 | Hybrid Platform Ports, Contracts, and Peripheral Ownership | Accepted |
| ADR-003 | Dual-Sector Ping-Pong Metadata and Handoff-Based Trial Confirmation | Accepted |
| ADR-004 | 4 MiB QSPI Flash Partition Map and XIP-Safe Flash Driver | Accepted |
| ADR-005 | Stage 2 Bootloader Handoff, Slot-Linked Execution, Canonical ECDSA P-256, and RP2350 System Control | Accepted |
| ADR-006 | Extensible System Services, Bounded HTTP/1.1 TransportPort, and Incremental XIP Staging | Accepted |
| ADR-007 | HTTPS/TLS 1.3 Transport, X.509 Chain Verification, SNTP Clock, and GitHub Releases Integration | Accepted |

## ADR Conventions

Each ADR should document:

- **Context:** The problem, constraints, and relevant technical background.
- **Decision:** The selected approach and its rationale.
- **Alternatives:** Other approaches considered and why they were rejected.
- **Consequences:** Benefits, trade-offs, and implementation implications.
- **Status:** Proposed, Accepted, Deprecated, or Superseded.

ADRs are maintained as individual Markdown documents to preserve
their history, traceability, and reviewability.
