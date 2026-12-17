"""Reconstruct bounded PAWS-Wiki review votes from numeric tie groups."""
import argparse
from collections import defaultdict
import hashlib
import json
import math
from pathlib import Path
import statistics
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from order_inputs import FILES, MODELS, load, requests, require
from order_score import auc, difference, logistic

DOCS = Path(__file__).resolve().parents[1] / "docs"


def boundary(groups, width):
    # The last group can be right-censored at rank 33. Never average
    # an arbitrary prefix of that group, even when all votes are identical.
    start = 0
    for count in groups:
        end = start + count
        if end >= width:
            return (start, True) if end > 32 else (end, False)
        start = end
    return start, False


def mean(margins, n, model=2):
    votes = [logistic(v[model]) for v in margins[:n] if v is not None]
    return math.fsum(votes) / len(votes) if votes else None


def same(a, b):
    return (a is None) == (b is None) and abs((a or 0) - (b or 0)) < 1e-12


def check(row):
    old, live, numbered, count, omitted, groups, margins = row
    require(all(type(x) is int and x > 0 for x in groups) and
            sum(groups) == len(margins) <= 33, "invalid score groups")
    require(all(v is None or (len(v) == 3 and all(math.isfinite(x) for x in v))
                for v in margins), "invalid control margins")
    require(type(count) is int and type(omitted) is bool and
            (count, omitted) == boundary(groups, 12), "incomplete score group")
    require(live == numbered, "ID-dependent vote")
    require(same(mean(margins, count), live), "wrong consensus mean")
    require(old is None or 0 <= old <= 1, "invalid original vote")
    return sum(v is not None for v in margins[:count])


def evaluate(split, records, original):
    grades = map(json.loads, original.read(f"{split}/grades.jsonl").splitlines())
    previous = original.read("test/live.jsonl").splitlines() if split == "test" else None
    columns = defaultdict(list)
    labels, clusters, seen = [], [], {}
    votes = examined = abstained = overflow = extended = disagreements = 0
    for grade, row in zip(grades, records, strict=True):
        i, group, probe, y, _, familiarity, _, baseline = grade
        require(i == len(labels), "unaligned original grades")
        require(seen.setdefault(probe, row) == row, "same probe scored differently")
        votes += check(row)
        old, live, numbered, count, omitted, sizes, margins = row
        disagreements += live != numbered
        if previous is not None:
            require(same(old, json.loads(previous[i])[1]), "live control changed")
        for k, value in enumerate(baseline):
            require(same(mean(margins, 5, k), value), "numbered control changed")
        examined += count
        abstained += live is None
        overflow += omitted
        extended += count > 12
        labels.append(y)
        clusters.append(group)
        columns["familiarity"].append(familiarity)
        columns["original_live"].append(old or 0)
        columns["complete_5"].append(mean(margins, boundary(sizes, 5)[0]) or 0)
        columns["truncated_12"].append(mean(margins, 12) or 0)
        for k, mode in enumerate(MODELS):
            columns[mode].append((live if mode == "landmarks" else mean(margins, count, k)) or 0)
    require(len(labels) == 8000, "missing probes")
    ranks = {name: auc(scores, labels) for name, scores in columns.items()}
    return {
        "split": split, "corpus": FILES[split], "models": MODELS, "rows": len(labels),
        "unique_probes": len(seen), "components": len(set(clusters)),
        "extended": extended, "omitted_boundary": overflow, "abstentions": abstained,
        "candidates": examined, "eligible": votes, "id_disagreements": disagreements,
        "auc": {k: round(v[0], 6) for k, v in ranks.items()},
        "landmarks_minus": {k: difference(v, ranks["landmarks"], clusters)
                            for k, v in ranks.items() if k != "landmarks"},
    }


def timing(data):
    rows = [tuple(map(int, line.split())) for line in data.splitlines()]
    require(len(rows) == 8000 and all(len(r) == 2 and min(r) > 0 for r in rows), "bad timings")
    result = {name: {"median_us": round(statistics.median(ns) / 1000, 2),
                     "p95_us": round(sorted(ns)[7599] / 1000, 2)}
              for name, ns in zip(("five", "consensus"), zip(*rows), strict=True)}
    result["median_paired_difference_us"] = round(statistics.median(b - a for a, b in rows) / 1000, 2)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "corpus", "out"):
        parser.add_argument("--" + key, required=True, type=Path)
    args = parser.parse_args()
    split, rows = load(args.corpus)
    require(split in ("dev", "test"), "expected an evaluation split")
    args.out.mkdir()
    with ZipFile(DOCS / "assets/order-review.zip") as original, TemporaryDirectory() as tmp:
        for mode, digest in MODELS.items():
            weights = original.read(f"models/{mode}.model")
            require(hashlib.sha256(weights).hexdigest() == digest, "weights changed")
            (Path(tmp) / (mode + ".model")).write_bytes(weights)
        payload = "".join(json.dumps(x) + "\n" for x in requests("bank", rows))
        run = subprocess.run([args.binary.resolve(), Path(tmp) / "landmarks.model", "--consensus"],
                             input=payload.encode(), capture_output=True, check=False)
        (args.out / "timing.ns").write_bytes(run.stderr)
        if run.returncode:
            raise RuntimeError(run.stderr[-512:].decode(errors="replace"))
        (args.out / "consensus.jsonl").write_bytes(run.stdout)
        report = evaluate(split, map(json.loads, run.stdout.splitlines()), original)
        (args.out / "report.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
        print(split, report["auc"], timing(run.stderr))


if __name__ == "__main__":
    main()
