# Does a date copied from a citation hide a less precise period?

Local plan, 16 December 2026. This is a follow-up on a known corpus.
MiniCPM replies, reference formats and examples of copied message dates
have been examined. Fix this plan before running the second reader or
grading corrected answers. Keep every one of the 320 eligible questions
from the [previous study](../RETRIEVAL_ANSWERS.md).

## Primary comparison

Use local Gemma 4 E4B IT QAT with the frozen first six Balanced messages
and existing calendar hints. Reuse the previous instructions, output
schema, token limits, seed and temperature. Keep its first complete
response per request. Retry only transport failures. Compare each reply
with that same reply after the source check. Never replace the citation.
Use every question in the primary measure, even if no rule fires.

The measure is the previous exact normalized answer with a matching
annotated citation. Keep the existing scoring code and normalization.
Count unknown, missing, malformed and unfinished answers as misses.
Report wins, losses, ties and paired 95% intervals resampling the ten
conversations 10,000 times with seed 77. Show per-conversation changes,
answer-only counts, changed replies and remaining misses. A citation
match alone cannot establish whether an answer follows from the text.

## Rule fixed for both readers

For a question starting with “when”, consider only valid one-source
replies giving a calendar day that equals the cited message's own date.
Require a single unqualified “last” or “next” week, weekend, month or
year in that message. Decline conflicting time cues, numeric dates,
explicit weekdays, competing relative expressions, quoted time frames
and qualified periods. Skip weekend readings on Saturday or Sunday.
Keep week and weekend answers relative to the source date. Use only
month and year or year for those periods. Never pick a representative
day. Leave all other replies untouched. Do not turn an unknown into
an answer or move the citation to a different message.

The rule may read the question, the proposed date and the one cited
source. It receives no task labels, dataset identifiers, reference
answers or annotated source lists. It must remain opt-in. The application
still needs to check that the period describes the event being asked about.

## Secondary and diagnostic checks

Replay the archived MiniCPM replies for Balanced, Dialogue, BM25 and
BM25 with neighbors through the same rule. Report all four even when
they do not improve. These are development results on the same questions.
Check abstention and date boundaries with independent synthetic cases.
Do not treat changes in exact string match as proof of general reasoning
ability, or a second reader as an unseen dataset.
