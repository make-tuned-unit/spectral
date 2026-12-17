"""Compare six-message orders on the frozen LoCoMo and QMSum evidence tasks."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from calendar_answers import require
import evidence_replay as replay

CONTROL_ROWS = {
    "locomo": "5c33c16d2f81a7e0fb2adb106274689fe6cbcb96cdd1dfce204f659f019f7c52",
    "qmsum": "f9b49f44650bde48ba3df9c2cb729895f18de35495441aec80cc62dda6051bdd",
}
PREFERENCES = ("speaker", "content", "combined")
LIMIT = 6


def pool(ranked, bounds, texts):
    """Independently reproduce Dialogue, keeping the first valid link per turn."""
    def candidates():
        for j in range(0, len(ranked), 2):
            for i in ranked[j:j + 2]:
                yield i, None
            via = ranked[j // 2]
            for i in (via - 1, via + 1):
                if 0 <= i < len(bounds) and bounds[i] == bounds[via]:
                    yield i, via

    remaining, used = replay.MAX_BYTES, set()
    for i, via in candidates():
        size = len(texts[i].encode()) + 1
        if size <= remaining and i not in used:
            remaining -= size
            used.add(i)
            yield i, texts[i], via
            if len(used) == replay.MAX_TURNS:
                break


def control_inputs(samples, ranks):
    for sample, run in zip(samples, ranks, strict=True):
        texts, bounds = [], []
        for i, session in enumerate(replay.payload(sample)["sessions"]):
            texts.extend(session["texts"])
            bounds.extend([i] * len(session["texts"]))
        for qa, row in zip(sample["qa"], run, strict=True):
            for arm in ("balanced", "bm25"):
                yield {"question": qa["question"], "turns": list(pool(row[arm], bounds, texts))}


def fit(order, costs, budget):
    """A stricter post-hoc comparison with no backfill beyond rank six."""
    result = []
    for k in order:
        if costs[k] <= budget:
            result.append(k)
            budget -= costs[k]
    return result


def check_orders(row, live):
    require(set(row) == {"bm25", "balanced", "dialogue", *PREFERENCES}, "unexpected orders")
    pool = row["dialogue"]
    require(all(type(i) is int for i in pool), "invalid pool index")
    for name in PREFERENCES:
        order = row[name]
        require(len(order) == len(set(order)) == min(LIMIT, len(pool))
                and all(type(i) is int and i in pool for i in order), "invalid reply positions")
    require(live == row["combined"] and all(type(i) is int for i in live),
            "delivery disagrees with combined order")


def selected(order, gold, spans, costs):
    require(len(order) <= LIMIT and len(set(order)) == len(order), "invalid selection")
    used = sum(costs[i] for i in order)
    require(used <= replay.MAX_BYTES, "byte limit exceeded")
    result = {"selected": order, "bytes": used, "found": len(gold.intersection(order))}
    if spans:
        result["spans_hit"] = sum(bool(set(span).intersection(order)) for span in spans)
    return result


def grade(name, samples, ranks, deliveries, paired):
    rows, controls = [], []
    extra = iter(paired)
    for ci, (sample, run, live) in enumerate(zip(samples, ranks, deliveries, strict=True)):
        ids, boundaries, costs = [], [], {}
        for s, (_, messages) in enumerate(replay.sessions(sample)):
            for message in messages:
                mid = message["dia_id"]
                ids.append(mid)
                boundaries.append(s)
                costs[mid] = len((message["speaker"] + ": " + message["text"].strip() + "\n").encode())
        require(len(ids) == len(costs), "duplicate message IDs")
        byte_costs = [costs[k] for k in ids]
        for qi, (qa, order, delivered) in enumerate(zip(sample["qa"], run, live, strict=True)):
            key = f"{name}_{ci}_{qi}"
            check_orders(order, delivered)
            gold = {str(k).strip() for k in qa.get("evidence", [])}
            spans = qa.get("spans", [])
            original = replay.score_question(order, ids, boundaries, byte_costs, gold, spans, key)
            require(next(extra, None) == delivered, "reconstructed adjacency differs")
            reranked = next(extra, None)
            bm_pool = original["bm25_window"]["selected"]
            require(isinstance(reranked, list) and len(set(reranked)) == len(reranked)
                    == min(LIMIT, len(bm_pool)) and all(type(i) is int and 0 <= i < len(ids)
                    and ids[i] in bm_pool for i in reranked), "invalid BM25 reply control")
            if qa["category"] not in replay.CATEGORIES or not gold or not gold.issubset(costs):
                continue
            header = {"id": key, "conversation": ci, "category": replay.CATEGORIES[qa["category"]],
                      "evidence": sorted(gold), "spans": len(spans)}
            controls.append({**header, "arms": original})
            picked = {k: v["selected"][:LIMIT] for k, v in original.items()}
            picked.update({k: [ids[i] for i in order[k]] for k in PREFERENCES})
            arms = {k: selected(v, gold, spans, costs) for k, v in picked.items()}
            arms["bm25_replies"] = selected([ids[i] for i in reranked], gold, spans, costs)
            capped = fit(picked["combined"], costs, arms["dialogue"]["bytes"])
            arms["capped"] = selected(capped, gold, spans, costs)
            rows.append({**header, "arms": arms})
    require(not list(extra), "extra reply controls")
    require(hashlib.sha256(replay.serialize(controls)).hexdigest() == CONTROL_ROWS[name],
            "previous evidence replay changed")
    return rows


def summary(rows, arm):
    first = []
    for row in rows:
        order = row["arms"][arm]["selected"]
        first.append(next((i for i, k in enumerate(order, 1) if k in row["evidence"]), 0))
    return {**replay.summary(rows, arm), "first": first.count(1),
            "supported": len(first) - first.count(0),
            "mrr": round(sum(1 / i for i in first if i) / len(first), 6)}


def report(rows):
    arms = list(rows[0]["arms"])
    groups = {"overall": rows}
    for category in sorted({r["category"] for r in rows} - {"specific"}):
        groups[category] = [r for r in rows if r["category"] == category]
    return {
        "rows_sha256": hashlib.sha256(replay.serialize(rows)).hexdigest(),
        "metrics": {name: {a: summary(group, a) for a in arms} for name, group in groups.items()},
        "to_combined": {a: replay.compare(rows, a, "combined") for a in arms if a != "combined"},
        "posthoc_dialogue_to_capped": replay.compare(rows, "dialogue", "capped"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("locomo", "qmsum", "runs", "output"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--binary", type=Path, help="generate fresh orders into a new directory")
    parser.add_argument("--details", type=Path)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(set(paths)) == len(paths), "use distinct paths")
    if args.binary:
        args.runs.mkdir(parents=True)
    results = {"limit": LIMIT, "bytes": replay.MAX_BYTES, "bootstrap_draws": 10000, "seed": 421,
               "primary": "locomo/dialogue_to_combined", "posthoc": ["bm25_replies", "capped"]}
    all_rows = {}
    for name, path in (("locomo", args.locomo), ("qmsum", args.qmsum)):
        samples = replay.load(path)
        require(("turns" in samples[0]) == (name == "qmsum"), "wrong dataset")
        payload = "".join(json.dumps(replay.payload(s)) + "\n" for s in samples)
        outputs = []
        for suffix, mode in (("ranks", "--replies"), ("live", "--check-replies")):
            target = args.runs / f"{name}.{suffix}"
            require(target.resolve() not in paths, "output path conflicts with replay")
            if args.binary:
                proc = subprocess.run([args.binary.resolve(), mode], input=payload, text=True,
                                      check=True, stdout=subprocess.PIPE)
                target.write_text(proc.stdout)
            outputs.append(list(map(json.loads, target.read_bytes().splitlines())))
        control = args.runs / f"{name}.control"
        require(control.resolve() not in paths, "control path conflicts with replay")
        if args.binary:
            run_controls(samples, outputs[0], args.binary, control)
        rows = grade(name, samples, *outputs, list(map(json.loads, control.read_bytes().splitlines())))
        all_rows[name] = rows
        results[name] = report(rows)
        print(name, len(rows), results[name]["to_combined"]["dialogue"])
    args.output.write_text(json.dumps(results, sort_keys=True, indent=2) + "\n")
    if args.details:
        args.details.write_text(json.dumps(all_rows, sort_keys=True) + "\n")


def run_controls(samples, ranks, binary, path):
    payload = "".join(json.dumps(p) + "\n" for p in control_inputs(samples, ranks))
    run = subprocess.run([binary.resolve(), "--reply-pools"], input=payload, text=True,
                         check=True, stdout=subprocess.PIPE)
    path.write_text(run.stdout)


if __name__ == "__main__":
    main()
