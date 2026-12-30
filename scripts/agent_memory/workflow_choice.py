"""Conditional choice model for the fixed, witnessed alternative list."""
import argparse
import json
import math
from pathlib import Path
import random

from prepare import read_lines, sha
from score import ActionHistory, WORKFLOWS, check, merge, paired, verify_files
from workflow_alternatives import READERS, resolve
from workflow_confidence import METHOD, SEED, tags
from workflow_first import distribution, order as fixed_order, report
from workflow_folds import FOLDS


def features(name, path, immediate, votes, scores, ranks, semantic, lexical):
    """Nominations share an episode count. A missing score has a separate indicator."""
    seen = name in path
    latest = bool(path and name == path[-1])
    freq = math.log1p(votes[name]) / 5
    row = [seen, latest, immediate and seen, immediate and latest, freq, freq * seen]
    for dist in (semantic, lexical):
        p = dist[name]
        value = math.log(.0001 + p) / 3
        row.extend([value, p, seen * value, immediate * value])
    for method in READERS:
        rank = ranks[method].get(name)
        row.extend([rank == 0, rank == 1, rank == 2])
    for method in (METHOD, "workflow_latest", "workflow_distinctive"):
        anchor = scores[method].get(name)
        if anchor:
            value = anchor["score"]
            weight = anchor["weight"]
            check(math.isfinite(value) and value >= 0 and 0 < weight <= 1.000001,
                  "invalid historical evidence")
            row.extend([value, math.log(.001 + value) / 4, weight,
                        anchor["recorded_actions"] == anchor["shared_actions"] == len(path)])
        else:
            row.extend([0.] * 4)
    return tuple(map(float, row))


def candidates(inputs, predictions, context, plain, fold=None):
    def steps():
        for r in read_lines(inputs / "history.jsonl"):
            if fold is not None:
                check(int(r["episode"], 16) % FOLDS != fold, "overlapping episodes")
            yield r
    bank = ActionHistory(steps())
    queries = {}
    for q in read_lines(inputs / "queries.jsonl"):
        check(q["key"] not in queries, "repeated query")
        queries[q["key"]] = q
    answers, proofs = merge([predictions], queries.keys())
    for (key, q), dense, sparse in zip(queries.items(), read_lines(context),
                                       read_lines(plain), strict=True):
        check(key == dense["key"] == sparse["key"], "misaligned query")
        methods = answers[key]
        scores = {}
        for method, latest in WORKFLOWS.items():
            support = proofs.get(key, {}).get(method)
            bank.verify(q, methods[method], support, latest)
            anchors = support["anchors"] if support else []
            scores[method] = dict(zip(methods[method], anchors, strict=True))
        semantic = distribution(bank, q, dense["entries"])
        lexical = distribution(bank, q, sparse["entries"])
        path, votes = bank.counts(q, True)
        immediate = bool(q["events"] and q["events"][-1][0] == "action")
        ranks = {m: {name: i for i, name in enumerate(methods[m])} for m in READERS}
        nominees = dict.fromkeys(a for names in [*ranks.values(), path] for a in names)
        rows = {a: features(a, path, immediate, votes, scores, ranks, semantic, lexical)
                for a in nominees if a in semantic}
        yield key, rows, methods[METHOD]


def value(weights, row):
    return math.sumprod(weights, row)


def fit(examples):
    """Minimize conditional log loss over the eligible nominations in each decision."""
    check(bool(examples), "no training decisions")
    size = len(examples[0][0][0])
    w, accum = [0.] * size, [1.] * size
    rng = random.Random(SEED)
    indices = list(range(len(examples)))
    average = [0.] * size
    for epoch in range(8):
        rng.shuffle(indices)
        for i in indices:
            group, label = examples[i]
            logits = [value(w, x) for x in group]
            peak = max(logits)
            mass = [math.exp(z - peak) for z in logits]
            denom = sum(mass)
            probabilities = [p / denom for p in mass]
            for j, column in enumerate(zip(*group, strict=True)):
                gradient = column[label] - math.sumprod(probabilities, column)
                accum[j] += gradient ** 2
                w[j] += .15 * gradient / math.sqrt(accum[j])
        if epoch >= 4:
            for j, x in enumerate(w):
                average[j] += x / 4
    return average


def train(folds, directory):
    examples, hashes, archive, seen = [], [], set(), set()
    validation = {}
    for i in range(FOLDS):
        data = folds / str(i)
        spec, _, labels = verify_files(data)
        check((spec["dataset"], spec["split"], spec["fold"]) == ("abcd", "train", i), "wrong split")
        archive.add(spec["history_sha256"])
        files = (data / "predictions.jsonl", directory / f"c-{i}.jsonl", directory / f"text-{i}.jsonl")
        hashes.append([sha(p) for p in files])
        if i == FOLDS - 1:
            trial = fit(examples)
            validation = dict(n=0, labeled=0, learned=0, entered=0, recovered=0, displaced=0)
        for key, rows, original in candidates(data / "inputs", *files, fold=i):
            label = labels[key]
            check(int(label["episode"], 16) % FOLDS == i and key not in seen, "wrong question")
            seen.add(key)
            target = label["expected"]
            if i == FOLDS - 1:
                best = max(rows, key=lambda k: value(trial, rows[k]), default=None)
                validation["n"] += 1
                validation["labeled"] += original[:1] == [target]
                validation["learned"] += best == target
                validation["entered"] += best is not None and best not in original
                validation["recovered"] += best == target and target not in original
                validation["displaced"] += original[:1] == [target] and best not in original
            # Conditional training requires at least two options and the chosen
            # action. The evaluation includes every decision, even an empty list.
            if len(rows) >= 2 and target in rows:
                examples.append((list(rows.values()), list(rows).index(target)))
    check(len(archive) == 1, "mixed training histories")
    return dict(history_sha256=archive.pop(), readers=READERS, hashes=hashes, examples=len(examples),
                decisions=len(seen), diagnostic=validation, weights=fit(examples))


def reorder(inputs, predictions, context, plain, offers, model):
    check(sha(inputs / "history.jsonl") == model["history_sha256"], "wrong training history")
    check(tuple(model["readers"]) == READERS, "wrong readers")
    weights = model["weights"]
    check(all(map(math.isfinite, weights)), "non-finite weights")
    slates = resolve(inputs, offers, predictions)
    ids = {r["key"]: r["witnesses"] for r in json.loads(offers.read_text())}
    result = []
    for key, rows, _ in candidates(inputs, predictions, context, plain):
        names = slates[key]
        check(set(names) <= rows.keys(), "source without a nomination")
        ranking = sorted(range(len(names)), key=lambda j: value(weights, rows[names[j]]), reverse=True)
        result.append(dict(key=key, witnesses=[ids[key][j] for j in ranking]))
    return result


def complete(rows):
    """Every next action must match. Each conversation has equal weight."""
    complete_by_episode = {}
    for _, episode, _, hits, _ in rows:
        flags = complete_by_episode.setdefault(episode, dict.fromkeys(hits, True))
        check(hits.keys() == flags.keys(), "inconsistent comparisons")
        for method, hit in hits.items():
            flags[method] &= hit
    n = len(complete_by_episode)
    systems = {m: [flags[m] for flags in complete_by_episode.values()] for m in rows[0][3]}
    return dict(n=n, correct={m: sum(x) for m, x in systems.items()},
                comparisons=paired("selected", systems, list(range(n)), 10000, SEED))


def evaluate(data, predictions, context, plain, offers, model, exported):
    spec, queries, labels = verify_files(data)
    check((spec["dataset"], spec["split"]) == ("abcd", "dev"), "development only")
    inputs = data / "inputs"
    proposed = json.loads(exported.read_text())
    expected = reorder(inputs, predictions, context, plain, offers, model)
    check(expected == proposed, "export differs from recorded choices")
    fixed = fixed_order(inputs, predictions, context, offers)["selections"]
    direct = fixed_order(inputs, predictions, context)["selections"]
    bank = ActionHistory(read_lines(inputs / "history.jsonl"))
    answers, _ = merge([predictions], queries.keys())
    original = {r["key"]: r["witnesses"] for r in json.loads(offers.read_text())}

    def rows():
        from collections import Counter

        for row, old, control in zip(proposed, fixed, direct, strict=True):
            key = row["key"]
            check(key == old["key"] == control["key"], "mismatched decisions")
            check(sorted(row["witnesses"]) == sorted(original[key]), "source set changed")
            actions = [bank.witness[w][1] for w in row["witnesses"]]
            labeled = answers[key][METHOD]
            gold = labels[key]["expected"]
            path, known = bank.counts(queries[key], False)
            events = queries[key]["events"]
            slices = tags(path, bool(events and events[-1][0] == "action"), gold, known)
            outside = bool(actions and actions[0] not in labeled)
            hit = actions[:1] == [gold]
            first = labeled[:1] == [gold]
            flags = Counter(decisions=1, changed=labeled[:1] != actions[:1],
                            recovered=gold in actions and gold not in labeled,
                            recovered_first=hit and outside, displaced_first=outside and first,
                            promoted_outside=outside, top3=gold in actions)
            hits = dict(selected=hit, labeled=first, logistic=answers[key]["logistic"][:1] == [gold])
            for k, r in (("fixed", old), ("direct", control)):
                hits[k] = [bank.witness[w][1] for w in r["witnesses"][:1]] == [gold]
            yield key, labels[key]["episode"], slices, hits, flags
    data_rows = list(rows())
    return dict(results=report(data_rows, True), episodes=complete(data_rows),
                exported_sha256=sha(exported),
                input_sha256=[sha(f) for f in (predictions, context, plain, offers)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    cv = modes.add_parser("train")
    cv.add_argument("folds", type=Path)
    cv.add_argument("directory", type=Path)
    for mode, first in (("order", "inputs"), ("evaluate", "data")):
        cmd = modes.add_parser(mode)
        for field in (first, "predictions", "context", "plain", "offers", "model"):
            cmd.add_argument(field, type=Path)
        if mode == "evaluate":
            cmd.add_argument("exported", type=Path)
    args = parser.parse_args()
    if args.mode == "train":
        output = train(args.folds, args.directory)
    elif args.mode == "evaluate":
        output = evaluate(args.data, args.predictions, args.context, args.plain, args.offers,
                          json.loads(args.model.read_text()), args.exported)
    else:
        output = reorder(args.inputs, args.predictions, args.context, args.plain, args.offers,
                         json.loads(args.model.read_text()))
    print(json.dumps(output, indent=2, sort_keys=True, allow_nan=False))
