# 독립 보관·검색 검증 기록

2026-11-26에 보관·검색 코어, 네이티브 화면, 로컬 앱 번들을 합성 데이터로 검증했다. 보관소의 실제 사용이나 공개 배포를 검증하는 시나리오는 후속 단계에 남아 있다.

## 환경과 실행 명령

Apple M4 Pro, arm64, 논리 CPU 14개, 메모리 24 GiB, macOS 27.0.1, Xcode 27.1 (27A9275). Rust는 `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, Cargo는 `cargo 1.99.1 (5f94df478 2026-08-27)`를 사용했다.

```sh
cargo fmt --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --bin my-memory --locked
cargo build --release --locked --bins
sh -n scripts/bundle-macos.sh
./scripts/bundle-macos.sh
plutil -lint "dist/My Memory.app/Contents/Info.plist"
file "dist/My Memory.app/Contents/MacOS/my-memory"
"dist/My Memory.app/Contents/MacOS/my-memory" --help
open -n "dist/My Memory.app" --args --data-dir "$PWD/.local/demo"
git diff --check
```

`c28bfc8`의 `cargo test --locked`에서 보관 통합 13건, 런타임 통합 4건, 화면 상태 2건이 통과했다. 타입 검사·서식·Clippy·빌드도 통과했다. 번들 버전 `0.1.0`, ID `local.mymemory.app`, `Contents/MacOS/my-memory`의 Apple Silicon arm64 Mach-O와 `--help` 출력을 확인했다. Apple Silicon 링커가 붙인 실행 파일의 ad hoc 서명이 있으며 배포용 앱 서명은 수행하지 않았다.

LaunchServices 실행과 유휴 측정에는 기본 Cargo 타깃으로 빌드한 실행 파일 11,714,832바이트를 사용했다. 최종 번들은 동일 소스를 `--target aarch64-apple-darwin`으로 명시해 다시 빌드했다. 최종 실행 파일은 11,714,736바이트, 별도 CLI는 2,796,064바이트다. 공백이 있는 임시 경로에서 타깃 설정을 달리해도 호스트 타깃으로 빌드했고, 재조립 후 `dist/`의 다른 파일을 그대로 유지했다. 빌드·번들 준비 도중 출력 경로를 바꾸는 시험에서 교체된 목적지를 보존했고, 동시 실행 시험에서는 번들이 하나만 생성됐다.

## 검증 대상

- JSONL 읽기와 본문 보존, 중복 방지, 부분 기록과 충돌 복사본.
- 원본 삭제 뒤 조회·검색, 앱 재시작, 소스 해제와 보관본 분리.
- 한국어·코드 키워드 검색, 한글 글꼴, 좁은 창의 읽기 영역.
- 파일 변경 수집, 일시정지·재개·종료와 단일 수집기.
- 실제 앱 프로세스의 유휴 자원 사용과 합성 검색 규모.

## 구분

단위·통합 테스트는 실제 SQLite 및 임시 파일을 사용한다. 합성 형식 검증은 실제 설치된 CLI 전체 버전 호환을 증명하지 않는다. 실행하지 않은 시나리오와 후속 기능은 명시적으로 남긴다.

## 보관 코어

코어 `6b1a7c1`, 검토 수정 `39b86ce`·`2a2c453`에서 통합 테스트 13개가 통과했다. `cargo fmt --check`, `cargo check --all-targets`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `git diff --check`를 실행했다.

- 원문 삭제·앱 저장소 재개방 뒤 본문과 검색 결과 유지.
- 같은 기록 재수집, 다른 경로 사본, 접두 추가, 축소, 동일 세션의 상충 이력 분리.
- 긴 한글 본문, 앞뒤 공백, XML처럼 보이는 사용자 입력, 반복 발언 보존.
- Codex 두 기록 스트림의 일대일 미러 대응, 짝이 없는 발언 보존, 잘못된 후속 세션 헤더의 원자적 실패.
- 미완성 마지막 줄 보류, 완성된 비정상 줄 오류, 트랜잭션 실패 때 원문·검색·체크포인트 롤백.
- 소스 비활성화, 심볼릭 링크·입력 크기 제한, 미래 DB 스키마 거부, 쓰기 실행기 중복 차단.

초기 수집 이후 파일 감시 이벤트에서도 장치·inode·크기·수정 시각·상태 변경 시각을 비교해 그대로인 파일을 건너뛴다. 관련 폴더의 파일 전체를 이벤트마다 다시 읽는 비용을 줄이기 위한 선택이다. **다시 수집**을 누르면 강제로 확인한다. 변경된 파일은 완성된 JSONL 구간 전체를 스냅샷으로 다시 해석한다. 지원 형식과 장문·부분 줄·충돌 시나리오의 입력은 [합성 기록 계약](fixture-contract.md)에 기록했다.

코어 개발 중 디버그 CLI로 합성 세션의 파일 1개를 시험했다. 2,000행 188,890바이트의 첫 수집은 80.48ms, 한 행 추가 후 188,985바이트를 다시 해석하는 데 36.50ms, 변경 없이 강제로 다시 수집하는 데 28.44ms가 걸렸다. 각 동작 한 번씩, 프로세스 기동을 포함한 관찰이다.

## 수집 런타임과 네이티브 화면

- 합성 파일 추가 기록을 파일 감시가 가져오는 것과, 일시정지 중에는 가져오지 않고 재개하면 누락분을 보관하는 것을 통합 테스트로 확인했다. 재시작 뒤 기존 기록을 읽고 같은 보관소를 여는 두 번째 수집기는 거부했다.
- 소스 디렉터리 소실과 상위 경로의 심볼릭 링크 교체를 임시 폴더에서 시험했다. 감시가 해제된 상태에서도 보관본을 읽을 수 있고, 원래 등록 위치가 복구되면 수동 수집으로 새 내용을 찾았다.
- 1320×810은 제품 디버그 앱으로, 920×640은 같은 화면 모듈을 불러오고 초기 창 크기만 바꾼 네이티브 실행기로 확인했다. 정상 실행, 한글과 코드 표시, 제공자 필터, 검색 결과에서 정확한 발언으로 이동, 돌아왔을 때 검색 유지, 코드 줄바꿈을 확인했다.
- 빈 보관소에서 합성 Claude 폴더를 직접 입력하고 확인하여 한 세션·네 발언을 가져왔다. 연결 화면에서 일시정지·재개를 확인했다. 원문 참조를 복사해 검색창에 붙여넣으면 해당 발언으로 이동했다. 창 닫기와 `⌘Q` 뒤의 프로세스 종료를 확인했다.
- 작업 공간의 Git 제외 경로 `.research/screenshots/`에 `native-records-wide.png`, `native-records-narrow.png`, `native-search-hit.png`, `native-search-narrow-fixed.png`, `native-empty.png`, `native-connections.png`, `native-reference.png`를 보관했다. 좁은 창 검색의 수정 결과는 `native-search-narrow-fixed.png`다.

macOS 실제 IME 조합 전 과정, 시스템 권한 거부, 강제 OS 종료·절전 복귀, 실제 사용자 기록 및 설치된 CLI 버전별 파일 호환은 이번 시험에 포함하지 않았다. 한글 붙여넣기와 렌더링은 확인했다.

## 10만 메시지 초기 검색 측정

코어 커밋 `6b1a7c1`, 디버그 CLI, Apple Silicon arm64/macOS 27.0.1에서 합성 세션 2개·메시지 100,000개를 사용했다. 소스는 24,850,550바이트, DB는 76,648,448바이트다. 첫 수집은 프로세스 시작을 포함해 11,226.42ms였다.

각 질의는 새 CLI 프로세스 시작·SQLite 연결·JSON 출력까지 포함한다. OS 캐시가 있는 반복 실행 10회이며 캐시를 비운 측정이 아니다. p95는 nearest-rank로 계산해 10개 표본에서는 최댓값과 같다.

| 검색어 | 평균 ms | p95/최대 ms |
| --- | ---: | ---: |
| 인증 | 73.54 | 74.47 |
| 증 | 74.37 | 76.32 |
| SQLITE_DECISION_TARGET | 8.70 | 9.20 |
| archive_message_id | 227.87 | 232.05 |

가장 흔한 키워드의 디버그 실행은 잠정 200ms 목표를 넘었다. 실행기와 원시 결과는 Git 제외 `.research/archive-benchmark.py`, `.research/archive-benchmark-result.json`에 있다.

## 10만 메시지 릴리스 검색 측정

코드 기준 `c28bfc8`의 `target/release/my-memory-cli`로 같은 합성 세션 2개·메시지 100,000건을 조회했다. 질의별 예열 1회 뒤 고정 시드로 순서를 섞고 총 100회 실행했다. 매 표본은 새 프로세스 시작, SQLite 연결과 질의, 표준 출력과 텍스트 디코딩을 포함한다. CLI 최대 반환 건수는 100이다. p95는 nearest-rank로 계산했다.

| 검색어 | 표본 | 반환 건수 | 평균 ms | p95 ms | 최대 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 증 | 15 | 100 | 28.26 | 29.00 | 29.00 |
| 인증 | 15 | 100 | 27.84 | 28.65 | 28.65 |
| 로컬 대 | 14 | 100 | 41.13 | 42.34 | 42.34 |
| synthetic | 14 | 100 | 50.61 | 52.78 | 52.78 |
| SQLITE_DECISION_TARGET | 14 | 100 | 7.07 | 7.63 | 7.63 |
| archive_message_id | 14 | 100 | 68.33 | 70.87 | 70.87 |
| ABSENT_QA_74298 | 14 | 0 | 6.21 | 6.80 | 6.80 |
| 전체 | 100 | — | 32.68 | 68.51 | 70.87 |

작업 공간에서 `python3 .research/release-search-benchmark.py`로 실행했고 원시 결과는 `.research/release-search-benchmark-result.json`에 저장했다. 이 수치는 예열한 CLI의 검색 지연이다. 초기 디스크 캐시나 화면 이벤트에서 결과가 그려질 때까지의 지연은 별도 측정 항목이다.

## 앱 프로세스 유휴 상태

로컬 arm64 릴리스 번들을 합성 소스 2곳·세션 3개·메시지 12건으로 열었다. 창을 열어 두고 수집이 끝난 뒤 30초 이상 안정화했다. 키 입력이나 원본 변경 없이 `ps -p PID -o time=,rss=`를 1초 간격으로 호출해 300.011초 동안 301개 표본을 얻었다. 이때 My Memory 프로세스는 하나였다.

| 항목 | 관측값 |
| --- | ---: |
| 누적 CPU 시간 증가 | 0.030초 |
| 평균 CPU 사용률 | 0.01% |
| 평균 RSS | 118.06 MiB |
| 최대 RSS | 118.39 MiB |
| 마지막 RSS | 118.34 MiB |

평균 CPU 사용률은 누적 CPU 시간 차이를 관측 구간으로 나눈 값이며 논리 코어 하나가 100%인 기준이다. RSS는 앱의 상주 메모리이며 공유 WindowServer·GPU 비용, macOS footprint 및 배터리 소모는 측정에 포함하지 않았다. 창을 닫으면 수집이 끝나므로 메뉴 막대 상주 시나리오는 후속 단계에서 따로 확인한다. 이 작업 공간의 실행기와 원시 관측값은 `.research/idle-benchmark.py`, `.research/idle-benchmark-result.json`에 있다.
