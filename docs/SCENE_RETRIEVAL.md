# Which message contains the answer?

**16 December 2026.** On a reserved split of [Emory's FriendsQA](https://github.com/emorynlp/FriendsQA),
Spectral put an answer-bearing message first on **647 of 1,201 questions
(53.87%)**. Its earlier Combined selector reached 601 (50.04%). Plain
BM25 reached 567 (47.21%). The new option, `LocalIdf`, gives recognition
keys more weight when they occur in fewer messages in the current
conversation excerpt.

Applying the same selector to BM25 gave 643 first hits. The four-hit
difference between the two starting orders is inconclusive. **The best
evidence of lift is for the selector.** It helped in short multiparty
scenes but lost evidence in every LoCoMo conversation. Defaults stay
unchanged.

The [answer extraction follow-up](SCENE_ANSWERS.md) tested the first
retrieved message with a local reader and Emory's own scorer. The 46
additional first hits over Combined yielded five net exact answers.
The [citation selection study](CITATION_CHOICE.md) compared the
messages after delivery and chose an annotated message 710 times,
up from 647 using the original first message.

[Plan and frozen method](internal/SCENE_RETRIEVAL_PROTOCOL.md) ·
[Scores and intervals](scene-results.json) ·
[Ranking and timing archive](assets/scene-retrieval.zip) ·
[Scorer](../scripts/scene_replay.py)

## What was measured

[FriendsQA](https://aclanthology.org/W19-5923/) asks for answer spans.
We use its annotated utterance positions to measure **retrieval**.
A hit means that at least one returned position contains an annotated
answer, including a speaker answer. Each question counts once regardless
of the number of alternatives. A miss has reciprocal rank zero. No reader
generated an answer. These scores cannot be compared to span extraction
exact match or F1.

We followed [the project's data loader](https://github.com/emorynlp/FriendsQA/blob/master/python/src/transformers/data/processors/friendsqa.py).
The episode ranges in the repository's README table disagree with its
filenames. We developed on [friendsqa_dev.json](https://github.com/emorynlp/FriendsQA/blob/master/dat/friendsqa_dev.json)
(136 scenes, episodes 23–25) and reserved [friendsqa_tst.json](https://github.com/emorynlp/FriendsQA/blob/master/dat/friendsqa_tst.json)
(113 scenes, episodes 21–22). We inspected counts and structure before
freezing the method. No episodes, scene transcripts or question IDs
overlap. On development the new method reached 627 first hits out of
1,182, up from 586 for Combined.

Each scene gets its own temporary brain. Every utterance gets a separate
position, full speaker labels and a synthetic clock for ordering. Only
question strings and ordered messages reach the ranker. We keep the same
6,000-byte source budget, 40-message pool limit and six-message output
as in [the earlier comparison](REPLY_RANKING.md). Plain BM25 uses
SQLite FTS5 with Porter stemming and the same base query terms. For
each starting order the scorer also builds a candidate pool with the
same adjacency policy. We check the selected positions against real
numbered deliveries and count every question.

## Results on the reserved split

| Method | Hit at 1 | Hit by 6 | Missed | MRR at 6 | Mean bytes |
|---|---:|---:|---:|---:|---:|
| BM25 | 567 | 933 | 268 | 0.5818 | 495.3 |
| BM25 with neighbors | 567 | 964 | 237 | 0.5865 | 488.6 |
| Balanced | 519 | 947 | 254 | 0.5659 | 511.2 |
| Dialogue | 519 | 967 | 234 | 0.5655 | 497.3 |
| Speaker | 521 | 941 | 260 | 0.5579 | 508.5 |
| Content | 608 | 978 | 223 | 0.6151 | 511.1 |
| Combined | 601 | 974 | 227 | 0.6107 | 519.8 |
| BM25 with Combined | 599 | 975 | 226 | 0.6116 | 511.3 |
| LocalIdf | **647** | 989 | 212 | 0.6379 | 512.6 |
| BM25 with LocalIdf | 643 | **994** | 207 | **0.6390** | 504.9 |

| Comparison against LocalIdf | First hits gained | First hits lost | Change in points | Paired 95% interval |
|---|---:|---:|---:|---:|
| Combined | 81 | 35 | +3.83 | +1.57 to +5.54 |
| Plain BM25 | 115 | 35 | +6.66 | +4.26 to +9.06 |
| BM25 with LocalIdf | 24 | 20 | +0.33 | −0.80 to +1.68 |

Against Combined, seven episodes gained first hits and one lost four.
At six positions we gained 40 questions and lost 25 (+1.25 points,
interval +0.50 to +2.10). Intervals use 10,000 paired resamples of
whole episodes with seed 213. The reserved file covers just eight
episodes from one series. These intervals cannot predict performance
across different dialogue collections.

After scoring, we found 16 question wordings also present in development
after folding case and punctuation. Excluding all 43 affected questions
left 1,158. First hits were 626 for LocalIdf, 580 for Combined and 549
for BM25. The primary results above keep all 1,201.

## When to use it

```rust
use spectral::{turn::ReplyRanking, Brain, CalendarMode, CitedContext, TurnRequest, Visibility};

pub fn conversation(brain: &Brain, query: &str) -> Result<CitedContext, spectral::Error> {
    let request = TurnRequest::query(query, Visibility::Public);
    let (_, context) = brain.prepare_turn(&request)
        .with_reply_ranking(ReplyRanking::LocalIdf)
        .deliver_cited_dialogue(6, 6000, CalendarMode::Recorded)?;
    Ok(context)
}
```

The [selector](../crates/spectral/src/turn/replies.rs) uses Spectral's
recognition keys, including words in speaker labels. A label is text,
never proof of identity. If a word appears in one of eight messages it
has weight four. If it appears in all eight it has weight one. Repeated
words in one message count once. Unseen words contribute nothing. With
no matches the Dialogue order stands.

For a query key present in `df` of `N` visible candidates the weight is
`1 + floor(log2(N / df))`. Let `W` be the total weight of distinct matched
query keys across the pool, and `M` the total in a particular message.
For a later statement linked to an earlier question, let `Q` be that
question's matched weight. Otherwise `Q` is zero. The priority at
zero-based position `i` is `(W + max(2M, Q)) / (8 + i)`, multiplied by
three for a question and four otherwise. Equal scores preserve order.
No extra retrieval, global term counts or inferred feedback are needed.
A neighbor retains its provenance even if its anchor leaves the excerpt.

### Transfer to familiar collections

| Collection and measure | Combined | LocalIdf |
|---|---:|---:|
| LoCoMo first hits in 1,438 questions | 591 | 542 |
| LoCoMo cited turns recovered out of 2,132 | 1,168 | 1,071 |
| QMSum first hits in 244 questions | 96 | 98 |
| QMSum evidence turns recovered out of 13,322 | 454 | 460 |
| QMSum spans touched out of 286 | 197 | 200 |

Use **Combined** for the earlier LoCoMo task. LocalIdf lost 4.55 points
of cited-turn recall (paired interval −5.94 to −3.33). QMSum changed
by +0.04 points (−0.08 to +0.16). These use the original
[conversation and meeting comparisons](REPLY_RANKING.md). For short
multiparty scenes, try **LocalIdf** where the first message matters.
The measurements do not establish a general rule for choosing between
the two methods.

### Cost

On development, we timed each whole cited delivery after ingestion
with both methods, alternated their order and then reversed it. We
verified both returned orders for every pair. Import, answer generation
and grading are excluded. The local host was shared with other work.

| Pass | Combined median / p95 | LocalIdf median / p95 | Median paired change |
|---|---:|---:|---:|
| First | 0.527 / 1.463 ms | 0.532 / 1.296 ms | −0.65 µs |
| Reverse | 0.498 / 0.898 ms | 0.501 / 1.310 ms | +7.75 µs |

The [timings](scene-timing.json) show similar medians with inconsistent
tail latency. This comparison gives no reliable speed advantage.

## Reproduce the results

Use Python 3.10 or later. Save the original
[development](https://raw.githubusercontent.com/emorynlp/FriendsQA/master/dat/friendsqa_dev.json)
and [reserved](https://raw.githubusercontent.com/emorynlp/FriendsQA/master/dat/friendsqa_tst.json)
files in `bench-output`. The scorer checks their SHA-256 digests.
The Git blob IDs used were `89a1d75c33c78907aa923736ffc135cc92bdc8d7`
and `07071bc6a694efc3c2ba040528a68f9e5325fb70`, respectively.
Also provide the [two earlier inputs](EVIDENCE.md#reproduction) for
the full comparison. The archives contain positions and measurements.
The original transcripts and answer strings stay with the data providers.

```sh
d=$(mktemp -d)
unzip -q docs/assets/reply-ranking.zip -d "$d/runs"
unzip -q docs/assets/scene-retrieval.zip -d "$d/runs"
python3 -B scripts/scene_replay.py --runs "$d/runs" --output "$d/scores.json" \
  --details "$d/grades" --corpus bench-output/friendsqa_dev.json \
  bench-output/friendsqa_tst.json bench-output/locomo10.json bench-output/qmsum.jsonl
cmp docs/scene-results.json "$d/scores.json"
for split in dev tst locomo qmsum
do
  cmp "$d/runs/grades/$split.jsonl" "$d/grades/$split.jsonl"
done
python3 -B scripts/reply_timing.py --scene-dev --runs "$d/runs" --output "$d/time.json"
cmp docs/scene-timing.json "$d/time.json"
python3 -B scripts/test_scene_replay.py
```

For a fresh run, use the same input files and a new directory. A single
FriendsQA file also works for an individual score. Repeated timings vary.

```sh
cargo build --release --locked -p spectral --no-default-features --example evidence_replay
d=$(mktemp -d)
python3 -B scripts/scene_replay.py --runs "$d/new" --output "$d/results.json" \
  --binary target/release/examples/evidence_replay --corpus bench-output/friendsqa_dev.json \
  bench-output/friendsqa_tst.json bench-output/locomo10.json bench-output/qmsum.jsonl
cmp docs/scene-results.json "$d/results.json"
python3 -B scripts/reply_timing.py --scene-dev --runs "$d/new" --output "$d/timing.json" \
  --binary target/release/examples/evidence_replay --corpus bench-output/friendsqa_dev.json
```

The offline build used nine core crates with cached dependencies,
excluding the external benchmark crates, Criterion and optional
FastEmbed. The repository manifests were unchanged.
After scoring, a Clippy fix replaced an explicit zero check with
`checked_div` in the selector. The final SHA-256 of `replies.rs` is
`4a9474c1b5ce5a1dfe56d1044039a6bec2121c5bb0982110831032887e7ffdb3`.
A second native replay reproduced all rankings, deliveries, per-question
grades and scores on all four inputs byte for byte.
