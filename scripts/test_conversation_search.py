"""Run with: python3 -I scripts/test_conversation_search.py"""
import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location(
    "conversation_search", pathlib.Path(__file__).with_name("conversation_search.py"))
cs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cs)


class Harness(unittest.TestCase):
    def test_references_expand_only_complete_lists_and_ranges(self):
        ids = ["D1:1", "D1:2", "D1:4", "D2:1"]
        for given, want in [(["D1:2"], [1]), ([" D1:4 ", "D1:1"], [0, 2]),
                            (["D1:1; D2:1"], [0, 3]), (["D1:2."], [1]),
                            (["D1:1-D1:4"], [0, 1, 2]), (["D1:1 - D1:2;D2:1"], [0, 1, 3]),
                            (["D1:3"], None), (["D1:1", "D1:9"], None), (["D1:4-D2:1"], None),
                            (["D1:4-D1:1"], None), ([""], None), ([], None), (["D:1"], None)]:
            self.assertEqual(cs.references(given, ids), want, given)

    def test_quotes_match_the_speaker_and_prefer_equality(self):
        talk = [[("User", "I moved to Oslo, finally."), ("Assistant", "Oslo is lovely.")],
                [("User", "Oslo"), ("User", "The Osloite left.")]]
        at = lambda who, text: cs.quoted({"speaker": who, "text": text}, talk)
        self.assertEqual(at("User", "Oslo"), (1, 0))
        self.assertEqual(at("user", "moved to oslo"), (0, 0))
        self.assertEqual(at("Assistant", "oslo is"), (0, 1))
        self.assertIsNone(at("User", "lovely"))
        self.assertIsNone(at("User", "mov"))
        self.assertIsNone(at("User", "?!"))

    def test_beam_ids_are_flattened_and_plan_markers_dropped(self):
        self.assertEqual(cs.flat({"first": [3, [4]], "second": 9}), [3, 4, 9])
        self.assertEqual(cs.flat([]), [])
        self.assertEqual(cs.unmarked("Use f() -> int here. ->-> 1,12 \n"), "Use f() -> int here.")
        self.assertEqual(cs.unmarked("One. ->-> 4,N/A"), "One.")
        self.assertEqual(cs.unmarked("(one ->-> 4,12) two"), "(one) two")
        self.assertEqual(cs.unmarked("One. ->-> Phase two"), "One.")

    def test_packing_skips_repeats_and_messages_that_do_not_fit(self):
        texts = ["a" * 9, "b" * 30, "é" * 2, "c"]
        self.assertEqual(cs.pack([0, 1, 0, 2, 3], texts, 9, 17), [0, 2, 3])
        self.assertEqual(cs.pack([0, 1, 2, 3], texts, 2, 99), [0, 1])

    def test_neighbors_stay_in_their_conversation(self):
        self.assertEqual(list(cs.with_neighbors([1, 2], [0, 0, 1])), [1, 0, 2])

    def test_words_stem_and_ignore_function_words(self):
        words = cs.Words(["she was walking home", "the the the", "a long walk and a walk home"])
        self.assertEqual(sorted(words.rank("Did they walk?")), [0, 2])
        self.assertEqual(words.rank("who was it"), [0])
        self.assertEqual(words.rank('"?'), [])

    def test_interval_resamples_histories_not_questions(self):
        rows = [{"history": h, "gold": 2, "x": 0, "y": y} for h, y in ("a1", "a1", "b0", "c1")
                for y in [int(y)]]
        got = cs.interval(rows, lambda r: r["x"], lambda r: r["y"], .95, 2000)
        self.assertAlmostEqual(got["difference"], 37.5)
        self.assertEqual((got["histories_better"], got["histories_worse"]), (2, 0))
        self.assertTrue(0 <= got["low"] < 37.5 < got["high"] <= 50)

    def test_fusion_rewards_agreement(self):
        self.assertEqual(cs.fused([1, 2, 3], [3, 2, 9])[0], 3)


if __name__ == "__main__":
    unittest.main()
