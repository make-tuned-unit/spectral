# Which recorded action should come first?

30 December 2026 · [Prior shortlist study](WORKFLOW_REVIEW.md) · [Scores and fit](assets/workflow-first)

An offline reader put the correct next action first **3,196 times in 3,684
decisions** on the [ABCD](https://aclanthology.org/2021.naacl-main.239/)
development conversations. The live labeled reader got 3,161 right. Of
196 changed choices, 83 corrected an error, 48 introduced one and 65 picked
a different wrong action.

**Keep the live order unchanged.** The gain was 0.95 percentage points.
The one-point goal required 37 more correct decisions. We got 35. The new
reader also struggled when the agent returned to a task after taking
another action. The simpler rule did better on entire conversations.

## One decision versus an entire conversation

All readers see the actual history up to each decision. A complete match
requires every next action in a conversation to be right. This tests
recognition of the logged sequence. It cannot tell us how a customer
would respond to a different action, whether the action was authorized
or whether it succeeded.

| Order | Correct first choices | Accuracy | Complete matches out of 1,004 |
|---|---:|---:|---:|
| Logistic control | 3,156 | 85.67% | 698 |
| Original labeled workflow | 3,161 | 85.80% | 711 |
| Fixed rule on original three | 3,191 | 86.62% | 724 |
| Fixed rule on revised three | 3,189 | 86.56% | 724 |
| Learned rule on revised three | **3,196** | **86.75%** | 721 |

Against the original workflow, the learned order gained 0.95 points
[0.21, 1.69]. Compared with the fixed rule on the same sources, it gained
0.19 points [−0.55, 0.93]. For complete matches the learned order won
28 conversations and lost 18 versus the original. The difference of
1.00 points [−0.70, 2.69] is uncertain.

The intervals use 10,000 paired bootstrap draws of whole conversations
with seed 20261220. Each simultaneous 95% interval uses the maximum
deviation across the four comparisons with the learned order for that
metric. The intervals condition on the fitted models. They do not cover
trying different models on this split or inspecting multiple subsets.
The learned rule was developed **after seeing the fixed rule's results**.
The reserved split stayed closed. These results cannot establish a lead
over other memory systems.

## Where the improvement came from

Both new orders reuse the same 11,052 historical source IDs offered by
the previous selector. The three choices still contain the recorded
action in 3,499 cases. The learned rule changed their order only.

| Situation | Decisions | Original first | Fixed first | Learned first | Learned wins / losses vs original |
|---|---:|---:|---:|---:|---:|
| New action | 3,547 | 3,105 | 3,125 | 3,136 | 73 / 42 |
| Any repeated action | 137 | 56 | 64 | 60 | 10 / 6 |
| Same as the latest action | 92 | 43 | 49 | 51 | 9 / 1 |
| Return after a different action | 45 | 13 | 15 | 9 | 1 / 5 |
| No intervening observation | 678 | 526 | 533 | 535 | 25 / 16 |
| Unseen action prefix | 156 | 74 | 74 | 77 | 12 / 9 |

These rows overlap. “Fixed” here uses the revised three. A return can be
difficult even when an old record supports it. In 25 of 45 returns the
shortlist contained the right action, but the learned order put it first
only nine times.

The earlier selector recovered 61 actions absent from the original three.
The fixed rule put none first. It used the same low fallback for every
absent score. The learned rule distinguishes missing nominations from
low measured scores. It promoted a new alternative 34 times, correcting
10 decisions, breaking eight and changing one wrong guess to another
16 times. **Only two of the 35 net gains came from these promotions.**
All ten corrections were on new actions. The other 33 net gains came
from rearranging actions already present in the original list.

## What the reader learns

1. **Use historical sources.** The Rust [context reader](../crates/spectral-bench-accuracy/examples/agent_memory/actions/context.rs)
   learns a separate distribution at the start and after each latest
   action. Within each episode, only the first matching position can
   contribute a continuation. A repeated visit cannot add another vote.
   The distribution is conditional on an action having been recorded.
   An unfinished episode remains in the underlying workflow comparison.
   It supplies no positive training label.
2. **Separate older observations from recent ones.** The reader compares
   words and within-line word pairs across the full prefix, lines since the
   last action, the latest such line, and the last line for each speaker
   label. It reduces the weight of cues with a distribution like the
   state's overall distribution. The path, depth, number of recent lines
   and whether an action followed immediately add structural information.
   An optional 384-dimensional MiniLM vector describes only observations
   available at that point. The existing logistic trainer fits up to
   32 actions per state. Each scored branch cites an actual next record.
3. **Check a fixed combination.** The [fixed rule](../scripts/agent_memory/workflow_first.py)
   adds the log of the context score, the log of 0.01 plus the original
   workflow score, and half a point for the logistic leader or one sixth
   for another logistic nomination. An absent workflow score contributes
   log(0.01). The score orders only the offered records. Ties keep the
   offered order.
4. **Learn a combination from disagreements.** The [conditional choice model](../scripts/agent_memory/workflow_choice.py)
   learns from the rankings of nine readers, both context fits, branch
   evidence, vote counts, and repeat and recency indicators. No action
   IDs, source keys or words enter this final model. It fits a conditional
   softmax with eight deterministic passes of AdaGrad. Training uses
   28,620 decisions with at least two eligible nominations and the target
   present. Evaluation retains every decision. Inference can only reorder
   the previous selector's three sources. If a nomination has no eligible
   historical witness, the audit fails.

The [fixed comparison](assets/workflow-first/fixed.json) also tests the
cost of adding vectors. With the same three alternatives, vectors gained
two correct decisions (22 wins, 20 losses). On a shared M4 the complete
context command used 4.44 user CPU seconds with vectors and 2.95 without.
Maximum resident memory was 223 and 138 MiB respectively. These include
fitting and scoring the entire batch with cached vectors. Encoder time
is excluded. They are not live turn latency measurements. The learned
rule uses both versions.

## Training and audit boundaries

The [five-fold replay](assets/workflow-first/folds.json) holds out whole
conversations. On 29,190 decisions from 8,034 training conversations the
fixed rule on the original three got 25,320 right (86.74%), up from
25,173 (86.24%). It got 561 of 1,257 repeats right, up from 522. The
first two folds informed feature choices. We kept the previous learned
shortlist out of this comparison because it was fitted on all five folds.

For the learned rule, the [fit](assets/workflow-first/model.json) includes
a diagnostic using four folds of predictions to fit and the fifth to
check a broader pool of nominations. It got 5,037 of 5,756 actions right
versus 4,989 for the original reader. Base readers share training episodes
across folds. This is a training diagnostic without an independent outer
test split. We then fit on all five folds for the development comparison.

Vectors in training folds are looked up solely by exact prefix text from
the frozen training bank. Duplicate text within that bank must agree.
Development queries use their own vector rows, even if their text also
appears in training. The file reader checks each input digest, length
and row norm. A separate verifier reconstructs the first eligible action
positions and checks the full inventory, score mass, query IDs and the
exact offered sources. Selection takes no labels. The [evaluation](assets/workflow-first/learned.json)
recomputes the export and checks that the same records were offered
before reading out the scores.

## Reproduce the comparison

Use Python 3.12 or later (measured with 3.15.3) and Rust 1.97.1. First
run the [workflow replay](WORKFLOW_REVIEW.md#how-to-reproduce-it) to define
`S`, `BIN`, `DATA` and `OUT` and produce the five folds, `dev.jsonl` and
`offers.json`. Prepare local `decisions.vectors` and `queries.vectors` from
the ABCD development inputs using the [offline encoder](internal/AGENT_MEMORY_PROTOCOL.md).
Keep the inputs, per-case predictions and source keys local. Use a fresh
output directory for each experiment.

```sh
set -eu
umask 077
I="$DATA/inputs"
R="$OUT/first"
mkdir "$R"
for i in 0 1 2 3 4
do
  F="$OUT/folds/$i/inputs"
  "$BIN" workflow-context "$F" "$R/c-$i.jsonl" --prefix-vectors "$I/decisions.jsonl"
  "$BIN" workflow-context "$F" "$R/text-$i.jsonl" --no-vectors
done
python3 -B "$S/workflow_first.py" folds "$OUT/folds" "$R" > "$R/folds.json"
python3 -B "$S/workflow_choice.py" train "$OUT/folds" "$R" > "$R/model.json"
"$BIN" workflow-context "$I" "$R/dev.jsonl"
"$BIN" workflow-context "$I" "$R/plain.jsonl" --no-vectors

P="$OUT/dev.jsonl"
O="$OUT/offers.json"
python3 -B "$S/workflow_first.py" order "$I" "$P" "$R/dev.jsonl" "$O" > "$R/fixed-order.json"
python3 -B "$S/workflow_choice.py" order "$I" "$P" "$R/dev.jsonl" "$R/plain.jsonl" \
  "$O" "$R/model.json" > "$R/learned-order.json"

python3 -B "$S/workflow_first.py" evaluate "$DATA" "$P" "$R/dev.jsonl" "$O" \
  "$R/plain.jsonl" "$R/fixed-order.json" > "$R/fixed.json"
python3 -B "$S/workflow_choice.py" evaluate "$DATA" "$P" "$R/dev.jsonl" "$R/plain.jsonl" \
  "$O" "$R/model.json" "$R/learned-order.json" > "$R/learned.json"
```

For a lighter experiment, run the fixed `order` command with `plain.jsonl`
in place of the context predictions. It requires no vectors. To repeat
the learned comparison on the same archive without fitting the final
weights again, use the published model as the model argument. It checks
the training history digest and ordered reader list.
