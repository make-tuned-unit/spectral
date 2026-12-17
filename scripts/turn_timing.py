"""Check lockstep turn timings against saved receipts and attribute slow ledger writes."""
import argparse
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import statistics
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from association_run import SIZES
from association_score import ranking
from beir_replay import DATA, DRAWS, paired, require
from cue_cost import changed_texts, controls

PASSES = ("before", "after", "worker", "noauto")
POLICY = {7: "v2", 9: "joint", 11: "indexed_joint"}
ORDERS = ((7, 9, 11), (11, 9, 7), (9, 11, 7), (7, 11, 9), (11, 7, 9), (9, 7, 11))
STAGES = ("evidence", "recognition", "receipt", "ledger", "outside")
TOTAL = "elapsed"
SLOW = 50_000_000
INTERVAL = 512


def checkpointed(before, after):
    """Whether WAL frames were copied to the database during this delivery."""
    (frames, copied), (last, done) = before, after
    require(0 <= copied <= frames and 0 <= done <= last, "invalid WAL state")
    return done > 0 and (done != copied or last < frames)


def verify(i, visit, run, indexed, size):
    """Check one question of one pass: order, stages, reuse, and every delivered rank."""
    phases, deliveries, wal = visit
    first = ORDERS[i % len(ORDERS)]
    require(tuple(d[0] for d in deliveries) == first + first[::-1], "wrong visit order")
    samples = []
    for (parts, count), (mode, ns, ids), states in zip(phases, deliveries, wal, strict=True):
        require(type(mode) is int and type(ns) is int and ns > 0, "invalid elapsed time")
        require(len(parts) == 4 and all(type(x) is int and x >= 0 for x in parts)
                and sum(parts) <= ns, "invalid stage times")
        require(type(count) is int and count == (indexed if mode == 11 else 0), "wrong reuse count")
        require(ranking(ids, size) == run["v2" if mode == 7 else "joint"], "receipt mismatch")
        samples.append(dict(zip(STAGES, (*parts, ns - sum(parts)), strict=True), elapsed=ns,
                            reader=POLICY[mode], members=len(ids), checkpoint=checkpointed(*states)))
    return samples


def milliseconds(ns):
    return round(ns / 1e6, 4)


def distribution(values):
    values = sorted(values)
    at = lambda p: values[math.ceil(p * len(values)) - 1]
    return {"median": milliseconds(statistics.median(values)), "p95": milliseconds(at(.95)),
            "p99": milliseconds(at(.99)), "max": milliseconds(values[-1])}


def summarize(samples):
    """Describe one pass over all rounds, including what the slow ledger writes have in common."""
    slow = [s for s in samples if s["ledger"] > SLOW]
    tail = sorted(samples, key=lambda s: -s[TOTAL])[:math.ceil(len(samples) / 20)]
    split = {str(flag).lower(): [s["ledger"] for s in samples if s["checkpoint"] is flag]
             for flag in (True, False)}
    return {
        "deliveries": len(samples),
        "ms": {k: distribution([s[k] for s in samples]) for k in (*STAGES, TOTAL)},
        "ledger_total_ms": milliseconds(sum(s["ledger"] for s in samples)),
        "slow_ledger": len(slow),
        "slow_with_checkpoint": sum(s["checkpoint"] for s in slow),
        "slowest_five_percent": dict(sorted(Counter(max(STAGES, key=s.get) for s in tail).items())),
        "ledger_by_checkpoint": {k: {"deliveries": len(v), **(distribution(v) if v else {})}
                                 for k, v in split.items()},
    }


def check_worker(stats, samples):
    require(len(stats) == 5 and all(type(x) is int for x in stats), "invalid worker report")
    interval, attempts, partial, errors, drain = stats
    units = sum(max(s["members"], 1) for s in samples)
    require(interval == INTERVAL and 0 < attempts <= units // interval
            and 0 <= partial <= attempts and errors == 0 and drain >= 0, "invalid worker report")
    return {"attempts": attempts, "incomplete": partial, "coalesced": units // interval - attempts}


def audit(name, rounds, reference, changed, draws):
    labels, runs, work = reference
    size = DATA[name][1]
    misses = set(ranking(changed, size))
    samples = {p: {q: [] for q in runs} for p in PASSES}
    workers = []
    for table in rounds:
        require([q for q, *_ in table["rows"]] == list(runs), "question order changed")
        own = []
        for i, (q, *records) in enumerate(table["rows"]):
            depth = work[q]["joint"][0]
            indexed = depth - len(misses.intersection(runs[q]["v2"][:depth]))
            for p, record in zip(PASSES, records, strict=True):
                checked = verify(i, record, runs[q], indexed, size)
                samples[p][q] += checked
                if p == "worker":
                    own += checked
        workers.append(check_worker(table["worker"], own))

    def savings(a, b, stage, subset):
        mean = lambda p, q: statistics.mean(s[stage] for s in samples[p][q])
        delta = {q: (mean(a, q) - mean(b, q)) / 1e6 for q in subset}
        return {"questions": len(subset), "median": round(statistics.median(delta.values()), 4),
                **paired(delta, labels, draws)}

    passage = [q for q, w in work.items() if not w["long"]]
    flat = {p: [s for visits in v.values() for s in visits] for p, v in samples.items()}
    return {
        "questions": len(runs), "rounds": len(rounds),
        "members": sum(s["members"] for v in flat.values() for s in v),
        "changed_texts": changed,
        "passes": {p: summarize(v) for p, v in flat.items()},
        "worker": workers,
        "saved_ms": {
            "read_change_evidence": savings("before", "after", "evidence", passage),
            "read_change_ledger": savings("before", "after", "ledger", passage),
            "worker_ledger": savings("after", "worker", "ledger", list(runs)),
            "worker_evidence": savings("after", "worker", "evidence", list(runs)),
            "worker_elapsed": savings("after", "worker", TOTAL, list(runs)),
            "noauto_ledger": savings("after", "noauto", "ledger", list(runs)),
            "noauto_evidence": savings("after", "noauto", "evidence", list(runs)),
        },
    }


def collect(folder, name, number, questions):
    """Join one round's four passes by question."""
    columns, stats = [], None
    for p in PASSES:
        stem = f"{name}-{number}-{p}"
        lines = list(map(json.loads, (folder / (stem + ".jsonl")).open()))
        if p == "worker":
            stats = lines.pop()
        wal = list(map(json.loads, (folder / (stem + ".wal")).open()))
        require(len(lines) == len(questions) and len(wal) == 6 * len(lines), "incomplete pass")
        records = []
        for i, (phases, deliveries) in enumerate(lines):
            states = wal[6 * i:6 * i + 6]
            require([s[:4] for s in states] == [[i, v, d[0], t[0][3]] for v, (d, t) in
                                                enumerate(zip(deliveries, phases, strict=True))],
                    "WAL trace does not match its delivery")
            records.append([phases, deliveries, [s[4:] for s in states]])
        columns.append(records)
    return {"worker": stats, "rows": [list(r) for r in zip(questions, *columns, strict=True)]}


def load(archive, name):
    return list(map(json.loads, archive.open(name + "-test.jsonl")))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("assets", "runs", "out", "data"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    target = args.out / "turn-timing.zip"
    results = {}
    with ZipFile(target, "w") as output:
        for name in SIZES:
            control = controls(args.assets, name)
            rounds = [collect(args.runs, name, n, list(control[1])) for n in range(args.rounds)]
            results[name] = audit(name, rounds, control, changed_texts(args.data, name), DRAWS)
            body = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rounds)
            output.writestr(ZipInfo(name + "-test.jsonl", (2026, 12, 16, 0, 0, 0)), body,
                            compress_type=ZIP_DEFLATED, compresslevel=9)
    report = {"draws": DRAWS, "tables": results, "sha256": hashlib.sha256(target.read_bytes()).hexdigest()}
    (args.out / "turn-timing.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
