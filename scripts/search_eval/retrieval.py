"""Synthetic data boundaries, reference baselines and content-addressed artifacts."""

import hashlib
import json
import math
import os
import re
import sqlite3
import tempfile
from contextlib import closing, contextmanager
from datetime import datetime
from pathlib import Path

KINDS = ("decision", "proposal", "superseded", "unresolved", "irrelevant")
DOCUMENT_FIELDS = ("id", "session_id", "project", "timestamp", "text")
CORPUS = Path(__file__).with_name("corpus.json")
PINNED_SHA256 = "fc492049be1ce1c0b8678b7d208b72d644c1c7a198a886298e22b5b22a23d5e0"


def unique_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON object key")
        result[key] = value
    return result


def decode(source):
    return json.loads(source, object_pairs_hook=unique_keys)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(value):
    return digest(
        json.dumps(value, ensure_ascii=False, allow_nan=False, sort_keys=True, separators=(",", ":")).encode()
    )


def write_json(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False) as handle:
        json.dump(data, handle, ensure_ascii=False, allow_nan=False, indent=2)
        handle.write("\n")
    os.replace(handle.name, path)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def strings(values):
    return all(isinstance(v, str) and v.strip() for v in values)


def validate_corpus(corpus):
    require(
        isinstance(corpus, dict) and corpus.get("synthetic") is True, "only synthetic corpora are accepted"
    )
    projects = corpus.get("projects")
    require(
        isinstance(projects, list) and projects and strings(projects) and len(set(projects)) == len(projects),
        "invalid projects",
    )
    for field in ("documents", "queries"):
        records = corpus.get(field)
        require(isinstance(records, list) and records, f"missing {field}")
        require(all(isinstance(r, dict) and strings([r.get("id")]) for r in records), f"invalid {field} IDs")
        require(len({r["id"] for r in records}) == len(records), f"duplicate {field} IDs")
    docs = {d["id"]: d for d in corpus["documents"]}
    sessions = {}
    for d in docs.values():
        require(strings(d.get(f) for f in DOCUMENT_FIELDS), "invalid document")
        require(d["kind"] in KINDS and d["project"] in projects, "unknown document kind or project")
        require(
            sessions.setdefault(d["session_id"], d["project"]) == d["project"], "inconsistent session project"
        )
        time = datetime.fromisoformat(d["timestamp"].replace("Z", "+00:00"))
        require(time.utcoffset() is not None, "timestamps must carry a timezone")
    for q in corpus["queries"]:
        require(strings([q.get("text"), q.get("category")]), "invalid query")
        require(q.get("project") is None or q["project"] in projects, "unknown query project")
        require("expected_kind" not in q or q["expected_kind"] in KINDS, "unknown query kind")
        require(isinstance(q.get("relevant"), dict), "invalid graded reference map")
        candidate_kinds = q.get("candidate_kinds", {})
        require(isinstance(candidate_kinds, dict), "invalid candidate relation map")
        for kind in candidate_kinds.values():
            require(kind in KINDS, "unknown candidate relation")
        for grade in q["relevant"].values():
            require(type(grade) is int and 0 <= grade <= 3, "invalid graded reference")
        for doc_id in q["relevant"].keys() | candidate_kinds.keys():
            require(doc_id in docs, "unknown reference document")
            require(
                not q.get("project") or docs[doc_id]["project"] == q["project"],
                "reference outside query project",
            )
    return corpus


def load_corpus(path: str) -> dict:
    return validate_corpus(decode(Path(path).read_bytes()))


def public_query(q):
    return {k: q[k] for k in ("text", "project") if k in q}


def public_document(d):
    return {k: d[k] for k in DOCUMENT_FIELDS}


class SearchIndex:
    @classmethod
    @contextmanager
    def open(cls, documents):
        with closing(sqlite3.connect(":memory:")) as db:
            yield cls(db, documents)

    def __init__(self, db, documents):
        self.db = db
        self.db.execute("CREATE TABLE docs(id TEXT, session TEXT, project TEXT, stamp REAL, body TEXT)")
        self.db.executemany(
            "INSERT INTO docs VALUES (?,?,?,?,?)",
            [
                (
                    d["id"],
                    d["session_id"],
                    d["project"],
                    datetime.fromisoformat(d["timestamp"].replace("Z", "+00:00")).timestamp(),
                    d["text"],
                )
                for d in documents
            ],
        )
        self.db.execute("CREATE VIRTUAL TABLE lexical USING fts5(body, tokenize='trigram')")
        self.db.execute("INSERT INTO lexical(rowid,body) SELECT rowid,body FROM docs")

    def literal(self, q):
        if not q["text"]:
            return []
        sql = """SELECT id FROM docs d WHERE (? IS NULL OR project=?) AND instr(lower(body),lower(?))>0
                 ORDER BY (SELECT max(stamp) FROM docs WHERE session=d.session) DESC, session, rowid"""
        return [r[0] for r in self.db.execute(sql, (q.get("project"), q.get("project"), q["text"]))]

    def lexical(self, q):
        terms = re.findall(r"\w+", q["text"].lower())
        grams = sorted({word[i : i + 3] for word in terms for i in range(len(word) - 2)})
        if not grams:
            return self.literal(q)
        expression = " OR ".join(f'"{g}"' for g in grams)
        sql = """SELECT d.id FROM lexical JOIN docs d ON d.rowid=lexical.rowid
                 WHERE lexical MATCH ? AND (? IS NULL OR d.project=?) ORDER BY bm25(lexical), d.id"""
        return [r[0] for r in self.db.execute(sql, (expression, q.get("project"), q.get("project")))]


def normalized(vector, dimension=None):
    require(
        isinstance(vector, list) and vector and (dimension is None or len(vector) == dimension),
        "invalid embedding dimension",
    )
    require(
        all(type(x) in (int, float) and math.isfinite(x) for x in vector), "nonfinite or nonnumeric embedding"
    )
    norm = math.hypot(*vector)
    require(math.isfinite(norm) and norm > 0, "invalid embedding norm")
    return [x / norm for x in vector]


def vector_rank(query_vector, vectors, documents, project):
    q = normalized(query_vector, len(next(iter(vectors.values()))))
    eligible = (d["id"] for d in documents if project is None or d["project"] == project)
    return sorted(eligible, key=lambda i: (-sum(a * b for a, b in zip(q, vectors[i])), i))


def candidate_artifact(corpus_sha, queries, settings, pools):
    content = {
        "version": 1,
        "corpus_sha256": corpus_sha,
        "query_set_sha256": fingerprint(queries),
        "settings": settings,
        "settings_sha256": fingerprint(settings),
        "pools": pools,
    }
    return dict(content, artifact_sha256=fingerprint(content))


def load_candidates(path, corpus_sha, queries, documents):
    artifact = decode(Path(path).read_bytes())
    keys = {
        "version",
        "corpus_sha256",
        "query_set_sha256",
        "settings",
        "settings_sha256",
        "pools",
        "artifact_sha256",
    }
    require(isinstance(artifact, dict) and set(artifact) == keys, "unexpected candidate artifact shape")
    pools, settings = artifact["pools"], artifact["settings"]
    require(
        artifact == candidate_artifact(corpus_sha, queries, settings, pools), "candidate fingerprint mismatch"
    )
    require(
        isinstance(pools, dict) and set(pools) == {q["id"] for q in queries}, "incomplete candidate query set"
    )
    docs = {d["id"]: d for d in documents}
    for q in queries:
        ids = pools[q["id"]]
        require(
            isinstance(ids, list) and all(isinstance(i, str) and i in docs for i in ids),
            "invalid candidate ID",
        )
        require(len(ids) == len(set(ids)), "duplicate candidate")
        require(
            all(not q.get("project") or q["project"] == docs[i]["project"] for i in ids),
            "candidate scope violation",
        )
    return artifact
