---
name: sync-ota-design
description: >-
  Use this skill when auditing Rust implementation against the RP2350 Secure OTA
  System design, reconciling code changes with the private LaTeX TDS (docs/tds/)
  and public ADRs (docs/adr/), resolving open ADRs (SEC-ADR, ARCH-ADR, STO-ADR,
  PLT-ADR), or updating design documentation after implementing a module.
---

# Sync OTA Design & Implementation

Structured procedure for keeping the Embedded Rust implementation aligned with
both the private Technical Design Specification (`docs/tds/`) and the public
Architecture Decision Records (`docs/adr/`) without violating the public/private
documentation boundary.

## Step 1: Identify Scope & Relevant Design Sections

1. Determine which crates or files are in scope (e.g., via `git diff --stat` or
   the module named by the user).
2. Map the implementation area to the governing design sources:

| Implementation Domain | Private TDS Section (`docs/tds/Sections/`) | Public Docs |
| :--- | :--- | :--- |
| Requirements / Scope | `01_project_overview.tex`, `02_system_objectives.tex`, `03_system_requirements.tex` | `README.md` |
| Threat model, crypto, trust boundaries | `04_security_requirements.tex` | `docs/adr/` (`SEC-ADR`) |
| Execution domains, crates, `system-ports` traits | `05_system_architecture.tex` | `README.md`, `docs/adr/` (`ARCH-ADR`) |
| `boot-core`, `update-core`, `TRIAL`/`CONFIRMED`/rollback | `06_firmware_update_lifecycle.tex` | `README.md` |
| Flash map, XIP safety, metadata atomicity, OTP | `07_storage_architecture.tex` | `docs/adr/` (`STO-ADR`) |
| `platform-rp2350`, `memory.x`, BootROM, Embassy | `08_platform_constraints.tex` | `docs/adr/` (`PLT-ADR`) |
| Host unit tests, fault injection, on-target tests | `09_verification_strategy.tex` | `README.md` |
| Phase/milestone completion | `10_implementation_roadmap.tex` | `README.md` roadmap |

3. If `docs/tds/` is absent (e.g., on a machine without the private TDS), inform
   the user and audit against `docs/adr/` and `README.md` only.

## Step 2: Run the Alignment Audit

Read the relevant code files and the mapped `.tex` / ADR files, then classify
every finding into one of four categories:

- **Aligned:** Implementation matches the documented invariant, contract, or
  state transition.
- **Implementation Gap:** Code misses or violates a documented requirement or
  invariant (code should be fixed).
- **Spec Evolution:** Hardware, Rust `no_std`, or Embassy constraints required a
  justified design adjustment (design docs should be updated).
- **Decision Ready:** Implementation resolves or narrows an open ADR
  (`SEC-ADR`, `ARCH-ADR`, `STO-ADR`, `PLT-ADR`).

## Step 3: Present Sync Proposal Before Mutating Design Docs

Present a concise summary table to the user before editing design documents when
any **Spec Evolution** or **Decision Ready** item involves engineering
trade-offs:

| Item | Code Reference | Design Reference | Status | Proposed Update | Visibility |
| :--- | :--- | :--- | :--- | :--- | :--- |

Specify **Visibility** explicitly as either:
- **Private TDS (`docs/tds/`)** — detailed specification, invariants, internal
  trade-offs, requirement tables.
- **Public ADR (`docs/adr/`)** — high-level open-source architectural decision
  following `docs/adr/README.md`.

## Step 4: Apply Synchronized Updates

Once approved (or directly when the user explicitly asks to update docs):

1. **Private TDS (`docs/tds/Sections/*.tex`):**
   - Make minimal, surgical edits preserving LaTeX formatting, custom macros,
     `tcolorbox` / `tabularx` environments, `\label{...}` anchors, and IDs
     (such as `SEC-001` or `STO-ADR-01`).
   - For milestone-level revisions, propose adding a row to the Revision History
     table in `docs/tds/PE-OTA-TDS-001.tex`.
2. **Public ADRs (`docs/adr/`):**
   - Create or update `docs/adr/ADR-NNN-<slug>.md` with `Status`, `Context`,
     `Decision`, `Alternatives`, and `Consequences`.
   - Update the index table in `docs/adr/README.md`.
   - **Privacy Gate:** Confirm no proprietary/unpublished TDS prose or internal
     tables were copied verbatim into public files.
3. **Roadmap Sync (`README.md` & `10_implementation_roadmap.tex`):**
   - Only mark a milestone complete once its tests/checks pass.

## Step 5: Verify Privacy & Build Readiness

1. Run `git status` at the repository root and confirm **zero** files inside
   `docs/tds/` or `docs/private/` appear as untracked, modified, or staged.
2. Check if `xelatex` is available (`which xelatex`):
   - If available and `.tex` files were edited, compile
     `docs/tds/PE-OTA-TDS-001.tex` (2 passes) to verify clean LaTeX syntax.
   - If unavailable, list the exact `.tex` files modified so the user can
     recompile the PDF in their LaTeX environment.
