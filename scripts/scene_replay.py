"""Check retrieval of annotated utterances. Only the scorer receives references."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import random
import re
import subprocess

from calendar_answers import require
import evidence_replay as replay
import reply_replay as replies

FILES = {
    "dev": "3a85d3fcb175589ffd050fb4bf431da77a6e12589c8ec03f1d54060ce33ec703",
    "tst": "a98f24d4b04ac9f8d9468088febf304bd90eada134537277c1a425e31c0372bc",
    "locomo": replay.LOCOMO, "qmsum": replay.QMSUM,
}
SCENES = {"dev": (136, 1182), "tst": (113, 1201)}
SEED, DRAWS = 213, 10000
BASE = {"ranks": "--replies", "live": "--check-replies", "control": "--reply-pools"}
NEW = {"snapshot": "--check-local-idf", "idf": "--local-idf-pools"}


def scenes(data):
    """Treat each scene as an isolated conversation. Keep repeated utterances."""
    samples = []
    seen = set()
    for scene in data["data"]:
        episode, _ = scene["title"].rsplit("_", 1)
        block, = scene["paragraphs"]
        turns = []
        for i, u in enumerate(block["utterances:"]):
            require(type(u["uid"]) is int and u["uid"] == i, "invalid scene position")
            turns.append({"dia_id": str(i), "speaker": " ".join(u["speakers"]), "text": u["utterance"]})
        questions = []
        for q in block["qas"]:
            ids = [a["utterance_id"] for a in q["answers"]]
            require(ids and all(type(i) is int and 0 <= i < len(turns) for i in ids),
                    "missing or invalid answer location")
            require(q["id"] not in seen, "duplicate question")
            seen.add(q["id"])
            questions.append({"question": q["question"], "evidence": sorted({str(i) for i in ids})})
        samples.append({"turns": turns, "qa": questions, "episode": episode})
    return samples


def load(path):
    raw = path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    require(digest in FILES.values(), "unknown corpus")
    name = next(k for k, v in FILES.items() if v == digest)
    if name not in SCENES:
        return name, replay.load(path)
    samples = scenes(json.loads(raw))
    require((len(samples), sum(len(s["qa"]) for s in samples)) == SCENES[name], "split changed")
    return name, samples


def run(binary, flag, requests):
    payload = "".join(json.dumps(r) + "\n" for r in requests)
    return subprocess.run([binary.resolve(), flag], text=True, input=payload, check=True,
                          stdout=subprocess.PIPE).stdout.encode()


def orders(name, samples, folder, binary):
    paths = {k: folder / f"{name}.{k}" for k in {**BASE, **NEW}}
    if binary:
        folder.mkdir(exist_ok=True, parents=True)
        require(all(not p.exists() for p in paths.values()), "use a fresh ranking directory")
    records = {}
    for k, flag in {**BASE, **NEW}.items():
        if binary:
            inputs = (replies.control_inputs(samples, records["ranks"]) if k in ("control", "idf")
                      else map(replay.payload, samples))
            paths[k].write_bytes(run(binary, flag, inputs))
        records[k] = list(map(json.loads, paths[k].read_bytes().splitlines()))
    return records


def check_selection(order, pool):
    require(isinstance(order, list) and len(order) == min(replies.LIMIT, len(pool))
            and all(type(i) is int and i in pool for i in order)
            and len(order) == len(set(order)), "invalid selection")


def grade(name, samples, ranks, live, control, snapshot, idf):
    previous = {}
    if name not in SCENES:
        previous = {row["id"]: row for row in replies.grade(name, samples, ranks, live, control)}
    baseline, local = iter(control), iter(idf)
    rows = []
    for ci, (sample, run_rows, original, tested) in enumerate(zip(
            samples, ranks, live, snapshot, strict=True)):
        ids, bounds, costs = [], [], {}
        for si, (_, turns) in enumerate(replay.sessions(sample)):
            for t in turns:
                ids.append(t["dia_id"])
                bounds.append(si)
                costs[ids[-1]] = len((t["speaker"] + ": " + t["text"].strip() + "\n").encode())
        sizes = [costs[i] for i in ids]
        require(len(costs) == len(ids), "duplicate positions")
        for qi, (q, r, old, new) in enumerate(zip(sample["qa"], run_rows, original, tested, strict=True)):
            key = f"{name}_{ci}_{qi}"
            replies.check_orders(r, old)
            if name in SCENES:
                gold = set(q["evidence"])
                controls = replay.score_question(r, ids, bounds, sizes, gold, [], key)
            bm_pool = replay.pack(replay.interleave(r["bm25"], bounds), sizes)[0]
            reconstructed, bm_old = next(baseline, None), next(baseline, None)
            chosen, bm_new = next(local, None), next(local, None)
            for order in (reconstructed, chosen, new):
                check_selection(order, r["dialogue"])
            for order in (bm_old, bm_new):
                check_selection(order, bm_pool)
            require(chosen == new and reconstructed == old, "live ranking or adjacency changed")
            if name in SCENES:
                arms = {k: replies.selected(v["selected"][:replies.LIMIT], gold, [], costs)
                        for k, v in controls.items()}
                for k, order in {**{k: r[k] for k in replies.PREFERENCES}, "bm25_replies": bm_old}.items():
                    arms[k] = replies.selected([ids[i] for i in order], gold, [], costs)
                row = {"id": key, "conversation": ci, "episode": sample["episode"],
                       "evidence": sorted(gold), "spans": 0, "arms": arms}
            elif key in previous:
                row = previous.pop(key)
                gold = set(row["evidence"])
            else:
                continue
            for label, order in (("local_idf", new), ("bm25_local_idf", bm_new)):
                row["arms"][label] = replies.selected([ids[i] for i in order], gold,
                                                      q.get("spans", []), costs)
            rows.append(row)
    require(not previous and not list(local) and not list(baseline), "extra questions or controls")
    return rows


def compare(rows, arm, k, target="local_idf"):
    """The annotated answers are alternatives. Score each question exactly once."""
    groups = {}
    outcomes = Counter()
    for r in rows:
        def hit(a):
            return bool(set(r["evidence"]).intersection(r["arms"][a]["selected"][:k]))
        delta = int(hit(target)) - int(hit(arm))
        outcomes[delta] += 1
        pair = groups.setdefault(r["episode"], [0, 0])
        pair[0] += delta
        pair[1] += 1
    rng = random.Random(SEED)
    episodes = list(groups.values())
    draws = []
    for _ in range(DRAWS):
        batch = rng.choices(episodes, k=len(episodes))
        draws.append(100 * sum(d for d, _ in batch) / sum(n for _, n in batch))
    draws.sort()
    return {"wins": outcomes[1], "losses": outcomes[-1], "ties": outcomes[0],
            "difference_pp": round(100 * (outcomes[1] - outcomes[-1]) / len(rows), 4),
            "episode_bootstrap_95_pp": [round(draws[i], 4) for i in (249, 9749)],
            "episodes": groups}


def report(name, rows):
    result = {"corpus_sha256": FILES[name], "rows_sha256": hashlib.sha256(replay.serialize(rows)).hexdigest(),
              "questions": len(rows), "conversations": len({r["conversation"] for r in rows}),
              "metrics": {a: replies.summary(rows, a) for a in rows[0]["arms"]}}
    if name in SCENES:
        result.update(seed=SEED, draws=DRAWS, episodes=len({r["episode"] for r in rows}))
        pairs = [("combined", "local_idf"), ("bm25", "local_idf"), ("bm25_replies", "local_idf"),
                 ("bm25_local_idf", "local_idf"), ("bm25", "bm25_local_idf")]
        result["comparisons"] = {f"{a}_to_{b}": {str(k): compare(rows, a, k, b) for k in (1, 6)}
                                 for a, b in pairs}
    else:
        result["combined_to_local_idf"] = replay.compare(rows, "combined", "local_idf")
    return result


def split_audit(splits, rows):
    """Post-run sensitivity check. Never remove questions from the primary result."""
    def questions(samples):
        return [re.sub("[^a-z0-9]+", " ", q["question"].lower()).strip()
                for s in samples for q in s["qa"]]

    def transcripts(samples):
        return {tuple((t["speaker"], t["text"]) for t in s["turns"]) for s in samples}

    dev, test = splits["dev"], splits["tst"]
    known = set(questions(dev))
    tested = questions(test)
    common = known.intersection(tested)
    repeated = [r["id"] for q, r in zip(tested, rows, strict=True) if q in common]
    distinct = [r for q, r in zip(tested, rows, strict=True) if q not in common]
    return {
        "shared_episodes": len({s["episode"] for s in dev} & {s["episode"] for s in test}),
        "shared_transcripts": len(transcripts(dev) & transcripts(test)),
        "shared_wordings": len(common), "excluded_for_sensitivity": repeated,
        "remaining": len(distinct),
        "first": {a: replies.summary(distinct, a)["first"] for a in ("bm25", "combined", "local_idf")},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", required=True, type=Path, nargs="+")
    parser.add_argument("--runs", required=True, type=Path)
    parser.add_argument("--binary", type=Path, help="generate fresh rankings")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--details", type=Path, help="new directory for per-question grades")
    args = parser.parse_args()
    paths = [p.resolve() for p in [*args.corpus, args.runs, args.binary, args.output, args.details] if p]
    inputs = [(args.runs / f"{name}.{k}").resolve() for name in FILES for k in {**BASE, **NEW}]
    require(len(paths) == len(set(paths)) and set(paths).isdisjoint(inputs), "path collision")
    if args.details:
        args.details.mkdir(parents=True, exist_ok=False)
    results, splits, test_rows = {}, {}, []
    for path in args.corpus:
        name, samples = load(path)
        require(name not in results, "repeated split")
        rows = grade(name, samples, **orders(name, samples, args.runs, args.binary))
        results[name] = report(name, rows)
        if name in SCENES:
            splits[name] = samples
        if name == "tst":
            test_rows = rows
        if args.details:
            (args.details / f"{name}.jsonl").write_bytes(replay.serialize(rows))
        for arm, m in results[name]["metrics"].items():
            print(name, arm, m["first"], m["supported"], m["mrr"], m["recall_pct"])
    if splits.keys() == SCENES.keys():
        results["sensitivity"] = split_audit(splits, test_rows)
    args.output.write_text(json.dumps(results, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
