# Which memories should get a vote?

On 8,000 PAWS-Wiki test probes, widening Spectral’s optional word-order
review raised **ROC AUC from 0.6128 to 0.6747**. Renaming memory IDs
changed 352 scores in the earlier review and **zero** in the new one.
The ordinary recognition result stayed byte-for-byte identical for every
probe, including the winner, conflicts, evidence and five displayed traces.

This experiment asks whether a second sentence agrees with its original
partner when **all 8,000 first sentences compete** and the partner ID is
withheld. Different pairs can share the same probe and disagree on its
label. The earlier [specified-pair accuracy of 87.28%](ORDER_REVIEW.md)
is a separate measurement. This follow-up uses the same test population
and trained models. It establishes no new leaderboard result.

[Decision record](internal/ORDER_CONSENSUS_PROTOCOL.md) ·
[Development report](order-consensus-dev.json) ·
[Test report](order-consensus-test.json) ·
[Numeric replay](assets/order-consensus.zip)

## How the review works

Suppose ten sources have higher fingerprint scores than a group of five
tied sources. Taking twelve picks two members of the group by ID.
The new review considers all fifteen. If that group had twenty-three
members, it would exceed the 32-source limit. The review would use the
ten stronger sources and set `omitted_boundary`. If the first 33 tie, it
abstains. A 33rd score distinguishes a complete group of 32 from an
incomplete one. No source text from an omitted group enters the vote.

The brain applies visibility, observation time and session exclusions
before scoring. It reads the candidates’ text in one SQLite snapshot,
checks permissions and expected hashes, recomputes content hashes and
revalidates both stores and session membership. A missing or stale
source invalidates the review. Each eligible memory gets a vote, even
when two memories share the same content. The implementation reuses a
comparison for identical bytes within a request. It sums the logistic
scores in numeric order so renaming IDs cannot alter rounding.

```rust
use spectral::{recognition::order::OrderModel, Brain, RecognitionContext, Visibility};

fn inspect(brain: &Brain, model: &OrderModel, context: &RecognitionContext,
           observed: &str) -> anyhow::Result<()> {
    let (ordinary, review) =
        brain.review_consensus(observed, Visibility::Public, context, model)?;
    println!("{:?} {:?}", ordinary.verdict, review.agreement());
    println!("{} candidates, boundary omitted {}", review.candidates, review.omitted_boundary);
    for (id, evidence) in review.sources {
        println!("{id} {:?}", evidence.witness);
    }
    Ok(())
}
```

Supply the actual session and decision clock. `agreement()` is a ranking
signal. It never overrides a conflict, establishes identity or reinforces
a memory. Use `review_recognition` for the original first-five policy.
Ordinary recognition alone pays no cost for the wider review.

## What helped

All models used the same training rows. At the selected depth, compare
literal counts (`bag`), literal word order (`literal`) and the additional
order and neighborhood of Spectral landmarks (`landmarks`). The gate is
60% word-set Jaccard. An abstention scores zero. The numbered control
takes exactly twelve when possible. The five-place control completes
ties using the same 32-source limit.

| Split | Signal | ROC AUC |
|---|---|---:|
| dev | `familiarity` | 0.4910 |
| dev | `original_live` | 0.6120 |
| dev | `complete_5` | 0.6225 |
| dev | `truncated_12` | 0.6695 |
| dev | `bag` | 0.5268 |
| dev | `literal` | 0.6653 |
| dev | `landmarks` | 0.6696 |
| test | `familiarity` | 0.4875 |
| test | `original_live` | 0.6128 |
| test | `complete_5` | 0.6246 |
| test | `truncated_12` | 0.6748 |
| test | `bag` | 0.5547 |
| test | `literal` | 0.6679 |
| test | `landmarks` | 0.6747 |

The test gain over the original live review was **+0.06185**, with a
paired 95% interval of **[+0.05397, +0.06972]**. Widening from five
complete places to twelve accounted for +0.05009. At twelve, completing
ties changed AUC by −0.00009 [−0.00043, +0.00026] against numbered
truncation. The benefit there is stable membership. Spectral landmarks
added **+0.00674 [+0.00339, +0.01009]** over literal word order at the
same depth. These are separate comparisons with overlapping effects.

The 8,000 test rows contained 4,938 distinct probes. The intervals keep
the 1,616 components linked by repeated sentences together and condition
on the fixed bank and models. A tie extended the window on 2,800 rows.
On 157 rows the cutoff group was too large and was omitted. Of 98,356
candidates, 59,461 qualified. No query abstained. SQLite and the in-memory
index agreed on the reviews. After mapping opaque memory IDs to numbered
ones, all eligible source sets, individual reviews and aggregate scores
agreed on both splits. This stability applies to the review. The ordinary
scorer retains its original tie break.

## Local cost

Times are microseconds per scoped brain call. The replay alternated call
order on successive probes in one reopened local brain. It excludes
enrollment, loading model files, the two reference indices and grading.
`first` used individual memory reads. `reuse` also reused probe indices
and repeated comparisons. `snapshot` additionally read just the checked
source texts in one transaction. All three runs produced exactly the same
numeric predictions on both splits.

| Split | Implementation | Five median | Five p95 | Wider median | Wider p95 | Median paired increase |
|---|---|---:|---:|---:|---:|---:|
| dev | `first` | 321.31 | 628.88 | 449.15 | 811.17 | 101.00 |
| dev | `reuse` | 383.21 | 1114.58 | 490.38 | 1358.50 | 86.38 |
| dev | `snapshot` | 261.31 | 585.71 | 297.00 | 623.88 | 23.69 |
| test | `first` | 312.60 | 590.79 | 440.04 | 774.04 | 102.73 |
| test | `reuse` | 303.29 | 717.29 | 406.12 | 906.67 | 71.04 |
| test | `snapshot` | 324.27 | 824.29 | 368.04 | 889.83 | 36.21 |

The median paired time added by the wider window on test fell from
102.73 to 36.21 microseconds. Test p95 rose across runs for both
policies. Machine load varied, so these observations cannot establish
a general latency improvement. Measurements used the local nine-crate
offline build, release optimization level 2, 16 codegen units and no LTO.

## Reproduce

Run `python3 -B scripts/test_order_review.py` offline. The new archive
stores group sizes, numeric model margins, agreement scores, timings and
the original two source files identified by the frozen protocol hashes.
The [earlier archive](assets/order-review.zip) supplies verified weights,
grades and grouping IDs. Neither archive includes the source corpus.

For a fresh replay use the [same pinned files](ORDER_REVIEW.md#reproduce-the-checks)
and Python 3.10 or newer. Only a bank of first sentences sorted by
digest and unlabelled probes reach the Rust process.

```sh
set -e
cargo build --release --locked --no-default-features -p spectral --example order_bank
d="$(mktemp -d)"
for split in dev test
do
    python3 -B scripts/order_consensus.py --corpus "bench-output/$split.tsv" \
        --binary "${CARGO_TARGET_DIR:-target}/release/examples/order_bank" --out "$d/$split"
done
```

[Review code](../crates/spectral-recognition/src/order/consensus.rs) ·
[Scoped comparison](../crates/spectral/examples/order_bank.rs) ·
[Independent reconstruction](../scripts/order_consensus.py)
