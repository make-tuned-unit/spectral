# How well does Spectral answer questions about earlier conversations?

[Open the standalone results brief](assets/harmony-qa.html)

These archived grades predate the [turn ordering fix and retrieval replay](HARMONY_PERFORMANCE.md).
The current renderer sorts numbered turns numerically inside each session.
The archived prompts used lexical key order, which could place turn 10 before turn 2.

**Harmony v7.2 with Claude Sonnet 4.6 answered 448 of 500 LongMemEval-S questions correctly (89.6%).** Spectral indexed and searched the conversations locally, without a language model, embedding model or query expansion. Claude read the retrieved text and a separate call to the same model graded each answer.

This is an internal evaluation on the [cleaned LongMemEval dataset](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned). Development used these questions. Spectral's [grading rubric](../crates/spectral-bench-accuracy/src/judge.rs) differs from the [benchmark authors' evaluator](https://github.com/xiaowu0162/LongMemEval/blob/main/src/evaluation/evaluate_qa.py), including how it handles some counting errors. The scores do not establish a leaderboard position.

## Where longer histories hurt

We selected every fifth row of LongMemEval-M in file order, starting at row zero and keeping abstention questions. All 100 questions also appear in S. **On these same 100 questions, accuracy fell from 92% to 76%** as the histories grew. The reader got 40 retrieved turns per question in both runs.

| Measure | All of S | M sample |
|---|---:|---:|
| Questions answered correctly | 448/500 (89.6%) | 76/100 (76.0%) |
| Answerable questions correct | 425/470 (90.4%) | 70/94 (74.5%) |
| Correct abstentions | 23/30 | 6/6 |
| Labeled evidence turns retrieved | 854/886 (96.4%) | 158/172 (91.9%) |
| Answerable questions with all labeled turns retrieved | 447/470 | 83/94 |
| Answerable questions with no labeled turn retrieved | 9/470 | 6/94 |
| Mean sessions per question | 47.7 | 475.9 |
| Mean reader input tokens | 7,830 | 5,801 |
| Estimated reader and judge cost | $14.96 | $2.44 |

Among the 100 pairs, 75 answers were correct in both runs and seven were incorrect in both. One improved and 17 regressed. In **11 of those 17 regressions**, every labeled evidence turn appeared verbatim in the reader's input. Four had no labeled turns retrieved and two had partial coverage. Six regressions involved combining sessions and five involved time reasoning.

This gives a practical next experiment. Hold retrieval fixed and test whether showing the strongest evidence first helps the reader resolve conflicting details across sessions. Check against the existing chronological presentation on new questions. Evidence labels can be incomplete, and reader or judge variation can also change a grade.

| Question type | S correct | M sample correct |
|---|---:|---:|
| Knowledge update | 72/78 | 13/15 |
| Multi-session | 110/133 | 17/26 |
| Single-session assistant | 56/56 | 12/12 |
| Single-session preference | 26/30 | 3/6 |
| Single-session user | 67/70 | 12/14 |
| Temporal reasoning | 117/133 | 19/27 |

## What the evaluation controls

- **Blind IDs.** The source session names sometimes begin with `answer_`. An earlier run exposed these names in 496 of 500 S prompts. We discarded its grades and ran all questions again with neutral per-question session numbers assigned before indexing. The harness restores the original keys for scoring. No earlier checkpoints contributed to these results.
- **Time.** The benchmark uses the end of the question's calendar day as the retrieval cutoff. In S, 76 questions have sessions later that same day, and 43 have labeled evidence in those sessions. In the M sample the corresponding counts are 24 and seven. Live systems enforcing an exact timestamp can see less history.
- **Retrieval.** Each question gets a fresh database, speaker-labeled turns and the full Harmony search configuration. The budget is 40 turns and 200,000 bytes before rendering. The harness groups turns by session with dates and relative offsets. The evidence metric counts exact `has_answer` turns on answerable questions only. Of 854 retrieved evidence turns on S, 853 also matched the rendered text verbatim after trimming whitespace. All 158 matched on M.
- **Loading.** The benchmark seeds each disposable database in a batch. This skips per-write signing, recognition enrollment and pairing within the batch. Harmony builds its own conversation index and landmark pairs. On four S questions and one M question, ordinary ingestion and the batch loader produced identical ranked keys and reader text. This comparison covers those five cases only. The [retrieval report](HARMONY_BENCHMARK.md) measures search separately and uses a different M sample.
- **Scoring.** Both model calls used `claude-sonnet-4-6` at temperature zero. The evaluation used ten disjoint shards per dataset, with no missing, repeated, retried or ungraded questions. Cost estimates use the harness's token accounting and exclude previous runs. Repeated model calls can yield different answers or grades.

## Audit files

| Dataset | Counts, token usage and fingerprints | Per-question scores |
|---|---|---|
| LongMemEval-S | [S summary](harmony-qa-s.json) | [500 rows](harmony-qa-s.csv) |
| LongMemEval-M | [M summary](harmony-qa-m.json) | [100 rows](harmony-qa-m.csv) |

Join the CSVs by `question_id` for the paired comparison. The last three columns count labeled turns, retrieved labeled turns and retrieved turns whose text appeared in the reader's input. These columns are blank for abstention questions. The summaries include the SHA-256 digest of each predictions file. The public tables omit conversations, answers and judge explanations.

## Reproduce the evaluation

From the repository root, place the two original cleaned JSON files in `bench-output/data`. The following commands prepare the M sample and run a four-question retrieval check without API calls.

```bash
cargo build --locked --release -p spectral-bench-accuracy --bin spectral-bench-accuracy
bench=target/release/spectral-bench-accuracy
data=bench-output/data
out=bench-output/harmony-reproduction
mkdir -p "$out"
python3 scripts/harmony_qa.py "$data/longmemeval_m_cleaned.json" --stride 5 --prepare "$out/m.json"
export SPECTRAL_DATED_CONTEXT=1 SPECTRAL_HARMONY_MAX_BYTES=200000 SPECTRAL_HARMONY_BATCH=1
"$bench" oracle --dataset "$data/longmemeval_s_cleaned.json" --max-questions 4 \
  --retrieval-path harmony --ingest-strategy per_turn_labeled --max-results 40 \
  --work-dir "$out/probe" --output "$out/probe.jsonl" --fresh-brains --no-keep-brains
```

The following commands incur API charges. Set `ANTHROPIC_API_KEY` in the environment first. The example runs each split sequentially and resumes completed questions in its own work directory. Use a fresh directory when changing input files.

```bash
for split in s m; do
  source_file="$data/longmemeval_${split}_cleaned.json"
  input="$source_file"
  stride=1
  if [ "$split" = m ]; then
    input="$out/m.json"
    stride=5
  fi
  "$bench" run --dataset "$input" --work-dir "$out/work-$split" \
    --output "$out/$split-report.json" --ingest-strategy per_turn_labeled \
    --retrieval-path harmony --max-results 40 --no-expand-queries \
    --actor-model claude-sonnet-4-6 --judge-model claude-sonnet-4-6 --confirm-cost
  python3 scripts/harmony_qa.py "$source_file" --stride "$stride" \
    --reports "$out/$split-report.json" --scores "$out/$split.csv" \
    --predictions "$out/$split-predictions.jsonl" > "$out/$split-summary.json"
done
```

The offline audit accepts multiple files after `--reports` for sharded runs. To obtain independent grades, use the exported `question_id` and `hypothesis` JSONL files with the [upstream QA evaluator](https://github.com/xiaowu0162/LongMemEval#evaluation) and the corresponding reference file. Use the selected 100 rows as the reference for M.
