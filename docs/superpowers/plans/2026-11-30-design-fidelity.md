# My Memory design fidelity implementation plan

> **For agentic workers:** Use subagent-driven-development to implement and review this cohesive UI task.

**Goal:** Match the user-provided `docs/design/mockups.html` and screen references in the existing native Rust app.

**Architecture:** Retain egui and the existing archive/runtime/bootstrap/search flows. Share exact design tokens, embedded IBM Plex font families, and compact controls across the shell and existing screens. This is a presentation change, not a new data layer or an organization engine.

**Tech Stack:** Rust, eframe/egui 0.37, existing SQLite runtime, embedded OFL fonts.

## Global Constraints

- User-provided `docs/design/` and `docs/design-reference.md` are read-only references; preserve all existing user edits.
- Keep this work on the existing `feat/import-mcp` branch. No GitHub access or push; no real transcripts, global client configuration, installed applications, or provider data modifications.
- No fake data or working-looking controls for unimplemented organization, topics, menu-bar, or global-shortcut features. Cmd+F is the actual in-app shortcut.
- Preserve source revalidation, explicit configuration confirmation, copy/search/navigation semantics, generation checks, independent archive storage, and keyboard accessibility.
- Exact colors, typography scale and control dimensions come from mockups.html. Normal text is IBM Plex Sans KR 400; medium/semibold must use actual font faces. Paths/shortcuts use IBM Plex Mono. No runtime font download.
- Test with synthetic fixtures and dedicated data directories. Build/check/test offline.

### Task 1: Faithful native shell and supported screens

**Ownership / files:** `src/app/theme.rs`, `src/app/mod.rs`, `src/app/records.rs`, `src/app/search.rs`, `src/app/connections.rs`, `src/app/setup.rs`, `src/app/mcp_connection.rs`, `src/app/semantic_search.rs`, `src/app/evidence.rs`, `src/app/tests.rs`, `src/bin/my-memory.rs`. A small `src/app/shell.rs` or `src/app/empty.rs` is allowed if needed to isolate presentation code. Root prepares `resources/fonts/` independently; do not overwrite those files. No backend APIs, storage schema, network features or Cargo dependencies.

**Interfaces:** Preserve `MemoryApp` async state and archive runtime methods. Theme continues to supply `install`, `frame`, `small`, `title`, `primary`, `provider`, `date`, `role`, `shortened`; add small shared helpers for medium/semibold text, section captions, full-width navigation, badges, and cards as useful.

- [x] Read `docs/design/mockups.html`, view `screens/Main.png` and `screens/Connections.png`, inspect current UI entry points and existing interaction tests. Match the provided design rather than inventing another style.
- [x] Register embedded regular/medium/semibold Sans KR and regular/medium Mono via `FontDefinitions`; keep default fallback families for unsupported symbols. Use egui text formats with explicit 1.5 line height where paragraphs need it. Colors: ink #1F1C1A, muted #66605A, secondary #524C47, canvas #F6F5F3, sidebar #EFEDEA, divider #E3E0DC, button border #D8D4CF, orange #C8470B, selected peach #FDEBDD, match #FBD3B4, blue #2F5F9E, green #1F7A4D, red #B3261E. Sizes 20/16/14/13/12/11. Controls 28 or 32–36 high, corner radii 6/8.
- [x] Rebuild the shell: initial viewport 1360×860, 52px toolbar, search up to 460px, fixed compact status, 224px sidebar with full-width 32px main navigation (neutral #E2DED9 selected), 30px tool/project rows, small section labels and bottom status card. Retain compact navigation below 940px and ensure 640px wide app remains usable.
- [x] Records: 302px session list, compact 13px semibold titles, 12px metadata, 3px left selected bar; warm-canvas (#F6F5F3) readable transcript with 16px title, 14px body, 11px speaker/time, generous 24px content margins and 20px message spacing. Keep exact raw text, code blocks, highlighted spans, target jump, selection, pagination, copy actions. A 260px right metadata pane titled 세션 정보 is truthful until organization exists; never imitate a working summary pane.
- [x] Empty archive: remove the redundant empty list pane only when catalog loaded, no catalog error and truly no sessions; show centered compact onboarding, real AI setup and manual connection actions. Do not hide errors, connected-but-empty status, filtered-empty feedback or filters. Read existing setup behavior to route actions without automatically modifying settings.
- [x] Search: same restrained panel/header/cards typography. Keep keyword/semantic modes, evidence consent, local model setup, results, keyboard navigation and exact-message open behavior; use progressive disclosure only for genuinely secondary details, not errors or required confirmation.
- [x] Connections: canvas background, 32px section margins at desktop, white bordered 8px cards/table-like rows with 28px actions, mono12 paths, truthful supported CLI/status information. Align CLI headers and row cells with shared left-aligned columns. Keep source rows compact (path and metadata, status/actions on the right), with full paths and collection details accessible without hiding errors. Arrange existing AI setup, paths, pending requests and manual fallback coherently. Preserve every current safety/confirmation/error state, do not simplify logic away. Use collapsible advanced details where appropriate.
- [x] Add/adjust meaningful headless UI tests for empty onboarding actions, full-width nav clicks, compact controls and actual filtering/search/source reapproval. Existing tests must continue to verify archive outcomes, not merely label presence. Do not write palette-only tests mirroring implementation.
- [x] Run `cargo fmt --check`, `cargo check --offline`, `cargo clippy --offline --all-targets -- -D warnings`, and `cargo test --offline`. Repair relevant regressions before committing. Do not rerun the whole suite after unchanged documentation.
- [x] Commit only owned UI/test files with concise Korean `type:` message; no user design assets, secrets, fixtures or coauthor. Write report with exact tests and any visual uncertainties. Root performs native capture and bundle QA, then sends concrete visual defects back for correction.

## Validation and finish (controller)

- [x] Launch an owned QA app instance with dedicated synthetic archive, never the default data directory.
- [x] Compare actual 1360×860 rendered empty/records/connections/search screens against local references; also inspect 640px layout. Use CUA for native interaction; if it cannot capture the app, document that limitation and inspect a genuine egui renderer output instead of claiming native verification.
- [x] Perform task review plus final integration review; fix concrete defects and rerun covering checks only.
- [x] Build local macOS bundle using `CARGO_NET_OFFLINE=true ./scripts/bundle-macos.sh`; preserve current icon and licenses, include font licenses. Confirm local result path; no push or installed-app replacement.

## Outcome

Implemented in `2e4da2f`, with two review findings corrected in `5cb0bff`. Task and final integration reviews passed. The initial full suite passed 102 tests (3 opt-in cases ignored); after the corrective change, all 17 GUI tests and fmt/check/clippy passed. Actual native egui GL outputs were checked at 1360×860 and 640×860. See [validation evidence](../../research/design-fidelity-validation.md). The branch remains local, with the app rebuilt at `dist/My Memory.app`.
