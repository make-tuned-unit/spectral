# How much of the recent history matters?

**30 December 2026.** An agent returns with an action ledger and three
recent event labels. Which earlier decisions followed those events in that
order? Does the evidence change if only the last event is available?

The final event explained much of the improvement over counting all runs
at the same action. Extra context sometimes reversed a correct decision.
Spectral therefore shows the [support at each window](LIVE_RUNS.md#check-the-entire-window-before-a-decision)
and leaves the contextual ranking intact. The caller can inspect the
original records or seek an independent observation.

## Counts on previously studied work logs

Each cell gives **correct next-action labels / answers given**. The column
headings describe the evidence used. A tie, no comparison or no qualifying
majority counts as an abstention for the corresponding rule.

| Log | Action basis | Interruptions | Contextual leader | Overall majority | Final event majority | Three-event majority |
|---|---|---:|---:|---:|---:|---:|
| 2014 | From start | 3,444 | 1,434 / 2,749 | 606 / 985 | 798 / 1,145 | 746 / 1,072 |
| 2014 | Latest action | 3,444 | 1,665 / 3,444 | 399 / 573 | 541 / 770 | 626 / 955 |
| 2017 | From start | 6,290 | 5,325 / 5,648 | 3,360 / 4,647 | 5,190 / 5,312 | 4,928 / 5,036 |
| 2017 | Latest action | 6,290 | 6,007 / 6,290 | 3,552 / 5,310 | 5,998 / 6,160 | 5,554 / 5,679 |

Coverage differs. On the 2017 log from the start, the three-event majority
gave 108 wrong answers and abstained 1,254 times. The contextual leader
gave 323 wrong answers and abstained 642 times.

Where both sides gave an answer, how often would switching to the full
window fix a mismatch or create one? Each cell gives **gained / lost**.
Both answers can also be wrong. The two action bases reuse the same
interruptions. Do not pool them as independent trials.

| Log | Action basis | Against overall majority | Against final event | Against contextual leader |
|---|---|---:|---:|---:|
| 2014 | From start | 52 / 7 | 4 / 6 | 20 / 10 |
| 2014 | Latest action | 14 / 2 | 1 / 2 | 48 / 59 |
| 2017 | From start | 803 / 18 | 11 / 6 | 29 / 7 |
| 2017 | Latest action | 1,222 / 18 | 11 / 5 | 13 / 5 |

For example, on the 2017 log from the start, both the overall and
three-event majorities answered 4,218 cases. They disagreed 852 times.
Against the final event alone, both answered 5,036 cases and disagreed
only 17 times. This is why the handoff shows the last event separately.

## What was measured

* Use the [BPI 2014 incident activity log](https://doi.org/10.4121/uuid:86977bac-f874-49cf-8337-80f26bf5d2ef)
  and [BPI 2017 application log](https://doi.org/10.4121/uuid:5f3067df-f10b-45da-b98b-86ae4c7a310b).
  Order events by timestamp, resolving ties by activity number in 2014 and
  file order in 2017. The temporary fixture uses that order as a synthetic
  clock. A live workflow excludes runs with unresolved timestamp ties.
* Sort cases by start time and identifier. From the first 60%, keep only
  runs that ended **before the first case in the last 20% started**.
  Freeze that index for every test case. This leaves 27,762 of 46,616
  incidents and 18,883 of 31,509 applications in history.
* Sample one action with at least six prior events in each eligible case
  in the last 20%. Keep the last three events half the time. Otherwise
  keep three of the last four, always including the last, with one of
  the two interior records missing. Exclude 117 and 12 constant windows,
  respectively. The event immediately before an action is always visible.
  This favors signals close to the decision.
* The workflow receives every previous action and only the observed
  non-action events. This assumes a separate, reliable action log.
  The three event texts are supplied independently for replay, even if
  one is itself an action. The [script](../scripts/check_workflow_windows.py)
  fixes the seed and action definitions. Operator activity types in 2014
  and selected lifecycle transitions in 2017 are modeling choices.
* Use the default workflow configuration from the start and
  `WorkflowConfig::latest_action()` for the first occurrence of the latest
  action in each run. The contextual leader uses each configuration's own
  ranking. Compare unweighted majorities at the same decision points,
  requiring two votes and more than half of all matches, including
  unfinished runs. Permit at most one omitted internal record in total.
  A run gets one vote regardless of repeated labels or possible paths.

These cases informed the design. The measurements are exploratory.
They test a different question from choosing one extra record to fetch
after an interruption. No extra lookup is made. The metric checks what
happened next. It cannot establish that the action was useful or that a
live agent would succeed. [MemoryArena](https://arxiv.org/abs/2602.16313)
illustrates the additional need to evaluate actions across interdependent
sessions. [LongMemEval](https://arxiv.org/abs/2410.10813) includes
abstention and updates in memory evaluation.

## Reproduce

Use the original files from the linked datasets. The script requires
Python 3.10 or newer and the Rust example. It creates a disposable SQLite
fixture and keeps the evaluation answers outside the Rust process.
The [reader](../crates/spectral/examples/workflow_windows.rs) checks the
one-event majority against a separate count and the full window against
its witnesses. No external model is involved.

```sh
cargo build --release --locked -p spectral --example workflow_windows
python3 scripts/check_workflow_windows.py 2014 /path/to/Detail_Incident_Activity.csv
python3 scripts/check_workflow_windows.py 2017 /path/to/BPI_Challenge_2017.xes.gz
```

With a custom Cargo target directory, pass the compiled example path using
`--binary`. The logs and individual case outputs stay outside the repository.
