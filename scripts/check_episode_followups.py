"""Post-hoc audit of visible precedents for separately observed next steps.

The reader enumerates all recorded follow-ups before the evaluator consults
test successors. This is a provenance check, not a prediction metric.
"""
import argparse
import hashlib
import json
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

from episode_replay import LOGS, audit, evidence, load, probes, require, split

REPORT = Path(__file__).resolve().parents[1] / "docs/episode-results.json"


def occurrences(histories, wanted):
    # Count each successor at most once in each episode, even in a loop
    # with conflicting transitions or a final censored occurrence.
    events = {w: {} for w in wanted}
    for i, case in enumerate(histories):
        steps = tuple(e[0] for e in case)
        for end in range(1, len(steps)):
            for start in range(max(0, end - 16), end):
                matches = events.get(steps[start:end])
                if matches is not None:
                    matches.setdefault(steps[end], {}).setdefault(i, end)
    return events


def verify(profile, seen, result):
    branches = {next_step: (count, source) for next_step, count, source in profile["branches"]}
    expected = []
    for activity, positions in sorted(seen.items()):
        first = min(positions)
        votes, source = branches.get(activity, (0, f"{first}:{positions[first]}"))
        if not votes:
            basis = "UnresolvedOnly"
        elif profile["majority"] == activity:
            basis = "Majority"
        elif profile["majority"] is None:
            basis = "NoMajority"
        else:
            basis = "Exception"
        expected.append([activity, basis, len(positions), votes, source])
    require(result == expected, "incorrect precedent, vote count or witness")


def inspect(args, name):
    cutoff, histories, test, _ = split(load(args.data, name))
    queries = list(probes(test))
    windows = sorted({w for _, w, _ in queries})
    primary = (args.runs / (name + ".jsonl")).read_bytes()
    require(hashlib.sha256(primary).hexdigest() ==
            json.loads(REPORT.read_text())["logs"][name]["evidence_sha256"], "primary run changed")
    profiles = [json.loads(line) for line in primary.splitlines()]
    audit(windows, profiles, evidence(histories, windows))
    path = args.runs / (name + "-followups.jsonl")
    if args.reader:
        data = json.dumps({"cutoff": cutoff, "histories": histories, "windows": windows}).encode()
        raw = subprocess.run([args.reader.resolve(), "--follow-ups"], input=data,
                             stdout=subprocess.PIPE, check=True).stdout
    else:
        raw = path.read_bytes()
    witnesses = [json.loads(line) for line in raw.splitlines()]
    require(len(windows) == len(witnesses), "wrong number of evidence rows")
    wanted = {window[-p["steps"]:] for window, row in zip(windows, profiles)
              if row for p in row.values() if p}
    seen = occurrences(histories, wanted)
    assessments = {}
    checked = 0
    for w, row, outcome in zip(windows, profiles, witnesses):
        if row is None:
            require(outcome is None, "unseen cue acquired a witness")
            continue
        for kind, profile in row.items():
            if profile is None:
                require(outcome[kind] is None, "unsupported sequence acquired a witness")
                continue
            verify(profile, seen[w[-profile["steps"]:]], outcome[kind])
            checked += len(outcome[kind])
            if kind == "sequence":
                assessments[w] = (profile["majority"], {r[0]: r[1] for r in outcome[kind]})
    counts, disagreements = Counter(), Counter()
    for _, w, actual in queries:
        if w not in assessments:
            counts["NoRepeatedSequence"] += 1
            continue
        majority, observed = assessments[w]
        basis = observed.get(actual, "NoVisibleRecord")
        counts[basis] += 1
        if majority is not None and majority != actual:
            disagreements[basis] += 1
    if args.reader:
        path.write_bytes(raw)
    return {"verified_witness_entries": checked, "all_probes": dict(counts),
            "when_majority_differed": dict(disagreements),
            "followups_sha256": hashlib.sha256(raw).hexdigest()}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", required=True, type=Path)
    parser.add_argument("--runs", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--reader", type=Path)
    group.add_argument("--rescore", action="store_true")
    args = parser.parse_args()
    result = {n: inspect(args, n) for n in LOGS}
    args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
