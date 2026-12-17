# Choosing six replies from a conversation

**16 December 2026.** On 1,438 LoCoMo questions, Spectral recovered
**1,168 of 2,132 cited messages** in six positions, up from 924 with
the previous Dialogue order. The gain was **11.44 percentage points**
with a paired 95% interval of +9.86 to +13.14. Every conversation gained
citations in aggregate. Of the 1,438 questions, 249 gained evidence,
24 lost evidence and 1,165 tied.

The strongest result is about selecting replies. Starting with BM25 and
applying the same selector recovered 1,188 messages. The two starting
rankings are too close to declare a winner. The reader also showed a
limit to the benefit of better retrieval. MiniCPM cited an annotated
message on 19 more temporal questions but gained only one exact answer
with a matching citation.

The [source time study](SOURCE_TIMES.md) holds the six Combined messages
fixed and measures what changes when the reader can select the event
time attached to its citation.

For short multiparty conversations, [LocalIdf](SCENE_RETRIEVAL.md)
improved the first message on a reserved FriendsQA split. Combined
still recovered more cited messages in every LoCoMo conversation.

[Retrieval plan](internal/REPLY_RANKING_PROTOCOL.md) ·
[Reader plan](internal/REPLY_READER_PROTOCOL.md) ·
[All retrieval results](reply-ranking-results.json) ·
[Reader results](reply-answer-results.json)

## Using the selector

Use this option for short excerpts from speaker-labelled conversations.
For example, a question about a ferry can rank highly because it repeats
the search terms. The next message, “Yes, yesterday”, carries the date.
A linked reply can borrow part of the question's relevance even if
the question itself falls outside the final six.

```rust
use spectral::{turn::ReplyRanking, Brain, CalendarMode, TurnRequest, Visibility};

fn excerpt(brain: &Brain) -> Result<spectral::CitedContext, spectral::Error> {
    let request = TurnRequest::query("When did Kai sail on the ferry?", Visibility::Public);
    let (_evidence, context) = brain.prepare_turn(&request)
        .with_reply_ranking(ReplyRanking::Combined)
        .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
    Ok(context)
}
```

Keep the delivery as well when reporting [explicit use](AGENT_TURN.md).
The direct hit order and receipt stay unchanged. The context numbers
the final selection. A neighboring record retains its original `via`
link and never earns use credit. A text prefix cannot authenticate a
speaker. Visibility and time checks run before selection. The default
turn is unchanged.

The [selector](../crates/spectral/src/turn/replies.rs) uses the original
Dialogue pool, up to 40 messages under the requested byte limit for
short excerpts. It makes no second search. Each candidate starts with
weight 1 divided by 8 plus its zero-based position, meaning `1 / (8 + i)`.

* **Speaker** doubles the weight for the single named speaker, if
  unambiguous, and doubles it for a message ending without a question
  mark. Quoted speech, roles and mixed question statements can mislead it.
* **Content** uses Spectral's recognition keys, excluding the speaker
  prefix and the named speaker's keys. It multiplies the weight by
  `1 + 2 × coverage`, where coverage is the fraction of distinct query
  keys found. A later reply linked to a direct question takes the larger
  of its own coverage and half of that question's coverage.
* **Combined** applies both factors. Ties preserve the earlier position.
  A message can skip word matching if even full coverage would leave it
  outside the requested count. Its text remains available to a linked reply.

## Retrieval results

The prompt receives at most six messages with a combined ceiling of
6,000 bytes, counting one newline per message. Numbering, dates and hints
are separate. These are shorter excerpts than the [40-message study](EVIDENCE.md).
“Complete” requires all cited messages. “Zero” means none were found.
“First” counts questions with an annotated first message. MRR averages
the reciprocal rank of the first annotated message, with zero for a miss.

| LoCoMo order | Found | Recall | Complete | Zero | First | MRR | Mean bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| BM25 | 883 | 41.42% | 674 | 616 | 442 | 0.4027 | 833.2 |
| Balanced | 926 | 43.43% | 702 | 576 | 408 | 0.3968 | 893.3 |
| BM25 with neighbors | 997 | 46.76% | 777 | 517 | 442 | 0.4183 | 838.5 |
| Dialogue | 924 | 43.34% | 705 | 583 | 408 | 0.3875 | 889.0 |
| Speaker | 1,105 | 51.83% | 830 | 437 | 471 | 0.4570 | 954.8 |
| Content | 1,020 | 47.84% | 770 | 500 | 509 | 0.4581 | 932.4 |
| Combined | 1,168 | 54.78% | 872 | 391 | 591 | 0.5266 | 989.8 |

Combined gained 2.95 points over Speaker alone [1.58, 4.20] and 6.94
over Content alone [5.64, 8.45]. It gained 8.02 points over BM25 with
neighbors [5.66, 10.36]. These comparisons share the same questions.

| Question type | Questions | Citations | Dialogue recall | Combined recall | Complete before → after |
|---|---:|---:|---:|---:|---:|
| Single-hop | 840 | 893 | 61.48% | 75.25% | 511 → 630 |
| Temporal | 320 | 374 | 55.35% | 63.90% | 181 → 210 |
| Multi-hop | 278 | 865 | 19.42% | 29.71% | 13 → 32 |

Two controls were added after inspecting the main results.

* **Match actual bytes.** For each question, skip messages that would
  exceed the previous Dialogue excerpt's actual size. No replacements
  beyond position six. Combined used five messages on average and
  retained 1,103 citations (51.74%), a gain of 8.40 points [6.66, 10.20].
* **Change the starting search.** Applying Combined to BM25 with neighbors
  reached 55.72%. Spectral's own search followed by Combined trailed it
  by 0.94 points [−2.09, +0.25]. The same independent construction of
  the original Dialogue pool reproduced the live selection.

### Transfer to QMSum

The same settings ran on 244 specific questions in 35 meetings.
Coverage counts selected turns within the union of annotated passages.
Reaching a passage needs only one turn. Both metrics matter because a
long passage can contain many nearby turns.

| Order | Turns / 13,322 | Passages / 286 | Questions with zero | First | MRR |
|---|---:|---:|---:|---:|---:|
| BM25 | 400 | 202 | 59 | 105 | 0.5460 |
| Balanced | 399 | 201 | 56 | 90 | 0.5159 |
| BM25 with neighbors | 457 | 179 | 75 | 105 | 0.5228 |
| Dialogue | 436 | 181 | 74 | 90 | 0.4857 |
| Speaker | 416 | 187 | 69 | 90 | 0.4905 |
| Content | 444 | 192 | 65 | 106 | 0.5421 |
| Combined | 454 | 197 | 63 | 96 | 0.5220 |

Combined reached 16 more passages than Dialogue. The change in turn
coverage was +0.14 points [−0.03, +0.33]. With the stricter matched
byte budget, Combined fell to 404 turns, **−0.24 points** [−0.40, −0.12].
BM25 with the reply selector covered 464 turns and reached 192 passages.
Plain BM25 reached the most distinct passages. The LoCoMo improvement
does not transfer consistently to meetings.

## Did better sources improve the answer?

We made 320 fresh requests to MiniCPM5-2B Q4_K_M using the
[earlier settings](RETRIEVAL_ANSWERS.md). Every new request differed
from the archived ones. The four controls reuse the frozen replies.
The same calendar renderer and exact normalized answer scorer apply to
every order. “Joint” requires an exact answer with a citation to an
annotated message. “Reviewed” applies the optional [event check](EVENT_DATES.md)
after the raw comparison. Each count is out of 320.

| Order | Support in six | First | Citation | Exact | Joint | Reviewed | Unknown | Mean prompt tokens |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| BM25 | 199 | 124 | 159 | 42 | 37 | 59 | 94 | 388.46 |
| Balanced | 208 | 91 | 169 | 48 | 42 | 63 | 80 | 404.04 |
| BM25 with neighbors | 209 | 124 | 165 | 39 | 36 | 58 | 92 | 388.94 |
| Dialogue | 199 | 91 | 163 | 43 | 38 | 62 | 90 | 401.11 |
| Combined | 228 | 137 | 182 | 44 | 39 | 63 | 72 | 422.65 |

The planned comparison against Dialogue gained **11 joint matches and
lost 10**, a net +0.31 points [−1.87, +2.41]. Citation matches gained
5.94 points [2.47, 9.59]. Both orders had one invalid reply. BM25 with
neighbors had one citation outside the prompt. These remain in the
denominator. Balanced still had the highest raw joint count.

Looking at the failures afterwards, Combined brought evidence into reach
on 32 questions and displaced it on three. Of those 32 new opportunities,
22 received an annotated citation and four passed the joint check. All
ten lost joint matches still had evidence in the prompt. With Combined,
143 replies cited an annotated message but missed the answer. This
includes possible wording differences as well as wrong dates. An
annotated source alone cannot prove that the answer follows from it.

## Cost of a live turn

Each of the 1,986 LoCoMo requests ran in both modes on the same brain.
This timing includes even the questions excluded from quality scoring.
We alternated which mode ran first and inverted the order on a fresh
run. The timer covers planning, search, source selection, receipt creation
and calendar rendering. It excludes import, validation and generation.
The last column is the median of paired differences in milliseconds.

| Implementation | Run | Dialogue median / p95 (ms) | Combined median / p95 (ms) | Added (ms) |
|---|---|---:|---:|---:|
| Exhaustive matching | First | 1.104 / 2.386 | 1.416 / 3.170 | 0.300 |
| Exhaustive matching | Reversed | 1.081 / 2.137 | 1.380 / 2.519 | 0.295 |
| Skip outscored candidates | First | 1.079 / 2.237 | 1.311 / 1.830 | 0.224 |
| Skip outscored candidates | Reversed | 1.093 / 2.065 | 1.325 / 1.829 | 0.230 |

This is a shared Apple Silicon host. Runs of the two implementations
were sequential. Treat small differences and tail latency cautiously.
The current selector still added time on 1,880 and 1,876 requests.
The [timing records](assets/reply-timing.zip) include both orders on
each query. The current implementation ships with the early cutoff.

## Interpretation

Both datasets were familiar during development. This measures a local
six-message retrieval task and a local reader on one subset. It gives
no independent leaderboard result. The comparisons use 10,000 paired
resamples of whole conversations or meetings. The [retrieval scorer](../scripts/reply_replay.py)
uses seed 421 and the [answer scorer](../scripts/reply_score.py) uses
seed 77. Retrieved source IDs are checked against the original replay.
Only the scorer sees relevance labels. All readings are advisory and no
feedback is awarded during replay.

The release tests used nine core crates with cached dependencies. The
registry was unavailable. The external benchmark crates, Criterion and
optional FastEmbed were excluded from that build. The tested Rust files
match the working tree.

## Reproduce without a model

Use Python 3.10 or later, the [pinned transcript files](EVIDENCE.md#reproduction)
and a fresh output directory. The [retrieval archive](assets/reply-ranking.zip)
contains source positions, independent controls and per-question grades.
The [answer archive](assets/reply-answers.zip) contains the new replies,
calendar suffixes, date decisions and grades. Both exclude transcript text.

```sh
d=$(mktemp -d)
unzip docs/assets/reply-ranking.zip -d "$d"
unzip docs/assets/reply-answers.zip -d "$d"
unzip docs/assets/reply-timing.zip -d "$d"
unzip docs/assets/calendar-answers.zip locomo-rows.jsonl -d "$d"
unzip docs/assets/retrieval-answers.zip annotations.json predictions.jsonl -d "$d"
python3 -B scripts/reply_replay.py --locomo bench-output/locomo10.json \
  --qmsum bench-output/qmsum.jsonl --runs "$d" --output "$d/support.json" \
  --details "$d/new-details.json"
cmp docs/reply-ranking-results.json "$d/support.json"
cmp "$d/reply-details.json" "$d/new-details.json"
python3 -B scripts/reply_score.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --ranks "$d/locomo.ranks" --notes "$d/reply-notes.json" \
  --previous "$d/predictions.jsonl" --annotations "$d/annotations.json" \
  --predictions "$d/reply-model.jsonl" --checks "$d/reply-checks.json" \
  --output "$d/answers.json" --details "$d/new-grades.json"
cmp docs/reply-answer-results.json "$d/answers.json"
cmp "$d/reply-grades.json" "$d/new-grades.json"
python3 -B scripts/test_reply_replay.py
```

For fresh retrieval, timing and date checks, build the release examples.
The timing command expects the new rankings to exist. Replace
`--checks "$d/reply-checks.json"` above with
`--binary target/release/examples/period_check` to rerun the date rules.

```sh
cargo build --locked --release --no-default-features -p spectral \
  --example evidence_replay --example calendar_evidence --example period_check
python3 -B scripts/reply_replay.py --locomo bench-output/locomo10.json \
  --qmsum bench-output/qmsum.jsonl --runs "$d/fresh" --output "$d/live.json" \
  --binary target/release/examples/evidence_replay
cmp docs/reply-ranking-results.json "$d/live.json"
python3 -B scripts/reply_timing.py --corpus bench-output/locomo10.json \
  --binary target/release/examples/evidence_replay --runs "$d/fresh" \
  --output "$d/timing.json"
```

For new inference, use the pinned local Ollama version and model from
the [reader study](RETRIEVAL_ANSWERS.md). The command resumes from a
partial predictions file. Score the new predictions separately. Generation
can vary even with a fixed seed.

```sh
python3 -B scripts/reply_answers.py --corpus bench-output/locomo10.json \
  --rows "$d/locomo-rows.jsonl" --ranks "$d/locomo.ranks" \
  --previous "$d/predictions.jsonl" --renderer target/release/examples/calendar_evidence \
  --notes "$d/reply-notes.json" --predictions "$d/fresh-reader.jsonl"
```
