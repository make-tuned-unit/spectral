# Can the agent answer and cite the right memory?

[Local protocol](internal/CALENDAR_ANSWER_PROTOCOL.md) ·
[Scores and changed decisions](calendar-answer-results.json) ·
[Replay archive](assets/calendar-answers.zip) ·
[Rust example](../crates/spectral/examples/cited_answer.rs)

**Spectral's calendar hints raised exact answers with a matching citation
from 13 to 42 out of 320 temporal questions.** In 26 of the 29 gains the
reader cited the same message in both conditions. The most common remaining
failure was citing an annotated message but giving an answer that missed
the exact-match rule.

| Measure across all 320 questions | Dated messages | With hints | Gained | Lost | Tied |
|---|---:|---:|---:|---:|---:|
| **Normalized exact answer and matching citation** | **13 (4.06%)** | **42 (13.13%)** | **29** | **0** | **291** |
| Normalized exact answer, regardless of source | 17 (5.31%) | 48 (15.00%) | 31 | 0 | 289 |
| Citation matches an annotated source, regardless of answer | 163 (50.94%) | 169 (52.81%) | 9 | 3 | 308 |

The primary improvement was **9.06 percentage points**. Eight conversations
improved and two tied. The paired 95% bootstrap interval was +4.84 to +13.67
points, resampling the ten conversations 10,000 times with seed 77.
Ten groups give limited precision. The two-sided exact McNemar p-value
was 3.7 × 10⁻⁹ under a question-level independence assumption. Questions
in one conversation can be related, so use the grouped interval first.

For the 155 questions where the prompt changed, the combined score rose
from 9 to 38. All 165 unchanged prompts tied by construction. Across all
320, mean prompt tokens reported by Ollama rose from 396.79 to 404.04
(+7.25). Mean evidence size rose from 1,029 to 1,052 bytes. The reader
answered unknown 79 times without hints and 80 times with them. Every
reply finished and parsed. No source number was outside the allowed range.

### What still fails

The following [diagnostics](../scripts/calendar_diagnostics.py) were
chosen after scoring. With no normalization at all, matching the literal
answer string and an annotated source rose from 6 to 19. All 29 gains
on the primary measure cited a message with a hint. This shows how a
reader can use calendar calculations on retrieved text. It gives no
estimate of transfer to other readers or types of question.

Of the **278 misses** with hints, the first six messages contained no
annotated source on 112 questions. On the remaining 166, the reader got
the citation alone on 127, the answer alone on two, and neither on 37.
Exact matching can reject acceptable paraphrases. An unlisted source may
also support an answer.

Expanding the original Balanced list to 12 would increase the number of
questions with at least one annotated source from 208 to 225. The full
retrieved lists cover 252. Those are retrieval counts only. We did not
send longer prompts to the reader.

A [follow-up comparison](RETRIEVAL_ANSWERS.md) kept six messages and
calendar hints while varying retrieval. Balanced scored 42 and Dialogue
scored 38. The reader still missed the answer on 125 questions where
Dialogue produced a matching citation.

A [second-reader study](PERIOD_ANSWERS.md) tested a check after the
reader answered. When it copied the message date but the source described
a period, the agent could review a less precise reading. The original
prompts and citation numbers stayed fixed.

## How it works

A message on 1 March 2024 says a shipment reached the dock yesterday.
Another message on 27 February says the shipment left the depot yesterday.
An agent needs two different calendar dates, even when it reads the messages
together weeks later.

```sh
cargo run --locked -p spectral --example cited_answer
```

The example opens a temporary brain, delivers two memories, and checks a
fixed reply before recording use. Its numbered context looks like this.

```text
[1] 1 March 2024 | Cobalt shipment reached the dock yesterday. [Calendar: yesterday = 29 February 2024]
[2] 27 February 2024 | Cobalt shipment left the depot yesterday. [Calendar: yesterday = 26 February 2024]
```

After an [agent turn](AGENT_TURN.md), call
`brain.cited_context(&turn.receipt, clearance, 6, CalendarMode::WithHints)`.
Use the caller's authorized clearance. The method loads the requested
prefix from the delivery ledger and checks the live records. A missing,
revised, voided or hidden source fails the read. Silently dropping it could
make a later citation point to the wrong memory. Rebuild the context if
permissions or records change. A copy already sent to a model cannot be
revoked.

Pass `context.text()` as untrusted evidence and keep the same context
until the reply is checked. `context.source(number)` returns the delivered
record for a one-based number. Zero and out-of-range numbers return
`None`. Check whether the record actually supports the answer. Only an
explicit `record_turn_outcome` reports use to the brain. The
[integration tests](../crates/spectral/tests/calendar_context.rs) cover
deferred delivery, restart, revision, scope, deletion and duplicate feedback.

For a reply that may cite a neighboring message, use
[`deliver_cited_dialogue`](AGENT_TURN.md) when preparing the turn. Its
numbering follows the actual dialogue order. A neighbor can support an
answer without receiving credit or reinforcing its anchor.

`CalendarMode::Recorded` is the default. Only opt into hints if the
content's observation time represents when the statement was made. For
imports, preserve that date and the intended calendar day. An ingestion
timestamp can shift every calculation. The rules recognize selected
English phrases, keep month and year precision, skip ambiguous weekdays
and weekends, and leave undated text alone. Quoted speech can have a
different time frame. A hint is arithmetic on a phrase, never proof of
when an event occurred. No model is required on the memory path.

## What the experiment measures

On 15 December 2026 we took all 320 temporal questions in the pinned
[1,438-question LoCoMo retrieval replay](EVIDENCE.md). Each condition saw
the same first six Balanced messages in the same order with the same
speaker, text, session day and question. The Rust renderer received only
the six dated texts. It added hints for 155 questions. The other 165 pairs
shared one reply each, giving 475 distinct prompts. This isolates the
rendering step on frozen retrieval results. It does not measure the
combined effect of graph history, reviews, recognition and episodes.

Ollama 0.40.18 ran MiniCPM5-2B Q4_K_M locally with temperature zero,
seed 77, a 2,048-token context and a maximum of 48 output tokens.
The [reader](../scripts/calendar_answers.py) alternated condition order.
It asked for a short answer and one message number. Neither gold answers
nor gold IDs went to the model. No model judged the responses.

The [scorer](../scripts/calendar_score.py) requires an exact normalized
answer and a number pointing to any annotated source. A single matching
source does not establish entailment or completeness. The scorer accepts
equivalent date spellings at equal precision. It gives no partial credit
for a year inside a full date. Invalid and unfinished replies and unknown
answers stay in the denominator. The local plan preceded answer generation.
We had examined the corpus and retrieval results previously. This is an
exploratory component test with one reader, outside the official LoCoMo
scoring protocol.

## Reproduce the scores without a model

Use Python 3.10 or later from the repository root. If the original data
is already available, skip the download. The archive contains the pinned
retrieval IDs, calendar suffixes, short model replies and per-question
decisions. The scorer reconstructs the prompts from the corpus and checks
the request hashes. It reads labels independently of the saved decisions.

```sh
mkdir -p bench-output/calendar
curl -fLsS https://raw.githubusercontent.com/snap-research/locomo/3eb6f2c585f5e1699204e3c3bdf7adc5c28cb376/data/locomo10.json -o bench-output/locomo10.json
python3 -m zipfile -e docs/assets/calendar-answers.zip bench-output/calendar
python3 -B scripts/calendar_score.py \
  --corpus bench-output/locomo10.json --rows bench-output/calendar/locomo-rows.jsonl \
  --annotations bench-output/calendar/annotations.json \
  --predictions bench-output/calendar/predictions.jsonl \
  --output bench-output/calendar/check.json --details bench-output/calendar/check.jsonl
cmp docs/calendar-answer-results.json bench-output/calendar/check.json
cmp bench-output/calendar/details.jsonl bench-output/calendar/check.jsonl
python3 -B scripts/calendar_diagnostics.py --corpus bench-output/locomo10.json
```

## Run the local reader again

Keep the original archive unchanged. Start Ollama on loopback with the
model tag and digest pinned in the reader. The script checks the local
model inventory and sends prompts only to 127.0.0.1. The new predictions
file doubles as a resume log. Choose an unused path for an independent
run. Hardware and inference software can change generated replies.

```sh
cargo build --release --locked --no-default-features -p spectral --example calendar_evidence
python3 -B scripts/calendar_answers.py \
  --corpus bench-output/locomo10.json --rows bench-output/calendar/locomo-rows.jsonl \
  --renderer target/release/examples/calendar_evidence \
  --predictions bench-output/calendar/fresh.jsonl
python3 -B scripts/calendar_score.py \
  --corpus bench-output/locomo10.json --rows bench-output/calendar/locomo-rows.jsonl \
  --renderer target/release/examples/calendar_evidence \
  --predictions bench-output/calendar/fresh.jsonl --output bench-output/calendar/fresh.json
```
