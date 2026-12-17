# Can a familiar sentence reverse a relationship?

**16 December 2026.** The supervised order review classified **6,982 of
8,000 PAWS-Wiki test pairs correctly (87.28%)**. A model with the same
training budget and literal word order got 6,904 right. When the reference
sentence was withheld and all 8,000 first sentences competed for retrieval,
the review reached **0.6135 ROC AUC**. Plain familiarity reached 0.4875.

The [follow-up with complete tie groups](ORDER_CONSENSUS.md) reached
**0.6747 ROC AUC** on the same bank. It preserves the five displayed
traces and uses a wider window for the separate review. The original
five-source experiment and its controls follow.

The two results answer different questions. If an agent has a particular
source, it can compare the two statements directly. If it has only a
probe, the retrieved sources can disagree. The review is opt-in. It does
not promote a winner, override an existing conflict or reward a memory.

[Protocol and hashes](internal/ORDER_REVIEW_PROTOCOL.md) ·
[Development](order-review-dev.json) · [Test](order-review-test.json) ·
[Weights and numeric replay](assets/order-review.zip)

## How Spectral compares two statements

> Helena sent the revised invoice from Madrid to Seattle on Tuesday morning.
>
> Helena sent the revised invoice from Seattle to Madrid on Tuesday morning.

A bag of words cannot tell these statements apart. In the first sentence,
Madrid precedes Seattle. In the second, the order reverses. Matching
the words around the two cities reveals what changed. The word after
“from” now occupies the position after “to”.

The reviewer aligns keys that occur only once on each side. It measures
which links cross, whether nearby words still agree and whether exchanging
two links would restore their surroundings. It does this first with literal
words and then with the keys from Spectral's landmark extractor. The review
returns a count of shared landmarks and reversed pairs, plus the positions
of the widest reversal. An agent can inspect those positions in
`normalized_tokens`. A reversal can also be a harmless change of phrasing.
The witness identifies an observation, without certifying the meaning.

## Specified pairs

Fit on the 49,401 labeled training pairs in the
[PAWS-Wiki Labeled Final release](https://github.com/google-research-datasets/paws#paws-wiki).
Use the 8,000 development pairs to select features and settings. There were
no byte-identical sentences across the three splits. Keep all test rows,
including duplicates. The earlier public R3 experiment used the test
file. Its baseline and duplicate counts were known before the new test run.

The three models use identical training labels, depth-three trees,
192 rounds and a positive-margin decision rule. Each tree tests counts
or ratios. The serialized model contains no text, vocabulary, source IDs
or training pairs. The landmark model takes 20,849 bytes.

- **bag** uses token counts and shared vocabulary.
- **literal** adds positions, local exchanges, retained phrases and
  matching patterns around names and numbers.
- **landmarks** adds the same order checks on unique Spectral landmarks.

| Split | Features | Correct | Accuracy | Positive F1 | ROC AUC |
|---|---|---:|---:|---:|---:|
| dev | bag | 4,418 | 55.23% | 0.2865 | 0.5789 |
| dev | literal | 6,979 | 87.24% | 0.8558 | 0.9318 |
| dev | landmarks | 7,037 | 87.96% | 0.8638 | 0.9375 |
| test | bag | 4,499 | 56.24% | 0.3243 | 0.5986 |
| test | literal | 6,904 | 86.30% | 0.8447 | 0.9296 |
| test | landmarks | 6,982 | 87.28% | 0.8561 | 0.9360 |

Landmarks corrected 200 literal errors and introduced 122, a net gain
of **0.975 percentage points** (paired 95% interval +0.432 to +1.518).
They missed 508 positive pairs and accepted 510 negative ones.
Most of the improvement over counts comes from word order itself.
The additional landmark effect is smaller. On the same test pairs,
word-set Jaccard scored 0.4951 ROC AUC, normalized longest common
subsequence 0.7797 and Spectral familiarity against one isolated
reference 0.6092.

For context, [Table 8 of Zhang, Baldridge and He (2019)](https://aclanthology.org/N19-1131.pdf#page=8)
reports supervised test accuracy of 71.1% for BiLSTM, 88.6% for DIIN
and 90.4% for BERT. These are published comparisons across experiments.
Only accuracy is compared here. The paper's AUC column uses precision
and recall. Our AUC column uses ROC curves.

## Retrieve from the full bank

Enroll all 8,000 first sentences in order of their SHA-256 digests. The
recognizer receives one second sentence at a time with no reference
index. The order model reviews up to five ordinary traces and keeps
those with at least 60% lowercase alphanumeric word-set Jaccard overlap.
Each eligible trace contributes its logistic score to an arithmetic
mean, including separate memories with identical content. Abstentions
score zero in this experiment. All test probes had an eligible source.

| Split | Signal | ROC AUC |
|---|---|---:|
| dev | familiarity | 0.4910 |
| dev | first | 0.4983 |
| dev | maximum | 0.5132 |
| dev | bag | 0.5215 |
| dev | literal | 0.6097 |
| dev | landmarks | 0.6113 |
| test | familiarity | 0.4875 |
| test | first | 0.5070 |
| test | maximum | 0.5216 |
| test | bag | 0.5466 |
| test | literal | 0.6099 |
| test | landmarks | 0.6135 |

The first and maximum controls use the landmark model on just the
top-ranked trace or the strongest review among the five. The remaining
learned controls use the same overlap gate and averaging. Against
familiarity, the change was +0.1260 [+0.1126, +0.1394]. Against literal
order, it was +0.0036 [+0.0008, +0.0064]. The original
[recognition benchmark](RECOGNITION_RESULTS.md) has no supervised review.

The test contains 4,938 distinct probe texts. Of these, 1,538 appear
with both labels, accounting for 3,718 rows. A deterministic probe-only
system must give each repeated probe the same score in a fixed bank.
That makes this a difficult retrieval diagnostic. Only the specified
pair experiment measures the standard PAWS classification task.

For the paired intervals we link all rows sharing either sentence,
including transitive links. This leaves 1,616 test groups. The evaluator
uses the cluster sums of centered accuracy or ROC placement differences
with a finite-group correction and a normal approximation. Tied scores
earn half credit. Intervals condition on the fitted models and this
fixed bank. They cannot establish performance on other domains.

## Inside the live brain

`Brain::review_recognition` restricts recognition to eligible earlier
observations at the supplied clearance and outside the active session.
It rechecks source content and the versions of both stores before
returning the original recognition result and a separate review. It
does not record delivery or use. For two sentences already available
under the caller's scope, `OrderModel::review(prior, observed)` runs the
specified-pair comparison. Empty inputs and sentences over 128 tokens
or 16 KiB receive no pair review. Use this only for similar sentences.
The classifier was trained on high-overlap pairs.

Extract `models/landmarks.model` from the [archive](assets/order-review.zip).
Load once per application. Use the real session ID and decision clock
when reviewing past observations.

```rust
use spectral::{recognition::order::OrderModel, Brain, RecognitionContext, Visibility};

pub fn review(brain: &Brain, bytes: &[u8], sentence: &str) -> anyhow::Result<()> {
    let model = OrderModel::from_bytes(bytes)
        .ok_or_else(|| anyhow::anyhow!("invalid order model"))?;
    let context = RecognitionContext::empty().with_session("current");
    let (recognition, review) =
        brain.review_recognition(sentence, Visibility::Public, &context, &model)?;
    println!("{:?} {:?}", recognition.verdict, review.agreement());
    for (id, source) in review.sources {
        println!("{id} {:?}", source.witness);
    }
    Ok(())
}
```

**Storage and ties.** A separate diagnostic replay stored all first
sentences as public records in a temporary brain and reopened the
brain. The SQLite brain and an in-memory reference using identical
opaque IDs agreed on the top five sources and their reviews for all
8,000 requests. A repeated phrase initially changed 25 candidate scores
across stores. After deduplicating run fingerprints on enrollment, every
score matched too. The frozen predictions were unchanged.

The ordinary scorer breaks ties by memory ID. A second in-memory
reference inspected a sixth candidate with the original numbered IDs.
Positions five and six tied for 4,041 probes. Changing to opaque IDs
changed the set of selected records on 2,840 probes, all at such ties.
Most substitutions were equivalent for this review. **352 scores changed**
by more than 1e-12. The live bank reached 0.6128 ROC AUC, a difference
of −0.0006 [−0.0017, +0.0004]. This sensitivity applies to the
five-source API above. The separate `review_consensus` method includes
or omits each tied boundary group as a whole.

## Reproduce the checks

Run `python3 -B scripts/test_order_review.py` with Python 3.10 or newer
to recheck the numeric archive without downloading a corpus. It contains
the three coefficient files, labels, numeric group and probe IDs,
predictions, control scores and tie diagnostics. No original sentence
text is included. The scorer verifies every trace vote independently and
the tests recompute both primary ROC scores using average ranks.

For a fresh replay place the unmodified `train.tsv`, `dev.tsv` and
`test.tsv` in `bench-output`. This run used a
[pinned mirror](https://github.com/shreyas1104/Paraphrase-Detection-using-Siamese-NN-and-DistilBERT/tree/ca38fe24302de0b33147ee55e38a681a246a80c2/dataset)
because the release host was unavailable. The input script checks all
file hashes. The original public harness reproduced the label counts and
the published engine and MinHash AUCs to four decimals. Training and
prediction use separate reader modes. Neither prediction mode receives
a label. A second fit and replay reproduced the three models, all
predictions and both score reports byte for byte before the additional
live audit.

```sh
set -e
cargo build --release --locked -p spectral-recognition --example order_review
cargo build --release --locked --no-default-features -p spectral --example order_bank
bin="${CARGO_TARGET_DIR:-target}/release/examples"
d="$(mktemp -d)"
python3 -B scripts/order_inputs.py --corpus bench-output/train.tsv \
    --binary "$bin/order_review" --out "$d/models"
python3 -B scripts/order_inputs.py --corpus bench-output/dev.tsv \
    --binary "$bin/order_review" --models "$d/models" --out "$d/dev"
python3 -B scripts/order_inputs.py --corpus bench-output/test.tsv \
    --binary "$bin/order_review" --models "$d/models" --out "$d/test" \
    --live "$bin/order_bank"
for split in dev test
do
    python3 -B scripts/order_score.py --corpus "bench-output/$split.tsv" --run "$d/$split"
    cmp "$d/$split/report.json" "docs/order-review-$split.json"
done
```

[Input and split checks](../scripts/order_inputs.py) ·
[Scorer](../scripts/order_score.py) ·
[Recognition reader](../crates/spectral-recognition/examples/order_review.rs) ·
[Live brain check](../crates/spectral/examples/order_bank.rs)
