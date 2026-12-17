"""Audit live review reuse against Passage positions and exact receipt prefixes."""
import argparse
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from association_run import SIZES
from beir_replay import DATA, require
from title_timing import compare, percentiles, runs_for


def promotions(record, previous):
    """Return how many reviewed hits lie outside a single and double prefix."""
    long, base, arms = record
    if long:
        return None
    trace = previous["trace"][:100]
    require(base == [[doc, p, r] for doc, _, p, r, _ in trace], "review snapshot changed")
    k = 100 if arms[-1] is not None else 11
    positions = [x[1] for x in trace[:k]]
    require(len(positions) == len(set(positions))
            and all(type(i) is int and i > 0 for i in positions), "invalid passage ranks")
    return sum(i > k for i in positions), sum(i > 2*k for i in positions)


def summarize(before, after, runs, size, records, previous):
    old = compare(before, runs, size)
    new = compare(after, runs, size)
    need, retried = [], []
    delays = {"before": [], "after": []}
    faster = 0
    for earlier, current, (qid, raw, _), control in zip(before, after, records, previous, strict=True):
        require(earlier[0] == current[0] == qid, "query order changed")
        gaps = promotions(raw, control)
        require(earlier[1][1] == (gaps is not None and gaps[1] == 0), "prior reuse mismatch")
        require(current[1][1] == (gaps is not None), "unexpected prepared fallback")
        if gaps is None:
            continue
        need.append(gaps[0])
        t0, t1 = [next(t for m, t, _ in line[1][2] if m == 4) for line in (earlier, current)]
        faster += t1 < t0
        if gaps[1]:
            retried.append(gaps[1])
            delays["before"].append(t0)
            delays["after"].append(t1)
    return {
        "before": old, "after": new,
        "eligible": len(need),
        "faster_on_eligible": faster,
        "promoted": {"queries": sum(n > 0 for n in need), "keys": sum(need), "max": max(need, default=0)},
        "formerly_retried": {"queries": len(retried), "keys": sum(retried),
                             "max": max(retried, default=0),
                             "times": percentiles(delays) if retried else {}},
    }


def read_pass(folder, key, runs):
    path = folder / key / "compare.jsonl"
    return list(zip(runs, map(json.loads, path.read_bytes().splitlines()), strict=True))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("assets", "after", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--before", type=Path, help="default uses the archived baseline")
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    target = args.out / "review-reads.zip"
    reference = args.assets / "review-reads.zip"
    require(target.resolve() != reference.resolve(), "use a separate report directory")
    results = {}
    with (ZipFile(args.assets / "association-search.zip") as old,
          ZipFile(args.assets / "title-reviews.zip") as archive,
          ZipFile(args.assets / "review-ranks.zip") as controls, ZipFile(target, "w") as output):
        for name in SIZES:
            key = name + "-test"
            runs = runs_for(name, old, archive)
            if args.before is None:
                with ZipFile(reference) as z:
                    before = list(map(json.loads, z.open(name + "-before.jsonl")))
            else:
                before = read_pass(args.before, key, runs)
            after = read_pass(args.after, key, runs)
            records = map(json.loads, archive.open(key + ".jsonl"))
            previous = map(json.loads, controls.open(key + ".jsonl"))
            results[name] = summarize(before, after, runs, DATA[name][1], records, previous)
            for mode, rows in [("before", before), ("after", after)]:
                entry = ZipInfo(name + "-" + mode + ".jsonl", (2026, 12, 16, 0, 0, 0))
                raw = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
                output.writestr(entry, raw, compress_type=ZIP_DEFLATED, compresslevel=9)
    report = {"sha256": hashlib.sha256(target.read_bytes()).hexdigest(), "tables": results}
    (args.out / "review-reads.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
