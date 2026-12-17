# Reading the time stated in one cited record

Local development plan, 16 December 2026. These conversations were used
in earlier studies. We inspected aggregate error counts and examples in
the first four conversations before choosing this approach. Report those
four separately from the remaining six as well as the full sample. Neither
subset is an independent test set.

Use all 320 temporal LoCoMo questions, the frozen six sources in the
[Combined order](../REPLY_RANKING.md) and the saved MiniCPM replies.
Keep the existing normalization, source numbering and citation grader.
Use the paired conversation bootstrap with 10,000 draws and seed 77.
Keep invalid replies and unknowns in the denominator.

The primary question is whether a source-specific reading adds correct
answers beyond the earlier event review. Keep the earlier suggestions.
Otherwise, for a valid dated or relative-time answer, try the new reading
only on the same cited source. Never change a citation or answer an
unknown. Check the original utterance day, a single relative expression,
the event in its sentence and evidence of denial. Preserve weekday and
week relations, calendar months and years at their stated precision.
Do not add examples, per-item exceptions or new answer aliases to the
scorer. Report exact answers with a matching citation, gains, losses,
changed answers and how many changes use unannotated sources.

Transfer the same decision to all four earlier MiniCPM rankings and Gemma
Balanced. These runs share questions. Report direct clock arithmetic
without the event check as a diagnostic, with the same eligibility.

Separately ask whether showing the reading helps the reader itself. Use
the Combined prompts with the same reader, settings and sources. Append
only supported event timing to the relevant lines. Reuse replies only
for identical requests. Compare raw joint scores first. Report citation
matches, invalid replies, unknowns, tokens and changes after the review
separately. Keep the feature optional regardless of the outcome.
