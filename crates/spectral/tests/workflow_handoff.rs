//! A decision, an exact record, a partial text and a delivery are different evidence.
use chrono::Duration;
use spectral::{
    Brain, EvidenceTurn, HarmonyConfig, MemoryOutcome, RecognitionContext, RememberOpts,
    TurnRequest, Visibility, WorkflowConfig, WorkflowEvent::Action,
};

fn context() -> RecognitionContext {
    RecognitionContext::empty()
        .with_now("2026-12-01T12:00:00Z".parse().unwrap())
        .with_session("today")
}

fn run(brain: &Brain, name: &str, steps: &[&str]) -> anyhow::Result<()> {
    for (i, text) in steps.iter().enumerate() {
        brain.remember_with(
            &format!("{name}-{i}"),
            text,
            RememberOpts {
                visibility: if name == "hidden" {
                    Visibility::Private
                } else {
                    Visibility::Public
                },
                episode_id: Some(name.into()),
                wing: Some(
                    if text.starts_with("act ") {
                        "act"
                    } else {
                        "obs"
                    }
                    .into(),
                ),
                created_at: Some(context().now - Duration::seconds(100 - i as i64)),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

const WINDOW: [&str; 3] = ["archive", "act read", "paused"];

fn deliver(brain: &Brain, audience: Visibility, seen: &[&str]) -> anyhow::Result<EvidenceTurn> {
    let ctx = context();
    let mut tracker = brain.routine_tracker(audience, &ctx)?;
    // The routine and the action ledger have their own independent inputs.
    for text in ["secret first", "act read", "secret last"] {
        tracker.observe(text, "obs", ctx.now);
    }
    let index =
        brain.workflow_index_with(audience, &ctx, "obs", "act", WorkflowConfig::projected())?;
    let mut cursor = index.cursor();
    cursor.observe(Action("act read"))?;
    let req = TurnRequest::query("Zircon handbook", audience)
        .with_context(ctx)
        .with_observations(seen);
    let plan = brain
        .prepare_turn(&req)
        .with_situated_harmony(None, HarmonyConfig::full(), 1, 1024)
        .with_ledger_outcomes()
        .with_graph()
        .with_workflow(&cursor)
        .with_routine(&tracker, 3, 1);
    cursor.observe(Action("act lease"))?;
    Ok(plan.deliver()?)
}

#[test]
fn one_precise_run_can_disagree_with_a_repeated_suffix_without_earning_credit() -> anyhow::Result<()>
{
    let home = tempfile::tempdir()?;
    {
        let brain = Brain::open(home.path())?;
        for name in ["s1", "s2", "s3"] {
            run(
                &brain,
                name,
                &["staging", "act read", "paused", "act lease"],
            )?;
        }
        run(&brain, "a", &["archive", "act read", "paused", "act quota"])?;
        run(&brain, "guide", &["Zircon handbook"])?;
    }
    let brain = Brain::open(home.path())?;
    let turn = deliver(&brain, Visibility::Public, &WINDOW)?;
    let before = brain.count_retrieval_events()?;
    let standard = turn.render_evidence_pack(&Default::default());
    let pack = turn.render_handoff(&Default::default(), 0).unwrap();
    assert!(!standard.contains("Turn observations"));
    assert!(pack.contains("shorter exact majority differs"));
    assert!(pack.contains("1/4 workflow runs match all 3"));
    assert!(pack.contains("No window majority"));
    let narrow = turn.workflow_replay(0).unwrap();
    assert_eq!(narrow.workflow_majority, Some("act lease"));
    assert_eq!(narrow.episodes(), 1);
    assert!(narrow.majority().is_none());
    let witness = narrow.branches[0].witnesses[0];
    assert_eq!(witness.next.memory.key, "a-3");
    assert_eq!(
        turn.replay(0).unwrap().unique_path().unwrap().following()[0],
        witness.next.memory
    );
    let broad = turn.workflow().unwrap();
    assert_eq!(broad.replay(&WINDOW, 0).unwrap(), narrow);
    assert!(broad
        .replay(&["paused", "act quota"], 16)
        .unwrap()
        .branches
        .is_empty());
    assert!(broad
        .replay(&["archive", "ACT READ", "paused"], 0)
        .unwrap()
        .branches
        .is_empty());
    for invalid in [&["paused"][..], &["  ", "paused"][..], &["cue"; 17][..]] {
        assert!(broad.replay(invalid, 0).is_none());
    }
    assert!(turn.workflow_replay(usize::MAX).is_none());
    assert!(turn.render_handoff(&Default::default(), 17).is_none());
    assert_eq!(before, brain.count_retrieval_events()?);
    let receipt = &turn.turn.receipt;
    assert!(receipt.delivered_key("guide-0"));
    assert!(!receipt.delivered_key("a-3"));
    assert!(brain
        .record_turn_outcome(receipt, &[("a-3", MemoryOutcome::Used)])
        .is_err());
    brain.record_turn_outcome(receipt, &[("guide-0", MemoryOutcome::Used)])?;
    Ok(())
}

#[test]
fn missing_records_are_internal_and_unfinished_runs_can_block_a_majority() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let brain = Brain::open(home.path())?;
    for i in 0..7 {
        run(
            &brain,
            &format!("s{i}"),
            &["staging", "act read", "paused", "act lease"],
        )?;
    }
    run(&brain, "a", &["archive", "act read", "paused", "act quota"])?;
    run(
        &brain,
        "b",
        &["archive", "act read", "gap", "paused", "act quota"],
    )?;
    run(&brain, "c", &WINDOW)?;
    run(
        &brain,
        "d",
        &["archive", "act read", "paused", "extra", "act lease"],
    )?;
    // The second occurrence would fit. LatestAction must stay on the first.
    run(
        &brain,
        "loop",
        &[
            "other",
            "act read",
            "archive",
            "act read",
            "paused",
            "act lease",
        ],
    )?;
    let turn = deliver(&brain, Visibility::Public, &WINDOW)?;
    let exact = turn.workflow_replay(0).unwrap();
    assert_eq!((exact.episodes(), exact.unfinished.len()), (2, 1));
    assert!(exact.majority().is_none());
    let joint = turn.workflow_replay(1).unwrap();
    assert_eq!(
        (joint.considered, joint.episodes(), joint.unfinished.len()),
        (12, 3, 1)
    );
    assert_eq!(joint.majority().unwrap().action, "act quota");
    assert_eq!(joint.workflow_majority, Some("act lease"));
    assert_eq!(joint.workflow_leader, Some("act lease"));
    let support = joint
        .windows
        .iter()
        .map(|w| {
            (
                w.steps,
                w.episodes,
                w.unfinished,
                w.majority.map(|m| (m.action, m.votes)),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        support,
        [
            (1, 10, 1, Some(("act lease", 7))),
            (2, 10, 1, Some(("act lease", 7))),
            (3, 3, 1, Some(("act quota", 2))),
        ]
    );
    for w in &joint.windows {
        let m = w.majority.unwrap();
        assert_eq!(m.action, m.example.memory.content);
    }
    let pack = turn.render_handoff(&Default::default(), 1).unwrap();
    for phrase in [
        "Multiple exact endings",
        "Window majority (2/3)",
        "overall workflow majority differs",
        "contextual leader differs",
    ] {
        assert!(pack.contains(phrase), "{pack}");
    }
    run(&brain, "e", &WINDOW)?;
    let fresh = deliver(&brain, Visibility::Public, &WINDOW)?;
    assert!(fresh.workflow_replay(1).unwrap().majority().is_none());
    assert_eq!(turn.workflow_replay(1).unwrap(), joint);
    Ok(())
}

#[test]
fn stream_reports_cannot_be_substituted_across_audiences() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let brain = Brain::open(home.path())?;
    run(
        &brain,
        "visible",
        &["secret first", "act read", "paused", "act quota"],
    )?;
    run(
        &brain,
        "hidden",
        &[
            "secret first",
            "act read",
            "secret last",
            "act confidential",
        ],
    )?;
    let seen = ["secret first", "act read", "secret last"];
    let mut public = deliver(&brain, Visibility::Public, &seen)?;
    let mut private = deliver(&brain, Visibility::Private, &seen)?;
    let before = public.render_handoff(&Default::default(), 0).unwrap();
    let ordinary = public.render_evidence_pack(&Default::default());
    assert!(!before.contains("hidden-"));
    assert!(!before.contains("confidential"));
    assert!(private
        .render_handoff(&Default::default(), 0)
        .unwrap()
        .contains("hidden-2"));
    std::mem::swap(&mut public.routine, &mut private.routine);
    std::mem::swap(&mut public.workflow, &mut private.workflow);
    assert_eq!(
        public.render_handoff(&Default::default(), 0).unwrap(),
        before
    );
    assert_eq!(public.render_evidence_pack(&Default::default()), ordinary);
    assert_eq!(public.workflow_replay(0).unwrap().episodes(), 0);
    assert_eq!(private.workflow_replay(0).unwrap().episodes(), 1);
    Ok(())
}

#[test]
fn fragment_conflicts_never_supply_action_votes() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let brain = Brain::open(home.path())?;
    run(
        &brain,
        "prior",
        &[
            "worker received transfer",
            "act read",
            "lease was not renewed",
            "act wait",
        ],
    )?;
    let seen = ["worker transfer", "act read", "lease was renewed"];
    let turn = deliver(&brain, Visibility::Public, &seen)?;
    let pack = turn.render_handoff(&Default::default(), 0).unwrap();
    assert!(pack.contains("Conflict(Polarity)"), "{pack}");
    assert!(pack.contains("lease was not renewed"));
    assert_eq!(turn.workflow_replay(0).unwrap().episodes(), 0);
    let req = TurnRequest::query("worker", Visibility::Public)
        .with_context(context())
        .with_observations(&seen);
    let plain = brain.prepare_turn(&req).deliver()?;
    assert!(plain.workflow_replay(0).is_none());
    assert!(plain.render_handoff(&Default::default(), 0).is_none());
    Ok(())
}
