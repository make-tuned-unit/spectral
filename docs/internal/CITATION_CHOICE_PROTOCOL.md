# Selecting among delivered citations

16 December 2026. Prior FriendsQA test results, including the
[one-message reader](../LEARNED_SPANS.md), are known. The six-message
LocalIdf order has 989 first-six hits and 647 first hits on test.
Can we recover more exact answers in that fixed delivery while reducing
the number of answers on unlisted messages?

Fit on the training file alone. Generate training orders with the same
live LocalIdf delivery at six messages and 6,000 bytes. Divide whole
training episodes into four groups. Generate each group's span features
from an extractor fitted on the other three groups. At evaluation use
the frozen one-message recognition model and the published development
and test orders. Use only the question, the delivered content, the
retrieval order and the relative chronology of those messages for
selection. No global scene position, ID, answer key or other message may
enter the selector. An empty delivery always counts as a miss.

Compare forced source selection to the original standalone recognition
reader on citation one. Report a second, selective version with a single
cutoff chosen on development to keep unlisted answers below the
development MiniCPM reader's count (344). Preserve all 1,182 development
and 1,201 test questions, including abstentions. Report answer coverage,
quotes on unlisted messages, selected hits, exact answers, F1 and losses.
Compare to the original actor and combination too. Check for contributions
from recognition, other visible speakers and messages, and the span model
by retraining controls. Use the original split-context evaluator and
paired resampling of whole episodes as in the one-message study. Freeze
the choices and weights before new test predictions. Keep this opt-in.

## Frozen after development, before test inference

Primary comparison is Joint against the first-message recognition
extractor. Fit all five selectors with ten passes over the same four
training folds. Use the recognition extractor from the prior archive
for every evaluation arm including the literal selector. Also compare
the selective Joint variant to the frozen MiniCPM and hybrid runs.
Accept its output at 300,000 parts per million or above after rounding.
The cutoff only discards answers. It never selects another citation.

We inspected 1, 4, 10 and 25 passes on an earlier feature set and
retained ten. Adding speaker transitions at ten passes changed
development from 286 to 289 exact answers and F1 from 34.93 to 35.08.
The 0.30 cutoff retained 265 exact answers, with 302 unlisted quotes.
We considered cutoffs from 0.20 to 0.70 and chose a margin below the
original reader's 344 unlisted quotes. The 0.27 cutoff retained 269
exact answers with 341 unlisted. Use 10,000 paired episode draws,
seed 213. Report the direction and uncertainty even for regressions.

Frozen SHA-256 values

```text
49e03af75789eb6e4d58c4ff98d95ff4d420c348dba8d1f7cd627c87ffd4000d  crates/spectral/src/extraction/citation.rs
efbf957d93603a6fc6be9d88703cee8fb80befd0d114d3660349bafbffccd4d1  crates/spectral/src/extraction/citation/fit.rs
cd9d4213502e4db4cc09b3f5076792b8ee1a23d344dbfcbd78c3c278ed61a12a  crates/spectral/examples/citation_model.rs
46238e85cb3c52842e2b72ef429a10daf4a79bdac380593c01d6fc74e06d9524  crates/spectral/examples/quote_check.rs
3f2032071db6e6fed0053a905cff29b4745395c706712b9f3e47704d4455dbbd  scripts/citation_data.py
573b1a372d9ca31e3285e36469bf84cf0ca6df065a28cef2e5cdd73034fd564a  scripts/citation_predict.py
c387f4370eb5a697271095f96c1f1ff7e24be099a29e88ed29fa331155b2fffc  scripts/citation_score.py
5013fc3d6596f39195f02afb03c934e841ef04d593aa586fe4875e97849c21ea  single.model
5d2fda68e647f4277777c51b55ae8e752e4eb9bd5882f27ff7e25ff12701217f  dialogue.model
ab148b1073597c6f8d9ff9cb6c130ce151150dbeacf5fdff022388939fadf2f5  unordered.model
aa87c85bb229b938790dbbee7f93529238e18a1ed571028cda86a1b9e1bc14b8  literal.model
83d92db985ce10a622877f22eb6a49f6241e20d5665922603be253a6a55847c1  joint.model
749972a6c2e99f399263dfb0acef6ac00232117249cbbbb60411bccc62589539  trn.snapshot
975f77d91a05a4a4c39b09124bf281014ef3eb8793da070440a7d38e03cfbb62  dev-report.json
```

## Follow-up transfer check

After the FriendsQA results, before scoring transfer, use the same Joint
weights and the same 0.30 rule on both old Combined and LocalIdf orders
in LoCoMo and QMSum. No fitting or cutoff changes. Count whether the
selected message is in the original evidence set. Count an unavailable
prediction as a miss. These are familiar collections with different
annotation tasks. Report source selection alone and group the paired
resampling by conversation or meeting.
