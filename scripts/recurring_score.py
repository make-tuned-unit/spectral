"""Reconstruct recurring cue votes, compare against prior direct results and verify receipts."""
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
from title_timing import percentiles

ARMS = ("literal", "single", "body", "recognition")
METHODS = ("direct", "unprotected", *ARMS)
RECALL, NDCG = "recall@100", "ndcg@10"


def votes(terms, size, rule):
    require(isinstance(terms, list) and len(terms) <= 16, "invalid term count")
    previous = math.inf
    for frequency, weight, support in terms:
        require(type(frequency) is int and len(support) <= frequency < size, "bad frequency")
        require((1 if rule == "single" else 2) <= len(support) <= 8, "bad support count")
        total, last = 0., 0
        for rank, title, count in support:
            require(type(rank) is int and last < rank <= min(8, size), "bad vote rank")
            require(type(title) is bool and not (rule == "body" and title), "bad title flag")
            require(type(count) is int and count >= 0 and (title or count), "empty vote")
            total += 4. / (3 + rank) * (2 * int(title) + math.log1p(count))
            last = rank
        expected = total * math.sqrt(len(support)) * math.sqrt(math.log((1+size)/(1+frequency)))
        require(type(weight) in (float, int) and 0 < weight <= previous and
                math.isclose(expected, weight, rel_tol=1e-12), "invalid cue weight")
        previous = weight


def combine(direct, related, protected=2):
    scores = {d: 6. / (6+i) for i, d in enumerate(direct)}
    for i, d in enumerate(related):
        scores[d] = scores.get(d, 0.) + 3. / (6+i)
    first = direct[:protected]
    # Stable ties follow insertion order, with direct hits inserted first.
    return (first + [d for d in sorted(scores, key=scores.get, reverse=True) if d not in first])[:100]


def rebuild(raw, size):
    long, direct, arms = raw
    require(type(long) is bool and isinstance(arms, list), "invalid route")
    ranking(direct, size)
    if long:
        require(not arms, "expanded TF-IDF query")
        return dict.fromkeys(METHODS, direct)
    result = {"direct": direct}
    for rule, (terms, related, fused) in zip(ARMS, arms, strict=True):
        votes(terms, len(direct), rule)
        ranking(related, size)
        require(terms or not related, "search without terms")
        require(ranking(fused, size) == combine(direct, related), "wrong fused order")
        result[rule] = fused
        if rule == "recognition":
            result["unprotected"] = combine(direct, related, 0)
    return result


def audit(rows, prior, earlier, size, dev):
    labels, runs, novel = {}, {}, {}
    samples = {"direct": [], "recognition": []}
    members = 0
    for i, ((q, raw, live), (qid, pairs, _, overlap, old, _), (sid, _, missing, _)) in enumerate(
            zip(rows, prior, earlier, strict=True)):
        require(q == qid == sid and q not in runs, "query order changed")
        labels[q] = dict(pairs)
        require(len(labels[q]) == len(pairs) and all(type(d) is int and 0 <= d < size and
                type(g) is int for d, g in pairs) and max(labels[q].values()) > 0, "bad judgments")
        runs[q] = rebuild(raw, size)
        require(raw[0] is old[0] and runs[q]["direct"] == ranking(old[1], size), "direct route changed")
        positives = {d for d, g in pairs if g > 0}
        require(all(type(d) is int for d in missing) and missing == sorted(positives.intersection(missing))
                and len(missing) + overlap == len(positives), "wrong unfamiliar set")
        if missing:
            novel[q] = set(missing)
        if dev:
            require(live is None, "unexpected development receipt")
            continue
        require([v[0] for v in live] == ([6, 5] if i % 2 else [5, 6]), "invalid visit order")
        for mode, elapsed, delivery in live:
            require(type(mode) is int and type(elapsed) is int and elapsed > 0, "invalid duration")
            policy = "recognition" if mode == 6 else "direct"
            require(ranking(delivery, size) == runs[q][policy], "receipt mismatch")
            samples[policy].append(elapsed)
            members += len(delivery)
    check = None if dev else {
        "members": members, "deliveries": 2 * len(rows), "times": percentiles(samples),
    }
    return labels, runs, novel, check


def summarize(rows, prior, labels, runs, novel, check, draws):
    scores = {m: {q: metrics(r[m], labels[q]) for q, r in runs.items()} for m in METHODS}
    means = {m: {k: round(statistics.mean(s[k] for s in scores[m].values()), 7)
                 for k in METRICS} for m in METHODS}

    def contrast(keys, base):
        return {k: paired({q: scores["recognition"][q][k] - scores[base][q][k]
                           for q in keys}, labels, draws) for k in (RECALL, NDCG)}

    unseen = [q for q, _, _, overlap, *_ in prior if not overlap]
    subset = {"queries": len(unseen)}
    if unseen:
        subset.update(contrast(unseen, "direct"))
        subset["means"] = {m: {k: round(statistics.mean(scores[m][q][k] for q in unseen), 7)
                               for k in METRICS} for m in ("direct", "recognition")}

    def new_hits(a, b, depth):
        counts = [sum(labels[q].get(d, 0) > 0 and d not in r[b] for d in r[a][:depth])
                  for q, r in runs.items()]
        return {"queries": sum(n > 0 for n in counts), "sources": sum(counts)}

    individual = {m: {str(k): sum(len(ids.intersection(runs[q][m][:k]))
                                 for q, ids in novel.items()) for k in (10, 100)}
                  for m in ("direct", "recognition")}
    return {
        "questions": len(rows), "live": check, "means": means,
        "active": sum(bool(arms and arms[-1][0]) for _, (_, _, arms), _ in rows),
        "changed_top10": sum(r["direct"][:10] != r["recognition"][:10] for r in runs.values()),
        "changed_pool": sum(set(r["direct"]) != set(r["recognition"]) for r in runs.values()),
        "versus": {m: contrast(labels, m) for m in METHODS[:-1]},
        "no_previous_positive": subset,
        "unfamiliar": {"queries": len(novel), "total": sum(map(len, novel.values())), **individual},
        "gained": new_hits("recognition", "direct", 100),
        "lost": new_hits("direct", "recognition", 100),
        "new_in_top10": new_hits("recognition", "direct", 10),
    }


def write(args, name, dev, prior, earlier, archive):
    key = name + ("-dev" if dev else "-test")
    folder = args.runs / key
    docs, _, train, evaluation = split(args.data, name, dev)
    ids = sorted(docs)
    known = {d for rel in train.values() for d, grade in rel.items() if grade > 0}
    old = list(map(json.loads, prior.open(key + ".jsonl")))
    sources = list(map(json.loads, earlier.open(key + ".jsonl")))
    predictions = map(json.loads, (folder / "rank.jsonl").read_bytes().splitlines())
    receipts = [None]*len(evaluation) if dev else map(json.loads, (folder / "live.jsonl").read_bytes().splitlines())
    rows = list(zip(evaluation, predictions, receipts, strict=True))
    labels, runs, novel, check = audit(rows, old, sources, len(ids), dev)
    for q, pairs in labels.items():
        require({ids[d]: g for d, g in pairs.items()} == evaluation[q], "qrels changed")
        require(novel.get(q, set()) == {d for d, g in pairs.items() if g > 0 and ids[d] not in known},
                "training membership changed")
    result = summarize(rows, old, labels, runs, novel, check, DRAWS)
    nist(args.trec_eval, ids, labels, runs, result["means"])
    payload = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
    archive.writestr(ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0)), payload,
                     compress_type=ZIP_DEFLATED, compresslevel=9)
    print(key, result["means"]["recognition"], result["versus"]["direct"], flush=True)
    return key, result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runs", "data", "assets", "trec-eval", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    archive = args.out / "recurring-cues.zip"
    with (ZipFile(args.assets / "association-search.zip") as prior,
          ZipFile(args.assets / "scaled-reviews.zip") as earlier, ZipFile(archive, "w") as output):
        tables = dict(write(args, name, dev, prior, earlier, output)
                      for name in SIZES for dev in (True, False))
    report = {"draws": DRAWS, "tables": tables, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest()}
    (args.out / "recurring-cues.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
