"""Compare alternating exchange_replay pairs only if every pool and witness matches."""
import argparse
import hashlib
import json
import re
from math import ceil
from pathlib import Path
from statistics import median

from prepare import pack, read_lines
from score import check


def sample(path, expected):
    rows = list(read_lines(path))
    check(len(rows) == 220, "expected two searches per development request")
    for row in rows:
        check(isinstance(row.get("digest"), str) and re.fullmatch("[0-9a-f]{64}", row["digest"]),
              "missing or invalid pool digest")
        check(type(row["ns"]) is int and row["ns"] > 0 and type(row["linked"]) is bool,
              "invalid latency or plan")
    keys = [row["key"] for row in rows[::2]]
    check(len(set(keys)) == 110, "duplicate query")
    for i, key in enumerate(keys):
        pair = rows[2*i:2*i+2]
        check(all(r["key"] == key for r in pair), "inconsistent query order")
        check([r["linked"] for r in pair] == [i % 2 == 0, i % 2 != 0], "wrong plan order")
    results = {}
    for name, linked in [("linked", True), ("control", False)]:
        times = sorted(r.pop("ns") for r in rows if r["linked"] is linked)
        check(len(times) == len(keys) and times[0] > 0, "invalid latency")
        results[name] = {"median_ns": median(times), "p95_ns": times[ceil(.95*len(times))-1]}
    digest = hashlib.sha256(pack(rows).encode()).hexdigest()
    check(expected is None or digest == expected, f"candidate or proof mismatch in {path.name}")
    return digest, results


def compare(root, name):
    reference = None
    pairs = []
    for i in range(1, 6):
        reference, old = sample(root / f"{i}-base.jsonl", reference)
        _, new = sample(root / f"{i}-{name}.jsonl", reference)
        pairs.append({"base": old, "candidate": new})
    comparisons = {}
    for plan in ("linked", "control"):
        for kind in ("median_ns", "p95_ns"):
            durations = [(p["base"][plan][kind], p["candidate"][plan][kind]) for p in pairs]
            changes = [(old - new) / old for old, new in durations]
            comparisons[f"{plan}_{kind}"] = {
                "faster_pairs": sum(x > 0 for x in changes),
                "over_10_percent_slower": sum(10 * new > 11 * old for old, new in durations),
                "median_reduction_percent": round(100*median(changes), 2)}
    return {"pools_sha256": reference, "comparisons": comparisons, "pairs": pairs}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--name", default="new")
    args = parser.parse_args()
    print(json.dumps(compare(args.root, args.name), sort_keys=True, indent=2))
