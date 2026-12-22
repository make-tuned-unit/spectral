#!/usr/bin/env python3
"""Descriptive retrieval regression only. LongMemEval-S has been used for development."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from itertools import islice
from pathlib import Path
from statistics import fmean

from prepare import pack, read_lines, sha
from score import check, clusters, merge, messages, save_results, source_metrics, verify_files


def scopes(gold, partitions, history):
    """Enforce question-specific history again, independently of the Rust replay."""
    rows = iter(history)
    keys, episodes = set(), set()
    parts = iter(partitions)
    for key, label in gold.items():
        part = next(parts, None)
        check(part and part["key"] == key, "unexpected partition")
        count = part["rows"]
        check(type(count) is int and count > 0, "bad partition length")
        group = list(islice(rows, count))
        check(len(group) == count, "short history")
        prior = None
        for row in group:
            if row["step"] == 0:
                check(row["episode"] not in episodes, "repeated episode")
                episodes.add(row["episode"])
            else:
                check(prior == (row["episode"], row["step"] - 1), "broken episode")
            prior = (row["episode"], row["step"])
        store = messages(group)
        check(keys.isdisjoint(store.keys()), "repeated key across histories")
        keys.update(store)
        seen = set()
        for r in label["references"]:
            check(r["turns"] == r["verbatim"] and len(r["turns"]) == 1, "bad evidence link")
            turn = r["turns"][0]
            check(turn in store and turn not in seen and store[turn].role == r["role"],
                  "invalid evidence key or role")
            seen.add(turn)
        check(label["abstain"] or seen, "answerable question lacks source")
        yield key, store
    check(next(parts, None) is None and next(rows, None) is None, "unused inputs")


def measure(method, result, label, store):
    check(all(k in store for k in result), "cross-history prediction")
    all_scores = source_metrics(method, result, label, store)
    user = [r for r in label["references"] if r["role"] == "user"]
    has_user = bool(user) and not label["abstain"]
    scores = source_metrics(method, result, {"references": user}, store)
    # Retrieval is evaluated on answerable cases only. A labeled distractor
    # in an abstention case is never counted as a correct answer or target.
    return {
        "abstain": int(label["abstain"]),
        "has_user": int(has_user),
        **{k: all_scores[k] for k in ("messages", "bytes", "attempted")},
        **{f"user_{k}": v if has_user else "" for k, v in scores.items()
           if k in ("primary", "hit1", "hit6", "complete", "reciprocal_rank")},
        **{f"all_{k}": v if not label["abstain"] else "" for k, v in all_scores.items()
           if k in ("primary", "hit1", "hit6", "complete", "reciprocal_rank")},
    }


def average(rows, prefix="all_"):
    metrics = ["messages", "bytes", "attempted"]
    if prefix:
        metrics.extend(k for k in rows[0] if k.startswith(prefix))
    return {"n": len(rows), **{k: fmean(r[k] for r in rows) for k in metrics}}


def report(data, predictions):
    manifest, _, gold = verify_files(data)
    check(manifest["dataset"] == "transfer" and manifest["split"] == "dev", "unexpected dataset")
    answers, support = merge(predictions, gold.keys())
    check(not support, "unexpected support")
    values = defaultdict(list)
    audit = Counter()
    user_roles = Counter()
    parts = read_lines(data / "inputs" / "partitions.jsonl")
    history = read_lines(data / "inputs" / "history.jsonl")
    for key, store in scopes(gold, parts, history):
        label = gold[key]
        audit["turns"] += len(store)
        if not label["abstain"]:
            user_roles.update(r["role"] for r in label["references"])
        for name, hits in answers[key].items():
            values[name].append(measure(name, hits, label, store))
    estimates = {}
    for name, rows in values.items():
        valid = [r for r in rows if not r["abstain"]]
        estimates[name] = {
            "answerable": average(valid),
            "user_sources": average([r for r in valid if r["has_user"]], "user_"),
            "assistant_only": average([r for r in valid if not r["has_user"]]),
            "abstention_activity": average([r for r in rows if r["abstain"]], ""),
        }
    return {
        "dataset": "transfer", "split": "dev", "cases": len(gold),
        "audit": dict(audit, answerable_targets=user_roles),
        "manifest_sha256": sha(data / "manifest.json"), "run_sha256": [sha(p) for p in predictions],
        "methods": estimates,
    }, clusters("transfer", gold), values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("predictions", type=Path, nargs="+")
    args = parser.parse_args()
    results, group, values = report(args.data, args.predictions)
    save_results(args.output, results, group, values)
    print(pack(results["audit"]))
    print(f"{'Method':42s} {'User@6':>8s} {'User@1':>8s} {'All@6':>8s}")
    for name, scores in sorted(results["methods"].items(), key=lambda v: -v[1]["user_sources"]["user_primary"]):
        user = scores["user_sources"]
        print(f"{name:42s} {user['user_primary']:.6f} {user['user_hit1']:.6f} {scores['answerable']['all_primary']:.6f}")


if __name__ == "__main__":
    main()
