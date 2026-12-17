"""Conversation search on ordinary notes, against the default turn.

Protocol: docs/internal/conversations-on-notes-prereg-2026-12-16.md

    python3 scripts/notes_turns.py prepare --data ZIPS --out DIR [--split test]
    cargo run --release -p spectral --example notes_turns -- DIR/scifact.json > RUNS/scifact.jsonl
    cargo run --release -p spectral --example notes_turns -- DIR/nfcorpus.json > RUNS/nfcorpus.jsonl
    python3 scripts/notes_turns.py score --out DIR --runs RUNS

At the default turn's own budget, up to 40 notes and no byte limit
(docs/internal/notes-same-budget-prereg-2026-12-17.md), run the reader with
`same-budget` after the collection, then score with `--same-budget`.

ZIPS holds the BEIR archives that scripts/beir_replay.py verifies. The
reader sees documents and queries only. Judgments stay in DIR/*.qrels.json.
"""

import argparse
import hashlib
import json
import math
import random
import statistics
import zipfile
from pathlib import Path

# SHA-256, documents, and for each split its qrels file and query count.
DATA = {
    "scifact": (
        "536e14446a0ba56ed1398ab1055f39fe852686ecad24a6306c80c490fa8e0165",
        5183,
        {"development": ("train", 809), "test": ("test", 300)},
    ),
    "nfcorpus": (
        "efe5be03f8c5b86a5870102d0599d227c8c6e2484328e68c6522560385671b0b",
        3633,
        {"development": ("dev", 324), "test": ("test", 323)},
    ),
}
BUDGET = 6000
LIMIT = 40
DRAWS = 10000
SEED = 20261216
METHODS = ("v1", "v2")
SAME_SEED = 20261217
SAME_METHODS = ("v1", "v2", "v2_40")


def require(check, message):
    if not check:
        raise ValueError(message)


def read(path, name, split, data=DATA):
    expected, size, splits = data[name]
    qrels_name, count = splits[split]
    require(hashlib.sha256(path.read_bytes()).hexdigest() == expected, f"unexpected archive for {name}")
    with zipfile.ZipFile(path) as z:
        docs = {}
        for row in map(json.loads, z.open(f"{name}/corpus.jsonl")):
            require(row["_id"] not in docs, "duplicate document ID")
            docs[row["_id"]] = (row.get("title") or "", row["text"])
        queries = {row["_id"]: row["text"] for row in map(json.loads, z.open(f"{name}/queries.jsonl"))}
        lines = z.read(f"{name}/qrels/{qrels_name}.tsv").decode().splitlines()
    require(lines[0].split() == ["query-id", "corpus-id", "score"], "bad qrels header")
    qrels = {}
    for line in lines[1:]:
        q, d, grade = line.split()
        require(q in queries and d in docs, "judgment for an unknown query or document")
        require(qrels.setdefault(q, {}).setdefault(d, int(grade)) == int(grade), "conflicting qrels")
    require(len(docs) == size and len(qrels) == count, "incomplete split")
    require(all(max(row.values()) > 0 for row in qrels.values()), "no positive qrels")
    qids = sorted(qrels)
    collection = {
        "documents": [[d, *docs[d]] for d in sorted(docs)],
        "queries": [[q, queries[q]] for q in qids],
    }
    return collection, {q: qrels[q] for q in qids}


def cost(collection):
    """A note costs its UTF-8 length plus one byte, as in conversation search."""
    return {d: len(f"{title}\n\n{text}".encode()) + 1 for d, title, text in collection["documents"]}


def fit(keys, costs, budget=BUDGET, limit=LIMIT):
    """Skip what does not fit and continue, the rule conversation search uses."""
    room, kept = budget, []
    for key in keys:
        if costs[key] <= room:
            room -= costs[key]
            kept.append(key)
            if len(kept) == limit:
                break
    return kept


def ndcg(keys, grades, depth=10):
    gain = sum((2 ** grades.get(k, 0) - 1) / math.log2(i + 2) for i, k in enumerate(keys[:depth]))
    ideal = sorted(grades.values(), reverse=True)[:depth]
    best = sum((2 ** g - 1) / math.log2(i + 2) for i, g in enumerate(ideal))
    return gain / best if best else 0.0


def interval(differences, draws=DRAWS, seed=SEED):
    rng = random.Random(seed)
    n = len(differences)
    means = sorted(sum(differences[rng.randrange(n)] for _ in range(n)) / n for _ in range(draws))
    return means[int(0.025 * draws)], means[int(0.975 * draws) - 1]


def score(collection, qrels, rows):
    require([r["q"] for r in rows] == [q for q, _ in collection["queries"]], "rows do not match the queries")
    costs = cost(collection)
    found = {m: [] for m in METHODS}
    extra = {m: {k: [] for k in ("all", "ndcg", "hits", "bytes", "ms")} for m in METHODS}
    for row in rows:
        grades = qrels[row["q"]]
        relevant = {d for d, g in grades.items() if g > 0}
        for i, m in enumerate(METHODS):
            found[m].append(len(relevant & set(fit(row[m], costs))) / len(relevant))
            extra[m]["all"].append(len(relevant & set(row[m])) / len(relevant))
            extra[m]["ndcg"].append(ndcg(row[m], grades))
            extra[m]["hits"].append(len(row[m]))
            extra[m]["bytes"].append(sum(costs[k] for k in row[m]))
            extra[m]["ms"].append(row["ms"][i])
    differences = [b - a for a, b in zip(found["v1"], found["v2"])]
    low, high = interval(differences)
    mean = lambda values: 100 * sum(values) / len(values)
    return {
        "queries": len(rows),
        "v1": mean(found["v1"]),
        "v2": mean(found["v2"]),
        "difference": mean(differences),
        "interval": [100 * low, 100 * high],
        "wins": sum(d > 0 for d in differences),
        "losses": sum(d < 0 for d in differences),
        "ties": sum(d == 0 for d in differences),
        "described": {
            m: {
                "every_hit": mean(extra[m]["all"]),
                "ndcg@10": sum(extra[m]["ndcg"]) / len(rows),
                "median_hits": statistics.median(extra[m]["hits"]),
                "median_bytes": statistics.median(extra[m]["bytes"]),
                "median_ms": statistics.median(extra[m]["ms"]),
            }
            for m in METHODS
        },
    }


def same_budget(collection, qrels, rows):
    """Decision of 17 December: v2_40 minus v1 over every delivered hit."""
    require([r["q"] for r in rows] == [q for q, _ in collection["queries"]], "rows do not match the queries")
    require(all(len(r["v2_40"]) <= LIMIT for r in rows), "v2_40 delivered more than 40 notes")
    costs = cost(collection)
    found = {m: [] for m in SAME_METHODS}
    extra = {m: {k: [] for k in ("fit", "ndcg", "hits", "bytes", "ms")} for m in SAME_METHODS}
    for row in rows:
        grades = qrels[row["q"]]
        relevant = {d for d, g in grades.items() if g > 0}
        for i, m in enumerate(SAME_METHODS):
            found[m].append(len(relevant & set(row[m])) / len(relevant))
            extra[m]["fit"].append(len(relevant & set(fit(row[m], costs))) / len(relevant))
            extra[m]["ndcg"].append(ndcg(row[m], grades))
            extra[m]["hits"].append(len(row[m]))
            extra[m]["bytes"].append(sum(costs[k] for k in row[m]))
            extra[m]["ms"].append(row["ms"][i])
    differences = [b - a for a, b in zip(found["v1"], found["v2_40"])]
    low, high = interval(differences, seed=SAME_SEED)
    mean = lambda values: 100 * sum(values) / len(values)
    return {
        "queries": len(rows),
        "v1": mean(found["v1"]),
        "v2_40": mean(found["v2_40"]),
        "difference": mean(differences),
        "interval": [100 * low, 100 * high],
        "wins": sum(d > 0 for d in differences),
        "losses": sum(d < 0 for d in differences),
        "ties": sum(d == 0 for d in differences),
        "described": {
            m: {
                "every_hit": mean(found[m]),
                "within_budget": mean(extra[m]["fit"]),
                "ndcg@10": sum(extra[m]["ndcg"]) / len(rows),
                "median_hits": statistics.median(extra[m]["hits"]),
                "median_bytes": statistics.median(extra[m]["bytes"]),
                "median_ms": statistics.median(extra[m]["ms"]),
            }
            for m in SAME_METHODS
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    prepare = sub.add_parser("prepare")
    prepare.add_argument("--data", type=Path, required=True)
    prepare.add_argument("--out", type=Path, required=True)
    prepare.add_argument("--split", choices=("development", "test"), default="development")
    scoring = sub.add_parser("score")
    scoring.add_argument("--out", type=Path, required=True)
    scoring.add_argument("--runs", type=Path, required=True)
    scoring.add_argument("--same-budget", action="store_true")
    args = parser.parse_args()
    for name in DATA:
        if args.command == "prepare":
            collection, qrels = read(args.data / f"{name}.zip", name, args.split)
            (args.out / f"{name}.json").write_text(json.dumps(collection))
            (args.out / f"{name}.qrels.json").write_text(json.dumps(qrels))
            print(name, len(collection["documents"]), "documents", len(qrels), "queries")
        else:
            collection = json.loads((args.out / f"{name}.json").read_text())
            qrels = json.loads((args.out / f"{name}.qrels.json").read_text())
            rows = [json.loads(line) for line in open(args.runs / f"{name}.jsonl")]
            if args.same_budget:
                result = same_budget(collection, qrels, rows)
                low, high = result["interval"]
                print(
                    f"{name}: {result['queries']} queries, every delivered hit"
                    f" v1 {result['v1']:.2f}, v2_40 {result['v2_40']:.2f},"
                    f" difference {result['difference']:+.2f} [{low:+.2f}, {high:+.2f}]"
                )
                print(json.dumps(result, indent=1))
                continue
            result = score(collection, qrels, rows)
            low, high = result["interval"]
            print(
                f"{name}: {result['queries']} queries, within {BUDGET:,} bytes"
                f" v1 {result['v1']:.2f}, v2 {result['v2']:.2f},"
                f" difference {result['difference']:+.2f} [{low:+.2f}, {high:+.2f}]"
            )
            print(json.dumps(result, indent=1))


if __name__ == "__main__":
    main()
