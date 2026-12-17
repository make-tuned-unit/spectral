# From one retrieved message to an exact answer

**16 December 2026.** On 1,201 FriendsQA questions, MiniCPM extracted
**201 exact answers** with Spectral's LocalIdf selector, 196 with
Combined and 182 with plain BM25. The improvement over BM25 was
1.58 percentage points with a paired 95% interval of +0.26 to +2.97.
The difference from Combined was inconclusive. Starting from BM25 and
applying Spectral's LocalIdf selector produced the most exact answers
at 203.

We ran [Emory's split-context scorer](https://github.com/emorynlp/FriendsQA/blob/master/python/src/utils/evaluate_split_context.py)
on every prediction file. It agreed with the independent scorer for
both exact match and token F1. This follow-up used a known split, one
retrieved message, one local model and no fine-tuning. The [original
task](https://aclanthology.org/W19-5923/) gives access to the scene.
These scores establish no leaderboard position.

[Plan](internal/SCENE_ANSWERS_PROTOCOL.md) ·
[Results](scene-answer-results.json) ·
[Predictions and grades](assets/scene-answers.zip) ·
[First-message retrieval study](SCENE_RETRIEVAL.md) ·
[Learning quotation boundaries on the training split](LEARNED_SPANS.md)

## One message per question

The first column of counts shows how often the first message contained
an annotated answer. The last column counts exact answers matched to a
reference on that same message. The other answer scores follow the
upstream evaluator. All rates use the full 1,201 questions.

| Starting order and selector | First hits | Exact | Exact % | Token F1 | Same-message exact |
|---|---:|---:|---:|---:|---:|
| BM25 | 567 | 182 | 15.15 | 24.42 | 180 |
| Balanced | 519 | 169 | 14.07 | 22.54 | 167 |
| Speaker | 521 | 166 | 13.82 | 22.29 | 164 |
| Content | 608 | 191 | 15.90 | 25.92 | 187 |
| Combined | 601 | 196 | 16.32 | 26.16 | 192 |
| BM25 with Combined | 599 | 193 | 16.07 | 25.90 | 190 |
| LocalIdf | 647 | 201 | 16.74 | 27.47 | 197 |
| BM25 with LocalIdf | 643 | 203 | 16.90 | 27.41 | 200 |

Dialogue and BM25 with neighbors kept the first result from Balanced
and BM25 respectively. Their predictions are identical at this depth.

| LocalIdf compared with | Exact gains | Losses | Change in points | Paired 95% interval | F1 change |
|---|---:|---:|---:|---:|---:|
| Plain BM25 | 32 | 13 | +1.58 | +0.26 to +2.97 | +3.05 |
| Combined | 20 | 15 | +0.42 | −0.84 to +1.44 | +1.31 |
| BM25 with LocalIdf | 6 | 8 | −0.17 | −0.56 to +0.35 | +0.06 |

Adding LocalIdf to BM25 alone gained 21 net exact answers (+1.75
points, interval +0.66 to +2.74). The two starting orders with LocalIdf
are too close to name a winner. We resampled the eight episodes as
whole groups with 10,000 paired draws and seed 213. Only five of the
eight episodes gained exact answers against plain BM25. These intervals
describe variation within a single show.

## Where the gain went

Compared with Combined, LocalIdf found an annotated first message on
81 new questions. The reader converted 18 of those into exact answers.
It lost the annotated message on 35 questions, costing 15 exact answers.
On the 566 questions where both found an annotated message, exact
answers rose from 181 to 183. Together that explains the net gain of five.

Even among the 647 LocalIdf hits, **446 answers missed exact match**.
In 316 cases the reader chose a real passage or speaker that did not
match the expected answer. In 67 it returned text that could not be
located. It abstained on 52 and ran out of output tokens on 11. A
verified source span is useful evidence, but selecting the right span
remains the biggest measured gap here.

### Should an unmatched reply get another attempt?

After seeing those numbers we [planned a follow-up](internal/SCENE_WORDS_PROTOCOL.md).
We numbered each word in the same statement and allowed one more
selection on unfinished and unlocatable replies. There were 216 distinct
requests across all ten orders. Existing spans, abstentions and empty
deliveries were unchanged by design. The original evaluator and the
local scorer again agreed for every order.

| Method | Extra requests | Extra input tokens | New selections | Outside reference list | Exact before / after | F1 after |
|---|---:|---:|---:|---:|---:|---:|
| BM25 | 134 | 31,105 | 124 | 57 | 182 / 185 | 25.01 |
| Combined | 130 | 32,439 | 125 | 53 | 196 / 199 | 26.76 |
| LocalIdf | 135 | 34,117 | 128 | 54 | 201 / 204 | 28.11 |
| BM25 with LocalIdf | 135 | 32,974 | 128 | 54 | 203 / 206 | 28.04 |

The same three questions accounted for all gains across the ten orders.
For LocalIdf, 128 new selections bought three exact matches. The other
seven attempts abstained or gave invalid positions. The reference list
may be incomplete. Automatic retries stay off.

[Retry scores](scene-word-results.json) ·
[Word selections and grades](assets/scene-words.zip)

## Checking a quote

Keep the original `CitedContext` for the reply. The
[quote checker](../crates/spectral/src/quotation.rs) can search the
whole message or just the words after a speaker label.

```rust
use spectral::{CitedContext, quotation::Quotation};

pub fn resolve<'a>(block: &'a CitedContext, number: usize, reply: &str)
    -> Option<Quotation<'a>>
{
    let line = block.dialogue_line(number)?;
    match reply.trim() {
        "" | "UNKNOWN" => None,
        "SPEAKER" => Some(line.speaker()),
        name if name == line.speaker().text => Some(line.speaker()),
        words => line.quote(words),
    }
}
```

A hit borrows the exact text and gives its UTF-8 byte range in the
original message, including the offset of any label. For example,
`left at 6:05` can match `left at 6 : 05`. A different number or missing
punctuation fails. We compare whole whitespace-delimited spans and
allow differences in case and spacing around punctuation. Repeated
matches use the first valid occurrence. For a message without speaker
fields use `block.quote(number, words)`. Only use the speaker option
for records known to have a label. A label cannot authenticate anyone.

To ask for a word range, show `line.numbered_statement()` and use
`line.words(first, last)` on that same line. Both indices are one-based
and inclusive. This preserves the selected occurrence of repeated words.
The reader protocol uses [0, 0] for the speaker, which the caller handles
separately. The range API rejects zero and reversed or unavailable bounds.

The lookup has no side effects. Check the meaning of the quote before
[reporting use](AGENT_TURN.md). Never derive credit from a neighbor or
reuse a snapshot after a permission change.

## How the comparison works

We used the [original FriendsQA file](https://github.com/emorynlp/FriendsQA/blob/master/dat/friendsqa_tst.json)
and the first message in each [frozen retrieval order](SCENE_RETRIEVAL.md).
The reader sees one speaker, one line and the question. There is no
answer key, method name, hint or example in the request. We used
MiniCPM5-2B Q4_K_M on Ollama 0.40.18 with temperature zero and seed 77.
All ten orders shared 1,977 distinct requests. A repeated request
reused the original response. Each order includes five empty deliveries
scored as misses. The [prompt and run script](../scripts/scene_answers.py)
use the original speaker labels and statement text.

The reader may choose the speaker or copy one span. A reply that
finishes early because it reaches the token limit, an abstention or
a passage outside the statement scores zero. A
[separate check](../scripts/scene_positions.py) reconstructs each
accepted position without access to the reference answers. We use the
first speaker's first two name fields as a single token, as required
by the evaluator. The statement starts at position two. The final token
index is inclusive. An unavailable prediction is encoded as three
negative ones.

Emory's [single-answer evaluator](https://github.com/emorynlp/FriendsQA/blob/master/python/src/utils/evaluate_split_context.py)
first requires an annotated utterance. It scores the extracted text
against the best of all accepted answers for the question. The
[local scorer](../scripts/scene_score.py) also requires the text to
match an answer listed on the selected utterance for the stricter
diagnostic. Neither calculation gives credit for a correct guess
from a message outside the annotation list.

## Reproduce without a model

Use Python 3.10 or later and the unchanged
[FriendsQA test file](https://raw.githubusercontent.com/emorynlp/FriendsQA/master/dat/friendsqa_tst.json)
at `bench-output/friendsqa_tst.json`. The archive includes the predicted
positions for every question, the per-question results, the original
evaluator's scores and the hashes of the reader responses. It excludes
the raw replies and the original dialogue. The positions suffice to
recompute the scores. Verifying how an individual reply was mapped to
a position requires the corresponding raw reply.

```sh
d=$(mktemp -d)
unzip -q docs/assets/scene-answers.zip -d "$d/saved"
python3 -B scripts/scene_score.py --corpus bench-output/friendsqa_tst.json \
  --archive docs/assets/scene-retrieval.zip --positions "$d/saved/positions.jsonl" \
  --output "$d/results.json" --export "$d/exports"
cmp docs/scene-answer-results.json "$d/results.json"
for file in "$d"/exports/*.json
do
  cmp "$d/saved/$(basename "$file")" "$file"
done
python3 -B scripts/test_scene_answers.py
```

For an independent score, use Emory's
[Python evaluator](https://raw.githubusercontent.com/emorynlp/FriendsQA/master/python/src/utils/evaluate_split_context.py)
with `tqdm` installed. Save it as `evaluate_split_context.py` in the
current directory. The following checks its Git blob ID first.

```sh
test "$(git hash-object --no-filters evaluate_split_context.py)" = c065faef63630b7784c07a7cfb2b6a72d2e1a768 || exit 1
for arm in bm25 combined local_idf bm25_local_idf balanced content speaker dialogue bm25_window bm25_replies
do
  echo "$arm"
  python3 -B evaluate_split_context.py bench-output/friendsqa_tst.json \
    "$d/exports/$arm.json" --do_best_eval
done
```

For fresh generation, use the [pinned local model](../scripts/calendar_answers.py).
Use a new directory and retain the response file to resume after an
interruption. The native check rebuilds all 113 scenes. The two
Spectral orders must reproduce the first message and the corresponding
quote decision in each live delivery. Inference may vary across runs.

```sh
cargo build --locked --release --no-default-features -p spectral --example quote_check
d=$(mktemp -d)
python3 -B scripts/scene_answers.py --corpus bench-output/friendsqa_tst.json \
  --archive docs/assets/scene-retrieval.zip --predictions "$d/reader.jsonl"
python3 -B scripts/scene_positions.py --corpus bench-output/friendsqa_tst.json \
  --archive docs/assets/scene-retrieval.zip --predictions "$d/reader.jsonl" \
  --binary target/release/examples/quote_check --output "$d/positions.jsonl"
python3 -B scripts/scene_score.py --corpus bench-output/friendsqa_tst.json \
  --archive docs/assets/scene-retrieval.zip --positions "$d/positions.jsonl" \
  --output "$d/results.json" --export "$d/exports"
```

The offline release build used nine core crates with cached dependencies.
It excluded the external benchmark crates, Criterion and optional
FastEmbed. The repository manifests were unchanged.

### Verify the numbered follow-up

Use a fresh directory with the archived first-pass positions and numeric
reader replies. To rerun the Rust boundary checks, include
`--binary target/release/examples/quote_check` in the scoring command.

```sh
d=$(mktemp -d)
unzip -q docs/assets/scene-answers.zip positions.jsonl -d "$d"
unzip -q docs/assets/scene-words.zip -d "$d/saved"
python3 -B scripts/scene_word_score.py --corpus bench-output/friendsqa_tst.json \
  --archive docs/assets/scene-retrieval.zip --positions "$d/positions.jsonl" \
  --predictions "$d/saved/retry.jsonl" --output "$d/results.json" --export "$d/exports"
cmp docs/scene-word-results.json "$d/results.json"
for file in "$d"/exports/*.json
do
  cmp "$d/saved/$(basename "$file")" "$file"
done
```

To generate new numeric replies for the same fixed failure set, run the
following command and grade the new file separately. The follow-up
requires the archived first-pass positions to preserve eligibility.

```sh
python3 -B scripts/scene_words.py --corpus bench-output/friendsqa_tst.json \
  --archive docs/assets/scene-retrieval.zip --positions "$d/positions.jsonl" \
  --predictions "$d/new-retry.jsonl"
```
