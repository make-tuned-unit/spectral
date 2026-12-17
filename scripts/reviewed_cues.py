"""Audit the reviewed-cue reader against both components and every live delivery."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from association_run import SIZES, split
from association_score import nist, ranking
from beir_replay import DATA, DRAWS, METRICS, metrics, paired, require
from recurring_score import audit as recurring_audit, combine, votes
from scaled_reviews import audit as scaled_audit
from title_timing import percentiles

METHODS = ("direct", "recurring", "v2", "always", "joint")
VISITS = {7: "prepared_v2", 8: "fresh", 9: "prepared"}
ORDERS = ([7, 8, 9], [9, 8, 7], [8, 9, 7], [7, 9, 8], [9, 7, 8], [8, 7, 9])
RECALL, NDCG = "recall@100", "ndcg@10"


def eligible_hits(related, direct, reviewed, size, evidence):
    """Check original and pre-title positions before compressing secondary ranks."""
    ranking([d for d, _ in related], size)
    eligible, scores, seen = [], {}, set()
    for d, proof in related:
        if proof is None:
            require(d not in direct and d not in reviewed and d not in evidence, "missing proof")
            continue
        p, r, score = proof
        for pos, prefix in ((p, direct), (r, reviewed)):
            require(type(pos) is int and 1 <= pos <= size, "invalid match position")
            if pos <= len(prefix):
                require(prefix[pos-1] == d, "wrong original match")
            else:
                require(len(prefix) == 100 and d not in prefix, "invalid deep match")
        require(type(score) in (float, int) and math.isfinite(score) and score > 0,
                "invalid original score")
        require(p not in scores and r not in seen, "duplicate match position")
        require(d not in evidence or score == evidence[d], "original score changed")
        scores[p] = score
        seen.add(r)
        eligible.append(d)
    require([scores[i] for i in sorted(scores)] == sorted(scores.values(), reverse=True),
            "inconsistent original scores")
    return eligible


def rebuild(raw, long, scaled, old, size):
    base = old["v2"]
    require((raw is None) == long, "wrong search route")
    if long:
        return base, base, False, False
    title, ids, terms, related, order = raw
    require(title is (scaled is not None), "title activation changed")
    require(ranking(ids, size) == base, "reviewed prefix changed")
    votes(terms, len(base), "recognition")
    require(isinstance(related, list) and (terms or not related), "search without cues")
    reviewed = scaled[1] if title else base
    evidence = {d: score for d, score, _ in scaled[0]} if title else {}
    accepted = eligible_hits(related, old["direct"], reviewed, size, evidence)
    always = combine(base, accepted)
    joint = base if title else always
    require(ranking(order, size) == joint, "incorrect final order")
    return always, joint, title, bool(terms) and not title


def receipt(live, i, long, title, active, runs, size, samples):
    build, reused, flags, timings = live
    require(type(build) is int and build > 0, "invalid preparation time")
    require(reused is (not long), "wrong reuse decision")
    require(len(flags) == 2 and flags[0] is title and flags[1] is active, "wrong live activation")
    require([row[0] for row in timings] == ORDERS[i % len(ORDERS)], "visit order")
    members = 0
    for method, elapsed, ids in timings:
        require(type(method) is int and type(elapsed) is int and elapsed > 0, "invalid duration")
        require(ranking(ids, size) == runs["v2" if method == 7 else "joint"], "receipt mismatch")
        samples[VISITS[method]].append(elapsed)
        members += len(ids)
    return build, members


def audit(rows, assets, key):
    name, partition = key.split("-")
    size, dev = DATA[name][1], partition == "dev"

    def read(stem):
        with ZipFile(assets / (stem + ".zip")) as archive:
            return list(map(json.loads, archive.open(key + ".jsonl")))

    prior = read("association-search")
    scaled = read("scaled-reviews")
    count = json.loads((assets.parent / "association-search.json").read_bytes())["tables"][key]["training"]
    labels, old, _ = scaled_audit(scaled, prior, read("title-reviews"), size, count, dev)
    other, standalone, novel, _ = recurring_audit(read("recurring-cues"), prior, scaled, size, dev)
    require(labels == other, "control labels differ")
    samples = {method: [] for method in VISITS.values()}
    runs, builds, unseen = {}, set(), []
    members = titles = active = reused = 0
    for i, ((q, raw, live), (qid, _, _, overlap, earlier, _), (_, profile, *_)) in enumerate(
            zip(rows, prior, scaled, strict=True)):
        require(q == qid and q not in runs, "query order changed")
        if not overlap:
            unseen.append(q)
        long = earlier[0]
        always, joint, title, used = rebuild(raw, long, profile, old[q], size)
        runs[q] = dict(direct=old[q]["direct"], recurring=standalone[q]["recognition"],
                       v2=old[q]["v2"], always=always, joint=joint)
        titles += title
        active += used
        if dev:
            require(live is None, "unexpected development receipt")
            continue
        build, n = receipt(live, i, long, title, used, runs[q], size, samples)
        builds.add(build)
        members += n
        reused += not long
    require(dev or len(builds) == 1, "inconsistent preparation")
    check = None if dev else {
        "preparation_ms": round(builds.pop() / 1e6, 4), "reused": reused, "members": members,
        "deliveries": 3 * len(rows), "times": percentiles(samples),
    }
    return labels, runs, novel, unseen, {"live": check, "titles": titles, "recurring": active}


def summarize(labels, runs, novel, unseen, check, draws):
    scores = {m: {q: metrics(r[m], labels[q]) for q, r in runs.items()} for m in METHODS}
    means = {m: {k: round(statistics.mean(s[k] for s in scores[m].values()), 7)
                 for k in METRICS} for m in METHODS}

    def contrast(keys, base):
        return {k: paired({q: scores["joint"][q][k] - scores[base][q][k]
                           for q in keys}, labels, draws) for k in (RECALL, NDCG)}

    def added(a, b, depth):
        counts = {q: sum(labels[q].get(d, 0) > 0 and d not in r[b] for d in r[a][:depth])
                  for q, r in runs.items()}
        return {"queries": [q for q, n in counts.items() if n], "sources": sum(counts.values())}

    individual = {m: {str(k): sum(len(ids.intersection(runs[q][m][:k]))
                                 for q, ids in novel.items()) for k in (10, 100)}
                  for m in ("v2", "joint")}
    return {
        "questions": len(labels), **check, "means": means,
        "changed_top10": sum(r["v2"][:10] != r["joint"][:10] for r in runs.values()),
        "changed_pool": sum(set(r["v2"]) != set(r["joint"]) for r in runs.values()),
        "versus": {m: contrast(labels, m) for m in METHODS[:-1]},
        "no_previous_positive": {"queries": len(unseen), **(contrast(unseen, "v2") if unseen else {})},
        "unfamiliar": {"queries": len(novel), "total": sum(map(len, novel.values())), **individual},
        "gained": added("joint", "v2", 100), "lost": added("v2", "joint", 100),
        "new_in_top10": added("joint", "v2", 10),
    }


def write(args, name, dev, archive):
    key = name + ("-dev" if dev else "-test")
    folder = args.runs / key
    docs, _, train, evaluation = split(args.data, name, dev)
    ids = sorted(docs)
    known = {d for rel in train.values() for d, grade in rel.items() if grade > 0}
    predictions = map(json.loads, (folder / "cues.jsonl").read_bytes().splitlines())
    receipts = [None]*len(evaluation) if dev else map(
        json.loads, (folder / "cues-live.jsonl").read_bytes().splitlines())
    rows = list(zip(evaluation, predictions, receipts, strict=True))
    labels, runs, novel, unseen, check = audit(rows, args.assets, key)
    for q, pairs in labels.items():
        require({ids[d]: g for d, g in pairs.items()} == evaluation[q], "qrels changed")
        require(novel.get(q, set()) == {d for d, g in pairs.items() if g > 0 and ids[d] not in known},
                "training membership changed")
    result = summarize(labels, runs, novel, unseen, check, DRAWS)
    nist(args.trec_eval, ids, labels, runs, result["means"])
    payload = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
    archive.writestr(ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0)), payload,
                     compress_type=ZIP_DEFLATED, compresslevel=9)
    print(key, result["means"]["joint"], result["versus"]["v2"], flush=True)
    return key, result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runs", "data", "assets", "trec-eval", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    archive = args.out / "reviewed-cues.zip"
    with ZipFile(archive, "w") as output:
        tables = dict(write(args, name, dev, output) for name in SIZES for dev in (True, False))
    report = {"draws": DRAWS, "tables": tables, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest()}
    (args.out / "reviewed-cues.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
