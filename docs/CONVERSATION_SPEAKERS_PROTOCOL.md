# Who said it: held-out protocol

Written on 16 December 2026, before either held-out set was scored. It tests
one change to [conversation search](CONVERSATION_SEARCH.md): a message counts
for more when it was said by the person the question is about, or in the first
person. It also tests adding vectors from a small local model. The rule, the
reader and the scorer are frozen at these SHA-256 digests.

| File | SHA-256 |
|---|---|
| `crates/spectral-ingest/src/document.rs` | `24308fc4ddbb37492ca369575bfd8cb32dc4fb7be4732da6d66affd729855132` |
| `crates/spectral-ingest/src/document/conversations.rs` | `d2390b8eee796aff53842cc49cb9042f4e854248e16bfe83279fdf7aae51c405` |
| `crates/spectral-ingest/src/sqlite_store/encounter/conversation.rs` | `d0511b7f8be25781c1287aa9af9790c42bb8965930de5793f2cba97eebd1f75a` |
| `crates/spectral/examples/conversation_replay.rs` | `e09a790de9586bfc0d9c9c2def44f98c722ce6f7554e975bd6a95cc35cf938a4` |
| `scripts/conversation_search.py` | `35d680d9d059e74c30a1835eeb37fe6eb7165fa6881af2257eb1a71f53d52303` |
| the built reader (arm64 macOS, `opt-level=2`) | `b7f01a85e998c6ad592034959b44704651e3d0ca038567732ee7571766621e0d` |
| a reader built from the first rule's frozen sources, for the check below | `4808fb0e801c45eaf7971f0e7cce252b644f2f127130ca376760e9b62b564bcb` |

## The change

Each message's own score is multiplied by one plus the sum of two parts.

- **1 if it was said by whoever the question is about.** That is a speaker the
  question names. Otherwise, in a conversation with a "User" or "Human"
  speaker, it is the user, or the other side if the question says "you"
  (except in "can you", "could you", "would you", "will you", "do you" and
  "thank you").
- **Up to 1 for speaking in the first person**: the BM25 weight of "I", "me",
  "my", "mine" and "myself" in that message.

A message known to be by someone else gets neither. Role words such as
"user" and "assistant" never count as names, because "the user table" is
ordinary language. Both parts are 1. That is a round number from
a sweep on the development sets, which was nearly flat from 0.5 to 2.

With a caller's model, the cosine similarity, divided by its best, is added to the
message's own score at the same weight as words and as fragments.

## What was already seen

The rule was designed on LoCoMo, LongMemEval-S, REALTALK and the first 20
ConvoMem users. The last two were held out for the first rule and are
development data now. Four ideas were tried and dropped: a boost for
words of preference, relevance feedback, ranking by value per byte, and static word
vectors.

## Data

**ConvoMem, the other 27 users.** Same source, revision and construction as
before. 27 histories, 92,952 messages, 793 questions, 17 excluded. These are
new users from a source the rule was designed on. File digest
`b40b9ff6b6ab8f9328f8d9509c0f7fe5eb692093e11e14c4ba920a0dc6eeb0da`.

**BEAM** (`Mohammadta/BEAM`, revision
`3205395e897e7318c7b094ef4e6047b9b82dbb03`, CC BY-SA 4.0): synthetic
assistant chats from a source not used before. All 20 chats of its 100K
split and all 35 of its 500K split. 55 histories, 43,790 messages, 984
questions in nine groups, 6 excluded because they name no evidence. Its 110
abstention questions have no evidence and are left out. File digests
`c0519be25907005ba873c927c50877471d550873039d96c041554d0075a78ace` and
`af05921c979355038e1761b7cde3d2dd713200dd3071b278de0200f6c7f30122`.

Structure, counts, roles, message lengths and evidence IDs were examined to write
the loader. A program counted the questions in each held-out set that name a
month or date (15 in BEAM, 1 in ConvoMem) or a relative time (1 and 10) and
printed only those totals. No BEAM question, answer or message was read, and nothing was
scored. Most user messages end with a plan marker from the generator
(`->-> 1,12`), which is removed.

About 79% of BEAM's evidence and 84% of this ConvoMem sample's is the user's
own messages, and BEAM's assistant messages have a median of 3,800 bytes. Simply
searching the user's messages is therefore a strong rival, so it is included.

## Arms

As before, with three more:

- `conversations v1`: the first rule, from the same reader with the speaker
  cue turned off. On all 2,688 development questions (1,439 LoCoMo, 661
  REALTALK and 588 ConvoMem) it selected exactly the messages that a reader
  built from the first rule's frozen sources selected.
- `conversations+embeddings`: the new rule with the same MiniLM vectors that the
  embedding arms use.
- `bm25+embeddings, user only`: the fused baseline over the user's messages.

The embedding model reads the first 256 tokens of a message, which is how this
baseline is usually run. That cuts off most long assistant messages.

## Rehearsal

The frozen reader and scorer were run end to end on the 20 development
ConvoMem users before either held-out set was opened. `conversations` found
81.69% of the evidence at 40 messages and 65.35% at 6, and
`conversations+embeddings` found 86.48% and 70.70%. The development
figures were 81.69%, 64.93%, 86.48% and 70.85%. The differences at 6 messages
are three and one evidence messages, from ties that the reader and the
development script break differently.

## Decision rules

The primary measure is unchanged: the share of labeled evidence messages
delivered within 40 messages and 6,000 bytes, resampled over whole histories
20,000 times, with 99.5% intervals. A claim needs every interval it names to
be above zero, so more rivals make it harder.

1. The change is an improvement only if `conversations` beats
   `conversations v1` on both sets. **If it is worse on either set, the cue will
   be off by default.** In any other case it stays on, because it helped on
   all four development sets, and the report says which set did not confirm it.
2. "Better than embeddings without a model" needs `conversations` to beat all
   five embedding arms on both sets. Otherwise the report names the sets and
   arms where it holds.
3. "A local model helps" needs `conversations+embeddings` to beat
   `conversations` on both sets. "Better than embedding search with the same
   model" needs it to beat all five embedding arms on both.
4. Other budgets and question groups are secondary. They are reported,
   including losses.
5. The best possible score under each budget is reported beside the results.
   In BEAM, 21 evidence messages are larger than 6,000 bytes, and one
   assistant message can nearly fill that budget.
6. Each set is run once. The rule does not change afterward, whatever the result.
   A crash may be fixed and rerun only if no score was printed, and the fix is
   recorded here.

## Results

Both sets were run once, on 16 December 2026, from a copy of the frozen files
whose digests were checked first. Nothing crashed and nothing was rerun. Every
question's result, both logs and the frozen sources are in
[conversation-speakers.zip](assets/conversation-speakers.zip).

At 40 messages and 6,000 bytes:

| | ConvoMem, 27 users | BEAM |
|---|---:|---:|
| `conversations` | 82.65% | 37.65% |
| `conversations v1` | 79.83% | 33.31% |
| `conversations+embeddings` | 86.83% | 40.28% |
| best embedding arm | 79.94%, `bm25+embeddings` | 38.47%, `bm25+embeddings, user only` |
| best possible | 100.00% | 82.41% |

1. `conversations` minus `conversations v1`: +2.82 [+0.94, +4.59] and +4.35
   [+2.62, +6.11]. **Better on both sets, so the cue stays on.**
2. `conversations` beat all five embedding arms on ConvoMem. On BEAM it beat
   four, and tied with `bm25+embeddings, user only`: −0.82 [−2.48, +0.83].
   **"Better than embeddings without a model" holds for ConvoMem only.**
3. `conversations+embeddings` minus `conversations`: +4.18 [+2.50, +6.41] and
   +2.62 [+1.54, +3.75]. It beat all five embedding arms on both sets, by at
   least +6.90 [+4.09, +9.84] on ConvoMem and +1.80 [+0.16, +3.52] on BEAM.
   **Both claims hold at the primary budget.** At both secondary budgets on
   BEAM it tied with `bm25+embeddings, user only`.

Secondary budgets, question groups and losses are reported in
[CONVERSATION_SEARCH.md](CONVERSATION_SEARCH.md#where-the-second-test-loses).
