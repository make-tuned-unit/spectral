"""Check title evidence, prior controls, live deliveries and graded retrieval."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from association_run import ARMS, SIZES, split
from association_score import nist, ranking, rebuild
from beir_replay import DATA, DRAWS, METRICS, metrics, paired, require

METHODS = ("direct", "association", "reviews", "double", "no_title", "no_extra_review", *ARMS)


def positive(v):
    return type(v) in (float, int) and math.isfinite(v) and v > 0


def adjust(base, arm, size):
    """Return the full ranking and two single-term ablations on the same pool."""
    ids = [i for i, _, _ in base]
    if arm is None:
        return ids, ids, ids
    similarity, weights, matches, ranked = arm
    require(positive(similarity) and .375 <= similarity <= 1, "bad confidence")
    require(1 <= len(weights) <= 16 and all(positive(v) for v in weights)
            and abs(sum(weights) - 1) < 1e-12, "invalid votes")
    scale = max((p for _, p, _ in base), default=0)
    scores = {}
    for (i, p, r), offsets in zip(base, matches, strict=True):
        require(ranking(offsets, len(weights)) == sorted(offsets), "unordered votes")
        mass = 0.0
        for j in offsets:
            mass += weights[j]
        review = 2 * similarity * (r - p)
        title = .5 * similarity * scale * mass
        scores[i] = r + review + title, r + review, r + title
    results = [sorted(ids, key=lambda i: -scores[i][j]) for j in range(3)]
    require(ranking(ranked, size) == results[0], "wrong vote order")
    return results


def audit(prior, records, size, development, previous_reviews=None):
    labels, runs = {}, {}
    active = 0
    for old, (qid, raw, live) in zip(prior, records, strict=True):
        q, relevant, _, _, earlier, _ = old
        require(q == qid and q not in labels, "wrong question")
        labels[q] = dict(relevant)
        before = rebuild(earlier, size)
        long, base, arms = raw
        require(long is earlier[0], "changed route")
        if long:
            require(arms is None and ranking(base, size) == before["direct"], "wrong fallback")
            result = dict.fromkeys(METHODS, base)
        else:
            ids = ranking([i for i, _, _ in base], size)
            require(all(positive(p) and positive(r) and p <= r <= 3*p for _, p, r in base),
                    "invalid review score")
            require(sorted(base, key=lambda row: (-row[2], row[0])) == base, "review order")
            # Follow-up control. Give the existing review bonus twice its
            # weight everywhere, independent of the association profile.
            fixed = sorted(base, key=lambda x: -(x[2] + (x[2] - x[1])))
            result = {"reviews": ids, "double": [i for i, _, _ in fixed]}
            for name, arm in zip(ARMS, arms, strict=True):
                first, no_title, no_extra = adjust(base, arm, size)
                result[name] = first
                if name == "recognition":
                    active += int(arm is not None)
                    result.update(no_title=no_title, no_extra_review=no_extra)
        result.update(direct=before["direct"], association=before["recognition"])
        if development:
            require(live is None, "unexpected development receipt")
        else:
            require(ranking(live, size) == result["recognition"][:11], "wrong receipt")
        runs[q] = result
    if previous_reviews is not None:
        for (_, (long, base, _), _), prev in zip(records, previous_reviews, strict=True):
            if not long:
                require(base == [[i, p, r] for i, _, p, r, _ in prev["trace"][:100]],
                        "prior reviews changed")
    return labels, runs, active


def summarize(prior, records, labels, runs, active, draws):
    scores = {m: {q: metrics(runs[q][m], labels[q]) for q in labels} for m in METHODS}
    means = {m: {k: round(statistics.mean(v[k] for v in scores[m].values()), 7)
                 for k in METRICS} for m in METHODS}

    def compare(keys, base="reviews"):
        delta = {q: scores["recognition"][q]["ndcg@10"] - scores[base][q]["ndcg@10"]
                 for q in keys}
        return {"n": len(delta), **(paired(delta, labels, draws) if delta else {})}

    new_sources = [q for q, _, _, n, *_ in prior if not n]
    return {
        "questions": len(records),
        "active": active,
        "members": sum(len(live) for _, _, live in records if live is not None),
        "changed_top10": sum(v["recognition"][:10] != v["reviews"][:10] for v in runs.values()),
        "means": means,
        "versus": {m: compare(labels, m) for m in METHODS[:-1]},
        "new_questions": compare(q for q, _, repeated, *_ in prior if not repeated),
        "no_previous_positive": compare(new_sources),
        "no_previous_positive_vs_direct": compare(new_sources, "direct"),
        "no_previous_means": {
            m: round(statistics.mean(scores[m][q]["ndcg@10"] for q in new_sources), 7)
            for m in METHODS if new_sources},
        "any_previous_positive": compare(q for q, _, _, n, *_ in prior if n),
    }


def write(args, name, dev, old, previous, archive):
    key = name + ("-dev" if dev else "-test")
    folder = args.runs / key
    docs, _, _, test = split(args.data, name, dev)
    ids = sorted(docs)
    prior = list(map(json.loads, old.open(key + ".jsonl")))
    ranks = map(json.loads, (folder / "rankings.jsonl").read_bytes().splitlines())
    live = [None]*len(test) if dev else map(json.loads, (folder / "live.jsonl").read_bytes().splitlines())
    records = list(zip(test, ranks, live, strict=True))
    controls = None if dev else map(json.loads, previous.open(key + ".jsonl"))
    labels, runs, active = audit(prior, records, len(ids), dev, controls)
    require(all({ids[i]: g for i, g in labels[q].items()} == test[q] for q in test), "qrels changed")
    table = summarize(prior, records, labels, runs, active, DRAWS)
    nist(args.trec_eval, ids, labels, runs, table["means"])
    raw = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in records)
    archive.writestr(ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0)), raw,
                     compress_type=ZIP_DEFLATED, compresslevel=9)
    print(key, table["versus"]["reviews"], flush=True)
    return key, table


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runs", "data", "assets", "trec-eval", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    archive = args.out / "title-reviews.zip"
    with (ZipFile(args.assets / "association-search.zip") as old,
          ZipFile(args.assets / "review-ranks.zip") as previous, ZipFile(archive, "w") as output):
        tables = dict(write(args, name, dev, old, previous, output)
                      for name in SIZES for dev in (True, False))
    report = {"draws": DRAWS, "tables": tables, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest()}
    (args.out / "title-reviews.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
