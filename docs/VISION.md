# What a Spectral brain should remember

An agent should be able to say this after a restart.

> I recognize the alert. The steps leading up to it match three earlier runs.
> In two, someone cleared a staging lock. In the third, they rebuilt the
> staging folder. Here are the records. I don't know which action fixed it.

The difference between a useful memory and a confident guess is visible in
that last sentence. An agent can inspect the observations, see the exception,
ask for another clue and decide what to do. The person who owns the brain can
correct or forget the underlying records.

[Run this example](../crates/spectral/examples/compare_episodes.rs) with
`cargo run -p spectral --example compare_episodes`.

If the agent missed a step, it can [compare all histories that still
fit](EPISODES.md#recover-a-run-with-a-gap). Sometimes they agree on
what followed even when the record is ambiguous. Sometimes the right
question is which earlier record to check in a separate log.

[Resume a live run](LIVE_RUNS.md) shows how to combine exact observations,
tentative recognition and a comparison of earlier actions in one turn.
A separate log can rule out the most common continuation.

## How we make decisions

**Start with an experience.** A question about an export and an observed
error during an export are different inputs. Recall finds things worth reading.
Recognition checks what the agent actually encountered. Keep retrieved text,
predicted events and reconstructed gaps out of the observation stream.

**Keep a source for every claim.** A fingerprint can establish familiarity.
Exact bytes can establish an occurrence. An ordered run can establish what
followed. Each conclusion should be as specific as its evidence allows.
Show original records, the order that mattered and any shorter context used.

**Keep disagreement visible.** When several episodes fit, show the alternatives
and the size of the comparison. A loop in one episode cannot manufacture
independent support. Missing outcomes stay in the denominator. A single earlier
run can be worth showing without becoming a general rule.

**Learn from what helped.** An agent may see ten sources and use one. Give
that use credit once, preserve rejected and unreported outcomes separately
and make inspection possible without writing feedback. A recurring observation
and a useful response are different kinds of evidence.

Ask which sources were useful *under these conditions*. Two manuals can
have identical use counts overall and opposite histories in two workflows.
Show the reports for the observed steps, including any rejection. If no
earlier session reported an outcome for those steps, say so. A citation
alone cannot establish that an action worked.

**Let the owner set the boundary.** Run the core locally. Filter the history
before counting, ranking or comparing. An extra private record should leave
the public answer unchanged. Make an edit or deletion effective on the next
fresh read. Discard derived snapshots on a change of data, clock or clearance.

The [component measurements](ENGINE_LIFT.md) show where each source of
evidence helped, where it hurt and which questions remain open.

## How we test a new idea

Start with an agent decision the change could improve. Write down the
observation that would reverse that decision and the missing evidence that
should make Spectral withhold judgment. Test both alongside the success case.

| Question | Evidence to inspect |
|---|---|
| Can I inspect alternatives without giving them use credit? | [One complete turn](AGENT_TURN.md) and [integration tests](../crates/spectral/tests/turn_wiring.rs) |
| Can the brain distinguish this run from another with the same ending? | [Order, ambiguity and gap tests](../crates/spectral/tests/encounter.rs) |
| Can a reviewer inspect an exception and every episode that voted? | [Episode comparison tests](../crates/spectral/tests/episode_comparison.rs) and [public replay](EPISODES.md) |
| Can a hidden or edited event change a visible claim? | [Scoped history tests](../crates/spectral/tests/episode_comparison.rs) and [visibility checks](../crates/spectral/tests/document_index.rs) |
| Did the agent actually use that source? | [Turn ledger tests](../crates/spectral/tests/turn_ledger.rs) |
| Does the same alert lead back to different source histories? | [Two workflows after restart](SITUATION_OUTCOMES.md) and [situation tests](../crates/spectral/tests/situation_outcomes.rs) |
| Which source did earlier reviews move out of view, and why? | [Compare direct and reviewed ranks](REVIEWED_SOURCES.md) and [inspect the losses](assets/review.html) |
| Does a simpler method do as well? | [BEIR document rankings](BEIR.md) and [dialogue evidence](EVIDENCE.md) |

A benchmark answers a narrow question. Use the strongest simple control we
can run, compare the same inputs and budgets, report losses and count every
abstention. A gain on document search alone gives no reason to change how
a brain recognizes a situation or credits an outcome.
