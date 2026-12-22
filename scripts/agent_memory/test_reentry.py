"""The scorer must catch lost paths and fabricated evidence even at equal accuracy."""

from copy import deepcopy
import unittest

from reentry import Reference, second_observation


def history(actions, states="ABCD"):
    for i, sequence in enumerate(actions):
        for p, (state, action) in enumerate(zip(states, sequence)):
            yield {"episode": i, "step": 2 * p, "role": "observation",
                   "text": f"Observation: {state}", "key": f"{i}s{p}"}
            yield {"episode": i, "step": 2 * p + 1, "role": "action",
                   "text": f"Action: {action}", "key": f"{i}a{p}"}


def fixture():
    rows = list(history(["bemp", "bemp", "bfnp"]))
    query = {"events": [["observation", f"Observation: {s}"] for s in "ABC"],
             "text": "\n".join(f"Observation: {s}" for s in "ABC")}
    gold = {"origin": "0s2", "episode": 0, "steps": [0, 1, 2], "skipped": 0, "rotated": False}
    predictions = {method: [] for method in ("spectral_path", "spectral_ending", "ordered_scan")}
    proof = {"paths": [[f"{i}s0", f"{i}s1", f"{i}s2", f"{i}a2"] for i in range(3)],
             "episodes": 3, "votes": ["0a2", "1a2", "2a2"], "unfinished": 0, "conflicts": 0,
             "majority": ["0a2", 2], "common": [],
             "check": {"steps_back": 1, "alternatives": 2, "worst_remaining": 1, "choices": [
                 {"witness": "1a1", "remaining": 1, "kept": ["0s2", "1s2"]},
                 {"witness": "2a1", "remaining": 1, "kept": ["2s2"]}]}}
    return rows, query, gold, proof, predictions


class EvidenceTests(unittest.TestCase):
    def test_unanimity_requires_one_real_chain_and_a_maximal_prefix(self):
        _, query, gold, proof, predictions = fixture()
        ref = Reference(history(["bemp", "bemp", "bfmq"]))
        proof.update(common=["1a2", "1s3"], majority=["1a2", 3], check=None)
        _, _, evidence = ref.verify(query, gold, proof, predictions)
        self.assertEqual(evidence["common_records"], 2)
        for bad in (["0a2", "1s3"], ["1a2"], ["1a2", "1s3", "1a3"], [], ["3a2", "3s3"]):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "shared continuation"):
                ref.verify(query, gold, {**proof, "common": bad}, predictions)

    def test_count_and_audited_source_of_each_possible_answer(self):
        rows, query, gold, proof, predictions = fixture()
        ref = Reference(rows)
        _, _, evidence = ref.verify(query, gold, proof, predictions)
        self.assertEqual(evidence, dict(alternatives=2, prior_offset=1, worst_remaining=1,
                                        common_records=0))
        for mutate in [
            lambda p: p["paths"].pop(),
            lambda p: p.update(votes=["0a2", "0a2", "2a2"]),
            lambda p: p.update(majority=["2a2", 2]),
            lambda p: p.update(check=None),
            lambda p: p["check"].update(steps_back=0),
            lambda p: p["check"].update(steps_back=3),
            lambda p: p["check"].update(worst_remaining=0),
            lambda p: p["check"]["choices"].pop(),
            lambda p: p["check"]["choices"][0].update(kept=["0s2", "2s2"]),
            lambda p: p["check"]["choices"][0].update(kept=["0s2", "0s2"]),
            lambda p: p["check"]["choices"][1].update(witness="0a1"),
            lambda p: p["check"]["choices"][1].update(remaining=2),
        ]:
            bad = deepcopy(proof)
            mutate(bad)
            with self.subTest(proof=bad), self.assertRaises(ValueError):
                ref.verify(query, gold, bad, predictions)

    def test_repeated_observations_cannot_collapse_two_paths_or_claim_two_votes(self):
        ref = Reference(history(["abcd"], "ABBC"))
        _, query, gold, proof, _ = fixture()
        gold.update(origin="0s3", steps=[0, 1, 3], skipped=1)
        proof.update(paths=[["0s0", f"0s{i}", "0s3", "0a3"] for i in (1, 2)], votes=["0a3"],
                     episodes=1, majority=None, common=["0a3"], check=None)
        answers = dict(spectral_ending=["0s3"], ordered_scan=["0s3"], spectral_path=[])
        endings, count, _ = ref.verify(query, gold, proof, answers)
        self.assertEqual((endings, count), ({"0s3"}, 2))
        with self.assertRaisesRegex(ValueError, "path certainty"):
            ref.verify(query, gold, proof, {**answers, "spectral_path": ["0s3"]})
        with self.assertRaisesRegex(ValueError, "duplicate episode"):
            ref.verify(query, gold, {**proof, "votes": ["0a3", "0a3"]}, answers)

    def test_a_second_observation_reveals_only_the_logged_record(self):
        rows, _, gold, proof, _ = fixture()
        ref = Reference(rows)
        paths = [tuple(p) for p in proof["paths"]]
        # Run 0 logged "e" one record back. Runs 0 and 1 share it and agree on what follows.
        self.assertEqual(ref.revealed(gold, paths), (2, {1: 1, 2: 2, 3: 2, 4: 2}))
        self.assertEqual(ref.walk(gold, proof["check"]), [(1, 1)])
        # Only the earliest action separates the two continuations, so only it is worth reading.
        deep = Reference(history(["bemp", "bfnp", "cfnq", "cfnq"]))
        wide = [(f"{i}s0", f"{i}s2", f"{i}s3", f"{i}a3") for i in range(4)]
        origin = {**gold, "origin": "1s3", "episode": 1, "steps": [0, 2, 3], "skipped": 1}
        self.assertEqual(deep.revealed(origin, wide), (2, {1: 2, 2: 2, 3: 2, 4: 2, 5: 1, 6: 2}))
        self.assertEqual(deep.proposal(wide, {p[2] for p in wide})[1], (1, 2, 5))
        # Identical runs up to the last record: no record within reach separates them.
        same = Reference(history(["aemp", "aemq"]))
        self.assertEqual(same.proposal(wide[:2], {"0s3", "1s3"}), (2, None, None))
        # From run 2 the same check isolates the other continuation.
        self.assertEqual(ref.revealed({**gold, "origin": "2s2", "episode": 2}, paths)[1][1], 1)
        # A swapped probe has no actual run, and agreement leaves nothing to resolve.
        self.assertIsNone(ref.revealed({**gold, "rotated": True}, paths))
        self.assertIsNone(ref.revealed(gold, paths[:2]))
        # A position outside the candidates cannot be confirmed by its own record.
        with self.assertRaisesRegex(ValueError, "excluded the actual position"):
            Reference(history(["bemp", "bemp", "bfnp", "xynp"])).revealed(
                {**gold, "origin": "3s2", "episode": 3}, paths)

    def test_second_observation_counts_reads_and_compares_fixed_offsets(self):
        cases = [(2, {1: 1, 2: 2}, 1, [(1, 1)]),               # proposed check resolves
                 (3, {1: 3, 2: 2, 3: 1}, 2, [(2, 2), (3, 1)]),  # reduces; a second read resolves
                 (2, {1: 2, 2: 2}, None, [])]                   # no guaranteed gain, so none is read
        out = second_observation(cases)
        self.assertEqual(out["proposed_repeated"], {"reads": 3, "most_reads": 2, "resolved": 2,
                                                    "reduced": 2, "mean_left": 4 / 3})
        self.assertEqual(out["ambiguous"], 3)
        # Seven single reads within reach, plus the one follow-up read that is not also a first read.
        self.assertEqual((out["incorrect_exclusions"], out["exclusion_checks"]), (0, 8))
        self.assertEqual(out["no_check"], {"reads": 0, "resolved": 0, "reduced": 0, "mean_left": 7 / 3})
        self.assertEqual(out["proposed"], {"reads": 2, "resolved": 1, "reduced": 2, "mean_left": 5 / 3})
        self.assertEqual(out["most_recent"], {"reads": 3, "resolved": 1, "reduced": 1, "mean_left": 2.0})
        # Offset 3 exists in one placement only. A missing record is not a read.
        self.assertEqual(out["fixed"]["3"], {"reads": 1, "resolved": 1, "reduced": 1, "mean_left": 5 / 3})
        # Offsets 1 and 3 each resolve one placement. Offset 3 leaves fewer alternatives, so it is
        # the best fixed offset. It is picked with the answers in view, which favours the control.
        self.assertEqual(out["best_fixed"], {"offset": 3, **out["fixed"]["3"]})
        self.assertEqual(out["best_per_placement"]["resolved"], 2)
        self.assertEqual(second_observation([])["ambiguous"], 0)

    def test_follow_up_proposals_are_verified_and_followed_only_when_asked(self):
        # Three continuations that no single record separates. The nearer of two equally good
        # checks leaves two, and one more read settles each answer.
        ref = Reference(history(["aemp", "afmq", "bemq", "bfmr"]))
        paths = [[f"{i}s0", f"{i}s2", f"{i}s3", f"{i}a3"] for i in range(4)]
        query = {"events": [["observation", f"Observation: {s}"] for s in "ACD"],
                 "text": "\n".join(f"Observation: {s}" for s in "ACD")}
        gold = {"origin": "0s3", "episode": 0, "steps": [0, 2, 3], "skipped": 1, "rotated": False}
        answers = dict(spectral_path=[], spectral_ending=[], ordered_scan=[])

        def then(first, second):
            return {"steps_back": 5, "alternatives": 2, "worst_remaining": 1, "choices": [
                {"witness": f"{first}a0", "remaining": 1, "kept": [f"{first}s3"]},
                {"witness": f"{second}a0", "remaining": 1, "kept": [f"{second}s3"]}]}

        proof = {"paths": paths, "episodes": 4, "votes": [f"{i}a3" for i in range(4)],
                 "unfinished": 0, "conflicts": 0, "majority": None, "common": [],
                 "check": {"steps_back": 3, "alternatives": 3, "worst_remaining": 2, "choices": [
                     {"witness": "0a1", "remaining": 2, "kept": ["0s3", "2s3"], "then": then(0, 2)},
                     {"witness": "1a1", "remaining": 2, "kept": ["1s3", "3s3"], "then": then(1, 3)}]}}
        _, _, evidence = ref.verify(query, gold, proof, answers, nested=True)
        self.assertEqual((evidence["prior_offset"], evidence["worst_remaining"]), (3, 2))
        self.assertEqual(ref.walk(gold, proof["check"]), [(3, 2), (5, 1)])
        self.assertEqual(ref.walk({**gold, "origin": "3s3"}, proof["check"]), [(3, 2), (5, 1)])
        self.assertEqual(ref.revealed(gold, [tuple(p) for p in paths]),
                         (3, {1: 3, 2: 3, 3: 2, 4: 3, 5: 2, 6: 3}))
        for mutate in [
            lambda p: p["check"]["choices"][0].pop("then"),                    # proposal withheld
            lambda p: p["check"]["choices"][1]["then"].update(steps_back=3),    # re-reads a known record
            lambda p: p["check"]["choices"][1]["then"].update(steps_back=4),    # separates nothing
            lambda p: p["check"]["choices"][0]["then"].update(worst_remaining=2),
            lambda p: p["check"]["choices"][0]["then"]["choices"].reverse(),
            lambda p: p["check"]["choices"][0]["then"]["choices"][0].update(kept=["0s3", "2s3"]),
            lambda p: p["check"]["choices"][0]["then"]["choices"][1].update(
                then=deepcopy(p["check"]["choices"][1]["then"])),               # check after certainty
        ]:
            bad = deepcopy(proof)
            mutate(bad)
            # Without the request the follow-up proposals are not read, as before.
            ref.verify(query, gold, bad, answers)
            with self.subTest(proof=bad), self.assertRaises(ValueError):
                ref.verify(query, gold, bad, answers, nested=True)
        # An answer that does not contain the actual position cannot be followed.
        wider = Reference(history(["aemp", "afmq", "bemq", "bfmr", "xymp"]))
        with self.assertRaisesRegex(ValueError, "excluded the actual position"):
            wider.walk({**gold, "origin": "4s3"}, proof["check"])


if __name__ == "__main__":
    unittest.main()
