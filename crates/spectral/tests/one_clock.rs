//! Every part of a turn reads the same times: a corrected memory counts from
//! its correction, and a report counts only after the moment it was made.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, HitConflictKind, MemoryOutcome::Used, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::Public,
};
use tempfile::TempDir;

fn save(b: &Brain, key: &str, text: &str, day: i64) -> anyhow::Result<()> {
    let first: DateTime<Utc> = "2025-01-01T00:00:00Z".parse()?;
    b.remember_with(
        key,
        text,
        RememberOpts {
            visibility: Public,
            created_at: Some(first + Duration::days(day)),
            episode_id: Some(format!("episode of {key}")),
            ..Default::default()
        },
    )?;
    Ok(())
}

#[test]
fn a_correction_supersedes_what_was_said_before_it() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = Brain::open(dir.path())?;
    let request = TurnRequest::query("editor", Public);
    let superseded = || -> anyhow::Result<Vec<(String, String)>> {
        let found = b
            .prepare_turn(&request)
            .with_conflict_check()
            .deliver()?
            .hit_conflicts;
        assert!(found
            .iter()
            .all(|c| matches!(c.kind, HitConflictKind::Superseded { .. })));
        Ok(found
            .into_iter()
            .map(|c| (c.older_key, c.newer_key))
            .collect())
    };
    save(&b, "a", "My editor is Nano", 1)?;
    save(&b, "b", "My editor is Vim", 2)?;
    assert_eq!(superseded()?, [("a".into(), "b".into())]);
    save(&b, "a", "My editor is Helix", 3)?;
    assert_eq!(superseded()?, [("b".into(), "a".into())]);
    let t = b.prepare_turn(&request).with_conflict_check().deliver()?;
    let pack = t.render_evidence_pack(&spectral::RenderOptions::default());
    assert!(
        pack.lines()
            .any(|l| l.contains("Helix") && l.contains("2025-01-04")),
        "{pack}"
    );
    save(&b, "b", "My editor is Emacs", 3)?;
    assert!(superseded()?.is_empty());
    Ok(())
}

#[test]
fn a_report_counts_everywhere_from_the_same_moment() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = Brain::open(dir.path())?;
    let steps = ["open ledger", "pump stopped", "cobalt spindle guide"];
    save(&b, "a", steps[2], 1)?;
    save(&b, "b", "cobalt spindle manual", 2)?;
    let ask = |session: &str, now: DateTime<Utc>| {
        let context = RecognitionContext::empty()
            .with_session(session)
            .with_now(now);
        let request = TurnRequest::query("cobalt spindle", Public)
            .with_observations(&steps)
            .with_context(context);
        b.prepare_turn(&request)
            .with_history()
            .with_ledger_outcomes()
            .deliver()
    };
    for session in ["one", "two"] {
        let turn = ask(session, Utc::now())?;
        b.record_turn_outcome(&turn.turn.receipt, &[("a", Used), ("b", Used)])?;
    }
    let reported: DateTime<Utc> = b.events_for_session("two", 1)?[0].timestamp.parse()?;
    let tick = Duration::nanoseconds(1);
    for (now, reports) in [(reported - tick, 1), (reported, 1), (reported + tick, 2)] {
        let turn = ask("later", now)?;
        assert_eq!(
            !turn.turn.used_together.is_empty(),
            reports == 2,
            "used together takes two"
        );
        assert_eq!(turn.prior_outcomes[0].used_sessions, reports);
        assert_eq!(turn.outcome_adjustments[0].used_sessions, reports);
    }
    Ok(())
}
