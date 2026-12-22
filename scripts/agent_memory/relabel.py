#!/usr/bin/env python3
"""Check structural re-entry against independent indexes of all eligible triples.

This is a synthetic metamorphic test on public observations. It measures
what survives a consistent renaming of integers, including across gaps.
It does not evaluate paraphrasing, task success, or human identities.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from functools import lru_cache
import json
from pathlib import Path
import re

from prepare import opaque, read_lines, sha
from reentry import Reference
from score import check, clusters, merge, save_results, verify_files


@lru_cache(maxsize=16384)
def words(line):
    # The public state strings contain plain integers. Reject an extension
    # of this grammar instead of silently disagreeing about numeric spans.
    result = tuple(w.rstrip(".,:").lower() for w in line.split())
    check(all(re.fullmatch(r"[a-z/]+|[0-9]+", w) for w in result), "unexpected state token")
    return result


def signature(lines, rule):
    """A lookup table can implement both comparisons without Spectral."""
    names = {}
    out = []
    for line in lines:
        if rule == "step":
            names.clear()
        row = []
        for token in words(line):
            if token.isdecimal():
                row.append(0 if rule == "shape" else names.setdefault(token, len(names)))
            else:
                row.append(token)
        out.append(tuple(row))
    return tuple(out)


def endpoint(paths):
    ids = {p[2] for p in paths}
    return list(ids) if len(ids) == 1 else []


def different(lines):
    """First repeated number across observations, independently of key names."""
    previous = set()
    for i, line in enumerate(lines):
        for token in words(line):
            if token in previous:
                return i, token
        previous.update(token for token in words(line) if token.isdecimal())
    return None


class Oracle:
    def __init__(self, history):
        self.ref = Reference(history)
        self.index = {rule: defaultdict(list) for rule in ("shape", "step", "window")}
        for lines, paths in self.ref.paths.items():
            for rule, idx in self.index.items():
                idx[signature(lines, rule)].extend(paths)

    def expected(self, lines, rule):
        return self.index[rule].get(signature(lines, rule), ())

    def validate_cues(self, query, label):
        ep, pos = self.ref.position[label["origin"]]
        i, j, k = label["steps"]
        gap = label["skipped"]
        check(0 <= i < j < k == pos and 0 <= gap == k - i - 2 <= 2 and
              not label["rotated"] and ep == label["episode"], "wrong source window")
        check(j == i + 1 + int(opaque("middle", label["origin"], gap), 16) % (gap + 1),
              "wrong gap placement")
        actual = [self.ref.states[ep][s]["text"] for s in (i, j, k)]
        lines = tuple(text for _, text in query["events"])
        check(query["events"] == [["observation", line] for line in lines] and
              query["text"] == "\n".join(lines) and len(lines) == 3, "invalid input")
        split = different(actual)
        changed = label["variant"] == "changed"
        check(label["variant"] == "consistent" or (changed and split), "invalid change")
        # Reconstruct names in order, including the reserved fresh label.
        names = {}
        for index, line in enumerate(actual):
            chunks = re.split(r"([0-9]+)", line)
            for s in range(1, len(chunks), 2):
                token = chunks[s]
                check(int(token) < 900_000, "replacement collides with an existing identifier")
                names.setdefault(token, str(900_001 + len(names)))
                chunks[s] = "900000" if changed and split == (index, token) else names[token]
            check("".join(chunks) == lines[index], "wrong relabeling")
        return lines, split is not None

    def verify(self, lines, answers, proofs):
        required = {"pattern_independent": "shape", "pattern_bound": "window"}
        check(proofs.keys() == required.keys(), "missing pattern comparison")
        for name, rule in required.items():
            paths = self.expected(lines, rule)
            check(sorted(paths) == sorted(map(tuple, proofs[name])), "wrong structural paths")
            check(answers[name] == endpoint(paths), "incorrect structural endpoint")
            check(answers[name + "_path"] == (endpoint(paths) if len(paths) == 1 else []),
                  "incorrect structural path certainty")
        # Independent controls see only the same input texts and history.
        # They have no access to the scoring target or to the variant label.
        shape = self.expected(lines, "shape")
        step = self.expected(lines, "step")
        window = self.expected(lines, "window")
        reverse = self.expected((lines[1], lines[0], lines[2]), "window")
        check(answers["ordered_scan"] == endpoint(self.ref.paths.get(lines, ())),
              "incorrect exact control")
        def shortest(paths):
            return [min((self.ref.position[p[2]][1] - self.ref.position[p[0]][1], p[2])
                        for p in paths)[1]] if paths else []
        controls = {"shape_lookup": endpoint(shape), "step_lookup": endpoint(step),
                    "canonical_lookup": endpoint(window), "unordered_canonical": endpoint([*window, *reverse]),
                    "closest_shape": shortest(shape), "closest_canonical": shortest(window)}
        check(not (controls.keys() & answers.keys()), "unexpected prediction name")
        answers.update(controls)
        return window


def summarize(rows):
    def metric(population):
        n = len(population)
        answered = sum(r["answered"] for r in population)
        found = sum(r["primary"] for r in population)
        return {"n": n, "found": found, "answered": answered,
                "wrong": answered - found, "position_recall": found / n if n else None,
                "position_precision": found / answered if answered else None}

    positive = [r for r in rows if not r["changed"]]
    changed = [r for r in rows if r["changed"]]
    unsupported = [r for r in changed if not r["endpoints"]]
    return {"primary": metric([r for r in positive if r["skipped"]]),
            "by_missing": {str(i): metric([r for r in positive if r["skipped"] == i]) for i in range(3)},
            "all_consistent": metric(positive),
            "changed": {"n": len(changed), "unsupported": len(unsupported),
                        "accepted_unsupported": sum(r["answered"] for r in unsupported),
                        "unsupported_placement": sum(r["answered"] - r["compatible"] for r in changed),
                        "accepted_supported": sum(r["compatible"] for r in changed)}}


def report(data, predictions):
    manifest, queries, labels = verify_files(data)
    check(manifest["dataset"] == "relabel", "wrong task")
    answers, support = merge(predictions, labels.keys())
    check(not support, "unexpected workflow proof")
    oracle = Oracle(read_lines(data / "inputs" / "history.jsonl"))
    proofs = {}
    for path in predictions:
        for p in read_lines(path):
            if "patterns" in p:
                check(p["key"] not in proofs, "duplicate structural proof")
                proofs[p["key"]] = p["patterns"]
    check(proofs.keys() == labels.keys(), "missing structural proof")
    required = {"pattern_independent", "pattern_bound", "ordered_scan", "bm25", "tfidf"}
    check(required <= next(iter(answers.values())).keys(), "missing reader or control")
    values = defaultdict(list)
    dependencies = {}
    audit = Counter()
    expected = set()
    seen = set()
    for key, label in labels.items():
        lines, split = oracle.validate_cues(queries[key], label)
        origin, gap = label["origin"], label["skipped"]
        paths = oracle.verify(lines, answers[key], proofs[key])
        ends = {p[2] for p in paths}
        variant = label["variant"]
        case = origin, gap, variant
        check(case not in seen, "duplicated source probe")
        seen.add(case)
        if variant == "consistent":
            check(origin in ends, "lost valid origin")
            if split:
                expected.add((origin, gap, "changed"))
            audit["unique_ending_multiple_paths"] += int(len(ends) == 1 and len(paths) > 1)
        else:
            audit["changed_other_placement"] += int(bool(ends))
            audit["changed_origin_still_fits"] += int(origin in ends)
        dependencies[key] = {"duplicate": lines, "references": [
            {"source": label["group"], "episode": label["episode"]}]}
        for method, ids in answers[key].items():
            check(len(ids) <= 1 and all(k in oracle.ref.eligible for k in ids), "invalid position")
            values[method].append({
                "changed": int(variant == "changed"), "skipped": gap, "paths": len(paths),
                "endpoints": len(ends), "answered": int(bool(ids)),
                "compatible": int(bool(ids) and ids[0] in ends),
                "primary": int(variant == "consistent" and ids == [origin]),
            })
    for end in oracle.ref.eligible:
        i = oracle.ref.position[end][1]
        expected.update((end, gap, "consistent") for gap in range(min(i-2, 2)+1))
    check(seen == expected, "incomplete or extra source probes")
    group = clusters("relabel", dependencies)
    # Full enumeration of a mechanical perturbation, not an independent
    # sample of policy decisions. Report raw counts without a population CI.
    results = {
        "dataset": "relabel", "split": manifest["split"], "cases": len(labels),
        "primary": "pattern_bound", "reference": "canonical_lookup",
        "metric": "consistent_renaming_missing_state_position_recall",
        "episodes": len(oracle.ref.states), "observations": len(oracle.ref.position),
        "clusters": len(set(group)), "largest_cluster": max(Counter(group).values()),
        "audit": dict(audit), "manifest_sha256": sha(data / "manifest.json"),
        "run_sha256": [sha(p) for p in predictions],
        "methods": {m: summarize(rows) for m, rows in values.items()},
    }
    return results, group, values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("predictions", type=Path, nargs="+")
    args = parser.parse_args()
    summary, groups, rows = report(args.data, args.predictions)
    save_results(args.output, summary, groups, rows)
    print(json.dumps({k: v for k, v in summary.items() if k not in {"methods", "run_sha256"}}))
    for name, v in sorted(summary["methods"].items()):
        m, changed = v["primary"], v["changed"]
        print(f'{name:<28} {m["found"]} / {m["n"]}, wrong {m["wrong"]}, '
              f'accepted unsupported {changed["accepted_unsupported"]} / {changed["unsupported"]}')


if __name__ == "__main__":
    main()
