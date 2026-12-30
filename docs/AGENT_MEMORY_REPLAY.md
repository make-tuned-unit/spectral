# Which memories help fill in a tool request?

30 December 2026 · Development replay · [Protocol](internal/AGENT_MEMORY_PROTOCOL.md) · [Evidence files](assets/agent-memory-replay)

When the operation was known, **55 of 110 requests** got every labeled
source with `HarmonyConfig::user_tool_arguments()`. The original Harmony
setting did that for 46 requests and the matched search control for 50.
With just the request, the new setting more often found all the sources
but less often put a correct source first. It is opt-in. Defaults are unchanged.

Use this profile when a reader can check several earlier user statements.
A caller can supply an independently selected operation and required field
names. The reader still has to verify any value before acting.

```rust
let cue = spectral::OperationCue::new("Daily Forecast", &["latitude", "longitude"]).unwrap();
let request = TurnRequest::query("10-day weather forecast", Public).with_context(
    RecognitionContext::empty().with_session("next").with_operation(cue),
);
let evidence = brain.prepare_turn(&request)
    .with_harmony_kept(HarmonyConfig::user_tool_arguments(), 6, 6000)
    .deliver()?;
```

The [integration test](../crates/spectral/tests/harmony_integration.rs)
demonstrates this without an embedder. A clarification can lead to an earlier
user message. Only delivered messages receive credit. Retrieval alone adds
no events to fingerprint recognition. The profile also uses post-tool replies,
fielded BM25, exchange scores aligned with fusion, and removal of one common
vector component when embeddings are available. The measured runs used MiniLM.

## What the replay measured

The [Mem2ActBench](https://aclanthology.org/2026.acl-long.370/) development
replay searched 76,119 messages for the same 110 requests twice. The second
pass included the catalog operation and required field names. No argument
values or source labels were supplied to search. Each method below can
deliver six distinct user messages within 6,000 UTF-8 bytes including
separators. Recall averages the fraction of labeled sources found verbatim
per question. Three questions with no links and one missing source stay in
the denominator. Of 127 links, 126 have verbatim user evidence.

| Input | Reader | Recall at six | All sources / 110 | First correct / 110 |
|---|---|---:|---:|---:|
| Request | Matched search | 42.27% | 43 | 25 |
| Request | Harmony details | 41.82% | 43 | 27 |
| Request | Tool arguments | 46.21% | 48 | 23 |
| Operation known | Matched search | 48.67% | 50 | 25 |
| Operation known | Harmony details | 44.85% | 46 | 28 |
| Operation known | Tool arguments | 52.58% | 55 | 30 |

The comparison fixed before replay was Harmony details against the matched
BM25 and MiniLM blend. It was **0.45 points behind** on requests and **3.82
behind** with the operation. The newly named profile was already a benchmark
configuration. We selected it after inspecting development results. We used
the same setting for both inputs even though the three-component version
scored 47.58% on requests alone.

| Tool arguments compared with | Input | Gain in points | Paired 95% interval | Wins / losses / ties |
|---|---|---:|---:|---:|
| Matched search | Request | +3.94 | −1.07 to +8.97 | 9 / 3 / 98 |
| Matched search | Operation known | +3.91 | −1.72 to +9.63 | 8 / 4 / 98 |
| Harmony details | Request | +4.39 | −0.93 to +9.70 | 8 / 2 / 100 |
| Harmony details | Operation known | +7.73 | +3.18 to +12.96 | 9 / 0 / 101 |

These exploratory intervals use 10,000 paired resamples of 104 dependent
question groups, seed 20261220. They do not account for development selection.
Both comparisons against matched search allow a loss. No reserved split was
opened. These are evidence retrieval scores. They cannot establish tool
completion or benchmark leadership.

## Where retrieval failed

The [stage report](assets/agent-memory-replay/stages.json) checks delivered
IDs in order against each scored prediction for the two selected methods.
Each link appears in one row per column.

| Link outcome | Request, details | Request, tool arguments | Known operation, details | Known operation, tool arguments |
|---|---:|---:|---:|---:|
| Delivered | 51 | 57 | 55 | 64 |
| Ranked too low | 36 | 34 | 40 | 30 |
| Fell out of first six during fusion | 4 | 2 | 4 | 1 |
| Dropped in packing, including duplicates | 2 | 2 | 1 | 1 |
| Only in a deeper control pool | 26 | 24 | 19 | 23 |
| Absent even from deeper pools | 7 | 7 | 7 | 7 |
| Missing source | 1 | 1 | 1 | 1 |

The 2,000-candidate control uses direct search and a plain or echo-aware
exchange search. It does not replay every switch at a larger depth. The 23
links in that row are an opportunity to investigate, with no guarantee that
increasing the cutoff would recover them. Traces now record which echo setting
each configuration uses. The diagnostic also recognizes older aligned BM25F
names that omitted the word “detail”.

**What the layers contributed.** With the operation, all 64 labeled messages
delivered by the new profile had positive exchange evidence. Four also had
spectrogram support, four ACR and three constellation support. These counts
overlap. Concept and ambient scores were zero for those messages. Removing
several layers and alignment together (`detail_bm25f_clar_fu_u1`) tied on
mean recall in both conditions. See the [separate single-layer experiments](ENGINE_BALANCE.md)
for evidence about individual effects on another workload.

**Would a simpler order work?** Moving the highest exchange result already
in the delivery to first place changed 11 request-only answers, winning three
and losing none. With the operation it changed 12, winning one and losing two.
The selected six stayed fixed. We kept the existing order.

**Could a reader find the value?** The [post-run audit](assets/agent-memory-replay/failures.json)
found 94 fields marked explicit. Nine lacked a supported scalar, ten had no
literal in any labeled user message, and none of the supported values appeared
in the request. Of the remaining 75, the known-operation profile returned a
labeled message containing the literal for 56 fields, versus 49 for both
other readers. Request-only counts were 47, 44 for details and 41 for matched
search. Exact, case-sensitive occurrence can be incidental. This check cannot
tell whether a value is current, correct or used.

**Transfer check.** We rescored archived 21 December predictions on 500
previously examined [LongMemEval-S](https://github.com/xiaowu0162/LongMemEval)
histories. In the 419 with user sources, recall went from 85.78% for details
to 85.97% for tool arguments. First-hit accuracy fell from 64.68% to 63.96%.
This was a rescore of existing predictions. [Transfer scores](assets/agent-memory-replay/transfer/summary.json)
include the other readers.

## Next actions

The [ABCD](https://github.com/asappresearch/abcd) replay used 29,190 training
decisions from 8,034 conversations. At each development decision the reader
saw the true prefix, with the next recorded action hidden.

| Reader | Top one / 3,684 | Top one | Top three | Entire conversation correct |
|---|---:|---:|---:|---:|
| Labeled workflow | 3,161 | 85.80% | 94.14% | 70.82% |
| Logistic regression | 3,156 | 85.67% | 95.09% | 69.52% |

The difference was +0.14 points with a paired 95% interval of −0.62 to
+0.89 over 1,004 conversations. The workflow won 109 decisions and lost 104.
Both readers missed 419 of the workflow's 523 errors. Its correct action was
second or third in 307 misses. It got **56 of 137** repeated actions right
versus **3,105 of 3,547** actions new to the prefix. The most common error
was predicting `pull-up-account` instead of `verify-identity` 22 times.
Repetition is defined using the hidden target after scoring. It cannot be
used as an input signal. Matching a logged action does not prove task success.

## Speed and memory

The analysis tool now parses each trace once and retains only the requested
methods and their deep comparison pools. On a 512,204,826-byte operations
trace, maximum resident memory fell from 1,800,863,744 to 248,692,736 bytes
(**86.2% less**). Elapsed time was 28.94 and 11.21 seconds in one sequential
pair on a shared Mac. For this measurement we compared
`detail_bm25f_clar_fu_u1_minilm_user_distinct` with
`harmony_details_minilm_user_distinct`, without the optional delivery check.
Both reports had SHA-256
`30d01f69b5d40badb86f86318da208db6b6da093a217d544152c4f03b5ab7487`.
This pair isolates the analysis optimization from the correction to deep
probe selection. It says nothing about live search latency.

We also rejected two changes to live exchange search. Each preserved all
13,860 engine rankings across the two retrieval inputs, both full traces
byte for byte and 1,100 timed candidate pools including witnesses. The
acceptance rule required a median reduction of at least 10% across five
pairs, faster medians in at least four pairs and fewer than three p95
slowdowns above 10%. Positive changes in the table mean faster.

| Candidate | Median reduction | Faster medians | p95 reduction | Unlinked control median reduction |
|---|---:|---:|---:|---:|
| [Sparse clarification and follow-up storage](assets/agent-memory-replay/sparse.json) | 0.89% | 3/5 | 41.00% | −5.57% |
| [Sparse storage plus fewer posting passes](assets/agent-memory-replay/postings.json) | 22.19% | 3/5 | −18.89% | 32.51% |

The second version also deferred reply identity checks and skipped normalization
of nonpositive prompts. Three pairs showed a p95 regression over 10%. Large
control swings make these timings particularly uncertain. Neither prototype
is part of the shipped engine.

The [timing driver](../crates/spectral-bench-accuracy/examples/exchange_replay.rs)
indexes public messages with synthetic times one second apart. Each request
uses fielded BM25 and echoed details. The linked plan adds clarification and
post-tool links. It warms both plans once, alternates their order per query
and times only the text search at depth 128. Index construction, storage,
embeddings and hashing are outside the timer. Compare binaries built with the
same toolchain. Alternate the starting binary for five pairs, base first in
pair one. Save stdout as `1-base.jsonl`, `1-new.jsonl` through `5-new.jsonl`
and run [exchange_speed.py](../scripts/agent_memory/exchange_speed.py) on that
directory. It rejects incomplete runs and any change in the candidate digests.

## Reproduction and evidence

The fresh retrieval and action runs used commit
`70a41b4f6d81bc5bf6b1fc01ea4b32168ef9bf10` on an Apple M4 with Rust 1.97.1,
offline locked dependencies, release opt-level 2, LTO off and 16 codegen units.
The measured configuration is now exposed through a tested public constructor.
New traces include the explicit probe setting, so raw trace digests can change.
The original [request](assets/agent-memory-replay/mem2act/summary.json),
[operation](assets/agent-memory-replay/operations/summary.json) and
[action](assets/agent-memory-replay/abcd/summary.json) runs cover 141, 153 and
46 configurations respectively. All 246 method summaries common to the
[previous checkpoint](assets/agent-memory-dev) reproduced exactly. The
[ABCD case file](assets/agent-memory-dev/abcd/cases.csv.gz) is byte-identical
and shared. The other case files sit beside each summary. They contain
ordinals and metrics only.

Follow the [input and encoder steps](internal/AGENT_MEMORY_PROTOCOL.md) for
`mem2act`, `operations` and `abcd`. Use the same prepared vectors for both
arms. In the replay loop add `--trace "$OUT/$task.trace"` to the benchmark
command for the two retrieval tasks. Run the protocol scorers after search
exits, then use the same output directory for these development checks.

```sh
S=scripts/agent_memory
for task in mem2act operations
do
  python3 -B "$S/diagnose.py" "$OUT/$task-dev" "$OUT/$task.trace" \
    --predictions "$OUT/$task.jsonl" \
    --method harmony_ex100_aligned_bm25f_clar_fu_u1_minilm_user_distinct \
    --compare harmony_details_minilm_user_distinct --output "$OUT/$task-stages.json"
done
python3 -B "$S/failure_report.py" "$OUT" "$OUT" "$STUDY/corpora" \
  --traces "$OUT" > "$OUT/failures.json"
```

The published stage summaries omit per-case traces. Keep transcripts, raw
predictions, argument values and detailed traces local. The next comparison
should freeze a reader and a baseline before evaluating fresh conversations.
Measure correct use of each field and the cost of an incorrect action as
separate outcomes.
