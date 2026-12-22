"""Unit tests for the development-only stage-by-stage loss diagnostic."""

import json
from pathlib import Path
import tempfile
import unittest

import diagnose
import prepare as prep


def make_dataset(root: Path, split: str = "dev"):
    inputs = root / "inputs"
    scoring = root / "scoring"
    inputs.mkdir(parents=True)
    scoring.mkdir(parents=True)
    history = [
        {"key": "u0", "episode": "e1", "step": 0, "role": "user", "text": "User: check forecast"},
        {"key": "a0", "episode": "e1", "step": 1, "role": "assistant", "text": "Assistant: coordinates?"},
        {"key": "u1", "episode": "e1", "step": 2, "role": "user", "text": "User: 42.3, -71.0"},
        {"key": "u_dup", "episode": "e2", "step": 0, "role": "user", "text": "User: duplicate body"},
        {"key": "u_dup2", "episode": "e3", "step": 0, "role": "user", "text": "User: duplicate body"},
        {"key": "u_big", "episode": "e4", "step": 0, "role": "user", "text": "User: " + "x" * 6005},
        {"key": "a_only", "episode": "e5", "step": 0, "role": "assistant", "text": "Assistant: only asst"},
        {"key": "u_rank", "episode": "e6", "step": 0, "role": "user", "text": "User: nominated low"},
        {"key": "u_fus", "episode": "e7", "step": 0, "role": "user", "text": "User: lost in fusion"},
        {"key": "u_pack", "episode": "e8", "step": 0, "role": "user", "text": "User: lost in packing"},
        {"key": "u_cut", "episode": "e9", "step": 0, "role": "user", "text": "User: pool cutoff"},
        *[
            {"key": f"u_fill_{i}", "episode": f"ef_{i}", "step": 0, "role": "user", "text": f"User: filler {i}"}
            for i in range(6)
        ],
    ]
    queries = [{"key": "q1", "text": "forecast"}]
    labels = [
        {
            "key": "q1",
            "duplicate": "d1",
            "references": [
                {"source": "s0", "episode": None, "turns": [], "verbatim": []},
                {"source": "s1", "episode": "e5", "turns": ["a_only"], "verbatim": ["a_only"]},
                {"source": "s2", "episode": "e4", "turns": ["u_big"], "verbatim": ["u_big"]},
                {"source": "s3", "episode": "e1", "turns": ["u1"], "verbatim": ["u1"]},
                {"source": "s4", "episode": "e3", "turns": ["u_dup2"], "verbatim": ["u_dup2"]},
                {"source": "s5", "episode": "e9", "turns": ["u_cut"], "verbatim": ["u_cut"]},
                {"source": "s6", "episode": "e7", "turns": ["u_fus"], "verbatim": ["u_fus"]},
                {"source": "s7", "episode": "e8", "turns": ["u_pack"], "verbatim": ["u_pack"]},
                {"source": "s8", "episode": "e6", "turns": ["u_rank"], "verbatim": ["u_rank"]},
            ],
        }
    ]
    files = [
        prep.save(inputs / "history.jsonl", history),
        prep.save(inputs / "queries.jsonl", queries),
    ]
    score_meta = prep.save(scoring / "labels.jsonl", labels)
    manifest = {"dataset": "operations", "split": split, "inputs": files, "scoring": score_meta}
    (root / "manifest.json").write_text(prep.pack(manifest) + "\n", encoding="utf-8")


class DiagnoseTests(unittest.TestCase):
    def test_refuses_reserved_test_split(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            make_dataset(root, split="test")
            trace = root / "trace.jsonl"
            trace.write_text(json.dumps({"key": "q1", "methods": {"m": {}}, "deep": {}}) + "\n")
            with self.assertRaises(ValueError):
                diagnose.diagnose(root, trace)

    def test_classifies_every_first_loss_stage_and_clarification_parent(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            make_dataset(root, split="dev")
            filler = [f"u_fill_{i}" for i in range(6)]
            fusion = [
                {"key": "u0", "fused": 5.0},
                {"key": "u_pack", "fused": 4.9},
                {"key": "u_dup", "fused": 4.8},
                *[{"key": k, "fused": 4.0 - 0.1 * i} for i, k in enumerate(filler)],
                {"key": "u_fus", "fused": 2.0},
                {"key": "u_rank", "fused": 1.0},
            ]
            trace_row = {
                "key": "q1",
                "deep": {"exchange_detail_minilm": ["u0", "u_cut"], "direct_minilm": []},
                "methods": {
                    "harmony_details_minilm_user_distinct": {
                        "direct": [["u0", 1.0, 1.0, 0.0], ["u_dup", 0.9, 0.9, 0.0]],
                        "exchange": [
                            ["u0", 2.0, 1.0],
                            ["u_fus", 1.9, 1.0],
                            *[[k, 1.5, 1.0] for k in filler],
                            ["u_rank", 0.5, 1.0],
                        ],
                        "constellation": [],
                        "acr": [],
                        "concept": [],
                        "qa_transfer": [],
                        "situation": [],
                        "fusion": fusion,
                        "packed": ["u0", "u_dup", *filler[:4]],
                        "packing_drops": [],
                    }
                },
            }
            trace = root / "trace.jsonl"
            trace.write_text(json.dumps(trace_row) + "\n")
            rep = diagnose.diagnose(root, trace)
            stats = rep["methods"]["harmony_details_minilm_user_distinct"]
            self.assertEqual(
                stats["first_loss"],
                {
                    "missing_text": 1,
                    "wrong_user": 1,
                    "byte_limit_single": 1,
                    "no_nomination": 1,
                    "duplicate_in_nomination": 1,
                    "pool_cutoff_beyond_128": 1,
                    "lost_in_fusion": 1,
                    "lost_in_packing": 1,
                    "ranking_error": 1,
                },
            )
            # u1 is in episode e1 where u0 was packed, with U->A->U chain.
            self.assertEqual(stats["same_episode_status"]["same_episode_delivered"], 1)
            self.assertEqual(stats["missed_uau_prev_user_rank"]["prev_in_packed@6"], 1)


if __name__ == "__main__":
    unittest.main()
