# Constrained vocabulary expansion — retrieval-neutral, and it makes a dead alias table visible (2026-08-31)

**$0, retrieval-only oracle, LoCoMo `locomo_full_answerable_labelled`, first
N = 400 questions, `topk_fts`, R19 labels, binary at
`spectral/constrained-vocab-expansion`.** Brains built once by A0
(`--fresh-brains`) and reused by both alias arms, so expansion is the single
variable — it is a query-side lever and touches no ingest.

## The change

Query expansion may only add terms the index can actually match.
`BrainConfig::constrain_expansion_to_vocabulary` (default on) filters the
alias-table and number-bridge *additions* through
`MemoryStore::vocabulary_filter`; base query terms are never touched.
`Brain::expand_query_audited` reports the disposition of every candidate and
names the case, including `NoVocabulary` — candidates were proposed and none
of them exist in this index.

Membership is decided by **probing the index with the query path's own MATCH
expression**, not by comparing strings against a dumped term list. The porter
index stores `sister`, so a list check rejects the candidate `sisters` the
real query matches; probing makes the filter's semantics identical to the
query's by construction. That is what bounds the risk: the filter can only
ever drop a term with **zero postings**, which admits no row and contributes
nothing to bm25.

## Arms

| arm | config |
|---|---|
| A0 | shipped default — no alias table |
| B | R32 alias table (`r32-aliases-table-2026-08-13.json`), `SPECTRAL_CONSTRAIN_EXPANSION=0` — the legacy unconstrained expansion |
| C | same table, constrained (the new default) |

## Result — the constraint is retrieval-neutral, measured

**B → C: 0 / 400 contexts changed.** Evidence-turn recall 66.6% (385/578) on
both arms; net evidence-turn delta 0; zero-evidence fixed 0, introduced 0;
mean context tokens delta 0. Every context hash is identical.

That is not a null run. The constraint **fired on 51 of the 400 questions**:

- 114 / 400 questions (28.5%) hit an alias key at all;
- across them the table proposed **348 expansion terms**, of which
  **83 (23.9%) were absent from the index and dropped**;
- 51 questions (12.8% of the corpus, 44.7% of alias-hit questions) lost at
  least one term;
- **2 questions hit `NoVocabulary`** — every term the table proposed for them
  (`host`, `hosted`, `held`) is absent from that brain. Under B those three
  terms were appended to the MATCH and the query was reported as expanded.

So a quarter of the expansion terms this table emits are dead weight, and the
retrieval consequence of removing them is exactly nothing — which is the
prediction the mechanism makes, now measured rather than argued.

## How dead is the table, per brain?

`cargo run -p spectral-bench-real --bin vocabulary_audit -- --brain <dir>
--aliases <table>` over 12 LoCoMo conversation brains:

- **38.3% – 60.6%** of the table's 94 distinct expansion terms cannot be
  matched by the brain at all (median ≈ 44%);
- **9 – 15 of its 50 keys** expand to *nothing* the index holds — hitting one
  is the `NoVocabulary` case.

The per-question drop rate (23.9%) is lower than the per-table rate because
the keys that actually fire are the ones with live expansions.

## Reported, not claimed: A0 → C

A0 → C moves evidence-turn recall **63.3% (366/578) → 66.6% (385/578)**,
+3.3pp, 111/400 contexts changed, 13 zero-evidence questions fixed, 0
introduced. **This carries no verdict.** The R32 table was fitted on
conversations 0/2/4/6/8 and this 400-question prefix includes them, so the
number is a fitted-corpus figure, not a held-out one; R32's held-out result
(+1.70pp, FAIL on its ≥+2.0pp effect-size clause) stands as the honest
estimate of what the alias lever is worth. It is quoted here only to show
the alias lever was live during these arms — a neutrality result measured
against an inert lever would prove nothing.

## What does NOT follow

- **No accuracy claim.** Retrieval only; no actor, no judge.
- **No cascade claim.** `recall_cascade` was not run.
- **No default change to the alias lever.** `query_aliases_path` stays `None`
  everywhere; R32's FAIL is untouched. This result is about what happens
  *when* a consumer turns expansion on.
- **The 64-term MATCH cap relief is untested.** Neutrality is exact here
  partly because LoCoMo queries never approach `MAX_FTS_TERMS`; on a corpus
  where the cap binds, dropping dead terms can only help, but that is an
  argument, not a measurement.
- **No claim about the LLM expansion path.** The same constraint is applied
  post hoc in the bench (`expansion::constrain_to_vocabulary`, disable with
  `--unconstrained-expansion`), but that path costs money and was not run.

## Reproduce

`~/spectral-local-bench/vocab-constraint-2026-08-31/run_arms.sh` (arms,
`N=400` by default), then
`spectral-bench-accuracy oracle-diff --baseline b_unconstrained.jsonl
--candidate c_constrained.jsonl`. `SPECTRAL_EXPANSION_AUDIT=1` writes the
per-query pick list to stderr.

**Refs:** `query-aliases-result-2026-08-13.md` (R32, the table and its FAIL),
`turn-level-evidence-recall-2026-08-07.md` (R15, the metric).
