# Choosing replies for a short context

16 December 2026. This is a local development comparison on familiar
LoCoMo and QMSum transcripts. Earlier results and examples are known.
Freeze the comparison before scoring the new orders. No reader inference.

Use the existing evidence replay and exclusion rules. Rank at most the
first 40 Dialogue records fitting 6,000 bytes. Give the actor at most
six messages and 6,000 bytes including newlines. Compare with the first
six of each published Balanced, Dialogue, SQLite BM25 and BM25 with
neighbors order. The new orders can only permute the existing Dialogue
pool. No new sources, speaker metadata, session labels, answers, category
labels or relevance judgments may enter the ordering code. The text
already includes the original speaker prefix.

Compare the original order, a speaker preference, recognition key coverage
and their combination. Prefer a single speaker named in the query, reduce
the priority of questions and use matching content in the utterance.
A short answer can borrow partial support from a question immediately
before it, only when the recorded neighbor link and times establish the
order. Retain a preference for earlier ranks. Do not change the delivered
hit order, visibility boundary, time cutoff or meaning of neighbor credit.

The primary contrast is combined vs ordinary Dialogue for LoCoMo cited
turn recall across all 1,438 scored questions. Use the existing paired
conversation bootstrap. Report all controls, full coverage and misses,
six-message temporal coverage and each question type. Also report
reciprocal rank of the first annotated turn and position-one hits.
Apply unchanged to QMSum, including distinct passage coverage and zeros.
Do not sum outcomes across methods. Keep all results including losses.
No inference about final answers follows from a retrieval comparison.
