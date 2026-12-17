# Selecting an event time by citation

**16 December 2026.** With the same six messages and MiniCPM reader,
the previous event review produced 63 exact answers with a matching
citation on 320 temporal LoCoMo questions. Additional source checks
raised that to **71**. Letting the reader select an offered time and
then running the same checks reached **77**. The latter comparison
with 63 gained 14 answers and lost none, a difference of 4.38 percentage
points with a paired 95% interval of +0.32 to +10.09.

**Thirteen of those 14 gains came from the first four conversations.**
We inspected examples there during development. Nine gains came from a
single conversation. The last six improved from 31 to 32. All ten had
appeared in earlier experiments. These are local development results.
They cannot establish an independent benchmark win.

[Original plan](internal/SOURCE_TIME_PROTOCOL.md) ·
[Follow-up plan](internal/SOURCE_TIME_CHOICE.md) ·
[Scores and intervals](source-time-results.json) ·
[Readings, replies and grades](assets/source-times.zip)

## Using a reading

A message recorded on 1 March 2024 says “İpek: I sailed last Friday.”
For “When did İpek sail?” the reading is “the Friday before 1 March
2024”. A week stays a week. “Yesterday” on that date resolves to 29
February 2024. Only use this option when the recorded date is the day
the statement was made.

```rust
use spectral::CitedContext;

fn ask(
    block: &CitedContext,
    question: &str,
    read: impl FnOnce(&str, &str, bool) -> (String, usize),
) -> Option<(String, usize)> {
    let offered = block.with_event_times(question);
    let (answer, number) = read(question, offered.text(), offered.has_times());
    if answer == "USE_EVENT_TIME" {
        return Some((offered.selected_time(number)?.to_owned(), number));
    }
    Some((answer, number))
}
```

The callback receives the question, numbered text and whether any
choice exists. Validate the reply schema first. Enable the command only
when a time is available. Resolve it against the same snapshot. A zero,
missing or unsupported number yields no time. A note typed inside a
message cannot create a choice. Ordinary replies including “unknown”
pass through unchanged.

Inspect `offered.reading(number)` for the recording day, precision,
matching and missing words, decision and byte range in the original
UTF-8 message. For one source, use `block.event_time(question, number)`.
The [implementation](../crates/spectral/src/calendar/reading.rs) uses
the [event check](EVENT_DATES.md) on the sentence containing a single
relative time cue. It checks for denials, the named participant and
overlap with the event. This lexical test can miss a paraphrase or
attach a time to the wrong event. Check the cited statement before
reporting use. No selection changes rank, visibility or feedback.

## What the reader contributed

All three runs use [Combined](REPLY_RANKING.md), the same six dated
messages with calendar hints, the same MiniCPM5-2B Q4_K_M model and
the same [exact-answer and citation scorer](../scripts/calendar_score.py).
A joint success needs both an exact answer and a source listed in the
dataset. Direct scores include the result of an explicit selection.
The last column then applies all eligible review suggestions.

| Prompt | Mean input tokens | Unknown | Cited a listed source | Exact answer | Direct joint | Reviewed joint |
|---|---:|---:|---:|---:|---:|---:|
| Original | 422.65 | 72 | 182 | 44 | 39 | 71 |
| Show time beside its message | 427.13 | 67 | 188 | 54 | 47 | 67 |
| Also allow selection | 438.08 | 65 | 191 | 77 | 69 | 77 |

Each run had one invalid reply and no out-of-range citations. Those
questions and all unknowns remain in the denominator. We reused the
217 identical requests and generated replies for the other 103 in
each new run. We offered one time in 86 prompts, two in 16 and three
in one. The renderer receives only the question and one dated source.
It receives no reference answer or relevance label.

Showing times alone gained eight direct joint successes and lost none.
After review it gained two and lost six against the original prompt.
The reader sometimes omitted “the” when retyping a relation. The
scorer still counts those differences.

We then tried the [selection instruction](../scripts/source_times.py).
It gained 22 direct successes over showing the time alone with no
losses (+6.88 points, interval +1.66 to +13.23). Of 27 commands, 26
selected an available time. Twelve were joint successes, one cited
a source outside the annotation list and the unavailable command
counted as a miss. Of the 30 direct gains over the original prompt,
12 involved a successful command and 18 came from other replies.
The instruction changed how the reader answered even when it did
not issue a command.

| Conversation set | Questions | Previous review | Direct original / shown / selection | Full review original / shown / selection |
|---|---:|---:|---:|---:|
| First four | 130 | 32 | 19 / 24 / 41 | 40 / 35 / 45 |
| Last six | 190 | 31 | 20 / 23 / 28 | 31 / 32 / 32 |

With the full review in both arms, selection gained six and lost none
against the original prompt (+1.88 points, interval 0 to +4.36).
Compared directly with the previous review, selection **without**
further checks gained 12 and lost six. This follow-up was exploratory.

## What the source checks contributed

We first froze the original replies. We retained every earlier
[review suggestion](EVENT_DATES.md). A dated answer or the source's
own relative phrase can receive a further suggestion using only its
existing citation. The clock column skips the event check on those
additional changes. The last column counts how many additional changes
with the event check cited a source outside the reference list.

| Frozen replies | Direct | Previous review | With event check | Clock alone | Additional changes | Outside list |
|---|---:|---:|---:|---:|---:|---:|
| MiniCPM Combined | 39 | 63 | 71 | 75 | 25 | 5 |
| MiniCPM Balanced | 42 | 63 | 71 | 73 | 21 | 3 |
| MiniCPM Dialogue | 38 | 62 | 68 | 72 | 18 | 2 |
| MiniCPM BM25 | 37 | 59 | 67 | 68 | 19 | 0 |
| MiniCPM BM25 with neighbors | 36 | 58 | 65 | 69 | 18 | 1 |
| Gemma Balanced | 71 | 79 | 86 | 86 | 18 | 1 |

The planned Combined comparison gained eight and lost none (+2.50
points, interval 0 to +5.75). Four gains involved weekdays, two weeks,
one month and one day. All eight were in the first four conversations.
Clock arithmetic alone scored higher but changed 40 answers, nine
on unlisted sources. With selection it scored 81 versus 77 and made
four additional changes on unlisted sources versus one. The reference
list can be incomplete. Neither metric establishes that every changed
answer was justified.

These comparisons share questions. We used 10,000 paired resamples
of whole conversations with seed 77. The intervals describe sampling
variation across these conversations and omit the effect of choosing
the follow-up after seeing results.

## Reproduce without inference

Use Python 3.10 or later and the [pinned LoCoMo file](EVIDENCE.md#reproduction).
From the repository root, unpack the earlier inputs and the new archive.

```sh
d=$(mktemp -d)
for name in calendar-answers retrieval-answers period-answers reply-ranking reply-answers
do
  unzip -q "docs/assets/$name.zip" -d "$d/$name"
done
unzip -q docs/assets/source-times.zip -d "$d"
python3 -B scripts/source_time_score.py --corpus bench-output/locomo10.json \
  --inputs "$d" --readings "$d/source-times.json" --predictions "$d/source-replies.jsonl" \
  --choices "$d/choice-replies.jsonl" --checks "$d/time-checks.json" \
  --output "$d/scores.json" --details "$d/grades.json"
cmp docs/source-time-results.json "$d/scores.json"
cmp "$d/time-grades.json" "$d/grades.json"
python3 -B scripts/test_source_times.py
```

For a fresh Rust check, build the examples and replace
`--checks "$d/time-checks.json"` with `--bin-dir target/release/examples`
in the scoring command. The scorer independently recomputes the time
from the original byte range and checks all 3,539 unique source decisions.

```sh
cargo build --locked --release --no-default-features -p spectral \
  --example calendar_evidence --example period_check --example evidence_replay
```

For fresh generation use the [pinned local reader](RETRIEVAL_ANSWERS.md).
Use both new files for a separate score. Generation can vary across runs.

```sh
python3 -B scripts/source_times.py --corpus bench-output/locomo10.json --inputs "$d" \
  --renderer target/release/examples/calendar_evidence --readings "$d/source-times.json" \
  --predictions "$d/new-source.jsonl"
python3 -B scripts/source_times.py --corpus bench-output/locomo10.json --inputs "$d" \
  --renderer target/release/examples/calendar_evidence --readings "$d/source-times.json" \
  --predictions "$d/new-choice.jsonl" --choice
```

The local release build used nine core crates with cached dependencies.
The registry was unavailable, so the offline build omitted the external
benchmark crates, Criterion and optional FastEmbed. The repository
manifests were unchanged.
