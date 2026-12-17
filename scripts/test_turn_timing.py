"""Check the turn timing audit and independently rebuild its published tables."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

from beir_replay import DATA, DRAWS
from cue_cost import controls
from turn_timing import (INTERVAL, ORDERS, PASSES, SIZES, audit, check_worker, checkpointed, load,
                         summarize, verify)

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class TurnTimingTests(unittest.TestCase):
    def test_reader_order_is_balanced(self):
        for column in zip(*ORDERS):
            self.assertEqual(sorted(column), [7, 7, 9, 9, 11, 11])

    def test_checkpoint_attribution(self):
        self.assertFalse(checkpointed([600, 0], [730, 0]))
        self.assertTrue(checkpointed([900, 0], [1030, 1030]))
        # Starting the WAL over after an earlier checkpoint copies nothing.
        self.assertFalse(checkpointed([1030, 1030], [130, 0]))
        self.assertTrue(checkpointed([1030, 1030], [1040, 1040]))
        self.assertFalse(checkpointed([1030, 1030], [1030, 1030]))
        with self.assertRaises(ValueError):
            checkpointed([5, 6], [7, 0])

    def test_each_visit_needs_the_saved_ranking_order_stages_and_reuse(self):
        run = {"v2": [2, 0, 1], "joint": [2, 0, 3]}
        order = ORDERS[1] + ORDERS[1][::-1]
        visit = [[[[5, 1, 1, 2], 3 if m == 11 else 0] for m in order],
                 [[m, 10, run["v2" if m == 7 else "joint"]] for m in order],
                 [[[10, 0], [20, 0]] for _ in order]]
        samples = verify(1, visit, run, 3, 4)
        self.assertEqual([s["outside"] for s in samples], [1] * 6)
        with self.assertRaisesRegex(ValueError, "visit order"):
            verify(0, visit, run, 3, 4)
        for path, value, message in (((0, 2, 1), 9, "reuse"), ((0, 0, 0), [9, 1, 1, 2], "stage"),
                                     ((1, 3, 2), [0, 2, 3], "receipt"), ((1, 0, 1), 0, "elapsed")):
            changed = deepcopy(visit)
            a, b, c = path
            changed[a][b][c] = value
            with self.assertRaisesRegex(ValueError, message):
                verify(1, changed, run, 3, 4)

    def test_worker_report_is_bounded_by_delivered_members(self):
        samples = [{"members": 100}] * 11
        self.assertEqual(check_worker([INTERVAL, 1, 0, 0, 5], samples)["coalesced"], 1)
        for bad in ([INTERVAL, 3, 0, 0, 5], [INTERVAL, 0, 0, 0, 5], [INTERVAL, 1, 0, 1, 5], [1, 1, 0, 0, 5]):
            with self.assertRaises(ValueError):
                check_worker(bad, samples)

    def test_slow_writes_are_counted_once(self):
        base = {"evidence": 1, "recognition": 0, "receipt": 0, "ledger": 2, "outside": 0, "elapsed": 3}
        rows = [dict(base, checkpoint=False)] * 3 + [
            dict(base, ledger=60_000_000, elapsed=60_000_001, checkpoint=True)]
        table = summarize(rows)
        self.assertEqual((table["slow_ledger"], table["slow_with_checkpoint"]), (1, 1))
        self.assertEqual(table["slowest_five_percent"], {"ledger": 1})

    def test_saved_tables(self):
        report = json.loads((DOCS / "turn-timing.json").read_bytes())
        text = (DOCS / "TURN_TIMING.md").read_text()
        saved = ASSETS / "turn-timing.zip"
        self.assertEqual(hashlib.sha256(saved.read_bytes()).hexdigest(), report["sha256"])
        self.assertEqual(report["draws"], DRAWS)
        with ZipFile(saved) as archive:
            self.assertCountEqual(archive.namelist(), [n + "-test.jsonl" for n in SIZES])
            for name in SIZES:
                want = report["tables"][name]
                self.assertEqual(want["questions"], DATA[name][2])
                table = audit(name, load(archive, name), controls(ASSETS, name), want["changed_texts"], DRAWS)
                self.assertEqual(table, want)
                for p in PASSES:
                    row = table["passes"][p]
                    ledger = row["ms"]["ledger"]
                    self.assertIn(f"| {name} | {p} | {ledger['median']:.2f} | {ledger['p95']:.2f} | "
                                  f"{ledger['p99']:.2f} | {row['slow_ledger']} | "
                                  f"{row['slow_with_checkpoint']} |", text)
                for label, row in table["saved_ms"].items():
                    low, high = row["paired_95pct"]
                    self.assertIn(f"| {name} | {label} | {row['delta']:.3f} | {low:.3f} to {high:.3f} |", text)


if __name__ == "__main__":
    unittest.main()
