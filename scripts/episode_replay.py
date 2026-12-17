"""Time-separated replay of the public Tax et al. activity logs.

The Rust reader sees only historical episodes and independent observation
windows. Python scores the next event and verifies the evidence separately.
"""
import argparse
import csv
import hashlib
import json
import random
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

LOGS = {
    "helpdesk": "1306e06414481a1debd845ea760b5ce8331d087ddc67d7f7ec300b4bea3f41b7",
    "bpi_12_w": "11a936ee00eb159df7c971da7f12209ed395b71398e53c21ed4883cd0fe3be4d",
}
DRAWS = 5000
SEED = 161202130


def require(check, message):
    if not check:
        raise ValueError(message)


def load(root, name):
    path = root / (name + ".csv")
    require(hashlib.sha256(path.read_bytes()).hexdigest() == LOGS[name], "unrecognized log")
    cases = defaultdict(list)
    with path.open(newline="", encoding="utf8") as f:
        reader = csv.reader(f)
        require(next(reader) == ["CaseID", "ActivityID", "CompleteTimestamp"], "unexpected header")
        for key, activity, time in reader:
            cases[key].append((activity, time.replace(" ", "T") + "Z"))
    return list(cases.values())


def split(cases):
    # No order is inferred from a case identifier or a timestamp tie.
    ordered = sorted(cases, key=lambda c: c[0][1])
    cutoff = ordered[2 * len(ordered) // 3][0][1]
    histories, test = [], []
    excluded = Counter()
    for case in ordered:
        if any(a[1] >= b[1] for a, b in zip(case, case[1:])):
            excluded["ambiguous_time"] += 1
        elif case[-1][1] < cutoff:
            histories.append(case)
        elif case[0][1] >= cutoff:
            test.append(case)
        else:
            excluded["overlap"] += 1
    return cutoff, histories, test, dict(excluded)


def probes(test):
    for case_id, case in enumerate(test):
        steps = [event[0] for event in case]
        for i in range(2, len(case)):
            yield case_id, tuple(steps[max(i - 16, 0):i]), steps[i]


def mode(counts):
    return min(counts, key=lambda x: (-counts[x], x), default=None)


class Evidence:
    def __init__(self):
        self.episodes = self.conflicts = self.unfinished = 0
        self.transitions = Counter()
        self.votes = Counter()
        self.first = {}

    def observe(self, seen):
        self.episodes += 1
        successors = [(key, activity) for key, activity in seen if activity is not None]
        self.transitions.update(activity for _, activity in successors)
        if len({activity for _, activity in successors}) > 1:
            self.conflicts += 1
        elif len(successors) < len(seen):
            self.unfinished += 1
        else:
            key, activity = successors[0]
            self.votes[activity] += 1
            self.first.setdefault(activity, key)

    def summary(self, depth):
        if not self.episodes:
            return None
        best = mode(self.votes)
        support = self.votes[best]
        return {
            "steps": depth, "episodes": self.episodes,
            "conflicts": self.conflicts, "unfinished": self.unfinished,
            "branches": [[a, self.votes[a], self.first[a]]
                         for a in sorted(self.votes, key=lambda a: (-self.votes[a], a))],
            "majority": best if support >= 2 and 2 * support > self.episodes else None,
        }


def evidence(histories, windows):
    # Independent exhaustive forward scan. No Rust match offsets or counts
    # determine the expected results, including source keys and loop handling.
    wanted = {w[i:]: Evidence() for w in windows for i in range(len(w))}
    for case_id, case in enumerate(histories):
        occurrences = defaultdict(list)
        steps = tuple(event[0] for event in case)
        for start in range(len(steps)):
            for end in range(start + 1, min(start + 16, len(steps)) + 1):
                key = steps[start:end]
                if key in wanted:
                    successor = steps[end] if end < len(steps) else None
                    occurrences[key].append((f"{case_id}:{end}", successor))
        for key, seen in occurrences.items():
            wanted[key].observe(seen)
    return wanted


def audit(windows, rows, catalog):
    require(len(rows) == len(windows), "wrong result count")
    outputs = {}
    for window, row in zip(windows, rows):
        cue = catalog[window[-1:]]
        longest = next((window[i:] for i in range(len(window) - 1)
                        if catalog[window[i:]].episodes >= 2), None)
        detail = catalog[longest] if longest else None
        expected = None if not cue.episodes else {
            "cue": cue.summary(1),
            "sequence": detail.summary(len(longest)) if detail else None,
        }
        require(row == expected, f"evidence mismatch for {window}")
        outputs[window] = {
            "last_transition": mode(cue.transitions),
            "cue_majority": row["cue"]["majority"] if row else None,
            "pooled_sequence": mode(detail.transitions) if detail else None,
            "sequence_majority": row["sequence"]["majority"] if detail else None,
        }
    return outputs


def rate(k, n):
    return round(k / n, 6) if n else None


def paired(pairs):
    # Sample entire cases to keep overlapping prefixes together.
    grouped = defaultdict(list)
    for case, delta in pairs:
        grouped[case].append(delta)
    population = [(sum(row), len(row)) for row in grouped.values()]
    if not population:
        return None
    rng = random.Random(SEED)
    estimates = []
    for _ in range(DRAWS):
        total = n = 0
        for diff, size in rng.choices(population, k=len(population)):
            total += diff
            n += size
        estimates.append(total / n)
    estimates.sort()
    return [round(estimates[i], 6) for i in (DRAWS // 40, -1 - DRAWS // 40)]


def scores(queries, outputs):
    rows = [(case, gold, outputs[w]) for case, w, gold in queries]
    result = {}
    for method in ("last_transition", "cue_majority", "pooled_sequence", "sequence_majority"):
        answered = [p[method] == gold for _, gold, p in rows if p[method] is not None]
        result[method] = {
            "answered": len(answered), "correct": sum(answered),
            "coverage": rate(len(answered), len(rows)),
            "accuracy_when_answered": rate(sum(answered), len(answered)),
            "correct_per_probe": rate(sum(answered), len(rows)),
        }
    comparisons = {}
    for method in ("last_transition", "cue_majority", "pooled_sequence"):
        pairs = []
        changed = 0
        for case, gold, p in rows:
            chosen, other = p["sequence_majority"], p[method]
            if chosen is None or other is None:
                continue
            pairs.append((case, (chosen == gold) - (other == gold)))
            changed += chosen != other
        wins = sum(d > 0 for _, d in pairs)
        losses = sum(d < 0 for _, d in pairs)
        comparisons[method] = {
            "both_answered": len(pairs), "changed": changed, "wins": wins, "losses": losses,
            "difference": rate(wins - losses, len(pairs)), "paired_95pct": paired(pairs),
        }
    return {"methods": result, "sequence_minus_baseline": comparisons}


def evaluate(args, name):
    cases = load(args.data, name)
    cutoff, histories, test, excluded = split(cases)
    queries = list(probes(test))
    windows = sorted({w for _, w, _ in queries})
    path = args.runs / (name + ".jsonl")
    if args.reader:
        data = json.dumps({"cutoff": cutoff, "histories": histories, "windows": windows}).encode()
        raw = subprocess.run([args.reader.resolve()], input=data, stdout=subprocess.PIPE,
                             check=True).stdout
    else:
        raw = path.read_bytes()
    rows = [json.loads(line) for line in raw.splitlines()]
    outputs = audit(windows, rows, evidence(histories, windows))
    if args.reader:
        path.write_bytes(raw)
    return {
        "cases": len(cases), "history": len(histories), "test": len(test), "cutoff": cutoff,
        "excluded": excluded, "probes": len(queries), "distinct_windows": len(windows),
        "test_cases_with_probes": len({case for case, _, _ in queries}),
        "sha256": LOGS[name], "evidence_sha256": hashlib.sha256(raw).hexdigest(),
        **scores(queries, outputs),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--runs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--reader", type=Path)
    group.add_argument("--rescore", action="store_true")
    args = parser.parse_args()
    args.runs.mkdir(exist_ok=True, parents=True)
    report = {"paired_case_draws": DRAWS, "seed": SEED,
              "logs": {name: evaluate(args, name) for name in LOGS}}
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
