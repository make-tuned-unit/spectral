"""Check paired cue timings, exact source reuse, promotions and every delivered rank."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from association_run import SIZES
from association_score import ranking
from beir_replay import DATA, DRAWS, extract, paired, require
from reviewed_cues import audit
from title_timing import percentiles

METHODS = {5: "direct", 6: "recurring", 10: "indexed_recurring",
           7: "v2", 9: "joint", 11: "indexed_joint"}
READERS = ("recurring", "joint")


def changed_texts(data, name):
    """Account for outer whitespace removed by ingest on these pinned inputs."""
    docs, _, _ = extract(data, name, "test", DATA[name][2])
    texts = [(docs[d].get("title") or "", docs[d]["text"]) for d in sorted(docs)]
    pairs = set(texts)
    misses = []
    for i, (title, body) in enumerate(texts):
        original = title + "\n" + body
        clean = original.strip()
        require(not clean.startswith("[Memory context]"), "unexpected context prefix")
        stored = clean if len(clean.encode()) >= 20 else original
        first, separator, rest = stored.partition("\n")
        pair = (first, rest) if separator else ("", stored)
        if pair not in pairs:
            misses.append(i)
    return misses


def controls(assets, name):
    key = name + "-test"

    def read(stem):
        archive = assets / (stem + ".zip")
        digest = json.loads((assets.parent / (stem + ".json")).read_bytes())["sha256"]
        require(hashlib.sha256(archive.read_bytes()).hexdigest() == digest, "control archive changed")
        with ZipFile(archive) as saved:
            return list(map(json.loads, saved.open(key + ".jsonl")))

    joint = read("reviewed-cues")
    labels, runs, *_ = audit(joint, assets, key)
    # The old second read fetched the complete related list, even for
    # secondary hits that overlapped the first list or failed eligibility.
    work = {}
    for (q, raw, _), (qid, (long, direct, arms), _) in zip(joint, read("recurring-cues"), strict=True):
        require(q == qid and (raw is None) == long, "control route changed")
        base = runs[q]["v2"]
        work[q] = {
            "long": long,
            "recurring": (0, 0) if long else (len(direct), len(arms[-1][1])),
            "joint": (0, 0) if long or raw[0] else (len(base), len(raw[3])),
        }
    return labels, runs, work


def visit_order(i):
    return [tuple(METHODS)[(i + j) % 6] for j in (0, 1, 5, 2, 4, 3)]


def verify_visit(i, live, run, reads, size, misses):
    reviews, cues, usage, deliveries = live
    require(all(type(v) is int and v > 0 for v in (reviews, cues)), "invalid preparation")
    require([d[0] for d in deliveries] == visit_order(i), "unbalanced visits")
    samples = {}
    for (indexed, promoted), (number, elapsed, ids) in zip(usage, deliveries, strict=True):
        require(type(number) is int and type(elapsed) is int and elapsed > 0, "invalid sample")
        method = METHODS[number]
        policy = method.removeprefix("indexed_")
        require(ranking(ids, size) == run[policy], "delivery changed")
        old = run["direct" if policy == "recurring" else "v2"]
        depth = reads[policy][0] if policy != method else 0
        expected = depth - len(misses.intersection(old[:depth]))
        require(type(indexed) is int and indexed == expected, "wrong cue reuse")
        extra = len(set(ids).difference(old)) if policy in READERS else 0
        require(type(promoted) is int and promoted == extra, "wrong promotion count")
        samples[method] = elapsed
    return (reviews, cues), samples


def verify_before(i, old, run, size):
    require([d[0] for d in old] == ([6, 5] if i % 2 else [5, 6]), "baseline visit order")
    samples = {}
    for number, elapsed, ids in old:
        require(type(number) is int and type(elapsed) is int and elapsed > 0, "invalid baseline")
        method = METHODS[number]
        require(ranking(ids, size) == run[method], "baseline delivery changed")
        samples[method] = elapsed
    return samples


def extraction(i, probe, direct, size):
    ids, visits = probe
    require(ranking(ids, size) == direct, "extraction prefix changed")
    samples = {"fresh": [], "indexed": []}
    for (cached, elapsed, count), j in zip(visits, (0, 1, 1, 0, 1, 0, 0, 1), strict=True):
        require(cached is bool((i+j) % 2), "extraction order")
        require(type(elapsed) is int and elapsed > 0, "extraction time")
        require(type(count) is int and count == (len(ids) if cached else 0), "extraction reuse")
        samples["indexed" if cached else "fresh"].append(elapsed)
    return {method: statistics.median(values) for method, values in samples.items()}


def summarize(rows, name, reference, draws, changed):
    labels, runs, work = reference
    size = DATA[name][1]
    misses = set(ranking(changed, size))
    timings, earlier, builds, keys = {}, {}, set(), {}
    for i, ((q, old, live, probe), qid) in enumerate(zip(rows, runs, strict=True)):
        require(q == qid, "question order changed")
        earlier[q] = verify_before(i, old, runs[q], size)
        build, timings[q] = verify_visit(i, live, runs[q], work[q], size, misses)
        if probe is not None:
            keys[q] = extraction(i, probe, runs[q]["direct"], size)
        require((probe is None) == work[q]["long"], "wrong extraction route")
        builds.add(build)
    require(len(builds) == 1, "inconsistent preparation time")
    reviews, cues = builds.pop()

    def times(data, methods, queries):
        return percentiles({m: [data[q][m] for q in queries] for m in methods})

    def compare(method):
        fast = "indexed_" + method
        active = [q for q, visits in work.items() if visits[method][0]]
        delta = {q: t[method] - t[fast] for q, t in timings.items()}
        total = sum(delta.values())
        def sample(q):
            return {"query": q, "texts": work[q][method][0],
                    "plain_ms": round(timings[q][method] / 1e6, 4),
                    "indexed_ms": round(timings[q][fast] / 1e6, 4)}

        promoted = sum(len(set(r[method]).difference(r["direct" if method == "recurring" else "v2"]))
                       for r in runs.values())
        base = "direct" if method == "recurring" else "v2"
        return {
            "queries_with_text": len(active),
            "fallbacks": sum(len(misses.intersection(runs[q][base])) for q in active),
            "texts": sum(w[method][0] for w in work.values()),
            "secondary_before": sum(w[method][1] for w in work.values()),
            "secondary_after": promoted,
            "with_text": times(timings, (method, fast), active),
            "median_saved_ms": round(statistics.median(delta.values()) / 1e6, 4),
            "with_text_median_saved_ms": round(statistics.median(delta[q] for q in active) / 1e6, 4),
            "largest_slowdowns": [sample(q) for q in sorted(delta, key=delta.get)[:3] if delta[q] < 0],
            "largest_savings": [sample(q) for q in sorted(delta, key=delta.get, reverse=True)[:3]
                                if delta[q] > 0],
            "saved_ms": paired({q: n / 1e6 for q, n in delta.items()}, labels, draws),
            "with_text_saved_ms": paired({q: delta[q] / 1e6 for q in active}, labels, draws),
            "net_ms": round((total - cues) / 1e6, 4),
            "break_even_queries": math.ceil(cues * len(rows) / total) if total > 0 else None,
        }

    return {
        "questions": len(rows), "deliveries": 6 * len(rows),
        "members": sum(len(ids) for _, _, live, _ in rows for _, _, ids in live[-1]),
        "earlier_members": sum(len(ids) for _, old, *_ in rows for _, _, ids in old),
        "changed_texts": changed,
        "extraction": {"queries": len(keys), "times": times(keys, ("fresh", "indexed"), keys),
                       "saved_ms": paired({q: (s["fresh"] - s["indexed"]) / 1e6
                                           for q, s in keys.items()}, labels, draws)},
        "build_ms": {"reviews": round(reviews / 1e6, 4), "cues": round(cues / 1e6, 4)},
        "earlier": times(earlier, ("direct", "recurring"), earlier),
        "times": times(timings, METHODS.values(), timings),
        "readers": {m: compare(m) for m in READERS},
    }


def compare_passes(rows, name, reference, draws, changed):
    initial = [(q, baseline, first, probe) for q, baseline, first, probe, _, _ in rows]
    latest = [(q, baseline, live, probe) for q, baseline, _, _, live, probe in rows]
    table = summarize(latest, name, reference, draws, changed)
    prior = summarize(initial, name, reference, draws, changed)
    require(prior["members"] == table["members"], "membership changed")
    table["initial"] = prior
    return table


def measurements(folder, key):
    live = (folder / key / "cue-cost.jsonl").read_bytes().splitlines()
    probes = (folder / key / "keys.jsonl").read_bytes().splitlines()
    return zip(map(json.loads, live), map(json.loads, probes), strict=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("assets", "runs", "out", "data"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--before", type=Path, help="default uses the archived earlier reader")
    parser.add_argument("--initial", type=Path, help="default uses the archived first index")
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    target = args.out / "cue-cost.zip"
    reference = args.assets / "cue-cost.zip"
    require(target.resolve() != reference.resolve(), "use a separate report directory")
    results = {}
    with ZipFile(target, "w") as output:
        for name in SIZES:
            key = name + "-test"
            control = controls(args.assets, name)
            if args.before is None or args.initial is None:
                with ZipFile(reference) as saved:
                    stored = list(map(json.loads, saved.open(key + ".jsonl")))
                    require([row[0] for row in stored] == list(control[0]), "baseline query order")
            if args.before is None:
                old = [row[1] for row in stored]
            else:
                earlier = (args.before / key / "live.jsonl").read_bytes().splitlines()
                old = map(json.loads, earlier)
            initial = ([row[2:4] for row in stored] if args.initial is None
                       else measurements(args.initial, key))
            rows = [(q, before, *first, *current) for q, before, first, current in zip(
                control[0], old, initial, measurements(args.runs, key), strict=True)]
            results[name] = compare_passes(rows, name, control, DRAWS, changed_texts(args.data, name))
            entry = ZipInfo(key + ".jsonl", (2026, 12, 16, 0, 0, 0))
            payload = "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
            output.writestr(entry, payload, compress_type=ZIP_DEFLATED, compresslevel=9)
            print(name, results[name]["times"], flush=True)
    report = {"draws": DRAWS, "tables": results, "sha256": hashlib.sha256(target.read_bytes()).hexdigest()}
    (args.out / "cue-cost.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    main()
