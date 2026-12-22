import json
import tempfile
import unittest
from pathlib import Path

import harmony_qa


class HarmonyAuditTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.dataset = self.root / "dataset.json"
        self.report = self.root / "report.json"
        questions, rows = [], []
        for i in range(500):
            qid = f"q{i}" if i else "q0_abs"
            questions.append(dict(
                question_id=qid, question_type="multi-session", question="Query?",
                answer="Reference", question_date="2023/05/30 (Tue) 23:40",
                haystack_session_ids=["answer_a", "other"],
                haystack_sessions=[[dict(role="user", content="Text", has_answer=bool(i))],
                                   [dict(role="assistant")]],
            ))
            if i % 5 == 0:
                rows.append(dict(
                    question_id=qid, category="multi-session", question="Query?",
                    ground_truth="Reference", question_date="2023/05/30 (Tue) 23:40",
                    correct=i != 5, predicted="Response", outcome_class="ok", retry_count=0,
                    retrieved_memory_keys=["answer_a:turn:0:user"],
                    actor_context="--- Session s00000 (2023-05-30) ---\n[user] Text",
                    efficiency=dict(expansion_input_tokens=0, expansion_output_tokens=0,
                                    actor_input_tokens=1, actor_output_tokens=1,
                                    judge_input_tokens=1, judge_output_tokens=1,
                                    estimated_cost_usd=0.0, judge_cost_usd=0.0),
                ))
        self.dataset.write_text(json.dumps(questions))
        self.data = dict(actor_name="actor", judge_name="judge", judge_rubric_fingerprint="v1",
                         run_status="completed", retrieval_path="harmony",
                         config_fingerprint="fixture", results=rows)

    def audit(self):
        rows = self.data["results"]
        self.data.update(total_questions=len(rows), correct=sum(r["correct"] for r in rows))
        self.report.write_text(json.dumps(self.data))
        return harmony_qa.audit(self.dataset, 5, [self.report], self.root / "predictions.jsonl",
                                self.root / "scores.csv")

    def test_stride_includes_abstentions_and_scoring_excludes_them_from_evidence(self):
        summary = self.audit()
        self.assertEqual(summary["scores"]["overall"], {"correct": 99, "questions": 100})
        self.assertEqual(summary["scores"]["abstention"]["questions"], 1)
        self.assertEqual(summary["answerable_evidence"]["retrieved"], 99)
        self.assertEqual(summary["answerable_evidence"]["verbatim"], 99)
        lines = (self.root / "scores.csv").read_text().splitlines()
        self.assertEqual(lines[1], "q0_abs,multi-session,1,,,")
        self.assertEqual(lines[2], "q5,multi-session,0,1,1,1")
        self.assertEqual(summary["answerable_evidence"]["errors_all"], 1)
        lines = (self.root / "predictions.jsonl").read_text().splitlines()
        self.assertEqual(len(lines), 100)
        self.assertEqual(json.loads(lines[1]), {"question_id": "q5", "hypothesis": "Response"})
        self.assertNotIn("answer_a", json.dumps(summary))

    def test_unblinded_or_expanded_runs_fail(self):
        row = self.data["results"][1]
        row["efficiency"]["expansion_input_tokens"] = 10
        with self.assertRaisesRegex(ValueError, "expansion"):
            self.audit()
        row["efficiency"]["expansion_input_tokens"] = 0
        row["actor_context"] = "--- Session answer_a (2023-05-30) ---"
        with self.assertRaisesRegex(ValueError, "unblinded"):
            self.audit()

    def test_duplicate_missing_or_ungraded_rows_fail(self):
        rows = self.data["results"]
        rows.append(rows[0])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            self.audit()
        rows.pop()
        rows[-1]["outcome_class"] = "transport_failure"
        with self.assertRaisesRegex(ValueError, "ungraded"):
            self.audit()
        rows.pop()
        with self.assertRaisesRegex(ValueError, "missing question"):
            self.audit()


if __name__ == "__main__":
    unittest.main()
