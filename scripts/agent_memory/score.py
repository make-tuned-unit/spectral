#!/usr/bin/env python3
"""Score full, blinded runs with paired resampling of dependent questions."""

from __future__ import annotations
import argparse
from collections import Counter, defaultdict
import csv
from dataclasses import dataclass
import gzip
import hashlib
import io
import json
import math
from pathlib import Path
import random
from statistics import fmean

from prepare import pack, read_lines, sha

# The presence of a shorter history is explicit even when the first action
# is being compared. Count majorities are verified from the same tables.
WORKFLOWS = {"workflow": False, "workflow_distinctive": False,
             "workflow_latest_overlap": True, "workflow_latest": True,
             "workflow_projected": True, "workflow_labeled": True}
MAJORITIES = {"workflow_majority": False, "workflow_latest_majority": True}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def keyed(path, count):
    result = {}
    for row in read_lines(path):
        key = row["key"]
        check(key not in result, "duplicate query")
        result[key] = row
    check(len(result) == count, f"incomplete file {path.name}")
    return result


def verify_files(data):
    manifest = json.loads((data / "manifest.json").read_text())
    files = {f["name"]: f for f in manifest["inputs"]}
    expected = {"history.jsonl", "queries.jsonl"}
    if manifest["dataset"] in {"abcd", "reentry", "relabel"}:
        expected.add("decisions.jsonl")
    if manifest["dataset"] == "transfer":
        expected.add("partitions.jsonl")
    check(files.keys() == expected and len(files) == len(manifest["inputs"]), "unexpected input set")
    for name, item in files.items():
        check(sha(data / "inputs" / name) == item["sha256"], f"input changed ({name})")
    labels = data / "scoring" / "labels.jsonl"
    check(sha(labels) == manifest["scoring"]["sha256"], "references changed")
    n = manifest["scoring"]["rows"]
    check(n == files["queries.jsonl"]["rows"] > 0, "wrong question count")
    queries = keyed(data / "inputs" / "queries.jsonl", n)
    gold = keyed(labels, n)
    check(queries.keys() == gold.keys(), "query keys differ")
    return manifest, queries, gold


def merge(paths, keys):
    answers = {k: {} for k in keys}
    supports = {}
    for path in paths:
        predictions = keyed(path, len(keys))
        check(predictions.keys() == keys, f"wrong keys in {path.name}")
        methods = next(iter(predictions.values()))["methods"].keys()
        check(methods and not (methods & next(iter(answers.values())).keys()), "empty or repeated methods")
        for key, row in predictions.items():
            check(row["methods"].keys() == methods, "partial method run")
            for name, values in row["methods"].items():
                check(isinstance(values, list) and all(isinstance(v, str) for v in values), "invalid result")
                check(len(set(values)) == len(values), "duplicate result")
                answers[key][name] = values
            if "support" in row:
                supplied = row["support"]
                check(isinstance(supplied, dict) and supplied.keys() <= methods & WORKFLOWS.keys(),
                      "unexpected workflow support")
                supports.setdefault(key, {}).update(supplied)
    return answers, supports


def clusters(dataset, gold):
    """Connected components. An indirect link also prevents independent resampling."""
    parent = list(range(len(gold)))

    def root(i):
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i

    seen = {}
    for i, label in enumerate(gold.values()):
        if dataset == "abcd":
            groups = [("episode", label["episode"])]
        else:
            groups = [("query", label["duplicate"])]
            for ref in label["references"]:
                groups.append(("source", ref["source"]))
                if ref["episode"] is not None:
                    groups.append(("episode", ref["episode"]))
        for key in groups:
            parent[root(i)] = root(seen.setdefault(key, i))
    names = {}
    return [names.setdefault(root(i), len(names)) for i in range(len(gold))]


@dataclass(frozen=True)
class Message:
    size: int
    role: str
    digest: bytes


def messages(history):
    store = {}
    for row in history:
        body = row["text"].encode()
        check(row["key"] not in store, "duplicate history key")
        store[row["key"]] = Message(len(body) + 1, row["role"], hashlib.sha256(body).digest())
    return store


def source_metrics(method, result, label, store):
    check(len(result) <= 6, "message budget exceeded")
    selected = [store[k] for k in result]
    cost = sum(m.size for m in selected)
    check(cost <= 6000, "byte budget exceeded")
    if method.endswith(("_user", "_user_distinct")):
        check(all(m.role == "user" for m in selected), "non-user evidence in user mode")
    if method.endswith("_distinct"):
        check(len({m.digest for m in selected}) == len(result), "repeated content in distinct mode")
    refs = label["references"]
    found = set(result)
    exact = sum(not found.isdisjoint(r["verbatim"]) for r in refs)
    segment = sum(not found.isdisjoint(r["turns"]) for r in refs)
    first = next((i for i, k in enumerate(result, 1) if any(k in r["verbatim"] for r in refs)), 0)
    return dict(primary=exact / max(1, len(refs)), hit1=int(first == 1),
                hit6=int(exact > 0), complete=int(bool(refs) and exact == len(refs)),
                reciprocal_rank=1.0 / first if first else 0.0,
                segment_recall=segment / max(1, len(refs)), messages=len(result), bytes=cost,
                attempted=int(bool(result)))


class ActionHistory:
    """Verify votes, missing continuations and the actual cited step from raw history."""

    def __init__(self, history):
        self.freq = defaultdict(Counter)
        self.latest = defaultdict(Counter)
        self.first = set()
        self.witness = {}
        self.names = set()
        prefix = None
        seen = set()

        def record(action, key):
            self.freq[prefix][action] += 1
            after = prefix[-1:]
            if after not in seen:
                self.latest[after][action] += 1
                seen.add(after)
                if key is not None:
                    self.first.add(key)

        for row in history:
            if row["step"] == 0:
                if prefix is not None:
                    record(None, None)
                prefix = ()
                seen.clear()
            if row["role"] == "action":
                action = row["text"]
                check(row["key"] not in self.witness, "repeated training action key")
                self.witness[row["key"]] = (prefix, action)
                self.names.add(action)
                record(action, row["key"])
                prefix += (action,)
        if prefix is not None:
            record(None, None)

    def counts(self, query, latest):
        prefix = tuple(value for role, value in query["events"] if role == "action")
        if not query["events"] or any(a not in self.names for a in prefix):
            return prefix, None
        return prefix, self.latest.get(prefix[-1:]) if latest else self.freq.get(prefix)

    def verify(self, query, predicted, support, latest=False):
        prefix, counts = self.counts(query, latest)
        if not counts:
            check(not predicted and support is None, "unsupported prefix")
            return
        check(support is not None, "missing workflow evidence")
        check(support["episodes"] == sum(counts.values()), "wrong episode total")
        check(support["unfinished"] == counts[None], "dropped unfinished runs")
        check(support["alternatives"] == len(counts.keys() - {None}), "missing alternatives")
        check(all(counts[k] for k in predicted), "unrecorded action at prefix")
        check(len(predicted) == len(support["anchors"]), "missing or extra witnesses")
        for action, anchor in zip(predicted, support["anchors"]):
            key = anchor["witness"]
            recorded, label = self.witness.get(key, (None, None))
            check(label == action, "wrong cited action")
            if latest:
                check(key in self.first and recorded[-1:] == prefix[-1:], "not the first matching step")
            else:
                check(recorded == prefix, "wrong action sequence")
            shared = 0
            for a, b in zip(reversed(recorded), reversed(prefix)):
                if a != b:
                    break
                shared += 1
            check(shared == anchor["shared_actions"], "wrong shared length")
            check(len(recorded) == anchor["recorded_actions"], "wrong prior length")
            check(counts[action] == anchor["votes"], "wrong vote count")

    def verify_majority(self, query, predicted, latest):
        _, counts = self.counts(query, latest)
        majority = [a for a, n in (counts or {}).items() if a is not None and n >= 2
                    and 2 * n > sum(counts.values())]
        check(predicted == majority, "invalid majority")


def action_metrics(result, label, history):
    check(len(result) <= 3 and all(name in history.names for name in result), "wrong action domain")
    expected = label["expected"]
    rank = result.index(expected) + 1 if expected in result else 0
    return dict(primary=int(rank == 1), hit3=int(rank > 0),
                reciprocal_rank=1.0 / rank if rank else 0.0, attempted=int(bool(result)))


def quantile(ordered, fraction):
    pos = (len(ordered) - 1) * fraction
    lo, hi = math.floor(pos), math.ceil(pos)
    return ordered[lo] + (pos - lo) * (ordered[hi] - ordered[lo])

def paired(primary, results, group, resamples, seed):
    """Question-weighted paired cluster bootstrap, with one draw shared by every method."""
    check(primary in results and len(results) >= 2, "unknown primary or missing comparator")
    n = len(group)
    k = max(group) + 1
    check(set(group) == set(range(k)) and resamples > 0, "invalid clusters or resamples")
    sizes = [0] * k
    for g in group:
        sizes[g] += 1
    systems = {}
    ref = results[primary]
    for name, values in sorted(results.items()):
        if name == primary:
            continue
        check(len(ref) == len(values) == n, "unpaired results")
        deltas = [a - b for a, b in zip(ref, values)]
        totals = [0.0] * k
        for g, d in zip(group, deltas):
            totals[g] += d
        systems[name] = (totals, fmean(deltas), [], {
            "wins": sum(x > 0 for x in deltas),
            "losses": sum(x < 0 for x in deltas),
            "ties": sum(x == 0 for x in deltas),
        })
    rng = random.Random(seed)
    maxima = []
    lookup = [(v.__getitem__, mean, draws) for v, mean, draws, _ in systems.values()]
    for _ in range(resamples):
        sample = rng.choices(range(k), k=k)
        size = sum(map(sizes.__getitem__, sample))
        maximum = 0.0
        for get, center, draws in lookup:
            delta = sum(map(get, sample)) / size
            maximum = max(maximum, abs(delta - center))
            draws.append(delta)
        maxima.append(maximum)
    # The pointwise intervals compare one pair. The common maximum-deviation
    # radius additionally covers the family of contrasts with a fixed primary.
    radius = quantile(sorted(maxima), 0.95)
    output = {}
    for name, (_, delta, draws, counts) in systems.items():
        draws.sort()
        output[name] = {
            **counts, "delta": delta,
            "paired_95": [quantile(draws, 0.025), quantile(draws, 0.975)],
            "family_95": [max(-1, delta - radius), min(1, delta + radius)],
        }
    return output


def aggregate(values, labels, is_mem):
    summary = {m: fmean(v[m] for v in values) for m in values[0]}
    grouped = defaultdict(list)
    classes = defaultdict(list)
    episodes = defaultdict(list)
    for value, label in zip(values, labels):
        score = value["primary"]
        if is_mem:
            refs = label["references"]
            if refs and all(r["verbatim"] for r in refs):
                grouped["all_verifiable"].append(score)
            grouped["multiple" if len(refs) > 1 else "single" if refs else "no_reference"].append(score)
        else:
            grouped[["first", "second", "third_or_later"][min(label["depth"], 2)]].append(score)
            classes[label["expected"]].append(score)
            episodes[label["episode"]].append(score)
    if not is_mem:
        summary["balanced_accuracy"] = fmean(fmean(v) for v in classes.values())
        summary["episode_exact"] = fmean(all(v) for v in episodes.values())
        summary["correct"] = sum(v["primary"] for v in values)
    summary["subgroups"] = {g: {"n": len(items), "primary": fmean(items)} for g, items in grouped.items()}
    return summary


def audit(gold, history, is_mem):
    if not is_mem:
        return {"training_actions": len(history.witness), "training_action_names": len(history.names),
                "evaluation_action_names": len({g["expected"] for g in gold.values()}),
                "unseen_actions": sum(g["expected"] not in history.names for g in gold.values())}
    refs = [r for row in gold.values() for r in row["references"]]
    for r in refs:
        check(set(r["verbatim"]) <= set(r["turns"]) and all(t in history for t in r["turns"]),
              "invalid evidence key")
    return {
        "links": len(refs), "no_links": sum(not g["references"] for g in gold.values()),
        "links_missing_source": sum(not r["turns"] for r in refs),
        "links_without_verbatim": sum(bool(r["turns"]) and not r["verbatim"] for r in refs),
        "links_with_verbatim": sum(bool(r["verbatim"]) for r in refs),
        "all_verifiable_questions": sum(bool(g["references"]) and all(r["verbatim"] for r in g["references"])
                                        for g in gold.values()),
        "roles_with_verbatim": dict(Counter(history[k].role for r in refs for k in r["verbatim"])),
        "max_macro_available": fmean(sum(bool(r["verbatim"]) for r in g["references"])
                                    / max(1, len(g["references"])) for g in gold.values()),
    }


def report(data, predictions, primary, reference, resamples, seed):
    manifest, queries, gold = verify_files(data)
    dataset = manifest["dataset"]
    check(dataset in ("abcd", "mem2act", "operations"), "invalid dataset")
    is_mem = dataset != "abcd"
    answers, support = merge(predictions, gold.keys())
    rows = read_lines(data / "inputs" / "history.jsonl")
    history = messages(rows) if is_mem else ActionHistory(rows)
    summary = audit(gold, history, is_mem)
    methods = sorted(next(iter(answers.values())))
    check(primary in methods and reference in methods and primary != reference, "invalid comparison")
    group = clusters(dataset, gold)
    values = defaultdict(list)
    for key, label in gold.items():
        results = answers[key]
        if not is_mem:
            for name in WORKFLOWS.keys() & results.keys():
                history.verify(queries[key], results[name], support.get(key, {}).get(name), WORKFLOWS[name])
            for name in MAJORITIES.keys() & results.keys():
                history.verify_majority(queries[key], results[name], MAJORITIES[name])
        for method in methods:
            measurement = (source_metrics(method, results[method], label, history) if is_mem else
                           action_metrics(results[method], label, history))
            values[method].append(measurement)
    estimates = {m: aggregate(v, gold.values(), is_mem) for m, v in values.items()}
    primary_scores = {m: [v["primary"] for v in vs] for m, vs in values.items()}
    comparisons = paired(primary, primary_scores, group, resamples, seed)
    results = {
        "dataset": dataset, "split": manifest["split"], "unit": "question" if is_mem else "logged action",
        "metric": "macro_verbatim_recall_at_6" if is_mem else "top_1_accuracy",
        "primary": primary, "reference": reference, "cases": len(gold), "clusters": len(set(group)),
        "largest_cluster": max(Counter(group).values()), "audit": summary,
        "bootstrap": {"draws": resamples, "seed": seed, "type": "paired cluster, question weighted"},
        "manifest_sha256": sha(data / "manifest.json"), "run_sha256": [sha(p) for p in predictions],
        "methods": estimates, "paired_primary_minus_method": comparisons,
    }
    return results, group, values


def save_results(path, results, group, values):
    """Reproducible anonymized per-query measures. No message text or action strings."""
    path.mkdir(parents=True, exist_ok=True)
    metrics = list(next(iter(values.values()))[0])
    per_case = path / "cases.csv.gz"
    tmp = path / "cases.csv.gz.pending"
    with tmp.open("wb") as file, gzip.GzipFile(fileobj=file, mode="wb", mtime=0, filename="") as zipped:
        with io.TextIOWrapper(zipped, encoding="utf-8", newline="") as csvfile:
            writer = csv.writer(csvfile, lineterminator="\n")
            writer.writerow(["method", "ordinal", "cluster", *metrics])
            for name in sorted(values):
                for i, v in enumerate(values[name]):
                    writer.writerow([name, i, group[i], *(v[m] for m in metrics)])
    tmp.replace(per_case)
    results["cases_sha256"] = sha(per_case)
    tmp = path / "summary.json.pending"
    tmp.write_text(json.dumps(results, allow_nan=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    tmp.replace(path / "summary.json")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("predictions", type=Path, nargs="+")
    parser.add_argument("--primary", required=True)
    parser.add_argument("--reference", required=True)
    parser.add_argument("--resamples", type=int, default=10000)
    parser.add_argument("--seed", type=int, default=20261220)
    args = parser.parse_args()
    results, group, values = report(args.data, args.predictions, args.primary, args.reference,
                                    args.resamples, args.seed)
    save_results(args.output, results, group, values)
    print(pack({k: results[k] for k in ["dataset", "split", "cases", "clusters", "audit"]}))
    for method, stats in sorted(results["methods"].items(), key=lambda v: -v[1]["primary"]):
        print(f"{method:42s} {stats['primary']:.6f}")
    print("Paired primary minus", args.reference, pack(results["paired_primary_minus_method"][args.reference]))


if __name__ == "__main__":
    main()

