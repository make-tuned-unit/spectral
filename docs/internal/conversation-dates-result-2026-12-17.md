# Dates in conversation questions: result

17 December 2026. Frozen check:
[conversation-dates-prereg-2026-12-16.md](conversation-dates-prereg-2026-12-16.md).

Evidence found within 40 messages and 6,000 bytes on questions that name a
period, without and with the date cue. Intervals are 99.5%, from 20,000
resamples of whole histories.

| Set | Role | Naming a period | Changed | Without | With dates | Difference | Interval |
|---|---|---:|---:|---:|---:|---:|---:|
| LoCoMo | development | 182 of 1,439 | 163 | 77.07% | 84.88% | +7.80 | +0.99 to +15.92 |
| REALTALK | development | 13 of 661 | 11 | 88.24% | 88.24% | 0.00 | 0.00 to 0.00 |
| ConvoMem, 27 users | check | 2 of 793 | 1 | 50.00% | 0.00% | −50.00 | −100.00 to 0.00 |
| BEAM | check | 18 of 984 | 0 | 75.51% | 75.51% | 0.00 | 0.00 to 0.00 |

Within 6 messages and 6,000 bytes, LoCoMo gained 15.12 points (+7.44 to
+24.54) and the other three sets did not change. Over all questions within
40 messages, LoCoMo gained 0.75 (+0.10 to +1.43), ConvoMem lost 0.10 (−0.52
to 0.00), and REALTALK and BEAM did not change. On every set, no question
that names no period changed.

**Under the frozen rule, neither check set confirms the LoCoMo result.**
Both intervals include zero. The date cue stays opt-in and unproven.

Twenty questions on the check sets named a period, too few to confirm or
rule out a gain of this size. The one that changed asked for a city to host
a meeting "this coming February". The cue raised messages saved in February
and displaced the evidence, which was saved in January. A question about a
plan names a period ahead, and the cue reads it as the time something was
said. ConvoMem and BEAM date their sessions by position, one day each from
1 January 2024, so a period they name rarely matches when anything was said.

The LoCoMo gain is optimistic. Its weight and margin were the best of 12
settings tried on the same questions, and the shipped code reproduces that
probe: 84.88% against the probe's 84.9%.

## Reproduction

```bash
cargo build --release -p spectral --example conversation_replay
python3 scripts/conversation_dates.py locomo path/to/locomo10.json \
    --binary target/release/examples/conversation_replay
```

The same command takes `realtalk`, `convomem` or `beam` with the paths
`scripts/conversation_search.py` reads.
