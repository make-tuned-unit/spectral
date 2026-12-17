"""Score a fixed review-assisted retrieval rule on the BEIR training/test splits.

Without --reader, verify and rescore saved traces. No test judgments, real IDs
or metadata enter the reader. Only training source offsets are provided.
"""
import argparse
import json
import math
import random
import statistics
import subprocess
import tempfile
from pathlib import Path

from beir_replay import DATA, DRAWS, METRICS, SEED, extract, metrics, paired, payload, require
from check_beir_trec import verify

TRAIN_COUNTS = {"scifact": 809, "nfcorpus": 2590}
METHODS = ("passage", "nearest", "shuffled", "reviewed")


def normalized(text):
    return " ".join("".join(c if c.isalnum() else " " for c in text).lower().split())


def reader_input(docs, questions, train, test_ids, shuffled):
    require(set(train).isdisjoint(test_ids), "training and evaluation overlap")
    offsets = {d: i for i, d in enumerate(sorted(docs))}
    texts = [questions[q]["text"] for q in train]
    if shuffled:
        random.Random(SEED).shuffle(texts)
    data = payload(docs, questions, test_ids)
    data["reviews"] = [
        [text, sorted(offsets[d] for d, g in labels.items() if g > 0)]
        for text, labels in zip(texts, train.values())
    ]
    return data


def read_trace(row, data, qid, doc_ids):
    """Check positions, training citations and the score of every traced hit."""
    require(set(row) == {"passage", "nearest", "trace"}, "unexpected reader schema")
    trace = row["trace"]
    ids = {"passage": row["passage"], "nearest": row["nearest"],
           "reviewed": [hit[0] for hit in trace]}
    require(len(set(map(len, ids.values()))) == 1, "unequal output depths")
    for seq in ids.values():
        require(isinstance(seq, list) and len(seq) <= 101, "bad depth")
        require(all(type(i) is int and 0 <= i < len(doc_ids) for i in seq), "bad offset")
        require(len(seq) == len(set(seq)), "duplicate source")

    refs = 0
    order = []
    positions = set()
    for d, rank, direct, final, support in trace:
        require(type(rank) is int and 1 <= rank <= len(doc_ids), "bad Passage rank")
        require(rank not in positions, "repeated Passage rank")
        positions.add(rank)
        if rank <= len(ids["passage"]):
            require(ids["passage"][rank - 1] == d, "wrong Passage reference")
        require(0 < direct <= final and math.isfinite(final), "bad score")
        require(len(support) <= 2, "too many witnesses")
        seen = set()
        previous = 1.0
        for i, cosine in support:
            require(type(i) is int and 0 <= i < len(data["reviews"]), "bad review offset")
            text, sources = data["reviews"][i]
            require(d in sources, "unsupported source")
            key = normalized(text)
            require(key not in seen, "repeated question")
            seen.add(key)
            require(0.25 <= cosine <= previous, "bad similarity")
            previous = cosine
            refs += 1
        expected = direct * (1 + sum(c * c for _, c in support))
        require(math.isclose(expected, final, rel_tol=1e-12), "wrong score")
        order.append((-final, d))
    require(order == sorted(order), "unsorted results")
    return {m: [doc_ids[i] for i in seq if doc_ids[i] != qid][:100]
            for m, seq in ids.items()}, refs


def evaluate(runs, labels, repeats, draws=DRAWS):
    require(set(runs) == set(labels), "missing queries")
    scores = {m: {q: metrics(runs[q][m], labels[q]) for q in labels} for m in METHODS}
    means = {m: {k: round(statistics.mean(row[k] for row in scores[m].values()), 7)
                 for k in METRICS} for m in METHODS}
    comparisons = {
        m: paired({q: scores["reviewed"][q]["ndcg@10"] - scores[m][q]["ndcg@10"]
                   for q in labels}, labels, draws)
        for m in METHODS[:-1]
    }
    unique = [q for q in labels if q not in repeats]
    distinct = {m: round(statistics.mean(scores[m][q]["ndcg@10"] for q in unique), 7)
                for m in METHODS} if unique else {}
    return {"means": means, "reviewed_minus_control_ndcg@10": comparisons,
            "nonrepeat_queries": len(unique), "nonrepeat_ndcg@10": distinct}


def write_runs(prefix, runs, labels, means, trec):
    with tempfile.TemporaryDirectory() as directory:
        qrels = Path(directory) / "qrels"
        with qrels.open("w") as f:
            for q, grades in labels.items():
                for d, value in grades.items():
                    print(q, 0, d, value, file=f)
        for method in METHODS:
            path = prefix.with_suffix(f".{method}.trec")
            with path.open("w") as f:
                for q, methods in runs.items():
                    for i, d in enumerate(methods[method], 1):
                        print(q, "Q0", d, i, 101 - i, method, file=f)
            if trec:
                stats = verify(trec, qrels, path, ["-m", "num_q", "-m", "ndcg_cut.10",
                                                   "-m", "recall.100"])
                rr = verify(trec, qrels, path, ["-M", "10", "-m", "recip_rank"])
                require(stats["num_q"] == len(labels), "missing trec_eval queries")
                for key, value in [("ndcg@10", stats["ndcg_cut_10"]),
                                   ("recall@100", stats["recall_100"]),
                                   ("mrr@10", rr["recip_rank"])]:
                    require(abs(means[method][key] - value) <= 0.0000501,
                            f"trec_eval disagrees for {method} {key}")


def collection(args, name):
    docs, questions, train = extract(args.data, name, "train", TRAIN_COUNTS[name])
    _, _, labels = extract(args.data, name, "test", DATA[name][2])
    qids = list(labels)
    doc_ids = sorted(docs)
    prefix = args.runs / f"{name}-test"
    runs = {}
    for shuffle in (False, True):
        data = reader_input(docs, questions, train, qids, shuffle)
        path = prefix.with_suffix(".shuffle.jsonl" if shuffle else ".jsonl")
        if args.reader:
            result = subprocess.run([args.reader], input=json.dumps(data).encode(),
                                    stdout=subprocess.PIPE, check=True)
            path.write_bytes(result.stdout)
        lines = path.read_text().splitlines()
        require(len(lines) == len(qids), "missing or extra queries")
        for q, line in zip(qids, lines):
            row, refs = read_trace(json.loads(line), data, q, doc_ids)
            if shuffle:
                require(row["passage"] == runs[q]["passage"], "history changed Passage")
                runs[q]["shuffled"] = row["reviewed"]
            else:
                runs[q] = row
                runs[q]["references"] = refs

    seen = {normalized(questions[q]["text"]) for q in train}
    repeats = {q for q in qids if normalized(questions[q]["text"]) in seen}
    known = {d for grades in train.values() for d, g in grades.items() if g > 0}
    report = evaluate(runs, labels, repeats)
    report.update({
        "train_queries": len(train), "train_positives": sum(map(len, train.values())),
        "queries": len(labels), "normalized_repeats": len(repeats),
        "queries_with_previously_relevant_source": sum(
            any(d in known and g > 0 for d, g in row.items()) for row in labels.values()),
        "verified_references_top101": sum(run["references"] for run in runs.values()),
        "queries_with_changed_top10": sum(run["passage"][:10] != run["reviewed"][:10]
                                          for run in runs.values()),
    })
    write_runs(prefix, runs, labels, report["means"], args.trec_eval)
    print(name, report["means"], flush=True)
    return report


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--reader", type=Path, help="Rust review_replay binary, omit to rescore")
    p.add_argument("--data", type=Path, required=True, help="directory of BEIR archives")
    p.add_argument("--runs", type=Path, required=True, help="dedicated review output directory")
    p.add_argument("--trec-eval", type=Path, help="optionally verify all means with trec_eval")
    args = p.parse_args()
    args.runs.mkdir(exist_ok=True, parents=True)
    if args.reader:
        require(not any(args.runs.iterdir()), "use a fresh directory to preserve prior runs")
    report = {name: collection(args, name) for name in TRAIN_COUNTS}
    (args.runs / "review-results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
