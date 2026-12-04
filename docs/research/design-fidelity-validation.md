# 디자인 시안 반영 검증

2026-11-30. 사용자가 제공한 `docs/design/mockups.html`과 `screens/Main.png`, `screens/Connections.png`를 기준으로, 현재 구현된 기록·검색·연결 화면을 수정했다.

## 적용 범위

- IBM Plex Sans KR 400/500/600, IBM Plex Mono 400/500을 실행 파일에 포함했다. 버전·원본 패키지 무결성·파일 체크섬·라이선스는 [폰트 기록](../../resources/fonts/README.md)에 있다. 실행 중 다운로드하지 않는다.
- 색상, 글자 위계, 버튼 높이, 패널 폭, 목록 선택 표시와 표 정렬을 시안에 맞췄다. 기본 창은 1360×860, 상단 52px, 사이드바 224px, 세션 목록 302px이다. 아직 정리가 구현되지 않아 오른쪽은 실제 메타데이터를 보여 주는 ‘세션 정보’다.
- 빈 보관소는 중복된 빈 목록 대신 AI 설정·직접 연결 안내를 보여 준다. 오류·읽는 중·필터 결과 없음은 빈 보관소와 구별한다.
- 경로별 상태와 액션은 짧은 행으로 표시하고, 전체 경로·수집 상세는 펼쳐 볼 수 있다. 오류와 일시정지는 기본 행에도 표시한다.
- 시안의 주제·정리·메뉴 막대·전역 단축키는 이번 변경으로 구현한 기능이 아니다. 앱 안 검색은 실제 지원되는 ⌘F를 표시한다. 데이터 저장 구조나 수집 엔진은 변경하지 않았다.

## 실행한 검증

- `cargo fmt --check`, `cargo check --offline`, `cargo clippy --offline --all-targets -- -D warnings` 통과.
- `cargo test --offline`: 102개 통과, 실패 0개, 명시적 실행이 필요한 3개 제외. 제외된 것은 Google 근거 확인, 모델 다운로드, 실제 llama.cpp 모델 호출이다.
- 최초 UI 테스트 15개 통과. 포인터·키 입력으로 초기 설정과 수동 등록을 열고, 사이드바 행 오른쪽을 눌러 필터를 바꾸고, 640px 창에서 검색 결과의 정확한 발언으로 이동했다. 기존 기록 유지와 등록 대상 변경 후 재확인도 검증했다.
- 리뷰에서 발견한 접힌 설정의 오류 은폐와 오류 상태 행의 버튼 겹침을 수정했다. `5cb0bff`에서 `cargo test --offline --bin my-memory` 17개와 fmt/check/clippy가 통과했다. 실패한 검사 채널에서 접힌 채 재시도해 결과가 회복되고, 640px의 오류·상세 펼침에서 일시정지/수집 재개 버튼과 상태가 겹치지 않는지 추가로 검증했다. 전체 테스트 102개 결과는 앞선 `2e4da2f`의 결과다.
- 별도 합성 보관소에서 네이티브 egui/GL 렌더러의 `request_screenshot` 출력으로 화면을 확인했다. 1360×860 빈 화면·기록·검색·연결, 640×860 기록·검색·연결·빈 화면·설정 확장을 확인했다. Retina 출력은 논리 크기의 두 배 픽셀이다. 하단 카드가 늘어나는 문제, CLI 표 정렬과 경로 밀도를 확인해 수정했다.
- CUA는 테스트 앱에 대해 `cgWindowNotFound`를 반환했다. 따라서 운영체제 입력을 통한 수동 검증을 했다고 주장하지 않는다. 실제 렌더 출력과 egui 입력 이벤트 테스트를 함께 사용했다.
- 로컬 검증 파일은 `.local/design-refresh-qa/`에 보관했다. `empty-final.png`, `records-final.png`, `search-desktop.png`, `connections-final.png`, `records-compact.png`, `connections-compact.png`, `empty-compact.png`, `setup-compact.png`, `search-compact.png`가 대표 결과다. 최초 비교용 `empty.png`는 하단 카드 수정 전이므로 최종 결과로 사용하지 않는다. 실제 사용자 대화나 전역 설정은 사용하지 않았다.
- `CARGO_NET_OFFLINE=true ./scripts/bundle-macos.sh` 성공. `dist/My Memory.app`의 실행 파일 세 개가 arm64 릴리스와 일치하고 기존 아이콘·글꼴 라이선스 두 개가 포함됐음을 확인했다. GUI 실행 파일의 `--help` 실행도 성공했다.

기존 feature 브랜치에서 로컬 작업을 마쳤으며, 설치된 앱 교체와 GitHub 접근·푸시는 수행하지 않았다. 사용자가 제공한 디자인 파일은 수정하지 않았다.

작업 검토와 최종 통합 검토를 완료했다. 두 오류 표시·레이아웃 지적은 해결됐으며, 최종 검토에서 추가 결함은 발견되지 않았다.
