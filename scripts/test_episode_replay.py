import hashlib
import json
import unittest
import zipfile
from pathlib import Path

import episode_replay as replay
import check_episode_followups as followups


def events(text, start=0):
    return [(step, f"{start + i:04}") for i, step in enumerate(text)]


class EpisodeTests(unittest.TestCase):
    def test_cutoff_ties_and_intersections(self):
        cases = [events("abc", 9), events("ab", 2), events("ab", 3), events("ab", 8),
                 [("a", "0001"), ("b", "0001")], events("abc", 7)]
        cutoff, history, test, excluded = replay.split(cases)
        self.assertEqual(cutoff, "0008")
        self.assertEqual(history, [events("ab", 2), events("ab", 3)])
        self.assertEqual(test, [events("ab", 8), events("abc", 9)])
        self.assertEqual(excluded, {"ambiguous_time": 1, "overlap": 1})
        self.assertEqual(list(replay.probes(test)), [(1, ("a", "b"), "c")])

    def test_no_labels_in_observations_and_no_deduplication_of_probes(self):
        seq = events("abcdefghijklmnopqr")
        rows = list(replay.probes([seq, seq]))
        self.assertEqual(len(rows), 32)
        self.assertEqual(rows[15], (0, tuple("bcdefghijklmnopq"), "r"))
        self.assertEqual(rows[-1], (1, tuple("bcdefghijklmnopq"), "r"))

    def test_each_episode_votes_once_or_stays_unresolved(self):
        windows = [("a", "b")]
        logs = [events(t) for t in ["abmabm", "abmabn", "abmab", "abn"]]
        catalog = replay.evidence(logs, windows)
        row = catalog[windows[0]]
        self.assertEqual(row.transitions, {"m": 4, "n": 2})
        self.assertEqual(row.summary(2), {
            "steps": 2, "episodes": 4, "majority": None,
            "branches": [["m", 1, "0:2"], ["n", 1, "3:2"]],
            "conflicts": 1, "unfinished": 1,
        })

    def test_audit_rejects_wrong_source_and_shorter_lookalike(self):
        window = tuple("abc")
        catalog = replay.evidence([events("abcx"), events("abcx"), events("zbcx")], [window])
        cue = catalog[("c",)].summary(1)
        full = catalog[window].summary(3)
        output = replay.audit([window], [{"cue": cue, "sequence": full}], catalog)
        self.assertEqual(output[window]["sequence_majority"], "x")
        with self.assertRaises(ValueError):
            replay.audit([window], [{"cue": cue, "sequence": catalog[("b","c")].summary(2)}], catalog)
        full["branches"][0][2] = "7:7"
        with self.assertRaises(ValueError):
            replay.audit([window], [{"cue": cue, "sequence": full}], catalog)

    def test_nonvoting_precedents_are_real_but_never_get_votes(self):
        histories = [events(t) for t in ("abxabyabzabz", "abtab", "abx", "abx")]
        w = tuple("ab")
        profile = replay.evidence(histories, [w])[w].summary(2)
        seen = followups.occurrences(histories, {w})[w]
        expected = [
            ["t", "UnresolvedOnly", 1, 0, "1:2"],
            ["x", "NoMajority", 3, 2, "2:2"],
            ["y", "UnresolvedOnly", 1, 0, "0:5"],
            ["z", "UnresolvedOnly", 1, 0, "0:8"],
        ]
        followups.verify(profile, seen, expected)
        with self.assertRaises(ValueError):
            followups.verify(profile, seen, expected[:-1])
        expected[3][2] = 2
        with self.assertRaises(ValueError):
            followups.verify(profile, seen, expected)

    def test_evidence_package_matches_both_reports(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        results = json.loads((docs / "episode-results.json").read_text())["logs"]
        checks = json.loads((docs / "episode-followups.json").read_text())
        with zipfile.ZipFile(docs / "assets/episode-evidence.zip") as archive:
            for name, expected in replay.LOGS.items():
                row, observed = results[name], checks[name]
                self.assertEqual(row["sha256"], expected)
                for suffix, digest in [("", row["evidence_sha256"]),
                                       ("-followups", observed["followups_sha256"])]:
                    raw = archive.read(name + suffix + ".jsonl")
                    self.assertEqual(hashlib.sha256(raw).hexdigest(), digest)
                    self.assertEqual(len(raw.splitlines()), row["distinct_windows"])
                majority = row["methods"]["sequence_majority"]
                self.assertEqual(sum(observed["all_probes"].values()), row["probes"])
                self.assertEqual(observed["all_probes"]["Majority"], majority["correct"])
                self.assertEqual(sum(observed["when_majority_differed"].values()),
                                 majority["answered"] - majority["correct"])

    def test_selective_comparison_uses_shared_denominator(self):
        rows = [(0, "a", "x"), (0, "b", "y"), (1, "c", "z")]
        outputs = {w: {"last_transition": "y", "cue_majority": None, "pooled_sequence": "x",
                       "sequence_majority": "x" if w == "a" else None} for _, w, _ in rows}
        results = replay.scores(rows, outputs)
        stats = results["methods"]["sequence_majority"]
        self.assertEqual(stats["accuracy_when_answered"], 1)
        self.assertEqual(stats["correct_per_probe"], 0.333333)
        diff = results["sequence_minus_baseline"]["last_transition"]
        self.assertEqual(diff["paired_95pct"], [1, 1])
        self.assertEqual(diff["both_answered"], 1)
        self.assertIsNone(results["sequence_minus_baseline"]["cue_majority"]["difference"])


if __name__ == "__main__":
    unittest.main()
