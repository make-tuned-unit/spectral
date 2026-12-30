"""Audit exact return paths and compare one optional inspection beyond the shortlist."""
import argparse
from collections import Counter, defaultdict
import hashlib
from itertools import groupby
import json
from math import ceil
from pathlib import Path
from statistics import median

from prepare import pack, read_lines, sha
from score import ActionHistory, check, merge, verify_files
from workflow_confidence import METHOD
from workflow_first import distribution
from workflow_folds import FOLDS


def reference(history, wanted):
    """Enumerate whole windows independently of either posting index."""
    result = defaultdict(Counter)
    for _, rows in groupby(history, key=lambda r: r["episode"]):
        run = tuple(r["text"] for r in rows if r["role"] == "action")
        seen = set()
        for end in range(2, len(run) + 1):
            for span in wanted:
                if span > end:
                    continue
                path = run[end-span:end]
                if path not in seen and path in wanted[span]:
                    seen.add(path)
                    result[path][run[end] if end < len(run) else None] += 1
    return result


def paths(prefix):
    """One candidate per earlier action, most recently seen first."""
    seen = set(prefix[-1:])
    for i in range(len(prefix) - 2, -1, -1):
        if prefix[i] not in seen:
            seen.add(prefix[i])
            yield prefix[i:]


def priority(counts, target):
    votes = counts[target]
    return (votes / sum(counts.values()), votes) if votes else (0, 0)


def offers(candidates):
    """Choose one supported candidate by return rate, count, then recency."""
    return max((name for name in candidates if candidates[name][1]),
               key=candidates.get, default=None)


def audit(row, prefix, valid, table, times):
    check(row["valid"] is valid, "wrong cursor status")
    eligible = list(paths(prefix)) if valid else []
    check(len(row["checks"]) == len(eligible), "missing or repeated candidate")
    report = {}
    for path, item in zip(eligible, row["checks"]):
        target = path[0]
        counts = table.get(path, Counter())
        expected = dict(span=len(path), episodes=sum(counts.values()),
                        returning=counts[target], unfinished=counts[None])
        check(item["materialized_ns"] >= item["ns"], "impossible materialization time")
        for name in ("ns", "materialized_ns", "control_ns"):
            value = item[name]
            check(type(value) is int and value >= 0, "invalid duration")
            times[name].append(value)
            times[("pair_" if len(path) == 2 else "long_") + name].append(value)
        check(all(type(item[k]) is int and item[k] == v for k, v in expected.items()),
              "path evidence disagrees with history")
        report[target] = priority(counts, target)
    return report


def score(totals, prefix, expected, shortlist, exact, latest):
    c = totals
    c["decisions"] += 1
    actual = expected in prefix and expected != prefix[-1]
    c["returns"] += actual
    c["returns_outside_three"] += actual and expected not in shortlist
    c["immediate_repeats"] += prefix[-1:] == (expected,)
    c["queries_with_candidates"] += bool(exact)
    after = {}
    for action, (rate, votes) in exact.items():
        after[action] = priority(latest, action)
        positive = action == expected
        c["latest_without_path_return"] += after[action][1] > 0 and not votes
        c["path_return_without_latest"] += votes > 0 and not after[action][1]
        c["candidates"] += 1
        for name, show in [("latest", after[action][1] > 0), ("path", votes > 0),
                           ("two", votes >= 2), ("tenth", rate >= .1)]:
            c[name + "_correct"] += show and positive
            c[name + "_wrong"] += show and not positive
        c["returns_with_path_outside_three"] += positive and votes > 0 and action not in shortlist
        span = len(prefix) - max(i for i, a in enumerate(prefix) if a == action)
        if positive:
            kind = "pair" if span == 2 else "long"
            c[kind + "_returns"] += 1
            c[kind + "_with_evidence"] += votes > 0
    proposed, control = (offers({k: v for k, v in pool.items() if k not in shortlist})
                         for pool in (exact, after))
    for name, offer in [("path", proposed), ("latest", control)]:
        c[name + "_inspections"] += offer is not None
        c[name + "_recovered"] += offer == expected
    both = proposed is not None and control is not None
    c["shared_inspections"] += both
    c["shared_path_only"] += both and proposed == expected != control
    c["shared_latest_only"] += both and control == expected != proposed
    c["shared_both_correct"] += both and proposed == control == expected


RULES = ("latest", "path", "context", "witnessed", "product")


def nominate(exact, latest, context, shortlist):
    """One earlier nonleading action per rule. Ties retain recency order."""
    best = {}
    for name, (rate, _) in exact.items():
        if name in shortlist[:1]:
            continue
        p = context.get(name, 0.)
        scores = priority(latest, name)[0], rate, p, p if rate else 0., rate * p
        for rule, value in zip(RULES, scores, strict=True):
            if value > best.get(rule, (0., None))[0]:
                best[rule] = value, name
    return best


def review(queues, gold, answers, totals):
    """Rank without answers, then score at identical review budgets."""
    for pct in (1, 5):
        n = (len(gold) * pct + 50) // 100
        results = {}
        for rule in RULES:
            picks = sorted(queues[rule])[:n]
            correct = {key for _, key, a in picks if a == gold[key]["expected"]}
            results[rule] = correct
            c = totals[f"{pct}%"][rule]
            c["budget"] += n
            c["attempted"] += len(picks)
            c["correct"] += len(correct)
            c["outside_three"] += sum(gold[k]["expected"] not in answers[k][METHOD] for k in correct)
            c["displaced_correct"] += sum(gold[k]["expected"] in answers[k][METHOD][:1]
                                          for _, k, _ in picks)
        for rule, hits in results.items():
            totals[f"{pct}%"][rule]["gained_vs_context"] += len(hits - results["context"])
            totals[f"{pct}%"][rule]["lost_vs_context"] += len(results["context"] - hits)


def replay(data, predictions, raw, context, totals, times, reviews, fold=None):
    spec, queries, gold = verify_files(data)
    check(spec["dataset"] == "abcd", "requires ABCD")
    history = data / "inputs" / "history.jsonl"
    if fold is None:
        check(spec["split"] == "dev", "development only")
    else:
        check(spec["split"] == "train" and spec["fold"] == fold, "wrong fold")
        check(all(int(g["episode"], 16) % FOLDS == fold for g in gold.values()), "wrong holdout")
        check(all(int(r["episode"], 16) % FOLDS != fold for r in read_lines(history)),
              "held episode in history")
    bank = ActionHistory(read_lines(history))
    wanted = defaultdict(set)
    for query in queries.values():
        for path in paths(bank.counts(query, True)[0]):
            wanted[len(path)].add(path)
    table = reference(read_lines(history), wanted)
    answers, supports = merge([predictions], queries.keys())
    records = iter(read_lines(raw))
    meta = next(records)
    check(meta["queries"] == len(queries), "wrong replay size")
    for field in ("build_ns", "cold_ns", "control_build_ns"):
        check(type(meta[field]) is int and meta[field] > 0, "invalid setup time")
    digest = hashlib.sha256()
    queues = defaultdict(list)
    for (key, query), row, adviser in zip(queries.items(), records, read_lines(context), strict=True):
        check(adviser["key"] == key, "shifted adviser")
        semantic = distribution(bank, query, adviser["entries"])
        check(row["key"] == key, "shifted query")
        prefix, latest = bank.counts(query, True)
        valid = all(a in bank.names for a in prefix)
        check(all(text.strip() for _, text in query["events"]), "empty event")
        exact = audit(row, prefix, valid, table, times)
        shortlist = answers[key][METHOD]
        check(len(shortlist) <= 3, "shortlist exceeds budget")
        bank.verify(query, shortlist, supports.get(key, {}).get(METHOD), latest=True)
        expected = gold[key]["expected"]
        for path in paths(prefix):
            if path[0] != expected:
                continue
            counts = table.get(path, Counter())
            totals["unseen_return_path"] += not counts
            totals["seen_without_return"] += bool(counts) and not counts[expected]
            totals["only_unfinished"] += bool(counts) and counts[None] == sum(counts.values())
        for rule, (value, name) in nominate(exact, latest, semantic, shortlist).items():
            queues[rule].append((-value, key, name))
        score(totals, prefix, gold[key]["expected"], shortlist, exact, latest)
        totals["invalid"] += not valid
        totals["witnesses"] += sum(r["episodes"] for r in row["checks"])
        digest.update(pack([key, valid, [[r[k] for k in ("span", "episodes", "returning", "unfinished")]
                                         for r in row["checks"]]]).encode())
    review(queues, gold, answers, reviews)
    return dict(meta, adviser_sha256=sha(context), counts_sha256=digest.hexdigest(),
                manifest_sha256=sha(data / "manifest.json"),
                predictions_sha256=sha(predictions), episodes=len({g["episode"] for g in gold.values()}))


def summary(jobs):
    totals, times = Counter(), defaultdict(list)
    reviews = defaultdict(lambda: defaultdict(Counter))
    runs = [replay(data, predictions, raw, context, totals, times, reviews, fold)
            for data, predictions, raw, context, fold in jobs]
    latency = {k: dict(n=len(v), median=median(v), p95=sorted(v)[ceil(.95 * len(v))-1],
                       total=sum(v)) for k, v in times.items()}
    return dict(counts=totals, warm_ns=latency, runs=runs, review=reviews)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dev", type=Path)
    parser.add_argument("predictions", type=Path)
    parser.add_argument("folds", type=Path)
    parser.add_argument("results", type=Path)
    parser.add_argument("context", type=Path)
    parser.add_argument("--repeat", action="append", type=Path, default=[])
    args = parser.parse_args()
    train = [(args.folds / str(i), args.folds / str(i) / "predictions.jsonl",
              args.results / f"{i}.jsonl", args.context / f"c-{i}.jsonl", i) for i in range(FOLDS)]
    digest = sha(args.dev / "inputs" / "history.jsonl")
    for data, *_ in train:
        check(json.loads((data / "manifest.json").read_text())["history_sha256"] == digest,
              "fold came from a different training set")

    def development(path):
        return summary([(args.dev, args.predictions, path, args.context / "dev.jsonl", None)])

    dev = development(args.results / "dev.jsonl")
    repeats = []
    seen = {sha(args.results / "dev.jsonl")}
    for path in args.repeat:
        fingerprint = sha(path)
        check(fingerprint not in seen, "duplicated timing run")
        seen.add(fingerprint)
        result = development(path)
        check(result["runs"][0]["counts_sha256"] == dev["runs"][0]["counts_sha256"],
              "repeated run disagreed")
        repeats.append(dict(warm_ns=result["warm_ns"], cold_ns=result["runs"][0]["cold_ns"]))
    print(json.dumps(dict(train=summary(train), dev=dev, repeats=repeats), indent=2, sort_keys=True))
