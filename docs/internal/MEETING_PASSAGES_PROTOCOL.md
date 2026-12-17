# Retrieving passages from scoped dialogue

16 December 2026. QMSum's test file is familiar from the
[dialogue](../EVIDENCE.md) and [citation selection](../CITATION_CHOICE.md)
experiments. Use the released validation file as the first check after
freezing this model, then report the original test file separately.
The baseline rank lists were built before the freeze. Only the training
queries and judgments informed the packing and estimator choices.
These are passage localization measurements. Summary quality is outside
this experiment.

## Choices made on the training file

Use the first 120 meetings (782 queries) to fit exploratory models and
the last 42 (313 queries) to compare them. Test 2, 10 and 40 training
passes, plain relevance, several distance penalties and mixtures of
direct matches, breadth and nearby context. Choose 40 passes and a
fixed three-pick cycle. On two picks prefer direct hits by a factor
of 1.5 and discount turns within eight visible positions of an earlier
selection. On the second pick use unchanged model scores. Refit using
all 162 training meetings and 1,095 questions. Three models use the
same sets of up to 40 visible anchors and at most eight adjacent
messages on either side. Include all candidate positions in the loss,
with equal total weight per question. No answer text, annotated topics
or evidence bounds enter prediction.

With those 40-pass settings on the training subset reserved for design,
the first six messages recovered 668 annotated turns and reached 266
passages. At 40 messages those counts were 2,093 and 317, compared with
1,902 and 310 from Dialogue. Plain relevance reached 2,594 turns and
297 passages at 40. Keep both results visible.

## Frozen comparisons

Primary outcome is coverage of the union of annotated turns with
Spread versus Dialogue at 40 messages and 6,000 bytes. Report distinct
annotated passages touched, questions with no evidence, first hits,
actual bytes and messages, and the six-message prefix under the same
byte ceiling. Count both endpoints and keep every specific query.
Resample whole meetings, paired over 10,000 draws with seed 421.
Compare the same packing on individual versus neighborhood features,
lowercase literal versus recognition keys, and BM25 versus Spectral
anchors. Include ranked-only output, plain Balanced and BM25, BM25
with immediate neighbors, and plain Dialogue. Also cap Spread at
Dialogue's actual returned count and bytes for each question by skipping
over-budget records without searching past its 40-message list.
Report gains and failures. Keep the default unchanged.

Frozen SHA-256 values

```text
4971cc13dca78bce4cedfba66cb78a4db745a2ce4962a3ae63089a06651b2026  crates/spectral/src/turn/passages.rs
e467b3eea75b133637a10be29a09d29c15f21be6351713fe24b9e0011eba5beb  crates/spectral/src/turn/passages/fit.rs
7a30d62bfdb4a68df54fbeb5f6b45dad64d5a2fa1da6ada2833bdb94448da18a  crates/spectral/examples/meeting_passages.rs
3288b1bd12c78c0c0cca4afbf97bb31e76d0414e42e42325e2796fd939ca1691  crates/spectral-ingest/src/sqlite_store/encounter/dialogue.rs
caef71208a9b9afba8ee165d3440d9b003389519407d71f7d42e45eb7b724c44  scripts/meeting_inputs.py
28ad306c1be5280f97f3247fe7bf439d897899fe02fe590a409c006e59b9e74c  models/individual.model
b79862ee76c44dec9bb03c2bb5960cbada4c83bc4a3f61cc6f79146eb67d8357  models/literal.model
b8e7b8f7d251abd5ecbd86ff948472190dbe62e38ed19b7e89b68ae5d0deaf5c  models/neighborhood.model
553d327456eddd3ede441b5d79ca62276bf97a10f8a924dfc7809b2b635161a9  train.ranks
bcf669a836e42436d1afb3ad3b38998957bade95e82068dd8e97345ad9fb290e  val.ranks
e252d59cc3ac7d0a7b8e1df7adfadb9085ec2922b11d411c8683dbf240e5155b  tst.ranks
```
