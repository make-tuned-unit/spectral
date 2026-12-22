#!/usr/bin/env python3
"""Check every location witness, then summarize counterbalanced warm query costs."""
from __future__ import annotations

import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import random
from statistics import fmean, median
import subprocess
import tempfile

from prepare import pack, read_lines, sha
from reentry import Reference
from score import check

METHODS = ("ordered_scan", "last_posting", "rarest_window", "triple_table",
           "spectral_location", "spectral_full")
SEED = 290417


def expected(history, queries):
    oracle = Reference(history)
    witnesses = []
    for query in queries:
        words = tuple(text for _, text in query["events"])
        check(len(words) == 3 and "\n".join(words) == query["text"], "invalid observations")
        paths = oracle.paths.get(words, [])
        ends = sorted({c for _, _, c, _ in paths}, key=oracle.position.__getitem__)
        witnesses.append((ends + [None, None])[:2])
    check(witnesses, "empty workload")
    return witnesses


def validate(round_data, iteration, witnesses):
    check(round_data["iteration"] == iteration, "wrong iteration")
    check(round_data["witnesses"] == witnesses, "wrong location evidence")
    order = [METHODS[(i + iteration) % len(METHODS)] for i in (0, 1, 5, 2, 4, 3)]
    check(round_data["order"] == order, "wrong measurement order")
    check(set(round_data["timings"]) == set(METHODS), "missing method")
    for item in round_data["timings"].values():
        check(all(type(item[f]) is int and item[f] > 0 for f in ("passes", "wall_ns", "warm_ns")),
              "invalid time or pass count")
    check(set(round_data["setup_ns"]) == {"fixture", "eligible_sql_snapshot", "windows",
                                         "last_additional", "postings_additional", "table_additional"},
          "missing setup times")


def paired_speed(control, engine):
    """Resample whole-process time ratios within position, not individual queries."""
    check(len(control) == len(engine) > 0 and len(engine) % len(METHODS) == 0, "incomplete rounds")
    logs = [math.log(c / e) for c, e in zip(control, engine)]
    strata = [logs[i::len(METHODS)] for i in range(len(METHODS))]
    rng = random.Random(SEED)
    draws = sorted(math.exp(fmean(v for arm in strata for v in rng.choices(arm, k=len(arm))))
                   for _ in range(10000))
    return {"geomean_ratio_to_location": math.exp(fmean(logs)), "paired_95": [draws[250], draws[9749]],
            "location_faster": sum(v > 0 for v in logs)}


def summarize(rounds, n):
    check(n > 0 and rounds, "empty samples")
    costs = {}
    for name in METHODS:
        entries = [r["timings"][name] for r in rounds]
        costs[name] = [e["wall_ns"] / (e["passes"] * n) for e in entries]
    results = {}
    for name, times in costs.items():
        results[name] = {"median_ns_per_query": median(times)}
        if name != "spectral_location":
            results[name].update(paired_speed(times, costs["spectral_location"]))
    setups = {k: median(r["setup_ns"][k] for r in rounds) for k in rounds[0]["setup_ns"]}
    return {"methods": results, "median_setup_ns": setups}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("driver", type=Path)
    parser.add_argument("data", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--rounds", type=int, default=24)
    args = parser.parse_args()
    check(args.rounds >= 2 * len(METHODS) and args.rounds % len(METHODS) == 0,
          "use two or more complete blocks")
    driver, data, output = args.driver.resolve(), args.data, args.output
    inputs = data / "inputs"
    manifest = json.loads((data / "manifest.json").read_text())
    check(manifest["dataset"] == "reentry", "wrong task")
    files = {f["name"]: f for f in manifest["inputs"]}
    check(files.keys() == {"queries.jsonl", "history.jsonl", "decisions.jsonl"}, "wrong inputs")
    for name, info in files.items():
        check(sha(inputs / name) == info["sha256"], "input changed")
    witnesses = expected(read_lines(inputs / "history.jsonl"), read_lines(inputs / "queries.jsonl"))
    check(len(witnesses) == files["queries.jsonl"]["rows"], "wrong probe count")
    counts = Counter(sum(k is not None for k in pair) for pair in witnesses)
    rounds = []
    meta = {
        "split": manifest["split"], "rounds": args.rounds, "queries": len(witnesses),
        "absent": counts[0], "unique": counts[1], "ambiguous": counts[2],
        "driver_sha256": sha(driver), "manifest_sha256": sha(data / "manifest.json"),
        "witnesses_sha256": hashlib.sha256(pack(witnesses).encode()).hexdigest(),
        "os": platform.system(), "arch": platform.machine(), "cpu_count": os.cpu_count(),
        "bootstrap": {"seed": SEED, "draws": 10000, "unit": "process, stratified by order"},
    }
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as root, (output / "rounds.jsonl.pending").open("w") as stream:
        for i in range(args.rounds):
            result = Path(root) / "costs.json"
            launch = dict(utc=datetime.now(timezone.utc).isoformat(), load_1m=round(os.getloadavg()[0], 2))
            subprocess.run([str(driver), "locations", str(inputs), str(result), "--iteration", str(i)], check=True)
            report = json.loads(result.read_text())
            result.unlink()
            validate(report, i, witnesses)
            del report["witnesses"]
            for field in ("windows", "triples", "observations"):
                check(meta.setdefault(field, report[field]) == report[field], "changed corpus")
            rounds.append(dict(report, **launch))
            print(pack(rounds[-1]), file=stream, flush=True)
            print(f"verified process {i+1} of {args.rounds}", flush=True)
    check(meta["driver_sha256"] == sha(driver), "driver changed")
    for name, info in files.items():
        check(sha(inputs / name) == info["sha256"], "input changed during run")
    raw = output / "rounds.jsonl"
    raw.with_suffix(".jsonl.pending").replace(raw)
    meta["rounds_sha256"] = sha(raw)
    stats = dict(meta, **summarize(rounds, len(witnesses)))
    tmp = output / "summary.json.pending"
    tmp.write_text(json.dumps(stats, indent=2, sort_keys=True, allow_nan=False) + "\n", encoding="utf-8")
    tmp.replace(output / "summary.json")
    print(pack(stats["methods"]))


if __name__ == "__main__":
    main()
