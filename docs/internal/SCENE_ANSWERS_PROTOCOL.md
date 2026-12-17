# Does the first message improve an extracted answer?

16 December 2026. Follow-up to [scene retrieval](../SCENE_RETRIEVAL.md).
We already know the positions of the answers and the retrieval scores.
We have not run this reader on these questions. Freeze the methods,
prompts and scoring before starting. Treat this as a follow-up on a
familiar split.

Use all 1,201 questions in Emory's friendsqa_tst.json. Use one message per
question, the first position in each archived order. Compare LocalIdf
against Combined and BM25. Show the same selector on BM25, plus all
earlier controls. No extra retrieval, date hints, answer aliases,
fine-tuning, answer labels or reference-dependent retries. Empty
deliveries are misses. Run the same MiniCPM5-2B Q4_K_M reader with
temperature zero and seed 77. Reuse only identical model requests.

Ask the reader to copy a short consecutive span of the statement or
choose its speaker. Accept the exact speaker command or the complete
speaker label. Otherwise locate the first consecutive whole-token
span in the displayed statement. Allow differences in case and spacing
around punctuation. Require the actual words and punctuation, never
complete a partial word. Use original token positions. Count empty,
unknown, ungrounded or unfinished replies as misses. Resolve these
positions without reference answers. Use the split-context evaluator's
first-speaker token and original space-separated statement positions.

Primary outcome is single-prediction exact match from Emory's
[split-context evaluator](https://github.com/emorynlp/FriendsQA/blob/master/python/src/utils/evaluate_split_context.py)
in best mode. Report its token F1 as well. Export the positions and
verify both scores independently. Compare paired exact gains and losses
and paired differences for both scores with 10,000 whole-episode
bootstrap draws and seed 213. Include the strongest same-selector
control. Show how often an improved first retrieval becomes an exact
answer. Keep all outcomes, even on a loss.
