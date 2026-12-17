# Does the date belong to the event?

**16 December 2026.** Gemma with Balanced retrieval kept **79 of 320**
exact answers with matching citations. Checking the event reduced period
suggestions from 22 to 17. Both suggestions on unannotated sources
disappeared. The check also withheld three suggestions on annotated
sources. All eight gains from the [original period check](PERIOD_ANSWERS.md)
survived. **The primary comparison gained zero correct answers.**

A separate extension to relative days helped MiniCPM. Balanced went from
51 to 63, a gain of 3.75 percentage points across eight conversations.
All twelve gains came from day offsets, including nine instances of
“yesterday”. In a later comparison, calendar arithmetic alone reached 65.
Matching events can cost correct answers. The review remains optional.

[Plan](internal/EVENT_DATE_PROTOCOL.md) · [Results](event-date-results.json) ·
[Decisions, grades and source checks](assets/event-dates.zip)

## What changed in the reader replies

Each row uses the same 320 temporal LoCoMo questions. A point requires
an exact normalized answer and a citation to any annotated message.
The evaluation substitutes every offered suggestion to measure its
effect. Spectral leaves that choice to the caller.

* **Raw** uses the archived reply.
* **Prior** checks for a copied recording day when the message names a period.
* **Linked** keeps only prior suggestions with evidence of the event.
* **Extended** also checks relative days and periods when a reader gave
  a different day. Wins and losses compare Extended with Prior.

| Reader and retrieval | Raw | Prior | Linked | Extended | Wins | Losses |
|---|---:|---:|---:|---:|---:|---:|
| Gemma · Balanced | 71 | 79 | 79 | 79 | 0 | 0 |
| MiniCPM · Balanced | 42 | 51 | 51 | 63 | 12 | 0 |
| MiniCPM · Dialogue | 38 | 48 | 47 | 62 | 15 | 1 |
| MiniCPM · BM25 | 37 | 46 | 46 | 59 | 13 | 0 |
| MiniCPM · BM25 with neighbors | 36 | 45 | 44 | 58 | 14 | 1 |

The five comparisons overlap. Extended gained on **19 distinct questions**
over Prior and lost on one. In both losses a speaker described taking
“this picture last month”. Boston appeared in another sentence. The
question asked about a photo of a Boston clock tower. The local match
found only “take” and “took”. No exception was added for this case.

The estimates below give differences in percentage points with paired
95% intervals from 10,000 resamples of the ten conversations, seed 77.
Zero intervals here mean every paired outcome tied on this sample.

| Run | Linked minus Prior | Extended minus Linked | Extended minus Prior |
|---|---:|---:|---:|
| Balanced, Gemma | 0 [0, 0] | 0 [0, 0] | 0 [0, 0] |
| Balanced, MiniCPM | 0 [0, 0] | +3.75 [2.22, 5.45] | +3.75 [2.22, 5.45] |
| Dialogue, MiniCPM | −0.31 [−0.98, 0] | +4.69 [2.61, 6.89] | +4.38 [2.51, 6.38] |
| BM25, MiniCPM | 0 [0, 0] | +4.06 [2.04, 6.13] | +4.06 [2.04, 6.13] |
| BM25 with neighbors, MiniCPM | −0.31 [−0.98, 0] | +4.38 [2.31, 6.33] | +4.06 [2.18, 5.76] |

## What does matching the event contribute?

The two known Gemma failures involved a parade the speaker said she
missed and a picnic with the same friends mentioned in a hiking question.
The first triggered a denial. The second lacked evidence of hiking.
These examples motivated the check and were already known during design.

Two additional diagnostics were run after seeing the planned results.
First, the scorer reconstructed every candidate from the source clock,
including those withheld by the event check. Each pair below gives the
number of suggestions followed by how many used unannotated sources.

| Run | Prior | Linked | Extended | Clock alone | Correct with clock alone |
|---|---:|---:|---:|---:|---:|
| Balanced, Gemma | 22 / 2 | 17 / 0 | 17 / 0 | 22 / 2 | 79 |
| Balanced, MiniCPM | 24 / 0 | 20 / 0 | 33 / 1 | 41 / 1 | 65 |
| Dialogue, MiniCPM | 22 / 0 | 17 / 0 | 35 / 1 | 43 / 1 | 65 |
| BM25, MiniCPM | 25 / 3 | 20 / 1 | 36 / 3 | 44 / 5 | 60 |
| BM25 with neighbors, MiniCPM | 29 / 5 | 21 / 2 | 36 / 3 | 48 / 7 | 61 |

Second, a stress test proposed the recording day at **every one of the
six retrieved positions**, independent of reader choice. The counts
below are source positions. Several can belong to the same question.

| Retrieval | Positions | Suggestions before → after | Unannotated before → after | Exact with matching citation before → after |
|---|---:|---:|---:|---:|
| Balanced | 1,920 | 161 → 84 | 82 → 20 | 53 → 46 |
| Dialogue | 1,920 | 153 → 81 | 76 → 18 | 53 → 46 |

Unannotated messages may still support an answer. Annotated messages
may describe several events. For example, the filter still passed a
flooding incident for a question about a car incident. A tie can hide
two different errors. These are development results on familiar questions
with a local exact-answer metric. They cannot establish a leaderboard
position, generalization to unseen conversations or a retrieval advantage.

## Using a review

Only use records whose observation day is the actual day of the statement.
Keep the original numbered context and its visibility scope until review.

```rust
use spectral::{calendar::DateBasis, DatedSource};

let day = "2024-03-01".parse().unwrap();
let source = DatedSource {
    text: "Rae: I met the designers yesterday.",
    date: Some(day),
};
let check = source.review_event_date("When did Rae meet the designers?", day).unwrap();
assert_eq!(check.basis, DateBasis::RelativeDay);
assert_eq!(check.decision.as_deref(), Ok("29 February 2024"));
```

For live delivery use `context.review_event_date(question, number, day)`.
The one-based number resolves exactly one source. Inspect `matched`,
`missing` and `decision` alongside `context.source(number)`. A caller
can restrict review to `DateBasis::CopiedPeriod` to reproduce Linked.
An error withholds the alternative. A missing review leaves the answer
unverified. Neither path changes feedback or credits a neighbor.

The [Rust check](../crates/spectral/src/calendar/event.rs) uses the
[same word keys as recognition](../crates/spectral-recognition/src/extract.rs).
It removes the speaker label and time cue, ignores trailing companion
and time clauses in the question, and compares the remaining keys with
the sentence containing the cue. It requires at least one match and
at least half the distinct keys. Some common actions alone are insufficient
when other keys are missing. A small list handles irregular verbs.
Named subjects need a local mention or a first-person statement by the
speaker. Explicit nonattendance can block a suggestion across sentences.
These English heuristics can miss paraphrases, link the wrong participant
or treat an unrelated denial as relevant. Broad periods retain their
precision. A representative day for a week is never offered as its date.

## Reproduce

Use Python 3.10 or later, the pinned [LoCoMo file](EVIDENCE.md#reproduction)
at `bench-output/locomo10.json` and a fresh directory. The 1,600 archived
replies yielded 339 distinct eligible checks. Each Rust input contained
only the question, the proposed day, the cited text and its recording day.
Reader prompts, rankings, citations, unknowns, invalid replies and
the [scoring rules](../scripts/calendar_score.py) stayed fixed.

```sh
d=$(mktemp -d)
unzip docs/assets/calendar-answers.zip locomo-rows.jsonl -d "$d"
unzip docs/assets/retrieval-answers.zip annotations.json predictions.jsonl -d "$d"
unzip docs/assets/period-answers.zip checks.json gemma.jsonl -d "$d"
unzip docs/assets/event-dates.zip -d "$d"
python3 -B scripts/event_score.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --annotations "$d/annotations.json" \
  --previous "$d/predictions.jsonl" --predictions "$d/gemma.jsonl" \
  --baseline "$d/checks.json" --events "$d/events.json" \
  --output "$d/results.json" --details "$d/regraded.json"
cmp docs/event-date-results.json "$d/results.json"
cmp "$d/event-details.json" "$d/regraded.json"
python3 -B scripts/test_event_score.py
```

For a fresh Rust replay, build both examples and replace
`--events "$d/events.json"` above with
`--binary target/release/examples/period_check --save-events "$d/fresh.json"`.
The scorer verifies the original period checks before grading the new
ones. Compare the fresh decisions with `cmp "$d/events.json" "$d/fresh.json"`.

```sh
cargo build --locked --release --no-default-features -p spectral \
  --example period_check --example evidence_replay
python3 -B scripts/check_event_slots.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --binary target/release/examples/period_check \
  --output "$d/new-slots.json"
cmp "$d/slots.json" "$d/new-slots.json"
python3 -B scripts/check_dialogue_citations.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --binary target/release/examples/evidence_replay
```

The live check replayed 320 deliveries. All 3,840 stored source positions
agreed with the original messages for the recording day and the next
day as proposed answers. No retrieval feedback was recorded.
