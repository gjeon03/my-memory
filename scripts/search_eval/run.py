"""Run a synthetic search experiment and persist comparable results."""

import argparse
import json
import math
import os
import sys
import time
from contextlib import nullcontext
from pathlib import Path

from .adapters import EmbeddingClient, JudgeClient, ProviderError, RerankClient, redact
from .metrics import reciprocal_rank_fusion, summarize, summarize_judgments
from .retrieval import (
    CORPUS,
    PINNED_SHA256,
    SearchIndex,
    candidate_artifact,
    decode,
    digest,
    fingerprint,
    load_candidates,
    normalized,
    public_document,
    public_query,
    require,
    validate_corpus,
    vector_rank,
    write_json,
)


def parser():
    p = argparse.ArgumentParser(
        description=__doc__,
        epilog=(
            "Modes: baseline uses no provider; embed accepts llama/ollama; rerank accepts llama; judge accepts "
            "llama/ollama/google-decision/google-generate. Rerank and judge require --candidates. "
            "Google requires the pinned synthetic corpus, official endpoint and an environment API key."
        ),
    )
    p.add_argument("--mode", choices=["baseline", "embed", "rerank", "judge"], required=True)
    p.add_argument("--corpus", default=str(CORPUS))
    p.add_argument("--output", required=True)
    p.add_argument("--provider", choices=["llama", "ollama", "google-decision", "google-generate"])
    p.add_argument("--model")
    p.add_argument(
        "--model-revision", help="Immutable weight revision/digest. Required for persistent embedding caches."
    )
    p.add_argument("--endpoint", help="Bare HTTP loopback origin or official HTTPS Google origin.")
    p.add_argument("--query-prefix", default="")
    p.add_argument("--document-prefix", default="")
    p.add_argument("--embeddings", help="Read or create these normalized document vectors in embed mode.")
    p.add_argument("--candidates", help="Read a fingerprinted candidate artifact in rerank or judge mode.")
    p.add_argument("--save-candidates", help="Export lexical (baseline) or hybrid RRF (embed) pools.")
    p.add_argument(
        "--top-k", type=int, default=20, help="Export up to this many hits per query (default 20)."
    )
    p.add_argument("--limit", type=int, help="Use the first N queries in the frozen order.")
    p.add_argument("--batch-size", type=int, default=8, help="Documents per embedding request (default 8).")
    p.add_argument(
        "--repeats", type=int, default=1, help="Repeat each query sequentially. First trial determines rank."
    )
    p.add_argument("--timeout", type=float, default=120, help="Socket timeout in seconds per request.")
    p.add_argument("--keep-alive", default="2m", help="Ollama model keep_alive (default 2m).")
    return p


def configuration(a):
    modes = {
        "baseline": [None],
        "embed": ["llama", "ollama"],
        "rerank": ["llama"],
        "judge": ["ollama", "llama", "google-decision", "google-generate"],
    }
    require(a.provider in modes[a.mode], "invalid mode/provider combination")
    require(a.mode == "baseline" or bool(a.model and a.model.strip()), "--model is required")
    require(
        not a.embeddings or (a.mode == "embed" and a.model_revision),
        "--embeddings requires embed mode and --model-revision",
    )
    require(
        bool(a.candidates) == (a.mode in ("rerank", "judge")),
        "--candidates is required only for judge and rerank",
    )
    require(
        not a.save_candidates or a.mode in ("baseline", "embed"), "candidate export requires retrieval mode"
    )
    require(a.limit is None or a.limit > 0, "--limit must be positive")
    require(
        min(a.top_k, a.batch_size, a.repeats, a.timeout) > 0 and math.isfinite(a.timeout),
        "counts and timeout must be positive",
    )
    paths = [
        Path(p).resolve() for p in (a.output, a.corpus, a.embeddings, a.candidates, a.save_candidates) if p
    ]
    require(len(paths) == len(set(paths)), "artifact paths must be distinct")
    if a.mode != "baseline" and a.endpoint is None:
        a.endpoint = {"llama": "http://127.0.0.1:8080", "ollama": "http://127.0.0.1:11434"}.get(
            a.provider, "https://generativelanguage.googleapis.com"
        )


def get_vectors(a, client, docs, corpus_sha):
    identity = {
        "version": 1,
        "corpus_sha256": corpus_sha,
        "provider": a.provider,
        "model": a.model,
        "model_revision": a.model_revision,
        "endpoint": a.endpoint,
        "document_prefix": a.document_prefix,
        "query_prefix": a.query_prefix,
        "normalization": "l2",
    }
    hit = a.embeddings and Path(a.embeddings).exists()
    batches = []
    start = time.perf_counter()
    if hit:
        cache = decode(Path(a.embeddings).read_bytes())
        require(
            cache["identity"] == identity and cache["identity_sha256"] == fingerprint(identity),
            "stale embedding identity",
        )
        vectors = cache["vectors"]
        require(cache["vectors_sha256"] == fingerprint(vectors), "embedding payload fingerprint mismatch")
        require(
            isinstance(vectors, dict) and set(vectors) == {d["id"] for d in docs},
            "incomplete embedding cache",
        )
        dim = cache["dimension"]
        require(type(dim) is int and dim > 0, "invalid cache dimension")
        vectors = {i: normalized(v, dim) for i, v in vectors.items()}
    else:
        vectors = {}
        dim = None
        for position in range(0, len(docs), a.batch_size):
            batch = docs[position : position + a.batch_size]
            tick = time.perf_counter()
            values = client.embed([a.document_prefix + d["text"] for d in batch])
            batches.append(time.perf_counter() - tick)
            for d, value in zip(batch, values):
                if dim is not None and dim != len(value):
                    raise ProviderError("embedding schema: dimension changed between document batches")
                dim = len(value)
                vectors[d["id"]] = value
        if a.embeddings:
            write_json(
                a.embeddings,
                {
                    "identity": identity,
                    "identity_sha256": fingerprint(identity),
                    "dimension": dim,
                    "vectors": vectors,
                    "vectors_sha256": fingerprint(vectors),
                },
            )
    return vectors, {
        "dimension": dim,
        "cache_hit": bool(hit),
        "batch_seconds": batches,
        "prepare_seconds": time.perf_counter() - start,
        "identity": identity,
    }


def run(a):
    configuration(a)
    source = Path(a.corpus).read_bytes()
    corpus_sha = digest(source)
    corpus = validate_corpus(decode(source))
    cloud = a.provider in ("google-decision", "google-generate")
    require(
        not cloud or corpus_sha == PINNED_SHA256, "Google requires the pinned repository synthetic corpus"
    )
    public_docs = [public_document(d) for d in corpus["documents"]]
    resources = SearchIndex.open(public_docs) if a.mode in ("baseline", "embed") else nullcontext()
    with resources as index:
        return evaluate(a, corpus, corpus_sha, public_docs, index)


def evaluate(a, corpus, corpus_sha, public_docs, index):
    queries = corpus["queries"][: a.limit]
    qmap = {q["id"]: q for q in queries}
    docs = corpus["documents"]
    dmap = {d["id"]: d for d in docs}
    fixed = load_candidates(a.candidates, corpus_sha, queries, docs) if a.candidates else None
    output = {
        "version": 1,
        "configuration": vars(a).copy(),
        "corpus_sha256": corpus_sha,
        "query_set_sha256": fingerprint(queries),
        "candidate_artifact_sha256": fixed and fixed["artifact_sha256"],
        "query_results": [],
    }
    unavailable = a.provider in ("google-decision", "google-generate") and not (
        os.environ.get("GEMINI_API_KEY") or os.environ.get("GOOGLE_API_KEY")
    )
    client = None
    prep_error = None
    if a.mode != "baseline":
        cls = {"judge": JudgeClient, "embed": EmbeddingClient, "rerank": RerankClient}[a.mode]
        client = cls(a.provider, a.endpoint, a.model, a.timeout, a.keep_alive)
    if a.mode == "embed":
        try:
            vectors, output["document_encoding"] = get_vectors(a, client, public_docs, corpus_sha)
        except ProviderError as exc:
            prep_error = str(exc)
            output["document_encoding_error"] = {"message": prep_error, "raw": exc.raw}
    for q in queries:
        row = {"id": q["id"], "category": q["category"], "ranks": {}, "trials": [], "attempted": False}
        output["query_results"].append(row)
        if fixed:
            ids = fixed["pools"][q["id"]]
            row["ranks"]["control"] = ids
            relevant = {i for i, g in q["relevant"].items() if g > 0}
            row["candidate_recall"] = len(relevant.intersection(ids)) / len(relevant) if relevant else None
        if unavailable:
            row["unavailable"] = "Google credentials unavailable"
            continue
        row["attempted"] = True
        if prep_error:
            row["error"] = prep_error
            continue
        query = public_query(q)
        for rep in range(a.repeats):
            trial = {}
            row["trials"].append(trial)
            tick = time.perf_counter()
            try:
                if a.mode == "baseline":
                    literal = index.literal(query)
                    trial["literal_seconds"] = time.perf_counter() - tick
                    tick_lex = time.perf_counter()
                    ranks = {"literal": literal, "lexical": index.lexical(query)}
                    trial["lexical_seconds"] = time.perf_counter() - tick_lex
                elif a.mode == "embed":
                    (value,) = client.embed([a.query_prefix + q["text"]])
                    trial["query_embedding_seconds"] = time.perf_counter() - tick
                    rank_tick = time.perf_counter()
                    dense = vector_rank(value, vectors, public_docs, q.get("project"))
                    lexical = index.lexical(query)
                    ranks = {"dense": dense, "hybrid": reciprocal_rank_fusion([lexical, dense])}
                    trial["retrieval_seconds"] = time.perf_counter() - rank_tick
                elif a.mode == "rerank":
                    scored = client.rerank(q["text"], [public_document(dmap[i]) for i in ids])
                    ranks = {"rerank": [r["id"] for r in scored]}
                    trial["scored"] = scored
                else:
                    judgment, raw = client.judge(query, [public_document(dmap[i]) for i in ids])
                    ranks = {
                        "judge": [
                            c["id"]
                            for c in sorted(
                                judgment["candidates"], key=lambda c: (-c["score"], ids.index(c["id"]))
                            )
                        ]
                    }
                    trial["raw"] = raw
                    if rep == 0:
                        row["judgment"] = judgment
                if rep == 0:
                    row["ranks"].update(ranks)
            except (ProviderError, ValueError) as exc:
                trial["error"] = redact(str(exc))
                if isinstance(exc, ProviderError):
                    trial["raw"] = exc.raw
                if rep == 0:
                    row["error"] = trial["error"]
            finally:
                trial["seconds"] = time.perf_counter() - tick
    rows = output["query_results"]
    methods = {
        "baseline": ["literal", "lexical"],
        "embed": ["dense", "hybrid"],
        "rerank": ["control", "rerank"],
        "judge": ["control", "judge"],
    }[a.mode]
    output["aggregate"] = {m: summarize(rows, qmap, m) for m in methods}
    if fixed:
        recalls = [r["candidate_recall"] for r in rows if r["candidate_recall"] is not None]
        output["candidate_recall"] = sum(recalls) / len(recalls) if recalls else None
    output["by_category"] = {
        cat: {m: summarize([r for r in rows if r["category"] == cat], qmap, m) for m in methods}
        for cat in sorted({q["category"] for q in queries})
    }
    output["judgment_metrics"] = summarize_judgments(rows, qmap, dmap, a.mode == "judge")
    output["error_queries"] = sum("error" in r for r in rows)
    output["error_trials"] = sum("error" in t for r in rows for t in r["trials"])
    output["unavailable_queries"] = sum("unavailable" in r for r in rows)
    output["project_scope_violations"] = sum(
        bool(qmap[r["id"]].get("project")) and dmap[i]["project"] != qmap[r["id"]]["project"]
        for r in rows
        for ranked in r["ranks"].values()
        for i in ranked
    )
    if a.save_candidates and not output["error_queries"]:
        method = "lexical" if a.mode == "baseline" else "hybrid"
        settings = {
            "method": method,
            "top_k": a.top_k,
            "model": a.model,
            "provider": a.provider,
            "revision": a.model_revision,
            "query_prefix": a.query_prefix,
            "document_prefix": a.document_prefix,
            "rrf_k": 60 if method == "hybrid" else None,
        }
        pools = {r["id"]: r["ranks"][method][: a.top_k] for r in rows}
        artifact = candidate_artifact(corpus_sha, queries, settings, pools)
        write_json(a.save_candidates, artifact)
        output["exported_candidate_sha256"] = artifact["artifact_sha256"]
    write_json(a.output, output)
    return output


def main():
    p = parser()
    a = p.parse_args()
    try:
        output = run(a)
    except (ValueError, KeyError, TypeError, OSError) as exc:
        p.exit(2, f"evaluation configuration or artifact error: {redact(str(exc))}\n")
    print(
        json.dumps(
            {
                key: output[key]
                for key in (
                    "corpus_sha256",
                    "query_set_sha256",
                    "error_queries",
                    "error_trials",
                    "unavailable_queries",
                )
            }
        )
    )
    return int(bool(output["error_queries"] or output["error_trials"] or output["unavailable_queries"]))


if __name__ == "__main__":
    sys.exit(main())
