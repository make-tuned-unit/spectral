#!/usr/bin/env bash
# Constrained vocabulary expansion — retrieval-only oracle, $0, no LLM.
# Result: docs/internal/constrained-vocab-expansion-result-2026-08-31.md
#   A0 = shipped default (no alias table)
#   B  = R32 alias table, UNCONSTRAINED expansion (the legacy behaviour)
#   C  = R32 alias table, expansion constrained to the index vocabulary
# Brains are ingest-identical across arms (expansion is query-side only), so
# A0 builds them fresh and B/C reuse — single variable per arm.
set -euo pipefail
BIN="${BIN:-$(git rev-parse --show-toplevel)/target/release/spectral-bench-accuracy}"
DS="${DS:-$HOME/spectral-local-bench/locomo_full_answerable_labelled.json}"
TABLE="${TABLE:-$(git rev-parse --show-toplevel)/docs/internal/r32-aliases-table-2026-08-13.json}"
OUT="${OUT:-$HOME/spectral-local-bench/vocab-constraint-2026-08-31}"
mkdir -p "$OUT"; cd "$OUT"
N="${N:-400}"

guard () {
  local free_gi; free_gi=$(df -g / | awk 'NR==2 {print $4}')
  if [ "$free_gi" -lt 8 ]; then echo "!! disk guard: ${free_gi}Gi free — halting" >&2; exit 1; fi
}

guard
echo "== A0 (no aliases) $(date +%H:%M)"
env -u SPECTRAL_QUERY_ALIASES -u SPECTRAL_CONSTRAIN_EXPANSION \
  "$BIN" oracle --dataset "$DS" --work-dir ./work --output a0.jsonl --label a0 \
  --retrieval-path topk_fts --max-questions "$N" --fresh-brains > a0.log 2>&1
guard
echo "== B (aliases, unconstrained) $(date +%H:%M)"
SPECTRAL_QUERY_ALIASES="$TABLE" SPECTRAL_CONSTRAIN_EXPANSION=0 SPECTRAL_EXPANSION_AUDIT=1 \
  "$BIN" oracle --dataset "$DS" --work-dir ./work --output b_unconstrained.jsonl --label b_unconstrained \
  --retrieval-path topk_fts --max-questions "$N" > b.log 2>&1
guard
echo "== C (aliases, constrained) $(date +%H:%M)"
SPECTRAL_QUERY_ALIASES="$TABLE" SPECTRAL_EXPANSION_AUDIT=1 \
  "$BIN" oracle --dataset "$DS" --work-dir ./work --output c_constrained.jsonl --label c_constrained \
  --retrieval-path topk_fts --max-questions "$N" > c.log 2>&1
echo "== done $(date +%H:%M)"
