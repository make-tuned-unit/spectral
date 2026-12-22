//! Context must change the evidence without changing what was delivered.
use chrono::Utc;
use rusqlite::Connection;
use spectral::{
    Brain,
    MemoryOutcome::{self, Ignored, Used, Wrong},
    RecognitionContext, SituationOutcome,
    SituationVerdict::{Contested, IgnoredOnly, Rejected, RepeatedUse, SingleUse},
    TurnRequest,
    Visibility::{self, Private, Public},
};
use tempfile::TempDir;

const A: &[&str] = &["open ledger", "staging export", "same warning"];
const B: &[&str] = &["open archive", "remote export", "same warning"];
const TEXT: &str = "The cobalt export runbook describes the staging recovery checklist";

fn session(id: &str) -> RecognitionContext {
    RecognitionContext::empty().with_session(id)
}

fn brain_at(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = Brain::open(dir.path())?;
    brain.remember("manual", TEXT, Public)?;
    Ok(brain)
}

fn report(
    brain: &Brain,
    id: &str,
    steps: &[&str],
    scope: Visibility,
    result: MemoryOutcome,
) -> anyhow::Result<String> {
    let turn = brain.turn_in_situation(
        &TurnRequest::query("cobalt export runbook", scope)
            .with_context(session(id))
            .with_observations(steps),
    )?;
    assert!(turn.receipt.delivered_key("manual"));
    for _ in 0..2 {
        brain.record_turn_outcome(&turn.receipt, &[("manual", result)])?;
    }
    Ok(turn.receipt.id)
}

fn evidence(brain: &Brain, steps: &[&str]) -> Vec<SituationOutcome> {
    brain
        .situation_outcomes(steps, Public, &session("current"))
        .unwrap()
}

#[test]
fn all_feedback_paths_exclude_the_same_opaque_session_and_deduplicate_large_pools(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    let steps = ["open ledger", "processing row 218"];
    let other = ["open ledger", "processing row 507"];
    report(&brain, " current ", &steps, Public, Wrong)?;
    report(&brain, "current", &steps, Public, Used)?;
    report(&brain, "outside", &other, Public, Ignored)?;
    let ctx = session(" current ");
    let mut keys: Vec<String> = (0..375).map(|n| format!("missing {n}")).collect();
    keys[0] = "manual".into();
    keys[230] = "manual".into();
    keys.push(String::new());
    let refs: Vec<_> = keys.iter().map(String::as_str).collect();
    let totals = brain.ledger_outcomes_for_keys(&refs, Public, &ctx)?;
    assert_eq!(totals.len(), 1);
    let counts = totals["manual"];
    assert_eq!(counts.wrong_sessions, 0);
    assert_eq!(counts.used_sessions, 1);
    assert_eq!(counts.ignored_sessions, 1);
    let request = TurnRequest::query("cobalt", Public)
        .with_observations(&steps)
        .with_context(ctx.clone());
    let combined = brain.prepare_turn(&request).with_history().deliver()?;
    let exact = brain.situation_outcomes(&steps, Public, &ctx)?;
    let related = brain.situation_outcomes_by_template(&steps, Public, &ctx, true)?;
    assert_eq!(combined.prior_outcomes, exact);
    assert_eq!(combined.similar_outcomes, related);
    assert_eq!(exact[0].verdict(), SingleUse);
    assert_eq!(related[0].verdict(), IgnoredOnly);
    Ok(())
}

#[test]
fn same_warning_different_experience_survives_restart() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    {
        let brain = brain_at(&dir)?;
        report(&brain, "one", A, Public, Used)?;
        report(&brain, "one", A, Public, Used)?;
        assert_eq!(evidence(&brain, A)[0].verdict(), SingleUse);
        report(&brain, "two", A, Public, Used)?;
        report(&brain, "three", B, Public, Wrong)?;
    }
    let brain = Brain::open(dir.path())?;
    let before = brain.memory_outcome_evidence(100)?;
    let a = evidence(&brain, A);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].verdict(), RepeatedUse);
    assert_eq!(a[0].memory.content, TEXT);
    assert_eq!(a[0].used_sessions, 2);
    assert_eq!(evidence(&brain, B)[0].verdict(), Rejected);
    assert!(evidence(&brain, &[A[1], A[0], A[2]]).is_empty());
    assert!(evidence(&brain, &A[1..]).is_empty());
    assert_eq!(brain.memory_outcome_evidence(100)?, before);
    assert_eq!(
        brain.situation_outcomes(A, Public, &session("one"))?[0].verdict(),
        SingleUse
    );
    Ok(())
}

#[test]
fn a_rejection_cannot_be_outvoted_and_a_mixed_session_counts_once() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    for (id, action) in [
        ("s1", Used),
        ("s1", Wrong),
        ("s1", Ignored),
        ("s2", Used),
        ("s3", Used),
        ("s4", Wrong),
        ("s5", Ignored),
    ] {
        report(&brain, id, A, Public, action)?;
    }
    let state = &evidence(&brain, A)[0];
    assert_eq!(state.verdict(), Contested);
    assert_eq!(
        (
            state.used_sessions,
            state.wrong_sessions,
            state.mixed_sessions,
            state.ignored_sessions
        ),
        (2, 1, 1, 1)
    );
    report(&brain, "s6", B, Public, Ignored)?;
    assert_eq!(evidence(&brain, B)[0].verdict(), IgnoredOnly);
    Ok(())
}

#[test]
fn receipts_witness_distinct_sessions_and_both_sides_of_a_dispute() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    let record = |id: &str, result| report(&brain, id, A, Public, result);
    let first = record("first", Used)?;
    let retry_session = record("first", Used)?;
    let first_witness = first.min(retry_session);
    assert_eq!(
        evidence(&brain, A)[0].witnesses.used,
        std::slice::from_ref(&first_witness)
    );
    let mut uses = [
        first_witness,
        record("second", Used)?,
        record("third", Used)?,
    ];
    uses.sort();
    let wrong = record("rejected", Wrong)?;
    let ignored = record("unused", Ignored)?;
    let disputes = [
        (record("a", Used)?, record("a", Wrong)?),
        (record("b", Used)?, record("b", Wrong)?),
    ];
    record("a", Ignored)?;
    record("third", Ignored)?;

    let rows = evidence(&brain, A);
    let row = &rows[0];
    assert_eq!(row.used_sessions, 3);
    assert_eq!(row.mixed_sessions, 2);
    assert_eq!(row.ignored_sessions, 1);
    assert_eq!(row.witnesses.used, [uses[0].clone(), uses[2].clone()]);
    assert_eq!(row.witnesses.wrong, Some(wrong));
    assert_eq!(row.witnesses.ignored, Some(ignored));
    assert!(disputes.contains(row.witnesses.mixed.as_ref().unwrap()));
    drop(brain);
    assert_eq!(evidence(&Brain::open(dir.path())?, A), rows);
    Ok(())
}

#[test]
fn privacy_clock_and_current_session_filter_before_counting() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    let old = session("before");
    report(&brain, "one", A, Public, Used)?;
    let visible = evidence(&brain, A);
    report(&brain, "two", A, Private, Wrong)?;
    report(&brain, "current", A, Public, Wrong)?;
    assert_eq!(visible, evidence(&brain, A));
    assert!(brain.situation_outcomes(A, Private, &old)?.is_empty());
    assert_eq!(
        brain.situation_outcomes(A, Private, &session("current"))?[0].verdict(),
        Contested
    );
    let db = Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET visibility='private' WHERE key='manual'",
        [],
    )?;
    assert!(evidence(&brain, A).is_empty());
    db.execute(
        "UPDATE memories SET valid_to='2000-01-01T00:00:00Z' WHERE key='manual'",
        [],
    )?;
    assert!(brain
        .situation_outcomes(A, Private, &session("current"))?
        .is_empty());
    Ok(())
}

#[test]
fn delivery_alone_and_normal_turns_create_no_link_and_late_feedback_is_bound_to_version(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    let req = TurnRequest::query("cobalt export runbook", Public)
        .with_context(session("one"))
        .with_observations(A);
    let ordinary = brain.turn(&req)?;
    brain.record_turn_outcome(&ordinary.receipt, &[("manual", Used)])?;
    let linked = brain.turn_in_situation(&req)?;
    assert!(linked.receipt.delivered_key("manual"));
    assert!(brain.void_turn(&linked.receipt)?);
    let unreported = brain.turn_in_situation(&req)?;
    brain.record_turn_outcome(&unreported.receipt, &[])?;
    let waiting = brain.turn_in_situation(&req)?;
    assert!(evidence(&brain, A).is_empty());
    let before = session("before");
    brain.record_turn_outcome(&waiting.receipt, &[("manual", Used)])?;
    assert!(brain.situation_outcomes(A, Public, &before)?.is_empty());
    assert_eq!(evidence(&brain, A)[0].verdict(), SingleUse);
    brain.remember(
        "manual",
        "Changed cobalt export runbook with different advice",
        Public,
    )?;
    assert!(evidence(&brain, A).is_empty());
    brain.remember("manual", TEXT, Public)?;
    assert!(
        evidence(&brain, A).is_empty(),
        "restoring old bytes cannot restore old credit"
    );
    Ok(())
}

#[test]
fn deferred_delivery_unlink_and_forget_are_durable() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let mut brain = brain_at(&dir)?;
    brain.set_async_turn_delivery(true);
    report(&brain, "one", A, Public, Used)?;
    report(&brain, "two", B, Public, Wrong)?;
    let before = brain.memory_outcome_evidence(100)?;
    assert_eq!(brain.unlink_situation(A)?, 1);
    assert_eq!(brain.unlink_situation(A)?, 0);
    assert!(evidence(&brain, A).is_empty());
    assert_eq!(before, brain.memory_outcome_evidence(100)?);
    assert_eq!(evidence(&brain, B)[0].verdict(), Rejected);
    drop(brain);
    let brain = Brain::open(dir.path())?;
    assert!(evidence(&brain, A).is_empty());
    brain.forget("manual")?;
    assert!(evidence(&brain, B).is_empty());
    assert_eq!(brain.unlink_situation(B)?, 0);
    Ok(())
}

#[test]
fn invalid_windows_fail_before_delivery_and_boundaries_are_unambiguous() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    for steps in [&[][..], &["x"], &["x", "x"], &["x", "  "], &["x"; 17]] {
        let req = TurnRequest::query("cobalt", Public)
            .with_observations(steps)
            .with_context(session("ok"));
        assert!(brain.turn_in_situation(&req).is_err());
    }
    for ctx in [RecognitionContext::empty(), session("  ")] {
        assert!(brain.situation_outcomes(A, Public, &ctx).is_err());
        assert!(brain
            .turn_in_situation(
                &TurnRequest::query("cobalt", Public)
                    .with_observations(A)
                    .with_context(ctx)
            )
            .is_err());
    }
    assert!(brain.memory_outcome_evidence(100)?.is_empty());
    report(&brain, "one", &["ab", "c"], Public, Used)?;
    assert!(evidence(&brain, &["a", "bc"]).is_empty());
    let db = Connection::open(dir.path().join("memory.db"))?;
    let stamp: String = db.query_row(
        "SELECT committed_at FROM turn_events WHERE committed_at IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let at = session("later").with_now(stamp.parse::<chrono::DateTime<Utc>>()?);
    assert!(brain
        .situation_outcomes(&["ab", "c"], Public, &at)?
        .is_empty());
    Ok(())
}

#[test]
fn backdated_restore_does_not_reattach_credit() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    report(&brain, "old", A, Public, Used)?;
    let pending = brain.turn(&TurnRequest::query("cobalt export runbook", Public))?;
    assert!(pending.receipt.delivered_key("manual"));
    assert_eq!(evidence(&brain, A).len(), 1);
    for text in ["A different cobalt recovery checklist", TEXT] {
        brain.remember_with(
            "manual",
            text,
            spectral::RememberOpts {
                visibility: Public,
                created_at: Some("2024-01-02T03:04:05Z".parse()?),
                ..Default::default()
            },
        )?;
    }
    assert!(evidence(&brain, A).is_empty());
    assert_eq!(brain.memory_outcome_evidence(100)?[0].used, 1);
    let current = session("new");
    assert!(brain
        .ledger_outcomes_for_keys(&["manual"], Public, &current)?
        .is_empty());
    assert!(brain
        .record_turn_outcome(&pending.receipt, &[("manual", Used)])
        .is_err());
    let next = report(&brain, "fresh", A, Public, Used)?;
    assert_eq!(evidence(&brain, A)[0].witnesses.used, [next]);
    assert!(brain
        .ledger_outcomes_for_keys(&["manual"], Public, &current)?
        .is_empty());
    assert_eq!(
        brain.ledger_outcomes_for_keys(&["manual"], Public, &session("new"))?["manual"]
            .used_sessions,
        1
    );
    assert_eq!(brain.memory_outcome_evidence(100)?[0].used, 2);
    Ok(())
}

#[test]
fn pre_upgrade_history_is_never_inferred_and_read_only_open_cannot_migrate_it() -> anyhow::Result<()>
{
    use spectral::ingest::sqlite_store::{SqliteStore, SqliteStoreConfig};
    let dir = TempDir::new()?;
    let path = dir.path().join("memory.db");
    {
        let brain = brain_at(&dir)?;
        report(&brain, "pre-upgrade", A, Public, Used)?;
    }
    {
        let db = Connection::open(&path)?;
        db.execute_batch(
            "DROP TRIGGER situation_close;
             DROP TRIGGER situation_content_change;
             DROP INDEX idx_turn_situation;
             ALTER TABLE turn_members DROP COLUMN situation_hash;",
        )?;
    }
    let config = SqliteStoreConfig {
        read_only: true,
        ..Default::default()
    };
    {
        let ro = SqliteStore::open_with_config(&path, &config)?;
        assert!(ro
            .situation_outcomes(A, Public, Utc::now(), Some("here"))?
            .is_empty());
        assert!(Connection::open(&path)?
            .prepare("SELECT situation_hash FROM turn_members")
            .is_err());
    }
    {
        let brain = Brain::open(dir.path())?;
        assert!(evidence(&brain, A).is_empty());
        assert_eq!(brain.memory_outcome_evidence(100)?[0].used, 1);
        report(&brain, "post-upgrade", A, Public, Used)?;
    }
    let ro = SqliteStore::open_with_config(&path, &config)?;
    let rows = ro.situation_outcomes(A, Public, Utc::now(), Some("here"))?;
    assert_eq!(rows[0].used_sessions, 1);
    assert!(ro.unlink_situation(A).is_err());
    Ok(())
}

#[test]
fn voided_and_unreported_links_are_discarded_and_ordinary_delivery_stays_unlinked(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    let req = TurnRequest::query("cobalt", Public)
        .with_context(session("s"))
        .with_observations(A);
    let db = Connection::open(dir.path().join("memory.db"))?;
    let linked = || {
        db.query_row(
            "SELECT COUNT(*) FROM turn_members WHERE situation_hash IS NOT NULL",
            [],
            |row| row.get::<_, usize>(0),
        )
    };
    let old = brain.turn(&req)?;
    brain.record_turn_outcome(&old.receipt, &[("manual", Used)])?;
    assert_eq!(linked()?, 0);
    let first = brain.turn_in_situation(&req)?;
    assert_eq!(linked()?, 1);
    assert!(brain.void_turn(&first.receipt)?);
    assert_eq!(linked()?, 0);
    let second = brain.turn_in_situation(&req)?;
    brain.record_turn_outcome(&second.receipt, &[])?;
    assert_eq!(linked()?, 0);
    Ok(())
}

#[test]
fn literal_markers_never_supply_a_host_or_an_outcome() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = brain_at(&dir)?;
    let value = ["open ledger", "timeout on prod-17"];
    let literal = ["open ledger", "timeout on prod-<NUM>"];
    let changed = ["open ledger", "timeout on prod-23"];
    let before = session("query");
    report(&brain, "live", &value, Public, Used)?;
    report(&brain, "guide", &literal, Public, Wrong)?;
    assert!(brain
        .situation_outcomes_by_template(&changed, Public, &before, false)?
        .is_empty());
    let read = |steps: &[&str], exclude| {
        brain.situation_outcomes_by_template(steps, Public, &session("query"), exclude)
    };
    assert!(read(&value, true)?.is_empty());
    assert!(read(&literal, true)?.is_empty());
    assert_eq!(read(&changed, true)?[0].verdict(), SingleUse);
    assert_eq!(read(&literal, false)?[0].verdict(), Rejected);
    assert_eq!(brain.unlink_situation_template(&literal)?, 1);
    assert!(read(&literal, false)?.is_empty());
    assert_eq!(read(&changed, true)?[0].verdict(), SingleUse);
    assert_eq!(evidence(&brain, &literal)[0].verdict(), Rejected);
    Ok(())
}

#[test]
fn ambiguous_legacy_markers_require_independent_exact_evidence() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let value = ["open ledger", "timeout on prod-17"];
    let literal = ["open ledger", "timeout on prod-<num>"];
    let changed = ["open ledger", "timeout on prod-23"];
    let mut old = blake3::Hasher::new_derive_key("spectral.situation.template-observations.v1");
    for step in literal {
        old.update(&(step.len() as u64).to_le_bytes());
        old.update(step.as_bytes());
    }
    {
        let brain = brain_at(&dir)?;
        report(&brain, "live", &value, Public, Used)?;
        report(&brain, "guide", &literal, Public, Wrong)?;
    }
    {
        let db = Connection::open(dir.path().join("memory.db"))?;
        assert_eq!(
            db.execute(
                "UPDATE turn_members SET template_hash=?1 WHERE template_hash IS NOT NULL",
                [old.finalize().as_bytes().as_slice()],
            )?,
            2
        );
    }
    let brain = Brain::open(dir.path())?;
    let before = session("query");
    let read = |steps: &[&str], exclude| {
        brain.situation_outcomes_by_template(steps, Public, &session("query"), exclude)
    };
    assert!(read(&changed, false)?.is_empty());
    assert!(read(&value, true)?.is_empty());
    assert!(read(&literal, true)?.is_empty());
    assert_eq!(read(&value, false)?[0].verdict(), SingleUse);
    assert_eq!(read(&literal, false)?[0].verdict(), Rejected);
    report(&brain, "fresh", &changed, Public, Used)?;
    report(&brain, "fresh guide", &literal, Public, Wrong)?;
    let earlier = brain.situation_outcomes_by_template(&value, Public, &before, false)?;
    assert_eq!(earlier[0].verdict(), SingleUse);
    assert_eq!(read(&value, false)?[0].verdict(), RepeatedUse);
    assert_eq!(read(&value, true)?[0].verdict(), SingleUse);
    assert_eq!(read(&literal, false)?[0].wrong_sessions, 2);
    // An explicit legacy unlink removes that old, ambiguous group.
    assert_eq!(brain.unlink_situation_template(&literal)?, 3);
    assert!(read(&literal, false)?.is_empty());
    assert_eq!(read(&value, false)?[0].verdict(), SingleUse);
    assert_eq!(evidence(&brain, &value)[0].verdict(), SingleUse);
    assert_eq!(evidence(&brain, &literal)[0].wrong_sessions, 2);
    Ok(())
}
