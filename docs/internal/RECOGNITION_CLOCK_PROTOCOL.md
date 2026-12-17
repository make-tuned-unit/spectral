# Recognition replay plan, 15 December 2026

The two synthetic failures are known. Record this check before running the
LoCoMo replay. Use the same public input as the retrieval experiment, all
ten conversations, all 272 sessions, all 5,882 nonempty messages. Supply
message text only, without questions, annotations or speaker prefixes.

For each conversation build two temporary brains with identical memory
keys. Load every session into the first. Start the second empty. At the
end of each session, recognize its messages in the first using the active
session ID and the session clock. Look up the same messages directly in
the second, which has only earlier sessions. Only then add the current
session to the second brain. Use log order within a session, with synthetic
nanosecond offsets and the cutoff one second after the session timestamp.
Alternate episode IDs matching the session and explicit session links.

Compare every serialized fingerprint result, including evidence and
nonwinning traces. Also check the episode comparison against the complete
earlier-session index for each eligible history window. Use nonoverlapping
groups of at most 16 consecutive messages. Skip the history option only
where there are fewer than two distinct observations. Never skip scoring
a message. Query-only recall, feedback, model answers and relevance
judgments are outside this test.

As a contamination control, compare the unrestricted visible index in the
first brain against the same reference. This reproduces the fingerprint
inputs of the earlier situation implementation. This control includes
self-matches by construction. A difference measures exposure to excluded
evidence, not an improvement in semantic recognition accuracy.
