---
description: Core engineering rules, public/private documentation boundaries, and design-to-code alignment workflow for the RP2350 Secure OTA System.
---

# RP2350 Secure OTA System — Agent Rules

## 1. Project Identity & Core Invariants

This workspace develops a portable, fault-tolerant **Secure OTA firmware update and trusted boot system** in **Embedded Rust (`no_std`)**, with an initial reference implementation targeting the **Raspberry Pi RP2350A (Pico 2 W)** and **Embassy**.

Never violate these architectural invariants without explicit design approval:

1. **Trust Boundary Separation:** The **Application Environment** (untrusted staging, transport, health reporting) never authorizes execution. The **Trusted Boot Domain** independently verifies digest, signature, compatibility, and anti-rollback eligibility at boot.
2. **Preservation of Eligible Firmware:** Receiving or staging a candidate must never overwrite the confirmed fallback image or an active `TRIAL` image.
3. **Power-Loss Resilient Metadata:** Persistent boot metadata transitions must tolerate sudden power loss across erase, program, and commit boundaries without torn state.
4. **Bounded Trial & Rollback:** Candidates boot into supervised `TRIAL` mode and only promote to `CONFIRMED` on authorized persistent commit; failed trials recover automatically to the confirmed image.
5. **Host-First Portability:** Core logic (`boot-core`, `update-core`, `boot-contracts`, `system-ports`) must remain `#![no_std]` and silicon-independent behind explicit trait ports so it is verifiable on the host via `cargo test`.

---

## 2. Documentation Topology & Public/Private Boundary (CRITICAL)

This repository follows a **hybrid public/private documentation model**:

| Layer | Location | Git Visibility | Purpose |
| :--- | :--- | :--- | :--- |
| **Private Full TDS** | `docs/tds/` (`PE-OTA-TDS-001.tex` + `Sections/*.tex`) | **GITIGNORED (Private)** | Full engineering specification (requirements, threat model, architecture, lifecycle, storage invariants, RP2350A constraints). Primary local source of truth when present. |
| **Private Engineering Standards** | `ENGINEERING_STANDARDS.md` | **GITIGNORED (Private)** | Mandatory local engineering, Embedded Rust, verification, code-review, and technical-communication standards when present. |
| **Public ADRs** | `docs/adr/` (`ADR-NNN-*.md`) | Tracked (Public) | High-level architectural decisions and public contracts. |
| **Public Overview** | `README.md`, `docs/TECHNICAL_DESIGN_SPECIFICATION_V1.pdf`, `docs/*.svg` | Tracked (Public) | Public summary and portfolio overview. |

### Mandatory Confidentiality & Git Hygiene Rules

- **NEVER** remove `docs/tds/`, `docs/private/`, or `ENGINEERING_STANDARDS.md` from `.gitignore`.
- **NEVER** stage or force-add (`git add -f`) any file inside `docs/tds/` or `ENGINEERING_STANDARDS.md` into the public repository.
- **NEVER** copy detailed proprietary sections, tables, or unpublished content verbatim from `docs/tds/` or `ENGINEERING_STANDARDS.md` into `README.md`, public ADRs, commit messages, or source comments without explicit user approval.
- Keep public ADRs (`docs/adr/`) focused on clean open-source architectural decisions; keep deep internal analysis and full specification updates inside `docs/tds/Sections/`.

---

## 3. Design ↔ Implementation Alignment Workflow

### Before Implementing or Refactoring

1. **Mandatory Engineering Standards:** When `ENGINEERING_STANDARDS.md` is present in the workspace, read and enforce it as a mandatory engineering standard for all architecture, Embedded Rust design, error handling, resource budgeting, testing, code review, and technical communication.
2. Check whether `docs/tds/Sections/` is present in the workspace. When present, consult the relevant section(s) **before** writing code, alongside `docs/adr/`:
   - `01_project_overview.tex` / `02_system_objectives.tex` — Scope & architectural drivers
   - `03_system_requirements.tex` — Functional & non-functional requirements
   - `04_security_requirements.tex` — Threat model, trust boundaries, `SEC-*` / `SEC-ADR`
   - `05_system_architecture.tex` — Execution domains, components, port interfaces, `ARCH-ADR`
   - `06_firmware_update_lifecycle.tex` — Update state machine, `TRIAL` / `CONFIRMED` / rollback flows
   - `07_storage_architecture.tex` — Storage invariants, XIP safety, metadata atomicity, `STO-ADR-*`
   - `08_platform_constraints.tex` — RP2350A / Pico 2 W hardware, memory, Embassy, `PLT-ADR`
   - `09_verification_strategy.tex` — Host verification, fault injection, on-target testing
   - `10_implementation_roadmap.tex` — Phases and milestone tracking
3. Verify that new types, traits, state transitions, and flash/memory assumptions match the specification, `ENGINEERING_STANDARDS.md`, and accepted ADRs.

### When Implementation Requires a Design Change

If hardware constraints, Rust/Embassy ergonomics, or testing uncover a necessary deviation or clarification of the design:

1. **Flag the divergence explicitly first:** Tell the user which requirement, invariant, TDS section, or ADR is impacted and explain the trade-offs before silently working around it.
2. **Update design and code together:** Once the user approves the change:
   - Update the affected `.tex` section(s) in `docs/tds/Sections/` (when present locally).
   - If the change resolves an open decision (`SEC-ADR`, `ARCH-ADR`, `STO-ADR`, `PLT-ADR`) or alters a public contract, create or update the appropriate ADR in `docs/adr/` (keeping proprietary details out of public files).
   - For periodic audits or multi-file synchronization, use the `sync-ota-design` skill in `.agents/skills/sync-ota-design/SKILL.md`.

### LaTeX Editing Guidelines (`docs/tds/`)

- Preserve the document's existing style, custom macros (`\DocVersion`, `\texttt{...}` requirement/ADR IDs), environments (`tcolorbox`, `tabularx`, `booktabs`), and `\label{...}` anchors.
- Make minimal, surgical edits to the affected section file(s); do not reformat unrelated paragraphs.
- Whenever a substantive change is applied to `docs/tds/`, compile with `latexmk -lualatex -interaction=nonstopmode -file-line-error` (following the `latex-ubuntu-compile` workflow, checking `.log` and `pdffonts`), or remind the user to run it if local LaTeX tools are absent, and note whether the public summary PDF needs a manual refresh later.

---

## 4. Embedded Rust & Workspace Conventions

- **Default Target vs. Host Tests:** `.cargo/config.toml` defaults to `thumbv8m.main-none-eabihf` (RP2350 Cortex-M33).
  - Target firmware builds/checks: `cargo check --workspace` (or `-p <firmware-crate>`).
  - Host unit/fault-injection tests for platform-independent crates must specify the host target explicitly, e.g. `cargo test --target x86_64-unknown-linux-gnu -p <core-crate>`.
- **Mandatory `#![no_std]` Crate Roots:** Every library and firmware crate under `crates/` and `firmware/` must declare `#![no_std]` at its crate root (`lib.rs` or `main.rs`)—or `#![cfg_attr(not(test), no_std)]` for host-testable core crates—never relying implicitly on `std`.
- **Single HAL Stack (RP2350 / Pico 2 W):** Use `embassy-rp` (HAL), `embassy_rp::pac` (PAC, only where HAL coverage is absent), and `cyw43` / `embassy-net` (wireless/networking). Never mix `rp235x-hal` or external `rp-rs` BSPs into the same binary; keep board wiring and platform adapters inside workspace crates (`platform-rp2350`).
- **No Silicon Leakage in Core Crates:** Core domain crates must never depend on `embassy-rp`, `cortex-m-rt`, or board-specific peripherals.
- **Safety-Critical Operations:** Any `unsafe` code (XIP-safe RAM flash routines, bootloader jump/VTOR setup, OTP access, linker symbol pointers) requires an explicit `// SAFETY:` comment explaining the hardware and memory invariants upheld.
- **Module & Document Headers:** Every Rust source module and public ADR must carry a standardized metadata header (`File`/`Module`, `Author`, `Date`, `Version`, `Description`, and `Notes` when applicable).
- **ADR Naming & Format:** Follow `docs/adr/README.md` (`Context`, `Decision`, `Alternatives`, `Consequences`, `Status`).

---

## 5. Technical Collaboration & Source Rigor

- **Architecture Before Code:** For any non-trivial change, align on requirements, hardware/software constraints, module boundaries, error/recovery modes, and verification plan before writing implementation code.
- **Critical Peer Review:** Challenge flawed assumptions, hidden coupling, missing fault paths, or premature abstractions rather than validating proposals uncritically; use targeted technical questions when architectural choices belong to the engineer.
- **Evidence & Source Separation:** Prefer primary sources (datasheets, ARMv8-M TRM, crate docs/source) and explicitly separate documented facts from recommendations and inferences. Never claim a build or test passed unless actually executed after the final edit.
