#!/usr/bin/env python3
"""Check every ordered placement against the raw traces before scoring any method."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import itertools
import json
from pathlib import Path
from statistics import fmean

from prepare import read_lines, sha
from score import check, clusters, keyed, merge, paired, save_results, verify_files


class Reference:
    """Enumerate every three-element subset of each permitted five-state window."""

    def __init__(self, history):
        self.history = defaultdict(list)
        self.states = defaultdict(list)
        self.actions = {}
        self.eligible = {}
        self.paths = defaultdict(list)
        self.position = {}
        rows = iter(history)
        for state in rows:
            action = next(rows, None)
            check(action is not None, "incomplete history")
            ep = state["episode"]
            i = len(self.states[ep])
            check(state["step"] == 2 * i and action["step"] == 2 * i + 1, "non-contiguous trace")
            check(action["episode"] == ep and state["role"] == "observation"
                  and action["role"] == "action", "invalid state-action pair")
            check(state["key"] != action["key"] and all(
                row["key"] not in self.position and row["key"] not in self.actions for row in (state, action)
            ), "duplicate trace key")
            check(state["text"].startswith("Observation: ") and action["text"].startswith("Action: "),
                  "missing record type")
            self.history[ep].extend((state, action))
            self.position[state["key"]] = ep, i
            self.states[ep].append(state)
            self.actions[action["key"]] = action["text"]
            if i < 2:
                continue
            self.eligible[state["key"]] = action["text"]
            previous = self.states[ep][max(0, i - 4):i]
            for a, b in itertools.combinations(previous, 2):
                self.paths[a["text"], b["text"], state["text"]].append(
                    (a["key"], b["key"], state["key"], action["key"]))

    def continuation(self, paths, endings, proof, nested=False):
        """Exhaustively check the shared prefix and every possible earlier log check."""
        tails = []
        for end in endings:
            run, i = self.position[end]
            tails.append(self.history[run][2 * i + 1:])
        length = 0
        for records in zip(*tails):
            if len({r["text"] for r in records}) != 1:
                break
            length += 1
        # The shared text must be witnessed contiguously in one actual run.
        common = proof["common"]
        check(len(common) == length and (not length or any(
            [r["key"] for r in tail[:length]] == common for tail in tails
        )), "wrong shared continuation")
        alternatives = len({self.eligible[end] for end in endings})
        k, worst = self.audit(paths, endings, proof["check"], nested)
        return dict(common_records=length, alternatives=alternatives, prior_offset=k,
                    worst_remaining=worst)

    def proposal(self, paths, endings):
        """The one check these endings allow: smallest worst case, smallest group, nearest record."""
        alternatives = len({self.eligible[end] for end in endings})
        best, groups = None, None
        if alternatives > 1:
            depth = min(2 * (self.position[c][1] - self.position[a][1])
                        for a, _, c, _ in paths if c in endings)
            for k in range(1, depth + 1):
                choices = defaultdict(dict)
                for end in endings:
                    prior = self.prior(end, k)
                    choices[prior["text"]][end] = prior["key"]
                worst = max(len({self.eligible[end] for end in ids}) for ids in choices.values())
                rank = worst, max(map(len, choices.values())), k
                if worst < alternatives and (best is None or rank < best):
                    best, groups = rank, choices
        return alternatives, best, groups

    def audit(self, paths, endings, claim, nested):
        """Verify a proposed check and, when `nested`, the proposal after each of its answers."""
        alternatives, best, groups = self.proposal(paths, endings)
        if best is None:
            check(claim is None, "check without guaranteed information")
            return 0, alternatives
        worst, _, k = best
        check(claim is not None and claim["steps_back"] == k and claim["alternatives"] == alternatives
              and claim["worst_remaining"] == worst, "missed or suboptimal check")
        check(len(claim["choices"]) == len(groups), "wrong number of answers")
        for answer, (_, ids) in zip(claim["choices"], sorted(groups.items())):
            check(answer["witness"] in ids.values() and sorted(answer["kept"]) == sorted(ids)
                  and answer["remaining"] == len({self.eligible[end] for end in ids}),
                  "incorrect evidence after confirmation")
            if nested:
                self.audit(paths, set(ids), answer.get("then"), nested)
        return k, worst

    def revealed(self, label, paths):
        """Different next records left after the run's own earlier record is shown, per offset."""
        endings = {p[2] for p in paths}
        before = len({self.eligible[end] for end in endings})
        if label["rotated"] or before < 2:
            return None
        run, i = self.position[label["origin"]]
        depth = min(2 * (self.position[c][1] - self.position[a][1]) for a, _, c, _ in paths)
        left = {}
        for k in range(1, depth + 1):
            shown = self.history[run][2 * i - k]["text"]
            kept = [end for end in endings if self.prior(end, k)["text"] == shown]
            # The record comes from the actual run, so its own position can never be excluded.
            check(label["origin"] in kept, "check excluded the actual position")
            left[k] = len({self.eligible[end] for end in kept})
        return before, left

    def prior(self, end, k):
        run, i = self.position[end]
        return self.history[run][2 * i - k]

    def walk(self, label, claim):
        """Follow the engine's own proposals, answering each with the run's logged record.

        Returns the offsets read and the alternatives left after each. `audit` has already
        verified every proposal and every answer in this tree, so nothing is recomputed here.
        """
        steps = []
        while claim is not None:
            # The record at this offset in the actual run selects exactly one answer.
            k = claim["steps_back"]
            shown = self.prior(label["origin"], k)["text"]
            answers = [a for a in claim["choices"] if label["origin"] in a["kept"]]
            check(len(answers) == 1 and all(self.prior(end, k)["text"] == shown
                                            for end in answers[0]["kept"]),
                  "check excluded the actual position")
            steps.append((k, answers[0]["remaining"]))
            claim = answers[0].get("then")
        return steps

    def verify(self, query, label, proof, predictions, nested=False):
        ep, i = self.position[label["origin"]]
        a, b, c = label["steps"]
        check(ep == label["episode"] and c == i and 0 <= min(a, b) < max(a, b) < c
              and c - min(a, b) == 2 + label["skipped"] and label["rotated"] == (a > b),
              "bad query provenance")
        cues = tuple(self.states[ep][j]["text"] for j in (a, b, c))
        check(query["events"] == [["observation", text] for text in cues]
              and query["text"] == "\n".join(cues), "changed query")
        paths = self.paths.get(cues, [])
        check(sorted(paths) == sorted(tuple(p) for p in proof["paths"]), "wrong or missing path")
        endings = {p[2] for p in paths}
        if not label["rotated"]:
            check(label["origin"] in endings, "lost actual position")
        endpoint = list(endings) if len(endings) == 1 else []
        check(predictions["spectral_ending"] == predictions["ordered_scan"] == endpoint,
              "wrong uniqueness decision")
        check(predictions["spectral_path"] == (endpoint if len(paths) == 1 else []),
              "wrong path certainty")
        by_run = defaultdict(dict)
        for _, _, end, then in paths:
            run, pos = self.position[end]
            by_run[run][pos] = then
        votes = []
        for positions in by_run.values():
            if len({self.actions[k] for k in positions.values()}) == 1:
                votes.append(positions[min(positions)])
        check(sorted(votes) == sorted(proof["votes"]), "wrong vote or duplicate episode")
        check(proof["episodes"] == len(by_run) and proof["conflicts"] == len(by_run) - len(votes)
              and proof["unfinished"] == 0, "incorrect denominator")
        counts = Counter(self.actions[k] for k in votes)
        majority = [(k, n) for k, n in counts.items() if n >= 2 and 2 * n > len(by_run)]
        if majority:
            key, count = proof["majority"]
            check(key in votes and (self.actions[key], count) == majority[0], "incorrect majority")
        else:
            check(proof["majority"] is None, "unsupported majority")
        return endings, len(paths), self.continuation(paths, endings, proof, nested)


def measures(ids, ref, label, endings, path_count, continuation):
    check(len(ids) <= 1 and all(k in ref.eligible for k in ids), "invalid returned endpoint")
    origin = label["origin"]
    positive = not label["rotated"]
    # Swapped probes can coincide with real runs. They test the claimed
    # order only. They never have a designated source or next-action target.
    # These evidence counts describe the historical ambiguity shared by
    # all readers. No answers to the proposed checks enter any method.
    return dict(**continuation, positive=int(positive), skipped=label["skipped"], paths=path_count,
                endpoints=len(endings), answered=int(bool(ids)),
                compatible=int(bool(ids) and ids[0] in endings),
                primary=int(positive and ids == [origin]),
                following=int(positive and bool(ids) and ref.eligible[ids[0]] == ref.eligible[origin]))


def summarize(rows):
    live = [v for v in rows if v["positive"]]
    swapped = [v for v in rows if not v["positive"]]
    unsupported = [v for v in swapped if not v["endpoints"]]
    check(live and unsupported, "need both replay and unsupported probes")
    def tally(items):
        answered = sum(v["answered"] for v in items)
        correct = sum(v["primary"] for v in items)
        return {"n": len(items), "answered": answered, "correct": correct,
                "position_recall": correct / len(items) if items else None,
                "position_precision": correct / answered if answered else None,
                "next_record_recall": fmean(v["following"] for v in items) if items else None}

    return {"primary": tally([v for v in live if v["skipped"] > 0]),
            "all_forward": tally(live),
            "by_missing": {str(g): tally([v for v in live if v["skipped"] == g]) for g in range(3)},
            "swapped": {"n": len(swapped), "unseen": len(unsupported),
                        "accepted_unseen": sum(v["answered"] for v in unsupported),
                        "unsupported_position": sum(v["answered"] - v["compatible"] for v in swapped)}}


def second_observation(cases):
    """Outcome of one extra read per ambiguous placement. Only the logged record is revealed.

    Each case is (alternatives before, {offset: alternatives left}, offset the engine proposed,
    [(offset, alternatives left)] for the engine's own follow-up proposals, read until it proposes
    nothing). The fixed offsets and the per-placement best are controls chosen with the answers in view.
    """
    def tally(pick):
        reads = resolved = reduced = left = 0
        for before, after, proposed, _ in cases:
            k = pick(after, proposed)
            if k not in after:
                left += before
                continue
            reads += 1
            left += after[k]
            resolved += after[k] == 1
            reduced += after[k] < before
        return {"reads": reads, "resolved": resolved, "reduced": reduced,
                "mean_left": left / len(cases) if cases else None}

    fixed = {k: tally(lambda after, _, k=k: k)
             for k in range(1, 1 + max((max(after, default=0) for _, after, _, _ in cases), default=0))}
    ends = [steps[-1][1] if steps else before for before, _, _, steps in cases]
    repeated = {"reads": sum(len(steps) for _, _, _, steps in cases),
                "most_reads": max((len(steps) for _, _, _, steps in cases), default=0),
                "resolved": sum(n == 1 for n in ends),
                "reduced": sum(n < before for n, (before, _, _, _) in zip(ends, cases)),
                "mean_left": sum(ends) / len(cases) if cases else None}
    best = max(fixed, key=lambda k: (fixed[k]["resolved"], -fixed[k]["mean_left"], -k), default=None)
    return {"ambiguous": len(cases),
            # `revealed` and `walk` refuse to score a read that drops the actual position, so a
            # result exists only when none did. The second number is how many reads that covers:
            # every offset within reach of every placement, and every follow-up read.
            "incorrect_exclusions": 0,
            "exclusion_checks": sum(len(after) + len(steps[1:]) for _, after, _, steps in cases),
            "no_check": tally(lambda after, proposed: None),
            "proposed": tally(lambda after, proposed: proposed),
            "proposed_repeated": repeated,
            "most_recent": tally(lambda after, proposed: 1),
            "best_fixed": None if best is None else {"offset": best, **fixed[best]},
            "fixed": {str(k): v for k, v in fixed.items()},
            "best_per_placement": tally(lambda after, _: min(after, key=lambda k: (after[k], k), default=None))}


def report(data, predictions, resamples, seed, second=None):
    manifest, queries, gold = verify_files(data)
    check(manifest["dataset"] == "reentry", "expected a reentry corpus")
    ref = Reference(read_lines(data / "inputs" / "history.jsonl"))
    answers, _ = merge(predictions, gold.keys())
    proofs = {}
    for path in predictions:
        for row in read_lines(path):
            if "trace" in row:
                check(row["key"] not in proofs, "duplicate proof")
                proofs[row["key"]] = row["trace"]
    check(proofs.keys() == gold.keys(), "incomplete replay proofs")
    primary = "spectral_ending"
    values = defaultdict(list)
    keys = list(gold)
    cases = []
    dependencies = {}
    audit = Counter()
    for i, key in enumerate(keys):
        label, query = gold[key], queries[key]
        endpoints, paths, evidence = ref.verify(query, label, proofs[key], answers[key],
                                                nested=second is not None)
        if second is not None:
            shown = ref.revealed(label, [tuple(p) for p in proofs[key]["paths"]])
            if shown is not None:
                before, left = shown
                offset = evidence["prior_offset"] or None
                # The proposal promises a worst case. The actual record can only do as well or better.
                check(offset is None or left[offset] <= evidence["worst_remaining"], "check broke its bound")
                steps = ref.walk(label, proofs[key]["check"])
                # Each read is the engine's proposal. The first leaves what a single read leaves.
                check([(k, left[k]) for k, _ in steps[:1]] == steps[:1]
                      and [k for k, _ in steps[:1]] == [offset][:bool(offset)]
                      and all(a > b for (_, a), (_, b) in zip([(0, before)] + steps, steps)),
                      "follow-up checks disagree with the first")
                second["all_forward"].append((before, left, offset, steps))
                if label["skipped"] and not evidence["common_records"]:
                    second["skipped_conflicting"].append((before, left, offset, steps))
        audit["alignments"] += paths
        audit["endings"] += len(endpoints)
        audit["conflicts"] += proofs[key]["conflicts"]
        if not label["rotated"]:
            audit["forward"] += 1
            audit["ambiguous_endings"] += int(len(endpoints) > 1)
            audit["unique_end_multiple_paths"] += int(len(endpoints) == 1 and paths > 1)
            if label["skipped"]:
                cases.append(i)
                common = evidence["common_records"]
                audit["common_next"] += int(common > 0)
                audit["ambiguous_common_next"] += int(common > 0 and len(endpoints) > 1)
                audit["ambiguous_common_two"] += int(common > 1 and len(endpoints) > 1)
                audit["conflicting_next"] += int(not common)
                audit["check_reduces"] += int(evidence["prior_offset"] > 0)
                audit["check_resolves"] += int(not common and evidence["worst_remaining"] == 1)
                audit["no_guaranteed_gain"] += int(not common and not evidence["prior_offset"])
        # Join queries from the same task, and repeated probes across
        # tasks, before resampling. The full stored collection stays fixed.
        dependencies[key] = {"duplicate": tuple(text for _, text in query["events"]),
                             "references": [{"source": label["group"], "episode": label["episode"]}]}
        for method, ids in answers[key].items():
            values[method].append(measures(ids, ref, label, endpoints, paths, evidence))

    group = clusters("reentry", dependencies)
    # Some clusters might only have clean or swapped observations.
    names = {}
    subset = [names.setdefault(group[i], len(names)) for i in cases]
    scores = {m: [v[i]["primary"] for i in cases] for m, v in values.items()}
    summary = {
        "dataset": "reentry", "split": manifest["split"], "metric": "missing_state_position_recall",
        "primary": primary, "reference": "unordered", "cases": len(gold), "missing": len(cases),
        "episodes": len(ref.states), "observations": len(ref.position), "audit": dict(audit),
        "clusters": len(names), "largest_cluster": max(Counter(subset).values()),
        "bootstrap": {"draws": resamples, "seed": seed, "type": "paired tasks joined by identical probes"},
        "manifest_sha256": sha(data / "manifest.json"), "run_sha256": [sha(p) for p in predictions],
        "methods": {m: summarize(rows) for m, rows in values.items()},
        "paired_primary_minus_method": paired(primary, scores, subset, resamples, seed),
    }
    return summary, group, values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("predictions", type=Path, nargs="+")
    parser.add_argument("--resamples", type=int, default=10_000)
    parser.add_argument("--seed", type=int, default=51243)
    parser.add_argument("--second-observation", action="store_true",
                        help="also verify the proposal after every answer and write "
                             "second-observation.json; needs predictions made with the driver's "
                             "--follow-up-checks; summary.json and cases.csv.gz are unchanged")
    args = parser.parse_args()
    second = {"all_forward": [], "skipped_conflicting": []} if args.second_observation else None
    results, groups, values = report(args.data, args.predictions, args.resamples, args.seed, second)
    save_results(args.output, results, groups, values)
    if second is not None:
        extra = {name: second_observation(rows) for name, rows in second.items()}
        extra["manifest_sha256"], extra["run_sha256"] = results["manifest_sha256"], results["run_sha256"]
        tmp = args.output / "second-observation.json.pending"
        tmp.write_text(json.dumps(extra, allow_nan=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        tmp.replace(args.output / "second-observation.json")
        for name, info in extra.items():
            if isinstance(info, dict):
                print(f"second observation, {name}: {info['ambiguous']} ambiguous; proposed check resolved "
                      f"{info['proposed']['resolved']} in {info['proposed']['reads']} reads, repeated "
                      f"{info['proposed_repeated']['resolved']} in {info['proposed_repeated']['reads']}; most recent "
                      f"record {info['most_recent']['resolved']}; best fixed offset {info['best_fixed']}; "
                      f"incorrect exclusions {info['incorrect_exclusions']} in {info['exclusion_checks']} checked reads")
    print(json.dumps({k: v for k, v in results.items()
                      if k in {"split", "clusters", "largest_cluster", "missing", "cases", "audit"}}))
    for name, result in results["methods"].items():
        info = result["primary"]
        print(f"{name:20} {info['correct']:5d} / {info['n']} "
              f"position {info['position_recall']:.6f} following {info['next_record_recall']:.6f} "
              f"returned unseen {result['swapped']['accepted_unseen']}/{result['swapped']['unseen']}")


if __name__ == "__main__":
    main()
