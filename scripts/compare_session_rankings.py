#!/usr/bin/env python3
"""Compare conversation ranking with another engine's published rankings.

Both sides are scored here, by the same code, on the questions they share.
Nothing from the other project is executed. Development data only. Run with -I.
"""
import argparse
import importlib.util
import json
import math
import pathlib
import random
import subprocess

spec = importlib.util.spec_from_file_location(
    "conversation_search", pathlib.Path(__file__).with_name("conversation_search.py"))
cs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cs)
METRICS = ["any@1", "any@5", "all@5", "nDCG@10"]


def locomo(path):
    """Every category with an evidence label. Sessions keep their own number."""
    for s in json.loads(path.read_text()):
        c = s["conversation"]
        keys = cs.numbered_sessions(c)
        texts = [[t["speaker"] + ": " + t["text"].strip() for t in c[k]
                  if (t.get("text") or "").strip()] for k in keys]
        questions = []
        for q in s["qa"]:
            ids = cs.re.findall(r"D(\d+):\d+", " ".join(map(str, q.get("evidence") or [])))
            relevant = {f"session_{int(i)}" for i in ids} & set(keys)
            if relevant:
                questions.append(((s["sample_id"], q["question"]), q["question"], relevant))
        yield s["sample_id"], keys, texts, questions


def longmemeval(path):
    """Abstention questions have no session to find."""
    for q in json.loads(path.read_text()):
        if not q["question_id"].endswith("_abs"):
            texts = [[t["content"] for t in s if t["content"].strip()]
                     for s in q["haystack_sessions"]]
            yield (q["question_id"], q["haystack_session_ids"], texts,
                   [(q["question_id"], q["question"], set(q["answer_session_ids"]))])


def published(dataset, path):
    if dataset == "locomo":
        rows = json.loads(path.read_text())
        return {(r["sample_id"], r["question"]): r["retrieved_ids"] for r in rows}
    rows = map(json.loads, path.read_text().splitlines())
    return {r["question_id"]: [x["corpus_id"] for x in r["retrieval_results"]["ranked_items"]]
            for r in rows}


def quality(ranked, relevant):
    ranked = list(dict.fromkeys(ranked))
    gain = sum(1 / math.log2(i + 2) for i, s in enumerate(ranked[:10]) if s in relevant)
    ideal = sum(1 / math.log2(i + 2) for i in range(min(10, len(relevant))))
    return [float(bool(relevant & set(ranked[:1]))), float(bool(relevant & set(ranked[:5]))),
            float(relevant <= set(ranked[:5])), gain / ideal]


def engine(histories, binary):
    """One history at a time, so a long run needs little memory."""
    lines = (json.dumps({"sessions": [{"start": f"{2000 + i // 336}-{1 + i % 336 // 28:02}"
                                                f"-{1 + i % 28:02}T00:00:00Z", "texts": t}
                                      for i, t in enumerate(texts)],
                         "questions": [q for _, q, _ in questions], "budgets": [[1, 1]]}) + "\n"
             for _, _, texts, questions in histories)
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True) as reader:
        for (_, names, _, questions), line in zip(histories, lines):
            reader.stdin.write(line)
            reader.stdin.flush()
            for (key, _, relevant), a in zip(questions, json.loads(reader.stdout.readline())["answers"]):
                yield key, [names[i] for i in a["conversations"]], relevant


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dataset", choices=["locomo", "longmemeval"])
    parser.add_argument("path", type=pathlib.Path)
    parser.add_argument("published", type=pathlib.Path)
    parser.add_argument("--binary", type=pathlib.Path, required=True)
    parser.add_argument("--rankings", type=pathlib.Path, help="reuse or save engine rankings")
    args = parser.parse_args()
    if args.rankings and args.rankings.exists():
        ours = [(tuple(k) if isinstance(k, list) else k, r, set(g))
                for k, r, g in json.loads(args.rankings.read_text())]
    else:
        histories = [h for h in globals()[args.dataset](args.path) if h[3]]
        ours = list(engine(histories, args.binary.resolve()))
        if args.rankings:
            args.rankings.write_text(json.dumps([(k, r[:10], sorted(g)) for k, r, g in ours]))
    theirs = published(args.dataset, args.published)
    pairs = [(k[0] if isinstance(k, tuple) else k, quality(theirs[k], g), quality(r, g))
             for k, r, g in ours if k in theirs]
    clusters = {}
    for name, a, b in pairs:
        clusters.setdefault(name, []).append([y - x for x, y in zip(a, b)])
    print(len(pairs), "shared questions in", len(clusters), "histories")
    rng, groups = random.Random(421), list(clusters.values())
    for m, metric in enumerate(METRICS):
        totals = [(sum(r[m] for r in g), len(g)) for g in groups]
        rate = lambda v: sum(a for a, _ in v) / sum(b for _, b in v)
        means = sorted(rate(rng.choices(totals, k=len(totals))) for _ in range(10000))
        a, b = (sum(p[i][m] for p in pairs) / len(pairs) for i in (1, 2))
        print(f"{metric:8} published {a:.4f}  Spectral {b:.4f}  "
              f"{b - a:+.4f} [{means[250]:+.4f}, {means[9749]:+.4f}]")


if __name__ == "__main__":
    main()
