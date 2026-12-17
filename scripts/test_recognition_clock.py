"""Check the saved paired results without a model or any source transcripts."""
import json
import math
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path
import statistics
import unittest
from zipfile import ZipFile

import compare_session_recognition as paired
import recognition_clock as clock


class ReplayTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.docs = Path(__file__).resolve().parents[1] / "docs"
        with ZipFile(cls.docs / "assets/recognition-clock.zip") as archive:
            cls.raw = archive.read("clock-rows.jsonl")

    def test_every_digest_matches_the_separate_prior(self):
        expected = json.loads((self.docs / "recognition-clock.json").read_bytes())
        self.assertEqual(clock.summarize(self.raw), expected)
        for conversation in expected["conversations"]:
            self.assertEqual(conversation["records"], conversation["identical"])
            self.assertEqual(conversation["history_matches"], conversation["history_windows"])

    def test_detects_changed_confidence_even_when_verdict_agrees(self):
        rows = self.raw.splitlines()
        first = json.loads(rows[0])
        first["records"][0]["scoped"] = "0" * 64
        rows[0] = json.dumps(first).encode()
        result = clock.summarize(b"\n".join(rows))["combined"]
        self.assertEqual(result["identical"], result["records"] - 1)
        self.assertEqual(result["same_verdict"], result["records"])

    def test_rejects_truncation_and_bad_verdict(self):
        rows = self.raw.splitlines()
        with self.assertRaises(ValueError):
            clock.summarize(b"\n".join(rows[:-1]))
        first = json.loads(rows[0])
        first["records"][0]["same_verdict"] = False
        rows[0] = json.dumps(first).encode()
        with self.assertRaises(ValueError):
            clock.summarize(b"\n".join(rows))

    def test_lookup_timings_match_four_runs_and_the_guide(self):
        guide = (self.docs / "RECOGNITION_CLOCK.md").read_text()
        with ZipFile(self.docs / "assets/recognition-clock.zip") as archive:
            data = json.loads(archive.read("timing-data.json"), parse_float=Decimal)
            for row, size in enumerate((0, 1000, 25000)):
                runs = data[f"lookup {size}"]
                for arm in ("before", "after"):
                    self.assertEqual(len(runs[arm]), 4)
                    for i, pair in enumerate(runs[arm]):
                        log = archive.read(f"timings/{arm}-{i}.lookup").decode()
                        fields = log.splitlines()[row].split()
                        self.assertEqual(fields[:4], ["extra", str(size), "n", "200"])
                        self.assertEqual(pair, [Decimal(fields[5]), Decimal(fields[8])])
                values = []
                for field in (0, 1):
                    for arm in ("before", "after"):
                        mid = statistics.median(r[field] for r in runs[arm])
                        display = mid.quantize(Decimal("0.01"), rounding=ROUND_HALF_UP)
                        values.append(f"{display:,} µs")
                self.assertIn(f"| {size:,} | " + " | ".join(values) + " |", guide)

    def test_complete_turn_uses_the_same_four_paired_runs(self):
        guide = (self.docs / "RECOGNITION_CLOCK.md").read_text()
        with ZipFile(self.docs / "assets/recognition-clock.zip") as archive:
            data = json.loads(archive.read("timing-data.json"), parse_float=Decimal)
            for arm in ("before", "after"):
                for i in range(4):
                    log = archive.read(f"timings/{arm}-{i}.stages").decode()
                    found = set()
                    for line in log.splitlines():
                        if "   extra " not in line:
                            continue
                        stage, metrics = line.split("   extra ")
                        fields = metrics.split()
                        key = f"{stage} {fields[0]}"
                        self.assertEqual(fields[1:3], ["n", "100"])
                        self.assertEqual(data[key][arm][i], [Decimal(fields[4]), Decimal(fields[7])])
                        found.add(key)
                    self.assertEqual(len(found), 14)
        for key, label in (
                ("direct", "Direct document search"), ("observations", "With observations"),
                ("reviewed", "Observations and reviews"), ("reviewed + history", "Reviews and history"),
                ("reviewed + graph", "Reviews and graph"), ("reviewed + dialogue", "Reviews and dialogue"),
                ("combined", "All options")):
            values = data[f"{key} 2000"]
            old, new = (statistics.median(row[0] for row in values[a]) for a in ("before", "after"))
            self.assertIn(f"| {label} | {old:.4f} ms | {new:.4f} ms |", guide)

    def test_session_timings_match_all_paired_rounds(self):
        guide = (self.docs / "RECOGNITION_CLOCK.md").read_text()
        with ZipFile(self.docs / "assets/session-recognition.zip") as archive:
            for prefix, count, samples in [
                ("", 1024, 256), ("", 4096, 128),
                ("repeat-", 1024, 256), ("repeat-", 4096, 128),
            ]:
                saved = json.loads(archive.read(f"{prefix}{count}.json"))
                self.assertEqual((saved["records"], saved["samples"]), (count, samples))
                self.assertEqual(saved["versions"], ["before", "after"])
                self.assertEqual(saved["arms"], list(paired.ARMS))
                self.assertEqual(len(set(saved["sha256"])), 2)
                self.assertEqual(set(saved["batches"]), {"1", "3", "16"})
                for size, batch in saved["batches"].items():
                    rows = batch["rounds_ns"]
                    self.assertEqual(len(rows), samples)
                    for pair in rows:
                        self.assertEqual(len(pair), 2)
                        for values in pair:
                            self.assertEqual(len(values), 4)
                            self.assertTrue(all(type(v) is int and v > 0 for v in values))
                    self.assertEqual(paired.summarize(rows), batch["summary"])
                    repeated = []
                    for index, arm in enumerate(saved["arms"]):
                        values = []
                        for version in (0, 1):
                            times = sorted(r[version][index] for r in rows)
                            median = times[samples // 2] / 1000
                            tail = times[math.ceil(samples * 0.95) - 1] / 1000
                            values.append(f"{median:.1f} / {tail:.1f}")
                        wins = sum(r[1][index] < r[0][index] for r in rows)
                        if prefix:
                            repeated.append(" → ".join(v.split(" / ")[0] for v in values))
                            continue
                        self.assertIn(
                            f"| {count} | {size} | {arm} | {values[0]} | {values[1]} | {wins}/{samples} |",
                            guide,
                        )
                    if prefix:
                        self.assertIn(f"| {count} | {size} | " + " | ".join(repeated) + " |", guide)


if __name__ == "__main__":
    unittest.main()
