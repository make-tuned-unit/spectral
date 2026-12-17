# Checking the event behind a proposed date

Local development plan, 16 December 2026. Both readers' previous
answers and the two wrong-event examples are known. This is a regression
and transfer check within a known corpus. Record all outcomes, including
correct answers lost when a suggestion is withheld.

Use all 320 LoCoMo temporal questions and the five frozen response sets
from the [period review](../PERIOD_ANSWERS.md). Preserve the renderer,
prompts, original model replies, citation numbers, previous suggestions
and the exact answer and citation scorer. No new inference. Only a
valid reply with a complete day and a valid citation can be reviewed.
The checker sees the question, proposed day, cited text and recording
date. It receives no rankings, question IDs, labels or other messages.

Compare these policies in order.

1. The earlier copied-day period rule, reproduced from the archived
   checks and verified against the current Rust implementation.
2. Keep those suggestions only if the sentence containing the period
   carries evidence of the requested event. Use recognition keys, exclude
   speaker labels and incidental companions, and withhold on incompatible
   statements such as explicit nonattendance elsewhere in the source.
3. Separately measure the same event check on other precise answers.
   It can also suggest a single unambiguous relative day, or preserve
   a source period when the proposed day differs from the recording day.
   Never turn an unknown into an answer or change the source.

The primary comparison is 2 vs 1 for Gemma with Balanced retrieval.
Report suggestions on unannotated sources and exact answers with a
matching citation together. Rejection alone can lower the first count.
Inspect how many previous gains survive, and how many answers change.
An unannotated source is a proxy, not proof that the event is wrong.
Show all four MiniCPM controls, both policy comparisons, conversation
bootstrap intervals and the retained original answers. Do not add
results across overlapping question sets.

Check positive and negative fixtures separately, including speaker names,
distinct events with shared companions, denial across sentences and
relative dates from different sources. Require stable one-based citation
numbers, scope, no automatic feedback, and agreement between the direct
and live checks. Keep the new method advisory and opt-in.
