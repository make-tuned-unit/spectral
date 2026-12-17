# Word order in a familiar sentence

16 December 2026. Follow-up to the public R3 experiment. The earlier
PAWS-Wiki test results, the current engine's score on the same split,
class counts and duplicate counts were known. No new test predictions
were used to select the order features or the ensemble. Freeze these
choices before generating them. This is a local protocol record.

Fit each model on 49,401 training pairs only. On 8,000 development pairs
the first 96-tree version reached 85.775% accuracy with landmarks and
85.2% with literal order. Adding exchanged-neighborhood features and
increasing to 192 depth-three trees reached 87.9625% and 87.2375%.
Use the latter version. The models share the estimator and settings.

Primary outcome is **labeled pair accuracy** over all 8,000 test pairs,
agreeing only at a positive margin. Report counts, F1, ROC AUC, and the
change from literal order and bag counts. Also report Jaccard, normalized
longest common subsequence and single-source Spectral familiarity as
ranking controls. Give every score that ties half credit for AUC.

Separately repeat the **all-enrolled R3** question, keeping multiplicities.
Enroll every first sentence in SHA-256 order of raw UTF-8 bytes. Send
only second sentences as probes. Never pass the paired ID or label to the
recognizer. Score the mean logistic agreement over up to five ordinary
retrieved traces sharing at least 60% literal lowercase alphanumeric
word-set Jaccard with the probe. Count an abstention as zero. Preserve the
actual familiarity score and report both. Repeat identical probes must
receive identical scores. Include first-trace and maximum-score controls.
Development explored first, best overlap, maximum, minimum and mean
aggregation, overlap gates from .25 to .8, deduplication, votes, raw
margins and logistic scores. Landmarks with the selected gate and mean
logistic score reached .61126 AUC on development.

Use paired 95% normal intervals from cluster sums of centered per-row
accuracy or AUC influence. Connect rows transitively whenever either
sentence repeats exactly. The intervals condition on this fixed bank
and fitted models. Never train on an evaluation label or select a test
subset. A model review is separate from identity, provenance, authority
and any reward.

Frozen SHA-256

```text
bbfcd73cf3297b5cb9bcc7462d744d3d3aabd5ad371c29336604996a1fc3bfa1  crates/spectral-recognition/src/order.rs
a3317dc61d4d89bdfd1e82123bd9c2ccbd472c4df4414d621e9e69d55082074d  crates/spectral-recognition/src/order/fit.rs
768f53acead6fc0ddbeee5e73e6d82f8c3191246efe9190aebd964a80e82a4bd  crates/spectral-recognition/examples/order_review.rs
a2e7c2e0366cf7f266f72d65abefc11146afdd640ca10a0b5ead512fea136fcd  models/bag.model
535bf3a95730ce95960c2182b73344ffeb572381dc5b1d4790bace5c86aaa688  models/landmarks.model
96ac8ff9a166e92bc346a52ed136efda63da572e6221dea6370c629edd59b5e7  models/literal.model
```
