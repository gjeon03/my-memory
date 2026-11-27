# 합성 대화 검색 평가

저장소 루트에서 Python 3.10 이상과 FTS5 trigram을 지원하는 SQLite로 실행한다. Python 표준 라이브러리만 사용한다. 평가 자료는 가상의 보관함·공방·조류 조사·구술 기록 프로젝트에서 만든 84개 대화 구간과 42개 질의다. 36개 질의에는 관련성 1–3의 근거가 있고, 6개에는 답할 근거가 없다. 프로젝트별 문서가 각각 21개이므로 프로젝트 필터를 적용한 top-20 측정에서는 순위가 특히 중요하다.

## 실행

모델 서버는 실행 전에 별도로 준비한다. 다음 명령의 포트와 모델 이름은 실행 중인 서버와 맞춘다. 벡터 파일을 만들거나 다시 쓸 때는 실제 사용한 가중치의 불변 리비전 또는 SHA-256을 전달한다.

```sh
R=.research/search-evaluation
python3 -m scripts.search_eval.run --mode baseline --repeats 3 --output "$R/baseline-results.json"

python3 -m scripts.search_eval.run --mode embed --provider llama \
  --endpoint http://127.0.0.1:8080 --model embeddinggemma-2 \
  --model-revision 2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135 \
  --query-prefix 'task: search result | query: ' --document-prefix 'title: none | text: ' \
  --batch-size 8 --repeats 3 --embeddings "$R/eg2-vectors.json" \
  --top-k 20 --save-candidates "$R/eg2-candidates.json" --output "$R/eg2-results.json"

python3 -m scripts.search_eval.run --mode rerank --provider llama \
  --endpoint http://127.0.0.1:8080 --model qwen3-reranker \
  --candidates "$R/eg2-candidates.json" --output "$R/rerank-results.json"

python3 -m scripts.search_eval.run --mode judge --provider ollama \
  --endpoint http://127.0.0.1:11434 --model gemma4:e4b --keep-alive 2m \
  --timeout 180 --candidates "$R/eg2-candidates.json" --output "$R/gemma-judge-results.json"
```

| 모드 | 공급자 | 동작 |
| --- | --- | --- |
| baseline | 생략 | SQLite 원문 부분문자열·세션 최근순, FTS5 trigram BM25 |
| embed | llama 또는 ollama | 정규화 코사인 순위와 BM25를 같은 가중치의 RRF로 합친 순위 |
| rerank | llama | `/reranking`에 후보 본문을 보내 점수 순서로 재배열 |
| judge | llama, ollama, google-generate | JSON 스키마로 후보별 점수·관계와 질의 전체의 답변 가능성·관계를 판정 |
| judge | google-decision | 공유 근거와 독립적인 typed question을 담아 `/v1beta/decisions`에 요청 |

`--help`에 전체 옵션이 있다. `--limit N`은 고정 순서의 처음 N개 질의를 선택한다. 내보낸 후보를 읽을 때 같은 범위를 지정한다. `--repeats`는 질의별 순차 반복 횟수다. 첫 시도의 순위와 판정으로 품질을 계산하고, 이후 실패도 개별 시도 오류로 남긴다. `--timeout`은 요청의 소켓 대기 한도(초)다. 종료 코드 0은 성공, 1은 결과에 실행 불가·오류 포함, 2는 설정이나 입력 오류를 뜻한다.

Google 실행은 환경에서 `GEMINI_API_KEY` 또는 `GOOGLE_API_KEY`를 읽는다. Google 공식 HTTPS 호스트만 허용한다. `--mode judge --provider google-decision --model gemini-decision-1` 또는 `--provider google-generate --model <사용 가능한 모델 ID>`에 후보와 출력 경로를 지정한다. Decisions의 score는 0–3 등급의 기댓값이며, answerable은 noul 확률 0.5 이상을 참으로 처리한다. 원시 응답에는 confidence와 제공된 확률 분포도 남는다. [Google Decisions API](https://aistudio.google.com/docs/decisions-api)

## 순위와 결과 읽기

- 원문 기준선은 SQLite의 대소문자 처리와 본문 전체 질의 포함 조건을 사용한다. 세션을 그 세션의 최신 문서 시각, 세션 ID 순으로 정렬하고 같은 세션 안에서는 입력 순서를 쓴다.
- BM25는 질의 단어 내 모든 고유 3문자 조각을 OR로 조회한다. 3문자 조각이 없으면 원문 포함 검색을 수행한다. 코사인과 BM25 모두 프로젝트 조건으로 후보를 제한한다. BM25의 역문서빈도는 전체 인덱스에서 구한다. RRF는 각 목록의 1부터 시작하는 순위에 대해 `1 / (60 + rank)`를 더하며, 동점은 문서 ID순이다.
- `query_results`에 원래 후보 순서, 모델 순위, 처리 시간과 오류가 저장된다. `document_encoding`의 배치 시간과 캐시 사용 여부를 확인한다. 캐시 사용 시 준비 시간은 파일 읽기와 검증 시간이다. `trials`의 각 시간 단위는 초다.
- `aggregate`, `by_category`는 답이 있는 질의에 대해 Recall@10/20, MRR@10, nDCG@10을 계산한다. `full_scope`는 실패를 0점 처리한다. `successful_scope`는 성공한 질의만 다룬다. 공급자를 전혀 실행하지 못하면 품질 값은 null이다. 후보 제어군은 모델 실행 여부와 독립적으로 계산한다. `candidate_recall`은 재순위화 직전 후보가 포함한 양성 문서의 비율을 답할 수 있는 질의에 걸쳐 평균한 값이다.
- `judgment_metrics`에는 답변 가능성 정확도, 무근거 질의에서 잘못 답할 수 있다고 한 횟수, 관측 건수와 전체 분모가 있다. `false_answerable_rate_observed`와 `no_evidence_coverage`를 같이 읽는다. `no_evidence_accuracy_full`은 올바르게 무근거로 판정한 수를 전체 무근거 질의 수로 나눈다. 응답 누락도 전체 정확도에 반영한다. 질의 상태는 `expected_kind`, 후보 관계는 질의별 선택 항목 `candidate_kinds`(문서 ID→관계)로 채점한다. 고정 코퍼스에는 후보 관계 정답이 없어 후보별 예측만 보존한다. `candidate_kind_label_coverage`는 전체 후보 쌍 중 관계 정답이 있는 비율이고, `candidate_kind_coverage`는 정답이 있는 쌍 중 유효한 예측을 받은 비율이다. 판정 기능이 없는 공급자는 정확도 null과 관측 0건으로 표시한다.
- 일반 판정 모델은 빈 풀도 평가한다. 후보 ID의 누락·중복·추가, 비유한 점수, 잘린 생성 및 잘못된 JSON은 실패 표본이다. `superseded`는 명시적으로 철회되거나 대체된 과거 결정에 붙인다.

## 데이터 경계와 재현

평가기는 `synthetic: true`, 스키마, 고유 ID, 정답 참조와 프로젝트 범위를 확인한다. 로컬 사용자 정의 합성 자료의 출처는 작성자가 확인해야 한다. 플래그와 스키마로 임의 파일의 출처를 증명할 수 없다. Google 전송은 저장소에 고정한 코퍼스 바이트의 SHA-256과 일치해야 한다. 로컬 전송은 루프백 서버로 제한한다.

모델이 받는 근거 필드는 질의의 text·project와 문서의 id·session_id·project·timestamp·text다. 임베딩과 리랭커는 해당 본문만 사용한다. 후보 파일은 질의별 문서 ID를 보관한다. 코퍼스·질의 집합·검색 설정·후보 순서 지문과 완전성을 검사한 뒤 본문을 원래 코퍼스에서 읽는다. 비교할 때는 동일한 `candidate_artifact_sha256`을 확인한다. 벡터 캐시는 코퍼스, 공급자, 엔드포인트, 모델·리비전, 접두어, 벡터 내용과 차원을 검증한다.

```sh
python3 -m unittest discover -s tests/search_eval -v
python3 -m compileall -q scripts/search_eval tests/search_eval
```
