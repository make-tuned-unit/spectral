"""Verify query-only routing against the original BEIR reader, including every offset."""
import argparse
from collections import Counter
import json
from pathlib import Path
import statistics
import subprocess

import beir_replay as b


def verify(lines, reference, keys, labels):
    b.require(len(lines) == len(reference) == len(labels), "missing routed queries")
    original = b.decode(reference, keys, labels)
    routes = Counter()
    for q, raw, fixed in zip(labels, lines, reference):
        row = json.loads(raw)
        b.require(isinstance(row, dict) and set(row) == {"route", "offsets"}, "invalid row")
        route, offsets = row["route"], row["offsets"]
        b.require(route in ("tfidf", "passage"), "unexpected route")
        b.require(isinstance(offsets, list) and all(type(x) is int for x in offsets)
                  and offsets == json.loads(fixed)[route], "route and original ranking disagree")
        routes[route] += 1
        # The old decoder has already removed self matches and truncated at 100.
        original[q]["routed"] = original[q][route]
    return original, dict(routes)


def score(runs, labels, draws):
    scores = {m: {q: b.metrics(runs[q][m], labels[q]) for q in labels}
              for m in (*b.METHODS, "routed")}
    means = {m: {k: round(statistics.mean(x[k] for x in values.values()), 7)
                 for k in b.METRICS} for m, values in scores.items()}
    paired = {}
    for m in b.METHODS:
        changes = {q: scores["routed"][q]["ndcg@10"] - scores[m][q]["ndcg@10"] for q in labels}
        paired[m] = b.paired(changes, labels, draws)
    return {"means": means, "routed_minus_fixed_ndcg@10": paired}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("data", "baseline", "runs", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--reader", type=Path, help="omit to verify previously saved offsets")
    args = parser.parse_args()
    args.runs.mkdir(parents=True, exist_ok=True)
    if args.reader:
        b.require(not any(args.runs.iterdir()), "supply a fresh directory for routed runs")
    reference = Path(__file__).resolve().parents[1] / "docs/beir-results.json"
    fixed = json.loads(reference.read_text())["collections"]
    collections = {}
    for name, (_, _, count) in b.DATA.items():
        docs, questions, labels = b.extract(args.data, name, "test", count)
        baseline = args.baseline / f"{name}-test.jsonl"
        b.require(b.digest(baseline) == fixed[name]["rankings_sha256"], "unexpected fixed rankings")
        path = args.runs / baseline.name
        if args.reader:
            payload = json.dumps(b.payload(docs, questions, labels), ensure_ascii=False).encode()
            out = subprocess.run([args.reader.resolve()], input=payload, stdout=subprocess.PIPE,
                                 check=True)
            path.write_bytes(out.stdout)
        runs, counts = verify(path.read_bytes().splitlines(), baseline.read_bytes().splitlines(),
                              sorted(docs), labels)
        stats = score(runs, labels, b.DRAWS)
        for method in b.METHODS:
            b.require(stats["means"][method] == fixed[name]["means"][method], "baseline drift")
        stats.update(routes=counts, queries=len(labels), rankings_sha256=b.digest(path),
                     baseline_sha256=b.digest(baseline), archive_sha256=b.DATA[name][0])
        collections[name] = stats
        print(name, counts, stats["means"]["routed"], flush=True)
    macro = {m: round(statistics.mean(c["means"][m]["ndcg@10"] for c in collections.values()), 7)
             for m in (*b.METHODS, "routed")}
    report = {"evaluation": "test-informed follow-up", "bootstrap_draws": b.DRAWS,
              "seed": b.SEED, "macro_ndcg@10": macro, "collections": collections}
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
