# A second attempt when a quote cannot be located

16 December 2026, after [the first run](SCENE_ANSWERS_PROTOCOL.md).
The first pass found 201 exact answers with LocalIdf. Of the 647 cases
where the first message was annotated, 67 replies could not be located
and 11 did not finish. This follow-up is exploratory.

Give the same reader a single additional attempt on all unmatched and
unfinished replies across all ten orders (216 distinct requests before
deduplication). A new request contains the same question, speaker and
line with one-based word positions. Never provide the reference answer,
original prediction, scoring feedback or another source. Let the
reader choose inclusive word boundaries, select the speaker or abstain.
Verify positions against the original UTF-8 message in Rust and Python.
Retain every earlier grounded span and every abstention. Do not change
an empty retrieval or accept reversed, incomplete or out-of-range
positions. Keep the same model settings and official evaluator.

Report exact match, F1, additional requests, token cost and how many
newly selected spans cited unlisted messages. All earlier valid answers
are protected by design. A zero loss count here cannot establish that
a second attempt is always useful. Keep it opt-in.
