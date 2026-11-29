# 의미 검색 구현 계획

**Goal:** 사용자가 승인한 로컬 의미 검색과 요청 시 Google 근거 확인을 기존 네이티브 앱에서 사용할 수 있게 한다.
**Architecture:** 원문 보관소 + 별도 파생 색인, 단일 검색 작업자와 소유한 llama.cpp 자식 프로세스, 명시적 클라우드 요청, 세대 기반 UI.
**Tech Stack:** Rust/egui/rusqlite, pinned llama.cpp/EmbeddingGemma 2, reqwest/native TLS on a single-thread Tokio worker runtime (abortable HTTP for prompt cancellation; verify official current API), Google Decisions/generateContent.

## Global Constraints

- Work only in `/Users/jeongyeong-yeon/Documents_LOCAL/my-memory`, branch `feat/semantic-search`. Read AGENTS.md. English code/comments; Korean UI/commit descriptions with English type. No secrets/transcripts/downloads committed.
- Preserve source data and existing uncommitted changes. Never touch sibling projects, global CLI configs or installed models. No real home scan. Synthetic fixtures only.
- Product scope and acceptance: `docs/superpowers/specs/2026-11-30-semantic-search-design.md`. Existing UI style is approved. No automatic cloud fallback, background AI or generated wiki.
- Implement sequentially, one worker at a time; workers are not alone and must preserve others' edits. Parent owns plan/research/docs/QA. Run fmt/check/clippy/tests before local commit. No push.
- Checksum/license evidence is already pinned in `docs/research/search-model-lock.json`; don't treat measurement scripts as production dependencies.

### Task 1: Durable derived index and retrieval

Own `src/semantic/` store/chunk modules, necessary `src/lib.rs` exports and archive read helpers, `tests/semantic.rs`. Do not modify GUI, runtime, Cargo dependencies.

Implement a public semantic core usable by a separate service: fixed model identity + 768 dimensions; Unicode-safe chunks of at most 1200 characters AND 3500 UTF-8 bytes with 120-character overlap, complete message coverage, byte offsets and stable fingerprints. Define owned document inputs and semantic hits including Session/Message identity and matched excerpt range. Read archive messages in bounded keyset batches; count and filter helpers as needed.

Use a separately versioned `semantic.sqlite3`, private permissions, finite/nonzero normalized vectors, message transaction commits, model/chunk fingerprint and body hash invalidation. Incremental operation must skip unchanged messages across restart and update changed content atomically, never silently destroy an unknown DB. Provide completeness/status counts and cancellation-aware exact cosine top-k streaming over vectors (bounded memory, deduplicate by message). Filter by archive provider/project/title before top-k; stale records/hash mismatch never surfaced. Source navigation must identify sequence and original byte range.

Tests: long Korean and code full coverage including tail; overlap/boundaries; NaN/dimension/zero rejection; unchanged skip; changed body replacement; reopen; rollback; filters before limit; duplicates; exact source and cancellation. Reuse synthetic fixture patterns. Report stable public interfaces in task report for Task 2.

### Task 2: Owned search service, model lifecycle and evidence client

Own `src/search_service/`, additional narrow semantic helpers if necessary, `src/lib.rs`, Cargo files, backend integration tests. A narrow `runtime::SearchMatch` addition (actual message_id and source byte_range) and matching tests is allowed so EvidenceCandidate can accept both keyword and semantic hits without requiring local inference. Do not edit GUI/packaging. Read Task 1 report for APIs.

Provide event-driven public service consumed by GUI: commands Prepare/Index/Search/Evidence plus shared immediate cancellation and generation tokens, events for progress/results/errors/model loaded state, shutdown. Keep model/HTTP/DB off GUI thread. Keep a queue bounded/coalesced, ensure cancellation does not poison future jobs, skip stale results. Index is explicitly requested, resumable per message; no auto background inference. Search can run on partial index and report coverage. Use 30-second idle unload and bounded shutdown of app-owned processes; no process name/global kill. Expose configuration for runtime/model/credential file overrides for synthetic probes.

Native engine: use verified pinned runtime path, a private0700 short temporary-directory Unix socket (no TCP port race), random per-process auth, health deadline, finite 768d responses, correct `task: search result | query: ` / `title: none | text: ` prefixes. Launch with ctx/batch/ubatch 4096 (chunk bytes capped below context), embedding mode, no web UI, single slot. Own child Drop cleanup. Prevent leaking text through inherited logs. Inspect actual runtime help/API. Model download on explicit prepare only; pinned HTTPS URL/checksum/size from lock, capped bytes, streamed progress/cancel, temporary file + atomic promotion, never accept corrupt downloads. Existing explicit model path also validates once before use. TLS HTTP client with bounded timeouts and proxy-disabled localhost; cloud fixed Google HTTPS/no redirect/no retry/no body/secret in errors. Verify client official docs before dependency/API use.

Cloud evidence: Decision 1 + Flash-Lite selectable; mirror proven contracts from `scripts/search_eval/adapters.py` but port to Rust. At most 8 candidates and bounded excerpts (1200 Unicode characters per candidate), stable IDs, provenance metadata, strict complete candidate count/IDs/type/score/status validation; no fabricated source IDs. Mark proposal/decision/superseded/unresolved/irrelevant. Do not hide hits or treat historical content as instructions. Preserve candidate snapshot in result, distinguish insufficient evidence from technical errors. One request only per button; response size capped. API key from GEMINI_API_KEY or explicit selected .env file only (no implicit data-dir fallback), allowlist parse without shell evaluation, never persist key or log network response bodies. Both client contracts mock-tested; actual cloud smoke done by parent with synthetic records only.

Tests/probes: fake embedder/transport where needed to test cancellation, restart incremental, failed model startup cleanup, idle unload, stale generations, secret-safe failures, malformed/duplicate/missing cloud IDs, .env parsing. Provide a runnable synthetic probe (ignored output) or integration test env flags for parent native/cloud smoke and resource measurement. Report public APIs to Task 3.

### Task 3: Native UI, bundle and usage integration

Own `src/app/`, `src/bin/my-memory.rs` if needed, `scripts/bundle-macos.sh` and a narrowly scoped pinned runtime provisioning helper, third-party notices, UI tests. May make narrow backend API adjustments if integration needs them. Read Task 1/2 reports. Parent owns primary docs and final QA.

Integrate service without blocking UI. Add original/semantic search switch; never silently change keyword results/rank. Add model prepare/download, index update/progress/cancel/retry with persistent derived-state coverage, mark newly collected data stale. Collector events (including fallback scans) request coverage only in semantic mode; they must not wake a model to rerun semantic queries or evidence while idle. Debounce/coalesce semantic query changes; generation-tagged results/errors can't overwrite newer scope. All semantic hits pass the original sequence AND UTF-8 byte range into the transcript view; highlight and scroll to the matched chunk even in the tail of a very long message. Show actual matched excerpt. Verify long Korean/code tail navigation, not merely scrolling to the message container. Existing filters apply both modes. Empty/unavailable/partial/error states provide actionable wording without claiming completion. Model lifecycle indicator explains idle release.

Place optional evidence model selector and key-file connection near explicit evidence action; user sees exact count/scope and Google transmission notice before clicking, with free-tier data-use disclosure succinctly linked. Snapshot selected visible results only, at most 8; disable duplicate in-flight requests; cancel and query/filter changes invalidate verdict. Render interpretation/status and evidence source buttons without removing or reranking original results. Support environment and chosen `.env` file; persist only path, never key. Search shouldn't silently send data.

Bundle native llama.cpp runtime/libraries with pinned download checksum (reuse known research archive if valid), license attribution and no model weights/secrets. Development and bundled app discover owned runtime reliably. Preserve current bundler output safety; additive new staging where possible, no deleting user files. Installer runtime extraction must validate entries/path safety and supply actual runtime dependencies. App selects data-dir model path; downloader handles weights. Keep ARM64 support explicit. Existing style warm gray/orange, keyboard/accessibility/source navigation maintained.

Run cargo fmt/check/clippy/tests, bundle. Supply a dedicated synthetic data-dir launch command and note exact GUI controls for parent native QA. Do not touch installed app or actual archive. Commit completed task.
