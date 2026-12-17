# Conversation search: held-out protocol

Written on 16 December 2026, before either held-out set was scored. The rule,
the reader and the scorer are frozen at these SHA-256 digests.

| File | SHA-256 |
|---|---|
| `crates/spectral-ingest/src/document.rs` | `19b1cb9982303e822b856e9905b7507f7eaee8ee1413d3218a51cf6cc2361694` |
| `crates/spectral-ingest/src/document/conversations.rs` | `e80c16b257576024b7daeb5990eb717a121e3c49a5de3cbfe4d43e680976732b` |
| `crates/spectral-ingest/src/sqlite_store/encounter/conversation.rs` | `4edee0e5557976c71c96a2d40ca2bbaf1a22da49cf271fd49dfb4c7a6563003f` |
| `crates/spectral/examples/conversation_replay.rs` | `50e91574638ec367d0b360109af0fc3f984cff87a407b66356b9189a10547044` |
| `scripts/conversation_search.py` | `8d811c0b62a5de339ebbbea2e547ac247b326d76259b683d8901587bec9ed06a` |
| the built reader (arm64 macOS, `opt-level=2`) | `781cbb32d54423e7eefddba4e64293de15674ae74b5c596b1e2a8460e5972dcb` |

## What was already seen

The rule was designed on LoCoMo, the QMSum test split and LongMemEval-S. Its
constants were chosen by looking at those results. They are development sets
and support no general claim.

Before freezing, the finished engine was checked against the design prototype.
It finds 77.37% of LoCoMo's evidence (prototype 77.35%), 13.48% of QMSum's
(13.47%) and 83.93% on 60 LongMemEval questions (83.93%).

REALTALK and ConvoMem took no part. Before this file was written, their
structure, counts, evidence IDs and reasons for unmatched evidence were
examined to write the loaders. No question, answer or score was read.
One ConvoMem persona was opened to learn the format, so it is excluded.

## Data

**REALTALK** (`danny911kr/REALTALK`, commit
`48b3ab884a34baf659243d3188df478dd401a70a`, concatenated files
`6e7330b5ea4e28cb486b5bbde2aa831ad416e6571e47e8a9603caf5435b4a754`): ten real chats between people over about 21 days.
10 histories, 219 conversations, 8,944 messages, 661 questions. 67 more are
excluded because an evidence reference names a message that is missing from
the release or cannot be parsed. All three question categories count.
The release does not define them, so they are reported by number.

**ConvoMem** (`Salesforce/ConvoMem`, revision
`e3e9b39115b02346824c70d349350de738f8be41`, CC BY-NC 4.0, not
redistributed): synthetic assistant chats. 48 personas have a file in all five
groups used here. The first 20 others by SHA-256 of the file name are
used. Each history holds the conversations of 6 questions from each group and
40 unrelated ones, chosen and ordered by hash. 20 histories, 1,523
conversations, 67,918 messages, 588 questions, 12 excluded because the
quoted evidence could not be found. This is our own sample, not the
benchmark's official test cases, so its numbers are not comparable with
published ones.

## Arms

All arms receive the same text ("Speaker: message") and the same budget. A
message costs its UTF-8 length plus one byte. Messages are taken in rank order
and skipped when they do not fit.

- `bm25`: SQLite FTS5 with Porter stemming, function words removed. It uses a
  longer function-word list than the engine because that list scored higher for
  it on LoCoMo.
- `embeddings`: all-MiniLM-L6-v2, cosine similarity per message.
- `bm25+embeddings`: reciprocal rank fusion with a constant of 60.
- Each of these again with the messages before and after each hit.
- `dialogue`: the existing `Brain::recall_dialogue`.
- `conversations`: `Brain::recall_conversation`, the new rule.

No competing product is run. These arms are the retrieval methods such
products use when no language model is called.

## Decision rules

The primary measure is the share of labeled evidence messages delivered
within 40 messages and 6,000 bytes. Differences are resampled over whole
histories 20,000 times. With seven comparisons on two sets, each interval is
99.5%, which keeps the joint error below 7%.

1. `conversations` is better than an arm on a set only if the whole interval
   is above zero. It is worse only if the whole interval is below zero.
   Anything else is reported as no measured difference.
2. It is recommended over `dialogue` for conversations only if it is
   better on both sets.
3. "Better than embeddings without a model" is claimed only if it is better
   than all four arms that use embeddings, on both sets. Otherwise the claim
   names the sets and arms where it holds.
4. The budgets of 6 messages and of 24,000 bytes, question groups and
   conversation ranking are secondary. They are reported, including losses, and
   support no headline.
5. Each set is run once. The rule and its constants do not change afterward,
   whatever the result. A crash may be fixed and rerun only if no score
   was printed, and the fix is recorded here.

Ten and twenty histories are few, and REALTALK speakers appear in more than
one chat. The intervals are approximate.
