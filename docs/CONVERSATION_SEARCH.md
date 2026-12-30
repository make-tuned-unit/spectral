# Searching conversations without a model

[First protocol](CONVERSATION_SEARCH_PROTOCOL.md) ·
[Second protocol](CONVERSATION_SPEAKERS_PROTOCOL.md) ·
[Summary](conversation-search.json) ·
Every question's result: [first test](assets/conversation-search.zip),
[second test](assets/conversation-speakers.zip) ·
[Example](../crates/spectral/examples/conversation_turn.rs)

**16 December 2026.** A short reply such as "Friday at nine" holds the answer
and none of the question's words. Conversation search ranks every message by
three things at once: its own words, the messages around it, and the
conversation it belongs to. It uses no embeddings, training or network.

It has been tested twice, each time on sets that played no part in its
design. The first rule found more evidence than Spectral's Dialogue, by 8.3
and 6.5 percentage points, but did not beat a combination of BM25 and
embeddings. The current rule also weighs who said each message. On 27 new
ConvoMem users and on BEAM, it found 82.7% and 37.7% of the evidence, against
79.8% and 33.3% for the first rule. On ConvoMem it beat every embedding
method. **On BEAM, BM25 and embeddings over the user's messages alone tied
with it.** With a small local model added, it beat every method on both sets
within 40 messages and 6,000 bytes. At other budgets on BEAM it only tied
with the best of them.

## Second held-out test: who said it

The rule as it now stands, with step 2 below, under a
[protocol](CONVERSATION_SPEAKERS_PROTOCOL.md) written before either set was
opened. The measure is the share of labeled evidence messages delivered
within 40 messages and 6,000 bytes. Differences are conversation search minus
each method, with 99.5% intervals over whole histories.

| Method | ConvoMem, 27 new users | Difference | BEAM | Difference |
|---|---:|---:|---:|---:|
| **Conversation search** | **82.65%** | | **37.65%** | |
| The first rule, without step 2 | 79.83% | +2.82 [+0.94, +4.59] | 33.31% | +4.35 [+2.62, +6.11] |
| Dialogue | 70.95% | +11.70 [+8.47, +15.09] | 22.28% | +15.37 [+12.27, +18.96] |
| BM25 | 71.47% | +11.18 [+7.97, +14.60] | 23.53% | +14.12 [+11.40, +17.20] |
| BM25 with neighbors | 70.95% | +11.70 [+7.66, +16.02] | 21.52% | +16.14 [+12.99, +19.74] |
| Embeddings | 77.53% | +5.12 [+1.69, +8.25] | 28.33% | +9.33 [+6.56, +12.26] |
| Embeddings with neighbors | 76.59% | +6.06 [+3.05, +9.14] | 25.01% | +12.64 [+9.91, +15.51] |
| BM25 and embeddings | 79.94% | +2.72 [+0.21, +5.38] | 28.33% | +9.33 [+6.98, +11.81] |
| The same with neighbors | 78.06% | +4.60 [+1.46, +7.94] | 26.05% | +11.61 [+9.09, +14.53] |
| BM25 and embeddings, user's messages only | 69.49% | +13.17 [+10.43, +15.81] | 38.47% | −0.82 [−2.48, +0.83] |

ConvoMem here is the 27 users that the first test left unopened: 793
questions over 92,952 messages. BEAM is 55 synthetic assistant chats from a
source not used before: 984 questions over 43,790 messages. At most 82.41% of
BEAM's evidence fits the budget, because some evidence messages are longer
than 6,000 bytes. Embeddings are all-MiniLM-L6-v2.

With the same vectors added, conversation search found 86.83% and 40.28%. That
is 4.18 [+2.50, +6.41] and 2.62 [+1.54, +3.75] points more than without them.
It is also ahead of every embedding method that uses the same model, on both
sets. The closest were BM25 and embeddings on ConvoMem, by 6.90
[+4.09, +9.84], and the same over the user's messages on BEAM, by 1.80
[+0.16, +3.52].

Under the rules fixed beforehand:

- Step 2 stays on by default. It beat the first rule on both sets.
- "Better than embeddings without a model" holds on ConvoMem, where it beat
  all five embedding methods. On BEAM it beat four. It tied with the fifth,
  BM25 and embeddings over the user's messages only. In BEAM 79% of the evidence is
  the user's own words, and assistant messages have a median of 3,800 bytes.
- "A local model helps" holds on both sets, as does "better than embedding
  search with the same model".

### Where the second test loses

These are secondary. By question group at 40 messages, the combination over
the user's messages was ahead on ConvoMem's preferences (84.6% against
75.9%), changing facts (92.7% against 88.0%) and the user's own facts (98.7%
against 95.6%). On BEAM it was ahead on instruction following (61.0% against
53.2%), information extraction (56.5% against 52.6%), preference following
(72.3% against 68.8%), knowledge updates (86.0% against 83.1%), reasoning
across sessions (55.8% against 54.8%) and summaries (8.4% against 8.1%).
Step 2 itself lost a little on ConvoMem's user facts (96.2% to 95.6%) and
BEAM's information extraction (53.2% to 52.6%).

With room for only six messages, step 2 added 6.69 [+4.52, +8.86] on ConvoMem
but only 1.01 [−0.05, +2.05] on BEAM. There it tied with BM25 and
embeddings, +1.46 [−0.11, +3.05], and with the same over the user's messages,
−0.69 [−2.07, +0.73]. With 40 messages and 24,000 bytes, step 2 added 2.51
[+0.84, +4.09] and 3.66 [+2.09, +5.36]. At that budget it tied with BM25 and
embeddings on ConvoMem, +2.30 [−0.42, +5.09], and with the same over the
user's messages on BEAM, −0.82 [−2.61, +1.05].

With the vectors added, it tied on BEAM with BM25 and embeddings over the
user's messages at both secondary budgets: +1.19 [−0.16, +2.59] with six
messages and +1.32 [−0.16, +2.98] with 24,000 bytes.

When ranking whole conversations, it put one with evidence first for 76.5% of
ConvoMem's questions and 66.9% of BEAM's, against 72.0% and 51.2% for BM25.
nDCG@10 was 0.845 and 0.835, against 0.813 and 0.751.

## First held-out test

The first rule, without step 2. The measure is the same: the share of labeled
evidence messages delivered within 40 messages and 6,000 bytes. Differences
are conversation search minus each method, with 99.5% intervals over whole
histories.

| Method | REALTALK | Difference | ConvoMem sample | Difference |
|---|---:|---:|---:|---:|
| **First rule** | **53.44%** | | **77.61%** | |
| Dialogue | 45.14% | +8.30 [+4.96, +11.13] | 71.13% | +6.48 [+4.22, +8.79] |
| BM25 | 49.22% | +4.22 [+0.92, +7.67] | 71.41% | +6.20 [+2.95, +9.34] |
| BM25 with neighbors | 48.44% | +4.99 [+1.09, +8.74] | 70.28% | +7.32 [+4.65, +10.30] |
| Embeddings | 46.76% | +6.68 [+0.07, +14.77] | 76.90% | +0.70 [−4.37, +5.80] |
| Embeddings with neighbors | 42.35% | +11.09 [+3.09, +19.76] | 77.32% | +0.28 [−4.21, +4.51] |
| BM25 and embeddings | 53.18% | +0.26 [−4.38, +5.26] | 80.14% | −2.54 [−6.20, +1.26] |
| The same with neighbors | 48.96% | +4.47 [−1.20, +10.69] | 77.75% | −0.14 [−3.22, +2.82] |

REALTALK is ten real chats between people (661 questions). The ConvoMem sample
is 20 synthetic assistant users (588 questions). Embeddings are
all-MiniLM-L6-v2, a small local model. A larger one could do better.

Under the rules fixed beforehand:

- Conversation search is recommended over Dialogue for conversations. It was
  better on both sets.
- "Better than embeddings" is **not** claimed. That needed a win over all four
  embedding methods on both sets. It beat two of the four on REALTALK
  and none on ConvoMem.

### Where the first test loses

ConvoMem's gap to the combination comes from two question groups. On
preferences the combination found 73.1% of the evidence and conversation
search 61.3%. A question about what someone would enjoy may share no word with
what they once said. On implicit connections it was 38.8% against 32.2%. On
the other three groups conversation search was ahead or within a point.

### Other budgets and whole conversations

These are secondary. Differences are conversation search minus each method.

| Messages, bytes | Method | REALTALK | Difference | ConvoMem sample | Difference |
|---|---|---:|---:|---:|---:|
| 6, 6,000 | **Conversation search** | 30.48% | | 59.15% | |
| | Dialogue | 25.75% | +4.73 [+3.55, +5.85] | 53.38% | +5.77 [+2.27, +9.09] |
| | BM25 | 30.67% | −0.19 [−1.86, +1.35] | 54.23% | +4.93 [+0.70, +9.48] |
| | Embeddings | 23.28% | +7.20 [+2.99, +12.50] | 60.56% | −1.41 [−6.34, +3.41] |
| | BM25 and embeddings | 32.04% | −1.56 [−4.50, +1.83] | 63.38% | −4.23 [−8.70, +0.29] |
| 40, 24,000 | **Conversation search** | 56.10% | | 78.45% | |
| | Dialogue | 48.57% | +7.52 [+4.66, +10.32] | 71.69% | +6.76 [+4.40, +9.26] |
| | BM25 | 51.95% | +4.15 [+0.81, +7.71] | 71.97% | +6.48 [+3.26, +9.47] |
| | Embeddings | 47.41% | +8.69 [+3.24, +16.47] | 77.75% | +0.70 [−3.95, +5.67] |
| | BM25 and embeddings | 54.99% | +1.10 [−3.16, +6.18] | 81.41% | −2.96 [−6.83, +0.71] |

With room for only six messages it did not beat plain BM25 on REALTALK, and
the combination scored higher on both sets.

When ranking whole conversations, it put one with evidence first for 66.7% of
REALTALK questions and 74.3% of ConvoMem's, against 58.1% and 70.2% for BM25
over each conversation's text. nDCG@10 was 0.773 and 0.828 against 0.730 and
0.797. Embeddings were not tried on this task.

## Against another engine's published rankings

MemPalace publishes the rankings behind its results. We ran none of its code.
Both sides are scored by [one script](../scripts/compare_session_rankings.py)
on the questions they share. The task is to rank whole conversations. Scoring
their LoCoMo file this way gives their own published recall of 88.9%.

| LoCoMo, 1,982 questions | MemPalace hybrid | Spectral | Difference, 95% interval |
|---|---:|---:|---:|
| Right conversation first | 54.2% | 73.9% | +19.6 [+16.6, +22.2] |
| In the first five | 83.4% | 92.6% | +9.2 [+6.7, +11.7] |
| nDCG@10 | 0.706 | 0.832 | +0.126 [+0.107, +0.145] |

| LongMemEval-S, 424 questions | MemPalace hybrid v4 | Spectral | Difference, 95% interval |
|---|---:|---:|---:|
| Right conversation first | 90.1% | 89.9% | −0.2 [−3.5, +3.1] |
| In the first five | 98.3% | 97.6% | −0.7 [−2.1, +0.7] |
| nDCG@10 | 0.934 | 0.921 | −0.012 [−0.030, +0.004] |

On LoCoMo Spectral was clearly better. On LongMemEval it was slightly lower on
every measure, with no measured difference.

Both projects developed on these datasets, so neither table shows how either
engine does on new data. MemPalace's optional language-model reranking is
left out.

## Using it

Give the messages of one conversation the same episode ID and distinct times,
and start each with its speaker: "User: ...", "Assistant: ..." or a name.

```rust
use spectral::{CalendarMode, RecognitionContext, TurnRequest, Visibility};

let scope = Visibility::Team;
let mut index = brain.conversation_index(scope, &RecognitionContext::empty())?;

// Before each turn. This does almost nothing if no message changed.
brain.refresh_conversation_index(&mut index, &RecognitionContext::empty())?;
let request = TurnRequest::query("What time is the ferry to Lisbon?", scope)
    .with_observations(&["Opened the booking page", "Chose a fare"]);
let evidence = brain.prepare_turn(&request)
    .with_conversations(&index, 40, 6000)
    .with_history()
    .with_graph()
    .deliver()?;
let context = brain.cited_context(&evidence.turn.receipt, scope, 40, CalendarMode::WithHints)?;
```

`with_history` needs at least two different observations. Leave both out if
there are none.

Every selected message is a source on the receipt, including a reply found
through its neighbor. Each has its own number and date, can be cited, and can
earn credit that later sessions see. A neighbor added by Dialogue earns none.
`evidence.conversation` gives the parts of each score.

### Keeping the index current

`refresh_conversation_index` makes an index equal to a fresh one. If every
change since the index's last refresh came through the same brain, none was a
deletion, and there were at most 4,096, it reads only the rows that changed.
Otherwise, as after a `forget` or a write through another handle, it visits
every visible message. It also visits every message when the clock passes a
time at which a message starts or stops being valid.
Either way it reads the text only of new and edited messages, found by the
hash stored with each message, and indexes only that text. Words and
fragments that came only from forgotten or edited messages are dropped in the
same step. Feedback does not affect the index.

Forgetting to refresh is safe. A turn checks the index first. If anything
changed, it brings a copy up to date for that turn and sets
`reused_conversation_index` to false. Selected messages are always read again
at the request's clearance, so a forgotten message cannot return through an
old index, and an index built for a wider audience is never used for a
narrower one. Until the next refresh, the old index still holds words of
forgotten messages in memory.

In millions of CPU instructions, on brains of ConvoMem messages:

| Messages | Fresh index | Refresh after one new message |
|---:|---:|---:|
| about 5,000 | 603 | 8.6 |
| about 57,000 | 6,434 | 89.8 |

Reading only the changed rows still leaves work that grows with the history,
because the index lays out its messages and their lengths again.

### Adding a local model

If you already run an embedding model, hand it to the index. Spectral includes
none and stays free of model calls without one.

```rust
let embed = |texts: &[&str]| Ok(my_model.encode(texts)?);
let index = brain.conversation_index_with(scope, &context, std::sync::Arc::new(embed))?;
```

Each refresh asks only for new and edited messages, so batch inside the
closure. Vectors stay in memory, and a new index asks for every message again.
The model receives only text that the index's audience may see. Receipts say
`conversations-meaning-v2`. Any similarity above zero counts as a match, so
the budget is usually filled.

Use `brain.recall_conversation` to search without recording a delivery, and
`index.conversations(query, limit)` to rank whole conversations. That returns
episode IDs, as ordinary recall does. An automatic ID is derived from the ID
of the conversation's first message. A message joins such an episode only if
all its readers may know about it. In a brain written by an earlier version,
the first message may be one the reader is not cleared to see.

### In a plain turn

`brain.turn` uses the same rule when the request asks for it, with an index
the brain keeps:

```rust
use spectral::{TurnPolicyVersion, TurnRequest, Visibility};

let request = TurnRequest {
    policy: TurnPolicyVersion::ConversationsV2,
    ..TurnRequest::query("What time is the ferry to Lisbon?", Visibility::Team)
};
let turn = brain.turn(&request)?;
```

The brain keeps one index for each audience. The first such turn builds it,
and every later one refreshes it at the request's `now` first, so a turn
costs a refresh and a search. `forget` and `vacuum` drop the kept indexes. A
plain turn delivers up to 40 messages and 6,000 bytes, the budget of the
held-out results above. On all 1,439 LoCoMo and 661 REALTALK questions it
delivered the same messages as `with_conversations` with that budget, for
both rules. `ConversationsV1` selects the first rule. Use a plan for another
budget, a model, or history and graph evidence.

It is not the default. Notes saved without an episode ID within 30 minutes of
each other can join one episode when all readers of the new note may
know about it. This rule treats them as one conversation. A note that starts with a capitalized label and a colon, such as "TODO: ", counts
as said by that label, which matters only when a question uses the word. On
two BEIR collections saved as notes, it found 65.64% and 8.58% of the
relevant documents within 6,000 bytes. The default turn found 67.44% and
7.52% in its first 6,000 bytes. Neither difference is clear under a rule
written before the run. The default turn has no byte limit, though, and its
40 notes, about 61,000 bytes, held 88.55% and 19.25%. On the second
collection, nDCG@10 fell from 0.2823 to 0.2118. Making this rule the default
would cap every plain turn at 6,000 bytes, so it needs a budget meant for
notes first. These were development splits, and the
[result](internal/conversations-on-notes-result-2026-12-16.md) lists what
they do not cover.

Given the default turn's own budget instead, up to 40 notes and no byte
limit, this rule held 88.17% and 22.41% of the relevant documents against
88.55% and 19.25%, and nDCG@10 was 0.6312 and 0.3006 against 0.5838 and
0.2823. Under a rule written before that run, the 6,000-byte gap is not
shown to come from the rule, so it stays a candidate for notes until a run
on the unused test splits. A default would also need one budget for notes
and conversations, and on conversations it has been confirmed only at 6,000
bytes. See the [result](internal/notes-same-budget-result-2026-12-17.md).

### Dates in the question

Unproven, and off by default. `index.set_date_cue(true)` makes a message
saved on a day or in a month the question names count for more, as in "What
did Ana say on 8 May?" or "in June 2023". Like the speaker cue, it scales
what a message matched on its own and never selects one by itself. Receipts
then say `conversations-dates-v2`, and a plain turn can ask for
`TurnPolicyVersion::ConversationsDatesV2`. A question that names no period
scores exactly as it would without the cue.

A day is the UTC day of a message's observation time, so the cue needs real
times. Without a year, a period counts in every year the index holds. Only
English month names are read, and "May" counts only with a day, a year or a
word such as "in" before it. Other month names count wherever they appear,
so "march" as a verb and people named April, June or August are read as
months. Phrases such as "last week" are not read, and a period the question
looks forward to, as in "this coming February", is read as the time
something was said.

On LoCoMo's 182 questions that name a period, it found 84.88% of the
evidence within 40 messages and 6,000 bytes instead of 77.07%: 7.80 points
more, with a 99.5% interval of 0.99 to 15.92. That is optimistic, because
the weight was the best of 12 settings on the same questions. A
[check written beforehand](internal/conversation-dates-result-2026-12-17.md)
found no confirmation on the two sets that never saw it, and those sets
could barely test it. They date their sessions by position, one day each
from 1 January 2024, so a period a question names rarely matches when
anything was said. Of ConvoMem's 793 questions, 2 name a period. The cue
changed one, and lost its evidence. On BEAM's 18 such questions it changed
nothing.

## The rule

1. Score each message with BM25 twice: on stemmed words, and on
   four-character pieces of words. Divide each by its best and add them.
   With a local model, add its similarity, also divided by its best.
2. Raise that score for who said it. Most questions are about someone: a
   speaker they name, the other side if they say "you", or else the user. That
   speaker's messages count double. Speaking in the first person adds up to as
   much again. A message by someone else gains nothing, and one whose speaker
   is unknown can gain only for the first person.
3. Add half the score of the messages next to it and a quarter of those two
   away. Scale this down by `1 / (1 + (bytes / 400)²)`, so a short reply
   borrows much and a long message little.
4. Divide by the best, then add a quarter of the conversation's own score,
   found the same way over its whole text.

Messages borrow nothing when their order is unknown, such as two saved at the
same time. Ranking whole conversations leaves out step 2, which did not help
there.

Step 2 is the only part tested on its own. It added 2.82 and 4.35 points on
the second test's held-out sets, and 4.08 [+2.41, +6.02] on the 20 ConvoMem
users it was designed on.

The rule is designed for English. `index.set_speaker_cue(false)` turns step 2
off, and receipts then say `conversations-v1`.

## Reproduction

```sh
cargo build --release -p spectral --example conversation_replay
python3 -I scripts/conversation_search.py realtalk <folder of Chat_*.json> \
  --binary target/release/examples/conversation_replay --embedding-cache <folder>
python3 -I scripts/fetch_convomem_sample.py <new folder>
python3 -I scripts/conversation_search.py convomem <that folder> \
  --binary target/release/examples/conversation_replay --embedding-cache <folder>
```

The fetcher checks the sample against the digest of the files scored here,
`39496aa9fd44d93d7b0f572a33825e0c859149cbbe7a6f02a77f4693ba011517`.

The sources have changed since the frozen runs. On 17 December 2026, a
reader built from them delivered the same messages as the frozen one for
every LoCoMo and REALTALK question; only its timings differed. Its `dates`
input field also asks each question with the date cue on, for
`scripts/conversation_dates.py`.

The embedding methods need `numpy`, `chromadb` and `tokenizers<1`, and download the
model once. Leave out `--embedding-cache` to skip them.

The second test needs a reader built from the
[frozen sources](assets/conversation-speakers.zip), the 27 other ConvoMem
users, and BEAM's `100K.parquet` and `500K.parquet` from `Mohammadta/BEAM` at
revision `3205395e897e7318c7b094ef4e6047b9b82dbb03`:

```sh
python3 -I scripts/fetch_convomem_sample.py <new folder> --rest
python3 -I scripts/conversation_search.py convomem <that folder> \
  --binary <reader> --embedding-cache <folder>
python3 -I scripts/conversation_search.py beam <folder of the two files> \
  --binary <reader> --embedding-cache <folder>
```

BEAM needs `pyarrow`. All four sets have now been used and cannot serve as
held-out data again.

In the [summary](conversation-search.json), `realtalk`, `convomem` and
`locomo` give each difference under `conversations_minus`. The second test compares two of
Spectral's methods with the rest, so `convomem_rest` and `beam` give them under
`minus`, keyed first by Spectral's method.
