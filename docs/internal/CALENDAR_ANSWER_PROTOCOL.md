# Calendar evidence on LoCoMo, 15 December 2026

Local plan recorded before generating answers. The retrieval scores and
sample questions are already known. This is an exploratory test of a new
presentation of the same information. Keep all 320 eligible temporal
questions from the pinned 1,438-question [retrieval replay](../EVIDENCE.md).

- Freeze the first six Balanced turns in retrieved order for each question.
  Use the calendar date of the original session and the same speaker and
  text in both conditions. The baseline includes the full source date.
- Append a deterministic reading of relative dates to the corresponding
  source. Resolve exact day expressions and give month or year precision
  for month or year expressions. Skip ambiguous weekdays and weekends.
  Measure the extra prompt tokens. No other retrieval or prompt changes.
- Use local Ollama MiniCPM5-2B Q4_K_M at temperature zero with a fixed
  seed, structured short answer and one supporting source number. No gold
  answers or evidence IDs reach the model or renderer. Alternate which
  condition goes first. Run identical prompts once and share the output.
  Retry transport failures only. Keep invalid replies as misses.
- Primary outcome is normalized exact answer AND a cited number pointing
  to any annotated source. This checks attribution to one listed record,
  not entailment or completeness. Normalize case, punctuation, whitespace,
  date word order, month abbreviations, ordinal day suffixes and ISO dates.
  No partial credit for a year inside a more specific date. Count unknowns
  as misses. Report exact answer alone and citation overlap separately.
- Report wins, ties, losses, two-sided exact McNemar and a paired 95%
  interval resampling whole conversations (10,000 draws, seed 77).
  Inspect all ten conversations and unchanged prompts. Use the full set
  for the headline. Keep the option off by default regardless of result.
  This measures one model on a previously examined corpus. It is not an
  official LoCoMo leaderboard score.
