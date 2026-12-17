"""Score labeled pairs and fixed-bank probes independently after prediction."""
import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path

from order_inputs import FILES, MODELS, load, require

NAMES = [*MODELS, "jaccard", "lcs", "familiarity"]


def components(rows):
    # The same sentence may occur in either column. Keep its connected
    # component together even when no exact pair is repeated.
    parents = list(range(len(rows)))
    first = {}

    def find(i):
        while parents[i] != i:
            parents[i] = parents[parents[i]]
            i = parents[i]
        return i

    for i, (a, b, _) in enumerate(rows):
        for text in (a, b):
            x, y = find(i), find(first.setdefault(text, i))
            parents[max(x, y)] = min(x, y)
    return [find(i) for i in range(len(rows))]


def grade(rows, pair, bank):
    probes = {}
    for i, (r, group, p, result) in enumerate(zip(rows, components(rows), pair, bank, strict=True)):
        yield [i, group, probes.setdefault(r[1], i), r[2], p, *result]


def logistic(x):
    return 1 / (1 + math.exp(-x))


def summarize(rows):
    seen = {}
    support = defaultdict(Counter)
    pairs, banks = defaultdict(list), defaultdict(list)
    labels, groups, votes = [], [], []
    for j, (i, group, probe, y, pair, baseline, traces, live) in enumerate(rows):
        require(i == j and y in (0, 1) and 0 <= group <= i and 0 <= probe <= i, "bad row")
        prior = (group, baseline, traces, live)
        require(seen.setdefault(probe, prior) == prior, "same probe scored differently")
        support[probe][y] += 1
        labels.append(y)
        groups.append(group)
        for name, value in zip(NAMES, pair, strict=True):
            pairs[name].append(value)
        require(len(traces) <= 5 and all(len(tr) == 5 for tr in traces), "bad traces")
        banks["familiarity"].append(baseline)
        banks["first"].append(logistic(traces[0][2]) if traces else 0)
        banks["maximum"].append(max((logistic(t[2]) for t in traces), default=0))
        kept = [t for t in traces if t[3] >= 0.6]
        votes.append(len(kept))
        for k, (name, score) in enumerate(zip(MODELS, live, strict=True)):
            expected = sum(logistic(t[k]) for t in kept) / max(1, len(kept))
            require(bool(kept) == (score is not None) and abs((score or 0) - expected) < 1e-12,
                    "live vote disagrees with independent reconstruction")
            banks[name].append(score or 0)
    return {
        "rows": len(rows), "positives": sum(labels), "clusters": len(set(groups)),
        "unique_probes": len(seen), "mixed_probes": sum(len(c) > 1 for c in support.values()),
        "rows_with_mixed_labels": sum(sum(c.values()) for c in support.values() if len(c) > 1),
        "eligible_counts": {str(k): v for k, v in Counter(votes).items()},
        "pairs": evaluate(pairs, groups, labels, True), "bank": evaluate(banks, groups, labels, False),
    }


def auc(scores, labels):
    # Positive placement is the fraction of negatives beaten, with half
    # credit for ties. Reverse the roles for negative placements.
    hist = defaultdict(lambda: [0, 0])
    for x, y in zip(scores, labels, strict=True):
        require(math.isfinite(x), "nonfinite score")
        hist[x][y] += 1
    pos = sum(labels)
    neg = len(labels) - pos
    require(min(pos, neg) > 0, "both classes required")
    placement = {}
    low, high, wins = 0, pos, 0
    for x, (n, p) in sorted(hist.items()):
        high -= p
        wins += p * (low + 0.5 * n)
        placement[x] = ((high + 0.5 * p) / pos, (low + 0.5 * n) / neg)
        low += n
    a = wins / (pos * neg)
    influence = [(placement[x][y] - a) / (pos if y else neg) for x, y in zip(scores, labels)]
    return a, influence


def difference(old, new, groups):
    gap = new[0] - old[0]
    by_group = defaultdict(float)
    for g, a, b in zip(groups, old[1], new[1], strict=True):
        by_group[g] += b - a
    m = len(by_group)
    require(m >= 2, "need independent groups")
    width = 1.96 * math.sqrt(sum(s * s for s in by_group.values()) * m / (m - 1))
    return {"delta": round(gap, 6), "interval_95": [round(v, 6) for v in (gap - width, gap + width)]}


def live_audit(rows, output):
    labels, groups, live, numbered = [], [], [], []
    tied = changed = different = 0
    for row, (base, score, reference, tie, other_set) in zip(rows, output, strict=True):
        _, group, _, y, _, familiarity, _, votes = row
        require(abs(base - familiarity) < 1e-10, "familiarity changed")
        require(type(tie) is bool and type(other_set) is bool, "missing boundary check")
        require(not other_set or tie, "different candidates without a tie")
        require((reference is None) == (votes[-1] is None) and
                abs((reference or 0) - (votes[-1] or 0)) < 1e-12, "wrong control score")
        delta = abs((score or 0) - (reference or 0))
        require(delta <= 1e-12 or other_set, "score changed on identical candidates")
        tied += tie
        changed += other_set
        different += delta > 1e-12
        labels.append(y)
        groups.append(group)
        live.append(score or 0)
        numbered.append(reference or 0)
    new = auc(live, labels)
    return {"tied": tied, "different_sources": changed, "different_scores": different,
            "auc": round(new[0], 6), "from_numbered": difference(auc(numbered, labels), new, groups)}


def evaluate(columns, groups, labels, paired):
    report = {}
    ranked = {}
    correct = {}
    for name, scores in columns.items():
        ranked[name] = auc(scores, labels)
        report[name] = {"auc": round(ranked[name][0], 6)}
        if paired and name in MODELS:
            hits = [int((s > 0) == y) for s, y in zip(scores, labels, strict=True)]
            acc = sum(hits) / len(hits)
            correct[name] = (acc, [(x - acc) / len(hits) for x in hits])
            tp = sum(y for y, hit in zip(labels, hits) if hit)
            fp = sum(1 for y, hit in zip(labels, hits) if not y and not hit)
            report[name].update(correct=sum(hits), accuracy=round(acc, 6), false_positive=fp,
                                false_negative=sum(labels) - tp, f1=round(2 * tp / (sum(labels) + tp + fp), 6))
    for arm in report:
        if arm != "landmarks":
            report[arm]["to_landmarks_auc"] = difference(ranked[arm], ranked["landmarks"], groups)
            if arm in correct:
                report[arm]["to_landmarks_accuracy"] = difference(correct[arm], correct["landmarks"], groups)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    args = parser.parse_args()
    split, raw = load(args.corpus)
    require(split in ("dev", "test"), "cannot grade training rows")

    def read(mode):
        return map(json.loads, (args.run / (mode + ".jsonl")).read_bytes().splitlines())

    rows = list(grade(raw, read("pairs"), read("bank")))
    result = {"split": split, "corpus": FILES[split], "models": MODELS, **summarize(rows)}
    if (args.run / "live.jsonl").exists():
        result["live"] = live_audit(rows, read("live"))
    with (args.run / "grades.jsonl").open("x") as f:
        for row in rows:
            print(json.dumps(row, separators=(",", ":")), file=f)
    with (args.run / "report.json").open("x") as f:
        print(json.dumps(result, sort_keys=True, indent=2), file=f)
    print(split, result["pairs"]["landmarks"], result["bank"]["landmarks"])


if __name__ == "__main__":
    main()
