# Search Evaluation Implementation Plan

> **For agentic workers:** Use `subagent-driven-development` for the evaluator and focused review. User authorized model comparison on 2026-11-27. The controller runs isolated measurements and documents evidence after the evaluator is validated.

**Goal:** Reproducibly compare local embedding, hybrid retrieval, reranking and available judgment models on synthetic Korean/code conversations, without changing the working archive app.

**Architecture:** A standard-library Python evaluation tool owns synthetic input, deterministic ranking, metrics and HTTP adapters. Native inference processes are isolated experiment dependencies, not application dependencies. Existing Rust code and archive schemas remain unchanged.

**Tech Stack:** Python 3 standard library, SQLite FTS5 when available, local llama.cpp/Ollama HTTP, optional Google Decisions/generateContent HTTP. Rust tests remain the product regression gate.

## Global Constraints

- Repository `/Users/jeongyeong-yeon/Documents_LOCAL/my-memory`; branch `feat/search-evaluation`, base `f3289a2`. No changes to Pinloom or any real CLI records/configuration.
- No model selection is predetermined. Model identity, revision/digest, quantization, dimensions, request prefixes, hardware, raw-result paths and failure status must be recorded.
- Only generated synthetic evaluation text may be sent to model endpoints. Secrets are environment-only and never written into reports/errors. Cloud calls require an explicit selected adapter and provided key; no silent cloud fallback.
- Keep existing native app, Rust dependencies and schema unchanged. Model code belongs only in experiment tooling for this task.
- No deleting files/user changes, no remote publication, no new worktree required in this independent project checkout. Work remains on the comparison branch.
- Model/server downloads live under ignored `.research/search-evaluation/`. No Python/LLM process remains resident after an experiment owned by the controller finishes.
- No claim of full-product or real-user benchmark completion. Missing credentials/models are reported as unmeasured, never zero latency or successful empty output.

## Task 1: Evaluation corpus, adapters, ranking and metrics

**Ownership:** `scripts/search_eval/` and `tests/search_eval/` only. Controller owns documents, runtime acquisition and actual model executions. The worker is not alone; do not revert others' edits. No commits without controller coordination.

**Files:**
- Create `scripts/search_eval/corpus.json`, `__init__.py`, `metrics.py`, `retrieval.py`, `adapters.py`, `run.py` and concise `README.md`.
- Create `tests/search_eval/test_evaluation.py` (standard-library unittest).

**Interfaces:**
```python
def reciprocal_rank_fusion(rankings: list[list[str]], k: int = 60) -> list[str]: ...
def retrieval_metrics(ranked: list[str], relevant: dict[str, int]) -> dict[str, float]: ...
def load_corpus(path: str) -> dict: ...
class EmbeddingClient:
    def embed(self, texts: list[str]) -> list[list[float]]: ...
class RerankClient:
    def rerank(self, query: str, documents: list[dict]) -> list[dict]: ...
```

The runner CLI accepts `--corpus`, `--output`, `--mode baseline|embed|rerank|judge`, `--provider llama|ollama|google-decision|google-generate`, `--endpoint`, `--model`, optional `--query-prefix`/`--document-prefix`, optional `--embeddings` or `--candidates` paths and `--limit`. `--help` must explain supported combinations. Model metadata and results are JSON. Use only standard-library imports.

- [x] Author at least 80 plausible non-template-only synthetic conversation chunks and 40 queries with exact graded evidence IDs, Korean paraphrases, English/code, project scope, changed decisions and at least 5 unanswerable queries. Validate unique IDs, valid references, project scopes and grade range. Never send `kind`, `relevant`, `expected_kind` to a model as evidence.
- [x] Project model inputs through an allowlist: query `text`/`project`; document `id`/`session_id`/`project`/`timestamp`/`text`. Exclude query `category` too. Candidate files carry corpus SHA-256, query-set/settings fingerprints and per-query document IDs only; validate IDs and filters, then rehydrate text from the corpus. Cloud execution must match the repository's pinned synthetic corpus hash, regardless of a user-supplied `synthetic` flag.
- [x] Implement deterministic metrics and meaningful tests, including:
```python
self.assertEqual(retrieval_metrics(["wrong", "right"], {"right": 3})["mrr_at_10"], 0.5)
self.assertEqual(retrieval_metrics(["right"], {"right": 3})["recall_at_10"], 1.0)
self.assertEqual(reciprocal_rank_fusion([["a", "b"], ["b", "a"]]), ["a", "b"])
```
- [x] Baselines: reproduce current literal body-substring match and recency ordering; separately provide a lexical ranked baseline using FTS5 trigram/BM25 with short-query fallback and bound parameters. Apply project filter before ranking, combine the same lexical candidates with cosine embeddings by RRF; never use truth labels in ranking.
- [x] Embedding adapters: llama `/v1/embeddings`, Ollama `/api/embed`; preserve response order, enforce finite nonempty consistent vectors and expected batch cardinality, normalize for cosine, reject truncation/incomplete responses. Accept adapter-specific prefixes. Persist corpus/model/prefix fingerprints with vectors so stale embeddings cannot silently be reused.
- [x] Reranking: llama `/reranking` with `documents`, map returned indices safely, reject duplicate/out-of-range/nonfinite scores. Judge adapters: Google Decisions typed scoring and Google generateContent or Ollama structured JSON. Capture raw model answers without secrets, validate exact candidate IDs and finite scores, record explicit schema/transport errors. Classify candidate relation as `decision|proposal|superseded|unresolved|irrelevant` when supported, separately from relevance.
- [x] Judge result contract: `candidates: [{id, score, kind}]`, plus query-level `answerable: bool` and `kind` in the same five-value enum. `superseded` requires explicit retraction/replacement evidence, never recency alone. Gold answerability is any relevance grade > 0; compare query kind only when `expected_kind` is supplied. Include empty candidate pools. Report false-answerable rate on no-evidence queries and answerability accuracy/coverage; unsupported output from rerank-only providers is unavailable, not inferred from scores. Google Decisions uses fixed keyed questions for independent candidate scores/kinds and query answerability/kind over shared allowlisted evidence; general judges must return the full JSON contract.
- [x] Run modes save per-query ranks, timing samples, aggregate metrics, unavailable/error counts and configuration. Exclude unanswerable queries from ordinary recall denominators and report their count separately. Record candidate recall before reranking; a reranker cannot recover absent candidates. Support deterministic saved candidate sets to compare judges fairly.
- [x] Report original candidate ordering as a control. Compare providers on the same fingerprinted query set; provider failures count as zero on full-scope retrieval metrics, alongside separate successful-scope metrics and success coverage. Entirely unexecuted providers have unavailable metrics, not zero scores. Validate artifacts cannot silently omit queries or supply foreign text.
- [x] Bound requests with timeouts and no automatic paid fallback; authenticate only from `GEMINI_API_KEY` or `GOOGLE_API_KEY`. Do not accept arbitrary user transcript paths as provider inputs; the selected corpus must pass the synthetic corpus contract (`synthetic: true` and schema validation). Document this is an evaluation safeguard, not a provenance proof for arbitrary files.
- [x] Test protocol handling with local mock HTTP and adversarial JSON; tests must not invoke cloud or load models. Run `python3 -m unittest discover -s tests/search_eval -v`, `python3 -m compileall -q scripts/search_eval tests/search_eval`, `git diff --check`. Write report under this plan's scratch workspace.

## Task 2: Isolated model measurements and recommendation

**Ownership:** Controller runs `.research/search-evaluation/` experiments and writes `docs/research/search-evaluation.md`, `docs/research/search-model-lock.json`, updates `docs/decisions.md` and this plan. No production UI work.

- [x] Verify runtime/model distribution and license; pin revisions and SHA-256 of downloaded assets. Prefer native Apple Silicon runtime. Record unavailable candidates and actual errors, not inferred availability from marketing docs.
- [x] Run the validated baseline and reachable local embedding candidates against the frozen corpus; one model at a time. Save raw vectors/results and measure initial load, full-corpus encoding and warm query timings. Evaluate native dimensions first; reduced dimensions require explicit compatible normalization and separate metadata.
- [x] Reuse one fixed candidate file for each reranking/judgment comparison. Run reachable local reranker and local judgment model; cloud adapters run only if keys are provided. Missing key is a recorded blocker for cloud measurements, not a blocker for local work.
- [x] Compare quality by query category as well as overall. Report queries with regressions and examples of missed/incorrect evidence; do not tune the corpus after seeing results and call it held-out.
- [x] Record measured vs unmeasured candidates, limited dataset scope, model memory vs application idle memory, and a provisional recommendation. Keep production default unchanged until the evidence supports it.
- [ ] Run evaluator tests and Rust `cargo fmt --check`, `cargo check --all-targets --locked`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`; validate local documentation links and `git diff --check`. Perform focused evaluator review and final review, fix material findings, leave all outputs reviewable locally.

## Completion boundary

Deliver the comparison tools, raw-result locations and a clear recommendation grounded in executed measurements. If cloud access is unavailable, finish local comparison and state exactly which remote runs await credentials. No private archive upload, production-model installation or GUI behavior change is part of this comparison increment.
