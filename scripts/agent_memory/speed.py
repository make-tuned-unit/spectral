#!/usr/bin/env python3
"""Matched offline replays. Score a workload only if all answers agree."""

from __future__ import annotations
import argparse
from collections import defaultdict
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import random
import resource
from statistics import fmean, median
import subprocess

from prepare import pack, sha

# Workloads that perform enrollment and signed writes use smaller databases.
# Never average across shapes. Each measurement stands on its own.
WORKLOADS = {
    "words": ("brain_paths", 16384),
    "vectors": ("brain_paths", 16384),
    "harmony": ("brain_paths", 8192),
    "wide": ("brain_paths", 8192),
    "cascade": ("brain_paths", 16384),
    "recognize": ("brain_paths", 256),
    "turn": ("brain_paths", 256),
    "docs_build": ("brain_paths", 4096),
    "docs_one": ("brain_paths", 4096),
    "docs_batch": ("brain_paths", 4096),
    "docs_small": ("brain_paths", 64),
    "docs_search": ("brain_paths", 8192),
    "mixed": ("maintenance", 768),
    "common": ("maintenance", 768),
    "partitioned": ("maintenance", 768),
}
ORDERS = (("before", "after"), ("after", "before"))
SEED = 93821
BATCHES = {"docs_build": "ms per build", "docs_one": "ms per single edit",
           "docs_batch": "ms per batch of edits"}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def receipt(result, shape, records, count):
    """Validate the whole process output. Only the timings may vary."""
    require((result["shape"], result["records"]) == (shape, records), "wrong fixture")
    maintenance = WORKLOADS[shape][0] == "maintenance"
    times = result["wall_ns"]
    require(len(times) == count + int(maintenance), "missing repeats")
    require(all(type(v) is int and v > 0 for v in times), "invalid timer")
    answers = result["answers"]
    if maintenance:
        require(answers["memory_count"] == records, "incomplete report")
        answers = {"report": hashlib.sha256(pack(answers).encode()).hexdigest()}
    else:
        # A build or update performs 12 verification searches *outside*
        # the timer. Only a search replay measures 12 separate requests.
        measured = 1 if shape in BATCHES else 12
        require(result["queries"] == measured and len(result["input"]) == 64, "probe count or input")
        require(len(answers["lengths"]) == 12 and min(answers["lengths"]) > 0, "empty answer")
        require(all(len(answers[f]) == 64 for f in ("delivered", "scores")), "missing digest")
    unit = "ms per report" if maintenance else BATCHES.get(shape, "ms per request")
    return {"unit": unit, "input": result.get("input"), "queries": result.get("queries", 1),
            "answers": answers, "wall_ns": times[int(maintenance):]}


def run(path, shape, records, count):
    family = WORKLOADS[shape][0]
    start = resource.getrusage(resource.RUSAGE_CHILDREN)
    state = {"utc": datetime.now(timezone.utc).isoformat(),
             "load_1m": round(os.getloadavg()[0], 2)}
    # Maintenance includes its initial cold report, which is excluded here.
    # The search driver excludes its own complete warmup batch.
    command = [str(path.resolve()), str(records), shape, str(count + int(family == "maintenance"))]
    raw = subprocess.run(command, stdout=subprocess.PIPE, check=True).stdout
    end = resource.getrusage(resource.RUSAGE_CHILDREN)
    state["process_cpu_s_including_setup"] = round(
        end.ru_utime + end.ru_stime - start.ru_utime - start.ru_stime, 6)
    return dict(state, **receipt(json.loads(raw), shape, records, count))


def interval(values, seed, samples=10000):
    """Stratified bootstrap of paired log time ratios, preserving AB/BA balance."""
    rng = random.Random(seed)
    a, b = values[::2], values[1::2]
    require(len(a) == len(b) and len(a) > 0, "counterbalance pairs")
    boot = sorted(math.exp(fmean(rng.choices(a, k=len(a)) + rng.choices(b, k=len(b))))
                  for _ in range(samples))
    return [boot[int(0.025 * samples)], boot[math.ceil(0.975 * samples) - 1]]


def summarize(pairs):
    require(pairs and len(pairs) % 2 == 0, "incomplete pairs")
    reference = pairs[0]["before"]
    totals = defaultdict(list)
    for i, pair in enumerate(pairs):
        require(pair["order"] == list(ORDERS[i % 2]), "unbalanced order")
        for build in ORDERS[0]:
            run_result = pair[build]
            for field in ("queries", "input", "answers", "unit"):
                if reference[field] != run_result[field]:
                    return {"equivalent": False, "first_difference": [i, build, field]}
            totals[build].append(median(run_result["wall_ns"]) / run_result["queries"])
    before, after = totals["before"], totals["after"]
    ratios = [math.log(b / a) for b, a in zip(before, after)]
    return {
        "equivalent": True,
        "unit": reference["unit"],
        "before_ms": median(before) / 1e6, "after_ms": median(after) / 1e6,
        "faster_pairs": sum(x > 0 for x in ratios), "pairs": len(ratios),
        "paired_geomean_speedup": math.exp(fmean(ratios)),
        "paired_95": interval(ratios, SEED),
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("binaries", type=Path, help="directory of <family>_before and <family>_after")
    p.add_argument("output", type=Path, help="new directory for the raw pairs and summary")
    p.add_argument("--pairs", type=int, default=12)
    p.add_argument("--repeats", type=int, default=5)
    p.add_argument("--shapes", nargs="+", choices=WORKLOADS, default=list(WORKLOADS))
    args = p.parse_args()
    require(args.pairs >= 2 and args.pairs % 2 == 0 and args.repeats >= 1, "supply even pairs")
    require(len(set(args.shapes)) == len(args.shapes), "duplicate shape")
    families = sorted({WORKLOADS[s][0] for s in args.shapes})
    bins = {f"{f}_{b}": args.binaries / f"{f}_{b}" for f in families for b in ORDERS[0]}
    hashes = {name: sha(path) for name, path in bins.items()}
    manifest = {
        "schema": 1, "runner": sha(Path(__file__)), "binaries": hashes,
        "host": [platform.system(), platform.release(), platform.machine(), os.cpu_count()],
        "workloads": [(s, WORKLOADS[s][1]) for s in args.shapes],
        "pairs": args.pairs, "repeats": args.repeats, "seed": SEED,
    }
    dest = args.output
    dest.mkdir(parents=True, exist_ok=False)
    (dest / "manifest.json").write_text(pack(manifest) + "\n")
    results = defaultdict(list)
    rng = random.Random(SEED)
    with (dest / "pairs.jsonl").open("x") as log:
        for i in range(args.pairs):
            shapes = list(args.shapes)
            rng.shuffle(shapes)
            for shape in shapes:
                family, records = WORKLOADS[shape]
                order = list(ORDERS[i % 2])
                row = {"index": i, "shape": shape, "records": records, "order": order}
                for build in order:
                    name = f"{family}_{build}"
                    row[build] = run(bins[name], shape, records, args.repeats)
                results[shape].append(row)
                print(pack(row), file=log, flush=True)
                print(i + 1, shape, *(round(median(row[b]["wall_ns"]) / 1e6, 3)
                                     for b in ORDERS[0]), flush=True)
    for name, path in bins.items():
        require(sha(path) == hashes[name], f"binary changed during run ({name})")
    report = {s: summarize(results[s]) for s in args.shapes}
    (dest / "summary.json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    print(pack(report))
    require(all(r["equivalent"] for r in report.values()), "answer mismatch, inspect the raw pairs")


if __name__ == "__main__":
    main()
