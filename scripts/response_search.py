"""Check the BEIR response reader without passing it IDs or judgments."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from beir_replay import DATA, DRAWS, METHODS, METRICS, extract, metrics, paired, require
from check_beir_trec import verify

CONTROLS = ("length", "literal", "unordered2", "unordered6", "response")
ALL = (*METHODS, "routed", *CONTROLS, "permuted")


def development(q):
    # Only the evaluator can see the topic ID. The five missing positives
    # stay in their original groups and contribute zero under every policy.
    topic = q.rsplit("-", 1)[0]
    return hashlib.sha256(topic.encode()).digest()[0] < 64


def checked(ids, n):
    require(isinstance(ids, list) and len(ids) <= 101, "invalid ranking")
    require(all(type(i) is int and 0 <= i < n for i in ids), "invalid offset")
    require(len(ids) == len(set(ids)), "duplicate hit")
    return ids


def decode(row, n):
    direct, orders = row
    result = {k: checked(v, n) for k, v in zip(METHODS, direct, strict=True)}
    routed = result["tfidf" if orders else "passage"]
    result["routed"] = routed
    size = min(32, len(routed))
    require(isinstance(orders, list), "invalid route")
    if not orders:
        result.update(dict.fromkeys(CONTROLS, routed))
    else:
        for k, perm in zip(CONTROLS, orders, strict=True):
            require(sorted(checked(perm, size)) == list(range(size)), "truncated shortlist")
            result[k] = [routed[i] for i in perm] + routed[size:]
    return result


def rank_rows(records, n):
    labels, runs = {}, {}
    for q, relevant, own, raw, changed, live in records:
        require(q not in runs and -1 <= own < n, "bad query")
        labels[q] = dict(relevant)
        require(len(labels[q]) == len(relevant) and max(labels[q].values()) > 0, "bad judgments")
        result = decode(raw, n)
        result["permuted"] = result["response"] if changed is None else checked(changed, n)
        require(result["response"][:11] == live, "live receipt changed")
        runs[q] = {k: [i for i in values if i != own][:100] for k, values in result.items()}
    return labels, runs


def summarize(name, labels, runs, queries, draws):
    groups = labels
    if name == "arguana":
        groups = {q: {q.rsplit("-", 1)[0]: 1} for q in queries}
    scores = {k: {q: metrics(runs[q][k], labels[q]) for q in queries} for k in ALL}
    means = {k: {m: round(statistics.mean(row[m] for row in scores[k].values()), 7)
                 for m in METRICS} for k in ALL}
    comparisons = {}
    for k in ("routed", "length", "literal", "unordered2", "unordered6"):
        delta = {q: scores["response"][q]["ndcg@10"] - scores[k][q]["ndcg@10"]
                 for q in queries}
        comparisons[k] = paired(delta, groups, draws)
    return {
        "queries": len(queries), "means": means, "response_minus": comparisons,
        "changed_top": sum(runs[q]["response"][:1] != runs[q]["routed"][:1] for q in queries),
        "changed_with_permutation": sum(runs[q]["response"] != runs[q]["permuted"] for q in queries),
    }


def report(archive, draws=DRAWS):
    tables = {}
    for name, (digest, n, count) in DATA.items():
        rows = list(map(json.loads, archive.read(f"{name}.jsonl").splitlines()))
        labels, runs = rank_rows(rows, n)
        require(len(labels) == count, "query count")
        missing = sum(i < 0 for rel in labels.values() for i in rel)
        require(missing == (5 if name == "arguana" else 0), "missing documents")
        tables[name] = summarize(name, labels, runs, list(labels), draws)
        tables[name].update(sha256=digest, tfidf_routes=sum(bool(r[3][1]) for r in rows),
                            receipt_items=sum(len(r[-1]) for r in rows))
        if name == "arguana":
            for split, dev, size in (("development", True, 396), ("remaining", False, 1010)):
                subset = [q for q in labels if development(q) == dev]
                require(len(subset) == size, "topic split")
                tables[split] = summarize(name, labels, runs, subset, draws)
    macro = {k: round(statistics.mean(tables[name]["means"][k]["ndcg@10"]
                                      for name in DATA), 7) for k in ALL}
    return {"draws": draws, "tables": tables, "macro_ndcg@10": macro}


def reader_input(docs, queries, labels, hashed):
    pairs = {k: [v.get("title") or "", v["text"]] for k, v in docs.items()}
    ids = sorted(docs)
    if hashed:
        ids.sort(key=lambda k: hashlib.sha256(json.dumps(pairs[k], ensure_ascii=False).encode()).digest())
    payload = {"documents": [pairs[k] for k in ids], "queries": [queries[q]["text"] for q in labels]}
    return ids, json.dumps(payload).encode()


def records(name, docs, queries, labels, folder, reader):
    def predict(suffix, hashed=False):
        ids, payload = reader_input(docs, queries, labels, hashed)
        path = folder / f"{name}.{suffix}"
        if reader is not None:
            args = [reader.resolve()] + (["--live"] if suffix == "live" else [])
            with path.open("wb") as output:
                subprocess.run(args, input=payload, stdout=output, check=True)
        return ids, map(json.loads, path.read_bytes().splitlines())

    ids, raw = predict("main")
    reordered, other = predict("hash", True)
    _, receipts = predict("live")
    lookup = {k: i for i, k in enumerate(ids)}
    rows = []
    for q, before, after, live in zip(labels, raw, other, receipts, strict=True):
        main = decode(before, len(ids))
        perm = decode(after, len(ids))
        require(bool(before[1]) == bool(after[1]), "query route moved")
        restored = [lookup[reordered[i]] for i in perm["response"]]
        relevant = [[lookup.get(k, -1), grade] for k, grade in labels[q].items()]
        rows.append([q, relevant, lookup.get(q, -1), before,
                     None if restored == main["response"] else restored, live])
    return rows


def nist(program, path, name, docs, labels, rows):
    ids = sorted(docs)
    _, runs = rank_rows(rows, len(ids))
    for split, questions in [(name, list(labels))] + ([
            ("remaining", [q for q in labels if not development(q)]),
            ("development", [q for q in labels if development(q)])] if name == "arguana" else []):
        qrels = path / f"{split}.qrels"
        with qrels.open("w") as out:
            for q in questions:
                for d, grade in labels[q].items():
                    print(q, 0, d, grade, file=out)
        for method in ALL:
            run = path / f"{split}.{method}.trec"
            with run.open("w") as out:
                for q in questions:
                    for i, j in enumerate(runs[q][method], 1):
                        print(q, "Q0", ids[j], i, 101-i, method, file=out)
            stats = verify(program, qrels, run, ["-m", "num_q", "-m", "ndcg_cut.10", "-m", "recall.100"])
            rr = verify(program, qrels, run, ["-M", "10", "-m", "recip_rank"])
            require(stats["num_q"] == len(questions), "NIST query count")
            observed = [stats["ndcg_cut_10"], stats["recall_100"], rr["recip_rank"]]
            reference = [metrics([ids[j] for j in runs[q][method]], labels[q]) for q in questions]
            for m, value in zip(METRICS, observed, strict=True):
                require(abs(statistics.mean(x[m] for x in reference) - value) < 0.0000501,
                        f"NIST disagreement on {split}/{method}/{m}")
        print(split, len(questions), "queries verified with trec_eval", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for k in ("data", "out", "trec-eval"):
        parser.add_argument("--" + k, type=Path, required=True)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--reader", type=Path)
    source.add_argument("--replay", type=Path, help="directory with all three reader runs")
    args = parser.parse_args()
    args.out.mkdir()
    path = args.out / "response-search.zip"
    with ZipFile(path, "w") as archive:
        for name, (_, _, count) in DATA.items():
            docs, qs, labels = extract(args.data, name, "test", count)
            rows = records(name, docs, qs, labels, args.replay or args.out, args.reader)
            nist(args.trec_eval, args.out, name, docs, labels, rows)
            content = "".join(json.dumps(row, separators=(",", ":")) + "\n" for row in rows)
            archive.writestr(ZipInfo(f"{name}.jsonl", (2026, 12, 16, 0, 0, 0)),
                             content, compress_type=ZIP_DEFLATED, compresslevel=9)
    with ZipFile(path) as archive:
        result = report(archive)
    (args.out / "response-search.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
