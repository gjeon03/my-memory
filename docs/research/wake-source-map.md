# Wake 소스 경계

[고정 리비전](upstream-lock.json)의 Wake 0.10.4를 읽었다. 파일과 줄은 해당 리비전 기준이다.

| 경계 | 상류 경로 | 확인한 동작 |
| --- | --- | --- |
| 연결 구성 | `crates/wake-core/src/adapters/mod.rs:403,444,454,514` | 기본 어댑터 묶음과 저장된 경로 override를 조합한다. 각 어댑터가 루트를 해석한다. |
| Claude Code 탐색·파싱 | `crates/wake-core/src/adapters/claude.rs:269,453,624,1076,1105,1114,1292` | 기본 인스턴스는 Desktop 인덱스도 구성한다. `with_custom_root`는 선택한 projects 트리에 국한하며 분기 해석·하위 세션 처리는 파일과 형제 기록에 의존한다. |
| Codex 탐색·파싱 | `crates/wake-core/src/adapters/codex.rs:34,565,643,682,1205,1371,1381,1476` | 기본 생성자는 상속된 `CODEX_HOME` 후보를 먼저 확인한다. 커스텀 루트는 경로 형태에 따라 활성·보관 세션을 열고, `spawn_agent` 조회는 해당 루트에 대응하는 상태 DB를 참조한다. |
| 텍스트 제한 | `crates/wake-core/src/models.rs:785`, `adapters/parse_utils.rs:1390`, `adapters/claude.rs:594,820`, `adapters/codex.rs:1018` | 전사 메시지 생성부터 UTF-8 경계의 32 KiB까지 잘라 표시를 붙인다. 색인과 상세에 들어가는 메시지 값에 같은 제한이 적용된다. |
| 색인 | `crates/wake-core/src/scanner.rs:475,615,640,657`, `db.rs:66,76,877,3708` | 파일 참조를 열거하고 메타데이터와 파생 메시지를 SQLite/FTS에 기록한다. 성공적으로 열거한 범위에서 더 이상 보이지 않는 경로의 세션은 제거한다. 저장 단위에는 JSONL 바이트 커서가 없다. |
| 파일 감시 | `crates/wake-core/src/watcher.rs:281,304`, `scanner.rs:1237,1284` | 감시 루트에 재귀 구독하고 변한 파일 참조를 다시 파싱한다. |
| UI·MCP 본문 | `crates/wake/src/workbench.rs:1999,2012`, `crates/wake-core/src/mcp/tools.rs:53,77,1252` | UI는 파일 참조로부터 전사를 재파싱한다. MCP도 저장된 세션으로 어댑터를 찾고 원본 수정 정보에 따른 메모리 캐시 또는 재파싱을 사용한다. SQLite 메시지 행 자체가 조회의 독립 원본 역할을 하지 않는다. |
| 앱 수명 | `crates/wake/src/main.rs:104,380,383`, `main_window.rs:194,216`, `workbench.rs:3057,3156` | macOS 창 닫기는 일반 창 닫기 경로로 들어가며 명시적 종료는 앱 종료를 요청한다. Workbench가 watcher를 구성하고 60초 타이머도 둔다. 창을 닫은 뒤 실제 프로세스·감시 지속 여부는 미실행이다. |
| 경로 기본값·외부 작업 | `crates/wake-core/src/adapters/mod.rs:341,385`, `db.rs:3999`, `remote.rs:394,426,446`, `crates/wake/src/workbench.rs:9469` | `WAKE_HOME`은 여러 어댑터에 적용되며 DB 기본값은 플랫폼 데이터 디렉터리와 이전 Vibex DB 복사 경로를 사용한다. UI 내보내기는 설정 경로 이후 다운로드 폴더·홈을 후보로 삼는다. 원격 동기화는 SSH/rsync 기반 캐시이며 원격에서 사라진 항목을 캐시에서 제거한다. 전체 앱, 이전 데이터 마이그레이션, 원격 작업과 내보내기는 실행하지 않았다. |

## 다른 CLI의 구분

- Antigravity의 `antigravity.rs:14–25,70,706,734`는 `agy` CLI, App, IDE의 서로 다른 `brain` 디렉터리를 다룬다. `conversation_summaries.db`는 제목·시간·프로젝트 등 메타데이터를 담으며, 본문 해석은 평문 `brain/<id>/.system_generated/logs/transcript.jsonl`이 있는 경우의 별도 경로다. 상류 주석은 암호화된 `.pb` 본문이 읽히지 않는다고 설명한다. My Memory의 A01 기준은 CLI 버전과 CLI 경로로 따로 확인한다.
- Grok Build는 `grok.rs:30,516,522`에서 `.grok/sessions`와 업데이트 스트림을 처리한다. 브라우저/데스크톱 계열 Grok Bot은 `grok_bot.rs`와 별도 `AgentId::GrokBot`로 분리된다. Grok Bot 결과를 Grok Build CLI 검증에 합산하지 않는다.
