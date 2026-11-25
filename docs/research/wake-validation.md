# Wake 격리 실행 검증

2026-11-26 Apple Silicon macOS 27.0.1에서 Rust 1.99.1과 Cargo 1.99.1로 수행했다. [고정 리비전](upstream-lock.json)의 Wake 0.10.4 체크아웃을 경로 의존으로 연결한 작은 Rust 실행 파일을 사용했다. 실행기와 잠금 파일은 로컬 Git 제외 경로 `.research/wake-probe/`에 있다.

```sh
git -C .research/checkouts/wake rev-parse HEAD
cargo fmt --check --manifest-path .research/wake-probe/Cargo.toml
cargo run --locked --manifest-path .research/wake-probe/Cargo.toml
```

실행기는 제공자마다 별도 임시 디렉터리와 SQLite DB를 만든다. 프로브 프로세스의 `WAKE_HOME`과 명시적 커스텀 루트만 적용한다. 상속된 `CODEX_HOME`이 있으면 기본 생성자가 그 경로를 확인할 수 있으므로 Codex 호출을 건너뛴다. 이번 환경에서는 해당 변수가 없어 두 제공자를 실행했다. 초기 프로브의 자체 컴파일 오류와 결과 바이트 수 assertion을 수정했다. 32 KiB는 원문 접두부이며, UTF-8 말줄임 기호를 포함한 표시가 별도로 추가된다.

| My Memory의 목표 또는 비교 조건 | 상태 | 관찰 |
| --- | --- | --- |
| Claude Code와 Codex 합성 기본 메시지 해석 및 역할 순서 | `passed` | 각각 한 세션과 사용자·AI·사용자·AI 네 메시지, 미해석 행 0. |
| 일반 키워드 검색 | `passed` | 두 DB에서 앞쪽의 합성 키워드 검색 결과가 있었다. |
| 긴 본문 전체 보존 및 끝부분 검색 | `failed` | 두 제공자 모두 40,025바이트 중 32,768바이트 접두부와 16바이트 안내 문구만 반환했다. 끝 표식은 반환 본문과 네 색인 단위에서 사라졌으며, DB 검색 결과도 0건이었다. |
| 원본 제거 후 독립 본문 조회 | `failed` | DB의 메타데이터 행은 조정 스캔 이전에 유지됐다. 두 제공자 모두 원본 파일 제거 직후 동일 참조의 `parse_transcript`가 오류를 반환했다. |
| 실제 CLI 버전, App·IDE 분리, Antigravity CLI, Grok Build CLI | `not_run` | 합성 Claude Code·Codex 두 경로만 검증했다. |
| 다중 경로 충돌, 부분 줄·교체·재시작·강제 종료 복구 | `not_run` | 최소 실행기에는 절단·원본 삭제 시나리오만 포함했다. |
| Wake UI·MCP 종단간 호출, 기본 scanner·watcher, 창 닫기·종료/단일 인스턴스 | `not_run` | 상류 앱의 데이터/내보내기 기본값과 실행 중 경로 접근을 일괄 격리하지 않았고, 호출 경로는 소스로만 확인했다. |
| 유휴 CPU·메모리·배터리, 10만 메시지 검색, 증분 반영 지연 | `not_run` | 이번 검증은 기능 비교만 수행했다. 프로브 실행 시간으로 자원 사용을 추정하지 않는다. |

삭제는 프로브가 생성한 임시 JSONL 한 개씩에만 수행했다. 삭제 직후의 DB 관찰과 상류 스캔이 사라진 세션을 제거한다는 [정적 소스 관찰](wake-source-map.md)을 구분한다.
