"""Compare two offline harmony_latency JSONL runs on the same histories."""

import argparse
import json
from pathlib import Path
from statistics import median


def read_run(paths):
    rows = {}
    for path in paths:
        with path.open() as source:
            for line in source:
                row = json.loads(line)
                qid = row["question_id"]
                if not qid or qid in rows:
                    raise ValueError(f"{path}: missing or duplicate question ID {qid!r}")
                if not row["warm_ns"] or min(row["first_ns"], *row["warm_ns"]) <= 0:
                    raise ValueError(f"{qid}: missing or invalid timing")
                if not row["deliveries"] or not row["traces"]:
                    raise ValueError(f"{qid}: missing digests")
                rows[qid] = row
    if not rows:
        raise ValueError("empty run")
    return rows


def compare(before, after):
    if before.keys() != after.keys():
        raise ValueError("runs cover different questions")
    changed = []
    unstable = []
    for qid, a in before.items():
        b = after[qid]
        if a["turns"] != b["turns"] or len(a["warm_ns"]) != len(b["warm_ns"]):
            raise ValueError(f"{qid}: different history size or repeat count")
        if (len(a["deliveries"]) != 1 or a["deliveries"] != b["deliveries"]
                or a["hits"] != b["hits"]):
            changed.append(qid)
        if len(b["traces"]) != 1:
            unstable.append(qid)

    def timing(measure):
        old = [measure(before[q]) for q in before]
        new = [measure(after[q]) for q in before]
        return {
            "before_median_ms": median(old) / 1e6,
            "after_median_ms": median(new) / 1e6,
            "median_paired_speedup": median(a / b for a, b in zip(old, new)),
            "faster_histories": sum(a > b for a, b in zip(old, new)),
        }

    return {
        "questions": len(before),
        "changed_or_unstable_deliveries": sorted(changed),
        "unstable_traces_before": sum(len(r["traces"]) > 1 for r in before.values()),
        "unstable_traces_after": sorted(unstable),
        "new_traces_unseen_in_baseline": sum(
            not set(before[q]["traces"]).intersection(after[q]["traces"]) for q in before
        ),
        "first": timing(lambda row: row["first_ns"]),
        "warm": timing(lambda row: median(row["warm_ns"])),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", nargs="+", type=Path, required=True)
    parser.add_argument("--after", nargs="+", type=Path, required=True)
    args = parser.parse_args()
    report = compare(read_run(args.before), read_run(args.after))
    print(json.dumps(report, indent=2))
    if report["changed_or_unstable_deliveries"] or report["unstable_traces_after"]:
        raise SystemExit(1)
