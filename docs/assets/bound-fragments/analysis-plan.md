# Implementation details fixed before the new files

Use the source order of train files 100 through 109. Keep every fifth
dialogue outside memory starting at number five. Draw one eligible triple
per dialogue, using a Python random generator seeded with the string
`20261230:<zero-based index>`. Keep the first and last records of the
four-record span and either middle record. Normalize each utterance to
lowercase ASCII letter and digit runs. Keep empty turns in place as an
explicit marker. Probe the same triple in every condition. A swap exchanges
the first two records after both changes. A split replaces the second
occurrence of the first repeated decimal string with a fresh label.
A disturbed probe might still fit a record. Count support by exhaustive
search before drawing conclusions about false matches.

Implement the paired interval with 10,000 percentile bootstrap draws at
the dialogue level, seed 20261230. Also report a two-sided Hoeffding
interval for the mean difference with range [-1, 1]. Use the lower of
the two lower bounds for the gain check. Neither interval accounts for
workloads outside this sample or dependence between dialogues. Report
the control without consistent bindings as a separate comparison.
The source recovery criterion applies to the combined perturbation.

Measure full path recovery, streaming the same paths without explanations,
an independent index with a fixed three-record window, and a complete
scan. Rotate the first three in query order. Check the capped lookup
against the same scan separately. Repeat the whole fixed input five times.
Report the median of the five medians and the median of the five 95th
percentiles, in addition to the individual timings. A streaming speed win
requires a lower median and a lower 95th percentile than the index in
every run. This test excludes setup and the full cost of a live turn.

This supplements the initial protocol after development and before
replication. The development comparison showed that the original full
path implementation took longer than the dedicated index. That motivated
a streaming path visitor. No dataset from the reserved project splits is
included.
