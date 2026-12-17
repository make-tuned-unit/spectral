# Do the first six dialogue turns help a reader?

Local plan, 16 December 2026. Written before generating the new reader
replies. The corpus, retrieval results and earlier Balanced calendar
replies have already been examined. Treat this as exploratory.

Use all 320 temporal questions, the frozen rankings and the same local
reader from the [calendar experiment](CALENDAR_ANSWER_PROTOCOL.md).
Take the first six distinct messages in each saved order, retaining the
original speaker, session date, text and source-local calendar hints.
Hold the prompt, model digest, decoding options and scoring fixed.
Source numbers refer to the order shown to the reader in each condition.

The primary comparison is **Spectral Dialogue against SQLite BM25 with
neighbors**, both with calendar hints. The primary measure is an exact
normalized answer with a citation to any annotated source. Count unknowns
and invalid replies as misses. Use the existing paired whole-conversation
bootstrap (10,000 draws, seed 77) and give wins, ties and losses. Examine
all ten conversations. Treat question-level McNemar as descriptive.

Also compare Dialogue with Balanced, BM25 with neighbors with plain
BM25, and Balanced with plain BM25. Report support present, citation hits,
answer-only matches, prompt tokens and incorrect or missing citations
separately. These are secondary diagnostics. Do not choose the headline
comparison after scoring.

Use the pinned calendar experiment cache for identical request hashes.
Rotate the order of new requests by question. Run each distinct request
once, retry transport failures only and retain the raw replies. Score
offline after completing the full set. No answer labels or evidence IDs
go to the renderer or model. Do not change a default based on this run.
This tests four frozen rankings with one reader on known questions and
does not establish an official LoCoMo score.
