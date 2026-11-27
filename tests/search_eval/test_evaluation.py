"""Offline contract tests. All HTTP test traffic terminates on ephemeral loopback servers."""

import copy
import io
import json
import os
import sqlite3
import tempfile
import threading
import unittest
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError

from scripts.search_eval.adapters import (
    EmbeddingClient,
    JudgeClient,
    ProviderError,
    RerankClient,
    decision_questions,
    judge_schema,
    read_decisions,
    validate_judgment,
)
from scripts.search_eval.metrics import (
    reciprocal_rank_fusion,
    retrieval_metrics,
    summarize,
    summarize_judgments,
)
from scripts.search_eval.retrieval import (
    CORPUS,
    PINNED_SHA256,
    SearchIndex,
    candidate_artifact,
    decode,
    digest,
    load_candidates,
    load_corpus,
    normalized,
    public_document,
    public_query,
    validate_corpus,
    vector_rank,
    write_json,
)
from scripts.search_eval.run import run, parser


@contextmanager
def http_mock(respond):
    received = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            received.append((self.path, body))
            status, content = respond(self.path, body)
            raw = content if isinstance(content, bytes) else json.dumps(content).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        t = threading.Thread(target=lambda: server.serve_forever(poll_interval=0.01), daemon=True)
        t.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", received
        finally:
            server.shutdown()
            t.join()


def judgment(ids):
    return {
        "answerable": bool(ids),
        "kind": "decision" if ids else "irrelevant",
        "candidates": [{"id": i, "score": 2, "kind": "decision"} for i in ids],
    }


class CorpusTests(unittest.TestCase):
    def setUp(self):
        self.corpus = load_corpus(CORPUS)

    def test_pinned_coverage(self):
        self.assertEqual(digest(CORPUS.read_bytes()), PINNED_SHA256)
        self.assertGreaterEqual(len(self.corpus["documents"]), 80)
        self.assertGreaterEqual(len(self.corpus["queries"]), 40)
        self.assertGreaterEqual(sum(not any(q["relevant"].values()) for q in self.corpus["queries"]), 5)
        self.assertEqual(set(public_query(self.corpus["queries"][0])), {"project", "text"})
        self.assertEqual(
            set(public_document(self.corpus["documents"][0])),
            {"id", "project", "session_id", "timestamp", "text"},
        )

    def test_corpus_errors(self):
        for mutate in (
            lambda c: c.update(synthetic=1),
            lambda c: c["documents"].append(c["documents"][0]),
            lambda c: c["queries"][0].update(project="unknown"),
            lambda c: c["queries"][0].update(relevant={"d001": True}),
            lambda c: c["queries"][0].update(relevant={"d001": 4}),
            lambda c: c["queries"][0].update(relevant={"missing": 1}),
            lambda c: c["queries"][0].update(relevant={"d084": 1}),
            lambda c: c["queries"][0].update(expected_kind="guessed"),
            lambda c: c["queries"][0].update(candidate_kinds={"d001": "guessed"}),
            lambda c: c["queries"][0].update(candidate_kinds={"d084": "irrelevant"}),
            lambda c: c["queries"][0].update(candidate_kinds={"missing": "decision"}),
            lambda c: c["queries"][0].update(candidate_kinds=[]),
            lambda c: c["documents"][0].update(timestamp="yesterday"),
        ):
            with self.subTest(mutate=mutate):
                alternate = copy.deepcopy(self.corpus)
                mutate(alternate)
                with self.assertRaises(ValueError):
                    validate_corpus(alternate)
        with self.assertRaises(ValueError):
            decode('{"x":true,"x":false}')

    def test_literal_session_recency_and_lexical_project(self):
        d = self.corpus["documents"]
        docs = [
            dict(d[0], id="a", text="Abc foo % _"),
            dict(d[1], id="b", session_id="next", text="abc foo"),
            dict(d[2], id="c", text="unrelated"),
            dict(d[21], id="foreign", text="abc foo"),
        ]
        with SearchIndex.open(docs) as index:
            q = {"text": "ABC", "project": "maru"}
            self.assertEqual(index.literal(q), ["a", "b"])
            self.assertEqual(set(index.lexical(q)), {"a", "b"})
            self.assertEqual(index.lexical(dict(q, text="%")), ["a"])
            self.assertEqual(index.literal(dict(q, text="oo %")), ["a"])
            self.assertEqual(index.lexical(dict(q, text='" OR "')), [])
            self.assertEqual(index.literal(dict(q, text="")), [])
        with self.assertRaises(sqlite3.ProgrammingError):
            index.db.execute("SELECT 1")
        broken_build = sqlite3.connect(":memory:")
        with patch("sqlite3.connect", return_value=broken_build):
            with self.assertRaises(KeyError):
                with SearchIndex.open([{}]):
                    self.fail("invalid document unexpectedly created an index")
        with self.assertRaises(sqlite3.ProgrammingError):
            broken_build.execute("SELECT 1")

    def test_artifacts_reject_tamper_foreign_scope_and_missing_queries(self):
        qs, docs = self.corpus["queries"][:2], self.corpus["documents"]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "pool.json"
            settings = {"top_k": 20}
            valid = {"q001": ["d001", "d002"], "q002": []}
            artifact = candidate_artifact(PINNED_SHA256, qs, settings, valid)
            write_json(path, artifact)
            self.assertEqual(load_candidates(path, PINNED_SHA256, qs, docs)["pools"], valid)
            with self.assertRaisesRegex(ValueError, "fingerprint"):
                load_candidates(path, PINNED_SHA256, qs[:1], docs)
            for wrong in (
                {"q001": []},
                {**valid, "q002": ["d001"]},
                {**valid, "q002": ["absent"]},
                {**valid, "q001": ["d001", "d001"]},
                {**valid, "q001": [{"id": "d001", "text": "foreign"}]},
            ):
                write_json(path, candidate_artifact(PINNED_SHA256, qs, settings, wrong))
                with self.assertRaises(ValueError):
                    load_candidates(path, PINNED_SHA256, qs, docs)
            artifact["pools"]["q001"].reverse()
            write_json(path, artifact)
            with self.assertRaisesRegex(ValueError, "fingerprint"):
                load_candidates(path, PINNED_SHA256, qs, docs)


class MetricTests(unittest.TestCase):
    def test_deterministic_metrics(self):
        self.assertEqual(retrieval_metrics(["wrong", "right"], {"right": 3})["mrr_at_10"], 0.5)
        self.assertEqual(retrieval_metrics(["right"], {"right": 3})["recall_at_10"], 1.0)
        self.assertEqual(reciprocal_rank_fusion([["a", "b"], ["b", "a"]]), ["a", "b"])
        self.assertLess(retrieval_metrics(["b", "a", "a"], {"a": 3, "b": 1})["ndcg_at_10"], 1)
        self.assertEqual(retrieval_metrics(["a"] * 20, {"a": 1, "b": 1})["recall_at_20"], 0.5)
        with self.assertRaises(ValueError):
            retrieval_metrics(["a"], {"a": 0})

    def test_denominators_with_failed_and_unavailable_judges(self):
        queries = {
            "a": {"relevant": {"z": 2}},
            "b": {"relevant": {"z": 3}},
            "c": {"relevant": {"z": 0}},
            "d": {"relevant": {}},
            "e": {"relevant": {}},
        }
        rows = [{"id": i, "attempted": True, "ranks": {}} for i in queries]
        rows[0].update(ranks={"judge": ["z"]}, judgment=judgment(["z"]))
        rows[2].update(ranks={"judge": []}, judgment=judgment([]))
        rows[3].update(ranks={"judge": ["z"]}, judgment=judgment(["z"]))
        aggregate = summarize(rows, queries, "judge")
        self.assertEqual(aggregate["full_scope"]["mrr_at_10"], 0.5)
        self.assertEqual(aggregate["successful_scope"]["mrr_at_10"], 1)
        self.assertEqual(aggregate["success_coverage"], 3 / 5)
        result = summarize_judgments(rows, queries, {"z": {"kind": "decision"}})
        self.assertEqual(result["answerability_accuracy_full"], 2 / 5)
        self.assertEqual(result["no_evidence_coverage"], 2 / 3)
        self.assertEqual(result["false_answerable_rate_observed"], 0.5)
        self.assertEqual(result["no_evidence_accuracy_full"], 1 / 3)
        all_failed = [dict(r, ranks={}, attempted=True) for r in [{"id": i} for i in queries]]
        self.assertEqual(summarize_judgments(all_failed, queries, {})["answerability_accuracy_full"], 0)
        unavailable = [dict(r, attempted=False) for r in all_failed]
        self.assertIsNone(summarize(unavailable, queries, "judge")["full_scope"]["recall_at_10"])
        self.assertIsNone(summarize_judgments(unavailable, queries, {})["answerability_accuracy_full"])
        self.assertIsNone(
            summarize_judgments(all_failed, queries, {}, supported=False)["no_evidence_accuracy_full"]
        )

    def test_only_explicit_query_candidate_relations_are_scored(self):
        corpus = load_corpus(CORPUS)
        q1, q2 = corpus["queries"][0], corpus["queries"][4]
        rows = []
        for q, predicted in ((q1, "decision"), (q2, "superseded")):
            j = judgment(["d004", "d005"])
            j["candidates"][0]["kind"] = predicted
            rows.append(
                {"id": q["id"], "attempted": True, "ranks": {"control": ["d004", "d005"]}, "judgment": j}
            )
        queries = {q["id"]: q for q in (q1, q2)}
        frozen = summarize_judgments(rows, queries, {})
        self.assertEqual(frozen["candidate_kind_unlabeled"], 4)
        self.assertEqual(frozen["candidate_kind_label_coverage"], 0)
        self.assertIsNone(frozen["candidate_kind_accuracy_observed"])
        self.assertIsNone(frozen["candidate_kind_accuracy_full"])

        q1["candidate_kinds"] = {"d004": "decision"}
        q2["candidate_kinds"] = {"d004": "superseded", "d005": "irrelevant"}
        validate_corpus(corpus)
        result = summarize_judgments(rows, queries, {})
        self.assertEqual(result["candidate_kind_labeled"], 3)
        self.assertEqual(result["candidate_kind_label_coverage"], 0.75)
        self.assertEqual(result["candidate_kind_unlabeled"], 1)
        self.assertEqual(result["candidate_kind_observed"], 3)
        self.assertEqual(result["candidate_kind_accuracy_observed"], 2 / 3)
        self.assertNotIn("candidate_kinds", public_query(q2))

    def test_scoped_cosine(self):
        docs = [{"id": "a", "project": "x"}, {"id": "b", "project": "y"}, {"id": "c", "project": "x"}]
        vectors = {k: normalized(v) for k, v in {"a": [2, 1], "b": [3, 0], "c": [0, 4]}.items()}
        self.assertEqual(vector_rank([1, 0], vectors, docs, "x"), ["a", "c"])
        with self.assertRaises(ValueError):
            vector_rank([4], vectors, docs, "x")


class ProtocolTests(unittest.TestCase):
    def test_embedding_adapters_normalize_reorder_and_reject_bad_batches(self):
        with http_mock(
            lambda p, b: (
                200,
                {"data": [{"index": 1, "embedding": [3, 4]}, {"index": 0, "embedding": [1, 0]}]},
            )
        ) as (url, calls):
            actual = EmbeddingClient("llama", url, "m").embed(["first", "second"])
            self.assertEqual(actual, [[1, 0], [0.6, 0.8]])
            self.assertEqual(calls[0][0], "/v1/embeddings")
        with http_mock(lambda p, b: (200, {"embeddings": [[1, 0]]})) as (url, calls):
            self.assertEqual(EmbeddingClient("ollama", url, "m").embed(["x"]), [[1, 0]])
            self.assertIs(calls[0][1]["truncate"], False)
        for vectors in ([], [[float("nan")]], [[0, 0]], [[True]], [[1], [0, 1]], [[]], [[1], [1]]):
            size = 2 if vectors == [[1], [0, 1]] else 1
            with (
                self.subTest(vectors=vectors),
                http_mock(lambda p, b: (200, {"embeddings": vectors})) as (url, _),
            ):
                with self.assertRaisesRegex(ProviderError, "embedding schema"):
                    EmbeddingClient("ollama", url, "m").embed(["x"] * size)
        for data in (
            [{"index": False, "embedding": [1]}],
            [{"index": 2, "embedding": [1]}],
            [{"index": 0, "embedding": [1], "truncated": True}],
        ):
            with http_mock(lambda p, b: (200, {"data": data})) as (url, _):
                with self.assertRaises(ProviderError):
                    EmbeddingClient("llama", url, "m").embed(["x"])

    def test_native_rerank_indices(self):
        docs = [{"id": "a", "text": "apples", "kind": "decision"}, {"id": "b", "text": "bananas"}]
        valid = [{"index": 1, "relevance_score": 3}, {"index": 0, "relevance_score": -2}]
        with http_mock(lambda p, b: (200, {"results": valid})) as (url, calls):
            actual = RerankClient("llama", url, "m").rerank("fruit", docs)
            self.assertEqual([r["id"] for r in actual], ["b", "a"])
            self.assertEqual(calls[0][1]["documents"], ["apples", "bananas"])
        for invalid in (
            valid[:1],
            [valid[0], valid[0]],
            [valid[0], dict(valid[1], index=-1)],
            [valid[0], dict(valid[1], relevance_score=float("inf"))],
        ):
            with http_mock(lambda p, b: (200, {"results": invalid})) as (url, _):
                with self.assertRaises(ProviderError):
                    RerankClient("llama", url, "m").rerank("q", docs)

    def test_judge_projection_and_completion(self):
        corpus = load_corpus(CORPUS)
        q = dict(corpus["queries"][0], private="extra")
        doc = dict(corpus["documents"][0], note="secret annotation")
        reply = json.dumps(judgment([doc["id"]]))
        for provider in ("ollama", "llama"):
            raw = (
                {"done": True, "done_reason": "stop", "message": {"content": reply}}
                if provider == "ollama"
                else {"choices": [{"finish_reason": "stop", "message": {"content": reply}}]}
            )
            with http_mock(lambda p, b: (200, raw)) as (url, calls):
                result, response = JudgeClient(provider, url, "m").judge(q, [doc])
                self.assertEqual(result, json.loads(reply))
                self.assertEqual(response, raw)
                evidence = json.loads(calls[0][1]["messages"][1]["content"])
                self.assertEqual(evidence, {"query": public_query(q), "documents": [public_document(doc)]})
        with http_mock(
            lambda p, b: (200, {"done": True, "done_reason": "length", "message": {"content": reply}})
        ) as (url, _):
            with self.assertRaisesRegex(ProviderError, "incomplete"):
                JudgeClient("ollama", url, "m").judge(q, [doc])

    def test_judge_schema_adversarial(self):
        j = judgment(["a", "b"])
        for bad in (
            dict(j, answerable=1),
            dict(j, kind="other"),
            dict(j, candidates=[]),
            dict(j, candidates=j["candidates"][:1] * 2),
            dict(j, candidates=judgment(["a", "foreign"])["candidates"]),
            dict(j, candidates=[j["candidates"][0], dict(j["candidates"][1], score=float("nan"))]),
            dict(j, candidates=[j["candidates"][0], dict(j["candidates"][1], score=4)]),
            dict(j, extra="not contract"),
        ):
            with self.assertRaises(ValueError):
                validate_judgment(bad, ["a", "b"])
        self.assertEqual(validate_judgment(judgment([]), []), judgment([]))

    def test_google_decisions_and_generate_protocol_with_mocked_transport(self):
        corpus = load_corpus(CORPUS)
        q, docs = corpus["queries"][0], corpus["documents"][:1]
        model = "fake"
        host = "https://generativelanguage.googleapis.com"
        answers = {
            "answerable": {"type": "noul", "noul": 0.66, "confidence": 0.66},
            "query_kind": {"type": "choice", "choice": "decision", "confidence": 0.7},
            "score_0": {"type": "score", "score": 2.5, "confidence": 0.6},
            "kind_0": {"type": "choice", "choice": "decision", "confidence": 0.8},
        }
        client = JudgeClient("google-decision", host, model)
        with patch.object(client, "post", return_value={"answers": answers}) as post:
            parsed, raw = client.judge(q, docs)
            self.assertTrue(parsed["answerable"])
            self.assertEqual(parsed["candidates"][0]["score"], 2.5)
            path, body = post.call_args.args
            self.assertEqual(path, "/v1beta/decisions")
            self.assertEqual(set(body["questions"]), set(answers))
            self.assertEqual(json.loads(body["input"])["documents"], [public_document(docs[0])])
            self.assertIn(docs[0]["id"], body["questions"]["score_0"]["instructions"])
        for wrong in (
            {k: v for k, v in answers.items() if k != "score_0"},
            dict(answers, extra={}),
            dict(answers, answerable={"type": "noul", "noul": 7, "confidence": 1}),
            dict(answers, score_0={"type": "score", "score": 2, "confidence": "high"}),
        ):
            with self.assertRaises((KeyError, ValueError)):
                read_decisions({"answers": wrong}, decision_questions(["d001"]), ["d001"])
        client = JudgeClient("google-generate", host, model)
        choices = [{"finishReason": "STOP", "content": {"parts": [{"text": json.dumps(judgment(["d001"]))}]}}]
        with patch.object(client, "post", return_value={"candidates": choices}) as post:
            parsed, _ = client.judge(q, docs)
            self.assertEqual(parsed, judgment(["d001"]))
            path, body = post.call_args.args
            self.assertEqual(path, "/v1beta/models/fake:generateContent")
            self.assertEqual(body["generationConfig"]["responseJsonSchema"], judge_schema())

    def test_transport_errors_redaction_and_origins(self):
        with patch.dict(os.environ, {"GEMINI_API_KEY": "test-key-value"}):
            for status, raw in ((401, b"test-key-value"), (200, b"bad json test-key-value")):
                with http_mock(lambda p, b: (status, raw)) as (url, _):
                    with self.assertRaises(ProviderError) as cm:
                        EmbeddingClient("ollama", url, "m").embed(["tiny"])
                    self.assertNotIn("test-key-value", str(cm.exception.raw))
        for provider, host in (
            ("llama", "http://192.0.2.1"),
            ("google-decision", "http://127.0.0.1"),
            ("ollama", "http://user:password@127.0.0.1"),
        ):
            with self.assertRaises(ValueError):
                JudgeClient(provider, host, "m")


class RunnerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def args(self, mode, *extra):
        return parser().parse_args(
            ["--mode", mode, "--output", str(self.root / "out.json"), *map(str, extra)]
        )

    def test_stalled_http_error_body_preserves_status_and_next_query(self):
        class StalledBody(io.BytesIO):
            def read(self, *args):
                raise TimeoutError("simulated stalled body")

        corpus = load_corpus(CORPUS)
        queries = corpus["queries"][:2]
        pools = {queries[0]["id"]: ["d001"], queries[1]["id"]: ["d026"]}
        path = self.root / "pools.json"
        write_json(path, candidate_artifact(PINNED_SHA256, queries, {}, pools))
        args = self.args("rerank", "--provider", "llama", "--model", "m", "--candidates", path, "--limit", 2)
        stalled = HTTPError("http://127.0.0.1", 502, "Bad Gateway", {}, StalledBody())
        good = io.BytesIO(b'{"results":[{"index":0,"relevance_score":1}]}')
        with patch("urllib.request.OpenerDirector.open", side_effect=[stalled, good]):
            run(args)
        saved = decode(Path(args.output).read_bytes())
        self.assertEqual(saved["error_queries"], 1)
        self.assertEqual(saved["query_results"][0]["error"], "HTTP 502")
        self.assertIn("TimeoutError", saved["query_results"][0]["trials"][0]["raw"])
        self.assertEqual(saved["query_results"][1]["ranks"]["rerank"], ["d026"])

    def test_embeddings_and_candidate_roundtrip(self):
        cache, pools = self.root / "vectors.json", self.root / "pools.json"

        def embed(path, body):
            return 200, {"embeddings": [[1, 2] for text in body["input"]]}

        with http_mock(embed) as (url, calls):
            a = self.args(
                "embed",
                "--provider",
                "ollama",
                "--endpoint",
                url,
                "--model",
                "m",
                "--model-revision",
                "v1",
                "--query-prefix",
                "q:",
                "--document-prefix",
                "d:",
                "--embeddings",
                cache,
                "--save-candidates",
                pools,
                "--batch-size",
                30,
                "--limit",
                3,
                "--top-k",
                2,
                "--repeats",
                2,
            )
            result = run(a)
            self.assertEqual(result["error_queries"], 0)
            self.assertEqual(result["project_scope_violations"], 0)
            self.assertEqual(result["document_encoding"]["dimension"], 2)
            self.assertTrue(calls[0][1]["input"][0].startswith("d:"))
            self.assertTrue(calls[-1][1]["input"][0].startswith("q:"))
            self.assertEqual(len(calls), 3 + 6)
            corpus = load_corpus(CORPUS)
            artifact = load_candidates(pools, PINNED_SHA256, corpus["queries"][:3], corpus["documents"])
            self.assertEqual(artifact["artifact_sha256"], result["exported_candidate_sha256"])
            self.assertTrue(run(a)["document_encoding"]["cache_hit"])
            self.assertEqual(len(calls), 3 + 12)
            a.query_prefix = "changed"
            with self.assertRaisesRegex(ValueError, "stale"):
                run(a)
        self.assertEqual(len(artifact["pools"]["q001"]), 2)

    def test_empty_pools_error_records_and_unavailable_google(self):
        corpus = load_corpus(CORPUS)
        queries = corpus["queries"][:4]
        file = self.root / "candidates.json"
        write_json(file, candidate_artifact(PINNED_SHA256, queries, {}, {q["id"]: [] for q in queries}))

        def response(path, body):
            evidence = json.loads(body["messages"][1]["content"])
            self.assertEqual(evidence["documents"], [])
            if evidence["query"]["text"] == queries[0]["text"]:
                return 200, {"done": True, "done_reason": "stop", "message": {"content": "not-json"}}
            return 200, {
                "done": True,
                "done_reason": "stop",
                "message": {"content": json.dumps(judgment([]))},
            }

        with http_mock(response) as (url, calls):
            a = self.args(
                "judge",
                "--provider",
                "ollama",
                "--model",
                "m",
                "--endpoint",
                url,
                "--candidates",
                file,
                "--limit",
                4,
            )
            result = run(a)
            self.assertEqual(len(calls), 4)
            self.assertEqual(result["error_queries"], 1)
            self.assertEqual(result["aggregate"]["judge"]["success_coverage"], 0.75)
            self.assertEqual(result["candidate_recall"], 0)
            self.assertEqual(result["judgment_metrics"]["no_evidence_observed"], 1)
            self.assertIn("raw", result["query_results"][0]["trials"][0])
        with patch.dict(os.environ, {"GEMINI_API_KEY": "", "GOOGLE_API_KEY": ""}):
            a = self.args(
                "judge", "--provider", "google-decision", "--model", "m", "--candidates", file, "--limit", 4
            )
            result = run(a)
            self.assertEqual(result["unavailable_queries"], 4)
            self.assertIsNone(result["aggregate"]["judge"]["full_scope"]["recall_at_10"])
            self.assertEqual(result["aggregate"]["control"]["successful"], 4)
            corpus["queries"][0]["text"] += " changed"
            alternate = self.root / "alternate.json"
            write_json(alternate, corpus)
            a.corpus = str(alternate)
            with self.assertRaisesRegex(ValueError, "pinned"):
                run(a)


if __name__ == "__main__":
    unittest.main()
