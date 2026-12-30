"""Reorder a fixed set of historical sources. Selection has no access to labels."""
import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path

from prepare import read_lines, sha
from score import ActionHistory, check, clusters, merge, paired, verify_files
from workflow_alternatives import resolve
from workflow_confidence import METHOD, SEED, tags
from workflow_folds import FOLDS


def distribution(bank, query, entries):
    """Reconstruct the exact eligible inventory and check each representative."""
    actions, counts = bank.counts(query, True)
    result = {}
    for key, score in entries:
        check(key in bank.first, "not a first matching step")
        past, name = bank.witness[key]
        check(past[-1:] == actions[-1:] and name not in result, "invalid transition")
        check(type(score) in (float, int) and 0 <= score <= 1, "bad score")
        result[name] = score
    check(result.keys() == set(counts or ()) - {None}, "missing or extra transition")
    check(not result or abs(math.fsum(result.values()) - 1.) < 1e-5, "invalid mass")
    return result


def select(candidates, context, evidence, control):
    """Exact ties retain the offered order. No new names or slots."""
    def score(name):
        corroboration = 1. if control[:1] == [name] else 1/3 if name in control else 0.
        return (math.log(max(context[name], 1e-30)) + math.log(.01 + evidence.get(name, 0.))
                + .5 * corroboration)
    return sorted(candidates, key=score, reverse=True)


def order(inputs, predictions, context, offers=None, fold=None):
    history = inputs / "history.jsonl"

    def steps():
        for row in read_lines(history):
            if fold is not None:
                check(int(row["episode"], 16) % FOLDS != fold, "query episode in memory")
            yield row

    bank = ActionHistory(steps())
    queries = {}
    for q in read_lines(inputs / "queries.jsonl"):
        check(q["key"] not in queries, "duplicate query")
        queries[q["key"]] = q
    answers, supports = merge([predictions], queries.keys())
    proposed = resolve(inputs, offers, predictions) if offers else {}
    witnesses = {r["key"]: r["witnesses"] for r in json.loads(offers.read_text())} if offers else {}
    output = []
    for item, (key, q) in zip(read_lines(context), queries.items(), strict=True):
        check(key == item["key"], "context input order changed")
        predicted, control = answers[key][METHOD], answers[key]["logistic"]
        proof = supports.get(key, {}).get(METHOD)
        bank.verify(q, predicted, proof, latest=True)
        scores = distribution(bank, q, item["entries"])
        anchors = proof["anchors"] if proof else []
        evidence = {n: a["score"] for n, a in zip(predicted, anchors, strict=True)}
        check(all(math.isfinite(s) and s >= 0 for s in evidence.values()), "bad workflow score")
        names = proposed.get(key, predicted)
        ids = witnesses.get(key, [a["witness"] for a in anchors])
        source = dict(zip(names, ids, strict=True))
        ranked = select(names, scores, evidence, control)
        output.append(dict(key=key, witnesses=[source[n] for n in ranked]))
    return dict(history=sha(history), queries=sha(inputs / "queries.jsonl"),
                predictions=sha(predictions), context=sha(context),
                offers=sha(offers) if offers else None, selections=output)


def inspect(data, predictions, context, offers=None, plain=None, exported=None, fold=None):
    manifest, queries, labels = verify_files(data)
    check(manifest["dataset"] == "abcd" and manifest["split"] == ("dev" if fold is None else "train"),
          "development or training folds only")
    if fold is not None:
        check(manifest["fold"] == fold, "wrong fold")
    inputs = data / "inputs"
    result = order(inputs, predictions, context, offers, fold)
    if exported is not None:
        check(result == json.loads(exported.read_text()), "exported order changed")
    ranking = result["selections"]
    direct = order(inputs, predictions, context)["selections"] if offers else None
    ablated = order(inputs, predictions, plain, offers)["selections"] if plain else None
    answers, _ = merge([predictions], queries.keys())
    bank = ActionHistory(read_lines(inputs / "history.jsonl"))
    for i, (item, local) in enumerate(zip(ranking, read_lines(context), strict=True)):
        key = item["key"]
        label = labels[key]
        if fold is not None:
            check(int(label["episode"], 16) % FOLDS == fold, "wrong scoring episode")
        expected = label["expected"]
        q = queries[key]
        path, known = bank.counts(q, False)
        slices = tags(path, bool(q["events"] and q["events"][-1][0] == "action"), expected, known)
        original = answers[key][METHOD]
        selected = [bank.witness[w][1] for w in item["witnesses"]]
        probabilities = distribution(bank, q, local["entries"])
        methods = dict(selected=selected, labeled=original, logistic=answers[key]["logistic"],
                       context=sorted(probabilities, key=probabilities.get, reverse=True))
        for name, rows in (("direct", direct), ("without_vectors", ablated)):
            if rows is not None:
                methods[name] = [bank.witness[w][1] for w in rows[i]["witnesses"]]
        hits = {name: options[:1] == [expected] for name, options in methods.items()}
        extra = Counter(decisions=1, original_top3=expected in original, top3=expected in selected,
                        changed=selected[:1] != original[:1],
                        recovered=expected in selected and expected not in original,
                        recovered_first=hits["selected"] and expected not in original,
                        displaced=expected in original and expected not in selected,
                        promoted_outside=bool(selected) and selected[0] not in original,
                        missing=expected not in probabilities)
        yield key, label["episode"], slices, hits, extra


def report(rows, intervals):
    groups = defaultdict(list)
    seen = set()
    for key, episode, slices, hits, flags in rows:
        check(key not in seen, "duplicate scoring query")
        seen.add(key)
        for tag in slices:
            groups[tag].append((key, episode, hits, flags))
    summary = {}
    for tag, items in groups.items():
        flags = Counter()
        systems = defaultdict(list)
        for _, _, hits, extra in items:
            flags.update(extra)
            for method, hit in hits.items():
                systems[method].append(hit)
        ids = clusters("abcd", {k: {"episode": ep} for k, ep, _, _ in items})
        counts = dict(flags, episodes=len(set(ids)), correct={k: sum(v) for k, v in systems.items()})
        if intervals:
            counts["comparisons"] = paired("selected", systems, ids, 10000, SEED)
        summary[tag] = counts
    return summary


def crosscheck(folds, context):
    def rows():
        for i in range(FOLDS):
            data = folds / str(i)
            yield from inspect(data, data / "predictions.jsonl", context / f"c-{i}.jsonl", fold=i)
    return dict(results=report(rows(), False),
                hashes=[sha(context / f"c-{i}.jsonl") for i in range(FOLDS)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    cv = modes.add_parser("folds")
    cv.add_argument("folds", type=Path)
    cv.add_argument("directory", type=Path)
    for command, first in (("order", "inputs"), ("evaluate", "data")):
        cmd = modes.add_parser(command)
        for field in [first, "predictions", "context", "offers"]:
            cmd.add_argument(field, type=Path)
        if command == "evaluate":
            cmd.add_argument("plain", type=Path)
            cmd.add_argument("exported", type=Path)
    args = parser.parse_args()
    if args.mode == "folds":
        output = crosscheck(args.folds, args.directory)
    elif args.mode == "order":
        output = order(args.inputs, args.predictions, args.context, args.offers)
    else:
        output = dict(results=report(inspect(args.data, args.predictions, args.context, args.offers,
                                             args.plain, args.exported), True),
                      hashes={k: sha(getattr(args, k)) for k in
                              ("predictions", "context", "offers", "plain", "exported")})
    print(json.dumps(output, indent=2, sort_keys=True, allow_nan=False))
