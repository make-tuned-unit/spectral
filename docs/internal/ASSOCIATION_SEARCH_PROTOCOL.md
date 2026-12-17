# Vocabulary transfer from earlier questions to fresh document searches

16 December 2026. Decision record before scoring the new rule on SciFact
and NFCorpus test. These test populations are familiar from earlier
[document](BEIR_PROTOCOL.md) and [response](RESPONSE_SEARCH_PROTOCOL.md)
experiments. Neither collection supplies a blind comparison.

Use the pinned BEIR archives. Develop on the 324 NFCorpus development
questions with the 2,590 training questions for fitting. For SciFact,
reserve the training groups whose sorted positive document IDs joined by
one space have a SHA-256 digest starting with a byte below 64. This gives
216 development questions and 593 for fitting. Refit on all 809 training
questions for the final SciFact run. No test judgment enters fitting.

Development explored local passage density, neighborhood overlap,
document length, phrase matches, single-key transfer, title and body
summaries, 2 to 16 expansion words, nearest questions, weighted voting,
normalized scores and reciprocal rank fusion. The exploratory
rank-based version reached about 0.336 on NFCorpus and 0.714 on SciFact
against about 0.320 and 0.711 for direct routing. A normalized-score
alternative reached about 0.340 and 0.719. Choose the rank version for
the live path because the scoped reader exposes authorized rankings
without requiring clients to rescore a potentially stale snapshot.

Keep the existing response policy for TF-IDF routes. On Passage routes,
retrieve up to 100 direct sources. Find the top eight positive cosine
matches among question patterns using log-frequency and smoothed IDF.
For each training question, sum the unit vectors of its distinct relevant
titles, normalize and keep up to 48 terms with 16-bit weights. Give each
neighbor a vote proportional to cubed cosine. Remove original query keys.
Use up to 16 remaining terms in a second search at the same clearance
and clock. Sum 6/(6 + zero-based rank) for the direct search and the
same weight times the best cosine for the expansion. Resolve ties by
earlier direct rank then earlier expansion rank.

Measure paired nDCG@10 change from the deployed response policy separately
on each test collection. Also compare literal alphanumeric tokens and
a shuffled recognition control. For the latter, order training rows by
SHA-256 of question text, then rotate their title lists by half the
population. Hold everything else fixed. Report recall@100, MRR@10,
the effect after removing repeated questions, and overlap with sources
judged in training. Group identical positive document sets for paired
95% bootstrap intervals using the earlier 10,000-draw estimator.
Keep every test question. Confirm all full means with NIST trec_eval
and compare actual stored delivery receipts to the first eleven results.
