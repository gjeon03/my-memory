# Source Discovery Implementation Plan

> **For agentic workers:** Use subagent-driven-development for implementation and review. User approved this design and execution; continue without redundant approval requests.

**Goal:** Find additional conversation stores through bounded, shared discovery and make results usable in the running app.

**Architecture:** Keep candidate location, supported-format validation, and source registration separate. The app and setup MCP call one bounded discovery engine; registration retains the existing candidate verification and explicit confirmation flow.

**Tech Stack:** Existing Rust, egui/eframe, rustix, SQLite, rmcp; no new dependencies.

## Global Constraints

- Follow `docs/superpowers/specs/2026-11-30-source-discovery-design.md`.
- Preserve user changes in `docs/design/` and `docs/design-reference.md`; do not stage them.
- Work on the existing feature branch. No GitHub access/push, real archive ingestion, global CLI installation, or changes to other apps.
- English code/comments and Korean UI. Use synthetic fixtures and explicit temporary data roots.
- Do not implement a chat/model runtime or adopt T3 Code/A2UI dependencies in this change. Document their fit separately.

### Task 1: Shared discovery, client detection, and setup UI

**Files:**
- Create `src/sources/search.rs` for bounded candidate location and report types; expose through `src/sources/mod.rs`.
- Modify `src/bootstrap/mod.rs` and focused tests for executable fallback and generic search-root construction.
- Modify `src/setup/server.rs` to expose shared discovery without widening startup scope or weakening candidate IDs.
- Modify `src/app/setup.rs`, optionally extract a focused UI module, and `src/app/connections.rs` for same-window search and result-to-confirmation navigation.
- Add focused fixtures/tests in `tests/sources.rs`, `tests/setup_mcp.rs`, and `src/app/tests.rs`.

**Interfaces:**
- Consume `Discovery`, `Probe`, `ProbeStatus`, `FolderInspection`, `Client`, and existing setup request/candidate types.
- Produce public bounded search reports (examined scope, candidates, incomplete/errors) used by UI and MCP. Candidate verification remains in `Discovery`/`inspect_folder`; no direct SQLite writes.
- UI result selection passes an actual discovered directory to the existing manual registration inspection, not a guessed provider.

- [x] Read existing discovery/setup/MCP tests and record the baseline.
- [x] Add a synthetic arbitrary-app fixture: `<home>/.sample-workbench/profiles/a/sessions/.../rollout.jsonl`; assert explicit extended search discovers it without naming the app in production code.
- [x] Add boundary tests: link outside scope, app archive, unsupported DB, deterministic limit reporting, new directory after re-search, and standard executable with minimal PATH.
- [x] Cover a >256-file first source plus a later small source: report the former as partial with drill-down and still discover the latter within an explicit total budget. Cover expanded app roots exceeding the existing 128-root limit and preview containing only selected narrow roots.
- [x] Implement candidate finding with explicit budgets and status, then integrate UI and MCP with unchanged final validation.
- [x] Run focused sources/bootstrap/MCP/UI tests and fmt/check/clippy; fix regressions.
- [x] Review the complete diff against the spec and address concrete findings.

### Task 2: Documentation, app bundle, and assistant feasibility

**Files:** `docs/source-connections.md`, `resources/skills/my-memory-setup/SKILL.md`, new `docs/research/source-discovery-validation.md`, and `docs/research/setup-assistant-options.md`.

- [x] Document actual discovery scope, scan limits, source states, manual selection, and MCP reconnect behavior.
- [x] Research primary T3 Code/A2UI documentation. Distinguish agent runtime, declarative UI, native egui rendering, and app-owned setting actions; keep implementation proposal separate from shipped behavior.
- [x] Run `cargo fmt --check`, `cargo check --offline`, `cargo clippy --offline --all-targets -- -D warnings`, and `cargo test --offline`.
- [x] Exercise real egui event/layout paths against synthetic sources and inspect rendered output where available.
- [x] Run `CARGO_NET_OFFLINE=true ./scripts/bundle-macos.sh` and verify the bundle binaries. Do not kill user processes or install into Applications.
- [x] Record evidence and unresolved limitations; leave unrelated files untouched and report the local bundle path.
