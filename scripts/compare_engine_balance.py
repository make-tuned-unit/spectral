"""Score the transfer-dev replay and check all seven configurations against the parent."""
import argparse
from collections import Counter
from hashlib import sha256
from itertools import islice
import json
from math import ceil
from pathlib import Path
from statistics import median

METHODS = ("full", "lexical", "no_profile", "no_pairs", "no_acr", "no_concept", "no_diversity")
LAYERS = ("spectrogram", "constellation", "acr", "concept")


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def lines(path):
    with path.open() as src:
        for line in src:
            yield json.loads(line)


def manifest(data):
    raw = (data / "manifest.json").read_bytes()
    info = json.loads(raw)
    check((info["dataset"], info["split"]) == ("transfer", "dev"), "expected transfer-dev")
    for item in info["inputs"] + [info["scoring"]]:
        path = data / ("scoring" if item == info["scoring"] else "inputs") / item["name"]
        h = sha256()
        with path.open("rb") as src:
            while part := src.read(1 << 20):
                h.update(part)
        check(h.hexdigest() == item["sha256"], f"input changed: {path.name}")
    return sha256(raw).hexdigest()


def identity(rows):
    return [(r["case"], r["rows"], r["methods"]) for r in rows]


def score(data, rows):
    totals = {name: Counter() for name in METHODS}
    active = Counter()
    rescues = Counter()
    history = lines(data / "inputs" / "history.jsonl")
    labels = lines(data / "scoring" / "labels.jsonl")
    partitions = lines(data / "inputs" / "partitions.jsonl")
    targets = answerable = 0
    for row, label, part in zip(rows, labels, partitions, strict=True):
        check(row["case"] == label["key"] == part["key"], "partition order changed")
        check(row["rows"] == part["rows"], "wrong history length")
        costs = {r["key"]: len(r["text"].encode()) + 1 for r in islice(history, part["rows"])}
        check(len(costs) == part["rows"], "missing or duplicate input")
        methods = row["methods"]
        check(set(methods) == set(METHODS), "unexpected methods")
        for method in methods.values():
            keys = method["keys"]
            check(len(set(keys)) == len(keys) == len(method["active"]) <= 6, "bad delivery")
            check(sum(costs[key] for key in keys) <= 6000, "byte limit exceeded")
        if label["abstain"]:
            continue
        gold = {key for ref in label["references"] for key in ref["turns"]}
        check(gold and gold <= costs.keys(), "target outside the archive")
        targets += len(gold)
        answerable += 1
        full = set(methods["full"]["keys"]) & gold
        # Count an extra reference once. Record which individual switches
        # must stay on for that same reference to survive at this budget.
        for key in full.difference(methods["lexical"]["keys"]):
            needed = sorted(name.removeprefix("no_") for name in METHODS
                            if name.startswith("no_") and key not in methods[name]["keys"])
            rescues["+".join(needed) or "none"] += 1
        for name, method in methods.items():
            keys = method["keys"]
            found = set(keys) & gold
            totals[name].update(
                recovered=len(found), first=int(bool(keys) and keys[0] in gold),
                complete=int(gold == found), full_wins=int(len(full) > len(found)),
                full_losses=int(len(full) < len(found)),
                only_full=len(full - found), only_control=len(found - full))
        for contributions in methods["full"]["active"]:
            for layer, on in zip(LAYERS, contributions, strict=True):
                active[layer] += int(on)
    check(next(history, None) is None, "unconsumed history")
    output = json.dumps(identity(rows), sort_keys=True, separators=(",", ":")).encode()
    return dict(histories=len(rows), answerable=answerable, targets=targets,
                records=sum(r["rows"] for r in rows), methods=totals,
                positive_scores=active, rescues_lost_by_switch=rescues,
                deliveries_sha256=sha256(output).hexdigest())


def measure(path, expected):
    rows = list(lines(path))
    check(identity(rows) == expected, f"different deliveries or witnesses in {path}")
    check(all(len(r["warm_ns"]) == 51 for r in rows), "expected 51 warm samples")
    times = sorted(t for r in rows for t in r["warm_ns"])
    return dict(build_ns=median(r["build_ns"] for r in rows),
                first_ns=median(r["first_ns"] for r in rows),
                warm_ns=median(times), p95_ns=times[ceil(.95 * len(times)) - 1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--old", type=Path)
    parser.add_argument("--paired", action="store_true")
    args = parser.parse_args()
    stamp = manifest(args.data)
    rows = list(lines(args.new / "all.jsonl"))
    result = score(args.data, rows)
    result["manifest_sha256"] = stamp
    if args.old:
        check(identity(rows) == identity(lines(args.old / "all.jsonl")),
              "a delivered record, score, witness or telemetry value changed")
        result["matching_configurations"] = len(rows) * len(METHODS)
    if args.paired:
        check(args.old is not None, "paired timing requires --old")
        expected = identity(rows[::25])
        pairs = []
        for i in range(1, 6):
            name = f"pair-{i}.jsonl"
            pairs.append(dict(old=measure(args.old / name, expected),
                              new=measure(args.new / name, expected)))
        result["pairs"] = pairs
        result["median_reduction_percent"] = {
            metric: round(100 * median(1 - p["new"][metric] / p["old"][metric] for p in pairs), 2)
            for metric in pairs[0]["old"]}
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
