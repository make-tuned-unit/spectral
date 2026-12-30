"""Small counterexamples for the Harmony replay scorer."""
import json
from pathlib import Path
import tempfile
import unittest

import compare_engine_balance as replay


class EngineBalance(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for folder in ("inputs", "scoring"):
            (self.root / folder).mkdir()

        def write(name, *rows):
            (self.root / name).write_text("".join(json.dumps(row) + "\n" for row in rows))

        write("inputs/history.jsonl", {"key": "a", "text": "one"}, {"key": "b", "text": "two"},
              {"key": "c", "text": "é" * 3000})
        write("inputs/partitions.jsonl", {"key": "q", "rows": 3})
        write("scoring/labels.jsonl", {"key": "q", "abstain": False,
                                       "references": [{"turns": ["a", "b"]}]})
        methods = {}
        for name in replay.METHODS:
            key = "b" if name in ("no_acr", "no_profile", "lexical") else "a"
            methods[name] = {"keys": [key], "active": [[True] * 4], "digest": "original"}
        self.row = dict(case="q", rows=3, methods=methods, warm_ns=[100] * 51,
                        first_ns=200, build_ns=300)

    def test_shared_credit_and_same_count_swaps(self):
        result = replay.score(self.root, [self.row])
        lexical = result["methods"]["lexical"]
        self.assertEqual((lexical["full_wins"], lexical["full_losses"]), (0, 0))
        self.assertEqual((lexical["only_full"], lexical["only_control"]), (1, 1))
        self.assertEqual(result["rescues_lost_by_switch"], {"acr+profile": 1})
        self.assertEqual(result["methods"]["full"]["complete"], 0)

    def test_charges_utf8_and_separator(self):
        self.row["methods"]["no_pairs"]["keys"] = ["c"]
        with self.assertRaisesRegex(ValueError, "byte limit"):
            replay.score(self.root, [self.row])

    def test_witness_changes_in_a_control_invalidate_a_timing_pair(self):
        path = self.root / "sample.jsonl"
        path.write_text(json.dumps(self.row) + "\n")
        self.row["methods"]["no_acr"]["digest"] = "different"
        with self.assertRaisesRegex(ValueError, "witnesses"):
            replay.measure(path, replay.identity([self.row]))


if __name__ == "__main__":
    unittest.main()
