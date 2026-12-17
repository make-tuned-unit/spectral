"""Paired, order-balanced local timings for the same live QMSum queries."""
import argparse
import contextlib
import json
import math
from pathlib import Path
import random
from statistics import median
import subprocess
from zipfile import ZipFile

from calendar_answers import require
import meeting_inputs as inputs

ARCHIVE = Path(__file__).resolve().parents[1] / "docs/assets/meeting-passages.zip"
METRICS = ("delivery", "windows", "ranking")


def delivery_interval(records):
    """Resample whole meetings, retaining both paired passes of each question."""
    meetings = {}
    for qid, passes in records:
        group = meetings.setdefault(qid.rsplit("_", 1)[0], [])
        group.extend(before[0] - after[0] for before, after in passes)
    groups = list(meetings.values())
    rng = random.Random(421)
    draws = []
    for _ in range(10000):
        sample = rng.choices(groups, k=len(groups))
        draws.append(median(delta for group in sample for delta in group))
    draws.sort()
    return [draws[249], draws[9749]]


def summary(records):
    result = {}
    for j, metric in enumerate(METRICS):
        pairs = [(a[j], b[j]) for _, passes in records for a, b in passes]
        # Summarize the two passes separately as well to check order effects.
        def describe(sample):
            before, after = map(sorted, zip(*sample))
            p = math.ceil(0.95 * len(sample)) - 1
            return {
                "median_ns": [median(before), median(after)],
                "p95_ns": [before[p], after[p]],
                "median_saving_ns": median(a - b for a, b in sample),
                "faster": sum(a > b for a, b in sample),
                "slower": sum(a < b for a, b in sample),
            }
        result[metric] = {k: describe(rows) for k, rows in
                          (("both", pairs), ("first", pairs[::2]), ("second", pairs[1::2]))}
    return result


def request(proc, line):
    proc.stdin.write(line + "\n")
    proc.stdin.flush()
    reply = proc.stdout.readline()
    require(reply, "measuring process stopped")
    return reply.strip()


def measure(executables, model, split, meetings, expected):
    for ci, (m, orders) in enumerate(zip(meetings, expected, strict=True)):
        meeting = inputs.live(m)
        payload = json.dumps(meeting)
        with contextlib.ExitStack() as stack:
            workers = [stack.enter_context(subprocess.Popen(
                [path.resolve(), model.resolve()], text=True, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE)) for path in executables]
            try:
                for p in workers:
                    p.stdin.write(payload + "\n")
                    p.stdin.flush()
                for p in workers:
                    require(p.stdout.readline().strip() == "ready", "could not open meeting")
                require(len(orders) == len(meeting["questions"]), "incomplete meeting")
                for qi, order in enumerate(orders):
                    passes = []
                    for turn in (0, 1):
                        times = [None, None]
                        for step in (0, 1):
                            arm = (ci + qi + turn + step) % 2
                            sources, ns = json.loads(request(workers[arm], str(qi)))
                            require(sources == order, "source order or provenance changed")
                            require(len(ns) == 3 and all(type(n) is int and n > 0 for n in ns),
                                    "invalid measurement")
                            times[arm] = ns
                        passes.append(times)
                    yield [f"{split}_{ci}_{qi}", passes]
            finally:
                for p in workers:
                    p.stdin.close()
            for p in workers:
                require(p.wait() == 0, "delivery verification failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "before", "after", "model", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    split, meetings = inputs.load(args.corpus)
    require(split in ("val", "tst"), "expected validation or test")
    with ZipFile(ARCHIVE) as z:
        require(z.read("models/neighborhood.model") == args.model.read_bytes(), "wrong model")
        expected = [json.loads(line) for line in z.read(f"{split}/live.jsonl").splitlines()]
    records = []
    with args.out.open("x") as out:
        for row in measure([args.before, args.after], args.model, split, meetings, expected):
            records.append(row)
            print(json.dumps(row, separators=(",", ":")), file=out, flush=True)
    print(json.dumps({"summary": summary(records), "delivery_interval_ns": delivery_interval(records)},
                     sort_keys=True))


if __name__ == "__main__":
    main()
