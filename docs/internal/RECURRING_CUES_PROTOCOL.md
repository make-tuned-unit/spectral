# Finding unfamiliar sources through recurring recognition cues

16 December 2026. Frozen before running this method on either test
split. SciFact and NFCorpus are familiar BEIR collections. The earlier
[scaled review](../SCALED_REVIEWS.md) results motivated this experiment.
We are testing a reader that uses no training questions or relevance
judgments. The main comparison is against [response search](../RESPONSE_SEARCH.md),
which uses the same first lookup and the same route for long queries.

## Development

Use the [existing development questions](ASSOCIATION_SEARCH_PROTOCOL.md).
A pairwise linear reranker trained on cue coverage, order, positions,
frequency, length and first-pass strength produced small, inconsistent
gains. Instead, explore terms from the first 1, 3, 6, 8, 12 or 20 matches.
Compare title, body, joint votes, rarity in the first 100, uniform,
rank and score weighting, a second source requirement, additive score
or reciprocal rank fusion, secondary weights from 0.125 to 1, and
protecting up to five direct hits. Choose a common rule with two sources
and two protected hits that improved development recall and nDCG on
both collections. Development probes were exploratory. Use the complete
reader below for the reported numbers.

## Rule

On Passage queries use the first 100 direct hits, with votes from the
first eight only. Use Spectral content keys, folded to lowercase.
Exclude query terms and terms outside 3 to 128 bytes. At zero-based
position i give a term 4 / (4 + i) times the sum of two for a title
match and log(1 + body count). Count one vote per source, ignoring
repeated identical title and body pairs among the eight. Require at
least two supporting texts. Multiply total votes by the square roots
of support count and log((1 + pool size) / (1 + document frequency)).
Use natural logs. Skip zero weights. Retain the strongest 16 terms,
breaking ties by key.

Search for these terms at the original clearance and clock. Keep the
first two direct hits in place. Combine the direct and secondary lists
by the existing reciprocal rank formula with coefficient 0.5 for the
secondary list. A direct hit at position i receives 6 / (6 + i).
Resolve ties by direct then secondary position. No usable terms leaves
the original ranking intact. TF-IDF queries retain response search.
No evidence becomes a review or an observation.

## Checks

Use change in recall@100 as the primary comparison for each collection.
Report nDCG@10 and MRR@10, queries gaining or losing relevant sources,
results on the pre-existing subset with no previously relevant source
and counts for individual unfamiliar sources. Keep paired 10,000-draw
intervals grouped by positive source set. Check against NIST trec_eval.
Compare literal terms, allowing a single source, dropping the title
weight, and removing protection of the first two. Compare live SQLite
receipts to the offline rankings. Report adverse or uncertain effects.
The earlier training judgments may be used only by the scorer to
define familiar and unfamiliar subsets.
