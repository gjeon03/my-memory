# 오픈소스 및 자체 프로젝트 활용 검토

확인일: 2026-11-25. 목적은 직접 만들 범위를 줄이고, 상류 업데이트를 따라가기 쉬운 기반을 선택하는 것이다.

## 1. 근거의 수준

| 대상 | 이번에 확인한 근거 | 아직 하지 않은 확인 |
| --- | --- | --- |
| Wake | 공식 README·MCP 문서·Cargo manifest·LICENSE | 전체 소스 체크아웃, 리비전 고정, 빌드·실행·자원 측정 |
| AI Session Export | 공식 README·프로젝트 목록·pyproject | 리비전 고정, 어댑터 실행, 재사용 라이선스 확인 |
| Quorum | 로컬 문서·요약·MCP·저장·복구 코드와 관련 테스트 코드 | 이번 작업에서 앱 실행·테스트 재실행·성능 재측정 |
| Pinloom | 별도 Codex home 생성 코드 및 앞선 대화 수집 코드 검토 | 실제 개인 DB·대화 파일 열람·마이그레이션 실행 |
| Runwick | 현재 README·프로젝트 지침·최근 커밋 | 이번 앱에 대한 코드 재사용 검증 |

네트워크에서 `git clone`을 시도했으나 두 외부 저장소 모두 연결 reset으로 실패했다. 웹으로 읽은 문서는 접근 가능했다. Wake의 웹 조회된 Cargo manifest는 버전 0.9.6을 나타내지만 앞서 확인한 사이트 릴리스 표기는 0.10.4였다. 캐시 시점이 다른 자료를 하나의 검증된 리비전으로 취급하지 않는다. 첫 실행 계획에서 동일 커밋으로 다시 맞춘다.

## 2. Wake — 첫 기반 후보

출처: [저장소](https://github.com/iAmCorey/Wake), [MCP 문서](https://wake.cool/docs/mcp/), [Cargo manifest](https://raw.githubusercontent.com/iAmCorey/Wake/main/Cargo.toml), [라이선스](https://raw.githubusercontent.com/iAmCorey/Wake/main/LICENSE).

공식 자료상 Rust·GPUI 앱이며 대화 탐색·검색·재개·MCP·CLI·플러그인을 제공한다. 조회한 manifest에는 `wake-core`와 `wake` workspace member가 있고 MIT 표기가 있다. 이것만으로 코어를 수정 없이 외부 라이브러리로 재사용할 수 있다고 판단하지 않는다.

가장 중요한 차이는 **검색 캐시와 독립 보관의 차이**다. 공식 MCP 문서는 원문 조회 때 제공자 파일을 읽는다고 설명한다. My Memory는 제공자 파일이 사라진 뒤에도 본문을 반환해야 한다. 읽기 전용 MCP는 이미 유용하지만 AI 설정·정리 실행은 별도 기능이 필요하다.

| 조사 질문 | 채택 판단에 필요한 증거 |
| --- | --- |
| 세션 조회가 원본 파일에 얼마나 의존하는가? | 원본을 옮긴 합성 fixture에서 UI·MCP 본문 조회 결과 |
| 기본 경로 밖의 여러 home을 등록할 수 있는가? | 두 경로의 같은 ID·다른 ID·충돌 내용 처리 |
| UI를 닫아도 변경 수집이 이어지는가? | 프로세스·파일 감지 생명주기와 실제 관찰 |
| Antigravity의 CLI 저장 형식을 읽는가? | App/IDE와 구분된 CLI fixture 결과 |
| Grok과 Codex의 재작성·압축 기록을 처리하는가? | 해당 버전별 입력과 증분·재개 시험 |
| 핵심 UI와 코어를 독립적으로 테스트할 수 있는가? | 모듈 의존성과 public API, upstream 테스트 경로 |
| 개인정보 없이 격리 실행이 가능한가? | data root뿐 아니라 원본 탐색·마이그레이션·export 경로까지 격리 |
| 포크 변경을 작게 유지할 수 있는가? | 저장·조회 경계와 변경 파일 목록, upstream 업데이트 재적용 시험 |

**현재 판단:** 채택 우선 후보. 채택 완료나 실제로 가볍다는 측정 결론은 아니다.

## 3. AI Session Export — 형식 처리와 내보내기 참고

출처: [저장소와 README](https://github.com/grapeot/ai_session_export), [pyproject](https://raw.githubusercontent.com/grapeot/ai_session_export/master/pyproject.toml).

Python 기반으로 여러 도구의 기록을 Markdown으로 내보내며 증분 처리를 제공한다고 문서화되어 있다. Claude·Codex·Antigravity CLI·Grok을 포함한 소스 경로와 도구별 차이를 살펴볼 가치가 있다. 특히 Antigravity App·IDE·CLI를 구분한 점을 참고한다.

현재 확인한 최상위 목록에는 LICENSE 파일이 보이지 않았고 pyproject에도 라이선스 필드가 없었다. 이것은 전체 저장소에 라이선스가 없다는 확정 조사 결과는 아니다. **재사용 허용 조건을 확인하기 전에는 코드를 복사·번들·의존성으로 채택하지 않는다.** 우선 지원 형식과 시험 사례를 조사하는 참고 자료로 사용한다.

문서에는 제공자 원본의 archive/unarchive 작업도 있다. 이 앱의 기본 수집 계약은 읽기 전용이므로 그런 명령을 실제 사용자 기록에 실행하지 않는다.

## 4. Quorum — 정리와 활용 흐름의 직접 참고

로컬 경로: `/Users/jeongyeong-yeon/Workspace/ax-tf-root/temp/quorum`

확인한 HEAD: `d882966a58dd372c0edcfadce641b434f32f07d3` · 조회 시 작업 트리는 깨끗했다.

| 실제 확인한 코드 | 참고할 설계 | My Memory에 맞게 바꿀 점 |
| --- | --- | --- |
| `src/host/ai/summarize.ts` | 긴 입력 분할, 정리→근거 검사→제한 보정 | 회의 발언을 사용자/AI/도구 메시지로 전환, 제안과 확정 구분 |
| `src/host/ai/verify.ts`, `tests/unit/ai/grounding.test.ts` | 원문에 없는 담당자·기한 추정을 억제 | 코드·계획·철회·변경의 사례를 새로 검증; 규칙 검사를 사실성 보장으로 표현하지 않음 |
| `src/host/recording/manager.ts:1262` | 생성 전 source hash, 진행 이벤트, 성공·실패 저장 | 대화 범위 snapshot과 세션·조각별 정리 작업으로 일반화 |
| 같은 파일의 `recoverOnStartup`, `summary.pending` | 미완료 처리 복구와 대기 상태 보존 | 회의 처리 흐름을 그대로 이식하지 않고 수집·정리 작업을 분리 |
| `src/host/mcp.ts` | 검색·원문·요약을 AI에 제공 | 기본 조회는 추론 없이 제공; 별도 모델을 쓰는 `ask` 동작은 기본 경로에 넣지 않음 |
| `src/host/db/store.ts:973` | trigram 검색, 짧은 검색어 대체 경로 | 큰 대화량의 짧은 한국어 검색에서 실제 지연 측정 |
| `src/host/ai/providers/` | 제공자별 상태·실행·취소·구조화 출력 | 선택된 설치 CLI 중심의 작은 어댑터로 구성 |
| `docs/ux/2026-11-23-ux-principles.md` | 원문 중심 화면, 읽던 위치, 가까운 오류 표시 | 빠른 검색·기록·정리·연결의 작은 앱에 적용 |

Quorum의 Electron·음성 모델·자동 모델 다운로드·원격 연결은 이번 앱의 기반으로 가져오지 않는다. TypeScript 구현을 Rust에 그대로 사용할 수 있다고 가정하지 않으며 필요한 알고리즘과 합성 테스트 시나리오를 골라 참고한다. 사용자 소유 프로젝트의 구현 경험은 유용하지만 포함된 외부 코드·자산의 권리와 버전은 별도로 추적한다.

## 5. Pinloom과 Runwick의 의미

Pinloom HEAD: `e714bef1cdbfebe2c0c3e89e1a6e94ae79e80e39`.

`packages/backend/src/services/codex-pty/launch-spec.ts:74`는 세션마다 `~/.pinloom/codex-homes/<id>`를 만드는 코드다. 기본 `~/.codex`만 조사하면 충분하지 않다는 직접적인 근거다. 경로에 `auth.json` 등도 있을 수 있으므로 기록을 찾는다고 디렉터리 전체를 복제하지 않는다.

기존 Runwick은 이미 Rust·egui 기반 앱으로 구현되어 있다. 이번에 확인한 HEAD는 `7c80ceb`이며 최근 문서는 CLI 실행·기록·위키·협업을 함께 다룬다. My Memory는 별도 목적의 새 프로젝트다. 이전 Runwick 기획을 자동으로 새 요구사항에 포함하지 않는다.

## 6. 재사용 방식의 선택

| 방식 | 유리한 조건 | 확인할 비용 |
| --- | --- | --- |
| Wake 포크 | UI·수집·검색·MCP 대부분이 맞고 독립 보관 변경을 국소화 가능 | upstream 병합, 재브랜딩, 배포와 서명 |
| Wake 코어 재사용 | public API와 라이선스가 명확하고 UI 수명주기 분리가 가능 | API 변경 대응, 앱 UI 구축 |
| 선택적 모듈·알고리즘 활용 | 전면 포크 유지비가 크고 필요한 경계만 명확함 | 직접 구현 범위 증가, 자체 어댑터 유지 |

선택의 기준은 채택한 코드의 양이 아니라 핵심 요구 충족, 유휴 부하, 버전 변경 대응 비용이다. 사용하지 않을 기능을 끄는 작업과 매번 upstream를 대규모 수정하는 작업을 구분해서 평가한다.

첫 검증에서 각 후보의 소스 리비전, 라이선스 파일 경로, 실제 실행한 명령, 합성 입력, 관측 결과, 남은 제약을 함께 기록한다. README 주장과 테스트 결과를 한 표의 같은 ‘완료’로 합치지 않는다.
