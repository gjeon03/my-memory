# 합성 대화 기록 계약

검증 데이터는 고정 문자열과 합성 타임스탬프만 사용한다. 제공자별 독립 임시 루트와 데이터베이스에서 실행한다.

## Wake에서 실행한 입력

| 제공자 | 파일 형식 | 순서와 기대값 |
| --- | --- | --- |
| Claude Code | projects 트리의 `<session-id>.jsonl`에서 `type: user/assistant`, `sessionId`, `uuid`와 `message.content[]`의 text 블록 | 사용자 → AI → 사용자 → AI, 한 세션과 본문 네 항목 |
| Codex | `sessions/YYYY/MM/DD/rollout-…-<session-id>.jsonl`에서 `session_meta` 1행과 `response_item`의 message payload, `input_text/output_text` 블록 | 메타데이터는 메시지 개수에 포함하지 않으며 본문 네 항목을 순서대로 해석 |

각 입력의 앞 세 본문은 `MEMORY_FIXTURE_{PROVIDER}_{ROLE}_{N}` 형태다. 네 번째에는 합성 ASCII 패턴과 끝 표식 `MEMORY_FIXTURE_LONG_TAIL`을 붙인다. 메시지 길이는 40,025바이트다. My Memory의 목표 결과는 원본 삭제 후에도 같은 네 본문을 보유하고 끝 표식으로 검색할 수 있는 것이다. Wake의 관찰값은 [실행 검증](wake-validation.md)에 기록했다. 이 fixture는 형식 예시이며 실제 CLI 버전을 실행해 만든 기록이 아니다.

## 보관 구현의 검증 사례

| 입력 | 기대값 |
| --- | --- |
| 같은 파일을 두 번 수집 | 본문 네 항목 |
| 동일한 파일을 두 루트로 복사 | 세션 하나, 본문 네 항목, 출처 두 곳 |
| 새로운 사용자·AI 발언 추가 | 본문 여섯 항목 |
| 같은 문장이 서로 다른 위치에 반복 | 각 발언 보존 |
| 같은 native ID의 서로 다른 내용 | 한쪽을 덮어쓰지 않고 별도 분기·충돌로 표시 |
| 마지막 줄을 부분 기록한 뒤 완성 | 부분 기록에서는 메시지와 해당 줄의 커서가 확정되지 않으며, 완성 후 한 항목 추가 |
| 완전한 마지막 JSON에 줄바꿈이 없음 | 즉시 보관하고, 이후 줄바꿈·발언 추가와 반복 수집에도 중복 없음 |
| 파일 축소·교체 | 보관 본문을 유지하고 새 파일 세대부터 재해석 |
| 형식이 다른 Antigravity App·IDE 또는 Grok Bot | 대상 CLI의 수용 기준과 따로 검증 |
| 원본 이동·삭제 또는 연결 제거 | 이전 본문 및 검색 결과 유지 |

Antigravity CLI·Grok Build 형식은 후속 검증 대상이다. 현재 구현에서 연결 중지는 소스 일시정지로 제공하며, 등록 소스를 제거하는 UI는 아직 없다.
