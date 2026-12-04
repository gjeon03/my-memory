# 로컬 개발과 검증

2026-11-30. Claude Code·Codex 대화의 독립 보관·원문 검색에 로컬 의미 검색과 선택형 Google 근거 확인을 추가했다. [보관 검증](research/archive-validation.md) · [검색 검증](research/semantic-search-validation.md) · [검색 사용법](search.md)

## 프로젝트 경계

- 이번 작업의 저장소 경로는 `~/Documents_LOCAL/my-memory`다.
- 실행은 등록한 기록 폴더만 읽는다. 기본 홈 전체를 스캔하지 않는다.
- 수집은 읽기 전용이며 앱 DB는 원본과 별도다. 연결을 멈추거나 원본이 사라져도 이미 보관한 대화는 남는다.
- 테스트·시연은 `.local/` 또는 임시 디렉터리에서 생성한 합성 데이터만 사용한다.
- `target/`, `dist/`, `.local/`, DB, JSONL, 로그와 조사 checkout은 Git에 포함하지 않는다.

## 실행 명령

로컬 번들 스크립트는 파일 디스크립터를 잠그는 `lockf`를 사용하므로 macOS 15 이상에서 실행한다. 번들 빌드에는 Rust/Cargo와 Xcode Command Line Tools가 필요하다. 실제 앱 실행은 Apple Silicon의 macOS 27.0.1에서 검증했으며 최소 실행 버전은 추가 검증이 필요하다. 아래 명령은 저장소 루트에서 실행한다.

```sh
./scripts/bundle-macos.sh
open "dist/My Memory.app"
```

스크립트는 Apple Silicon의 `aarch64-apple-darwin` 타깃을 명시해 `Cargo.lock` 기준의 `release` 바이너리를 빌드한다. 현재 모델 런타임 번들은 ARM64만 지원한다. 앱 번들 ID는 `local.mymemory.app`이며 버전은 Cargo 패키지에서 가져온다. 로컬 번들은 현재 시스템에서 직접 연다. 공개 배포용 서명·공증·설치·자동 업데이트는 5단계에서 다룬다. 앱을 종료한 상태에서 번들을 갱신한다.

별도 보관소를 지정해 번들을 직접 실행할 수도 있다. 인자를 주지 않으면 `~/Library/Application Support/My Memory`를 사용한다.

```sh
"dist/My Memory.app/Contents/MacOS/my-memory" --data-dir .local/demo
```

개발 바이너리는 다음과 같이 실행한다.

```sh
cargo run --locked --bin my-memory -- --data-dir .local/demo
```

Cargo 개발 실행에서 의미 검색을 사용하려면 고정 런타임을 한 번 준비한다. 기존 연구 다운로드가 유효하면 재사용하고, 없으면 공식 릴리스에서 받은 아카이브의 SHA-256을 검증한다.

```sh
./scripts/provision-llama-macos.sh
```

기본 설치 위치는 `target/Resources/llama-b12774`다. 번들 스크립트도 같은 검증 절차로 런타임과 dylib·고지를 `Contents/Resources/llama-b12774`에 포함한다. 모델 가중치·키·대화 DB는 번들에 포함하지 않는다. 가중치는 앱의 **모델 준비**에서 보관소 아래에 내려받는다. 앱 실행에는 Python이나 별도 Ollama가 필요 없다. 개발용 경로 오버라이드는 [검색 사용법](search.md#개발-실행-설정)을 따른다.

이 작업 공간의 `.local/demo`에는 합성 세션 3개가 준비되어 있다. 새 checkout에서 시연 데이터를 만들 때에만 아래 명령을 먼저 실행한다. 목적지가 비어 있지 않으면 덮어쓰지 않고 중단한다.

```sh
cargo run --locked --bin my-memory-cli -- --data-dir .local/demo demo
```

명시적으로 지정한 테스트 경로를 CLI에서 연결하고 수집할 수도 있다. 앱이 같은 보관소에서 실행 중이면 CLI의 쓰기 명령은 중복 수집을 방지하기 위해 거부된다.

```sh
cargo run --locked --bin my-memory-cli -- --data-dir .local/manual add-source --provider claude /absolute/path/to/test-records
cargo run --locked --bin my-memory-cli -- --data-dir .local/manual collect
cargo run --locked --bin my-memory-cli -- --data-dir .local/manual search 인증
```

CLI 명령은 `demo`, `add-source --provider claude|codex PATH`, `collect`, `sessions`, `search TEXT`를 제공하며 모든 명령에 `--data-dir PATH`가 필요하다. 개발용 `add-source`는 제공자와 경로를 명시적으로 등록하며 실제 파일 형식은 수집 시 검증한다. 앱의 직접 연결과 AI 설정 도구가 사용하는 사전 탐색·표본 검증과 구분한다. 여러 단어를 단일 검색 인자로 전달하려면 `search "SQLite 마이그레이션"`처럼 인용한다. CLI 실행 파일은 앱 번들의 `Contents/MacOS/my-memory-cli`에 포함되며 `cargo build --locked --bin my-memory-cli`로 별도 빌드할 수도 있다.

`sessions`와 `search`는 기존 보관소를 읽기 전용으로 연다. 경로를 잘못 입력하면 오류를 반환하며 새 폴더나 DB를 만들지 않는다. 조회 오류는 앱에서도 빈 검색 결과와 구분해 표시하고 해당 화면에서 다시 시도할 수 있다.

- **Claude Code**는 등록한 `projects` 트리 또는 더 구체적인 하위 폴더에서 `sessionId`와 `message.content`를 포함한 사용자·AI JSONL 행을 읽는다.
- **Codex**는 등록한 `sessions` 트리 또는 하위 폴더에서 `session_meta`와 `response_item`·`event_msg` 대화 행을 읽는다. `id`·`timestamp` 헤더로 시작하는 일부 이전 JSONL도 처리한다.
- 가리키는 실제 폴더를 **연결 → 기록 폴더 추가**에서 지정하고 확인한다. 앱은 등록하지 않은 기본 경로를 찾거나 자동으로 추가하지 않는다. [합성 기록 계약](research/fixture-contract.md)

## 개발 검증

```sh
cargo fmt --all --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
cargo build --release --locked --bins
sh -n scripts/bundle-macos.sh scripts/provision-llama-macos.sh
shellcheck scripts/bundle-macos.sh scripts/provision-llama-macos.sh
git diff --check
```

실제 대화를 테스트 fixture로 복사하지 않는다. 변형·삭제 시험은 테스트가 만든 임시 파일만 대상으로 한다. 보관 대상은 디스크에 기록된 사용자·AI 텍스트다. 알려진 이미지·도구·내부 상태 블록은 건너뛰고, 해석할 수 없는 레코드나 손상된 완전한 줄은 수집 오류로 표시한다. 마지막 줄의 JSON이 완전하면 줄바꿈이 없어도 보관하며, 쓰다 만 JSON은 다음 수집까지 보류한다.

일반 테스트는 다운로드·Google 호출 없이 실행한다. `tests/search_service.rs`의 세 스모크 테스트는 명시적 환경변수가 필요하며 합성 기록만 사용한다. 실행한 조건과 결과는 [검색 검증](research/semantic-search-validation.md)에 기록했다.

## 개발 단계 구분

범용 기록 소스 연결과 읽기 전용 MCP가 같은 보관소를 사용한다. 앱의 AI 초기 설정은 Claude JSON 또는 Codex TOML 설정을 미리 보고 적용하며, 조회용 MCP와 제한된 탐색용 MCP 및 스킬을 준비한다. 실제 호스트 재연결은 사용자가 수행한다. [연결 사용법](source-connections.md)과 [조회 도구](import-mcp.md)에 현재 계약을 기록한다. 이전 전용 가져오기 writer는 제거하고 저장된 v1/v2 원문·핀·출처의 조회 호환성을 유지한다. MCP는 앱이 닫힌 뒤에도 저장된 원문을 조회할 수 있지만 수집기를 실행하지 않는다. 앱·CLI·MCP 실행 파일이 같은 버전의 보관소를 사용하도록 번들을 함께 갱신한다. 번들 스크립트는 Xcode Command Line Tools의 `cc`로 임시 원자 교체 도구를 만들며, 앱 실행에 별도 C 도구나 Python은 필요 없다.

보관·원문 검색은 AI 모델 호출 없이 작동한다. 의미 검색·색인은 로컬 모델을, 근거 확인은 선택한 Google 모델을 사용한다. 수집 이벤트는 모델을 자동 실행하지 않는다. 창을 닫거나 `⌘Q`를 누르면 앱·수집 스레드와 앱 소유 모델이 종료된다. 세션 요약·주제 연결·전역 단축키·메뉴 막대 상주·추가 CLI·업데이트 배포는 후속 단계다.

수집 일시정지나 종료 요청 시 이미 시작한 파일의 저장을 마친 다음 멈춘다. 나머지 폴더 전체를 끝낼 때까지 기다리지 않으며, 부분 완료 상태를 전체 수집 성공으로 표시하지 않는다. 재개하면 보관된 발언은 중복하지 않고 남은 파일을 확인한다.

시안의 빈 자리에는 실제 상태를 표시한다. 데모 데이터는 명시적인 데모 명령으로만 생성하며 일반 실행에서 자동으로 샘플을 채우지 않는다.

## 오픈소스 의존성

버전과 라이선스는 Apple Silicon 빌드의 `Cargo.lock` 및 로컬 패키지 선언에서 확인했다. 전체 잠금 버전은 [Cargo.lock](../Cargo.lock)에서 확인할 수 있다.

| 의존성 | 사용 범위 | 라이선스 |
| --- | --- | --- |
| `eframe`·`egui`·`egui_glow` 0.37.0 | 네이티브 UI와 OpenGL 렌더링 | MIT OR Apache-2.0 |
| `winit` 0.30.13, `accesskit` 0.25.2 | 네이티브 창 이벤트와 접근성 | Apache-2.0, MIT OR Apache-2.0 |
| `epaint_default_fonts` 0.37.0 | egui 기본 글꼴 및 아이콘 | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 |
| `notify` 7.0.0, `rfd` 0.17.2 | 파일 변경 알림과 네이티브 대화상자 | CC0-1.0, MIT |
| `rusqlite` 0.41.1, `libsqlite3-sys` 0.39.1 | SQLite 바인딩 및 빌드 | MIT |
| SQLite 3.54.1 | `libsqlite3-sys`에 포함된 원문 DB·검색 엔진 | Public Domain |
| `rustix` 1.1.6 | 읽기 전용 경로 순회와 파일 잠금 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `anyhow` 1.0.105, `serde` 1.0.229, `serde_json` 1.0.154, `sha2` 0.10.9 | 오류, 레코드 직렬화, 해시 | MIT OR Apache-2.0 |
| `tempfile` 3.27.0, `getrandom` 0.4.3 | 임시 모델·소켓 경로, 실행별 인증값 | MIT OR Apache-2.0 |
| `reqwest` 0.13.5, `native-tls` 0.2.18 | 고정 HTTPS 다운로드와 명시적 Google 요청 | MIT OR Apache-2.0 |
| `tokio` 1.54.1, `hyper` 1.13.0, `hyper-util` 0.1.21, `http-body-util` 0.1.5 | 검색 작업자와 PID 검증된 Unix 소켓 HTTP 연결 | MIT |
| `toml_edit` 0.25.18, `toml_writer` 1.2.0 | Codex 설정의 주석 보존 편집·직렬화 | MIT OR Apache-2.0 (MIT 고지 포함) |
| `rmcp` 3.12.0 | 공식 Rust SDK 기반 조회·설정용 stdio MCP | Apache-2.0, 상류 고지의 MIT 잔존 기여 조건 포함 |
| llama.cpp b12774 | 별도 자식 프로세스의 로컬 추론 | MIT |
| EmbeddingGemma 2 Q8 GGUF | 요청 시 별도 다운로드하는 로컬 임베딩 | Apache-2.0 |

번들 모델 런타임의 고정 리비전·체크섬·라이선스는 [제3자 고지](THIRD-PARTY-NOTICES.md)에 기록했다.

기본 글꼴 패키지는 Hack, Ubuntu, Noto Emoji 및 아이콘의 글꼴별 고지를 패키지 `fonts/`에 함께 제공한다. 한글 표시에는 macOS 시스템 글꼴도 사용한다. 공개 배포용 전체 전이 의존성 및 글꼴 고지 검토는 5단계에 남아 있다. Wake는 연구 대상으로 고정 리비전을 검증했다. [Wake 라이선스 근거와 리비전](research/upstream-lock.json)
