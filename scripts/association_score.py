"""Audit and score frozen search orders without shipping fitted vocabularies."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
import tempfile
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from association_run import ARMS, SIZES, split
from beir_replay import DATA, DRAWS, METRICS, metrics, paired, require
from check_beir_trec import verify
from response_search import checked, decode

METHODS = ("direct", *ARMS)
PRIMARY = "ndcg@10"


def ranking(ids, size):
    checked(ids, size)
    require(len(ids) <= 100, "excessive depth")
    return ids


def rebuild(raw, size):
    long, direct, arms = raw
    require(type(long) is bool and (not long or not any(arms)), "wrong route")
    result = {"direct": ranking(direct, size)}
    for name, arm in zip(ARMS, arms, strict=True):
        if arm is None:
            result[name] = direct
            continue
        sim, neighbors, terms, secondary, merged = arm
        require(type(sim) in (float, int) and 0 < sim <= 1, "bad cosine")
        require(type(neighbors) is int and 1 <= neighbors <= 8 and
                type(terms) is int and 1 <= terms <= 16, "bad expansion")
        scores = {d: 6.0/(6+i) for i, d in enumerate(direct)}
        for i, d in enumerate(ranking(secondary, size)):
            scores[d] = scores.get(d, 0.0) + sim*6.0/(6+i)
        # Insertion order gives precedence to direct ranks in a tie.
        expected = sorted(scores, key=lambda d: -scores[d])[:100]
        require(ranking(merged, size) == expected, "wrong fusion")
        result[name] = merged
    return result


def records(name, data, development, folder):
    docs, queries, train, test = split(data, name, development)
    ids = sorted(docs)
    offsets = {d: j for j, d in enumerate(ids)}
    seen = {d for row in train.values() for d, y in row.items() if y > 0}

    def normalized(q):
        return " ".join(queries[q]["text"].casefold().split())

    questions = {normalized(q) for q in train}
    predictions = (folder / "predictions.jsonl").read_bytes().splitlines()
    receipts = [None]*len(test) if development else list(map(
        json.loads, (folder / "live.jsonl").read_bytes().splitlines()))
    result = []
    for q, pred, live in zip(test, predictions, receipts, strict=True):
        labels = sorted([offsets[d], g] for d, g in test[q].items())
        overlap = sum(d in seen for d, y in test[q].items() if y > 0)
        result.append([q, labels, normalized(q) in questions, overlap, json.loads(pred), live])
    hashes = json.loads((folder / "models.json").read_text())
    require(set(hashes) == set(ARMS) and len(set(hashes.values())) == len(ARMS), "bad controls")
    for arm in ARMS:
        profile = (folder / (arm + ".model")).read_bytes()
        require(hashlib.sha256(profile).hexdigest() == hashes[arm], "profile changed")
    return result, ids, len(train), hashes


def audit(rows, size, prior):
    labels, runs = {}, {}
    for q, pairs, repeated, overlap, raw, live in rows:
        require(q not in runs and type(repeated) is bool, "invalid question")
        checked_labels = dict(pairs)
        require(len(checked_labels) == len(pairs) and
                all(type(d) is int and 0 <= d < size and type(y) is int
                    for d, y in pairs), "invalid labels")
        positive = sum(y > 0 for y in checked_labels.values())
        require(positive > 0 and type(overlap) is int and 0 <= overlap <= positive, "bad overlap")
        labels[q] = checked_labels
        runs[q] = rebuild(raw, size)
        if prior is None:
            require(live is None, "unexpected receipt")
        else:
            require(checked(live, size) == runs[q]["recognition"][:11], "delivery mismatch")
    if prior is not None:
        for q, row in zip(labels, prior, strict=True):
            old_q, relevant, own, old, _, _ = row
            require(q == old_q and own == -1 and labels[q] == dict(relevant), "test labels changed")
            require(runs[q]["direct"] == decode(old, size)["response"][:100], "baseline changed")
    return labels, runs


def summarize(rows, labels, runs, draws):
    scores = {m: {q: metrics(runs[q][m], labels[q]) for q in labels} for m in METHODS}
    means = {m: {k: round(statistics.mean(v[k] for v in scores[m].values()), 7)
                 for k in METRICS} for m in METHODS}

    def compare(subset, base):
        diffs = {q: scores["recognition"][q][PRIMARY] - scores[base][q][PRIMARY] for q in subset}
        return {"n": len(diffs), **(paired(diffs, labels, draws) if diffs else {})}

    fresh = [q for q, _, repeated, *_ in rows if not repeated]
    new_docs = [q for q, _, _, overlap, *_ in rows if not overlap]
    reused = [q for q, _, _, overlap, *_ in rows if overlap]
    # A question may gain one relevant source and lose a different one.
    def gained(method, depth, base):
        return sum(any(labels[q].get(i, 0) > 0 and i not in r[base]
                       for i in r[method][:depth]) for q, r in runs.items())

    return {
        "questions": len(rows), "means": means,
        "members_checked": sum(len(live) for *_, live in rows if live is not None),
        "new_positive_top10_outside_direct100": gained("recognition", 10, "direct"),
        "gained_positive_top100": gained("recognition", 100, "direct"),
        "lost_positive_top100": gained("direct", 100, "recognition"),
        "expansions": {m: sum(raw[2][i] is not None for *_, raw, _ in rows)
                       for i, m in enumerate(ARMS)},
        "changed_top10": sum(r["direct"][:10] != r["recognition"][:10] for r in runs.values()),
        "versus": {m: compare(labels, m) for m in METHODS[:-1]},
        "new_questions": compare(fresh, "direct"),
        "no_previous_positive": compare(new_docs, "direct"),
        "any_previous_positive": compare(reused, "direct"),
    }


def nist(program, ids, labels, runs, means):
    with tempfile.TemporaryDirectory() as folder:
        qrels = Path(folder) / "qrels"
        with qrels.open("w") as out:
            for q, row in labels.items():
                for d, grade in row.items():
                    print(q, 0, ids[d], grade, file=out)
        for method in means:
            run = Path(folder) / method
            with run.open("w") as out:
                for q, methods in runs.items():
                    for i, d in enumerate(methods[method], 1):
                        print(q, "Q0", ids[d], i, 101-i, method, file=out)
            stats = verify(program, qrels, run, ["-m", "num_q", "-m", "ndcg_cut.10", "-m", "recall.100"])
            rr = verify(program, qrels, run, ["-M", "10", "-m", "recip_rank"])
            require(stats["num_q"] == len(labels), "NIST count")
            observed = [stats["ndcg_cut_10"], stats["recall_100"], rr["recip_rank"]]
            for key, value in zip(METRICS, observed, strict=True):
                require(abs(means[method][key] - value) <= .0000501, f"NIST mismatch {method} {key}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("runs", "data", "previous", "trec-eval", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    tables = {}
    archive = args.out / "association-search.zip"
    with ZipFile(args.previous) as old, ZipFile(archive, "w") as out:
        for name in SIZES:
            for dev in (True, False):
                key = name + ("-dev" if dev else "-test")
                rows, ids, count, hashes = records(name, args.data, dev, args.runs / key)
                prior = None if dev else map(json.loads, old.open(name + ".jsonl"))
                labels, runs = audit(rows, DATA[name][1], prior)
                stats = summarize(rows, labels, runs, DRAWS)
                nist(args.trec_eval, ids, labels, runs, stats["means"])
                tables[key] = {"training": count, "profiles": hashes, **stats}
                payload = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
                entry = ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0))
                out.writestr(entry, payload, compress_type=ZIP_DEFLATED, compresslevel=9)
                print(key, stats["versus"]["direct"], flush=True)
    report = {"draws": DRAWS, "tables": tables, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest()}
    (args.out / "association-search.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
