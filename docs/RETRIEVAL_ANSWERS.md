# Do neighboring messages help the reader answer?

**16 December 2026.** On 320 temporal LoCoMo questions, Spectral
Dialogue returned **38 correct answers with a matching citation**, compared
with **36 for BM25 with neighbors**. The difference was +0.625 percentage
points. The paired 95% interval across conversations ran from −2.99 to
+3.97 points. This result leaves an advantage for either method plausible.

Spectral Balanced had the highest observed count, 42. It remains the
default. At this six-message budget, adding neighbors displaced some
useful direct hits. Keep dialogue available when the reply to a retrieved
message matters, and check whether the reader can still see the evidence
it needs.

[Full results](retrieval-answer-results.json) ·
[Reader replies and question-level scores](assets/retrieval-answers.zip) ·
[Frozen rankings](assets/calendar-answers.zip) ·
[Experiment plan](internal/RETRIEVAL_ANSWER_PROTOCOL.md)

## Results with the same calendar hints

Each count is out of 320. “Support in six” means at least one annotated
message reached the prompt. “Citation” means the reader pointed to such a
message, even if its answer was wrong. The last two columns show the
joint measure and mean prompt token count.

| Ranking | Support in six | Citation | Exact answer | Exact without citation match | Exact with citation match | Tokens |
|---|---:|---:|---:|---:|---:|---:|
| SQLite BM25 | 199 | 159 | 42 | 5 | 37 | 388.46 |
| BM25 with neighbors | 209 | 165 | 39 | 3 | 36 | 388.94 |
| Spectral Balanced | 208 | 169 | 48 | 6 | 42 | 404.04 |
| Spectral Dialogue | 199 | 163 | 43 | 5 | 38 | 401.11 |

The first row below was the planned comparison. The other three are
secondary. Wins and losses are for the first named method. Intervals
measure percentage point differences in exact answers with a citation
match. All four intervals include zero.

| Comparison | Wins | Ties | Losses | Change in points | 95% interval |
|---|---:|---:|---:|---:|---:|
| Dialogue vs BM25 with neighbors | 13 | 296 | 11 | +0.625 | −2.99 to +3.97 |
| Dialogue vs Balanced | 4 | 308 | 8 | −1.250 | −2.73 to +0.32 |
| BM25 with neighbors vs BM25 | 9 | 301 | 10 | −0.313 | −3.56 to +2.56 |
| Balanced vs BM25 | 10 | 305 | 5 | +1.563 | −1.58 to +4.56 |

Dialogue led BM25 with neighbors in five conversations, tied in three
and trailed in two. One Dialogue reply hit the output limit. One BM25
with neighbors reply cited an out-of-range number. Both counted as
misses on the joint measure. The unknown counts were 90 for Dialogue,
92 for BM25 with neighbors, 80 for Balanced and 94 for BM25.

## Where answers were lost

These diagnostics were selected after scoring. The primary comparison
and grading rules stayed fixed.

- **Evidence displaced.** Compared with Balanced, Dialogue gained
  coverage on six questions and lost it on 15. One of its four new
  correct cited answers came from newly available support. Three of
  its eight losses coincided with the loss of all annotated support.
  On the other five losses, both rankings had an annotated source.
- **Evidence available.** Dialogue retrieved at least one annotated
  message in 199 cases. Of these, 38 passed both checks, 125 matched
  the citation alone, two matched the answer alone and 34 matched
  neither. More retrieval coverage alone cannot address the 125
  citation matches with a different answer.
- **Answer format.** Of 133 references that normalized to a standalone
  date, month with year, or year, Dialogue passed both checks on 37.
  Of the other 187 references, it passed on one. Those strings include
  relative periods, durations and dates inside longer phrases. Even
  “in 2023” and “2023” differ under the frozen scorer. This breakdown
  cannot distinguish temporal reasoning errors from valid alternative
  wording. A separate test of precision and interval agreement would
  need its own rules fixed before scoring.

The [larger retrieval replay](EVIDENCE.md) gave Dialogue more cited turns
than Balanced across question types with up to 40 messages and 6,000
bytes. Here we used six messages and temporal questions only. The two
experiments measure different outcomes. The [selection speedup](DIALOGUE_BUDGET.md)
preserved every saved retrieval row.

The [period review](PERIOD_ANSWERS.md) next checked whether a reader
copied a message date into an event answer. It reused these replies and
also ran a second reader on Balanced. The original scores above remain
the baselines.

## What changed for the reader

A [later run](REPLY_RANKING.md) prioritized replies within the existing
Dialogue pool. MiniCPM cited an annotated source on 182 questions,
up from 163. The joint score rose from 38 to 39.

The [local plan](internal/RETRIEVAL_ANSWER_PROTOCOL.md) fixed the primary
comparison before generating the new replies. All four rankings came
from the same [retrieval replay](EVIDENCE.md). Two used Spectral Balanced
or SQLite FTS5 BM25 alone. The other two interleaved the same neighboring
turns rule with each ranking. Each reader request contained the first six
messages in its own order, with speaker, recorded day, text and optional
calendar calculations. All four rankings used the same hint rule. The
message count was fixed. The byte and token counts could differ.

This experiment includes all 320 temporal questions with resolvable
sources in the 1,438-question replay. The corpus and earlier results
were known. We used the [calendar experiment](CALENDAR_ANSWERS.md)
instructions and model, MiniCPM5-2B Q4_K_M on local Ollama 0.40.18, with
temperature zero, seed 77, 2,048 context tokens and up to 48 output tokens.
The [reader](../scripts/retrieval_answers.py) rotated ranking order by
question. Of 1,280 requests, 1,264 were distinct. The pinned archive
supplied 320 matching replies, and 944 new requests ran locally. Only
identical full request hashes shared a reply. The renderer saw dated
texts and the reader saw the rendered evidence and question. Neither
received a reference answer or annotated source ID.

The [scorer](../scripts/retrieval_score.py) resolves the cited number
against the six source IDs selected for that question and ranking, even
when the reply is shared. A hit requires an exact answer after
[normalization](../scripts/calendar_score.py) and a citation to at least
one annotated source. Unknowns and malformed replies count as misses.
The citation measure checks overlap with human annotations. It cannot
establish whether every claim follows from the cited text. An unlisted
message can also contain support. Exact match can miss valid paraphrases.

The intervals use paired resampling of the ten conversations with
replacement, drawing ten groups each time and recomputing the difference
across their questions. The scorer uses 10,000 draws with seed 77.
The JSON also reports exact two-sided McNemar values, which assume
independent questions. Questions within a conversation can be related.
Treat this as exploratory evidence for one reader on a known slice,
without an official LoCoMo ranking.

## Verify the results without a model

Start with the pinned [LoCoMo file](EVIDENCE.md#reproduction) at
`bench-output/locomo10.json`. The retrieval archive contains raw replies,
request hashes, the calendar suffixes and per-question decisions.
The earlier archive supplies the frozen ranking IDs. These steps use
Python 3.10 or later and a fresh output directory.

```sh
mkdir -p bench-output/answers
unzip docs/assets/calendar-answers.zip locomo-rows.jsonl -d bench-output/answers
unzip docs/assets/retrieval-answers.zip -d bench-output/answers
python3 -B scripts/retrieval_score.py \
  --corpus bench-output/locomo10.json --rows bench-output/answers/locomo-rows.jsonl \
  --predictions bench-output/answers/predictions.jsonl \
  --annotations bench-output/answers/annotations.json \
  --output bench-output/answers/check.json --details bench-output/answers/check.jsonl
cmp docs/retrieval-answer-results.json bench-output/answers/check.json
cmp bench-output/answers/details.jsonl bench-output/answers/check.jsonl
python3 -B scripts/test_retrieval_answers.py
```

## Verify the live path or generate fresh replies

The first check loads a temporary brain for each conversation and runs the
public [turn API](AGENT_TURN.md). It checks all 1,920 citation positions
against the saved retrieval order, verifies date and message rendering,
checks anchor IDs and feedback eligibility, and requires zero use events.
It needs no running reader.

```sh
cargo build --release --locked --no-default-features -p spectral \
  --example evidence_replay --example calendar_evidence
python3 -B scripts/check_dialogue_citations.py \
  --corpus bench-output/locomo10.json --rows bench-output/answers/locomo-rows.jsonl \
  --binary target/release/examples/evidence_replay
```

Fresh inference requires the pinned reader and model installed locally.
The script contacts only the loopback service. Reusing the same new
output path resumes completed requests. With a fresh file and no seed
cache, all 1,264 distinct requests run again. Generation may vary across
machines even with the same seed. The saved replies support exact rescoring.

```sh
python3 -B scripts/retrieval_answers.py \
  --corpus bench-output/locomo10.json --rows bench-output/answers/locomo-rows.jsonl \
  --renderer target/release/examples/calendar_evidence \
  --predictions bench-output/answers/fresh.jsonl
python3 -B scripts/retrieval_score.py \
  --corpus bench-output/locomo10.json --rows bench-output/answers/locomo-rows.jsonl \
  --renderer target/release/examples/calendar_evidence \
  --predictions bench-output/answers/fresh.jsonl --output bench-output/answers/fresh.json
```
