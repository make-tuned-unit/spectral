"""Validate the frozen PAWS runs without downloading the source sentences."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import order_inputs as requests
import order_consensus as consensus
import order_score as score

DOCS = Path(__file__).resolve().parents[1] / "docs"


class OrderChecks(unittest.TestCase):
    def test_cutoff_includes_exactly_32_but_never_part_of_a_tie(self):
        for sizes, expected in (([], (0, False)), ([3, 29, 1], (32, False)),
                                ([3, 30], (3, True)), ([33], (0, True)),
                                ([5, 7, 21], (12, False)), ([4, 6], (10, False))):
            self.assertEqual(consensus.boundary(sizes, 12), expected)
        row = [0.5, 0.5, 0.5, 3, True, [3, 30], [[0, 0, 0]] * 33]
        self.assertEqual(consensus.check(row), 3)
        for i, bad in ((2, None), (3, 12), (4, False), (5, [3, 29]), (6, [None] * 33)):
            corrupt = row.copy()
            corrupt[i] = bad
            with self.assertRaises(ValueError):
                consensus.check(corrupt)
        self.assertEqual(consensus.check([0.5, None, None, 0, True, [33], row[-1]]), 0)

    def test_consensus_replay_and_original_source_hashes(self):
        archive = DOCS / "assets/order-consensus.zip"
        self.assertEqual(hashlib.sha256(archive.read_bytes()).hexdigest(),
                         "8c8bf82ff5a8fdd14ac1f066663d477cf46b66ba1c123c2381c5ca86d3873351")
        page = (DOCS / "ORDER_CONSENSUS.md").read_text()
        with ZipFile(archive) as current, ZipFile(DOCS / "assets/order-review.zip") as first:
            for name, digest in [
                ("order.rs", "bbfcd73cf3297b5cb9bcc7462d744d3d3aabd5ad371c29336604996a1fc3bfa1"),
                ("order/fit.rs", "a3317dc61d4d89bdfd1e82123bd9c2ccbd472c4df4414d621e9e69d55082074d"),
            ]:
                self.assertEqual(hashlib.sha256(current.read("v1/" + name)).hexdigest(), digest)
            for split in ("dev", "test"):
                predictions = map(json.loads, current.read(f"{split}/consensus.jsonl").splitlines())
                report = consensus.evaluate(split, predictions, first)
                report["timings"] = {k: consensus.timing(current.read(f"{split}/{k}.ns"))
                                     for k in ("first", "reuse", "snapshot")}
                self.assertEqual(report, json.loads((DOCS / f"order-consensus-{split}.json").read_bytes()))
                for name, value in report["auc"].items():
                    self.assertIn(f"| {split} | `{name}` | {value:.4f} |", page)
                for name, values in report["timings"].items():
                    cells = [f"{values[mode][key]:.2f}" for mode in ("five", "consensus")
                             for key in ("median_us", "p95_us")]
                    cells.append(f"{values['median_paired_difference_us']:.2f}")
                    self.assertIn(f"| {split} | `{name}` | " + " | ".join(cells) + " |", page)

    def test_no_eval_labels_or_alignment_ids_are_sent(self):
        rows = [("alpha", "two", 1), ("beta", "one", 1), ("alpha", "one", 0)]
        other = [(a, b, 1 - y) for a, b, y in rows]
        for mode in ("pairs", "bank"):
            self.assertEqual(list(requests.requests(mode, rows)), list(requests.requests(mode, other)))
        bank, *probes = requests.requests("bank", rows)
        self.assertEqual(probes, ["two", "one", "one"])
        self.assertEqual(bank, next(requests.requests("bank", list(reversed(rows)))))
        self.assertCountEqual(bank, ["alpha", "alpha", "beta"])

    def test_groups_follow_either_side_and_transitive_matches(self):
        self.assertEqual(score.components([("a", "b", 1), ("c", "d", 0), ("e", "e", 1),
                                           ("d", "b", 1), ("q", "r", 0)]), [0, 0, 2, 0, 4])

    def test_auc_includes_half_ties_and_paired_uncertainty(self):
        labels = [1, 1, 0, 0]
        ranked = score.auc([0, 2, 0, 1], labels)
        self.assertEqual(ranked[0], .625)
        self.assertAlmostEqual(sum(ranked[1]), 0.)
        self.assertEqual(score.difference(ranked, ranked, [0, 1, 1, 2])["interval_95"], [0., 0.])
        self.assertEqual(score.auc([1] * 4, labels)[0], .5)
        with self.assertRaises(ValueError):
            score.auc([1, float("nan")], [0, 1])

    def test_bad_source_aggregation_fails_before_scoring(self):
        # A qualifying score must be included and an unqualified one excluded.
        trace = [0, 0, 0, .6, .5]
        row = [0, 0, 0, 1, [0] * 6, .9, [trace], [.5, .5, .4]]
        with self.assertRaisesRegex(ValueError, "independent reconstruction"):
            score.summarize([row])
        with self.assertRaisesRegex(ValueError, "without a tie"):
            score.live_audit([row], [[.9, .3, .4, False, True]])

    def test_archived_scores_models_and_both_tables(self):
        path = DOCS / "assets/order-review.zip"
        self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), "aaf2d5ce3c0e263070acebefb4fa7a5021cd38f5b22fc0b5840b17838d2ae775")
        page = (DOCS / "ORDER_REVIEW.md").read_text()
        with ZipFile(path) as z:
            for name, digest in requests.MODELS.items():
                data = z.read("models/" + name + ".model")
                self.assertEqual(hashlib.sha256(data).hexdigest(), digest)
                model = json.loads(data)
                self.assertEqual(set(model), {"version", "cues", "trees"})
                self.assertEqual((model["version"], model["cues"].lower()), (1, name))
                self.assertEqual(len(model["trees"]), 192)
                for tree in model["trees"]:
                    self.assertEqual(set(tree), {"leaves", "splits"})
                    self.assertEqual((len(tree["leaves"]), len(tree["splits"])), (8, 7))
                    self.assertTrue(all(type(x) is int for x in tree["leaves"]))
                    self.assertTrue(all(type(x) is int for t in tree["splits"] for x in t))
            for split in ("dev", "test"):
                rows = list(map(json.loads, z.read(f"{split}/grades.jsonl").splitlines()))
                self.assertEqual(len(rows), 8000)
                result = {"split": split, "models": requests.MODELS, "corpus": requests.FILES[split],
                          **score.summarize(rows)}
                if split == "test":
                    result["live"] = score.live_audit(rows, map(json.loads, z.read("test/live.jsonl").splitlines()))
                self.assertEqual(result, json.loads((DOCS / f"order-review-{split}.json").read_bytes()))
                for name in requests.MODELS:
                    m = result["pairs"][name]
                    self.assertIn(f"| {split} | {name} | {m['correct']:,} | {100*m['accuracy']:.2f}% | "
                                  f"{m['f1']:.4f} | {m['auc']:.4f} |", page)
                for name, m in result["bank"].items():
                    self.assertIn(f"| {split} | {name} | {m['auc']:.4f} |", page)
                # Separate rank-sum implementation with average ranks on ties.
                for arm, col in (("pairs", 4), ("bank", 7)):
                    items = sorted(((r[col][2] or 0), r[3]) for r in rows)
                    positives = sum(y for _, y in items)
                    total = start = 0
                    while start < len(items):
                        end = start + 1
                        while end < len(items) and items[start][0] == items[end][0]:
                            end += 1
                        total += (start + 1 + end) / 2 * sum(y for _, y in items[start:end])
                        start = end
                    rank_auc = (total - positives*(positives+1)/2) / (positives*(len(items)-positives))
                    self.assertAlmostEqual(rank_auc, result[arm]["landmarks"]["auc"], delta=.00000051)


if __name__ == "__main__":
    unittest.main()
