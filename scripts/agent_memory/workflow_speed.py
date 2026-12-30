"""Check every cue digest and summarize three alternating workflow-cues pairs."""
import argparse
import hashlib
import json
from math import ceil
from pathlib import Path
import re
from statistics import median

from prepare import pack, read_lines
from score import check


def measure(rows, expected, queries):
    meta, *lookups = rows
    check(meta["queries"] == queries and meta["build_ns"] > 0, "wrong benchmark size")
    ended = set()
    current = None
    ids = set()
    elapsed = {"found": [], "absent": []}
    proof = hashlib.sha256()
    for row in lookups:
        ns = row["ns"]
        check(type(ns) is int and ns > 0, "invalid duration")
        proof.update(pack({k: v for k, v in row.items() if k != "ns"}).encode())
        key, witness = row["key"], row["witness"]
        check(key not in ended and current in (None, key), "missing or repeated query")
        if witness is None:
            check("proof" not in row, "proof for an absent key")
            ended.add(key)
            current = None
            ids.clear()
            elapsed["absent"].append(ns)
        else:
            check(re.fullmatch("[0-9a-f]{64}", row.get("proof", "")), "invalid cue digest")
            check(witness not in ids and len(ids) < 3 and row["cases"] > 0, "wrong witness")
            ids.add(witness)
            current = key
            elapsed["found"].append(ns)
    check(current is None and len(ended) == queries and elapsed["found"], "incomplete replay")
    digest = proof.hexdigest()
    check(expected is None or digest == expected, "workflow explanations changed")
    result = {"build_ns": meta["build_ns"]}
    for which, values in elapsed.items():
        values.sort()
        result[which] = {"n": len(values), "median_ns": median(values),
                         "p95_ns": values[ceil(.95 * len(values)) - 1]}
    return digest, result


def compare(root):
    digest = None
    pairs = []
    for i in range(1, 4):
        pair = {}
        for arm in ("original", "indexed"):
            rows = read_lines(root / f"{i}-{arm}.jsonl")
            digest, pair[arm] = measure(rows, digest, 3684)
        pairs.append(pair)
    changes = {}
    for kind in ("found", "absent"):
        for metric in ("median_ns", "p95_ns"):
            times = [(p["original"][kind][metric], p["indexed"][kind][metric]) for p in pairs]
            changes[kind + "_" + metric] = {
                "faster_pairs": sum(a > b for a, b in times),
                "over_10_percent_slower": sum(10 * b > 11 * a for a, b in times),
                "median_reduction_percent": median(100 * (a - b) / a for a, b in times)}
    return dict(proof_sha256=digest, pairs=pairs, changes=changes)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(compare(parser.parse_args().directory), indent=2, sort_keys=True))
