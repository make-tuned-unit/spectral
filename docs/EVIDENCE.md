# Did Spectral retrieve the evidence?

[Explore all 1,682 scored questions](assets/evidence.html) ·
[LoCoMo results](locomo-evidence.json) · [QMSum results](qmsum-evidence.json)

[Conversation search](CONVERSATION_SEARCH.md) has since found more evidence
than Dialogue on four held-out sets and is now recommended for conversations.

The [meeting passage experiment](MEETING_PASSAGES.md) follows up on
the missed QMSum passages with a model trained on separate meetings.

**15 December 2026.** Including surrounding dialogue helped recover brief
answers to questions. In meetings it also cost coverage of distinct passages.
A plain text search given the same surrounding turns performed about as well.
Balanced remains the default.

The [dialogue timing study](DIALOGUE_BUDGET.md) reproduced all 1,682
scored rows after changing how early selection can stop. A separate
delivery check also verified the first six citations for every temporal
LoCoMo question in this set.

In a [six-message answer comparison](RETRIEVAL_ANSWERS.md) on the 320
temporal questions, Dialogue produced 38 correct answers with a matching
citation, compared with 36 for BM25 with neighbors and 42 for Balanced.
The differences were inconclusive.

In a [follow-up with six messages](REPLY_RANKING.md), using speaker
names, recognition keys and reply links raised LoCoMo citation recall
from 43.34% to 54.78%. The larger context results below use the original
ordering and a different message limit.

The reader gets only the speaker-labelled transcript and the questions.
We compare its returned source IDs with the datasets' annotations. No model
generated or graded answers. These numbers measure evidence available to an
agent. They cannot establish whether the agent would answer correctly.

The [calendar experiment](CALENDAR_ANSWERS.md) takes the first six Balanced
sources for each temporal LoCoMo question and checks both the answer and
the source a local reader cites.

## Conversations

[LoCoMo](https://github.com/snap-research/locomo/tree/3eb6f2c585f5e1699204e3c3bdf7adc5c28cb376/data)
contains ten long conversations. We scored 1,438 questions with 2,132
question–turn citations. A question is complete only when the returned
context includes every one of its cited turns. A zero means it includes none.

| Method | Cited turns found | Recall | Complete questions | Zeros | Mean bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| SQLite BM25 | 1,331 | 62.43% | 928 | 332 | 5,459 |
| Spectral Balanced | 1,336 | 62.66% | 927 | 328 | 5,508 |
| BM25 with nearby turns | 1,491 | 69.93% | 1,052 | 209 | 5,495 |
| Spectral Dialogue | 1,495 | 70.12% | 1,052 | 213 | 5,544 |

Dialogue recovered more citations than Balanced for **203 questions**,
fewer for **61**, and the same count for 1,174. Its net gain was 159
citations, or 7.46 percentage points. The 95% bootstrap interval was
+5.63 to +9.54 points. All ten conversations gained citations in aggregate.

Against BM25 with nearby turns, Dialogue gained just four citations.
The interval for that difference was −0.30 to +0.71 points. These data
give little reason to prefer one ranker on this task. The useful change
is how we spend the available space around each match.

| Question type | Questions | Citations | Balanced | Dialogue | Dialogue complete |
| --- | ---: | ---: | ---: | ---: | ---: |
| Single-hop | 840 | 893 | 75.48% | 88.35% | 739 |
| Temporal | 320 | 374 | 72.73% | 75.13% | 244 |
| Multi-hop | 278 | 865 | 45.09% | 49.13% | 69 |

**The hardest cases remain hard.** Dialogue assembled all cited evidence
for only 69 of 278 multi-hop questions. The report opens on cases where
Dialogue lost citations so those failures are easy to inspect.

### Which questions count?

Of 1,986 questions, we excluded 446 adversarial and 96 open-domain items
because this test concerns sources in the conversation. Six further questions
had at least one citation that could not be resolved to a nonempty turn.
We set aside the entire question in each case. The [summary](locomo-evidence.json)
lists all six IDs. Each cited dialogue ID counts once per question.
An occurrence in the right session with the wrong ID gets no credit.

Earlier Spectral work used this dataset. The historical
[turn-label analysis](internal/r19-locomo-turn-labels-2026-08-08.md) also
reported 1,438 questions, but the membership differs. It filtered on
nonempty string answers and counted partially resolvable citations.
This replay ignores the answer field entirely. Direct comparisons with that
older run would mix different samples, representations and retrieval limits.

## Transfer to meeting transcripts

We applied the same policy and budget to the
[QMSum test split](https://github.com/Yale-LILY/QMSum/tree/83d7768c1f2b4dfeb091385d3dc7e239b8e5bb7e/data/ALL).
All 244 specific queries across 35 meetings have relevant passages. The 37
general queries describe whole meetings and have no passage labels.

A passage counts as reached if the method returns **any** turn inside it.
Coverage counts the distinct turn positions retrieved within the union of
each query's annotated spans, with both endpoints included. A long passage
can have high reach and low coverage. No single turn necessarily answers the
query. These percentages have different meanings from the LoCoMo numbers.

| Method | Passage turns / 13,322 | Coverage | Passages reached / 286 | Queries with zero | Mean bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| SQLite BM25 | 1,197 | 8.99% | 257 | 19 | 5,544 |
| Spectral Balanced | 1,199 | 9.00% | 259 | 17 | 5,601 |
| BM25 with nearby turns | 1,593 | 11.96% | 242 | 27 | 4,839 |
| Spectral Dialogue | 1,602 | 12.03% | 249 | 23 | 4,942 |

Dialogue recovered 403 more passage turns than Balanced, with a 95%
bootstrap interval of +2.30 to +4.00 percentage points. But it reached
**ten fewer distinct passages**. Only 209 queries reached all their
passages, down from 219. Use Balanced when breadth matters more than
reading the exchange around each hit.

## Ordered recognition controls

For a separate source attribution test, split each session into consecutive
nonoverlapping groups of five, leaving out incomplete groups. Give
`Brain::recognize_sequence` four verbatim turns and request one follow-up.
Check all five returned source IDs. Repeat after swapping the two middle
inputs, and count any match as a claim.

| Corpus | Correct source and next turn | Wrong | Abstained on original | Claims after swap |
| --- | ---: | ---: | ---: | ---: |
| LoCoMo | 1,064 / 1,064 | 0 | 0 | 0 / 1,064 |
| QMSum | 4,128 / 4,128 | 0 | 0 | 0 / 4,128 |

These controls exercise the byte-verified sequence API on stored transcripts.
They say nothing about paraphrases, real-world false-positive rates or
whether a past event will recur. Open-ended or adversarial QA abstention
was outside this experiment.

## Using dialogue recall

Save each turn under its own key with a shared episode ID and ordered
observation times. For a read without delivery or reinforcement, use

```rust
use spectral::{Brain, RecognitionContext, Visibility};

let brain = Brain::open("./my-brain")?;
let context = RecognitionContext::empty();
let turns = brain.recall_dialogue("Which ferry did we take?", Visibility::Team,
                                  &context, 40, 6000)?;
for turn in turns {
    println!("{} via {:?}  {}", turn.memory.key, turn.via, turn.memory.content);
}
# Ok::<(), spectral::Error>(())
```

The first two eligible hits get priority. Then Dialogue considers the
visible turn before and after the top hit. It repeats with the next two
hits and the second anchor, and so on. The first occurrence of each ID
wins. A turn selected as context carries its anchor memory ID in `via`.
An oversized anchor can still supply an eligible neighbor. Direct hits
have `via: None`. Results are in selection order.

The [store](../crates/spectral-ingest/src/sqlite_store/encounter/dialogue.rs)
rechecks visibility, ID, key, bytes and observation cutoff before using
a hit. It reads the visible timeline in a single SQLite snapshot.
A tied time cannot establish a unique neighboring position. Undated
episodes or episodes exceeding 2,048 visible records lose their expansion.
Direct records need valid observation times. A cutoff limits returned rows,
while ranking uses the current index. This API does not reconstruct previous
versions, exclude the active session or issue a turn receipt.

## Reproduction

Run from the project root with stable Rust, Python 3.10 or newer and curl.
Both inputs are pinned to upstream commits. The scorer checks the exact
SHA-256 of each input before starting. The only downloads are the public
datasets and build dependencies. No model weights, accounts or API keys
are needed.

```sh
mkdir -p bench-output
curl -fLsS https://raw.githubusercontent.com/snap-research/locomo/3eb6f2c585f5e1699204e3c3bdf7adc5c28cb376/data/locomo10.json -o bench-output/locomo10.json
curl -fLsS https://raw.githubusercontent.com/Yale-LILY/QMSum/83d7768c1f2b4dfeb091385d3dc7e239b8e5bb7e/data/ALL/jsonl/test.jsonl -o bench-output/qmsum.jsonl

python3 scripts/evidence_replay.py bench-output/locomo10.json \
  --save-predictions bench-output/locomo-predictions.jsonl \
  --rows bench-output/locomo.jsonl --check docs/locomo-evidence.json
python3 scripts/evidence_replay.py bench-output/qmsum.jsonl \
  --save-predictions bench-output/qmsum-predictions.jsonl \
  --rows bench-output/qmsum-results.jsonl --check docs/qmsum-evidence.json
python3 scripts/evidence_report.py --check bench-output/locomo.jsonl bench-output/qmsum-results.jsonl
python3 -B scripts/test_evidence_replay.py
```

For a scoring-only audit, use `--score-only` with the saved predictions
instead of `--save-predictions`. This needs only Python and the pinned
file. It checks the recorded selections against the dataset without
building the library or running retrieval again.

The [Rust reader](../crates/spectral/examples/evidence_replay.rs) ingests
one temporary brain per history using `remember_with`, then reopens it
read-only. The [Python scorer](../scripts/evidence_replay.py) sends only
ordered sessions and question text. It withholds answers, citation IDs,
category labels and passage boundaries. Both rankers index the same
speaker prefix and text. Memory keys are hashes of ordinal positions.
LoCoMo uses the session clock as UTC. QMSum uses a fixed synthetic epoch
for each meeting and preserves speaker-only turns. Each position advances
one second. The query clock is one second past the final observation.

The baseline is an independent SQLite FTS5 table using Porter stemming,
the brain's unexpanded query terms joined with OR, and row order to break
ties. Balanced runs the public `recall_with` path. Each method starts with
up to 40 direct candidates. Each returned turn costs its UTF-8 content
length plus one newline. Oversized turns are skipped. The hard limits
are 40 turns and 6,000 bytes. Actual consumption varies. The scorer checks
the native Dialogue selection against a separate implementation and
applies that same expansion to BM25.

For each difference the scorer resamples whole histories with replacement
10,000 times using seed 421. Both methods see the same resampled histories.
It recomputes the pooled difference and takes the 2.5th and 97.5th
percentiles. Ten LoCoMo histories provide limited information about new
users. These intervals describe sensitivity to the sampled histories.

Two clean runs reproduced every scored question's ordered source IDs.
`--check` compares the metrics and a digest of the full per-question rows.
The dashboard contains IDs and hit indicators, with no transcript text.
The local runs used the cached Rust workspace with optional neural and
unrelated benchmark dependencies omitted because registry DNS was unavailable.
No production manifests changed. An independent run using the full lockfile
is still outstanding.
