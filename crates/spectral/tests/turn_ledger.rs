//! Turn-outcome ledger — evidence-integrity gate.
//!
//! These are the six preregistered pass/fail rules for the durable ledger
//! (`docs/internal/turn-contract-prereg-2026-07-30.md`). They validate
//! **evidence integrity only** — that exposure, use, and rejection survive the
//! call, durably and exactly once. They do NOT validate any lifecycle
//! hypothesis: nothing here claims that outcome-conditioned consolidation or
//! decay improves memory quality. That requires real bipolar production
//! outcomes and a separate preregistration.

use spectral::{Brain, MemoryOutcome, TurnRequest, Visibility};
use tempfile::TempDir;

fn seeded_brain(tmp: &TempDir) -> Brain {
    let brain = Brain::open(tmp.path()).unwrap();
    for (k, c) in [
        (
            "led-1",
            "the staging deploy runbook lists the rollback steps",
        ),
        ("led-2", "the staging deploy incident needed a rollback"),
        ("led-3", "the staging deploy owner rotates every sprint"),
    ] {
        brain.remember(k, c, Visibility::Private).unwrap();
    }
    brain
}

fn deploy_turn(brain: &Brain) -> spectral::TurnResult {
    brain
        .turn(&TurnRequest::query(
            "staging deploy rollback",
            Visibility::Private,
        ))
        .unwrap()
}

fn evidence_for(brain: &Brain, key: &str) -> Option<spectral_ingest::MemoryOutcomeEvidence> {
    brain
        .memory_outcome_evidence(100)
        .unwrap()
        .into_iter()
        .find(|e| e.memory_key == key)
}

/// Rule 1 — two byte-identical deliveries produce two distinct ledger
/// occurrences. Exposure must not be undercounted.
#[test]
fn identical_deliveries_are_two_ledger_occurrences() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);

    let a = deploy_turn(&brain);
    let b = deploy_turn(&brain);
    assert_eq!(a.receipt.delivery_digest, b.receipt.delivery_digest);
    assert_ne!(a.receipt.id, b.receipt.id);

    let ev = evidence_for(&brain, "led-1").expect("led-1 must be delivered");
    assert_eq!(
        ev.delivered, 2,
        "two deliveries must count as two exposures, got {}",
        ev.delivered
    );
    assert_eq!(ev.unreported, 2, "uncommitted turns are 'unreported'");
    assert_eq!(ev.used, 0);
}

/// Rule 2 — the ledger is durable: rank and outcome survive a close/reopen.
#[test]
fn ledger_survives_reopen_with_exact_rank_and_outcome() {
    let tmp = TempDir::new().unwrap();
    let (digest, ranks) = {
        let brain = seeded_brain(&tmp);
        let turn = deploy_turn(&brain);
        brain
            .record_turn_outcome(&turn.receipt, &[("led-1", MemoryOutcome::Used)])
            .unwrap();
        let ranks: Vec<(String, usize)> = turn
            .receipt
            .delivered
            .iter()
            .map(|d| (d.key.clone(), d.rank))
            .collect();
        (turn.receipt.delivery_digest.clone(), ranks)
    };
    assert!(!digest.is_empty());

    let brain = Brain::open(tmp.path()).unwrap();
    let ev = evidence_for(&brain, "led-1").expect("evidence must survive reopen");
    assert_eq!(ev.used, 1, "Used outcome must be durable");
    assert_eq!(ev.delivered, 1);
    let expected_rank = ranks.iter().find(|(k, _)| k == "led-1").unwrap().1 as u64;
    assert_eq!(
        ev.best_rank,
        Some(expected_rank),
        "delivered rank must be durable"
    );
}

/// Rule 3 — replaying an outcome commit changes neither counts nor scores.
/// Reinforcement is additive, so a non-idempotent replay would double-count.
#[test]
fn replaying_an_outcome_commit_is_a_no_op() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    let turn = deploy_turn(&brain);

    brain
        .record_turn_outcome(&turn.receipt, &[("led-1", MemoryOutcome::Used)])
        .unwrap();
    let after_first = evidence_for(&brain, "led-1").unwrap();
    let score_after_first = deploy_turn(&brain)
        .hits
        .iter()
        .find(|h| h.key == "led-1")
        .map(|h| h.signal_score)
        .unwrap();

    // Replay the identical commit.
    brain
        .record_turn_outcome(&turn.receipt, &[("led-1", MemoryOutcome::Used)])
        .unwrap();
    let after_replay = evidence_for(&brain, "led-1").unwrap();
    let score_after_replay = deploy_turn(&brain)
        .hits
        .iter()
        .find(|h| h.key == "led-1")
        .map(|h| h.signal_score)
        .unwrap();

    assert_eq!(
        after_first.used, after_replay.used,
        "replay must not increment the used count"
    );
    assert_eq!(
        score_after_first, score_after_replay,
        "replay must not reinforce a second time"
    );
}

/// Rule 4 — `Used` reinforces exactly once; `Wrong`, `Ignored` and
/// `Unreported` never reinforce.
#[test]
fn only_used_reinforces_and_all_outcomes_are_recorded() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    let turn = deploy_turn(&brain);
    assert!(turn.receipt.delivered.len() >= 3);

    brain
        .record_turn_outcome(
            &turn.receipt,
            &[
                ("led-1", MemoryOutcome::Used),
                ("led-2", MemoryOutcome::Wrong),
                // led-3 deliberately left unreported.
            ],
        )
        .unwrap();

    let used = evidence_for(&brain, "led-1").unwrap();
    let wrong = evidence_for(&brain, "led-2").unwrap();
    let unreported = evidence_for(&brain, "led-3").unwrap();

    assert_eq!((used.used, used.wrong, used.unreported), (1, 0, 0));
    assert_eq!((wrong.used, wrong.wrong, wrong.unreported), (0, 1, 0));
    assert_eq!(
        (unreported.used, unreported.wrong, unreported.unreported),
        (0, 0, 1),
        "a member with no reported outcome must persist as 'unreported', not vanish"
    );
}

/// Rule 5 — an outcome naming an undelivered key leaves the ledger and every
/// signal score untouched.
#[test]
fn rejected_outcome_leaves_ledger_and_scores_unchanged() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    brain
        .remember(
            "led-outsider",
            "unrelated plant watering",
            Visibility::Private,
        )
        .unwrap();
    let turn = deploy_turn(&brain);

    let before = brain.memory_outcome_evidence(100).unwrap();
    let err = brain
        .record_turn_outcome(&turn.receipt, &[("led-outsider", MemoryOutcome::Used)])
        .unwrap_err();
    assert!(err.to_string().contains("did not deliver"));

    let after = brain.memory_outcome_evidence(100).unwrap();
    assert_eq!(before, after, "a rejected commit must change nothing");
}

/// Rule 6 — `delivered_never_used` answers the question the flat retrieval
/// event log structurally cannot.
#[test]
fn delivered_never_used_is_answerable() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);

    for _ in 0..3 {
        let turn = deploy_turn(&brain);
        brain
            .record_turn_outcome(
                &turn.receipt,
                &[
                    ("led-1", MemoryOutcome::Used),
                    ("led-2", MemoryOutcome::Ignored),
                    ("led-3", MemoryOutcome::Ignored),
                ],
            )
            .unwrap();
    }

    let used = evidence_for(&brain, "led-1").unwrap();
    let never = evidence_for(&brain, "led-2").unwrap();

    assert!(!used.delivered_never_used(3), "led-1 was used every time");
    assert!(
        never.delivered_never_used(3),
        "led-2 was delivered {} times and used {} — must be flagged",
        never.delivered,
        never.used
    );
    assert_eq!(never.ignored, 3);
}

/// The ledger holds memory ids AND keys, so `forget` must erase its rows —
/// otherwise a forgotten memory leaves residue and the deletion guarantee is
/// broken at a substrate the D1 sweep would newly find.
#[test]
fn forget_erases_ledger_rows() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    let turn = deploy_turn(&brain);
    brain
        .record_turn_outcome(&turn.receipt, &[("led-1", MemoryOutcome::Used)])
        .unwrap();
    assert!(evidence_for(&brain, "led-1").is_some());

    brain.forget("led-1").unwrap();

    assert!(
        evidence_for(&brain, "led-1").is_none(),
        "forget must cascade to the turn ledger"
    );
}

/// The event log is not homogeneous: `cascade` rows carry the full returned
/// set (exposure) while `turn:*` rows carry only the used subset. Rebuilding
/// the co-retrieval index over the union blends them, and exposure rows are
/// far denser — so an outcome-credited evaluation over everything would be
/// dominated by the very signal it is trying to replace.
///
/// This pins that the method filter actually separates them.
#[test]
fn co_retrieval_rebuild_can_exclude_exposure_events() {
    use spectral_graph::cascade_layers::CascadePipelineConfig;
    use spectral_graph::RecognitionContext;

    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);

    // Legacy exposure path: writes a `cascade` event carrying ALL hits.
    brain
        .recall_cascade_scoped(
            "staging deploy rollback",
            &RecognitionContext::empty(),
            &CascadePipelineConfig::default(),
            Visibility::Private,
        )
        .unwrap();

    // Turn path: writes a `turn:v1` event carrying only the USED subset.
    let turn = deploy_turn(&brain);
    brain
        .record_turn_outcome(&turn.receipt, &[("led-1", MemoryOutcome::Used)])
        .unwrap();

    let all = brain.rebuild_co_retrieval_index().unwrap();
    let turn_only = brain
        .rebuild_co_retrieval_index_for_methods(&[
            spectral_ingest::TURN_EVENT_METHOD_PREFIX.to_string()
        ])
        .unwrap();

    assert!(
        turn_only < all,
        "turn-only rebuild must be sparser than the blended one \
         (turn_only={turn_only}, all={all}); if equal, the filter is not applied \
         and any outcome-credited evaluation would be diluted by exposure rows"
    );

    // An empty prefix list must reproduce the unfiltered behaviour exactly, so
    // existing callers are unaffected.
    let empty_filter = brain.rebuild_co_retrieval_index_for_methods(&[]).unwrap();
    assert_eq!(
        empty_filter, all,
        "an empty prefix list must mean 'every method'"
    );
}

/// Void verb (dispatch 2026-08-06n): an aborted turn is retracted from
/// evidence without fabricating outcomes, and the adjudicated/retracted
/// states are mutually exclusive and final.
#[test]
fn voided_turn_is_excluded_from_evidence_and_states_are_final() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);

    // Turn 1 completes normally; turn 2 aborts and is voided.
    let done = deploy_turn(&brain);
    let key = done.receipt.delivered[0].key.clone();
    brain
        .record_turn_outcome(&done.receipt, &[(key.as_str(), MemoryOutcome::Used)])
        .unwrap();
    let aborted = deploy_turn(&brain);
    assert!(
        brain.void_turn(&aborted.receipt).unwrap(),
        "first void applies"
    );
    assert!(
        !brain.void_turn(&aborted.receipt).unwrap(),
        "re-void is a no-op"
    );

    // Evidence counts only the completed turn: delivered 1, not 2.
    let ev = evidence_for(&brain, &key).expect("evidence for completed turn");
    assert_eq!(
        (ev.delivered, ev.used, ev.unreported),
        (1, 1, 0),
        "voided turn must not appear as exposure or non-use"
    );

    // Finality both ways.
    let err = brain
        .record_turn_outcome(&aborted.receipt, &[(key.as_str(), MemoryOutcome::Used)])
        .unwrap_err();
    assert!(
        err.to_string().contains("voided"),
        "commit-after-void must refuse: {err}"
    );
    let err = brain.void_turn(&done.receipt).unwrap_err();
    assert!(
        err.to_string().contains("committed"),
        "void-after-commit must refuse: {err}"
    );
}

/// Void under deferred delivery: voiding immediately after a deferred turn
/// must await the in-flight delivery write (else it errors on an unknown
/// turn) — the same race class the commit path closes.
#[test]
fn void_awaits_its_own_deferred_delivery() {
    let tmp = TempDir::new().unwrap();
    let mut brain = Brain::open(tmp.path()).unwrap();
    brain.set_async_turn_delivery(true);
    brain
        .remember(
            "v-1",
            "the staging deploy runbook lists the rollback steps",
            Visibility::Private,
        )
        .unwrap();

    let r = brain
        .turn(&TurnRequest::query(
            "staging deploy rollback",
            Visibility::Private,
        ))
        .unwrap();
    // Void IMMEDIATELY — maximum race pressure against the spawned write.
    assert!(brain.void_turn(&r.receipt).unwrap());

    let reopened = Brain::open(tmp.path()).unwrap();
    let ev = reopened.memory_outcome_evidence(100).unwrap();
    assert!(
        ev.iter().all(|e| e.memory_key != "v-1" || e.delivered == 0),
        "voided deferred turn leaked into evidence after reopen"
    );
}

/// `void_turn_deferred` is the Drop-guard-safe form (dispatch 2026-08-07y):
/// enqueue never blocks or fails, the drain does the work, and the result is
/// identical to a synchronous void. Idempotent across duplicate enqueues.
#[test]
fn deferred_void_enqueues_and_drains_to_the_same_state() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);

    let aborted = deploy_turn(&brain);
    let key = aborted.receipt.delivered[0].key.clone();

    // Enqueue twice — a queue plus a crash makes duplicates likely.
    brain.void_turn_deferred(&aborted.receipt);
    brain.void_turn_deferred(&aborted.receipt);

    // Nothing adjudicated yet: the turn is still plain unreported exposure.
    let before = evidence_for(&brain, &key).expect("delivered");
    assert_eq!((before.delivered, before.unreported), (1, 1));

    let (voided, errs) = brain.drain_pending_voids();
    assert_eq!(voided, 1, "one newly voided despite two enqueues");
    assert!(errs.is_empty(), "unexpected drain errors: {errs:?}");

    // Now excluded from evidence exactly as a synchronous void would be.
    assert!(
        evidence_for(&brain, &key).is_none_or(|e| e.delivered == 0),
        "voided turn still counted as exposure"
    );

    // Draining again is a no-op.
    assert_eq!(brain.drain_pending_voids().0, 0);
}

#[test]
fn used_events_are_derived_from_the_ledger_once_in_delivery_order() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    let mut turn = deploy_turn(&brain);
    let a = &turn.hits[0];
    let b = &turn.hits[1];
    let feedback = [
        (b.key.as_str(), MemoryOutcome::Used),
        (a.key.as_str(), MemoryOutcome::Used),
    ];
    let expected_query = turn.receipt.query_hash.clone().unwrap();
    // A receipt is public mutable data. Its copy of the delivery isn't authoritative.
    turn.receipt.delivered[0].id = "bogus".into();
    turn.receipt.query_hash = None;
    for _ in 0..2 {
        brain.record_turn_outcome(&turn.receipt, &feedback).unwrap();
    }
    assert!(brain
        .record_turn_outcome(&turn.receipt, &[(a.key.as_str(), MemoryOutcome::Ignored)])
        .is_err());
    let conn = rusqlite::Connection::open(tmp.path().join("memory.db")).unwrap();
    let (query, ids): (String, String) = conn
        .query_row(
            "SELECT query_hash, memory_ids_json FROM retrieval_events WHERE method = 'turn:v1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(query, expected_query);
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&ids).unwrap(),
        [&a.id, &b.id].map(String::as_str)
    );
    let empty = deploy_turn(&brain);
    for _ in 0..2 {
        brain.record_turn_outcome(&empty.receipt, &[]).unwrap();
    }
    assert_eq!(
        brain.count_retrieval_events_by_method("turn:v1").unwrap(),
        2
    );
}

#[test]
fn invalid_or_failed_feedback_leaves_no_partial_learning() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    let turn = deploy_turn(&brain);
    let score = || {
        brain
            .get_memory(&turn.hits[0].id)
            .unwrap()
            .unwrap()
            .signal_score
    };
    let before = score();
    let used = (turn.hits[0].key.as_str(), MemoryOutcome::Used);
    assert!(brain
        .record_turn_outcome(&turn.receipt, &[used, used])
        .is_err());
    let mut unknown = turn.receipt.clone();
    unknown.id = "unknown".into();
    assert!(brain.record_turn_outcome(&unknown, &[used]).is_err());
    let conn = rusqlite::Connection::open(tmp.path().join("memory.db")).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_event BEFORE INSERT ON retrieval_events
        BEGIN SELECT RAISE(ABORT, 'event failed'); END;",
    )
    .unwrap();
    assert!(brain.record_turn_outcome(&turn.receipt, &[used]).is_err());
    assert_eq!(score(), before);
    assert_eq!(evidence_for(&brain, used.0).unwrap().unreported, 1);
    assert_eq!(brain.count_retrieval_events().unwrap(), 0);
    conn.execute_batch("DROP TRIGGER fail_event").unwrap();
    brain.record_turn_outcome(&turn.receipt, &[used]).unwrap();
    assert!(score() > before);
    assert_eq!(brain.count_retrieval_events().unwrap(), 1);
}

#[test]
fn delayed_feedback_cannot_reward_an_edited_version() {
    let tmp = TempDir::new().unwrap();
    let brain = seeded_brain(&tmp);
    let turn = deploy_turn(&brain);
    let (first, second) = (&turn.hits[0], &turn.hits[1]);
    brain
        .remember(&second.key, "Revised after delivery", Visibility::Private)
        .unwrap();
    let scores = || [first, second].map(|h| brain.get_memory(&h.id).unwrap().unwrap().signal_score);
    let before = scores();
    let used = [
        (first.key.as_str(), MemoryOutcome::Used),
        (second.key.as_str(), MemoryOutcome::Used),
    ];
    assert!(brain.record_turn_outcome(&turn.receipt, &used).is_err());
    assert_eq!(scores(), before);
    assert_eq!(brain.count_retrieval_events().unwrap(), 0);
    for hit in [first, second] {
        assert_eq!(evidence_for(&brain, &hit.key).unwrap().unreported, 1);
    }
    brain
        .record_turn_outcome(&turn.receipt, &used[..1])
        .unwrap();
    assert!(scores()[0] > before[0]);
    assert_eq!(scores()[1], before[1]);
}

#[test]
fn only_repeated_visible_versioned_use_connects_two_memories() {
    use Visibility::{Private, Public};
    let tmp = TempDir::new().unwrap();
    let brain = Brain::open(tmp.path()).unwrap();
    let anchor = "Robin takes the ferry on Thursday mornings before work";
    let companion = "The veterinarian opens early for Juniper's annual checkup";
    for (key, text) in [
        ("ferry", anchor),
        ("clinic", companion),
        ("extra", "The early ferry serves breakfast on board"),
    ] {
        brain.remember(key, text, Public).unwrap();
    }
    let pair = |scope| {
        let turn = brain
            .turn(&TurnRequest::query("ferry veterinarian early", scope))
            .unwrap();
        assert!(turn.receipt.delivered_key("ferry"));
        assert!(turn.receipt.delivered_key("clinic"));
        let outcomes = [
            ("ferry", MemoryOutcome::Used),
            ("clinic", MemoryOutcome::Used),
            ("extra", MemoryOutcome::Ignored),
        ];
        brain.record_turn_outcome(&turn.receipt, &outcomes).unwrap();
        brain.record_turn_outcome(&turn.receipt, &outcomes).unwrap();
    };
    let links = |scope| brain.encounter(anchor, scope, 3).unwrap().used_together;
    pair(Private);
    assert!(links(Private).is_empty(), "retry must not count twice");
    pair(Private);
    assert_eq!(links(Private)[0].turns, 2);
    assert!(
        links(Public).is_empty(),
        "the association itself was private"
    );
    pair(Public);
    pair(Public);
    let public = links(Public);
    assert_eq!(public.len(), 1);
    assert_eq!(public[0].memory.content, companion);
    assert_eq!(public[0].turns, 2);
    let turn = brain
        .turn(&TurnRequest::query("ferry", Public).with_observations(&[anchor]))
        .unwrap();
    assert_eq!(turn.used_together, public);
    assert!(!turn.receipt.delivered_key("clinic"));
    brain
        .remember("clinic", "Different text under the same key", Public)
        .unwrap();
    assert!(links(Private).is_empty());
}

#[test]
fn shared_neighbors_survive_popular_distractions_and_require_visible_current_support() {
    use spectral::{RecognitionContext, Verdict};
    use Visibility::{Private, Public};
    let tmp = TempDir::new().unwrap();
    let brain = Brain::open(tmp.path()).unwrap();
    let ferry = "Robin takes the early ferry from Dartmouth on Thursday mornings";
    let vet = "Juniper has an annual veterinary appointment with Doctor Chen";
    let bridge = "The blue carrier is kept underneath the basement stairs";
    let kiosk = "The waterfront kiosk is open until noon";
    for (key, text) in [
        ("ferry", ferry),
        ("vet", vet),
        ("carrier", bridge),
        ("a", kiosk),
        ("b", "Find the passenger terminal near the library"),
        ("c", "Cyclists can store luggage in the lockers"),
    ] {
        brain.remember(key, text, Public).unwrap();
    }
    let commit = |scope, session: &str, used: &[&str]| {
        let turn = brain
            .turn(
                &TurnRequest::query(
                    "ferry veterinary carrier waterfront passenger cyclists",
                    scope,
                )
                .with_context(RecognitionContext::empty().with_session(session)),
            )
            .unwrap();
        let outcomes: Vec<_> = used
            .iter()
            .map(|&key| {
                assert!(turn.receipt.delivered_key(key), "missing {key}");
                (key, MemoryOutcome::Used)
            })
            .collect();
        brain.record_turn_outcome(&turn.receipt, &outcomes).unwrap();
        brain.record_turn_outcome(&turn.receipt, &outcomes).unwrap();
    };
    let ctx = RecognitionContext::empty();
    let lookup = |scope, context: &RecognitionContext| {
        brain
            .recognize_situation(&[vet, ferry], scope, context, 3)
            .unwrap()
    };
    for _ in 0..3 {
        commit(Public, "commute", &["ferry", "a", "b", "c"]);
    }
    for _ in 0..2 {
        commit(Public, "preparation", &["ferry", "carrier"]);
        commit(Private, "medical", &["vet", "carrier"]);
    }
    assert!(lookup(Public, &RecognitionContext::empty())
        .connections
        .is_empty());
    let private = lookup(Private, &RecognitionContext::empty());
    assert_eq!(
        private.connections.len(),
        1,
        "{:?}",
        private
            .recognition
            .iter()
            .map(|r| &r.verdict)
            .collect::<Vec<_>>()
    );
    commit(Public, "checkup", &["vet", "carrier"]);
    assert!(
        lookup(Public, &RecognitionContext::empty())
            .connections
            .is_empty(),
        "retries are not independent"
    );
    commit(Public, "checkup", &["vet", "carrier"]);
    assert!(
        lookup(Public, &ctx).connections.is_empty(),
        "cutoff before the commits"
    );
    assert!(
        lookup(Public, &RecognitionContext::empty().with_session("checkup"))
            .connections
            .is_empty()
    );
    let in_commute = lookup(Public, &RecognitionContext::empty().with_session("commute"));
    assert_eq!(in_commute.used_together.len(), 1);
    assert_eq!(in_commute.used_together[0].memory.key, "carrier");
    let report = lookup(Public, &RecognitionContext::empty());
    assert!(report.sequence.is_none() && report.completion.is_none());
    assert_eq!(report.used_together.len(), 3);
    assert!(!report
        .used_together
        .iter()
        .any(|m| m.memory.key == "carrier"));
    assert_eq!(report.connections.len(), 1);
    let link = &report.connections[0];
    assert_eq!(link.memory.content, bridge);
    assert_eq!(link.via.len(), 2);
    for (i, route) in link.via.iter().enumerate() {
        assert_eq!(route.observation, i);
        assert_eq!(route.turns, 2);
        assert_eq!(
            report.recognition[i].verdict,
            Verdict::Recognized {
                memory_id: route.anchor_id.clone()
            }
        );
    }
    // A fingerprint can identify a changed surface form. The connection
    // cannot retroactively become a delivery or reinforce itself.
    let variant = format!("{ferry}!");
    let turn = brain
        .turn(&TurnRequest::query("Dartmouth", Public).with_observations(&[vet, &variant]))
        .unwrap();
    assert_eq!(turn.connections, report.connections);
    assert!(!turn.receipt.delivered_key("carrier"));
    let ctx = RecognitionContext::empty();
    for obs in [
        &[vet, vet][..],
        &[ferry, ferry],
        &[vet, "unfamiliar stimulus"],
        &[],
    ] {
        let r = brain.recognize_situation(obs, Public, &ctx, 3).unwrap();
        assert!(r.connections.is_empty());
    }
    assert!(brain
        .recognize_situation(&[vet, ferry], Public, &ctx, 0)
        .unwrap()
        .connections
        .is_empty());
    // b and c now have three routes, the carrier has two. An additional
    // use of b improves its weakest route from two to three. None of the
    // three observed records can reappear as a shared neighbor.
    for _ in 0..2 {
        commit(Public, "weekend", &["vet", "b", "c"]);
    }
    commit(Public, "weekend", &["vet", "b"]);
    let ranked = brain
        .recognize_situation(
            &[vet, ferry, kiosk],
            Public,
            &RecognitionContext::empty(),
            3,
        )
        .unwrap();
    assert_eq!(
        ranked
            .connections
            .iter()
            .map(|c| (c.memory.key.as_str(), c.via.len()))
            .collect::<Vec<_>>(),
        [("b", 3), ("c", 3), ("carrier", 2)]
    );
    brain
        .remember("vet", "Appointment rescheduled to October", Public)
        .unwrap();
    assert!(lookup(Private, &RecognitionContext::empty())
        .connections
        .is_empty());
    brain.forget("carrier").unwrap();
    assert!(lookup(Public, &RecognitionContext::empty())
        .connections
        .is_empty());
}
