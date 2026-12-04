# My Memory

평소 쓰는 AI CLI의 대화를 내 컴퓨터에 모아 두고, 필요할 때 정리하고 다시 찾는 가벼운 macOS 앱.

**2026-11-30 · 범용 기록 연결과 AI 초기 설정을 추가했다.** Claude Code와 Codex 대화를 독립 보관하고, 원문 검색 또는 로컬 EmbeddingGemma 2로 다시 찾는다. Google 근거 확인은 사용자가 선택한 발췌만 명시적으로 보낼 때 실행한다. [검색 사용법](docs/search.md) · [기록 연결](docs/source-connections.md) · [MCP 조회](docs/import-mcp.md)

2026-11-27에는 합성 자료로 임베딩·재순위화·판단 모델을 별도로 비교했다. 당시 평가와 이번 제품 통합을 구분하며, 기본 원문 검색은 그대로 유지했다. [검색 모델 비교](docs/research/search-evaluation.md)

진행 순서는 기획 → 디자인 → 개발이다. 사용자가 따뜻한 회색·주황색 스타일을 확정한 뒤 개발을 지시했다. Claude Code·Codex 기록의 독립 보관과 네이티브 검색을 기반으로 AI가 소스를 찾아 연결을 준비하고, 같은 보관소를 다시 조회하는 흐름으로 확장한다. [첫 구현 계획](docs/superpowers/plans/2026-11-26-archive-vertical-slice.md) · [범용 연결 계획](docs/superpowers/plans/2026-11-30-generic-onboarding.md)

2026-11-25 대화에서 합의한 방향을 정리했다. My Memory는 사용 중인 AI 도구의 기록을 독립적으로 보관하는 프로젝트다. 원본 기록은 읽기 전용이며 삭제를 보관소에 전파하지 않는다.

## 앱 실행

로컬 번들을 빌드하려면 Apple Silicon, macOS 15 이상, Rust/Cargo, Xcode Command Line Tools가 필요하다. 저장소 루트에서 실행하면 `dist/My Memory.app`이 생성되며 Finder에서도 열 수 있다. 고정 llama.cpp 런타임이 포함되고 모델 가중치는 별도로 준비한다.

```sh
./scripts/bundle-macos.sh
open "dist/My Memory.app"
```

처음 열면 **연결 → AI로 설정하기**에서 사용할 클라이언트와 탐색 범위를 확인한다. **설치 미리보기 → 설정 적용** 후 AI를 재연결하고 **AI 요청 복사**로 설정을 요청한다. AI가 준비한 **연결 요청**을 앱에서 확인하면 수집을 시작한다. AI 없이 **직접 폴더 연결**도 가능하다. [연결 사용법](docs/source-connections.md)

보관 DB의 기본 위치는 `~/Library/Application Support/My Memory`다. 기록은 등록한 폴더에서만 읽는다. 앱에서 수집 상태·오류를 확인하고 소스별로 일시정지·재개할 수 있다. 창을 닫으면 앱과 수집이 함께 종료된다.

현재 기록 형식은 Claude Code의 `projects` JSONL과 Codex의 `sessions`·`archived_sessions` JSONL을 지원한다. 경로 존재와 형식 지원은 구분하며, 모르는 형식은 임의로 가져오지 않는다. 실행 클라이언트와 수집할 제공자는 별개다. [합성 기록 계약](docs/research/fixture-contract.md)

검색은 `⌘F`로 연다. **의미 → 모델 준비 · 약 310 MB → 색인 업데이트** 순서로 준비한 뒤 검색한다. 새 기록의 색인은 직접 업데이트하며, 취소한 작업은 저장된 메시지 다음부터 이어진다. **Google 근거 확인**에서 `.env` 파일을 연결하고 보낼 후보와 모델을 선택할 수 있다. 원문 검색에는 모델이나 API 키가 필요 없다.

개인 기록 없이 살펴보려면 합성 데모를 사용한다. 첫 명령은 새로 만들 때 한 번 실행하고 이후에는 두 번째 명령으로 다시 연다. 이 작업 공간의 `.local/demo`에는 이미 합성 세션 세 개가 준비되어 있다.

```sh
cargo run --locked --bin my-memory-cli -- --data-dir .local/demo demo
cargo run --locked --bin my-memory -- --data-dir .local/demo
```

## 제품의 전체 흐름과 후속 계획

수동 연결과 AI 연결은 같은 소스 검증·보관·검색 구조를 사용한다. 조회 MCP는 읽기 전용이고 설정 MCP는 연결 요청을 준비한다. 아래 흐름 중 세션 정리·주제, 전역 단축키는 후속 개발 범위다.

1. 앱을 설치하고 사용할 AI CLI 연결을 선택한다.
2. 평소 쓰는 AI에게 “내 대화 기록 저장 위치를 찾아 연결해 줘”라고 요청한다.
3. 앱이 확인한 경로에서 기록을 증분 수집한다. 여러 경로와 기존 세션도 지원한다.
4. 필요할 때 **정리하기**를 눌러 원하는 CLI·모델로 세션별 요약과 근거를 만들고, 관련 항목을 주제에 연결한다.
5. 전역 단축키 검색창이나 기존 AI의 MCP 도구에서 원문·세션별 정리·주제별 기록을 찾는다.

수집과 키워드 검색은 AI 없이 동작한다. 정리 전에도 원문을 검색할 수 있다. 정리 결과에는 원문 메시지로 돌아가는 근거가 붙는다.

정리 결과의 형식은 **세션별 요약을 보존하면서 관련 항목을 주제별로 모아 보는 방식**으로 확정했다. 주제 안에서 언제 어떤 대화로 결정·제안·변경이 생겼는지 확인한다. 주제를 열 때마다 지식 문서를 새로 생성하거나 백그라운드에서 위키를 갱신하지 않는다.

## 문서 읽는 순서

| 문서 | 내용 |
| --- | --- |
| [로컬 개발](docs/development.md) | 빌드·실행 방법, 현재 구현 범위와 제약 |
| [검색 사용법](docs/search.md) | 원문·의미 검색, 색인, 모델 준비, 선택적 Google 근거 확인 |
| [기록 연결](docs/source-connections.md) · [MCP 조회](docs/import-mcp.md) | AI 초기 설정, 공통 소스 연결, 읽기 전용 원문 조회 |
| [연결 검증](docs/research/generic-onboarding-validation.md) | 기존 보관소 호환·설정 복구·MCP·번들의 합성 시험 |
| [검색 검증](docs/research/semantic-search-validation.md) | 증분 재개·실제 모델·패키지 검증과 네이티브 화면 검증 한계 |
| [실행 검증](docs/research/archive-validation.md) | 테스트·검색 성능·네이티브 화면의 실행 근거 |
| [검색 모델 비교](docs/research/search-evaluation.md) | 합성 자료의 임베딩·재순위화·판단 결과와 미측정 항목 |
| [기반 결정](docs/research/foundation-decision.md) | 고정 Wake 소스의 격리 검증과 독립 저장소 선택 이유 |
| [기획 인계서](docs/planning-handoff.md) | 기획 당시 확정 사항, 기능별 필요 정보·행동, 후속 검증 |
| [제품 기획](docs/superpowers/specs/2026-11-25-local-conversation-memory-design.md) | 요구사항, 사용자 흐름, MVP, 수용 기준 |
| [사용자 흐름](docs/user-flows.md) | 연결·수집·정리·검색·AI 조회의 행동과 상태, 확정된 주제별 보기 |
| [구조 제안](docs/architecture.md) | 수집·보관·검색·MCP·정리의 책임과 실패 처리 |
| [오픈소스 검토](docs/research/oss-assessment.md) | Wake·AI Session Export·Quorum의 근거와 검증 과제 |
| [결정 기록](docs/decisions.md) | 사용자 확정 방향과 기술 제안 구분 |
| [진행 로드맵](docs/roadmap.md) | 기획 → 디자인 → 개발의 산출물과 전환 조건 |
| [기반 검토 계획](docs/superpowers/plans/2026-11-25-foundation-validation.md) | 기획 중 자료 조사와 디자인 확정 후 기술 검증을 구분한 계획 |

## 개발 원칙

- Rust 기반의 가벼운 macOS 앱을 지향하며 Electron을 사용하지 않는다.
- 오픈소스 활용을 우선한다. Wake를 먼저 검증했고, 원문 독립 보관을 위해 Rust·SQLite 저장소와 제공자별 어댑터를 구현했다.
- 새로 작성할 범위는 독립 보관, AI와 함께하는 설정, 선택 실행 정리 등 실제 차이에 집중한다.
- Claude Code, Codex, Google Antigravity CLI(`agy`), Grok Build CLI가 지원 목표다. 도구·버전별 검증 없이 지원 완료로 표시하지 않는다.
- 원본 제공자 파일은 읽기만 하고 수집한 내용은 앱 저장소에 독립적으로 보관한다.
- 기본 상태에서 상시 요약·임베딩·모델 라우팅을 실행하지 않는다.
- 중단·실패·미수집 상태를 표시한다. 창을 닫아도 계속 수집하는 메뉴 막대 동작은 후속 단계다.
- 실제 대화, DB, 인증 정보, 모델 파일을 Git에 넣지 않는다.

## 이전 기획 인계와 개발 재개

제품 범위·사용 흐름·예외 상태·수용 기준을 [기획 인계서](docs/planning-handoff.md)에 정리한 뒤 중단했다. 이후 사용자의 스타일 확정과 개발 지시(D15·D16)로 재개했다. [기반 결정](docs/research/foundation-decision.md)에는 실제 Wake 격리 검증 결과와 독립 보관소를 선택한 이유를 기록했다.

[기반 검토 계획](docs/superpowers/plans/2026-11-25-foundation-validation.md)은 디자인 확정 이후에 실행할 검증을 기록한 문서다. 실행한 검증과 미확인 항목은 결과 문서에 남겨 두었다. [Wake 격리 실행 검증](docs/research/wake-validation.md)

AI 정리·주제, 전역 단축키, 메뉴 막대 상주, Antigravity CLI·Grok Build 지원 및 서명된 앱 배포는 후속 단계다. [로드맵](docs/roadmap.md)
