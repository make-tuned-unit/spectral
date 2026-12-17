"""Reconstruct scaled review scores and compare the full live deliveries."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from association_run import SIZES, split, training
from association_score import nist, ranking
from beir_replay import DATA, DRAWS, METRICS, metrics, paired, require
from title_score import audit as previous_audit, positive
from title_timing import compare

METHODS = ("direct", "association", "reviews", "v1", "fixed", "no_title", "v2")
RECALL, NDCG = "recall@100", "ndcg@10"


def rebuild(raw, original, direct, size, count, examples=None):
    """Use only review witnesses, v1 votes and newly matched term positions."""
    long, base, arms = original
    profile = None if long else arms[-1]
    require((profile is None) == (raw is None), "activation changed")
    if raw is None:
        ids = base if long else [d for d, _, _ in base]
        return ids, ids, ids
    s, weights, old_votes, _ = profile
    evidence, selected, votes, delivered = raw
    prior, passage, strength, witnesses = {}, {}, {}, {}
    for d, p, support in evidence:
        require(type(d) is int and 0 <= d < size and d not in prior and positive(p),
                "invalid source")
        require(len(support) <= 2, "excess witnesses")
        seen = set()
        last = 1.0
        b = 0.0
        for j, score in support:
            require(type(j) is int and 0 <= j < count and j not in seen, "invalid witness")
            require(positive(score) and .25 <= score <= last, "invalid similarity")
            require(witnesses.setdefault(j, score) == score, "inconsistent similarity")
            if examples is not None:
                require(d in examples[j], "witness did not support source")
            seen.add(j)
            last = score
            b += score * score
        strength[d] = b
        passage[d] = p
        prior[d] = p * (1 + b)
    require(sorted(prior, key=lambda d: (-prior[d], d)) == list(prior), "wrong prior order")
    require([[d, passage[d], prior[d]] for d in list(prior)[:100]] == base,
            "previous shortlist changed")
    require(sorted(passage, key=lambda d: (-passage[d], d))[:100] == direct,
            "direct prefix changed")
    scale = max(passage.values(), default=0)
    scores = {d: prior[d] + 2*s*scale*strength[d] for d in prior}
    expected = sorted(scores, key=lambda d: (-scores[d], d))[:100]
    require(ranking(selected, size) == expected, "wrong scaled shortlist")
    matched = {d: offsets for (d, _, _), offsets in zip(base, old_votes, strict=True)}
    for d, offsets in zip(selected, votes, strict=True):
        require(ranking(offsets, len(weights)) == sorted(offsets), "invalid title vote")
        require(matched.setdefault(d, offsets) == offsets, "title evidence changed")

    def rerank(ids):
        final = {}
        for d in ids:
            mass = 0.0
            for j in matched[d]:
                mass += weights[j]
            final[d] = scores[d] + .5*s*scale*mass
        return sorted(ids, key=lambda d: -final[d])

    fixed = sorted((d for d, _, _ in base), key=lambda d: (-scores[d], d))
    require(ranking(delivered, size) == rerank(selected), "wrong title order")
    return rerank(fixed), selected, delivered


def audit(rows, prior, previous, size, count, dev, examples=None):
    labels, old, _ = previous_audit(prior, previous, size, dev)
    runs, receipts = {}, []
    for (q, raw, novel, live), (qid, original, _), (_, _, _, overlap, *_rest) in zip(
            rows, previous, prior, strict=True):
        require(q == qid, "query order")
        positives = {d for d, grade in labels[q].items() if grade > 0}
        require(all(type(d) is int for d in novel) and novel == sorted(positives.intersection(novel))
                and len(novel) + overlap == len(positives), "wrong training overlap")
        fixed, no_title, full = rebuild(raw, original, old[q]["direct"], size, count, examples)
        runs[q] = {m: old[q][m] for m in METHODS[:3]}
        runs[q].update(v1=old[q]["recognition"], fixed=fixed, no_title=no_title, v2=full)
        if dev:
            require(live is None, "unexpected development delivery")
        else:
            require(live[1] is (not original[0]), "wrong reuse")
            receipts.append((q, live))
    check = None if dev else compare(receipts, {q: {"recognition": r["v2"]}
                                                for q, r in runs.items()}, size, depth=100)
    return labels, runs, check


def summarize(rows, prior, labels, runs, check, draws):
    scores = {m: {q: metrics(r[m], labels[q]) for q, r in runs.items()} for m in METHODS}
    means = {m: {metric: round(statistics.mean(row[metric] for row in scores[m].values()), 7)
                 for metric in METRICS} for m in METHODS}

    def contrast(keys, base="v1"):
        return {metric: paired({q: scores["v2"][q][metric] - scores[base][q][metric]
                                for q in keys}, labels, draws) for metric in (RECALL, NDCG)}

    def subset(keys):
        return {"n": len(keys), **(contrast(keys) if keys else {})}

    def added(a, b, limit):
        counts = [sum(labels[q].get(d, 0) > 0 and d not in r[b] for d in r[a][:limit])
                  for q, r in runs.items()]
        return {"queries": sum(n > 0 for n in counts), "sources": sum(counts)}

    novel = {q: set(ids) for q, _, ids, _ in rows if ids}
    individual = {}
    for m in ("direct", "v1", "v2"):
        individual[m] = {str(k): sum(len(ids.intersection(runs[q][m][:k]))
                                     for q, ids in novel.items()) for k in (10, 100)}
    return {
        "questions": len(rows), "active": sum(raw is not None for _, raw, *_ in rows),
        "means": means, "live": check,
        "changed_top10": sum(r["v1"][:10] != r["v2"][:10] for r in runs.values()),
        "changed_pool": sum(set(r["v1"]) != set(r["v2"]) for r in runs.values()),
        "versus": {m: contrast(labels, m) for m in METHODS[:-1]},
        "new_questions": subset([q for q, _, repeat, *_ in prior if not repeat]),
        "no_previous_positive": subset([q for q, _, _, n, *_ in prior if not n]),
        "novel": {"queries": len(novel), "total": sum(map(len, novel.values())), **individual},
        "gained": added("v2", "v1", 100), "lost": added("v1", "v2", 100),
        "new_in_top10": added("v2", "v1", 10),
    }


def write(args, name, dev, old, titles, archive):
    key = name + ("-dev" if dev else "-test")
    folder = args.runs / key
    docs, queries, train, test = split(args.data, name, dev)
    ids = sorted(docs)
    examples = [set(relevant) for _, relevant in training(docs, queries, train, False)["examples"]]
    known = set().union(*examples)
    prior = list(map(json.loads, old.open(key + ".jsonl")))
    previous = list(map(json.loads, titles.open(key + ".jsonl")))
    raw = map(json.loads, (folder / "scaled.jsonl").read_bytes().splitlines())
    live = [None]*len(test) if dev else map(json.loads, (folder / "compare-v2.jsonl").read_bytes().splitlines())
    rows = []
    for q, prediction, visits, (qid, pairs, *_) in zip(test, raw, live, prior, strict=True):
        require(q == qid and {ids[i]: grade for i, grade in pairs} == test[q], "qrels changed")
        novel = sorted(i for i, grade in pairs if grade > 0 and i not in known)
        rows.append([q, prediction, novel, visits])
    labels, runs, check = audit(rows, prior, previous, len(ids), len(train), dev, examples)
    result = summarize(rows, prior, labels, runs, check, DRAWS)
    nist(args.trec_eval, ids, labels, runs, result["means"])
    payload = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
    archive.writestr(ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0)), payload,
                     compress_type=ZIP_DEFLATED, compresslevel=9)
    print(key, result["means"]["v2"], result["versus"]["v1"], flush=True)
    return key, {"training": len(train), **result}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runs", "data", "assets", "trec-eval", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    archive = args.out / "scaled-reviews.zip"
    with (ZipFile(args.assets / "association-search.zip") as old,
          ZipFile(args.assets / "title-reviews.zip") as titles, ZipFile(archive, "w") as output):
        tables = dict(write(args, name, dev, old, titles, output)
                      for name in SIZES for dev in (True, False))
    report = {"draws": DRAWS, "tables": tables, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest()}
    (args.out / "scaled-reviews.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
