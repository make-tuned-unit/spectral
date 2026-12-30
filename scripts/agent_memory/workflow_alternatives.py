"""Test whether pooling nominations can improve the two alternatives to a fixed leader."""
import argparse
from collections import defaultdict
from dataclasses import dataclass
import json
import math
from pathlib import Path

from prepare import read_lines, sha
from score import ActionHistory, WORKFLOWS, check, clusters, merge, paired, verify_files
from workflow_confidence import METHOD, SEED, fit, linear, tags
from workflow_folds import FOLDS

READERS = (METHOD, *sorted(WORKFLOWS.keys() - {METHOD}), "logistic", "tfidf_k50", "bm25_k50")


@dataclass
class Alternatives:
    original: list
    candidates: list
    features: list
    reciprocal: list
    witnesses: list
    target: str = ""


def sources(bank):
    """Index a representative of each eligible transition in history order."""
    first = {}
    for key, (past, action) in bank.witness.items():
        if key in bank.first:
            first.setdefault((past[-1:], action), key)
    return first


def propose(bank, first, query, methods, support):
    for reader, latest in WORKFLOWS.items():
        bank.verify(query, methods[reader], support.get(reader), latest)
    original = methods[METHOD]
    slate = Alternatives(original, [], [], [], [])
    if len(original) < 2:
        return slate
    past, counts = bank.counts(query, True)
    immediate = query["events"][-1][0] == "action"
    order = [methods[r] for r in READERS]
    pool = dict.fromkeys(action for names in [*order, past] for action in names)
    for name in pool:
        if name == original[0] or not counts[name]:
            continue
        key = first[past[-1:], name]
        check(key in bank.first and bank.witness[key][0][-1:] == past[-1:] and
              bank.witness[key][1] == name, "missing first-occurrence source")
        ranks = [items.index(name) + 1 if name in items else 0 for items in order]
        seen = name in past
        latest = bool(past and name == past[-1])
        votes = math.log1p(counts[name]) / 8
        values = [1., seen, latest, votes, votes * seen, immediate * seen, immediate * latest]
        for rank in ranks:
            values.extend([rank == 1, rank == 2, rank == 3, seen and rank > 0])
        slate.candidates.append(name)
        slate.features.append(tuple(map(float, values)))
        slate.reciprocal.append(sum(1 / (60 + rank) for rank in ranks if rank))
        slate.witnesses.append(key)
    check(set(original[1:]) <= set(slate.candidates), "lost original alternative")
    return slate


def select(slate, scores):
    size = max(len(slate.original) - 1, 0)
    check(len(scores) == len(slate.candidates), "missing scores")
    order = sorted(range(len(scores)), key=scores.__getitem__, reverse=True)
    return slate.original[:1] + [slate.candidates[i] for i in order[:size]]


def replay(data, predictions, digest, fold=None):
    manifest, queries, gold = verify_files(data)
    split = "dev" if fold is None else "train"
    check(manifest["dataset"] == "abcd" and manifest["split"] == split, "unexpected archive")
    if fold is not None:
        check(manifest["fold"] == fold and manifest["history_sha256"] == digest, "wrong fold")

    def history():
        for row in read_lines(data / "inputs/history.jsonl"):
            check(int(row["episode"], 16) % FOLDS != fold, "training leakage")
            yield row

    bank = ActionHistory(history())
    first = sources(bank)
    methods, evidence = merge([predictions], queries.keys())
    for key, q in queries.items():
        slate = propose(bank, first, q, methods[key], evidence.get(key, {}))
        label = gold[key]
        if fold is not None:
            check(int(label["episode"], 16) % FOLDS == fold, "wrong scoring fold")
        slate.target = label["expected"]
        actions, known = bank.counts(q, False)
        immediate = bool(q["events"] and q["events"][-1][0] == "action")
        yield key, slate, label["episode"], tags(actions, immediate, slate.target, known)


def train(folds):
    history = json.loads((folds / "0/manifest.json").read_text())["history_sha256"]
    rows = []
    training = set()
    for i in range(FOLDS):
        path = folds / str(i)
        for key, slate, _, _ in replay(path, path / "predictions.jsonl", history, i):
            check(key not in training, "repeated question")
            training.add(key)
            if slate.target not in slate.original[:1]:
                rows.append(slate)
    return dict(readers=READERS, training=len(training), leader_errors=len(rows),
                weights=fit(rows), history_sha256=history,
                folds_sha256=[sha(folds / str(i) / "predictions.jsonl") for i in range(FOLDS)])


def validate(model, history):
    check(sha(history) == model["history_sha256"], "wrong training source")
    check(tuple(model["readers"]) == READERS, "wrong reader order")
    weights = model["weights"]
    check(len(weights) == 7 + 4 * len(READERS) and all(map(math.isfinite, weights)),
          "invalid model")
    return weights


def offer(inputs, predictions, model):
    """Export source IDs only. All scoring files are unnecessary here."""
    path = inputs / "history.jsonl"
    weights = validate(model, path)
    bank = ActionHistory(read_lines(path))
    first = sources(bank)
    queries = {}
    for q in read_lines(inputs / "queries.jsonl"):
        check(q["key"] not in queries, "duplicate query")
        queries[q["key"]] = q
    methods, evidence = merge([predictions], queries.keys())
    output = []
    for key, q in queries.items():
        support = evidence.get(key, {})
        slate = propose(bank, first, q, methods[key], support)
        selected = select(slate, [linear(weights, x) for x in slate.features])
        witnesses = dict(zip(slate.candidates, slate.witnesses, strict=True))
        # Preserve every retained labeled witness, including the leader.
        anchors = support.get(METHOD, {}).get("anchors", [])
        for name, anchor in zip(slate.original, anchors, strict=True):
            witnesses[name] = anchor["witness"]
        output.append(dict(key=key, witnesses=[witnesses[name] for name in selected]))
    return output


def resolve(inputs, offers, predictions):
    """Check exported sources directly in the action stream, independently of ActionHistory."""
    records = {}
    for row in read_lines(inputs / "history.jsonl"):
        if row["step"] == 0:
            previous, seen = None, set()
        if row["role"] == "action":
            if previous not in seen:
                records[row["key"]] = (previous, row["text"])
                seen.add(previous)
            previous = row["text"]
    latest = {q["key"]: next((v for r, v in reversed(q["events"]) if r == "action"), None)
              for q in read_lines(inputs / "queries.jsonl")}
    proposed = {}
    for item in json.loads(offers.read_text()):
        key = item["key"]
        check(key in latest and key not in proposed, "unexpected or duplicate offer")
        proposed[key] = item["witnesses"]
    check(proposed.keys() == latest.keys(), "missing offer")
    resolved = {}
    for row in read_lines(predictions):
        key = row["key"]
        witnesses = proposed[key]
        original = row["methods"][METHOD]
        check(len(witnesses) == len(original) <= 3, "changed shortlist budget")
        anchors = row.get("support", {}).get(METHOD, {}).get("anchors", [])
        retained = dict(zip(original, (a["witness"] for a in anchors), strict=True))
        names = []
        for witness in witnesses:
            check(witness in records and records[witness][0] == latest[key], "ineligible source")
            name = records[witness][1]
            check(name not in names and retained.get(name, witness) == witness, "invalid witness")
            names.append(name)
        check(names[:1] == original[:1], "changed leader")
        resolved[key] = names
    check(resolved.keys() == latest.keys(), "missing predictions")
    return resolved


def evaluate(data, predictions, model, offers):
    weights = validate(model, data / "inputs/history.jsonl")
    history = model["history_sha256"]
    resolved = resolve(data / "inputs", offers, predictions)
    results = defaultdict(list)
    for key, slate, episode, labels in replay(data, predictions, history):
        combined = select(slate, [linear(weights, x) for x in slate.features])
        check(combined == resolved[key], "exported choices differ")
        fusion = select(slate, slate.reciprocal)
        hits = dict(original=slate.target in slate.original, fusion=slate.target in fusion,
                    combined=slate.target in resolved[key])
        for label in labels:
            results[label].append((key, episode, hits))
    summary = {}
    for label, cases in results.items():
        group = clusters("abcd", {k: {"episode": e} for k, e, _ in cases})
        systems = {name: [h[name] for _, _, h in cases] for name in cases[0][2]}
        summary[label] = dict(n=len(cases), **{k: sum(v) for k, v in systems.items()},
                              comparisons=paired("combined", systems, group, 10000, SEED))
    return {**model, "predictions_sha256": sha(predictions), "results": summary,
            "offers_sha256": sha(offers), "witnesses_checked": sum(map(len, resolved.values()))}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    modes.add_parser("train").add_argument("folds", type=Path)
    for command, directory in (("offer", "inputs"), ("evaluate", "data")):
        cmd = modes.add_parser(command)
        cmd.add_argument(directory, type=Path)
        cmd.add_argument("predictions", type=Path)
        cmd.add_argument("model", type=Path)
        if command == "evaluate":
            cmd.add_argument("offers", type=Path)
    args = parser.parse_args()
    if args.mode == "train":
        output = train(args.folds)
    else:
        model = json.loads(args.model.read_text())
        if args.mode == "offer":
            output = offer(args.inputs, args.predictions, model)
        else:
            output = evaluate(args.data, args.predictions, model, args.offers)
    print(json.dumps(output, sort_keys=True, indent=2, allow_nan=False))
