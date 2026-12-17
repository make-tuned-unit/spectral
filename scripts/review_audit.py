"""Explore familiarity and rank changes after scoring. No ranking decisions here."""
import argparse
import json
import statistics
from pathlib import Path

from beir_replay import DATA, extract, metrics, require
from review_replay import TRAIN_COUNTS, normalized, reader_input, read_trace


def overlap(tokens, candidates):
    """Highest word-set Jaccard similarity, independent of the ranker's stemming."""
    return max((len(tokens & other) / len(tokens | other) for other in candidates if other),
               default=0.0)


def summarize(cases):
    def mean(key):
        return round(statistics.mean(c[key] for c in cases), 7) if cases else None

    return {"count": len(cases), "passage": mean("base"), "reviewed": mean("score"),
            "wins": sum(c["score"] > c["base"] for c in cases),
            "losses": sum(c["score"] < c["base"] for c in cases)}


def audit(data_dir, runs, name):
    docs, qs, train = extract(data_dir, name, "train", TRAIN_COUNTS[name])
    _, _, labels = extract(data_dir, name, "test", DATA[name][2])
    history = list(train)
    doc_ids = sorted(docs)
    data = reader_input(docs, qs, train, list(labels), False)
    familiar = {d for row in train.values() for d, g in row.items() if g > 0}
    words = [set(normalized(qs[q]["text"]).split()) for q in train]
    lines = (runs / f"{name}-test.jsonl").read_text().splitlines()
    require(len(lines) == len(labels), "missing traces")
    cases = []
    for line, (q, grades) in zip(lines, labels.items()):
        trace = json.loads(line)
        ranks, _ = read_trace(trace, data, q, doc_ids)
        before = ranks["passage"][:10]
        after = ranks["reviewed"][:10]
        details = {doc_ids[d]: (rank, position, refs)
                   for position, (d, rank, _, _, refs) in enumerate(trace["trace"], 1)}
        require(q not in docs, "audit expects disjoint question and document IDs")
        rows = []
        for doc in after + [d for d in before if d not in after]:
            # A top-ten Passage hit can fall outside the saved top 101.
            # Missing evidence in the trace is different from no support.
            if doc not in details:
                require(doc in before and len(details) == 101, "incomplete trace")
                rows.append([doc, before.index(doc) + 1, None, grades.get(doc, 0), None])
                continue
            rank, position, refs = details[doc]
            if doc in before:
                require(rank == before.index(doc) + 1, "rank mismatch")
            rows.append([doc, rank, position,
                         grades.get(doc, 0), [[history[i], round(s, 4)] for i, s in refs]])
        cases.append({
            "id": q,
            "base": metrics(ranks["passage"], grades)["ndcg@10"],
            "score": metrics(ranks["reviewed"], grades)["ndcg@10"],
            "familiar": any(d in familiar and g > 0 for d, g in grades.items()),
            "overlap": overlap(set(normalized(qs[q]["text"]).split()), words),
            "rows": rows,
        })
    summary = {"all": summarize(cases)}
    for key, fn in [("seen_source", lambda c: c["familiar"]),
                    ("new_sources", lambda c: not c["familiar"]),
                    ("word_overlap_under_half", lambda c: c["overlap"] < 0.5),
                    ("word_overlap_at_least_half", lambda c: c["overlap"] >= 0.5)]:
        summary[key] = summarize([c for c in cases if fn(c)])
    return summary, cases


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--data", type=Path, required=True)
    p.add_argument("--runs", type=Path, required=True)
    p.add_argument("--html", type=Path)
    args = p.parse_args()
    scores = json.loads((args.runs / "review-results.json").read_text())
    summary, cases = {}, {}
    for name in TRAIN_COUNTS:
        summary[name], cases[name] = audit(args.data, args.runs, name)
        for method in ("passage", "reviewed"):
            require(summary[name]["all"][method] == scores[name]["means"][method]["ndcg@10"],
                    "audit and scorecard disagree")
    (args.runs / "review-audit.json").write_text(json.dumps(summary, indent=2) + "\n")
    if args.html:
        template = Path(__file__).with_name("review_audit.html").read_text()
        values = json.dumps(cases, separators=(",", ":")).replace("<", "\\u003c")
        require(template.count("__CASES__") == 1, "missing data placeholder")
        args.html.write_text(template.replace("__CASES__", values))


if __name__ == "__main__":
    main()
