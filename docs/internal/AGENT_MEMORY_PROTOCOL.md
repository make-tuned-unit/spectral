# Reproduce the agent memory comparisons

This is the operating guide for the [development checkpoint](../AGENT_MEMORY.md)
and the [Gemini roadmap](../GEMINI_ROADMAP.md). No result in the checkpoint
comes from a new reserved run. The procedure below is a proposed evaluation
plan. It has not been registered independently.

## Start on the original Mac

The working tree already contained changes when this session began. Keep
those edits and all untracked sources. Do not reset to HEAD. Use the Canon
instructions in the checkout. Run tests from a local filesystem with enough
space for Cargo and the corpora. During development, macOS removed local
copies of iCloud-backed files between builds. Verify that the files are
readable. Build a byte-checked local copy if necessary.

```sh
export STUDY="$HOME/.cache/spectral/brain-study-20261220"
export CARGO_TARGET_DIR="$STUDY/verify-build"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
git status --short
canon insights --limit 3 --json
python3 -B -m unittest discover -s scripts/agent_memory
cargo test --locked --offline --workspace --no-fail-fast -j 2
cargo test --locked --offline -p spectral --no-default-features --test library_turn
cargo test --locked --offline -p spectral-bench-accuracy --example agent_memory
cargo run --locked --offline -p spectral --example live_handoff
git diff --check
canon review --plan --json
```

Use offline mode after dependencies are present. The separate encoder has
its own lockfile. The original machine's local cache, which is disposable and
outside Git, contains the following.

| Location under `$STUDY` | Use |
|---|---|
| `before-engine.tar.gz` | Starting tree including earlier unpublished work. Inspect or extract in a separate directory. |
| `corpora/`, `data/*-dev/` | Source files, prepared inputs, scoring labels and shared vectors. |
| `agent_memory_dev` | Latest local release replay executable before formatting. Rebuild when source changes. |
| `dev-results/` | Predictions, stderr and scores. See the run map below. |
| `brain_paths_before`, `maintenance_before` | Earlier engine compiled with the same measurement drivers. Verify hashes and provenance before using. |
| `engine-notes.md` | Chronological engineering notes. Later entries supersede earlier experiments. |

Use the repository as the source of truth. The cache's `live-copy` is a
build mirror. Never copy it over newer edits. Keep transcript contents,
model files, raw predictions and private logs out of Git.

## Inputs

Use the release files whose SHA-256 values match
[prepare.py](../../scripts/agent_memory/prepare.py). Input names are local
aliases. The linked task sources describe the original evaluations. Our
retrieval, decision replay and perturbation measures are separate.

- [Mem2ActBench](https://github.com/Cantaloupe-M/Mem2ActBench) uses
  `mem2act-full-corpus.jsonl`, `mem2act-full-qa.jsonl` and `mem2act-qa.jsonl`.
  Development excludes overlapping questions, source IDs and source sessions.
  The release QA file defines the 400 reserved questions. Use the same corpus
  and message budget for both request conditions.
- [ABCD](https://github.com/asappresearch/abcd) uses `abcd_v1.1.json.gz`.
  Only the 8,034 training conversations enter memory. Replay logged observations
  and previous action names. Hide the target action, its parameters, future
  turns and annotations. This tests the next recorded action given the true
  prefix. A correct action prediction does not establish that a workflow succeeds.
- [AgentInstruct trajectories](https://github.com/qpiai/Proced_mem_bench/blob/main/procedural_memory_benchmark/data/corpus/agentinstruct_trajectories.json)
  use `agentinstruct_trajectories.json`. Split by hashes of normalized task
  descriptions, 61 development and 275 reserved trajectories. The queried
  trajectories are deliberately present in the corresponding memory index.
- [LongMemEval-S cleaned](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned)
  is a previously examined transfer check. On the original Mac use
  `python3 -B scripts/agent_memory/transfer.py "$HOME/.cache/spectral/harmony-v72-blind" "$OUT"`
  or pass the cleaned JSON file as the first argument. Keep histories separate.
- For the optional vector comparison, use [Qdrant MiniLM](https://huggingface.co/Qdrant/all-MiniLM-L6-v2-onnx)
  as `minilm-model.onnx` and `minilm-tokenizer.json`. The encoder verifies both
  digests, truncates at 256 tokens and produces 384-dimensional vectors.
  Set `ORT_DYLIB_PATH` to a compatible local ONNX Runtime library. The original
  run used 1.27.0. The core library does not require ONNX Runtime.

## Run a fresh development comparison

Run from the Git root in a shell with `STUDY` and `CARGO_TARGET_DIR` set as
above. All output goes to a new directory. Use the same binary for both arms.
The `inputs` directory alone goes to retrieval. Score only after it exits.

```sh
set -eu
umask 077
OUT=$(mktemp -d "$STUDY/replay.XXXXXXXX")
S=scripts/agent_memory
PART=dev
cargo build --locked --release -p spectral-bench-accuracy --example agent_memory
BIN="$CARGO_TARGET_DIR/release/examples/agent_memory"
cargo build --locked --release --manifest-path "$S/encoder/Cargo.toml"
ENC="$CARGO_TARGET_DIR/release/spectral-study-encoder"
for task in mem2act operations abcd reentry relabel
do
  python3 -B "$S/prepare.py" "$task" "$PART" "$STUDY/corpora" "$OUT"
  data="$OUT/$task-$PART"
  input="$data/inputs"
  predictions="$OUT/$task.jsonl"
  case "$task" in
    mem2act|operations) bank=history ;;
    abcd|reentry) bank=decisions ;;
    relabel)
      "$BIN" "$task" "$input" "$predictions" --run both --no-vectors
      python3 -B "$S/relabel.py" "$data" "$OUT/$task-scores" "$predictions"
      continue ;;
  esac
  "$ENC" "$STUDY/corpora" "$input/$bank.jsonl" "$input/queries.jsonl"
  "$BIN" "$task" "$input" "$predictions" --run both
  case "$task" in
    mem2act) primary=harmony_details_minilm_user_distinct
             control=joined_bm25_blend_user_distinct ;;
    operations) primary=harmony_details_minilm_user_distinct
                control=hint_bm25_blend_user_distinct ;;
    abcd) primary=workflow_labeled
          control=logistic ;;
    reentry)
      python3 -B "$S/reentry.py" "$data" "$OUT/$task-scores" "$predictions" --resamples 10000
      continue ;;
  esac
  python3 -B "$S/score.py" "$data" "$OUT/$task-scores" "$predictions" \
    --primary "$primary" --reference "$control" --resamples 10000
done
echo "$OUT"
```

For a quick model-free check, skip the encoder and use `--no-vectors`.
For memory retrieval, choose available text-only methods such as
`harmony_details_user_distinct` versus `joined_bm25_user_distinct` or
`hint_bm25_user_distinct`. Do not silently substitute these in a vector comparison.
For transfer, encode `history.jsonl` and `queries.jsonl` in `transfer-dev/inputs`,
run the binary with task `transfer`, and use `score_transfer.py DATA OUTPUT PREDICTIONS`.

### Identify the checkpoint runs

Match the SHA-256 lists stored in each summary. ABCD merged separate runs.
The original development intervals used fewer draws than the proposed final
run. Changing the draw count should leave point scores unchanged.

| Task | Files in `dev-results` without the .jsonl extension | Score directory | Draws |
|---|---|---|---|
| Request only | m-both6 | m-dev6 | 1,200 |
| Operation known | o-both2 | o-dev2 | 1,200 |
| Action | a-engine5 and a-controls | a-dev5 | 2,500 |
| Exact re-entry | t-both2 | t-dev2 | 1,500 |
| Bound patterns | z-both1 | z-dev1 | descriptive |
| Transfer | l-both3 | l-dev3 | descriptive |

## Before a reserved run

Record the complete source snapshot including untracked files, lockfiles,
compiler, platform, corpus digests, model digests, binary hashes, protocol,
primary methods, controls, exclusions and seeds. Review overlap before
scoring. Leave the default split at development until the roadmap's gates are
met. For the frozen evaluation, set `PART=test` in a fresh output directory.
Save every prediction before inspecting any scores. Split the loop into
prediction and scoring phases for this step. Keep ambiguous cases, missing
sources and abstentions in the denominator. Report every prespecified control,
paired wins and losses, pointwise and simultaneous intervals, and weak
clusters. Do not tune against the same reserved results.

For timing, build release examples `brain_paths` in `spectral-bench-accuracy`
and `maintenance_replay` in `spectral-archivist`. Copy them as
`brain_paths_after` and `maintenance_after` next to the matching before
binaries. Use the same harness, build profile and feature flags for both
versions. If the drivers change, rebuild both. Run on a quiet host.

```sh
python3 -B scripts/agent_memory/speed.py "$STUDY" "$OUT/speed" --pairs 12 --repeats 5
python3 -B scripts/agent_memory/locations.py "$BIN" "$OUT/reentry-$PART" "$OUT/locations" --rounds 24
```

Inspect the answer checksums and raw pairs before reporting ratios. Include
competing optimized indexes, cold preparation, p50, p95, peak memory and
failed workloads. The small exploratory exchange timings from this session
are separate from this protocol.

