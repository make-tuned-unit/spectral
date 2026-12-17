# Choosing which delivered message to quote

**16 December 2026.** Choosing among six visible messages improved
FriendsQA exact answers from **282 to 321 out of 1,201** with the same
passage model. It gained 53 exact answers, lost 14 and improved in all
eight episodes. The paired exact difference was +3.25 percentage points
(95% interval +2.52 to +3.87). Token F1 rose by 3.65 points (+2.47 to
+4.72). Retrieval, source budgets and the extractor stayed fixed.

The selective version gave **305 exact answers** and quoted **290
unlisted messages**. The earlier MiniCPM combination gave 263 exact
answers with 400 unlisted quotes. This selector needs no language model
server. The cutoff reduced evidence hits on QMSum, so it remains opt-in.

[Protocol and frozen hashes](internal/CITATION_CHOICE_PROTOCOL.md) ·
[Development](citation-choice-dev.json) · [Test](citation-choice-results.json) ·
[Transfer](citation-choice-transfer.json) · [Weights and audit files](assets/citation-choice.zip)

## How to try it

Extract `joint.model` from [this study](assets/citation-choice.zip) and
`recognition.model` from the [passage study](assets/learned-spans.zip).
Load them with `CitationModel::from_bytes` and `SpanModel::from_bytes`
respectively. Pass the same query that produced the delivery. The
example returns a proposal for review and preserves its source number.

```rust
use spectral::{CitedContext, extraction::{
    SpanModel, citation::{CitationModel, CitedSpan},
}};

pub fn suggest<'a>(
    block: &'a CitedContext,
    question: &str,
    selector: &CitationModel,
    reader: &SpanModel,
) -> Option<CitedSpan<'a>> {
    let answer = block.choose_span(question, selector, reader)?;
    (answer.source_ppm() >= 300_000).then_some(answer)
}
```

Use [LocalIdf delivery](SCENE_RETRIEVAL.md#when-to-use-it) for the
tested setup. Inspect `answer.prediction.quote` and
`block.source(answer.number)` together. The range indexes the original
UTF-8 message, including its label. The selector skips unlabelled,
empty or overlong statements without renumbering later citations. It
declines deliveries exceeding 40 candidates. It reads no other memories
and records no use. A neighbor still has no feedback key and cannot give
credit to its anchor. A speaker label alone cannot establish identity.

## FriendsQA results

All rates include five empty deliveries and every abstention. A hit in
this table is an actual quotation on a message annotated for the
question. Unlisted means no annotation on the quoted message. An
annotation can be incomplete. Exact and F1 use the upstream single-best
rules. The test report includes the stricter count that compares only
against strings on the selected source (317 of the 321 Joint matches).

| Method | Quotes | Quoted hits | Unlisted | Exact | Exact % | Token F1 |
|---|---:|---:|---:|---:|---:|---:|
| `actor` | 891 | 517 | 374 | 201 | 16.74 | 27.47 |
| `hybrid` | 952 | 552 | 400 | 263 | 21.90 | 30.70 |
| `first` | 1196 | 647 | 549 | 282 | 23.48 | 32.77 |
| `first_literal` | 1196 | 647 | 549 | 287 | 23.90 | 32.90 |
| `single` | 1196 | 687 | 509 | 303 | 25.23 | 34.59 |
| `dialogue` | 1196 | 711 | 485 | 317 | 26.39 | 36.07 |
| `unordered` | 1196 | 703 | 493 | 311 | 25.90 | 35.45 |
| `literal` | 1196 | 694 | 502 | 316 | 26.31 | 35.62 |
| `joint` | 1196 | 710 | 486 | 321 | 26.73 | 36.42 |
| `selective` | 938 | 648 | 290 | 305 | 25.40 | 33.82 |

The first four rows reproduce the [one-message controls](LEARNED_SPANS.md).
The next five selectors were fitted separately with the same training
episodes and candidate lists. Each uses the recognition passage model
to extract its final answer. Selective applies a cutoff to Joint.

- **Single** compares each message's rank, speaker, syntax and question
  overlap independently. **Dialogue** adds term rarity in the delivery,
  speaker changes, the closest earlier and later visible statements,
  and question words contributed by each. The 14 extra exact answers
  have an interval from −0.25 to +2.44 points.
- **Joint** adds the proposed quotation, its softmax share, overlap
  with the question and agreement across messages. It gained four net
  exact answers over Dialogue (−0.60 to +1.33 points) while selecting
  one fewer annotated message. This contribution remains uncertain.
- **Unordered** removes time and speaker transitions from Joint. Restoring
  them gained ten net exact answers (+0.20 to +1.30 points). The effect
  was positive in five episodes. A gap between delivered statements can
  contain omitted turns. The selector treats their order as a clue.
- **Literal** uses lowercase alphanumeric matches for choosing a source.
  Restoring Spectral's recognition keys gained five net exact answers
  (−0.48 to +1.16 points). The extractor and initial LocalIdf retrieval
  still use recognition in both runs.
- **Selective** accepts a Joint proposal at 300,000 parts per million
  or higher. Compared with Hybrid, it gained 100 exact answers and lost
  58 (+3.50 points, +1.32 to +5.33). The gain against the original
  actor was 104 net exact (+8.66 points, +6.25 to +11.06).

Joint changed the citation on 317 questions. In 113 cases it moved
from an unlisted message to an annotated one, converting 51 into exact
answers. It lost an annotated source 50 times, costing 12 exact answers.
There were 120 neighbor quotations, including 23 exact answers.
**279 questions still had evidence in the six but missed it at
selection** (989 available, 710 chosen). Of the 710 chosen hits,
389 still missed exact extraction. Both stages have room to improve.

## Does the selection transfer?

We then froze the same models and evaluated the original
[LoCoMo and QMSum evidence sets](EVIDENCE.md) with both previously
recorded delivery orders. Here we ask only whether the chosen message
is among the cited turns. A hit does not establish answer quality or
full coverage of a multi-turn question. Every question stays in the
denominator. The last column compares Joint to the first source.

| Corpus and order | Questions | First hits | Joint hits | Selective hits | Joint change in points (95% interval) |
|---|---:|---:|---:|---:|---:|
| LoCoMo Combined | 1,438 | 591 | 628 | 587 | +2.57 (+0.13 to +5.38) |
| LoCoMo LocalIdf | 1,438 | 542 | 655 | 614 | +7.86 (+5.67 to +9.97) |
| QMSum Combined | 244 | 96 | 97 | 80 | +0.41 (−3.47 to +4.20) |
| QMSum LocalIdf | 244 | 98 | 99 | 85 | +0.41 (−3.91 to +4.96) |

With LocalIdf, Joint improved all ten LoCoMo conversations, with 189
gains and 76 losses. On QMSum the same comparison traded 22 gains for
21 losses. The selective rule lost 13 net hits on QMSum LocalIdf
(−10.04 to −0.44 points) and 16 on Combined (−10.37 to −2.82).
For questions spanning several passages, see the separate
[meeting selector](MEETING_PASSAGES.md) trained on QMSum.
The selector cannot increase recall of the six-message set.

## Method and limits

Use the [FriendsQA files](https://github.com/emorynlp/FriendsQA/tree/master/dat)
by filename. We trained on 9,874 questions from 80 episodes. Live replay
recreated 973 scenes and returned 56,942 candidate appearances. There
were 46 empty training deliveries. The other 9,828 formed the training
lists. We assigned whole episodes to four groups in encounter order.
Each group's passage predictions came from fitting the prior extractor
on only the other three groups. All selectors use ten AdaGrad passes.
An annotated alternative shares target mass equally with the other
distinct correct messages present. Lists without an annotated message
put the target mass on a separate no-answer alternative. The selector
uses relative time order only and ignores ambiguous timestamps.

At inference, the full training split's recognition extractor reads
each candidate. The selector normalizes source weights together with
the no-answer alternative. Joint returns the strongest readable
candidate even if the no-answer alternative is stronger. The source
weight is uncalibrated. We chose the settings and selective cutoff on
1,182 development questions in nine episodes. That reduced unlisted
quotes to 302 against 344 with MiniCPM. No further tuning used test
predictions or transfer results.

The live check compared all candidate orders and the selected number,
span, answer positions and scores against a separate batch run for
each of the 2,383 development and test deliveries. It also checked
neighbor provenance and zero retrieval-use events. The
[original evaluator](https://github.com/emorynlp/FriendsQA/blob/master/python/src/utils/evaluate_split_context.py)
agreed to eight decimals on exact match and F1 for all 20 files. The
[original task](https://aclanthology.org/W19-5923/) supplies a scene.
These are supervised comparisons on familiar splits. They establish
no leaderboard position. The 95% intervals use 10,000 paired draws of
whole episodes, conversations or meetings with replacement and seed
213. Secondary comparisons are exploratory without multiplicity correction.

On an Apple M4 the Joint binary processed 6,926 message appearances
for 1,201 questions in a median of 211.11 ms per batch (175.45–235.29)
after a warmup, over 11 subprocess runs. The median batch averaged
176 microseconds per query. This includes model loading and JSON
input and output. It excludes retrieval and grading. Each timed run
matched every recorded selection. Per-request service latency can differ.

## Reproduction

The [archive](assets/citation-choice.zip) includes numeric predictions,
source positions, weights and scores, without dialogue or questions.
Run `python3 -B scripts/test_citation_choice.py` for offline checks.
For a full replay, place the three original FriendsQA files and
[earlier transfer inputs](EVIDENCE.md#reproduction) in `bench-output`.
Use Python 3.10 or later. Save the linked upstream scorer as
`evaluate_split_context.py`. The run here used an offline workspace
with nine core crates, no optional embeddings, opt-level 2, LTO off
and 16 codegen units.

```sh
cargo build --locked --release --no-default-features -p spectral \
  --example evidence_replay --example quote_check --example span_model --example citation_model
d=$(mktemp -d)
bin=target/release/examples
unzip -q docs/assets/citation-choice.zip -d "$d/saved"
unzip -q docs/assets/learned-spans.zip recognition.model -d "$d"
python3 -B scripts/citation_data.py --corpus bench-output/friendsqa_trn.json \
  --replay "$bin/evidence_replay" --span "$bin/span_model" --out "$d/fit"
cmp "$d/fit/trn.snapshot" "$d/saved/trn.snapshot"
for mode in single dialogue unordered literal joint
do
  "$bin/citation_model" --train "$d/fit" "$mode" 10 > "$d/$mode.model"
  cmp "$d/$mode.model" "$d/saved/$mode.model"
done
for s in dev tst
do
  label=results
  if [ "$s" = dev ]
  then
    label=dev
  fi
  python3 -B scripts/citation_predict.py --split "$s" --corpus "bench-output/friendsqa_${s}.json" \
    --archive docs/assets/scene-retrieval.zip --binary "$bin/citation_model" \
    --check "$bin/quote_check" --models "$d" --spans "$d/recognition.model" \
    --output "$d/$s-choices.jsonl"
  cmp "$d/$s-choices.jsonl" "$d/saved/$s-choices.jsonl"
  python3 -B scripts/citation_score.py --split "$s" --corpus "bench-output/friendsqa_${s}.json" \
    --archive docs/assets/scene-retrieval.zip --answers docs/assets/scene-answers.zip \
    --spans docs/assets/learned-spans.zip --choices "$d/$s-choices.jsonl" \
    --export "$d/$s-out" --output "$d/$s-report.json"
  cmp "$d/$s-report.json" "docs/citation-choice-$label.json"
done
python3 -B evaluate_split_context.py bench-output/friendsqa_tst.json \
  "$d/tst-out/joint.json" --do_best_eval
python3 -B scripts/citation_transfer.py --locomo bench-output/locomo10.json \
  --qmsum bench-output/qmsum.jsonl --archive docs/assets/scene-retrieval.zip \
  --binary "$bin/citation_model" --model "$d/joint.model" \
  --spans "$d/recognition.model" --out "$d/transfer"
cmp "$d/transfer/transfer.json" docs/citation-choice-transfer.json
```

The training files in the temporary directory contain private copies
of the input dialogue. Keep the numeric audit archive for comparison
and discard the scratch directory after verification.
