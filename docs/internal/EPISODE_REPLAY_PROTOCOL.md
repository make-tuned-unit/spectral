# Comparing repeated episodes

Local plan recorded on 15 December 2026 before scoring. Event counts, case lengths, timestamps, ties and the number of distinct observation windows were inspected to plan the replay. No parameter selection on the test scores.

## Question

Does remembering the steps before a common cue improve the evidence about what came next? Can an independent reader verify the actual records? A majority says what most of these episodes contain. It does not establish success, causality or the right action now.

## Data and scope

Use [Tax et al.'s public logs](https://github.com/verenich/ProcessSequencePrediction/tree/master/data), `helpdesk.csv` and `bpi_12_w.csv`, including repeated events. Use all and only the activity IDs and timestamps within their original cases. [The paper](https://arxiv.org/pdf/1612.02130#page=8) evaluates next activities on prefixes of length two or more. This replay adds strict time separation, discards ambiguous cases, permits abstention and evaluates historical evidence. Its scores are specific to this protocol.

- Set the cutoff to the first event of the case at zero-based position floor(2N/3) after sorting cases by start time. Use all cases starting at or after that instant for testing and only cases ending strictly before it for history. Drop cases with ties or non-increasing times. For ordering, interpret the exported wall times on one common UTC clock.
- Import earlier events as separate public memory records in a temporary brain, each case in its own episode. The reader sees no test case IDs or labels. No historical episode comes from a test case. No updates during the replay.
- At each test prefix from two events through the penultimate event, pass at most the last 16 activities. Score the actual next event. Deduplicate identical input windows for computation only. Every prefix contributes to the denominator.
- Find the longest exact suffix of at least two steps shared by at least two earlier episodes. Each episode has at most one vote. A conflicting loop or an occurrence at the end of a case with no visible successor prevents a vote. Keep both in the denominator. Require two votes and a strict majority. No fallback to an easier suffix on a split.

## Controls and checks

Primary comparison is the difference in next-event accuracy against the most frequent transition after the last event, on prefixes where both answer. Also compare with a one-vote majority after the cue alone, and the most frequent transition from the same ordered suffix when repeated occurrences count separately. Frequency ties use ascending text order. Report accuracy conditional on answering, coverage and correct answers per probe for each method, including abstentions. Report changes, wins and losses on matched prefixes and descriptive 95% intervals resampling whole test cases with 5,000 draws, seed 161202130.

The evaluator independently enumerates historical windows in forward order. It checks the lengths, support, disagreements, missing successors, majority and one cited successor per distinct outcome against the reader's results. The Rust index searches backwards from the final cue. Preserve contradictory findings and no-answer cases.

## SHA-256 before scoring

```text
01f51e5536c6677f06db37a4df0d6d00a2dc0ef8c454486d07ae1cc3dacf6119  crates/spectral-ingest/src/sqlite_store/encounter/continuations.rs
23cfde23481b8b719179f7be7e6bb0bd6209fec173fb8a4a2b9dc4ce8c67122b  crates/spectral/examples/episode_replay.rs
2fbcfe1d7d253ea87c07c9930276117e8675cfe1ff307e2cbdbb12b21c4e9083  scripts/episode_replay.py
```

## Follow-up analysis added after scoring

The original comparison tied the last-event control on matched Helpdesk
prefixes and lost on BPI. We then added an observational question about
citable precedents. This is an exploratory analysis of known data.

The index now keeps sightings separately from votes. The reader gained
an optional `--follow-ups` output, listing each observed successor and one
witness even for events seen only in a contradictory or unfinished episode.
In ordinary mode, both original evidence files and the complete score report
were reproduced byte for byte. The original Python evaluator is unchanged.
The follow-up checker independently verifies episode counts, basis, support
and the cited event against the raw logs. Overall disagreement coverage pools
prefixes from both datasets. It is descriptive and has no statistical
independence assumption.

### SHA-256 after the extension

```text
ebb7707f67b178f54be2ee96213df8fd819fad29f49d6553b7eb960bbfbdc366  crates/spectral-ingest/src/sqlite_store/encounter/continuations.rs
2ce50cd464d12dacb08e3c874604715a5d6746e0bdd9342f54204d3ee0e1bf6a  crates/spectral/examples/episode_replay.rs
2fbcfe1d7d253ea87c07c9930276117e8675cfe1ff307e2cbdbb12b21c4e9083  scripts/episode_replay.py
711a97607200505a088b216aa6b52d96b87e9c6251152656c3b42dd4b76b3158  scripts/check_episode_followups.py
```
