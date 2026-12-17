# Did the reader copy the date on the message?

**16 December 2026.** On 320 temporal LoCoMo questions, Gemma returned
71 exact answers with a matching citation. Accepting Spectral's suggested
periods brought that to **79 of 320**. The same 320 replies supplied both
scores. Eight answers gained credit, 312 tied and none lost credit.

The difference was **+2.50 percentage points**. Its paired 95% interval
across conversations was **0.00 to +5.57 points**. All eight gains came
from three of ten conversations. This is encouraging evidence on known
questions, with substantial uncertainty about transfer.

[Plan](internal/PERIOD_ANSWER_PROTOCOL.md) ·
[Full results](period-answer-results.json) ·
[Replies, source checks and per-question grades](assets/period-answers.zip)

The [event review](EVENT_DATES.md) replays these replies with a check
on who did what. It reports the cost of withholding suggestions and the
separate effect of resolving relative days.

## What Spectral checked

Suppose a message written on 1 March 2024 says the ferry sailed last
week. A reader answers “1 March 2024” and cites that message. The day
on the message tells us when someone wrote about the ferry. It does
not tell us which day the ferry sailed. Spectral can suggest **the week
before 1 March 2024** and show which phrase prompted the suggestion.

The [check](../crates/spectral/src/calendar/period.rs) uses the question,
a proposed calendar day and the single cited record. It fires only on
English questions beginning with “when” and only when the proposed day
equals the statement's recording day. It requires one “last” or “next”
week, weekend, month or year. Weeks and weekends retain the relationship
to the recording date. Months and years keep their own precision. It
declines competing calendar cues, quoted dates and weekend readings on
Saturday or Sunday. It also checks for negation, uncertainty and questions
in the sentence containing the period.

This is an optional review step. Retrieval, calendar prompts, source
numbers and feedback are unchanged. On the [agent turn](AGENT_TURN.md),
use the context retained for that reply and a parsed `chrono::NaiveDate`.

```rust
if let Some(reading) = context.period_for_answer(question, number, proposed_day) {
    let source = context.source(number).expect("a reading has a source");
    println!("{}\n{} → {}", source.content, reading.phrase, reading.suggestion);
}
```

Check that the phrase refers to the event before adopting a suggestion.
Use observation dates only when they represent the statement's date.
An unavailable reading leaves the original answer unverified. A neighbor
can support the reading without earning feedback credit.

## What changed on each run

The columns headed “raw” and “checked” count exact answers with an
annotated citation. Each row covers 320 questions. The first row was
the planned second-reader comparison. The remaining four use archived
[MiniCPM replies](RETRIEVAL_ANSWERS.md) examined during development.

| Reader and retrieval | Raw | Checked | Changed replies | Wins | Ties | Losses | 95% interval in points |
|---|---:|---:|---:|---:|---:|---:|---:|
| Gemma · Balanced | 71 | 79 | 22 | 8 | 312 | 0 | 0.00 to +5.57 |
| MiniCPM · Balanced | 42 | 51 | 24 | 9 | 311 | 0 | +0.34 to +5.67 |
| MiniCPM · Dialogue | 38 | 48 | 22 | 10 | 310 | 0 | +0.62 to +5.99 |
| MiniCPM · BM25 | 37 | 46 | 25 | 9 | 311 | 0 | +0.34 to +5.67 |
| MiniCPM · BM25 with neighbors | 36 | 45 | 29 | 9 | 311 | 0 | +0.62 to +5.33 |

The five rows share questions. Only **12 distinct questions** gained
credit across the five comparisons. The similar effect on both BM25
controls is evidence about the date review step. It does not establish
a retrieval advantage.

For Gemma, exact answers alone rose from 77 to 85. Citation matches
stayed at 172. All 320 replies finished within the output limit, and
115 unknowns stayed unknown. All eight new joint matches came from
“last week” (seven) or “last weekend” (one). **241 questions still
missed the joint measure.**

### Why keep review optional?

Of 22 Gemma suggestions, 14 still missed. Twenty of the 22 had a
matching citation. Inspecting the two others revealed a concrete risk.
One cited a picnic for a question about hiking. Another cited a parade
that the speaker said they had missed. The period can be read correctly
while describing a different event. Zero losses on the score does not
mean every change was safe. Replacing one incorrect answer with another
counts as a tie.

Some other misses were sensitive to wording. For example, the scorer
normalizes month-first and day-first dates when the entire answer is
a date. It does not swap the month and day inside a longer phrase.
The headline uses the original scorer without exceptions.

## Study design

The [reader](../scripts/period_answers.py) used the six frozen Balanced
messages from the earlier study, including their source-local calendar
hints. Ollama 0.40.18 ran Gemma 4 E4B IT QAT locally at temperature zero,
seed 77, with 2,048 context tokens and 48 output tokens. Instructions and
schema were unchanged from MiniCPM. The model received the question and
rendered sources. The Rust checker received only the question, a proposed
day and the one source's text and day. Neither received the labels.

The plan was recorded before collecting the new replies. The implementation
was developed while those replies were generating. Synthetic counterexamples
prompted the sentence checks for negated statements, uncertainty and questions
before grading either reader. The corpus, MiniCPM replies and reference
formats were already known. The new reader supplies a transfer check on the
same questions. This is exploratory and carries no official LoCoMo ranking.

The [offline scorer](../scripts/period_score.py) uses the earlier
[normalization and attribution rules](../scripts/calendar_score.py).
Every suggestion was applied mechanically for measurement. Only responses
with a valid source and a complete date can enter the check. All other
replies stay in the denominator. A joint match requires an exact normalized
answer and a citation to any annotated source. This cannot prove entailment.
Intervals resample whole conversations in pairs with 10,000 draws and
seed 77. The JSON also reports descriptive question-level McNemar values.
Use the grouped intervals first because questions share conversations.

## Reproduce without a reader

Start with Python 3.10 or later and the pinned
[LoCoMo file](EVIDENCE.md#reproduction) at `bench-output/locomo10.json`.
Run from the project root in a fresh output directory.

```sh
mkdir -p bench-output/periods
unzip docs/assets/calendar-answers.zip locomo-rows.jsonl -d bench-output/periods
unzip docs/assets/retrieval-answers.zip annotations.json predictions.jsonl -d bench-output/periods
unzip docs/assets/period-answers.zip -d bench-output/periods
d=bench-output/periods
python3 -B scripts/period_score.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --annotations "$d/annotations.json" \
  --previous "$d/predictions.jsonl" --predictions "$d/gemma.jsonl" \
  --checks "$d/checks.json" --output "$d/regraded.json" --details "$d/regraded-details.json"
cmp docs/period-answer-results.json "$d/regraded.json"
cmp "$d/details.json" "$d/regraded-details.json"
python3 -B scripts/test_period_answers.py
```

To regenerate the checks from the cited text, build the examples below
and replace `--checks "$d/checks.json"` with
`--binary target/release/examples/period_check` in the scoring command.
Use different output paths for separate runs. The live and saved checks
produced byte-identical scores and per-question grades.

```sh
cargo build --locked --release --no-default-features -p spectral \
  --example period_check --example evidence_replay
python3 -B scripts/check_period_boundaries.py --binary target/release/examples/period_check
python3 -B scripts/check_dialogue_citations.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --binary target/release/examples/evidence_replay
```

The calendar test generated 11,712 cases across every day of 2024.
The checker returned 2,720 expected readings and abstained on 8,992 cases.
The live replay checked 3,840 source positions across 320 deliveries in
Balanced and Dialogue order. It compared the stored readings with the
original session dates, checked abstention for a different proposed day
and verified that no use events accrued.

## Generate a new set of replies

For fresh inference, install the exact model and local reader version
pinned in the script. Reusing a predictions path resumes completed requests.
Use the new file in the scoring command. Different machines can generate
different replies even with the same seed.

```sh
python3 -B scripts/period_answers.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --annotations "$d/annotations.json" \
  --predictions "$d/fresh.jsonl"
```
