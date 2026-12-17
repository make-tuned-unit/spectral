# Can source evidence select the answer?

16 December 2026. We know the [first reader results](../SCENE_ANSWERS.md).
The same 1,201 test questions remain a familiar comparison. Use only
friendsqa_trn.json from [Emory](https://github.com/emorynlp/FriendsQA/tree/master/dat)
to estimate a local extraction model. Use friendsqa_dev.json to choose
how to combine it with the existing MiniCPM reader. Never fit a
parameter to the test replies or reference answers.

Keep the previous first-message orders, prompt, answer normalization,
empty deliveries and all abstentions in the denominator. Preserve the
exact same actor replies on the test split. Build the development
control with the same prompt on LocalIdf. An extraction must point
to either the speaker or a contiguous whole-word range on that very
message. The model can reason from the question, the label, word
boundaries and recognition evidence. Do not retain training examples,
answer strings, names or reference IDs in the shipped weights. Do not
use additional generation to change the answer.

Primary comparison is the chosen combination against the original
LocalIdf reader. Report the independent learned model, the earlier
reader and the combination on every test order. Keep every change,
loss, rejected selection and answer on an unlisted message visible.
Use the original project's single-best split-context evaluator for
exact match and token F1. Resample the eight test episodes as whole
groups, 10,000 paired draws with seed 213. Report the outcome even if
it loses. Freeze the implementation, parameters and combination
choice after development and before running the new test predictions.
Keep production defaults unchanged.

## Decision after development and before new test predictions

The primary reader uses recognition keys. Fit 16 passes on 11,453
distinct training question and message pairs. Share features across
question forms and include distance to the closest key on each side.
For every nonempty delivery, leave an explicit reader abstention
alone. Otherwise take the learned choice if its normalized share
rounds to at least 200,000 parts per million. Keep the original
outcome below that cutoff and when there is no learned choice.
This can replace a quotation or repair an unlocatable or unfinished
reply. The share is conditional on there being an answer in the line.

Development explored 1, 5 and 16 passes, key distance and cutoffs
from 0 to 1. The chosen cutoff reached 258 exact answers to the
reader's 195 on 1,182 questions. Adding distance gained three exact
answers and 0.34 F1 points at that cutoff. Using only literal matches
in the same architecture reached 260 with slightly lower F1 and five
more quotes on unlisted messages. Retain recognition for the primary
comparison. Report both models in isolation and in combination, plus
a restricted variant that can only replace an existing quotation
(232 exact on development). Retain the same rule across all orders.

Frozen SHA-256 values

```text
de7d5c94e598c324056e0a972de4a8308ee6a90bd1e82b49c91ed80f0c1bb85a  recognition.model
32549ea77cd6cb03261ea6ea9a70c1b2b630bc0b5979d4cb85a4db4230afbda9  literal.model
e2684fd7fbb556ea0099aa4951786dbc44648465a66c44591512455e6df9c212  crates/spectral/src/extraction.rs
5569ca1df070d0d6439aaeb676b4b952d1397d2a8e613f873f2de3def1059f08  crates/spectral/src/extraction/training.rs
e650bb77da11b46a1836557f22160da24654f250795cacaf18c2fe3dcc1a01a0  crates/spectral/examples/span_model.rs
d4b067cd286e3c9fe322c09773361d958fb2337207f6fd17420e0f44bdd4d729  scripts/span_data.py
1ad3dcc8128937a75942d04639a625947e93ecd92f147f1f655d46ded1caf10c  scripts/span_predict.py
6c9c776371dda40ce9abd2359eb884a702dc07e235546fda29666ac45c5249d8  scripts/span_score.py
```
