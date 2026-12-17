# Learning which words to quote

**16 December 2026.** With the first message and the MiniCPM reply
held fixed, Spectral's learned reader raised exact answers from **201
to 263 out of 1,201** on FriendsQA. Exact match rose by 5.16 percentage
points (paired 95% interval +2.93 to +7.40). Token F1 rose by 3.23
points (+1.45 to +4.89). Each of the eight test episodes gained exact
answers. The reader still missed **384 of the 647** questions where the
retrieved message contained an annotated answer.

The gain comes with a cost. The combination quoted 26 more messages
that had no annotated answer. Allowing it to revise only an existing
quotation recovered 44 net exact answers with no increase in such quotes.
Replacing recognition keys with literal matching tied the primary
combination. There is no demonstrated incremental gain from recognition
in this step.

The [six-message follow-up](CITATION_CHOICE.md) held the passage
model fixed and improved exact answers from 282 to 321 by changing
the cited message.

[Protocol and fixed hashes](internal/LEARNED_SPANS_PROTOCOL.md) ·
[Development](learned-spans-dev.json) · [Test](learned-spans-results.json) ·
[Weights, positions and grades](assets/learned-spans.zip) ·
[First reader](SCENE_ANSWERS.md)

## What changed on LocalIdf

All scores include five empty deliveries. An unlisted quote comes from
a message without an annotated answer to this question. An annotation
can be incomplete. The standard exact score first checks the selected
message, then compares against all accepted strings. The stricter
same-message count uses only strings annotated on that message.

| Reader | Exact | Exact % | Token F1 | Same-message exact | Unlisted quotes |
|---|---:|---:|---:|---:|---:|
| `reader` | 201 | 16.74 | 27.47 | 197 | 374 |
| `quoted_only` | 245 | 20.40 | 28.74 | 241 | 374 |
| `hybrid` | 263 | 21.90 | 30.70 | 259 | 400 |
| `literal_hybrid` | 263 | 21.90 | 30.88 | 260 | 398 |
| `recognition` | 282 | 23.48 | 32.77 | 278 | 549 |
| `literal` | 287 | 23.90 | 32.90 | 285 | 549 |

The primary `hybrid` uses the learned choice when its softmax share
rounds to at least 200,000 parts per million. It keeps all 170 explicit
abstentions. Of 569 model choices, 130 reproduced the original span,
378 changed a quotation and 61 supplied a missing one. There were
**99 gains and 37 losses**. Changing existing quotes gained 81 and
lost 37. Recovering unlocatable or unfinished replies added 18 exact
answers on 61 attempts, including 26 attempts on unlisted messages.
This postprocessing never calls the actor again.

The restricted `quoted_only` comparison gained 3.66 exact points
(+1.39 to +6.09). Its F1 interval crosses zero (−0.34 to +2.90).
The two combinations using different alignment features exchanged
25 exact answers each way (−1.44 to +1.22 points). The standalone
models require no actor and answer every nonempty delivery here.
Their higher exact counts come with **175 more unlisted quotes**
than the original reader. None of these modes is on by default.

## Every starting order

Exact counts are out of 1,201. First hits measure retrieval. The
reader comparisons within a row change only the choice of span.

| Order | First hits | Reader | Quoted only | Hybrid | Literal hybrid | Recognition alone | Literal alone |
|---|---:|---:|---:|---:|---:|---:|---:|
| Balanced | 519 | 169 | 198 | 213 | 214 | 227 | 233 |
| BM25 | 567 | 182 | 220 | 236 | 237 | 249 | 258 |
| BM25 with LocalIdf | 643 | 203 | 242 | 260 | 261 | 280 | 285 |
| BM25 with Combined | 599 | 193 | 233 | 253 | 251 | 269 | 273 |
| BM25 with neighbors | 567 | 182 | 220 | 236 | 237 | 249 | 258 |
| Combined | 601 | 196 | 238 | 257 | 255 | 271 | 277 |
| Content | 608 | 191 | 235 | 252 | 252 | 259 | 266 |
| Dialogue | 519 | 169 | 198 | 213 | 214 | 227 | 233 |
| LocalIdf | 647 | 201 | 245 | 263 | 263 | 282 | 287 |
| Speaker | 521 | 166 | 195 | 211 | 211 | 232 | 238 |

## Boundaries of the evidence

We used the [FriendsQA files](https://github.com/emorynlp/FriendsQA/tree/master/dat)
by filename. The training, development and test files contain 80,
nine and eight separate episodes. We found no repeated episode or
identical scene transcript across files. Training used 9,874 questions
and 11,453 question and message pairs with at least one annotated
selection. We selected the settings on 1,182 development questions.
The [previous run](SCENE_ANSWERS.md) had already exposed test results.
This is a supervised follow-up on a familiar split of one show. The
[original task](https://aclanthology.org/W19-5923/) supplies a scene.
These one-message comparisons establish no leaderboard position.

We preserved the [retrieval orders](SCENE_RETRIEVAL.md) and all
1,977 distinct test requests across the ten orders. The original
reader used MiniCPM5-2B Q4_K_M. The development control used the
same prompt, model and LocalIdf with 1,176 distinct requests. Neither
answer annotations nor message identifiers enter the prediction
binary. A separate replay verified each model's choice, UTF-8 range,
share and source on 2,402 live Combined and LocalIdf deliveries across
113 test scenes. This includes empty results and checks that no use
event accrued. The other orders are offline comparisons.

[Emory's evaluator](https://github.com/emorynlp/FriendsQA/blob/master/python/src/utils/evaluate_split_context.py)
in single-best mode agreed with both independent metrics to eight
decimals across all 66 prediction files. Intervals use 10,000 paired
draws of whole episodes with replacement, seed 213. One episode
accounted for 23 of the 62 net primary gains. With only eight groups,
these intervals do not capture uncertainty about other shows or
choices made during development.

## Using a delivered citation

The model scores the speaker and every contiguous word range up to a
256-word message limit. Longer or empty messages yield no prediction.
A shared set of weights and a question-form adjustment score boundaries,
their neighboring words' grammatical categories, speaker overlap,
distance to a matching question key and answer length. Recognition uses
Spectral's content keys. The literal control uses lowercase alphanumeric
tokens. Fitting shares target mass over distinct valid selections and
uses 16 AdaGrad passes in input order. The exported 43,305-byte
recognition model stores 11,070 fixed-point coefficients and no
vocabulary. Its English features assume whitespace-delimited words.
The score is conditional on an answer being present. It cannot verify
that premise or authenticate the speaker.

Use the weights from the archive with an existing delivery. The example
keeps explicit abstentions and accepts only quotations from that same
source. Pass `None` for an unfinished or unlocatable reply and
`Some(Selection::Speaker)` for a verified speaker choice. Word indices
are one-based and inclusive. Review any returned text before reporting use.

```rust
use spectral::{CitedContext, extraction::{Selection, SpanModel}, quotation::Quotation};

pub fn pick<'a>(
    block: &'a CitedContext, question: &str, number: usize, model: &SpanModel,
    abstained: bool, previous: Option<Selection>,
) -> Option<Quotation<'a>> {
    if abstained {
        return None;
    }
    let line = block.dialogue_line(number)?;
    if let Some(p) = block.predict_span(question, number, model) {
        if p.mass_ppm() >= 200_000 {
            return Some(p.quote);
        }
    }
    previous?.resolve(line)
}
```

Load once with `SpanModel::from_bytes(&bytes)`. To restrict changes to
existing quotations, resolve the previous selection before attempting
a prediction and return early if it cannot be resolved. No second
retrieval is necessary.

On one Apple M4, the median time for the recognition binary over 1,195
distinct LocalIdf inputs was 30.47 ms per batch (26.32–34.66). The
literal control took 23.96 ms (18.77–27.75). Each had one warmup and
11 timed subprocess runs with preassembled input. This includes launch,
loading weights and JSON input and output. It excludes retrieval, actor
generation and scoring. These are local batch measurements.

## Reproduction

For offline checks with no corpus or model server, run
`python3 -B scripts/test_learned_spans.py`. This reconstructs summaries
and paired comparisons from per-question grades and saved positions.
Full rescoring needs the three original files in `bench-output/`.
The release run used the nine core crates in an offline workspace
without optional embedding dependencies, with opt-level 2, LTO off and
16 codegen units. Run from the repository root.

```sh
cargo build --locked --release --no-default-features -p spectral \
  --example span_model --example quote_check
d=$(mktemp -d)
unzip -q docs/assets/learned-spans.zip -d "$d/saved"
unzip -q docs/assets/scene-answers.zip positions.jsonl -d "$d"
python3 -B scripts/span_data.py --corpus bench-output/friendsqa_trn.json \
  --training "$d/train.jsonl"
bin=target/release/examples/span_model
"$bin" --train 16 < "$d/train.jsonl" > "$d/recognition.model"
"$bin" --train-literal 16 < "$d/train.jsonl" > "$d/literal.model"
for model in recognition literal
do
  cmp "$d/$model.model" "$d/saved/$model.model"
  for s in dev tst
  do
    python3 -B scripts/span_predict.py --split "$s" --corpus "bench-output/friendsqa_${s}.json" \
      --archive docs/assets/scene-retrieval.zip --binary "$bin" --model "$d/$model.model" \
      --output "$d/$s-$model.json"
    cmp "$d/$s-$model.json" "$d/saved/$s-$model.json"
  done
done
for s in dev tst
do
  positions="$d/positions.jsonl"
  label=results
  if [ "$s" = dev ]
  then
    positions="$d/saved/dev-positions.jsonl"
    label=dev
  fi
  python3 -B scripts/span_score.py --split "$s" --corpus "bench-output/friendsqa_${s}.json" \
    --archive docs/assets/scene-retrieval.zip --positions "$positions" \
    --recognition "$d/$s-recognition.json" --literal "$d/$s-literal.json" \
    --output "$d/$s.json" --export "$d/$s-out"
  cmp "$d/$s.json" "docs/learned-spans-$label.json"
done
python3 -B evaluate_split_context.py bench-output/friendsqa_tst.json \
  "$d/tst-out/hybrid-local_idf.json" --do_best_eval
```

For the last command, use the linked evaluator with SHA-256
`0ceb625ee3c58aad312b6d95f1ef13818dee549ba05af992f18bcdf23cb0bb7f`.
The comparison pins the original positions, including all abstentions,
and both coefficient digests. A fresh development reader can be run
with `span_data.py --corpus PATH --archive ZIP --predictions CACHE`
followed by `span_predict.py` with `--dev-replies CACHE --quote-check
target/release/examples/quote_check --dev-positions PATH` added to the
development command. Fresh generation can differ. Keep any new run
separate from this comparison.
