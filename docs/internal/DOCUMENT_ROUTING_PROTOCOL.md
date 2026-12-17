# Query routing follow-up, 15 December 2026

This is a test-informed experiment. We have already seen the three
[BEIR results](../BEIR.md), including Passage's deficit on ArguAna.
Keep version 1 intact. No claim of independent validation.

Hypothesis: when a query itself spans several statements, one strong
sentence may cover only a fraction of it. Select TF-IDF cosine for two
or more statements. Otherwise select Passage. Count a statement when it
contains at least two whitespace tokens with a letter. End it at a line
break, end of text, or a token ending in a period, question mark,
exclamation point or semicolon. Use no dataset, document, label, score
or prior review to choose. Execute only the selected ranker.

Use the same 2,029 queries, archive checks, label-blind reader boundary,
tie breaks, self exclusion, metrics and paired bootstrap as version 1.
Check every selected list against the original offsets. Report both
route counts and wins, ties and losses against each fixed method. The
primary comparison is the three-collection mean nDCG@10 against the
strongest fixed method by that mean. Keep the route optional even on a
win. A fresh collection is needed to test generalization.
