"""Check four timed live deliveries per query against the archived search orders."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from association_run import SIZES
from beir_replay import DATA, require
from title_score import audit, ranking

POLICIES = ("direct", "association", "reviews", "recognition")
ORDERS = ((0, 1, 3, 2), (1, 2, 0, 3), (2, 3, 1, 0), (3, 0, 2, 1))


def percentiles(samples):
    times = {}
    for method, values in samples.items():
        values = sorted(values)
        times[method] = {
            "median_ms": round(statistics.median(values) / 1e6, 4),
            "p95_ms": round(values[math.ceil(.95*len(values)) - 1] / 1e6, 4),
        }
    return times


def compare(rows, runs, size, depth=11):
    build = None
    matched = members = 0
    samples = {"fresh": [], "prepared": []}
    for i, ((q, methods), (qid, (ns, used, visits))) in enumerate(zip(runs.items(), rows, strict=True)):
        require(qid == q and type(used) is bool, "invalid prepared turn")
        require(type(ns) is int and ns > 0 and build in (None, ns), "inconsistent build time")
        build = ns
        require([m for m, _, _ in visits] == ([4, 3] if i % 2 else [3, 4]), "comparison order")
        for mode, elapsed, ids in visits:
            require(type(mode) is int and type(elapsed) is int and elapsed > 0, "bad duration")
            require(ranking(ids, size) == methods["recognition"][:depth], "prepared receipt changed")
            members += len(ids)
            samples["prepared" if mode == 4 else "fresh"].append(elapsed)
        matched += used
    times = percentiles(samples)
    return {"reused": matched, "members": members, "deliveries": len(rows)*2,
            "build_ms": round(build/1e6, 4), "times": times,
            "faster": sum(p < f for p, f in zip(samples["prepared"], samples["fresh"], strict=True)),
            "total_ms": {"fresh": round(sum(samples["fresh"])/1e6, 4),
                         "prepared_with_build": round((build+sum(samples["prepared"]))/1e6, 4)}}


def timing(rows, runs, size):
    samples = {method: [] for method in POLICIES}
    members = 0
    for i, ((q, methods), (qid, visits)) in enumerate(zip(runs.items(), rows, strict=True)):
        require(q == qid, "wrong query order")
        order = [key for key, _, _ in visits]
        require(tuple(order) == ORDERS[i % len(ORDERS)], "wrong rotation")
        for key, ns, ids in visits:
            require(type(key) is int and type(ns) is int and ns > 0, "invalid timing")
            method = POLICIES[key]
            require(ranking(ids, size) == methods[method][:11], "timed receipt changed")
            samples[method].append(ns)
            members += len(ids)
    return {"deliveries": len(runs)*len(POLICIES), "members": members, "times": percentiles(samples)}


def runs_for(name, old, archive):
    key = name + "-test.jsonl"
    previous = list(map(json.loads, old.open(key)))
    records = list(map(json.loads, archive.open(key)))
    _, runs, _ = audit(previous, records, DATA[name][1], False)
    require(len(runs) == DATA[name][2], "missing topics")
    return runs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("assets", "out", "runs"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    path = args.out / "title-timing.zip"
    tables = {}
    with (ZipFile(args.assets / "association-search.zip") as old,
          ZipFile(args.assets / "title-reviews.zip") as archive, ZipFile(path, "w") as output):
        for name in SIZES:
            runs = runs_for(name, old, archive)
            for stage, score in [("times", timing), ("compare", compare)]:
                raw = (args.runs / (name + "-test") / (stage + ".jsonl")).read_bytes()
                rows = list(zip(runs, map(json.loads, raw.splitlines()), strict=True))
                key = name if stage == "times" else name + "-prepared"
                tables[key] = score(rows, runs, DATA[name][1])
                entry = ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0))
                text = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
                output.writestr(entry, text, compress_type=ZIP_DEFLATED, compresslevel=9)
    report = {"sha256": hashlib.sha256(path.read_bytes()).hexdigest(), "tables": tables}
    (args.out / "title-timing.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
