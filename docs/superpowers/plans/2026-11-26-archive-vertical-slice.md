# My Memory Native Archive Implementation Plan

> **For agentic workers:** Use `subagent-driven-development` for implementation and focused review. User authorized development on 2026-11-26 after finalizing the style. Earlier planning-only stops are superseded.

> The local archive and search app is available. Development commands and observed checks are recorded in [Local development](../../development.md) and [Archive validation](../../research/archive-validation.md).

**Goal:** A runnable Rust macOS app that imports Claude Code and Codex conversations from explicitly selected folders, retains them independently, and supports searchable original conversations using the approved warm-gray/orange design.

**Architecture:** A lossless application-owned SQLite archive, bounded read-only provider adapters, and a single event-driven collector. UI and command-line queries read the archive rather than provider files. Evaluate Wake first; the pinned source investigation and isolated probe decide parser reuse, with no silent truncation accepted.

**Tech Stack:** Rust 2024, SQLite via bundled rusqlite, serde/serde_json, sha2, rustix, notify, eframe/egui 0.37, rfd. Native renderer, no WebView/Electron. This implements roadmap stages 0–1; organization, topics, MCP installation, global hotkey/tray, additional providers and distribution remain explicitly later stages.

## Global Constraints

- Independent `my-memory` repository and data directory; do not modify Pinloom, Quorum, Runwick, real CLI configuration or source records.
- Never scan the user's home by default. Only registered folders, with symlink traversal disabled. Tests and demonstrations use generated synthetic data and explicit data directories.
- No model invocation, embedding, model download, network service or terminal in this slice.
- All stored original text must remain readable after source deletion; imports never delete existing archived messages.
- Preserve long Unicode text. Invalid complete JSON records and unsupported formats must be visible failures, not silent success. Incomplete trailing JSONL is pending.
- Records and source checkpoints commit atomically. Reimport and duplicate copies do not multiply messages. Conflicting copies must remain separate and visible.
- Use the finalized style in `docs/design-reference.md`; do not fill unavailable features with fake generated results.
- Branch `feat/native-memory`, in this already independent project checkout. No remote or deployment. Keep changes reviewable and do not delete user changes.
- Verify `cargo check`, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` and native visual smoke checks. No claim of full product completion.

## Task 1: Durable archive, read-only adapters, queries and synthetic fixture CLI

**Ownership:** `Cargo.toml`, `Cargo.lock`, `src/{lib,model,archive,adapters,ingest,query,cli}.rs` (focused submodules permitted), `src/bin/my-memory-cli.rs`, `tests/archive.rs`, `tests/support/**`. Root manages planning/research documents. No GUI files in this task.

**Public boundary:** use owned, serializable structs and `anyhow::Result`. Archive paths are explicitly passed. UI must never invoke provider scanners itself.

```rust
pub enum Provider { Claude, Codex }
pub struct Archive { /* private SQLite connection */ }
impl Archive {
    pub fn open(data_dir: &std::path::Path) -> anyhow::Result<Self>;
    pub fn add_source(&mut self, provider: Provider, path: &std::path::Path) -> anyhow::Result<i64>;
    pub fn set_source_enabled(&mut self, id: i64, enabled: bool) -> anyhow::Result<()>;
    pub fn sources(&self) -> anyhow::Result<Vec<Source>>;
    pub fn sessions(&self, filter: &SessionFilter) -> anyhow::Result<Vec<Session>>;
    pub fn messages(&self, session_id: &str, offset: usize, limit: usize) -> anyhow::Result<Vec<Message>>;
    pub fn search(&self, query: &str, filter: &SessionFilter, limit: usize) -> anyhow::Result<Vec<SearchHit>>;
    pub fn collect(&mut self, source_id: i64, force: bool) -> anyhow::Result<CollectionReport>;
}
```

The implementer must publish exact field definitions in its report before the UI task. Session has stable `id`, provider/native id, title/project, dates where known, count and conflict indication. Message has stable id/session/sequence/role/body/time/model. Source exposes path/provider/enabled/last-success/error/count. SearchHit points to exact message. Unknown dates remain absent. Filters support provider, project and text title where useful; no invented organization flags.

- [x] Add a library crate and separate CLI binary; no implicit startup import. Select compatible dependency versions and commit Cargo.lock.
- [x] Read pinned Wake source contracts for Claude and Codex. Implement source-isolated lossless parsers if the foundation gate rejects core reuse. Keep original text intact; skip tools/system metadata without presenting them as user messages. Support canonical Codex response_item messages and explicitly documented legacy fallback without duplicating mirrored event_msg text. Unknown structural types should be counted/reported when they may contain unsupported conversation text.
- [x] Use SQLite WAL, foreign keys, busy timeout, durable transactions and schema version checks. Reject a future schema rather than rewriting it.
- [x] Import registered JSONL trees only, bounded files/line sizes with explicit errors. Persist only fully parsed snapshots, complete prefix bytes and file generation metadata together with messages. Ignore a trailing incomplete record until it is complete. Report malformed complete records without skipping ahead and claiming success.
- [x] Dedupe provider/native session and matching content across source copies. Preserve repeated identical messages at different positions. Prefix extension updates the same archive; truncation does not remove archived history; non-prefix conflicting versions create a separate branch. Store per-file provenance and source checkpoint in the same transaction.
- [x] Reconcile file events using device, inode, size, mtime and ctime to skip unchanged files. Explicit rescans force parsing. Read each changed file once into a stable bounded snapshot and detect concurrent modification before advancing the checkpoint. Record complete JSONL snapshot parsing and its measured cost. No original files are modified.
- [x] Query archived messages with bound SQL. Use FTS trigram for longer keyword queries if available, literal substring fallback for short Korean/code queries. Search errors must not appear as empty results.
- [x] Supply explicit CLI commands `--data-dir PATH demo`, `add-source --provider claude|codex PATH`, `collect`, `sessions`, `search TEXT`; document exact supported syntax. `demo` refuses nonempty destination and generates synthetic source files under that directory only. Never change HOME/CODEX_HOME.
- [x] Tests must cover new/repeated import, duplicate paths/copies, later append, same-size replacement, truncation, conflicting same id, malformed complete line, incomplete final line, long Korean body >32KiB, source deletion after import and archive reopen, source disable, provider separation, duplicate mirrored Codex events, repeated same-message text, Korean 1/2-character and code identifier searches, rollback on failure, unknown schema. Generate fixture JSONL during tests; no private files checked in.

Concrete assertions to include (adapt names to the actual fixture helper):

```rust
assert_eq!(archive.messages(&session.id, 0, 100)?.len(), 4);
assert_eq!(archive.search("인증", &SessionFilter::default(), 20)?.len(), 1);
assert_eq!(after_reimport, before_reimport);
assert_eq!(after_source_removal, before_source_removal);
assert_eq!(archived_long_body, synthetic_long_body);
```

Run focused tests during development, then `cargo fmt --check`, `cargo check --all-targets`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. Save commands, output, ownership and exact APIs to the report. No commit without root coordination.

## Task 2: Native desktop archive and event-driven collector

**Ownership:** `src/bin/my-memory.rs`, `src/app/**`, `src/runtime.rs`, `tests/runtime.rs`, GUI dependencies in Cargo.toml/Cargo.lock only after Task 1 completes. Depends on Task 1 APIs.

**Consumes:** `Archive`, owned model/query results, explicit data directory.
**Produces:** runnable native binary with safe source registration and archive search; one background collector and a UI notification channel.

- [x] Build eframe application with warm-gray background, white reading panes, orange selection/action, blue information and red errors. Use system font fallback for Korean. Keep readable body typography and adjustable panels; at narrow width hide the auxiliary panel before squeezing the transcript. Native UI is not a fake web preview.
- [x] Start with a real empty state. Source selection: provider picker and direct folder chooser/path input, confirmation of folder before registration, background import, source counts/status/errors, pause/resume and re-scan. Do not auto-enable discovered standard paths. Placeholder paths must never be treated as real sources.
- [x] Session list and full text reader with pagination, provider/project filters, copy message/reference, keyword search and exact-hit navigation. Maintain query/selection when returning from results. Long code should wrap or scroll within its block, not the whole app. Do not show invented sessions, summaries or topic data in normal startup.
- [x] Show stage1 scope unobtrusively: organization/topic actions are unavailable with an explicit label; no action suggests an LLM is running. Keep UI useful for collection and retrieval immediately.
- [x] A background thread owns archive writes; UI uses immutable snapshots. Search and transcript queries also run off the UI thread with a separate read connection and query-generation IDs so a stale response cannot replace a newer query. Commands and filesystem events wake the collector. Debounce/coalesce notify bursts; reconcile on startup/manual refresh and a low-frequency fallback for lost events. No perpetual repaint/one-second directory polling. UI receives completed work/errors via a channel and calls request_repaint on events.
- [x] Prevent duplicate GUI collectors for the same data dir using an owned process lock. CLI import must not race a running collector. Pause stops new collection but preserves queries; resume catches up. Full exit stops/joins worker. In this slice closing window fully exits; state that explicitly because menu bar lifecycle belongs to stage5.
- [x] Runtime tests use temporary sources and synthetic data: initial import, watcher append (bounded wait), pause then append then resume, inaccessible/missing source, shutdown, second-owner rejection, manual reconcile after missed event. No real source probing.
- [x] Run check/fmt/clippy/tests. Package/run isolated demo for visual QA at wide and small window sizes; confirm Korean text, list/detail selection, search, source state and closure. Save screenshots only in ignored .research/ and report exact paths.

```sh
cargo run --bin my-memory-cli -- --data-dir .local/demo demo
cargo run --bin my-memory -- --data-dir .local/demo
```

## Task 3: Packaging, evidence and handoff

**Ownership:** `scripts/bundle-macos.sh`, `docs/development.md`, `docs/research/archive-validation.md`, README, roadmap/status documents. May fix integration issues only through the responsible implementer review loop.

- [x] Bundle a local unsigned `dist/My Memory.app` with unique `local.mymemory.app` identity and the native binary. No /Applications installation, login item, signing/notarization, auto-update, or network publish.
- [x] Record Rust/macOS versions, exact build/test commands, source fixture contracts, runtime process/idle sampling and archive search benchmark. Performance values are observations with sample size/duration, not battery promises. Use 100k synthetic messages for search where feasible; specify shortened validation when a 5-minute idle run is not done.
- [x] Update README with runnable commands, data directory, CLI source formats, stage1 scope and later features. Preserve original planning history but supersede stale current-phase/stop instructions.
- [x] Review the entire branch for archive safety and source isolation; fix material findings, re-run covering tests, then final typecheck/lint/test package. Do not modify real user data to prove a test.
- [x] Commit verified changes locally with Korean descriptions and English type; no Co-Authored-By/no --no-verify. No remote push. Hand off actual launch path and clearly separate implemented functionality from later stages.

Final code: `df42045`; 24 tests pass and the six whole-branch findings passed scoped re-review. The local arm64 bundle was rebuilt from that code. Native visual checks and earlier performance observations retain their measured revision in the validation report.

## Success boundary

This increment is complete when the user can launch the native app, explicitly connect two supported CLI record roots, read/search independent archived conversations, observe collection/error/pause states, and restart without duplicates. The full A01–A14 product is not declared complete; unimplemented later phases remain on the roadmap.
