//! The actor, its receipt and the feedback reader must agree on what was
//! available. An exact query match is not an exception to the turn clock.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain,
    MemoryOutcome::Used,
    RecognitionContext, RememberOpts, TurnPolicyVersion, TurnRequest,
    Visibility::{Private, Public},
};

#[test]
fn cascade_and_temporal_turns_share_the_prior_evidence_boundary() -> anyhow::Result<()> {
    let dir = tempfile::TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let now = "2025-04-03T16:00:00Z".parse::<DateTime<Utc>>()?;
    let question = "When did the cobalt museum reopen?";
    let at = |n: i64| RememberOpts {
        visibility: Public,
        created_at: Some(now + Duration::seconds(n)),
        episode_id: Some(format!("tour-{n}")),
        ..Default::default()
    };
    brain.remember_with("old", "Cobalt museum reopened in May.", at(-60))?;
    brain.remember_with("today", question, at(0))?;
    brain.remember_with("tomorrow", question, at(1))?;
    brain.remember_with(
        "private",
        question,
        RememberOpts {
            visibility: Private,
            ..at(-4)
        },
    )?;
    brain.remember_with(
        "here",
        question,
        RememberOpts {
            session_id: Some("now".into()),
            ..at(-3)
        },
    )?;
    brain.remember_with(
        "also-here",
        question,
        RememberOpts {
            episode_id: Some("now".into()),
            ..at(-2)
        },
    )?;
    brain.remember_with("expired", question, at(-1))?;
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='expired'",
        [now.to_rfc3339()],
    )?;
    for policy in [TurnPolicyVersion::V1, TurnPolicyVersion::V2Shaped] {
        let mut request = TurnRequest::query(question, Public).with_context(
            RecognitionContext::empty()
                .with_now(now)
                .with_session("now"),
        );
        request.policy = policy;
        let plain = brain.turn(&request)?;
        let planned = brain.prepare_turn(&request).with_graph().deliver()?;
        for turn in [plain, planned.turn] {
            assert_eq!(turn.hits.len(), 1);
            assert_eq!(turn.hits[0].key, "old");
            assert_eq!(turn.receipt.delivered.len(), 1);
            assert!(turn.receipt.delivered_key("old"));
            assert!(brain
                .record_turn_outcome(&turn.receipt, &[("here", Used)])
                .is_err());
        }
    }
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
