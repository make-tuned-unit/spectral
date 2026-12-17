import unittest

import conversation_dates as dates


def history(questions):
    sessions = [{"start": "2023-05-08T12:00:00Z", "texts": ["Ana: We went hiking.", "Ben: Nice."]}]
    asked = [{"question": q, "gold": gold, "kind": "k"} for q, gold in questions]
    return {"name": "h", "sessions": sessions, "questions": asked}


def answer(selected, with_dates):
    budgets = len(dates.cs.BUDGETS)
    return {"conversations": [], "selected": [selected] * budgets,
            "first_rule": [[]] * budgets, "with_vectors": [],
            "dialogue": [[]] * budgets, "ms": [[0, 0]] * budgets,
            "with_dates": [with_dates] * budgets}


class ConversationDatesTests(unittest.TestCase):
    def test_the_parser_matches_the_index(self):
        # The same cases as named_periods_are_months_with_an_optional_day_and_year.
        for question, want in [
            ("What did Ana say on 8 May 2023?", [(5, 8, 2023)]),
            ("What happened on May 8th, 2023?", [(5, 8, 2023)]),
            ("Who called on the 3rd of July?", [(7, 3, None)]),
            ("What did we do in march and APRIL?", [(3, None, None), (4, None, None)]),
            ("May I ask what you did in June 2023?", [(6, None, 2023)]),
            ("Where were they in early May?", [(5, None, None)]),
            ("Who was born on 30 February?", [(2, 30, None)]),
            ("What did we plan for December 2024?", [(12, None, 2024)]),
            ("Did the Mayday call reach the ferry?", []),
            ("Is there a date here?", []),
        ]:
            self.assertEqual(dates.periods(question), want, question)

    def test_only_questions_naming_a_period_may_change(self):
        histories = [history([("Who went hiking on 8 May?", [1]), ("Who went hiking?", [0])])]
        engine = [{"answers": [answer([0], [1]), answer([0], [0])]}]
        result = dates.compare(histories, engine)
        self.assertEqual((result["naming a period"], result["changed"]), (1, 1))
        dated = result["naming a period, 40 messages and 6000 bytes"]
        self.assertEqual((dated["without"], dated["with dates"], dated["difference"]), (0, 100, 100))
        every = result["all, 40 messages and 6000 bytes"]
        self.assertEqual((every["without"], every["with dates"]), (50, 100))
        engine = [{"answers": [answer([0], [0]), answer([0], [1])]}]
        with self.assertRaises(SystemExit):
            dates.compare(histories, engine)


if __name__ == "__main__":
    unittest.main()
