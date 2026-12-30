"""Cross-fit on ABCD training histories and test one fixed policy on development only.

The comparison uses recorded actions. It cannot establish success.
Fit and evaluate are separate to keep development labels out of training.
"""
import argparse
from collections import Counter
from dataclasses import dataclass
import json
import math
from pathlib import Path
import random

from prepare import read_lines, sha
from score import ActionHistory, check, clusters, merge, paired, verify_files
from workflow_folds import FOLDS

METHOD = "workflow_labeled"
CONTROLS = ("logistic", "bm25_prefix_nearest", "last_action")
COVERAGES = (80, 90, 95)
SEED = 20261220


@dataclass
class Decision:
    episode: str
    target: str
    candidates: list
    features: list
    margin: float
    tags: list
    controls: dict
    gap: str = ''


def features(actions, immediate, names, support):
    """A supported candidate's position, evidence and relationship to the past."""
    if not names:
        return []
    anchors = support["anchors"]
    check(len(anchors) == len(names) <= 3, "wrong shortlist length")
    check(all("score" in a and "weight" in a for a in anchors), "use --action-margins")
    n = support["episodes"]
    depth = len(actions)
    best = anchors[0]["score"]
    result = []
    for i, (name, a) in enumerate(zip(names, anchors)):
        score, weight = a["score"], a["weight"]
        check(math.isfinite(score) and 0 <= score <= best and 0 < weight <= 1 + 1e-8,
              "invalid support")
        other = max((b["score"] for j, b in enumerate(anchors) if j != i), default=0.)
        rel = score / best if best else 0.
        gap = (score - other) / best if best else 0.
        seen = name in actions
        latest = bool(actions and name == actions[-1])
        result.append(tuple(map(float, (
            1, i == 0, i == 1, score, weight, rel, gap, gap * abs(gap),
            math.log(max(weight, 1e-8)) / 8, math.log1p(a["votes"]) / 8,
            a["votes"] / n, support["unfinished"] / n, support["count_only"],
            min(depth, 8) / 8, depth == 0, immediate,
            a["shared_actions"] == depth == a["recorded_actions"],
            depth > 0 and actions[-1] in actions[:-1],
            seen, latest, seen * gap, latest * gap, immediate * gap, immediate * seen,
        ))))
    return result


def tags(actions, immediate, target, known):
    labels = ["all", "repeat" if target in actions else "new"]
    if target in actions:
        labels.append("same" if target == actions[-1] else "return")
    if not actions:
        labels.append("start")
    elif actions[-1] in actions[:-1]:
        labels.append("after_repeat")
    if immediate:
        labels.append("consecutive")
    if not known:
        labels.append("unseen_prefix")
    return labels


def observed(q, names, proof, bank):
    bank.verify(q, names, proof, latest=True)
    actions, known = bank.counts(q, False)
    immediate = bool(q["events"] and q["events"][-1][0] == "action")
    return features(actions, immediate, names, proof), actions, known, immediate


def shortlist_gap(bank, transitions, query, target):
    """Audit a missing target after scoring. Never used to choose an action."""
    prefix, counts = bank.counts(query, True)
    if counts is None:
        return "no_state"
    if votes := counts[target]:
        return "one_vote" if votes == 1 else "multiple_votes"
    if (prefix[-1:], target) in transitions:
        return "later_occurrence_only"
    return "no_transition"


def read(data, predictions, split, fold=None):
    manifest, queries, gold = verify_files(data)
    check(manifest["dataset"] == "abcd" and manifest["split"] == split and
          split in ("dev", "train"), "wrong replay")
    if fold is not None:
        check(manifest["fold"] == fold, "wrong fold")
    answers, supports = merge([predictions], gold.keys())

    def history():
        for row in read_lines(data / "inputs/history.jsonl"):
            if fold is not None:
                check(int(row["episode"], 16) % FOLDS != fold, "query episode in memory")
            yield row

    bank = ActionHistory(history())
    transitions = {(past[-1:], label) for past, label in bank.witness.values()}
    result = {}
    for key, label in gold.items():
        if fold is not None:
            check(int(label["episode"], 16) % FOLDS == fold, "wrong query partition")
        q = queries[key]
        predicted = answers[key][METHOD]
        proof = supports.get(key, {}).get(METHOD)
        x, actions, known, immediate = observed(q, predicted, proof, bank)
        check(label["depth"] == len(actions), "wrong action depth")
        margin = proof["runner_up_share"] if predicted else 2.
        check(not predicted or 0 <= margin <= 1, "missing runner-up share")
        target = label["expected"]
        controls = {m: answers[key][m][:1] == [target] for m in CONTROLS if m in answers[key]}
        gap = "" if target in predicted else shortlist_gap(bank, transitions, q, target)
        result[key] = Decision(label["episode"], target, predicted, x, margin,
                               tags(actions, immediate, target, known), controls, gap)
    return result, manifest


def linear(weights, x):
    return sum(w * v for w, v in zip(weights, x, strict=True))


def fit(rows):
    """Fixed logistic model. All candidate rows of each training episode are out of fold."""
    samples = [(x, name == row.target) for row in rows
               for name, x in zip(row.candidates, row.features, strict=True)]
    weights = [0.] * len(samples[0][0])
    accum = [1.] * len(weights)
    rng = random.Random(SEED)
    for _ in range(8):
        rng.shuffle(samples)
        for x, hit in samples:
            z = max(-35., min(35., linear(weights, x)))
            error = hit - 1 / (1 + math.exp(-z))
            for j, value in enumerate(x):
                grad = value * error
                accum[j] += grad * grad
                weights[j] += .15 * grad / math.sqrt(accum[j])
    return weights


def train(root):
    examples = {}
    hashes = []
    sources = set()
    for fold in range(FOLDS):
        path = root / str(fold)
        predictions = path / "predictions.jsonl"
        rows, manifest = read(path, predictions, "train", fold)
        check(examples.keys().isdisjoint(rows), "repeated training question")
        examples.update(rows)
        sources.add(manifest["history_sha256"])
        hashes.append(sha(predictions))
    check(len(sources) == 1, "mixed training histories")
    records = list(examples.values())
    check(all(set(d.controls) == set(CONTROLS) for d in records), "missing training control")
    return {"weights": fit(records), "history_sha256": sources.pop(), "predictions_sha256": hashes,
            "training": summarize(records), "episodes": len({r.episode for r in records})}


def summarize(records, choices=None):
    totals = {}
    for i, row in enumerate(records):
        for tag in row.tags:
            c = totals.setdefault(tag, Counter())
            c.update(n=1, original=row.candidates[:1] == [row.target], top3=row.target in row.candidates,
                     **row.controls)
            if row.gap:
                c[row.gap] += 1
            if choices is not None:
                c["reranked"] += choices[i] == row.target
    return totals


def comparison(new, old, groups):
    results = {"candidate": list(map(int, new)), "original": list(map(int, old))}
    return paired("candidate", results, groups, 10000, SEED)["original"]


def review_order(weights, items):
    """Lowest confidence first. Leaders and all witnesses remain unchanged."""
    def priority(item):
        key, candidates = item
        value = linear(weights, candidates[0]) if candidates else -math.inf
        return value, key
    return [k for k, _ in sorted(items, key=priority)]


def review(inputs, predictions, model):
    """Return opaque IDs in review order, without any scoring files."""
    history = inputs / "history.jsonl"
    check(sha(history) == model["history_sha256"], "wrong training source")
    bank = ActionHistory(read_lines(history))
    queries = {}
    for q in read_lines(inputs / "queries.jsonl"):
        check(q["key"] not in queries, "duplicate query")
        queries[q["key"]] = q
    answers, supports = merge([predictions], queries.keys())
    items = []
    for key, q in queries.items():
        x, *_ = observed(q, answers[key][METHOD], supports.get(key, {}).get(METHOD), bank)
        items.append((key, x))
    return review_order(model["weights"], items)


def evaluate(data, predictions, model):
    rows, manifest = read(data, predictions, "dev")
    check(model["history_sha256"] == next(f["sha256"] for f in manifest["inputs"]
                                         if f["name"] == "history.jsonl"), "wrong training source")
    group = clusters("abcd", {k: {"episode": d.episode} for k, d in rows.items()})
    keys = list(rows)
    records = list(rows.values())
    choices = []
    for row in records:
        scores = [linear(model["weights"], x) for x in row.features]
        # Never offer a label outside the original supported list. Keep ties stable.
        choices.append(row.candidates[max(range(len(scores)), key=scores.__getitem__)]
                       if scores else None)
    original = [r.candidates[:1] == [r.target] for r in records]
    reranked = [r.target == name for r, name in zip(records, choices)]
    # Compare a fixed number of original leaders. Sorting uses no target data.
    # Give both methods the same label-independent tie break.
    margin_order = sorted(range(len(keys)), key=lambda i: (-records[i].margin, keys[i]), reverse=True)
    queue = review_order(model["weights"], ((k, d.features) for k, d in rows.items()))
    positions = {k: i for i, k in enumerate(keys)}
    model_order = [positions[key] for key in reversed(queue)]
    rates = {}
    # A common zero reference makes every contrast (old errors - new errors).
    # Share cluster draws so the simultaneous band includes all three cuts.
    differences = {"zero": [0] * len(records)}
    repeat_misses = {i for i, row in enumerate(records) if not original[i] and "repeat" in row.tags}
    for coverage in COVERAGES:
        n = round(len(rows) * coverage / 100)
        check(sum(bool(r.candidates) for r in records) >= n, "insufficient supported answers")
        left, right = set(margin_order[:n]), set(model_order[:n])
        wrong_old = [i in left and not hit for i, hit in enumerate(original)]
        wrong_new = [i in right and not hit for i, hit in enumerate(original)]
        differences[str(coverage)] = [b - a for a, b in zip(wrong_old, wrong_new)]
        rates[str(coverage)] = dict(accepted=n, changed=len(right - left),
                               original_errors=sum(wrong_old), model_errors=sum(wrong_new),
                               original_repeat_errors_flagged=len(repeat_misses - left),
                               model_repeat_errors_flagged=len(repeat_misses - right))
    intervals = paired("zero", differences, group, 10000, SEED)
    for coverage, interval in intervals.items():
        rates[coverage]["avoided_per_decision"] = interval
    return dict(predictions_sha256=sha(predictions), manifest_sha256=sha(data / "manifest.json"),
                counts=summarize(records, choices), episodes=len(set(group)),
                reranked_minus_original=comparison(reranked, original, group), coverage=rates)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    learn = modes.add_parser("train")
    learn.add_argument("folds", type=Path)
    test = modes.add_parser("evaluate")
    test.add_argument("data", type=Path)
    test.add_argument("predictions", type=Path)
    test.add_argument("model", type=Path)
    queue = modes.add_parser("review", help="list opaque query keys, highest review priority first")
    queue.add_argument("inputs", type=Path)
    queue.add_argument("predictions", type=Path)
    queue.add_argument("model", type=Path)
    args = parser.parse_args()
    if args.mode == "train":
        output = train(args.folds)
    elif args.mode == "review":
        output = review(args.inputs, args.predictions, json.loads(args.model.read_text()))
    else:
        output = evaluate(args.data, args.predictions, json.loads(args.model.read_text()))
    print(json.dumps(output, allow_nan=False, sort_keys=True, indent=2))
