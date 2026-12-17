# Finding answer evidence in a new dialogue collection

16 December 2026. Use the [FriendsQA files from Emory](https://github.com/emorynlp/FriendsQA/tree/master/dat).
The filenames used by the [project's loader](https://github.com/emorynlp/FriendsQA/blob/master/python/src/transformers/data/processors/friendsqa.py)
and the episode ranges in its README disagree. Follow the filenames.
We checked hashes, file structure, titles and sizes of both files, and
examined development examples. Reserve all 1,201 questions in the 113
scenes of friendsqa_tst.json for one evaluation after development.
Use friendsqa_dev.json for method selection. Keep the two files separate.

The primary metric is the fraction of questions where the first message
contains an annotated answer. Any listed utterance ID counts, including
a speaker answer. Count ties between duplicate texts by position, never
by string. All questions stay in the denominator. Report hits in six
positions, reciprocal rank through six, and misses as well. This is a
retrieval test. It cannot be compared to span extraction scores.

Use one fresh brain per scene. Keep full speaker labels in file order,
joined with a space. Keep punctuation and word spacing from the file.
Assign synthetic timestamps one second apart to preserve order only.
Pass only these messages and question strings to ranking. Keep the same
six-message and 6,000-byte limits as the [earlier study](../REPLY_RANKING.md).
Compare the frozen Balanced, Dialogue, Combined and SQLite FTS5 BM25
orders, including BM25 with the same expansion and Combined selector.
For a new selector keep the same Dialogue pool, and test it on the
BM25 pool as well. Verify the actual order of the numbered delivery.

Choose at most one new method on development data. Record the decision
and its implementation digest before running the reserved split. Keep
all results even on a loss. The main comparisons are the chosen method
against frozen Combined and plain BM25. Report paired gains and losses
and 95% percentile intervals from 10,000 paired bootstrap draws of whole
episodes (season plus episode number), seed 213. Treat intervals with
caution given the small number of episodes. Recheck earlier LoCoMo
and QMSum tasks for regressions. Keep defaults unchanged.

## Decision before scoring the reserved file

Choose `ReplyRanking::LocalIdf`. On development we tried equal, inverse
and logarithmic weighting, different speaker weights, position offsets,
overlap boosts, question penalties and borrowing strengths. The Rust
method put evidence first 627 times and in the first six 1,002 times
out of 1,182. Use all recognition keys from both the label and message
with equal weight. Count each key once per visible turn. Weight a matched
key by one plus floor(log2(pool size / matching turns)). Ignore absent
keys. Keep the input order when no keys match. Otherwise use the Combined
overlap and reply rule with these weights, no separate speaker multiplier,
and a factor of 3 for questions and 4 for other messages.

The SHA-256 of `crates/spectral/src/turn/replies.rs` is
`b993b31241a773cb599f78df6d32f2f18a2ad5629bab93f1a66af4cc8b3a5dd4`.
The SHA-256 of `crates/spectral/examples/evidence_replay.rs` is
`8e3ce01d53cf7659eb42f964879980a4b89c5d232d6d5c08bbe0e05470335300`.
Report timings separately with both orders on the development split.
