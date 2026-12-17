# Combining title evidence with a scoped review

16 December 2026. Decided before scoring the combined rule on the test
splits. Both collections and their test results on earlier readers are
familiar. Reuse the [association splits](ASSOCIATION_SEARCH_PROTOCOL.md),
the same fitted profiles, the reviewed reader's source version checks
and the same 10,000-draw grouped paired estimator.

On development data we explored coverage, word order and proximity,
rarity in a local shortlist, match positions, review strength, a second
search, direct title and body matches, activation thresholds from 0.25
to 0.5 and additive and multiplicative combinations. Standalone
position and proximity gave inconsistent gains. Matching learned terms
against the existing title list avoided a second retrieval. A half-scale
title bonus improved both development means without a loss on the
subset with no previously relevant source. That subset has just one
NFCorpus development query.

Keep response search for multi-statement TF-IDF queries. For Passage,
apply explicit training reviews and retain the first 100. Use title
evidence only when a suggestion exists with best cosine s at least
0.375. Keep the 16 or fewer voted terms from the existing profile.
For each candidate sum the fraction f of their total weight matched
at least once in its title. Let p and r denote the Passage and reviewed
scores and M the largest p among the reviewed shortlist. Use

    r + 2 s (r - p) + 0.5 s M f

Resolve ties by the reviewed position. A review rejection or an adverse
situation verdict blocks both additional terms and the original review
bonus. Apply this rule only to the first 100 even for longer deliveries.

Compare recognition against the same routed reviewed reader, separately
on both test collections. Keep literal and shuffled association controls
with identical reviews. Remove each extra score term separately. Compare
against response search and the earlier two-lookup association reader.
Check source overlap, repeated questions and actual SQLite delivery
prefixes. Report nDCG@10, recall@100 and MRR@10. The primary outcome
is paired change in nDCG@10 versus routed reviews. Reordering a fixed
shortlist cannot raise recall@100 over that baseline.
