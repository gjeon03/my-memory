# Generic source onboarding implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the personal importer product feature with generic AI-assisted source discovery, verified connection requests, and app-managed client setup while preserving existing archives.

**Architecture:** Keep the native collector as the sole writer. One shared source validation service serves manual UI and a separate setup-mode MCP; bounded proposals pass through a local durable inbox and require one app confirmation. Read-only memory MCP remains unchanged in authority.

**Tech Stack:** Existing Rust/egui/rusqlite/notify/rmcp stack, serde JSON and pinned toml_edit for client configuration if necessary.

## Global Constraints

- Work only in /Users/jeongyeong-yeon/Documents_LOCAL/my-memory on feat/import-mcp. Other work may exist; never revert others' edits.
- User approved removal of Pinloom-specific product code and replacing its flow; preserve historical Git commits and all stored v1/v2 data, IDs, pins, origins, search indexes and cursors. Do not drop or downgrade tables.
- No real transcripts, home scans, global client configuration edits or cloud calls during development. Test with explicit synthetic roots and data directories only.
- No always-on AI, new daemon, network listener, shell execution from MCP, arbitrary SQL/file-writing MCP, or plugin execution engine.
- Existing ordinary MCP has exactly four read-only tools. Setup mode is explicitly separate and does not open SQLite for writing.
- Discovery reads only approved roots, never follows symlinks, excludes the archive itself, and returns metadata without transcript bodies.
- Reject source candidates at /, the supplied user home itself, the archive or an ancestor of the archive; startup allow-root and candidate device/inode must be rechecked at proposal and acceptance.
- Bound discovery to depth 8, 10000 filesystem entries, 256 sampled files, 2 MiB per sampled file and 128 candidates per invocation; explicitly report truncation and unsupported/empty/ambiguous cases. Do not treat hitting a bound as full validation: scope-truncated/ambiguous/empty/unknown candidates cannot be configured; suggest narrower roots. A per-file bounded prefix is normal sampling, not a truncated traversal: it can establish a format when complete identifying records exist, while reporting partial content validation. Show sampled counts separately from totals.
- Inbox has at most 64 pending proposals, 16 KiB per request, application-owned random hex filenames, 0700 directory and 0600 files, atomic replacement, no symlink traversal. Duplicate candidate proposals reuse pending requests.
- Keep Korean UI and English code/comments; Korean type-prefixed commits; never --no-verify, force push, amend published commits, or include coauthor.
- Parent owns README, product docs, final validation and PR publication. Workers only commit their assigned source/tests/assets and narrowly necessary Cargo/packaging changes.
- Existing user approval covers implementation and scoped source deletion. Do not remove ignored scratch, uncommitted unrelated changes, or user data.

---

### Task 1: Retire personal importer and retain archive compatibility

**Files:** src/pinloom/*, src/lib.rs, src/cli.rs, src/runtime.rs, src/app/{mod,connections,pinloom_import,tests}.rs, src/ingest.rs, src/query.rs, src/mcp/mod.rs, tests/{pinloom,runtime,mcp}.rs, tests/support/pinloom_fixture.rs; add tests/legacy_archive.rs and test support as needed.

**Interfaces:** Remove public PinloomImport/Archive::import_pinloom/inspect-pinloom/import-pinloom, importer runtime commands/events and UI. Snapshot no longer exposes pinloom_imports. Preserve Archive native APIs and read MCP result shapes including generic imported metadata. A test-only helper may seed the previous v2 SQL schema; no production importer should remain hidden under a new name.

- [x] Replace writer-based legacy tests with a synthetic v2 SQL fixture containing archived text, original IDs, multiple import origins and pins. Verify read-only search/get_context and subsequent native ingest with colliding original ID keep both distinct.
- [x] Remove dedicated importer surfaces and source modules; keep schema-v2 and legacy ID exclusion narrowly documented as compatibility. Delete only tracked code/tests superseded by approved removal, not data or scratch. Retain useful native/runtime tests.
- [x] Use neutral product wording in MCP context descriptions; assert public CLI help has neither retired command and UI has no dedicated card.
- [x] Run cargo fmt --check, cargo check --all-targets --locked, cargo clippy --all-targets --locked -- -D warnings and cargo test --all-targets --locked. Existing opt-in external tests remain excluded.
- [x] Commit and report exact source compatibility decisions and test counts.

```rust
assert_eq!(legacy_context["text"], expected_body);
assert_eq!(legacy_context["pinned"], true);
assert_ne!(legacy_session_id, new_native_session_id);
```

### Task 2: Shared source discovery and setup MCP request bridge

**Files:** new src/sources/* and src/setup/*, src/lib.rs, src/runtime.rs, src/bin/my-memory-mcp.rs; tests/sources.rs, tests/setup_mcp.rs, tests/runtime.rs, test support. Ordinary src/mcp may share transport helpers but retain read-only authority.

**Interfaces:** Publish sources discovery/probe DTOs and explicit functions accepting roots/excluded archive (never implicit home scanning in core). Publish setup inbox list/propose/resolve/status APIs and request/result DTOs. Add Runtime Command::ReviewSourceRequest { id: String, accept: bool } plus Snapshot source_requests and setup_errors; GUI task uses these. Exact finalized signatures go in task report. Command::Register must call the same verified source service before add_source. Add CLI MCP startup mode `--data-dir ABSOLUTE --setup --allow-root ABSOLUTE` with repeatable allow-root; ordinary invocation unchanged. Require one explicit setup root (default root construction belongs to bootstrap).

- [x] Implement adapter registry metadata for the two supported formats using existing native parser. Descriptor-safe traversal and bounded complete-line sampling must distinguish valid, empty, unknown, ambiguous, unreadable, limit reached. Do not execute discovered files or read non-JSONL configuration/auth files. Detect providers from content, not directory names; report capabilities separately from detected installations.
- [x] Implement setup MCP tools `memory_discover_sources`, `memory_configure_source`, `memory_source_request_status`. Discover only startup-scoped roots or requested narrower subdirectories; return bounded child-directory hints on scope truncation; configure takes discovered candidate ID and creates a pending proposal after reprobe. Candidate IDs expire with server restart; source request IDs persist. Return small bounded metadata and actionable failures without transcript excerpts. No candidate means no configuration. Normal MCP tool list remains four.
- [x] Implement durable atomic inbox with strict versioned data, bounds, permissions, locking and path checks. Existing archive required; never silently initialize a new archive from setup MCP. File-based pending requests survive app absence/restart; statuses pending_confirmation/connected/rejected/failed report actual outcome.
- [x] Add separate notify inbox watcher plus startup scan, coalesced events into collector command channel. No polling loop. One confirmation revalidates root identity, provider and exclusion, registers via existing writer, starts collection and marks connected only after source registration. A rejected/failed request leaves records intact. Persist validated approval intent before adding a source; on restart reconcile an approved request by unique provider/path and then record its source ID. connected means registered, not successful initial collection. Restart/repeated confirm cannot duplicate sources or require a new approval after registration. Report candidate path replacement and request corruption as failures, not source registration.
- [x] Cover synthetic actual stdio lifecycle, read-only server authority, default/custom roots, bounds and unknown/mixed/empty/torn file cases, symlinks/ancestor replacement, proposal deduplication, app closed/reopen, accept/reject and native collector ongoing append.
- [x] Run relevant tests plus fmt/check/clippy; commit and write task report with exact public APIs for Task3. Do not change GUI source.

```rust
assert_eq!(proposal.status, "pending_confirmation");
assert!(archive.sources()?.is_empty());
// A runtime review command later registers and starts its existing collector.
assert_eq!(resolved.status, "connected");
assert_eq!(archive.sources()?.len(), 1);
```

### Task 3: Client bootstrap, generic connection UI, skill and bundle

**Files:** new src/bootstrap/*, src/app/setup.rs, src/app/{mod,connections,mcp_connection,tests}.rs, src/lib.rs; resources/skills/my-memory-setup/SKILL.md, scripts/bundle-macos.sh; Cargo.toml/lock only for pinned TOML editor; tests/bootstrap.rs and bundle support.

**Interfaces:** Consume Task2 sources/requests/runtime commands exactly as reported. Bootstrap prepares immutable InstallPreview for selected client (Claude/Codex), config/home paths, MCP executable/data_dir, allowed roots; apply rechecks prior contents and merges only My Memory-owned server entries plus the dedicated setup skill. UI runs filesystem work off its render thread. No actual global settings modified during this task.

- [x] Read .superpowers/sdd/2026-11-30-generic-onboarding/client-reference.md, which parent supplies from official/current local CLI evidence. Use JSON for Claude user MCP settings and TOML editor for Codex settings. Config adapters operate on explicit target paths; customized homes are supported without hardcoded developer names. Discover executable existence separately and never call it proof of records.
- [x] Build setup/read-only MCP entries with absolute sibling binary and archive paths, `my-memory` and `my-memory-setup` names, approved --allow-root args. Existing matching entries are idempotent; conflicting unowned entries must not be overwritten. Install only app-owned skill directory; existing foreign skill is a conflict. Preview displays target paths, own entries, read scope and backup behavior without exposing unrelated credentials. Preserve unrelated config semantically and TOML comments.
- [x] Atomic apply checks snapshot unchanged, refuses symlink targets/ancestors, makes 0600 restorable backups and reports partial installation honestly. Multi-file failure must leave clear recoverable status rather than falsely reporting success. Provide repeat apply/recovery without overwriting another tool's edits. Manual MCP JSON copy remains available.
- [x] Default roots are existing standard Claude projects/Codex sessions and archived_sessions paths under selected/configured homes; environment overrides are only read as path metadata. Missing default roots are shown and not claimed discovered. User can add another root; never default to whole home. Display pending requests and accept/reject, source errors and direct verified folder registration using existing theme; narrow window must wrap. Include clear copyable AI setup request and reconnect guidance.
- [x] Ship the generic setup skill with application resources (or compile embedded with equivalent bundle test), explaining bounded discovery, pending app confirmation, unknown formats, no secret reads, no arbitrary configuration edits and host reconnection. CLI selection isn't restricted to this user or another private app.
- [x] Test temporary JSON/TOML configs with unrelated fields, ownership conflicts, stale preview, path quoting, symlinks, backup permissions, repeated apply and failures; actual headless pointer/key flow from request display to confirmation and install preview. Test existing legacy archive view stays usable.
- [x] Run whole Rust fmt/check/clippy/test, shellcheck on changed scripts, ARM64 bundle, help and setup/read-only MCP smoke with synthetic sources. Report actual counts and any native UI limitation; commit.

```rust
assert_eq!(after["unrelated"], before["unrelated"]);
assert!(apply(&stale_preview).is_err());
assert_eq!(read_only_tools.len(), 4);
```

## Parent completion

Update D21 decision, current README, architecture, roadmap, usage and validation to the final universal feature set; mark prior importer spec historical/superseded rather than erase its history. Do not advertise unsupported adapters. Final full-range review, targeted fixes if required, gitleaks and staged secret/artifact audit, update existing draft PR1 title/body around generic onboarding. Push only feature branch, leave main unchanged.
