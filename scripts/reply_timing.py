"""Check the timed live deliveries against both frozen orders before summarizing."""
import argparse
import json
import math
from pathlib import Path
from statistics import median
import subprocess

from calendar_answers import require
from evidence_replay import load, payload


def summary(ranks, timings, arms=("dialogue", "combined")):
    before, after = [], []
    for group, measured in zip(ranks, timings, strict=True):
        for order, pair in zip(group, measured, strict=True):
            (a, old), (b, new) = pair
            require(old == order[arms[0]][:6] and new == order[arms[1]]
                    and all(type(i) is int for i in old + new), "wrong timed order")
            require(type(a) is int and type(b) is int and min(a, b) > 0, "invalid timing")
            before.append(a)
            after.append(b)

    def stats(samples):
        p95 = sorted(samples)[math.ceil(len(samples) * 0.95) - 1]
        return {"median_ms": round(median(samples) / 1e6, 5), "p95_ms": round(p95 / 1e6, 5)}
    delta = [b - a for a, b in zip(before, after, strict=True)]
    return {"requests": len(delta), arms[0]: stats(before), arms[1]: stats(after),
            "paired_delta": stats(delta), "slower": sum(d > 0 for d in delta)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--corpus", type=Path)
    parser.add_argument("--scene-dev", action="store_true", help="compare Combined and LocalIdf on FriendsQA dev")
    args = parser.parse_args()
    require(bool(args.binary) == bool(args.corpus), "supply both --binary and --corpus for fresh timings")
    runs = args.runs
    name = "dev" if args.scene_dev else "locomo"
    arms = ("combined", "local_idf") if args.scene_dev else ("dialogue", "combined")
    rankfile = runs / f"{name}.ranks"
    snapshot = runs / f"{name}.snapshot"
    paths = [runs / f"{name}-{k}.jsonl" if args.scene_dev else runs / f"{k}.jsonl"
             for k in ("forward", "reverse")]
    all_paths = [p.resolve() for p in [rankfile, snapshot, *paths, args.output, args.binary, args.corpus] if p]
    require(len(set(all_paths)) == len(all_paths), "use distinct paths")
    ranks = list(map(json.loads, rankfile.read_bytes().splitlines()))
    if args.scene_dev:
        delivered = map(json.loads, snapshot.read_bytes().splitlines())
        for group, actual in zip(ranks, delivered, strict=True):
            for order, selected in zip(group, actual, strict=True):
                order["local_idf"] = selected
    results = {}
    if args.binary:
        if args.scene_dev:
            import scene_replay
            split, data = scene_replay.load(args.corpus)
            require(split == name, "expected development split")
        else:
            data = load(args.corpus)
            require("turns" not in data[0], "wrong corpus")
        require(len(data) == len(ranks), "unexpected conversation count")
        requests = "".join(json.dumps(payload(s)) + "\n" for s in data)
        require(not any(p.exists() for p in paths), "use a fresh timing directory")
    for path in paths:
        if args.binary:
            command = [args.binary.resolve(), "--time-local-idf" if args.scene_dev else "--time-replies"]
            if path == paths[-1]:
                command.append("--reverse")
            result = subprocess.run(command, text=True, input=requests, stdout=subprocess.PIPE, check=True)
            path.write_text(result.stdout)
        results[path.stem] = summary(ranks, map(json.loads, path.read_bytes().splitlines()), arms)
    args.output.write_text(json.dumps(results, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
