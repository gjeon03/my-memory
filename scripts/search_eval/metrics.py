"""Ranking and judgment metrics. Unobserved denominators return None."""

import math
from statistics import mean

METRICS = ("recall_at_10", "recall_at_20", "mrr_at_10", "ndcg_at_10")


def reciprocal_rank_fusion(rankings: list[list[str]], k: int = 60) -> list[str]:
    if k < 0:
        raise ValueError("RRF k must be nonnegative")
    scores: dict[str, float] = {}
    for ranked in rankings:
        for position, item in enumerate(dict.fromkeys(ranked), 1):
            scores[item] = scores.get(item, 0.0) + 1 / (k + position)
    return sorted(scores, key=lambda item: (-scores[item], item))


def retrieval_metrics(ranked: list[str], relevant: dict[str, int]) -> dict[str, float]:
    ranked = list(dict.fromkeys(ranked))
    positive = {item for item, grade in relevant.items() if grade > 0}
    if not positive:
        raise ValueError("retrieval metrics require at least one relevant document")
    grades = [relevant.get(item, 0) for item in ranked[:10]]
    ideal = sorted(relevant.values(), reverse=True)[:10]

    def dcg(values):
        return sum((2**grade - 1) / math.log2(index + 2) for index, grade in enumerate(values))

    return {
        "recall_at_10": len(positive.intersection(ranked[:10])) / len(positive),
        "recall_at_20": len(positive.intersection(ranked[:20])) / len(positive),
        "mrr_at_10": next((1 / i for i, grade in enumerate(grades, 1) if grade), 0.0),
        "ndcg_at_10": dcg(grades) / dcg(ideal),
    }


def ratio(n, d):
    return n / d if d else None


def summarize(rows, queries, method):
    evidence = [row for row in rows if any(queries[row["id"]]["relevant"].values())]
    ok = [row for row in rows if method in row.get("ranks", {})]
    measured = [
        retrieval_metrics(row["ranks"][method], queries[row["id"]]["relevant"])
        for row in evidence
        if method in row.get("ranks", {})
    ]
    attempted = any(row.get("attempted") for row in rows)
    return {
        "queries": len(rows),
        "answerable": len(evidence),
        "no_evidence": len(rows) - len(evidence),
        "successful": len(ok),
        "success_coverage": ratio(len(ok), len(rows)),
        "success_answerable": len(measured),
        "successful_scope": {key: mean(m[key] for m in measured) if measured else None for key in METRICS},
        "full_scope": {
            key: ratio(sum(m[key] for m in measured), len(evidence)) if attempted or ok else None
            for key in METRICS
        },
    }


def summarize_judgments(rows, queries, documents, supported=True):
    attempted = supported and any(r.get("attempted") for r in rows)
    observed = [r for r in rows if "judgment" in r]
    no_gold = {r["id"] for r in rows if not any(queries[r["id"]]["relevant"].values())}
    negative_obs = [r for r in observed if r["id"] in no_gold]
    false_positive = sum(r["judgment"]["answerable"] for r in negative_obs)
    correct = sum(r["judgment"]["answerable"] == (r["id"] not in no_gold) for r in observed)
    kind_rows = [r for r in observed if queries[r["id"]].get("expected_kind")]
    kind_correct = sum(r["judgment"]["kind"] == queries[r["id"]]["expected_kind"] for r in kind_rows)
    kind_total = sum(bool(queries[r["id"]].get("expected_kind")) for r in rows)
    candidate_total = candidate_labeled = candidate_observed = candidate_correct = 0
    for row in rows:
        labels = queries[row["id"]].get("candidate_kinds", {})
        candidates = row.get("ranks", {}).get("control", [])
        candidate_total += len(candidates)
        candidate_labeled += sum(doc_id in labels for doc_id in candidates)
        for candidate in row.get("judgment", {}).get("candidates", []):
            doc_id = candidate["id"]
            if doc_id in labels:
                candidate_observed += 1
                candidate_correct += candidate["kind"] == labels[doc_id]
    return {
        "observed": len(observed),
        "total": len(rows),
        "coverage": ratio(len(observed), len(rows)),
        "answerability_correct": correct,
        "answerability_accuracy_observed": ratio(correct, len(observed)),
        "answerability_accuracy_full": ratio(correct, len(rows)) if attempted else None,
        "no_evidence_total": len(no_gold),
        "no_evidence_observed": len(negative_obs),
        "no_evidence_coverage": ratio(len(negative_obs), len(no_gold)),
        "false_answerable": false_positive,
        "false_answerable_rate_observed": ratio(false_positive, len(negative_obs)),
        "no_evidence_accuracy_full": ratio(len(negative_obs) - false_positive, len(no_gold))
        if attempted
        else None,
        "query_kind_correct": kind_correct,
        "query_kind_observed": len(kind_rows),
        "query_kind_total": kind_total,
        "query_kind_accuracy_observed": ratio(kind_correct, len(kind_rows)),
        "query_kind_accuracy_full": ratio(kind_correct, kind_total) if attempted else None,
        "candidate_kind_total": candidate_total,
        "candidate_kind_labeled": candidate_labeled,
        "candidate_kind_unlabeled": candidate_total - candidate_labeled,
        "candidate_kind_label_coverage": ratio(candidate_labeled, candidate_total),
        "candidate_kind_correct": candidate_correct,
        "candidate_kind_observed": candidate_observed,
        "candidate_kind_coverage": ratio(candidate_observed, candidate_labeled),
        "candidate_kind_accuracy_observed": ratio(candidate_correct, candidate_observed),
        "candidate_kind_accuracy_full": ratio(candidate_correct, candidate_labeled) if attempted else None,
    }
