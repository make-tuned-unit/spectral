"""Compare two session_recognition binaries one round at a time on a shared host."""

import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import subprocess


ARMS = ("empty", "fixed", "rotating", "historical")


def compare(binaries, records, samples, observations):
    # Each process owns an independent database and checks every result.
    # Alternate the leader, reversing it on every eight-session cycle so
    # that each session is measured equally often in both positions.
    with ExitStack() as stack:
        workers = []
        for binary in binaries:
            child = stack.enter_context(subprocess.Popen(
                [str(binary), str(records), str(samples), str(observations), "--paired"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
            ))
            workers.append(child)
            stack.callback(child.kill)
            if child.stdout.readline().strip() != "ready":
                raise RuntimeError(f"{binary} failed before warmup completed")
        rows = []
        for i in range(samples):
            pair = [None, None]
            first = (i + i // 8) % 2
            for index in (first, 1 - first):
                child = workers[index]
                child.stdin.write(f"{i}\n")
                child.stdin.flush()
                timings = json.loads(child.stdout.readline())
                if (not isinstance(timings, list) or len(timings) != len(ARMS)
                        or any(type(t) is not int or t <= 0 for t in timings)):
                    raise ValueError(f"invalid timing row from {binaries[index]}")
                pair[index] = timings
            rows.append(pair)
        for child in workers:
            child.stdin.close()
            if child.wait(timeout=30) != 0 or child.stdout.read():
                raise RuntimeError("unexpected output or failed final check")
        return rows


def summarize(rows):
    summary = {}
    for j, arm in enumerate(ARMS):
        stats = {}
        for index, name in enumerate(("before", "after")):
            values = sorted(pair[index][j] for pair in rows)
            stats[name] = {
                "median_ns": values[len(values) // 2],
                "p95_ns": values[(95 * len(values) - 1) // 100],
            }
        stats["faster_rounds"] = sum(pair[1][j] < pair[0][j] for pair in rows)
        summary[arm] = stats
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--records", type=int, default=1024)
    parser.add_argument("--samples", type=int, default=256)
    parser.add_argument("--observations", nargs="+", type=int, default=[1, 3, 16])
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.records < 128 or args.records % 16 or args.samples <= 0 or args.samples % 16:
        parser.error("use at least 128 records and positive samples, both multiples of 16")
    if (len(set(args.observations)) != len(args.observations)
            or not all(1 <= n <= 16 for n in args.observations)):
        parser.error("use distinct batch sizes between 1 and 16")
    if args.output.exists():
        parser.error("choose a new output path")
    binaries = [p.resolve(strict=True) for p in (args.before, args.after)]
    result = {
        "arms": ARMS, "versions": ["before", "after"],
        "sha256": [hashlib.sha256(p.read_bytes()).hexdigest() for p in binaries],
        "records": args.records, "samples": args.samples, "batches": {},
    }
    for batch in args.observations:
        rows = compare(binaries, args.records, args.samples, batch)
        summary = summarize(rows)
        result["batches"][batch] = {"summary": summary, "rounds_ns": rows}
        for arm, stats in summary.items():
            before = stats["before"]["median_ns"]
            after = stats["after"]["median_ns"]
            print(f"{batch:2} {arm:10} {before / 1000:8.1f} to {after / 1000:8.1f} us"
                  f"  {100 * (1 - after / before):+5.1f}% reduction"
                  f"  faster in {stats['faster_rounds']}/{args.samples}", flush=True)
    with args.output.open("x") as out:
        json.dump(result, out, separators=(",", ":"))
        out.write("\n")


if __name__ == "__main__":
    main()

