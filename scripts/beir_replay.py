"""Run or independently rescore the Spectral document reader on BEIR archives.

Only titles, bodies and questions cross the reader boundary. The TREC files
contain the first 100 non-self results with ordinal scores and no source text.
"""
import argparse
import hashlib
import json
import math
import random
import statistics
import subprocess
import sys
import zipfile
from collections import defaultdict
from pathlib import Path

# SHA-256 of the byte-identical archives verified against the BEIR README MD5s.
DATA = {
    "scifact": ("536e14446a0ba56ed1398ab1055f39fe852686ecad24a6306c80c490fa8e0165", 5183, 300),
    "nfcorpus": ("efe5be03f8c5b86a5870102d0599d227c8c6e2484328e68c6522560385671b0b", 3633, 323),
    "arguana": ("cfdf79adce27a401b3cd3ea267903134dbfab2c6afeb95d7fe5724a00bf7557b", 8674, 1406),
}
DEVELOPMENT = {"scifact": ("train", 809), "nfcorpus": ("dev", 324)}
METHODS = ("bm25", "tfidf", "passage")
METRICS = ("ndcg@10", "recall@100", "mrr@10")
DRAWS = 10000
SEED = 210408663


def require(check, message):
    if not check:
        raise ValueError(message)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def extract(root, name, split, count):
    expected, size, _ = DATA[name]
    path = root / f"{name}.zip"
    require(digest(path) == expected, f"unexpected archive for {name}")
    with zipfile.ZipFile(path) as z:
        def records(kind):
            result = {}
            for row in map(json.loads, z.open(f"{name}/{kind}.jsonl")):
                key = row["_id"]
                require(key not in result, f"duplicate {kind} ID")
                result[key] = row
            return result

        docs = records("corpus")
        queries = records("queries")
        labels = defaultdict(dict)
        lines = z.read(f"{name}/qrels/{split}.tsv").decode().splitlines()
        require(lines[0].split() == ["query-id", "corpus-id", "score"], "bad qrels header")
        for line in lines[1:]:
            q, d, grade = line.split()
            require(q in queries, "missing query text")
            require(labels[q].setdefault(d, int(grade)) == int(grade), "conflicting qrels")
    # The verified ArguAna archive has five positive references to absent
    # documents. Keep those queries and judgments in every denominator.
    missing = sum(d not in docs for row in labels.values() for d in row)
    require(missing == (5 if name == "arguana" else 0), "unexpected missing documents")
    require(len(docs) == size and len(labels) == count, "incomplete split")
    require(all(max(row.values()) > 0 for row in labels.values()), "no positive qrels")
    return docs, queries, dict(sorted(labels.items()))


def payload(docs, queries, qids):
    return {
        "documents": [[docs[d].get("title") or "", docs[d]["text"]] for d in sorted(docs)],
        "queries": [queries[q]["text"] for q in qids],
    }


def decode(lines, doc_ids, qids):
    require(len(lines) == len(qids), "missing or extra query rows")
    runs = {}
    for q, line in zip(qids, lines):
        row = json.loads(line)
        require(isinstance(row, dict) and set(row) == set(METHODS), "unexpected methods")
        runs[q] = {}
        for m, ids in row.items():
            require(isinstance(ids, list) and len(ids) <= 101, "invalid rank depth")
            require(all(type(i) is int and 0 <= i < len(doc_ids) for i in ids), "bad index")
            require(len(set(ids)) == len(ids), "duplicate document")
            runs[q][m] = [doc_ids[i] for i in ids if doc_ids[i] != q][:100]
    return runs


def metrics(ranking, labels):
    # trec_eval ndcg_cut uses raw graded gains. Unjudged documents have gain 0.
    positive = {d: s for d, s in labels.items() if s > 0}
    gains = [positive.get(d, 0) for d in ranking[:100]]

    def dcg(values):
        return sum(v / math.log2(i + 2) for i, v in enumerate(values[:10]))

    return {
        "ndcg@10": dcg(gains) / dcg(sorted(positive.values(), reverse=True)),
        "recall@100": sum(g > 0 for g in gains) / len(positive),
        "mrr@10": next((1 / i for i, g in enumerate(gains[:10], 1) if g > 0), 0.0),
    }


def paired(differences, labels, draws):
    # Keep claims with identical positive-document sets together. Weight the
    # mean by question count, including when clusters have different sizes.
    groups = defaultdict(list)
    for q, delta in differences.items():
        group = tuple(sorted(d for d, g in labels[q].items() if g > 0))
        groups[group].append(delta)
    result = {
        "delta": round(statistics.mean(differences.values()), 7),
        "wins": sum(v > 0 for v in differences.values()),
        "ties": sum(v == 0 for v in differences.values()),
        "losses": sum(v < 0 for v in differences.values()),
        "groups": len(groups),
    }
    if draws:
        rng = random.Random(SEED)
        population = [(sum(vals), len(vals)) for vals in groups.values()]
        values = []
        for _ in range(draws):
            total = size = 0
            for diff, n in rng.choices(population, k=len(population)):
                total += diff
                size += n
            values.append(total / size)
        values.sort()
        result["paired_95pct"] = [round(values[i], 7) for i in (draws // 40, -1 - draws // 40)]
    return result


def summarize(runs, labels, draws):
    require(set(runs) == set(labels), "query set mismatch")
    scores = {m: {q: metrics(runs[q][m], labels[q]) for q in labels} for m in METHODS}
    means = {
        m: {k: round(statistics.mean(x[k] for x in scores[m].values()), 7) for k in METRICS}
        for m in METHODS
    }
    comparisons = {}
    for m in METHODS[:-1]:
        differences = {q: scores["passage"][q]["ndcg@10"] - scores[m][q]["ndcg@10"]
                       for q in labels}
        comparisons[m] = paired(differences, labels, draws)
    return {"means": means, "passage_minus_baseline_ndcg@10": comparisons}


def export(runs, prefix):
    for m in METHODS:
        with prefix.with_suffix(f".{m}.trec").open("w", encoding="utf8") as f:
            for q, methods in runs.items():
                for i, d in enumerate(methods[m], 1):
                    print(q, "Q0", d, i, 101 - i, m, file=f)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, required=True, help="directory of verified BEIR zips")
    parser.add_argument("--runs", type=Path, required=True, help="directory for ranking files")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--development", action="store_true", help="SciFact train and NFCorpus dev only")
    parser.add_argument("--trec", action="store_true", help="also export six-column TREC runs")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--reader", type=Path, help="compiled document_replay example")
    group.add_argument("--rescore", action="store_true", help="reuse existing offset files")
    args = parser.parse_args()
    args.runs.mkdir(exist_ok=True, parents=True)
    splits = DEVELOPMENT if args.development else {n: ("test", v[2]) for n, v in DATA.items()}
    draws = 0 if args.development else DRAWS
    report = {"bootstrap_draws": draws, "seed": SEED, "collections": {}}
    for name, (split, count) in splits.items():
        print(name, split, file=sys.stderr, flush=True)
        docs, queries, labels = extract(args.data, name, split, count)
        prefix = args.runs / f"{name}-{split}"
        raw = prefix.with_suffix(".jsonl")
        if args.reader:
            inputs = json.dumps(payload(docs, queries, labels), ensure_ascii=False).encode()
            data = subprocess.run([args.reader.resolve()], input=inputs, stdout=subprocess.PIPE,
                                  check=True).stdout
        else:
            data = raw.read_bytes()
        runs = decode(data.splitlines(), sorted(docs), labels)
        if args.reader:
            raw.write_bytes(data)
        if args.trec:
            export(runs, prefix)
        result = summarize(runs, labels, draws)
        result.update(split=split, queries=len(labels), documents=len(docs),
                      judgments=sum(map(len, labels.values())), archive_sha256=DATA[name][0],
                      rankings_sha256=digest(raw))
        report["collections"][name] = result
        print(result["means"], file=sys.stderr, flush=True)
    report["macro_ndcg@10"] = {
        m: round(statistics.mean(r["means"][m]["ndcg@10"] for r in report["collections"].values()), 7)
        for m in METHODS
    }
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf8")


if __name__ == "__main__":
    main()
