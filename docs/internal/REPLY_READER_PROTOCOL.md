# Reading the reordered messages

16 December 2026. Separate follow-up to the retrieval-only plan,
specified before scoring either new ranking. Use the same 320 temporal
LoCoMo cases, message dates, calendar renderer, six positions and pinned
MiniCPM request as in the [reader comparison](../RETRIEVAL_ANSWERS.md).
Run Combined on every case. Reuse a previous reply only when the full
request fingerprint matches. Keep all 320 questions and all invalid replies.

Compare Combined with the frozen Dialogue replies on exact normalized
answer plus at least one annotated citation. Report Balanced, BM25 and
BM25 with neighbors as controls. Also compare first-source support,
support in six, citation, answer alone, abstentions, output errors and
prompt tokens. Use conversation-paired intervals with the existing scorer.
Measure raw replies first. Separately apply the previous optional event
date review to every ranking with the same eligibility and grading rules.
Do not change the prompt or retune the order after inspecting scores.
