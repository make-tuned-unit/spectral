"""Check identical source order and attribution before comparing dialogue times."""
import argparse
import json
from pathlib import Path
from statistics import median
import subprocess
from zipfile import ZIP_DEFLATED, ZipFile

ORDER = ("before", "after", "after", "before", "after", "before", "before", "after")
CASES = [(grouped, limit) for grouped in (False, True) for limit in (1, 6, 12, 40)]


def expected(grouped, limit):
    # Every third message is a hit. In a grouped episode it has both neighbors.
    ids = list(range(1, 120, 3))
    selected = []
    for i in range(0, len(ids), 2):
        selected.extend([[f"source-{n:03}", None] for n in ids[i:i + 2]])
        if grouped:
            anchor = ids[i // 2]
            selected.extend([[f"source-{n:03}", f"source-{anchor:03}"]
                             for n in (anchor - 1, anchor + 1)])
    return selected[:limit]


def compare(archive):
    series = {key: {"before": [], "after": []} for key in CASES}
    rounds = None
    with ZipFile(archive) as z:
        for i, label in enumerate(ORDER):
            rows = z.read(f"{label}-{i}.jsonl").splitlines()
            for key, row in zip(CASES, map(json.loads, rows), strict=True):
                if (row["grouped"], row["limit"]) != key or row["sources"] != expected(*key):
                    raise ValueError(f"source order or attribution differs at {label} {i} {key}")
                ns = row["ns"]
                if rounds is None:
                    rounds = len(ns)
                if not ns or len(ns) != rounds or any(type(x) is not int or x <= 0 for x in ns):
                    raise ValueError("missing or invalid timings")
                series[key][label].append(median(ns))
    result = []
    for (grouped, limit), timings in series.items():
        before, after = (median(timings[k]) for k in ("before", "after"))
        result.append({"grouped": grouped, "limit": limit, "rounds": rounds,
                       "before_us": round(before / 1000, 3), "after_us": round(after / 1000, 3),
                       "reduction_pct": round(100 * (before - after) / before, 1)})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--after", type=Path)
    parser.add_argument("--rounds", type=int, default=201)
    args = parser.parse_args()
    if args.before or args.after:
        if not (args.before and args.after and args.rounds > 0):
            parser.error("supply both binaries and a positive number of rounds")
        with ZipFile(args.archive, "x", ZIP_DEFLATED) as z:
            for i, label in enumerate(ORDER):
                binary = getattr(args, label).resolve()
                raw = subprocess.check_output([binary, str(args.rounds)])
                z.writestr(f"{label}-{i}.jsonl", raw)
    for result in compare(args.archive):
        print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
