"""Exercise date arithmetic and abstentions through the same reader-facing Rust code."""
import argparse
from datetime import date, timedelta
from pathlib import Path

from calendar_score import MONTHS
from period_score import run_checks


def fixtures():
    for offset in range(366):
        day = date(2024, 1, 1) + timedelta(days=offset)
        base = {"question": "When did the ferry depart?", "date": day.isoformat(),
                "proposed": day.isoformat()}
        for direction, relation, delta in [("last", "before", -1), ("next", "after", 1)]:
            first = day.replace(day=1)
            month = first + timedelta(days=-1 if delta < 0 else 31)
            anchor = f"{day.day} {MONTHS[day.month - 1].title()} {day.year}"
            expected = {"year": str(day.year + delta),
                        "month": f"{MONTHS[month.month - 1].title()} {month.year}",
                        "week": f"the week {relation} {anchor}",
                        "weekend": f"the weekend {relation} {anchor}" if day.weekday() < 5 else None}
            stem = "It left" if delta < 0 else "It will leave"
            query = base["question"] if delta < 0 else "When will it leave?"
            for unit, suggestion in expected.items():
                phrase = f"{direction} {unit}"
                item = {**base, "question": query, "text": f"İpek: {stem} {phrase}."}
                yield item, (None if suggestion is None else
                             {"recorded_on": base["date"], "phrase": phrase, "suggestion": suggestion})
                yield {**item, "proposed": (day + timedelta(days=delta)).isoformat()}, None
        for text in [
            "We didn't leave last week.", "Was it last week?", "Not last year.",
            "It might leave next month.", "I left last week on Friday.",
            "It arrived last year, on 12 April.", "It left last week and arrived yesterday.",
            "It was the last week of term.", "We stayed until last year.",
            "I arrived last Monday.", "It left two days ago.", "I sailed last weekend or so.",
            "She said “I sailed last week.”", "It left recently.", "It left this weekend.",
        ]:
            yield {**base, "text": text}, None
        yield {**base, "text": "It sailed last week.", "question": "Who sailed?"}, None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    inputs, expected = zip(*fixtures())
    readings = run_checks(dict(enumerate(inputs)), args.binary)
    for i, reference in enumerate(expected):
        if readings[i] != reference:
            raise ValueError(f"{inputs[i]} expected {reference}, got {readings[i]}")
    abstentions = expected.count(None)
    print(f"{len(inputs)} cases, {len(inputs)-abstentions} readings, {abstentions} abstentions")


if __name__ == "__main__":
    main()
