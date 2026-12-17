# Learning search terms from prior questions

**16 December 2026.** Spectral can use earlier relevance judgments to
find words missing from a question. On the two BEIR test sets, this
brought a relevant source from outside the direct top 100 into the
first ten results for 10 SciFact questions and 48 NFCorpus questions.

Keep this option for collections with recurring sources and authorized
training examples. The improvement depends heavily on overlap. On the
104 SciFact questions with no previously relevant source, we counted
one win and six losses. No NFCorpus test question met that condition.
There is no demonstrated benefit here for an unfamiliar collection.

[Decision record](internal/ASSOCIATION_SEARCH_PROTOCOL.md) ·
[Rankings](assets/association-search.zip) · [Full results](association-search.json) ·
[Engine comparison](ENGINE_LIFT.md)

## What changed

An example links a training question to one or more relevant titles.
The [model](../crates/spectral/src/turn/associations.rs) represents the
question with hashed counts of Spectral recognition keys. It stores
up to 48 weighted title terms per example. Training offsets have no
role at lookup time. The caller owns the vocabulary and its permissions.

For a Passage query, up to eight similar questions vote for words absent
from the query. Their weights are cubed cosine similarities. Spectral
searches again with up to 16 words at the same clock and clearance.
Each lookup supplies up to 100 candidates for a small delivery. A source
at zero-based rank *r* receives 6/(6 + *r*) points from the direct list.
The second list uses the same formula multiplied by the best cosine.
Add the points for duplicate sources and break ties by direct rank,
then by secondary rank. An empty suggestion leaves direct ranking intact.
Multi-statement TF-IDF queries keep [response search](RESPONSE_SEARCH.md).

```rust
use spectral::{TurnRequest, Visibility};
use spectral::turn::associations::{AssociationExample, AssociationKeys, AssociationModel};

let titles = ["Orchard irrigation", "Freight timetables"];
let examples = [AssociationExample { question: "watering trees", relevant: &[0] }];
let model = AssociationModel::fit(&titles, &examples, AssociationKeys::Recognition,
                                  Visibility::Public)?;
let index = brain.document_index(Visibility::Public)?;
let request = TurnRequest::query("watering trees", Visibility::Public);
let result = brain.prepare_turn(&request)
    .with_associated_documents(&index, &model, 10)
    .deliver()?;
if let Some(trace) = &result.association {
    assert_eq!(trace.ranks.len(), result.turn.hits.len());
}
```

The last document selector on the plan wins. History, graph and
dialogue collection still use the original request. Only the final
delivery appears on the receipt under `associations-v1`. Suggested
words do not become observations or feedback. Both searches can add
work, especially when the index has to be rebuilt. This study measures
ranking and delivery agreement only.

Protect profiles and suggestion traces like the training data. Title
terms are readable and hashed query keys can be guessed. Set the profile
visibility to cover all training material, isolate profiles by audience,
and retire them when access changes. The caller must authenticate any
stored profile before loading it. Serialization checks its structure.

## What the controls show

All four columns below give mean nDCG@10. Direct is the previous
`responses-v1` ranking. Literal replaces the learned lookup's recognition
keys with lowercase alphanumeric tokens. Shuffled rotates the links from
training questions to title lists while keeping recognition enabled.
The underlying document reader stays the same.

| Split | Queries | Direct | Literal | Shuffled | Recognition |
|---|---:|---:|---:|---:|---:|
| scifact-dev | 216 | 0.7091 | 0.7115 | 0.7055 | 0.7127 |
| nfcorpus-dev | 324 | 0.3203 | 0.3298 | 0.2878 | 0.3355 |
| scifact-test | 300 | 0.7122 | 0.8105 | 0.6900 | 0.8105 |
| nfcorpus-test | 323 | 0.3386 | 0.3485 | 0.3141 | 0.3535 |

The links matter. The incremental value of recognition over literal
expansion remains uncertain. The paired intervals below use 10,000
bootstrap draws grouped by identical sets of relevant documents.
They measure sampling variation within each collection. Both test sets
were familiar from earlier experiments, so these are local comparisons.

| Test set | Recognition minus | Difference | Paired 95% interval | Wins / ties / losses |
|---|---|---:|---:|---:|
| SciFact | Direct | +0.0983 | +0.0719 to +0.1260 | 76 / 216 / 8 |
| SciFact | Literal | +0.0001 | −0.0111 to +0.0111 | 22 / 260 / 18 |
| SciFact | Shuffled | +0.1205 | +0.0903 to +0.1534 | 77 / 215 / 8 |
| NFCorpus | Direct | +0.0150 | +0.0059 to +0.0244 | 72 / 188 / 63 |
| NFCorpus | Literal | +0.0051 | −0.0018 to +0.0124 | 56 / 197 / 70 |
| NFCorpus | Shuffled | +0.0395 | +0.0282 to +0.0511 | 97 / 195 / 31 |

After excluding training questions repeated verbatim under case folding
and whitespace normalization, gains over direct were +0.0968 on 298
SciFact questions and +0.0135 on 319 NFCorpus questions. Reuse of
sources is a larger concern. The 196 SciFact questions with at least
one previously relevant source gained 0.1548. The other 104 lost 0.0081
with a paired interval from −0.0278 to +0.0078. SciFact development
reserved groups by relevant source set, which left 204 of 216 questions
without a previously relevant source. Its gain was small and inconclusive.

| Test set | Reader | nDCG@10 | Recall@100 | MRR@10 |
|---|---|---:|---:|---:|
| SciFact | Direct | 0.7122 | 0.9387 | 0.6767 |
| SciFact | Literal | 0.8105 | 0.9670 | 0.7852 |
| SciFact | Shuffled | 0.6900 | 0.9280 | 0.6622 |
| SciFact | Recognition | 0.8105 | 0.9697 | 0.7850 |
| NFCorpus | Direct | 0.3386 | 0.2690 | 0.5487 |
| NFCorpus | Literal | 0.3485 | 0.3140 | 0.5577 |
| NFCorpus | Shuffled | 0.3141 | 0.2568 | 0.5434 |
| NFCorpus | Recognition | 0.3535 | 0.3201 | 0.5622 |

On NFCorpus the second search added a relevant source to the first 100
for 125 questions and displaced one for 83. A question can do both.
[Direct use of source reviews](REVIEWED_SOURCES.md) reached 0.3754
there in a separate study. These experiments do not establish whether
combining both kinds of evidence would help.

## Verification

Run `python3 -B scripts/test_association_search.py` to check the archive
without the original text. It contains question identifiers, graded
offsets, repeat and overlap indicators, rankings, expansion statistics
and delivered offsets. The test reconstructs the rankings and compares
every baseline against the previous response archive.

For a full replay, put the pinned SciFact and NFCorpus archives from
[BEIR](https://github.com/beir-cellar/beir#beir-available-datasets)
in `bench-output` and use
[trec_eval 9.0.8](https://github.com/usnistgov/trec_eval/releases/tag/v9.0.8).
The temporary directory holds training profiles. Remove it after review.

```sh
set -e
cargo build --release --locked --no-default-features -p spectral \
  --example association_replay --example response_replay
d="$(mktemp -d)"
bin="${CARGO_TARGET_DIR:-target}/release/examples"
python3 -B scripts/association_run.py --data bench-output --out "$d/runs" \
  --reader "$bin/association_replay" --live "$bin/response_replay"
python3 -B scripts/association_score.py --runs "$d/runs" --data bench-output \
  --previous docs/assets/response-search.zip --trec-eval /path/to/trec_eval \
  --out "$d/report"
```

The [runner](../scripts/association_run.py) fits twice and checks
identical bytes for each of the 12 profiles. Training uses 593 SciFact
questions for development, 809 for test, and 2,590 NFCorpus questions
for both splits. Search receives fitted profiles, unlabelled questions
and the document collection. The [scorer](../scripts/association_score.py)
checks all 48 full-split metric means against NIST trec_eval. The live
replay enrolled the documents in a temporary SQLite brain and reopened
it. All 623 test deliveries matched the corresponding first eleven
results or shorter available list. The reader checked 6,837 stored
members for order, identity, policy and unreported outcome.

Local verification used an offline nine-crate workspace with release
optimization level 2, 16 codegen units and LTO off. Some source files
in the main checkout were available only as cloud placeholders.
