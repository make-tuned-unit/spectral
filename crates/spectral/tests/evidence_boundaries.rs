//! A turn must use only earlier evidence, and every use needs a unique source.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, HarmonyConfig, MatchBasis,
    MemoryOutcome::{Used, Wrong},
    RecognitionContext, RememberOpts, ReviewJudgment, TurnPolicyVersion, TurnRequest,
    Visibility::Public,
};

const Q: &str = "cobalt spindle";
const X: &str = "Cobalt spindle guide";
const STEPS: &[&str] = &["open ledger", "write staging file", "row 218 paused"];

fn instant(day: i64) -> DateTime<Utc> {
    "2025-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap() + Duration::days(day)
}

fn put(
    brain: &Brain,
    key: &str,
    text: &str,
    episode: &str,
    day: i64,
    session: Option<&str>,
) -> anyhow::Result<()> {
    brain.remember_with(
        key,
        text,
        RememberOpts {
            visibility: Public,
            created_at: Some(instant(day)),
            episode_id: Some(episode.to_owned()),
            session_id: session.map(str::to_owned),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn request(session: &str) -> TurnRequest<'static> {
    TurnRequest::query(Q, Public)
        .with_observations(STEPS)
        .with_context(RecognitionContext::empty().with_session(session))
}

fn config() -> HarmonyConfig {
    HarmonyConfig {
        enable_ledger_veto: true,
        ..HarmonyConfig::lexical_only()
    }
}

#[test]
fn linked_notes_leave_search_statistics_dialogue_and_reports_together() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "guide", X, "run", 0, None)?;
    put(&b, "manual", "Cobalt spindle manual", "run", 1, None)?;
    put(&b, "episode", X, "live", 2, None)?;
    put(
        &b,
        "beyond",
        "context on the other side of the gap",
        "run",
        -1,
        None,
    )?;
    let old = b.turn_in_situation(&request("past"))?;
    b.record_turn_outcome(&old.receipt, &[("guide", Used)])?;
    let r = request("live");
    let docs = b.document_index(Public)?;
    let conv = b.conversation_index(Public, &r.context)?;
    // No content has changed. A previously valid index must still lose the
    // new session member, including its term and episode statistics.
    put(&b, "guide", X, "run", 0, Some("live"))?;
    let turns = [
        b.prepare_turn(&r).with_reviews(&[], 10).deliver()?,
        b.prepare_turn(&r)
            .with_reviewed_index(&docs, &[], 10)
            .deliver()?,
        b.prepare_turn(&r)
            .with_routed_documents(&docs, 10)
            .deliver()?,
        b.prepare_turn(&r)
            .with_conversations(&conv, 10, 1000)
            .deliver()?,
        b.prepare_turn(&r)
            .with_harmony(&conv, config(), 10, 1000)
            .deliver()?,
        b.prepare_turn(&r)
            .with_harmony_kept(config(), 10, 1000)
            .deliver()?,
        b.prepare_turn(&r)
            .with_dialogue(5, 1000)
            .with_history()
            .with_ledger_outcomes()
            .deliver()?,
    ];
    assert_eq!(turns[0].ranks, turns[1].ranks);
    assert_eq!(turns[4].harmony, turns[5].harmony);
    for t in &turns {
        assert!(t.turn.receipt.delivered_key("manual"));
        for key in ["guide", "episode"] {
            assert!(!t.turn.receipt.delivered_key(key));
            assert!(t.ranks.iter().all(|rank| rank.key != key));
        }
        assert!(t.prior_outcomes.is_empty());
        assert!(t.similar_outcomes.is_empty());
        assert!(t.dialogue.iter().all(|d| d.memory.key == "manual"));
    }
    assert!(b
        .ledger_outcomes_for_keys(&["guide"], Public, &r.context)?
        .is_empty());
    let mut r = r;
    r.policy = TurnPolicyVersion::ConversationsV2;
    assert!(!b.turn(&r)?.receipt.delivered_key("guide"));
    r.context = RecognitionContext::empty().with_session("different");
    assert!(b.turn(&r)?.receipt.delivered_key("guide"));
    assert_eq!(
        b.ledger_outcomes_for_keys(&["guide"], Public, &r.context)?["guide"].used_sessions,
        1
    );
    Ok(())
}

#[test]
fn a_note_at_the_cutoff_is_not_prior_evidence() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "guide", X, "run", 1, None)?;
    let docs = b.document_index(Public)?;
    for tick in [-1, 0, 1] {
        let ctx = RecognitionContext::empty().with_now(instant(1) + Duration::nanoseconds(tick));
        let idx = b.conversation_index(Public, &ctx)?;
        let r = TurnRequest::query(Q, Public).with_context(ctx);
        for t in [
            b.prepare_turn(&r)
                .with_reviewed_index(&docs, &[], 10)
                .deliver()?,
            b.prepare_turn(&r)
                .with_conversations(&idx, 10, 1000)
                .deliver()?,
            b.prepare_turn(&r)
                .with_harmony_kept(config(), 10, 1000)
                .deliver()?,
        ] {
            assert_eq!(t.turn.receipt.delivered_key("guide"), tick > 0);
        }
    }
    Ok(())
}

#[test]
fn a_dispute_changes_selection_before_the_last_slot_or_byte_is_spent() -> anyhow::Result<()> {
    for order in [["a", "b"], ["b", "a"]] {
        let dir = tempfile::tempdir()?;
        let b = Brain::open(dir.path())?;
        for k in order {
            put(&b, k, X, k, 0, None)?;
        }
        let old = b.turn(&request("past"))?;
        b.record_turn_outcome(&old.receipt, &[("a", Wrong)])?;
        for (count, bytes) in [(1, 1000), (2, X.len() + 1), (2, 1000)] {
            let t = b
                .prepare_turn(&request("now"))
                .with_harmony_kept(config(), count, bytes)
                .with_ledger_outcomes()
                .deliver()?;
            assert_eq!(t.turn.hits[0].key, "b");
            assert_eq!(t.harmony[0].key, "b");
            let both = count == 2 && bytes == 1000;
            assert_eq!(t.turn.receipt.delivered_key("a"), both);
            assert_eq!(
                t.outcome_adjustments
                    .iter()
                    .any(|a| a.key == "a" && a.flagged_dispute),
                both
            );
        }
    }
    Ok(())
}

#[test]
fn disputed_donors_cannot_fund_a_neighbor_but_own_matches_survive() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "a", X, "run", 0, None)?;
    put(&b, "b", "Zzz", "run", 1, None)?;
    let t = b.turn(&request("past"))?;
    let ask = || {
        b.prepare_turn(&request("live"))
            .with_harmony_kept(config(), 1, 8)
            .with_ledger_outcomes()
            .deliver()
    };
    assert!(ask()?.turn.receipt.delivered_key("b"));
    b.record_turn_outcome(&t.receipt, &[("a", Wrong)])?;
    assert!(ask()?.turn.hits.is_empty());
    put(&b, "b", "cobalt", "run", 2, None)?;
    assert!(ask()?.turn.receipt.delivered_key("b"));
    Ok(())
}

#[test]
fn one_report_gets_one_weight_even_when_the_observations_also_match() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "guide", X, "run", 0, None)?;
    let old = b.turn_in_situation(&request("past"))?;
    b.record_turn_outcome(&old.receipt, &[("guide", Used)])?;
    let r = request("now");
    let plan = || {
        b.prepare_turn(&r)
            .with_reviews(&[], 1)
            .with_ledger_outcomes()
    };
    let plain = plan().deliver()?;
    let exact = plan().with_history().deliver()?;
    let weight = plain.outcome_adjustments[0].multiplier;
    assert!(weight > 1.0);
    assert_eq!(exact.prior_outcomes[0].used_sessions, 1);
    assert_eq!(weight, exact.outcome_adjustments[0].multiplier);
    let other = ["open ledger", "write staging file", "row 537 paused"];
    let ask = || {
        // Each decision has its own cutoff, after the preceding report.
        let near = request("now").with_observations(&other);
        b.prepare_turn(&near)
            .with_situated_harmony(None, config(), 1, 1000)
            .with_ledger_outcomes()
            .deliver()
    };
    let first = ask()?;
    assert_eq!(first.similar_outcomes[0].used_sessions, 1);
    assert!(first.harmony[0].situation.is_none());
    assert_eq!(first.outcome_adjustments[0].multiplier, weight);
    let old = b.turn_in_situation(&request("independent"))?;
    b.record_turn_outcome(&old.receipt, &[("guide", Used)])?;
    let second = ask()?;
    assert_eq!(second.similar_outcomes[0].used_sessions, 2);
    assert_eq!(
        second.harmony[0].situation.as_ref().unwrap().used_sessions,
        2
    );
    assert_eq!(second.outcome_adjustments[0].multiplier, 1.0);
    Ok(())
}

#[test]
fn restoring_the_bytes_never_revives_a_receipt_review() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "guide", X, "run", 0, None)?;
    let old = b.turn(&request("past"))?;
    let reviews = [b.review_turn(
        &old.receipt,
        Q,
        Public,
        &[("guide", ReviewJudgment::Relevant)],
    )?];
    let direct = b.document_index(Public)?;
    let support = |b: &Brain| -> anyhow::Result<usize> {
        let t = b
            .prepare_turn(&request("now"))
            .with_reviewed_index(&direct, &reviews, 2)
            .deliver()?;
        Ok(t.ranks[0].support.len())
    };
    assert_eq!(support(&b)?, 1);
    put(&b, "guide", "Cobalt spindle replacement", "run", 1, None)?;
    put(&b, "guide", X, "run", 2, None)?;
    assert_eq!(support(&b)?, 0);
    drop(b);
    assert_eq!(support(&Brain::open(dir.path())?)?, 0);
    Ok(())
}

#[test]
fn exact_occurrences_remain_evidence_when_fingerprints_have_no_features() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "a", "!!!", "a", 0, None)?;
    put(&b, "b", "!!!", "b", 1, None)?;
    let repeated = b.encounter("!!!", Public, 3)?;
    assert!(matches!(
        repeated.history.unwrap().basis,
        MatchBasis::Exact { occurrences: 2 }
    ));
    assert!(repeated.recognition.unwrap().insufficient_features);
    assert!(
        !b.recognize_scoped("pump oil pressure above limit", Public)?
            .insufficient_features
    );
    Ok(())
}

#[test]
fn consolidation_retires_an_indexed_hit_and_its_reports() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    put(&b, "guide", X, "run", 0, None)?;
    put(&b, "manual", "Cobalt spindle manual", "run", 1, None)?;
    put(&b, "summary", "An unrelated entry", "summary", 2, None)?;
    let old = b.turn_in_situation(&request("past"))?;
    b.record_turn_outcome(&old.receipt, &[("guide", Used)])?;
    let r = request("live");
    let docs = b.document_index(Public)?;
    let idx = b.conversation_index(Public, &r.context)?;
    b.consolidate_into(&["guide".to_owned()], "summary", &Default::default())?;
    for t in [
        b.prepare_turn(&r)
            .with_reviewed_index(&docs, &[], 5)
            .deliver()?,
        b.prepare_turn(&r)
            .with_harmony(&idx, config(), 5, 1000)
            .deliver()?,
        b.prepare_turn(&r)
            .with_conversations(&idx, 5, 1000)
            .with_history()
            .with_dialogue(4, 1000)
            .with_ledger_outcomes()
            .deliver()?,
    ] {
        assert!(t.turn.receipt.delivered_key("manual"));
        assert!(!t.turn.receipt.delivered_key("guide"));
        assert!(t.prior_outcomes.is_empty());
        assert!(t.dialogue.iter().all(|d| d.memory.key != "guide"));
    }
    assert!(b
        .ledger_outcomes_for_keys(&["guide"], Public, &r.context)?
        .is_empty());
    Ok(())
}
