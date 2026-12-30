"""Run workflow_windows against the BPI 2014 incident CSV or 2017 XES.GZ.

The Rust reader receives anonymized historical labels and partial live inputs.
All next-action labels for the evaluation cases stay in this process.
"""
import argparse
import csv
import gzip
import json
import random
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from collections import defaultdict
from datetime import datetime, timezone

ACTIONS = {
    "Assignment", "Reassignment", "Operator Update", "Communication with customer",
    "Communication with vendor", "External Vendor Assignment", "External Vendor Reassignment",
    "Pending vendor", "Analysis/Research", "Urgency Change", "Impact Change", "Callback Request",
    "Incident reproduction", "Referred", "Resolved", "Closed", "Reopen",
}


def incidents(path):
    rows = defaultdict(list)
    with open(path, encoding="utf-8-sig", newline="") as src:
        for r in csv.DictReader(src, delimiter=";"):
            key, clock = r["Incident ID"].strip(), r["DateStamp"].strip()
            if key and clock:
                t = datetime.strptime(clock, "%d-%m-%Y %H:%M:%S").replace(tzinfo=timezone.utc)
                label = r["IncidentActivity_Type"].strip()
                rows[key].append((t, r["IncidentActivity_Number"].strip(), label in ACTIONS, label))
    return rows.items()


def applications(path):
    with gzip.open(path, "rb") as src:
        for _, trace in ET.iterparse(src):
            if trace.tag.split("}")[-1] != "trace":
                continue
            key, rows = None, []
            for ch in trace:
                if ch.get("key") == "concept:name":
                    key = ch.attrib["value"]
                if ch.tag.split("}")[-1] != "event":
                    continue
                fields = {x.get("key"): x.get("value") for x in ch}
                t = datetime.fromisoformat(fields["time:timestamp"].replace("Z", "+00:00"))
                name = fields["concept:name"].strip()
                phase = fields.get("lifecycle:transition", "")
                label = name + "|" + phase
                act = label == "O_Create Offer|complete" or (
                    name.startswith("W_") and phase in {"start", "resume", "complete"})
                rows.append((t, len(rows), act, label))
            if rows:
                yield key, rows
            trace.clear()


def prepare(source, fixture):
    cases = []
    for key, rows in source:
        rows.sort(key=lambda r: r[:2])
        cases.append((rows[0][0], key, rows[-1][0], [r[2:] for r in rows]))
    cases.sort(key=lambda c: c[:2])
    target = cases[4 * len(cases) // 5:]
    memory = [e for _, _, end, e in cases[:3 * len(cases) // 5] if end < target[0][0]]
    print(len(memory), file=fixture)
    for events in memory:
        print(json.dumps(events), file=fixture)

    truth = []
    for _, key, _, events in target:
        eligible = [i for i in range(6, len(events)) if events[i][0]]
        if not eligible:
            continue
        rng = random.Random(f"20261229:primary:{key}")
        stop = rng.choice(eligible)
        offsets = (0, 1, 2) if rng.random() < .5 else rng.choice(((0, 2, 3), (0, 1, 3)))
        observed = [stop - i - 1 for i in reversed(offsets)]
        window = [events[i][1] for i in observed]
        if len(set(window)) < 2:
            continue
        # Independent complete action ledger plus only the known observations.
        live = [e for i, e in enumerate(events[:stop]) if e[0] or i in observed]
        print(json.dumps(dict(events=live, window=window)), file=fixture)
        truth.append(events[stop][1])
    print(f"{len(cases)} cases, {len(memory)} prior runs, {len(truth)} interruptions")
    return truth


def report(rows, truth):
    print("matched state", sum(r[4] > 0 for r in rows), "matched window", sum(r[5] > 0 for r in rows))
    for i, name in enumerate(("leader", "majority", "last", "window")):
        answered = sum(r[i] is not None for r in rows)
        correct = sum(r[i] == y for r, y in zip(rows, truth))
        print(name, "answered", answered, "correct", correct, "wrong", answered - correct)
        if i == 3:
            continue
        both = [(r[i], r[3], y) for r, y in zip(rows, truth) if r[i] and r[3]]
        changes = [(a, b, y) for a, b, y in both if a != b]
        print("  both", len(both), "changed", len(changes),
              "gained", sum(b == y for a, b, y in changes),
              "lost", sum(a == y for a, b, y in changes))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("year", choices=["2014", "2017"])
    parser.add_argument("log")
    parser.add_argument("--binary", default="target/release/examples/workflow_windows")
    args = parser.parse_args()
    reader = incidents if args.year == "2014" else applications
    with tempfile.TemporaryFile(mode="w+") as fixture:
        labels = prepare(reader(args.log), fixture)
        fixture.seek(0)
        result = subprocess.run([args.binary], stdin=fixture, stdout=subprocess.PIPE,
                                check=True, text=True)
    outputs = [json.loads(line) or [None] * 4 + [0, 0] for line in result.stdout.splitlines()]
    if len(outputs) != 2 * len(labels):
        raise ValueError("expected one row per interruption per configuration")
    for j, mode in enumerate(("FromStart", "LatestAction")):
        print(mode)
        report(outputs[j * len(labels):(j + 1) * len(labels)], labels)
