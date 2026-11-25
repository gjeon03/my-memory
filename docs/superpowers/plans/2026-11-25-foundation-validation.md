# My Memory Foundation Validation Plan

> 2026-11-26: 사용자 디자인 확정·개발 지시로 실행이 승인되었다. [격리 검증 결과](../../research/wake-validation.md)와 [기반 결정](../../research/foundation-decision.md)을 기록했고, [보관·검색 구현 계획](2026-11-26-archive-vertical-slice.md)으로 이어 간다. 미실행 검증은 결과 문서에서 별도로 표시했다.

> **For agentic workers:** Use the available `executing-plans` skill to execute this plan task by task. `subagent-driven-development` is an alternative when delegation is explicitly chosen. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wake를 기반으로 독립적인 로컬 대화 보관 앱을 만들 수 있는지 재현 가능한 근거로 판단하고, 첫 구현의 범위를 고정한다.

**Architecture:** 먼저 원본 탐색·해석·색인·원문 조회·UI·MCP의 경계를 실제 소스에서 확인한다. 합성 기록과 별도 데이터 경로로만 동작을 검증한다. 검증 결과에 따라 포크 또는 코어 재사용을 선택하며, 두 방식이 부적합할 때만 독립 구현을 선택한다.

**Tech Stack:** 조사 대상은 Rust 기반 Wake, Python 기반 AI Session Export, 로컬 TypeScript 프로젝트 Quorum이다. 이 계획은 My Memory에 런타임 의존성을 추가하지 않는다.

**진행 순서:** 기획 → 디자인 → 개발. 현재 단계는 기획이다. 이 문서는 즉시 전체 실행하라는 지시가 아니다.

**현재 작업 경계:** 사용자의 최신 지시에 따라 기획 문서 전달 후 멈춘다. 아래 조사·검증 항목은 후속 계획으로 남기며, 사용자의 새 지시 없이 이 계획을 실행하거나 디자인을 시작하지 않는다.

| 작업 | 진행 시점 |
| --- | --- |
| Task 1·2의 소스 확보·읽기 전용 조사와 조사 문서 작성 | 기획 중 가능 |
| Task 3의 fixture 요구·기대값 문서화 | 기획 중 가능 |
| Task 3의 fixture 생성 코드, Task 4의 빌드·실행·측정 | 사용자 디자인 확인 후 개발 단계 0 |
| Task 5의 최종 기반 결정과 상세 구현 계획 | 디자인 확인과 실행 검증 후 |

기획 조사가 끝나면 사용자에게 기획을 확인받고 디자인 단계로 이동한다. 조사만 끝났다고 바로 fixture 코드·기술 시제품·제품 구현을 시작하지 않는다.

## Global Constraints

- 새 독립 프로젝트, Rust 기반의 가벼운 macOS 앱.
- 기존 AI CLI의 사용 경험을 유지한다. 초기 범위는 CLI 기록이다.
- 대화를 세션 단위로 로컬에 쌓는 것이 가장 우선이다.
- 기본 경로뿐 아니라 기존 앱이 만든 별도 기록 경로도 연결한다.
- 정리하기를 명시적으로 실행하고, 실행할 CLI·모델을 선택한다.
- 오픈소스를 적극 활용한다. 기존 Pinloom 구현은 제약 조건이 아니다.
- 기존 앱·실제 대화·기본 사용자 홈·전역 CLI 설정에 쓰지 않는다.
- 모든 upstream 실행은 합성 소스와 별도 데이터 경로의 격리가 확인된 뒤 수행한다.
- 포크·GPUI·개별 의존성은 아직 기술 채택 전이다. 문서 주장과 실행 결과를 구분한다.
- 기획과 디자인을 사용자가 차례로 확인한 뒤 개발한다. 문서 검토 통과는 단계 전환 승인이 아니다.

---

## 1. 범위와 산출물

이 계획은 기획 중 자료 조사와 [로드맵](../../roadmap.md)의 개발 단계 0 검증을 함께 기록한다. 위 진행 시점에 따라 나누어 실행한다. 나머지 개발 단계의 목표·수용 기준은 로드맵에 있으며, 디자인 확인과 실행 검증이 끝난 뒤 실제 상류 경계에 맞춰 개발 단계 1의 코드 계획을 작성한다.

실행 결과로 만들 파일:

| 경로 | 책임 |
| --- | --- |
| `docs/research/upstream-lock.json` | 원격 URL, 정확한 commit, license 경로, 확인일 |
| `docs/research/wake-source-map.md` | 실제 파일·심벌·데이터 흐름·읽기/쓰기 경계 |
| `docs/research/fixture-contract.md` | 합성 입력별 의미·예상 메시지·기대 결과 |
| `docs/research/wake-validation.md` | 실행 명령·환경·관찰·기능 차이·측정값 |
| `docs/research/foundation-decision.md` | 선택 근거·변경 범위·upstream 유지 전략 |
| `docs/superpowers/plans/2026-11-25-archive-vertical-slice.md` | 채택 구조에 맞춘 단계 1 상세 코드 계획 |

다운로드와 실행 산출물은 Git에서 제외된 `.research/` 아래에 둔다. 실제 사용자 기록을 fixtures로 복사하지 않는다.

## Task 1. 소스 확보와 재사용 조건 고정

**Files:**
- Create: `.research/checkouts/wake/`, `.research/checkouts/ai-session-export/`
- Create: `docs/research/upstream-lock.json`
- Update: `docs/research/oss-assessment.md`

**Consumes:** 공식 저장소 URL과 이번 조사에서 남긴 미확인 항목.

**Produces:** 이후 모든 조사에 사용할 정확한 commit·출처·재사용 조건.

- [ ] **Step 1:** 작업 트리를 확인한다. 이미 존재하는 checkout은 새로 덮어쓰거나 초기화하지 않는다.

```sh
git status --short
mkdir -p .research/checkouts
git clone --depth 1 https://github.com/iAmCorey/Wake.git .research/checkouts/wake
git clone --depth 1 https://github.com/grapeot/ai_session_export.git .research/checkouts/ai-session-export
```

- [ ] **Step 2:** 각 checkout의 commit과 라이선스 파일 후보를 기록한다.

```sh
git -C .research/checkouts/wake rev-parse HEAD
git -C .research/checkouts/ai-session-export rev-parse HEAD
rg --files --hidden .research/checkouts -g '*LICENSE*' -g '*COPYING*' -g '*NOTICE*' -g '!**/.git/**'
```

- [ ] **Step 3:** 각 저장소의 지침·manifest·직접 가져올 코드의 고지를 읽는다. 라이선스가 확인되지 않은 후보는 참고 전용으로 남긴다. 네트워크 실패는 실패 명령과 원인을 기록하고 commit을 추정하지 않는다.
- [ ] **Step 4:** lock 파일에 `name`, `url`, `commit`, `license_files`, `reviewed_at`, `reuse_status`를 기록한다. `reuse_status`는 `candidate`, `reference_only`, `cleared_for_evaluation` 중 하나로 표시하며 제품 채택을 뜻하지 않는다.
- [ ] **Step 5:** 문서의 리비전과 실제 checkout이 같고 개인 경로·비밀이 들어 있지 않은지 확인한 뒤 문서만 커밋한다.

```sh
git diff --check
git add docs/research/upstream-lock.json docs/research/oss-assessment.md
git commit -m "docs: 오픈소스 조사 리비전과 재사용 근거 기록"
```

## Task 2. Wake의 저장·조회·수집 경계 지도

**Files:**
- Read: `.research/checkouts/wake/Cargo.toml`, 해당 manifest가 가리키는 실제 workspace 경로
- Create: `docs/research/wake-source-map.md`

**Consumes:** Task 1의 고정 리비전.

**Produces:** 변경해야 할 파일·심벌, 테스트 진입점, 데이터 경로 override와 격리 여부.

- [ ] **Step 1:** 소스 목록과 Cargo의 실제 target 목록을 얻는다.

```sh
rg --files --hidden .research/checkouts/wake -g '*.rs' -g 'Cargo.toml' -g 'AGENTS.md' -g '!**/.git/**'
cargo metadata --no-deps --format-version 1 --manifest-path .research/checkouts/wake/Cargo.toml
```

- [ ] **Step 2:** 아래 검색으로 함수 후보를 찾고 호출하는 쪽까지 읽는다. 검색 결과만으로 구현 여부를 판단하지 않는다.

```sh
rg -n 'read_to_string|File::open|Connection::open|CREATE TABLE|notify|watcher|canonicalize|home_dir|CODEX_HOME|CLAUDE_CONFIG_DIR|antigravity|grok|wake_get_session' .research/checkouts/wake/crates
```

- [ ] **Step 3:** 소스 등록 → 파일 발견 → 파싱 → 색인 → UI 원문 조회 → MCP 원문 조회의 실제 함수와 경로를 표로 연결한다. 캐시에 본문이 있더라도 원문 파일이 필수인 후속 조회가 있는지 확인한다.
- [ ] **Step 4:** 창 닫기·완전 종료·기존 인스턴스 감지·파일 watcher·주기 작업을 확인한다. 기본 홈으로의 암묵적 fallback, 이전 데이터 마이그레이션, 원격 mirror, export 경로도 조사한다.
- [ ] **Step 5:** fixture 소스·DB·로그·내보내기 경로를 모두 별도로 지정할 수 있는지 판정한다. 하나라도 실제 사용자 경로에 접근하면 full app 실행을 보류하고 해당 경계를 합성 입력으로 호출하는 최소 테스트 진입점을 계획한다.
- [ ] **Step 6:** 수정 없이 활용 / 얇은 확장 / 구조 변경의 세 분류로 파일·심벌 목록을 작성하고 근거를 커밋한다.

```sh
git diff --check
git add docs/research/wake-source-map.md
git commit -m "docs: Wake 수집과 보관 경계 분석"
```

## Task 3. 제공자별 합성 기록 계약

**Files:**
- Create: `docs/research/fixture-contract.md`
- Create during execution only: `.research/fixtures/`, `.research/expected/`
- Read: 고정된 upstream의 어댑터·합성 테스트, Quorum의 근거 검증 테스트

**Consumes:** 각 제공자의 실제 파서가 읽는 구조와 소스 경계.

**Produces:** 개인정보 없이 재현할 입력, 세션·메시지 기대 개수, 오류 기대값.

- [ ] **Step 1:** 각 도구의 upstream 테스트 또는 공식 형식에서 최소 필수 필드를 확인한다. README의 경로 예시를 JSON 스키마로 오인하지 않는다. 실제 세션 파일은 열지 않는다.
- [ ] **Step 2:** 각 제공자에 사용자 2개·AI 2개의 독립 세션을 만들고 본문을 `MEMORY_FIXTURE_{PROVIDER}_{ROLE}_{N}`으로 고정한다. 도구 기록은 별도 fixture에 두어 본문 개수와 섞지 않는다.
- [ ] **Step 3:** 다음 사례를 생성하는 작은 재현 스크립트를 `.research/`에 작성하고 생성한 파일의 예상 출력을 문서화한다.

| 사례 | 기대값 |
| --- | --- |
| 최초 가져오기 | 제공자당 기본 세션 1개·본문 4개 |
| 동일 파일 두 번 읽기 | 본문 4개 유지 |
| 같은 계보를 두 경로에 복사 | 세션 1개·본문 4개·출처 2개 |
| 새로운 사용자·AI 기록 추가 | 본문 6개 |
| 앞뒤 위치가 다른 동일 본문 | 실제 발언 수대로 유지 |
| native ID 충돌 + 다른 내용 | 한쪽 유실 없이 분기·충돌로 보고 |
| 마지막 JSONL 줄을 반만 쓰고 완성 | 완성 전 추가 0개, 완성 후 추가 1개 |
| 파일 교체·축소 | 보관된 본문 유지, 새 세대 재해석 |
| 형식이 다른 Antigravity App·IDE 기록 | CLI 지원 근거로 합산하지 않음 |
| 원본 경로를 옮긴 뒤 조회 | 제품 목표는 본문 유지; upstream 실제 결과는 그대로 기록 |

- [ ] **Step 4:** 기존 테스트명·제공자 형식 버전·필드를 함께 기록한다. 파서만 확인한 경우 ‘실제 CLI 검증’으로 표시하지 않는다.
- [ ] **Step 5:** 문서만 커밋한다. 나중에 제품 테스트로 가져올 합성 fixture는 라이선스와 개인정보 검토 후 별도 경로에서 승인된 형태로 생성한다.

## Task 4. 격리 검증과 자원 측정

**Files:**
- Create: `docs/research/wake-validation.md`
- Create during execution only: `.research/runs/`

**Consumes:** Task 2의 안전한 실행 경로와 Task 3의 입력·기대값.

**Produces:** 재현 명령과 관찰 결과, 실패를 포함한 기능 차이 표.

- [ ] **Step 1:** 기기·OS·CPU·메모리·전원 상태·Rust toolchain을 기록한다. 조사 대상의 데이터·소스 override를 실제 코드에서 확인하고 문서에 정확한 명령을 남긴다. 지원하지 않는 옵션을 만들어 실행하지 않는다.
- [ ] **Step 2:** 테스트 목록과 초기화를 읽은 뒤 개인 홈을 읽지 않는 테스트만 고른다. 먼저 빌드한다.

```sh
cargo test --workspace --no-run --locked --manifest-path .research/checkouts/wake/Cargo.toml
```

- [ ] **Step 3:** 소스 지도에 기록한 격리 entry point로 fixture를 가져오고 Task 3의 기대값과 비교한다. upstream에 없는 독립 보관은 실패로 기록해 필요한 변경을 도출한다. 통과처럼 보이도록 fixture를 축소하지 않는다.
- [ ] **Step 4:** 실제 사용자의 파일 대신 `.research/fixtures/`의 원본 경로를 옮긴 뒤 UI·MCP 조회를 확인한다. source missing 결과와 보관된 본문의 존재를 구분한다.
- [ ] **Step 5:** fixture 작성 도중 수집 프로세스를 강제 종료하고 다시 실행한다. 일부 줄·마지막 완료 트랜잭션·중복·순서 결과를 확인한다. 강제 종료 시험만으로 전원 손실 안전성을 주장하지 않는다.
- [ ] **Step 6:** 앱 창 닫기, MCP 클라이언트 2개 연결, 수집 일시정지, 완전 종료를 각각 시험한다. 상주 프로세스 수·마지막 수집 시각·추가 기록 반영을 기록한다.
- [ ] **Step 7:** [로드맵의 측정 시나리오](../../roadmap.md)에 따라 유휴 5분·10만 메시지 검색·증분 반영을 측정한다. 평균·p95·최대값, 데이터 규모, warm/cold 조건을 함께 남긴다. 기본 상태에서 모델 호출·모델 다운로드가 없는지 확인한다.
- [ ] **Step 8:** 결과를 `passed`, `failed`, `not_run`으로 나누고 `not_run`에는 원인과 다음 재현 조건을 적는다. 앱을 실행하지 못했다면 메모리·배터리 결과를 추정하지 않는다.
- [ ] **Step 9:** 실행한 정확한 명령·리비전·관찰만 문서로 커밋한다.

## Task 5. 구현 기반 결정과 다음 단계 계획

**Files:**
- Create: `docs/research/foundation-decision.md`
- Create: `docs/superpowers/plans/2026-11-25-archive-vertical-slice.md`
- Update: `docs/decisions.md`, `docs/roadmap.md`, `README.md`

**Consumes:** Task 1~4의 검증 결과. 실패·미실행도 의사결정 근거다.

**Produces:** 실제 구현할 최소 범위와 코드·시험 단위의 다음 계획.

- [ ] **Step 1:** 포크·코어 재사용·독립 구현을 필수 요구 충족, 변경 경계, upstream 업데이트, 설치 복잡도, 자원 사용으로 비교한다. 별점 합산보다 통과하지 못한 필수 조건을 먼저 적는다.
- [ ] **Step 2:** 선택안에 대해 추가/수정할 실제 파일 경로·public 함수 경계·저장소 마이그레이션·테스트 경로를 나열한다. upstream 동기화용 remote와 사용자 제품 remote를 구분한다. 원격 생성은 별도 지시 없이는 실행하지 않는다.
- [ ] **Step 3:** 단계 1 상세 계획에 스키마·식별·커서 원자성·본문 조회·키워드 색인·기본 상태 UI를 독립 검증 가능한 작업으로 나눈다. 각 작업에 구체적인 실패 테스트, 명령, 기대 결과와 커밋 단위를 포함한다.
- [ ] **Step 4:** A01~A14의 단계별 담당이 [로드맵](../../roadmap.md)과 일치하는지 확인한다. 원문 → 세션별 정리 → 주제별 연결의 참조를 유지하며, 기존 데이터 삭제 전파나 기본 AI 백그라운드 작업이 들어가지 않았는지 검토한다.
- [ ] **Step 5:** 문서 링크·diff·개인 데이터 포함 여부를 확인하고 기획 변경을 커밋한다. 사용자가 확인한 기획·디자인과 어긋나는 기술 제약이 있으면 해당 내용을 먼저 조정하고, 확정된 디자인에 따라 다음 개발 작업을 진행한다.

## 현재 계획의 완료 기준

- [ ] 각 upstream 근거가 하나의 고정 리비전과 연결된다.
- [ ] 실제 실행한 것과 실행하지 못한 것이 구분된다.
- [ ] 독립 보관·다중 경로·네 CLI·유휴 부하에 대한 판단 근거가 있다.
- [ ] 재사용 범위와 처음 직접 구현할 범위가 구체적이다.
- [ ] 기존 앱·실제 사용자 기록·전역 설정을 변경하지 않았다.
- [ ] 사용자 기획·디자인 확인을 거쳤고, 확정된 디자인에 맞춰 다음 개발 단계는 작은 보관·검색 수직 구현으로 한정했다.
