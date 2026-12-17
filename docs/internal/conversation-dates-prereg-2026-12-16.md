# Dates in conversation questions: frozen check

Written 16 December 2026, after the date cue was implemented and before the
shipped code ran on any dataset.

## What is frozen

`ConversationIndex::set_date_cue`, as implemented in
`crates/spectral-ingest/src/document/conversations.rs`:

- A question names a period with an English month name, an optional day
  before or after it, and an optional year from 2000 to 2099. "May" counts
  only with a day, a year or one of in, on, during, since, of, by, before,
  after, early, late or mid before it.
- A named day is that UTC day. A named month is that calendar month.
  Without a year, the period counts in every year that any indexed message
  falls in.
- A message saved within a named period gains twice what it matched on its
  own, the same way the speaker cue raises a match. It never selects a
  message by itself.

The rule, its weight and its parser come from a probe on LoCoMo's 182
questions that name a month or date. The weight 2 and the empty margin
after the period were the best of 12 settings on those questions.
REALTALK's 13 such questions were seen at the same time.

## Sets

- Development, where the rule was chosen: LoCoMo and REALTALK.
- Check, never seen by the rule: ConvoMem's 27 users and BEAM, as used by
  [the second held-out test](../CONVERSATION_SPEAKERS_PROTOCOL.md).

A question takes part if the frozen parser finds a period in it. The same
parser, ported to Python, picks the questions.

## Comparison

Baseline: `conversations-v2`, the default rule. Candidate: the same index
with the date cue on, `conversations-dates-v2`. Measure: evidence found
within 40 messages and 6,000 bytes, as `scripts/conversation_search.py`
counts it, with the difference in percentage points of gold evidence and a
99.5% interval from 20,000 resamples of whole histories (that script's
`interval`). Also reported: 6 messages and 6,000 bytes, and all questions.

On a question that names no period, the two must deliver the same messages.
Any difference there is a defect and stops the check.

## Reading the result

There is no decision to make: the cue stays opt-in and unproven either way.
On each check set:

- an interval wholly above zero is consistent with the LoCoMo result;
- an interval that includes zero does not confirm it;
- an interval wholly below zero means the cue harmed that set.

Every number is reported, whatever it shows.
