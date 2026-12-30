"""Clipping plus consistent renumbering. See docs/BOUND_FRAGMENTS.md.

Supply Schema-Guided Dialogue JSON files in order, or one prepared
AgentInstruct development history.jsonl. No labels enter the Rust process.
"""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
import math
from pathlib import Path
import random
import re
import subprocess

SEED = 20261230
ARMS = ("old_union", "independent", "bound")
MODES = ("clean", "clipped", "renamed", "both", "swap", "split")


def dialogues(files):
    if len(files) == 1 and files[0].suffix == ".jsonl":
        episodes = defaultdict(list)
        with files[0].open() as src:
            for line in src:
                row = json.loads(line)
                if row["role"] == "observation":
                    episodes[row["episode"]].append((row["step"], row["text"]))
        for episode in episodes.values():
            yield [text for _, text in sorted(episode)]
    else:
        for path in files:
            for row in json.loads(path.read_text()):
                yield [turn["utterance"] for turn in row["turns"]]


def clip(row, rng):
    keep = [i for i, word in enumerate(row) if word.isalpha()]
    selected = set(rng.sample(keep, (len(keep) + 1) // 2))
    return [w for i, w in enumerate(row) if i in selected or w.isdecimal()]


def cases(rows, rng):
    ids = {}
    clipped = [clip(row, rng) for row in rows]

    def renamed(lines):
        return [[ids.setdefault(w, str(900000000 + len(ids))) if w.isdecimal() else w
                 for w in row] for row in lines]

    renamed_full = renamed(rows)
    both = renamed(clipped)
    yield "clean", rows
    yield "clipped", clipped
    yield "renamed", renamed_full
    yield "both", both
    yield "swap", [both[1], both[0], both[2]]
    seen = set()
    for i, row in enumerate(both):
        for j, word in enumerate(row):
            if word.isdecimal() and word in seen:
                split = [line.copy() for line in both]
                split[i][j] = str(900000000 + len(ids))
                yield "split", split
                return
            seen.add(word)


def prepare(source):
    history, queries, labels = [], [], []
    total = 0
    for index, session in enumerate(source):
        total += 1
        rows = [re.findall("[a-z]+|[0-9]+", s.lower()) or ["emptyutterancemarker"]
                for s in session]
        enrolled = (index + 1) % 5 != 0
        run = len(history)
        if enrolled:
            history.append([" ".join(row) for row in rows])
        options = [(i, j, i + 3) for i in range(len(rows) - 3) for j in (i + 1, i + 2)
                   if any(w.isdecimal() for k in (i, j, i + 3) for w in rows[k])]
        if not options:
            continue
        rng = random.Random(f"{SEED}:{index}")
        steps = rng.choice(options)
        for mode, probe in cases([rows[i] for i in steps], rng):
            queries.append([" ".join(row) for row in probe])
            labels.append((mode, [run, steps[-1]] if enrolled else None))
    return dict(history=history, queries=queries), labels, total


def paired_interval(deltas):
    # One primary observation per dialogue. Sample from the three possible
    # paired differences with their observed multiplicities.
    rng = random.Random(SEED)
    draws = sorted(sum(rng.choices(deltas, k=len(deltas))) for _ in range(10000))
    scale = 100 / len(deltas)
    return [round(scale * x, 3) for x in (sum(deltas), draws[249], draws[9749])]


def evaluate(labels, outputs):
    counts = {key: Counter() for key in MODES}
    deltas = []
    for (mode, target), answers in zip(labels, outputs, strict=True):
        c = counts[mode]
        if target is None:
            c["absent"] += 1
            for arm, hits in zip(ARMS, answers, strict=True):
                c[arm + "_absent_unique"] += len(hits) == 1
            continue
        c["enrolled"] += 1
        if mode in ("split", "swap"):
            c["unsupported"] += not answers[2]
            for arm, hits in zip(ARMS, answers, strict=True):
                c[arm + "_unsupported_unique"] += not answers[2] and len(hits) == 1
            c["different_source"] += len(answers[2]) == 1 and answers[2][0] != target
        elif target not in answers[2]:
            raise ValueError(f"lost valid placement in {mode}")
        for arm, hits in zip(ARMS, answers, strict=True):
            c[arm + "_correct"] += hits == [target]
            c[arm + "_wrong"] += len(hits) == 1 and hits[0] != target
            c[arm + "_ambiguous"] += len(hits) > 1
        if mode == "both":
            deltas.append(int(answers[2] == [target]) - int(answers[0] == [target]))
    if not deltas:
        raise ValueError("no eligible enrolled probes")
    # The paired difference is bounded between -1 and +1. Use a conservative
    # companion interval when bootstrap samples have very little variation.
    gain = sum(deltas) / len(deltas)
    radius = math.sqrt(2 * math.log(40) / len(deltas))
    limits = [round(x * 100, 3) for x in (max(-1, gain - radius), min(1, gain + radius))]
    return dict(counts=counts, gain_pp_and_95_interval=paired_interval(deltas),
                hoeffding_95_pp=limits,
                wins=deltas.count(1), losses=deltas.count(-1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--binary", default="target/release/examples/bound_fragments")
    args = parser.parse_args()
    fixture, labels, total = prepare(dialogues(args.files))
    data = json.dumps(fixture, separators=(",", ":")).encode()
    output = subprocess.run([args.binary], input=data, stdout=subprocess.PIPE, check=True).stdout
    result = evaluate(labels, [json.loads(line) for line in output.splitlines()])
    result.update(dialogues=total, memory=len(fixture["history"]), probes=len(labels),
                  records=sum(map(len, fixture["history"])),
                  input_sha256=hashlib.sha256(data).hexdigest(),
                  output_sha256=hashlib.sha256(output).hexdigest())
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
