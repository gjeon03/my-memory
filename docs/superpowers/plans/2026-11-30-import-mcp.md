# Pinloom Import and Read-only MCP Implementation Plan

> 역사적 구현 기록. 사용자의 범용 설계 교정(D21)으로 Pinloom 전용 가져오기 기능은 폐기 대상이며, 이 문서는 현재 제품 기능 안내가 아니다. 읽기 전용 MCP와 기존 보관 데이터 호환성은 유지한다.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Import explicitly selected Pinloom exports and retrieve the resulting archive from external MCP clients without running collection or AI.

**Architecture:** Keep one archive writer in the GUI runtime; import immutable validated snapshots through it. A separate stdio MCP executable opens the same SQLite database read-only, with bounded SQL projections. Extend the existing connection screen and app bundle rather than adding a new service/UI framework.

**Tech Stack:** Rust 2024, rusqlite 0.41, egui 0.37, rmcp =3.12.0 (Apache-2.0), existing Tokio runtime.

## Global Constraints

- Work only in My Memory, on `feat/import-mcp`. Existing Pinloom source inspection is read-only. Never ingest actual private records without user-selected input; use synthetic fixtures in temporary directories.
- Preserve original files and archived conversations. No automatic deletion, cloud/LLM calls, home-directory scanning, global config changes, or network listeners. No real exports, databases, secrets or personal paths in tracked files.
- Preserve the approved warm-gray/orange design. All parsing, import and database work runs outside the UI thread.
- Specification: `docs/superpowers/specs/2026-11-30-import-mcp-design.md`. Tests must cover behavior, not implementation mirrors. Run fmt/check/clippy and focused tests while iterating, full suite before committing. Commits use English type and concise Korean description; never no-verify/coauthor/amend.
- Only one implementation worker at a time. Ownership of task files is explicit; do not revert another worker's edits. Parent owns documentation except task-specific test reports.

## Files and responsibilities

- `src/pinloom/{mod.rs,format.rs,store.rs}`: bounded input snapshot, validation/preview, archive commit and metadata queries.
- `src/schema-v2.sql`, `src/archive.rs`: additive schema migration and read-only compatibility.
- `src/ingest.rs`, `src/adapters.rs`: expose existing persistence/digest helpers crate-locally without changing normal ingestion semantics.
- `src/cli.rs`, `tests/pinloom.rs`: explicit inspect/import commands and regression tests.
- `src/mcp/{mod.rs,read.rs,model.rs}` and `src/bin/my-memory-mcp.rs`: MCP transport/tools, bounded read queries and DTOs. `tests/mcp.rs`: real protocol integration tests.
- `src/runtime.rs`, `src/app/{mod.rs,connections.rs,pinloom_import.rs,mcp_connection.rs,tests.rs}`: import lifecycle and connection UI.
- `scripts/bundle-macos.sh`, `scripts/provision-llama-macos.sh`: ship CLI and MCP alongside GUI with safe bundle checks and refresh app-generated notices only after pinned vendor verification.
- Parent updates README, development/decisions/roadmap, and validation notes after tests.

### Task 1: Validated Pinloom import and migration

**Files:** Create pinloom modules, schema-v2.sql, tests/pinloom.rs. Modify archive.rs, ingest.rs, adapters.rs, lib.rs, cli.rs. Own only these files.

**Interfaces:**
```rust
// Public types in my_memory::pinloom. Derive Serialize on preview/report/record DTOs.
pub struct PinloomImport { /* private immutable validated data */ }
pub struct ImportPreview {
    pub sha256: String, pub exported_at: String,
    pub projects: usize, pub sessions: usize, pub messages: usize,
    pub import_sessions: usize, pub import_messages: usize,
    pub pins: usize, pub mirrored_messages: usize,
    pub unsupported_sessions: usize, pub excluded_role_messages: usize,
    pub empty_messages: usize,
}
pub struct ImportReport {
    pub sessions_completed: usize, pub messages_added: usize,
    pub interrupted: bool, pub error: Option<String>,
}
pub struct ImportRecord {
    pub sha256: String, pub exported_at: String, pub imported_at: String,
    pub sessions: usize, pub messages: usize,
}
impl PinloomImport {
    pub fn read(path: &std::path::Path) -> anyhow::Result<Self>;
    pub fn preview(&self) -> &ImportPreview;
}
impl Archive {
    // Callback before each session and after each successful commit. False cancels.
    pub fn import_pinloom(&mut self, input: &PinloomImport,
        progress: impl FnMut(&ImportReport) -> bool) -> anyhow::Result<ImportReport>;
    pub fn pinloom_imports(&self) -> anyhow::Result<Vec<ImportRecord>>;
}
```
No need to expose raw input, path or bodies in preview/debug output. Optional additions to report for useful errors are allowed; report exact final API for Task 3.

- [x] **Step 1: Add synthetic behavioral regression tests and observe failure.** Build JSON exports in test code, not checked-in personal JSON. Cover v1/v2 (v1 optional pinnedAt/model/favorite), Claude/Codex mixed with unsupported agent, user/assistant/tool, empty and mirrored messages, IDs/counts/reference validation, malformed JSON, symlink and oversized input. Establish source SHA-256 before/after.
```rust
let input = PinloomImport::read(&export_path)?;
assert_eq!(input.preview().import_messages, 3);
assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 3);
assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 0);
```
Add v1 DB migration seeded with existing session, FTS, checkpoint. Verify no loss; read-only v1 access remains supported without migration. Test cancellation after one session, resume, append-only update, changed-prefix fork, shorter reimport preserving stored history, pin metadata and origin IDs.

- [x] **Step 2: Implement input validation and snapshot.** Bound file reads to 256 MiB, open without following final symlink, reject nonregular files and invalid kind/version. Deserialize typed supported fields; validate all structural IDs globally and session.projectId ownership/counts before accepting snapshot. Parse errors must omit transcript values. Preserve raw string content without trim modifications (only exclude whitespace-only messages). Map exactly claude/codex; report all excluded categories. Keep mirrored messages. Pins count means retained user/assistant pins. Order exported message array as authoritative; do not resort timestamps.

- [x] **Step 3: Add atomic v2 migration and persistence.** Keep schema.sql v1 and apply schema-v2.sql after initialization/in a migration transaction. Read-only opens accept v1 and v2; pinloom_imports returns empty on v1. New tables: import_batch keyed SHA-256 (exported/imported timestamps); import_session keyed (batch_hash, session_id) with original project/session IDs, project name/cwd, agentSessionId; import_message keyed (batch_hash, message_id) with original message ID, sourceMessageId, pinned/pinTitle/pinnedAt. Foreign keys reference archived rows. One transaction includes each session's dialogue and provenance/metadata. Identical repeated import deduplicates metadata. Do not add imports to folder sources or watches. Use native_id `pinloom:<original-session-id>` and existing persist_session/digest algorithm. Session errors return partial report.error with committed counts, without exposing raw content. DB-open/unsupported-schema errors may return Err before writes.
```rust
let parsed = Transcript { native_id: Some(format!("pinloom:{}", session.id)), ..parsed };
let (session_id, added) = persist_session(&tx, provider, &parsed, None)?;
// Insert metadata in the same transaction, then commit, then report progress.
```

- [x] **Step 4: Expose CLI commands.** Keep existing argument style: `my-memory-cli --data-dir PATH inspect-pinloom FILE` is read-only and does not create the data directory; print preview JSON. `... import-pinloom FILE --apply` validates before acquiring existing writer lock and opening DB, then imports and prints report. Missing --apply must fail with usage. Report partial failure with nonzero exit. No real input discovery/default paths.

- [x] **Step 5: Verify and commit.** Run focused tests, `cargo fmt --check`, `cargo check --all-targets`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets`, `git diff --check`. Report exact final schema and API to report file. Commit `feat: Pinloom 백업 가져오기 추가`.

### Task 2: Read-only stdio MCP

**Files:** Create src/mcp modules, src/bin/my-memory-mcp.rs, tests/mcp.rs; modify Cargo.toml/Cargo.lock/lib.rs only as needed. May add bounded helper queries to query.rs but do not change existing search semantics.

**Interfaces:** Consume `Archive::open_read_only` with pub(crate) db and v1/v2 compatibility; Task 1's three metadata tables (read its report for exact columns). Public `my_memory::mcp::serve(data_dir: PathBuf) -> anyhow::Result<()>` async entrypoint. Read model defines serializable response DTOs and schemars input types; protocol tool names/arguments are fixed below.

- [x] **Step 1: Add official SDK and protocol harness.** Pin rmcp `=3.12.0` with default-features=false and macros/server/transport-io; add compatible schemars as needed. Use upstream source/docs to confirm API. Official source https://github.com/modelcontextprotocol/rust-sdk and docs https://modelcontextprotocol.io/docs/develop/build-server; license Apache-2.0. No handwritten MCP protocol dispatcher. Spawn real binary with pipes and JSON-RPC initialize/initialized/tools/list/tools/call; bound reads/timeouts and kill/reap only owned test processes.

- [x] **Step 2: Add bounded archive projections.** DTOs must not load whole message bodies. Use SQL substring around query match for search and beginning for session previews. Exact case behavior matches existing SQLite search (ASCII lower, Korean literal). Search rowid ascending with after_rowid cursor and one extra result for has_more. Scope provider/project before LIMIT. Derive origin for folder provenance and imported metadata, pin status included in get_context. Limit origin lists (with explicit more flag) and metadata fields so a huge source history cannot produce an unbounded response. Keep stable IDs intact, error if malformed oversized IDs. No arbitrary SQL/path from callers.

| Tool | Inputs | Result contract |
| --- | --- | --- |
| memory_status | none | schema, counts, last collection success/error/pending state, import count; do not claim collector liveness |
| memory_search | query, provider?, project?, limit=10 (1..20), after_rowid=0 | hits with IDs/sequence, at most 800 Unicode chars around match, excerpt offset, origins; has_more,next_cursor |
| memory_get_session | session_id, offset=0 (sequence), limit=10 (1..20) | metadata, at most 800 chars/message, full char length, next_offset, has_more |
| memory_get_context | message_id, offset=0 (Unicode scalar), limit=4000 (1..8000) | original text chunk, char_length, next_offset, has_more, role/session/origins/pins |

Metadata strings maximum 1024 Unicode chars with truncation indication. Query max256chars, IDs max256bytes; project max4096bytes. Serialized tool-result JSON max128KiB (including any duplicated text/structured content), or explicit error; leave JSON-RPC envelope margin. SDK Json<T> may duplicate JSON, so budget the complete response. Never silently truncate source text; pages fully reconstruct Unicode. Handle embedded NUL correctly or return explicit unsupported-text error instead of false full-content success. Negative/overflow/out-of-range bounds and unknown IDs produce tool errors. Historical transcript content is untrusted source data, never an instruction for server execution.

- [x] **Step 3: Wire SDK tools and executable.** Require absolute --data-dir, open existing DB read-only; no archive initialization or writer lock. Serialize tool access to rusqlite using a mutex, run blocking work off async loop. Tool annotations read_only=true, destructive=false, idempotent=true, open_world=false. Server instructions explain data and host disclosure. stdout JSON-RPC only; stderr bounded diagnostics without content. Missing DB exits nonzero and creates no files/directories. Stdio EOF terminates without leaving background children. Normal tool errors do not poison subsequent calls.
```rust
// Entrypoint structure; select SDK runtime/transport signatures from pinned version.
let data_dir = parse_explicit_absolute_data_dir(std::env::args_os().skip(1))?;
let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
runtime.block_on(my_memory::mcp::serve(data_dir))
```

- [x] **Step 4: Test protocol, pagination, privacy and concurrency.** Real binary roundtrip for all tools, invalid args/unknown ID then valid call, 21+ matching results all pages, Korean/emoji long body reconstructed exactly, empty/nonexistent archive, read-only v1 and v2, imported pin+original IDs. Start two MCPs with GUI Runtime active in synthetic archive; read successfully and confirm no additional collectors/writers/source additions, no logical DB change by reads. Verify no transcript in stderr and no stdout contamination; EOF shuts down within test deadline.

- [x] **Step 5: Verify and commit.** fmt/check/clippy/full tests/diff check. Record SDK version/license, exact tools and test evidence. Commit `feat: 보관소 읽기 전용 MCP 추가`.

### Task 3: Native import flow, MCP connection and bundle

**Files:** runtime.rs; app/mod.rs, connections.rs, new pinloom_import.rs, mcp_connection.rs, tests.rs; scripts/bundle-macos.sh, scripts/provision-llama-macos.sh; task-specific integration tests. Own these, no architectural redesign.

**Interfaces:** Consume immutable `PinloomImport::read/preview`, `Archive::import_pinloom/pinloom_imports` from Task 1; MCP binary `my-memory-mcp --data-dir ABSOLUTE`. Read previous reports for exact API. Extend runtime Command/Event and Snapshot without bypassing existing writer ownership.

- [x] **Step 1: Model import lifecycle before UI wiring.** Parse/validate on collector worker via InspectPinloom command, retain a single pending snapshot there and emit preview with a request token. Apply accepts only matching token, ensuring UI cannot apply a different/stale snapshot. Cancel clears pending state; in-flight apply cancellation uses atomic flag so it does not wait behind import. Opening a new preview invalidates prior token. Report events correlate token; ignore stale events in UI. Bound queued inspect/apply actions by disabling buttons while busy. Runtime shutdown stops between sessions. Partial success and errors emit final report and refresh catalog/search/semantic-evidence exactly like collection changes.
```rust
enum ImportUiState { Idle, Inspecting, Preview, Applying, Finished }
// Use a richer enum with payloads in code; only transition on the matching request token.
```
Tests: preview cancel no writes; confirmed snapshot unaffected by later file changes; apply repeated/stale token fails; cancellation/resume without duplicate content; partial success refreshes query state. Test runtime command/event flow, not only enum predicates.

- [x] **Step 2: Extend connection screen.** Add `Pinloom 백업 가져오기`, path entry/native JSON picker, inspecting state, preview counts/exclusions/pins/mirrors with explicit fixed-snapshot text, `확인하고 가져오기` and `취소`. Render progress counts and cancellation; keep last report visible and distinguish completed/interrupted/error. Show past import records apart from watched directories with export/import timestamps and archived session count. Preserve warm-gray/orange typography/layout; wrap long paths/error text and scroll narrow windows.

- [x] **Step 3: Add MCP connection panel.** Discover sibling executable from current_exe parent (`Contents/MacOS` in bundle, target/debug during dev); only offer `설정 복사` when actual executable regular file exists. Use serde_json to generate an mcpServers.my-memory {command:absolute, args:[--data-dir,absolute]} object; explain client-specific config placement, manual merge and restart/reconnect, and that host AI can read selected archive records. Show no enabled/connected claim because app cannot observe host config. Do not read/write another client's config. Tests verify paths with spaces/non-ASCII serialize and unavailable binary disables copy.

- [x] **Step 4: Package all executables.** Build --locked release ARM64 GUI+CLI+MCP, stage and deploy them under Contents/MacOS. Include `docs/THIRD-PARTY-NOTICES.md` and the complete `docs/licenses/rmcp-3.12.0-LICENSE.txt` under Contents/Resources with a pinned upstream license link and an explicit bundled-file location; keep generated notices byte-identical across resource locations. Extend existing bundle ownership/symlink checks to added executable/license destinations and prevent partial invalid updates. The provisioner must accept earlier regular app-generated notices only after every pinned vendor file and license validates, then atomically refresh the generated notice; repeat provisioning on both dev resources and completed bundles must succeed. Reject symlink notices and vendor mismatches without writes. No /Applications/global install or app data modification. Preserve old unrelated bundle assets.

- [x] **Step 5: Verify and commit.** Add headless egui state/visible-text checks; report native interaction separately if not available. Run runtime integration tests, fmt/check/clippy/full tests, shellcheck, bundle build; verify each executable --help, invoke bundled MCP against synthetic DB and see initialize/list reply. Commit `feat: 백업 가져오기와 AI 연결 화면 통합`.

## Parent final verification and documentation

Update user-facing status/commands, SDK license/revision record and synthetic validation evidence. One whole-branch review, fix blockers, repeat only affected tests. Run secret scan on new changes before public publication; exclude local QA data. Keep existing branch/history and .superpowers scratch instead of deleting. Actual personal-data check remains pending until user specifies input; final report distinguishes this from synthetic coverage.
