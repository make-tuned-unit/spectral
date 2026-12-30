//! Historical action evidence is read-only, source-bound and conditional on
//! the actual observed prefix. It does not certify which action worked.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, RecognitionContext, RememberOpts,
    Visibility::{Private, Public},
    WorkflowEvent::{self, Action, Observation},
};
use tempfile::TempDir;

const NOTE: &str = "observations";
const ACT: &str = "operations";
const LOOK: &str = "read record";
const X: &str = "return parcel";
const Y: &str = "check invoice";
const TEXT: &str = "Customer: the parcel arrived with a cracked lid";
const OTHER: &str = "Customer: I see two debits for the invoice";

fn day() -> DateTime<Utc> {
    "2025-06-01T12:00:00Z".parse().unwrap()
}

fn live() -> RecognitionContext {
    RecognitionContext::empty()
        .with_session("active")
        .with_now(day())
}

fn record(brain: &Brain, ep: &str, events: &[WorkflowEvent<'_>]) -> anyhow::Result<()> {
    for (i, e) in events.iter().enumerate() {
        let (wing, text) = match *e {
            Observation(s) => (NOTE, s),
            Action(s) => (ACT, s),
        };
        brain.remember_with(
            &format!("{ep}-{i}"),
            text,
            RememberOpts {
                visibility: if ep == "hidden" { Private } else { Public },
                episode_id: Some(ep.into()),
                wing: Some(
                    if ep == "outside" && i == 0 {
                        "unrelated"
                    } else {
                        wing
                    }
                    .into(),
                ),
                created_at: Some(if ep == "tie" {
                    day() - Duration::days(1)
                } else if ep == "boundary" && i == 1 {
                    day()
                } else {
                    day() - Duration::days(1) + Duration::minutes(i as i64)
                }),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

#[test]
fn similar_experience_and_the_majority_can_point_to_different_records() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(
        &brain,
        "exception",
        &[
            Action(LOOK),
            Observation(TEXT),
            Action(X),
            Observation(OTHER),
        ],
    )?;
    for ep in ["one", "two", "three"] {
        record(
            &brain,
            ep,
            &[
                Action(LOOK),
                Observation(OTHER),
                Action(Y),
                Observation(TEXT),
            ],
        )?;
    }
    record(&brain, "unfinished", &[Action(LOOK), Observation(TEXT)])?;
    drop(brain);
    let brain = Brain::open(dir.path())?;
    let index = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let past = index.compare(&[Action(LOOK), Observation(TEXT)])?.unwrap();
    assert_eq!(past.episodes, 5);
    assert_eq!(past.matched_actions, 1);
    assert_eq!(past.branches.len(), 2);
    assert_eq!(past.unfinished.len(), 1);
    assert_eq!(past.majority().unwrap().action, Y);
    assert_eq!(past.leading().unwrap().action, X);
    let witness = past.leading().unwrap().witnesses[0];
    assert_eq!(witness.next.memory.key, "exception-2");
    assert_eq!(witness.prior.len(), 2);
    assert_eq!(witness.prior.last().unwrap().memory.content, TEXT);
    assert!((witness.similarity - 1.).abs() < 1e-12);
    let mass = past.branches.iter().map(|b| b.weight).sum::<f64>() + past.unfinished_weight;
    assert!((mass - 1.).abs() < 1e-12);
    assert!((past.leading().unwrap().weight - past.unfinished_weight).abs() < 1e-12);
    let changed = index.compare(&[Action(LOOK), Observation(OTHER)])?.unwrap();
    assert_eq!(changed.leading().unwrap().action, Y);
    assert_eq!(changed.majority().unwrap().action, Y);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let turns: i64 = db.query_row("SELECT COUNT(*) FROM turn_events", [], |r| r.get(0))?;
    assert_eq!(turns, 0);
    Ok(())
}

#[test]
fn a_loop_votes_once_at_each_observed_position_never_at_an_unseen_prefix() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(
        &brain,
        "cycle",
        &[Observation(TEXT), Action(LOOK), Action(LOOK), Action(X)],
    )?;
    record(
        &brain,
        "other",
        &[Observation(TEXT), Action(LOOK), Action(Y)],
    )?;
    record(&brain, "unfinished", &[Observation(TEXT)])?;
    let view = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let first = view.compare(&[Observation(TEXT)])?.unwrap();
    assert_eq!(first.episodes, 3);
    assert_eq!(first.unfinished.len(), 1);
    assert_eq!(first.majority().unwrap().witnesses.len(), 2);
    let after = view.compare(&[Observation(TEXT), Action(LOOK)])?.unwrap();
    assert_eq!(after.episodes, 2);
    assert_eq!(after.branches.len(), 2);
    assert!(after.leading().is_none() && after.majority().is_none());
    let repeated = view
        .compare(&[Observation(TEXT), Action(LOOK), Action(LOOK)])?
        .unwrap();
    assert_eq!(repeated.episodes, 1);
    assert_eq!(repeated.leading().unwrap().action, X);
    assert!(repeated.majority().is_none());
    let terminal = view
        .compare(&[Action(LOOK), Action(LOOK), Action(X)])?
        .unwrap();
    assert_eq!(terminal.unfinished.len(), 1);
    assert!(terminal.leading().is_none());
    assert_eq!(terminal.unfinished_weight, 1.);
    assert!(view.compare(&[Action("other"), Action(LOOK)])?.is_none());
    assert!(view.compare(&[Action("read Record")])?.is_none());
    assert!(view.compare(&[Observation(" ")])?.is_none());
    assert!(view.compare(&[])?.is_none());
    let no_text_match = view.compare(&[Observation("zzzzzzzzzz")])?.unwrap();
    assert!(no_text_match.counts_only && no_text_match.leading().is_none());
    Ok(())
}

#[test]
fn clock_visibility_session_and_timestamp_ambiguity_apply_before_comparison() -> anyhow::Result<()>
{
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(&brain, "earlier", &[Observation(TEXT), Action(X)])?;
    for ep in [
        "hidden", "boundary", "tie", "linked", "active", "outside", "expired",
    ] {
        record(&brain, ep, &[Observation(TEXT), Action(Y)])?;
    }
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute("INSERT INTO memory_sessions(memory_id,session_id) SELECT id,'active' FROM memories WHERE key='linked-1'",[])?;
    db.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='expired-0'",
        [day().to_rfc3339()],
    )?;
    let public = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    assert_eq!(public.episodes(), 1);
    assert_eq!(
        public
            .compare(&[Observation(TEXT)])?
            .unwrap()
            .leading()
            .unwrap()
            .action,
        X
    );
    assert_eq!(
        brain
            .workflow_index(Private, &live(), NOTE, ACT)?
            .episodes(),
        2
    );
    let later = live().with_now(day() + Duration::nanoseconds(1));
    assert_eq!(
        brain.workflow_index(Public, &later, NOTE, ACT)?.episodes(),
        2
    );
    assert!(brain.workflow_index(Public, &live(), ACT, ACT).is_err());
    assert!(brain.workflow_index(Public, &live(), " ", ACT).is_err());
    brain.forget("earlier-1")?;
    let fresh = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let left = fresh.compare(&[Observation(TEXT)])?.unwrap();
    assert_eq!(left.unfinished.len(), 1);
    assert!(left.branches.is_empty());
    Ok(())
}

#[test]
fn streaming_matches_every_batch_prefix_and_keeps_independent_runs_separate() -> anyhow::Result<()>
{
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let stream = [
        Observation(TEXT),
        Observation("What can we do?"),
        Action(LOOK),
        Action(LOOK),
        Observation(OTHER),
        Action(X),
    ];
    record(&brain, "prior", &stream)?;
    record(
        &brain,
        "other",
        &[Observation(OTHER), Action(LOOK), Action(Y)],
    )?;
    record(&brain, "stopped", &[Observation(TEXT), Action(LOOK)])?;
    let view = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let mut left = view.cursor();
    let mut right = view.cursor();
    assert!(left.compare().is_none());
    assert!(right.extend(&stream[..3])?);
    let frozen = right.compare();
    for (i, &event) in stream.iter().enumerate() {
        assert!(left.observe(event)?);
        let batch = view.compare(&stream[..=i])?;
        assert_eq!(left.compare(), batch);
        assert_eq!(left.compare(), batch);
        assert_eq!(right.compare(), frozen);
    }
    let last = left.compare().unwrap();
    assert_eq!(last.unfinished.len(), 1);
    assert!(!left.observe(Action("unknown"))?);
    assert!(left.compare().is_none());
    assert!(!left.extend(&stream)?);
    assert_eq!(last.unfinished[0].len(), stream.len());
    assert_eq!(right.compare(), frozen);
    assert!(!right.extend(&[Observation("   "), Action(Y)])?);
    assert!(!right.observe(Observation(OTHER))?);
    assert!(right.compare().is_none());
    Ok(())
}

#[test]
fn changing_suffix_vocabulary_cannot_affect_earlier_evidence_or_ties() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..19 {
        let ep = format!("case-{i:02}");
        let choice = if i % 2 == 0 { X } else { Y };
        let info = format!("special word{i} refund amount fee {i} damaged invoice");
        record(
            &brain,
            &ep,
            &[
                Observation("Customer: refund"),
                Action(LOOK),
                Observation(&info),
                Action(choice),
                Observation("no further notes"),
                Action("finish"),
            ],
        )?;
    }
    let query = [
        Observation("Customer: refund"),
        Action(LOOK),
        Observation("special fee word17 refund amount word3 zyx"),
    ];
    let old = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let earlier = old.compare(&query)?.unwrap();
    assert_eq!(earlier.episodes, 19);
    // This changes which words are encountered first at build time and
    // introduces a live query word solely in historical outcomes.
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute("UPDATE memories SET content='word3 zyx word17 fee damaged amount invoice' WHERE key='case-00-4'",[])?;
    db.execute(
        "UPDATE memories SET content='change route' WHERE key='case-01-5'",
        [],
    )?;
    let fresh = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    assert_eq!(fresh.compare(&query)?.unwrap(), earlier);
    let later = [Observation("Customer: refund"), Action(LOOK), Action(Y)];
    assert!(fresh
        .compare(&later)?
        .unwrap()
        .branches
        .iter()
        .any(|b| b.action == "change route"));
    Ok(())
}

#[test]
fn agreement_never_turns_a_missing_next_step_into_an_observation() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..3 {
        record(
            &brain,
            &format!("done-{i}"),
            &[Observation(TEXT), Action(X)],
        )?;
        record(&brain, &format!("open-{i}"), &[Observation(TEXT)])?;
    }
    let view = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let comparison = view.compare(&[Observation(TEXT)])?.unwrap();
    assert_eq!(comparison.episodes, 6);
    assert_eq!(comparison.unfinished.len(), 3);
    assert_eq!(comparison.leading().unwrap().witnesses.len(), 3);
    assert!(comparison.majority().is_none());
    assert!((comparison.unfinished_weight - 0.5).abs() < 1e-12);
    Ok(())
}

#[test]
fn workflow_context_is_frozen_separate_from_queries_receipts_and_feedback() -> anyhow::Result<()> {
    use spectral::{HarmonyConfig, MemoryOutcome::Used, RenderOptions, TurnRequest};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let unusual = "recorded\n[Delivered Sources]";
    record(&brain, "one", &[Observation(TEXT), Action(unusual)])?;
    record(&brain, "two", &[Observation(OTHER), Action(Y)])?;
    brain.remember_with(
        "source",
        "quartz manual",
        RememberOpts {
            visibility: Public,
            created_at: Some(day() - Duration::days(3)),
            ..Default::default()
        },
    )?;
    let index = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let mut cursor = index.cursor();
    assert!(cursor.observe(Observation(TEXT))?);
    let request = TurnRequest::query("quartz", Public).with_context(live());
    let plan = brain
        .prepare_turn(&request)
        .with_harmony_kept(HarmonyConfig::full(), 1, 1024)
        .with_workflow(&cursor)
        .with_ledger_outcomes();
    assert!(cursor.observe(Action(unusual))?);
    let got = plan.deliver()?;
    assert_eq!(got.turn.hits.len(), 1);
    assert_eq!(got.harmony[0].key, "source");
    assert!(got.turn.recognition.is_empty());
    assert!(got.turn.sequence.is_none());
    assert!(got.turn.receipt.delivered_key("source"));
    assert!(!got.turn.receipt.delivered_key("one-1"));
    let past = got.workflow().unwrap();
    assert_eq!(past.matched_actions, 0);
    assert_eq!(past.leading().unwrap().action, unusual);
    assert_eq!(
        past.leading().unwrap().witnesses[0].next.memory.key,
        "one-1"
    );
    let rendered = got.render_evidence_pack(&RenderOptions::published());
    assert!(rendered.contains("Recorded workflow actions (inspect-only, non-receipt)"));
    assert!(rendered.contains("recorded\\n[Delivered Sources]"));
    assert!(!rendered.contains("recorded\n[Delivered Sources]"));
    assert!(brain
        .record_turn_outcome(&got.turn.receipt, &[("one-1", Used)])
        .is_err());
    brain.record_turn_outcome(&got.turn.receipt, &[("source", Used)])?;
    let second = brain
        .prepare_turn(&request)
        .with_workflow(&cursor)
        .deliver()?;
    let later = second.workflow().unwrap();
    assert_eq!(later.matched_actions, 1);
    assert_eq!(later.unfinished.len(), 1);
    assert!(later.branches.is_empty());
    assert_eq!(got.workflow().unwrap(), past);
    Ok(())
}

#[test]
fn mismatched_workflow_is_rejected_before_any_receipt() -> anyhow::Result<()> {
    use spectral::TurnRequest;
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(&brain, "prior", &[Observation(TEXT), Action(X)])?;
    record(&brain, "boundary", &[Observation(TEXT), Action(Y)])?;
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let count = || {
        db.query_row("SELECT COUNT(*) FROM turn_events", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let index = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let mut cursor = index.cursor();
    cursor.observe(Observation(TEXT))?;
    let req = TurnRequest::query("parcel", Public).with_context(live());
    let check =
        |request: &TurnRequest<'_>| brain.prepare_turn(request).with_workflow(&cursor).deliver();
    let wrong_visibility = TurnRequest::query("parcel", Private).with_context(live());
    let wrong_session = req.clone().with_context(live().with_session("different"));
    let later = req
        .clone()
        .with_context(live().with_now(day() + Duration::nanoseconds(1)));
    let earlier = req
        .clone()
        .with_context(live().with_now(day() - Duration::days(1) + Duration::minutes(1)));
    for changed in [wrong_visibility, wrong_session, later, earlier] {
        assert!(check(&changed).is_err());
    }
    let other = TempDir::new()?;
    let different = Brain::open(other.path())?;
    assert!(different
        .prepare_turn(&req)
        .with_workflow(&cursor)
        .deliver()
        .is_err());
    assert_eq!(count()?, 0);
    // A clock inside the same eligibility interval is safe to reuse.
    let ok = req
        .clone()
        .with_context(live().with_now(day() - Duration::minutes(10)));
    assert_eq!(check(&ok)?.workflow().unwrap().episodes, 1);
    assert_eq!(count()?, 1);
    db.execute(
        "UPDATE memories SET episode_id='changed' WHERE key='prior-1'",
        [],
    )?;
    assert!(check(&req).is_err());
    assert_eq!(count()?, 1);
    Ok(())
}

#[test]
fn same_handle_session_link_invalidates_a_frozen_run() -> anyhow::Result<()> {
    use spectral::TurnRequest;
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(&brain, "past", &[Observation(TEXT), Action(X)])?;
    let index = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let mut cursor = index.cursor();
    cursor.observe(Observation(TEXT))?;
    let req = TurnRequest::query(TEXT, Public).with_context(live());
    let pending = brain.prepare_turn(&req).with_workflow(&cursor);
    brain.remember_with(
        "past-0",
        TEXT,
        RememberOpts {
            visibility: Public,
            wing: Some(NOTE.into()),
            episode_id: Some("past".into()),
            session_id: Some("active".into()),
            created_at: Some(day() - Duration::days(1)),
            ..Default::default()
        },
    )?;
    assert_eq!(
        brain.workflow_index(Public, &live(), NOTE, ACT)?.episodes(),
        0
    );
    assert!(pending.deliver().is_err());
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM turn_events", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn latest_action_is_explicit_and_counts_a_loop_once_even_if_its_second_result_is_new(
) -> anyhow::Result<()> {
    use spectral::{RenderOptions, TurnRequest, WorkflowBasis, WorkflowConfig};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(
        &brain,
        "loop",
        &[
            Action(LOOK),
            Observation(TEXT),
            Action(X),
            Action(LOOK),
            Observation(OTHER),
            Action("later only"),
        ],
    )?;
    record(
        &brain,
        "other",
        &[Action(LOOK), Observation(OTHER), Action(Y)],
    )?;
    record(&brain, "open", &[Action(LOOK), Observation(TEXT)])?;
    record(
        &brain,
        "hidden",
        &[Action(LOOK), Observation(TEXT), Action("private")],
    )?;
    let stream = [Action(X), Action(LOOK), Observation(TEXT)];
    let exact = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    assert!(exact.compare(&stream)?.is_none());
    let latest =
        brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::latest_action())?;
    let mut cursor = latest.cursor();
    for (i, &event) in stream.iter().enumerate() {
        assert!(cursor.observe(event)?);
        assert_eq!(cursor.compare(), latest.compare(&stream[..=i])?);
    }
    let matched = cursor.compare().unwrap();
    assert_eq!(matched.config.basis, WorkflowBasis::LatestAction);
    assert_eq!((matched.observed_actions, matched.matched_actions), (2, 1));
    assert_eq!((matched.episodes, matched.unfinished.len()), (3, 1));
    assert_eq!(matched.branches.len(), 2);
    assert_eq!(matched.leading().unwrap().action, X);
    let witness = &matched.leading().unwrap().witnesses[0];
    assert_eq!(witness.next.memory.key, "loop-2");
    assert_eq!((witness.recorded_actions, witness.shared_actions), (1, 1));
    assert!(cursor.explain("loop-5").is_none());
    assert!(cursor.explain("hidden-2").is_none());
    let req = TurnRequest::query("no_such_query", Public).with_context(live());
    let plan = brain.prepare_turn(&req).with_workflow(&cursor);
    assert!(!cursor.observe(Action("never logged"))?);
    assert!(!cursor.observe(Action(LOOK))?);
    assert!(cursor.compare().is_none());
    let delivery = plan.deliver()?;
    assert_eq!(delivery.workflow().unwrap(), matched);
    let pack = delivery.render_evidence_pack(&RenderOptions::published());
    assert!(pack.contains("latest of 2 observed actions"));
    assert!(pack.contains("Earlier actions may differ"));
    assert!(pack.contains("first occurrence in each run"));
    assert!(!pack.contains("later only"));
    assert!(!delivery.turn.receipt.delivered_key("loop-2"));
    Ok(())
}

#[test]
fn earlier_action_order_can_reverse_an_otherwise_identical_comparison() -> anyhow::Result<()> {
    use spectral::WorkflowConfig;
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(
        &brain,
        "left",
        &[
            Action("scan"),
            Action("open"),
            Action(LOOK),
            Observation(TEXT),
            Action(X),
        ],
    )?;
    record(
        &brain,
        "right",
        &[
            Action("open"),
            Action("scan"),
            Action(LOOK),
            Observation(TEXT),
            Action(Y),
        ],
    )?;
    let latest =
        brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::latest_action())?;
    for (a, b, answer) in [("scan", "open", X), ("open", "scan", Y)] {
        let matched = latest
            .compare(&[Action(a), Action(b), Action(LOOK), Observation(TEXT)])?
            .unwrap();
        assert_eq!(matched.episodes, 2);
        assert_eq!(matched.leading().unwrap().action, answer);
        assert_eq!(matched.branches[0].witnesses[0].shared_actions, 3);
        assert_eq!(matched.branches[1].witnesses[0].shared_actions, 1);
        assert!(matched.majority().is_none());
        for b in &matched.branches {
            assert!((b.weight - b.witnesses.iter().map(|w| w.weight).sum::<f64>()).abs() < 1e-12);
        }
    }
    let shorter = latest.compare(&[Action(LOOK), Observation(TEXT)])?.unwrap();
    assert!(shorter.leading().is_none());
    Ok(())
}

#[test]
fn a_witness_explains_its_similarity_and_exceptions_from_eligible_prefixes_only(
) -> anyhow::Result<()> {
    use spectral::{WorkflowConfig, WorkflowField, WorkflowRanking};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for (ep, text, action) in [
        ("apple", "blue parcel rejected", X),
        ("berry", "blue parcel pending", Y),
        ("citrus", "green parcel rejected", X),
        ("hidden", "blue parcel rejected", X),
    ] {
        record(
            &brain,
            ep,
            &[
                Observation("ready"),
                Action(LOOK),
                Observation(text),
                Action(action),
            ],
        )?;
    }
    record(
        &brain,
        "unfinished",
        &[
            Observation("ready"),
            Action(LOOK),
            Observation("blue parcel"),
        ],
    )?;
    record(
        &brain,
        "other-step",
        &[Observation("blue parcel"), Action(X)],
    )?;
    for config in [
        WorkflowConfig::default(),
        WorkflowConfig {
            ranking: WorkflowRanking::Distinctive,
            ..Default::default()
        },
        WorkflowConfig::latest_action(),
    ] {
        let index = brain.workflow_index_with(Public, &live(), NOTE, ACT, config)?;
        let mut cursor = index.cursor();
        assert!(cursor.explain("apple-3").is_none());
        cursor.extend(&[
            Observation("ready"),
            Action(LOOK),
            Observation("blue parcel rejected"),
        ])?;
        let evidence = cursor.snapshot();
        let past = evidence.compare().unwrap();
        assert_eq!(past.episodes, 4);
        assert_eq!(past.unfinished.len(), 1);
        for branch in &past.branches {
            for row in &branch.witnesses {
                let key = &row.next.memory.key;
                let cues = evidence.explain(key).unwrap();
                assert_eq!(cursor.explain(key).unwrap(), cues);
                assert!(cues
                    .windows(2)
                    .all(|p| p[0].contribution >= p[1].contribution));
                assert!(
                    (cues.iter().map(|c| c.contribution).sum::<f64>() - row.similarity).abs()
                        < 1e-12
                );
            }
        }
        let cues = evidence.explain("apple-3").unwrap();
        let cue = cues
            .iter()
            .find(|c| c.field == WorkflowField::SinceAction && c.terms == ["blue", "parcel"])
            .unwrap();
        assert_eq!((cue.episodes, cue.following), (3, 1));
        assert!(evidence.explain("hidden-3").is_none());
        assert!(evidence.explain("other-step-1").is_none());
        cursor.observe(Action(X))?;
        assert!(cursor.explain("apple-3").is_none());
        assert_eq!(evidence.explain("apple-3").unwrap(), cues);
    }
    Ok(())
}

fn projection_history(
    brain: &Brain,
    reversed: bool,
    later: &str,
) -> anyhow::Result<spectral::WorkflowIndex> {
    let mut cases = vec![
        (
            "hidden",
            vec![Action(LOOK), Observation(TEXT), Action("private")],
        ),
        (
            "a",
            vec![Action("open"), Action(LOOK), Observation(TEXT), Action(X)],
        ),
        (
            "b",
            vec![Action("start"), Action(LOOK), Observation(OTHER), Action(Y)],
        ),
        (
            "c",
            vec![Action("start"), Action(LOOK), Observation(OTHER), Action(Y)],
        ),
        ("d", vec![Action(LOOK), Observation(OTHER), Action(Y)]),
        ("e", vec![Action(LOOK), Observation("a cracked lid")]),
        ("f", vec![Action(LOOK), Action("repeat")]),
    ];
    if reversed {
        cases.reverse();
    }
    for (id, mut steps) in cases {
        if id != "e" {
            steps.extend([Observation(later), Action(later)]);
        }
        record(brain, id, &steps)?;
    }
    Ok(brain.workflow_index_with(
        Public,
        &live(),
        NOTE,
        ACT,
        spectral::WorkflowConfig::projected(),
    )?)
}

#[test]
fn projections_retain_the_majority_and_sum_to_the_exposed_case_influences() -> anyhow::Result<()> {
    use spectral::{RenderOptions, TurnRequest};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let index = projection_history(&brain, false, "zzz")?;
    let query = [Action("open"), Action(LOOK), Observation(TEXT)];
    let mut cursor = index.cursor();
    assert!(cursor.influences().is_none());
    cursor.extend(&query)?;
    let snapshot = cursor.snapshot();
    let result = cursor.compare().unwrap();
    assert_eq!(result.episodes, 6);
    assert_eq!(result.unfinished.len(), 1);
    assert_eq!(result.leading().unwrap().action, X);
    let influences = cursor.influences().unwrap();
    assert_eq!(influences.len(), 6);
    assert_eq!(influences, snapshot.influences().unwrap());
    assert!(influences.iter().any(|c| c.coefficient < 0.0));
    let sum = |label: Option<&str>| {
        influences
            .iter()
            .filter(|c| c.next.map(|m| m.memory.content.as_str()) == label)
            .map(|c| c.coefficient)
            .sum::<f64>()
    };
    for b in &result.branches {
        assert!((sum(Some(b.action)) - b.projection.unwrap()).abs() < 1e-9);
        assert!((b.witnesses.iter().map(|w| w.weight).sum::<f64>() - b.weight).abs() < 1e-12);
        assert!((0.0..=1.0).contains(&b.ranking_score));
        assert_ne!(b.action, "private");
    }
    assert!((sum(None) - result.unfinished_projection.unwrap()).abs() < 1e-9);
    let zero = result
        .branches
        .iter()
        .find(|b| b.action == "repeat")
        .unwrap();
    assert_eq!((zero.weight, zero.ranking_score), (0.0, 0.0));
    let plain = brain.workflow_index_with(
        Public,
        &live(),
        NOTE,
        ACT,
        spectral::WorkflowConfig::latest_action(),
    )?;
    let direct = plain.compare(&query)?.unwrap();
    assert_eq!(
        direct.majority().map(|b| b.action),
        result.majority().map(|b| b.action)
    );
    assert_eq!(direct.unfinished_weight, result.unfinished_weight);
    for b in &direct.branches {
        let adjusted = result
            .branches
            .iter()
            .find(|s| s.action == b.action)
            .unwrap();
        assert_eq!(b.witnesses, adjusted.witnesses);
        assert_eq!(b.weight, adjusted.weight);
        assert_eq!(b.weight, b.ranking_score);
        assert!(b.projection.is_none());
    }
    let request = TurnRequest::query("unrelatedword", Public).with_context(live());
    let read = brain
        .prepare_turn(&request)
        .with_workflow(&cursor)
        .deliver()?;
    assert_eq!(read.workflow().unwrap(), result);
    assert_eq!(
        read.workflow.as_ref().unwrap().influences().unwrap(),
        influences
    );
    assert!(read
        .render_evidence_pack(&RenderOptions::published())
        .contains("signed projection"));
    assert!(!read.turn.receipt.delivered_key("a-3"));
    cursor.observe(Action(X))?;
    assert!(cursor.influences().is_none());
    assert_eq!(snapshot.compare().unwrap(), result);
    Ok(())
}

#[test]
fn future_entries_and_write_order_do_not_reweight_a_projection() -> anyhow::Result<()> {
    let left = TempDir::new()?;
    let right = TempDir::new()?;
    let a = projection_history(&Brain::open(left.path())?, false, "aaa")?;
    let b = projection_history(&Brain::open(right.path())?, true, "zzz")?;
    for query in [
        vec![Action("open"), Action(LOOK), Observation("aaa zzz invoice")],
        vec![Action("start"), Action(LOOK)],
        vec![Action(LOOK), Observation(TEXT)],
    ] {
        let mut ac = a.cursor();
        let mut bc = b.cursor();
        ac.extend(&query)?;
        bc.extend(&query)?;
        assert_eq!(ac.compare(), bc.compare());
        assert_eq!(ac.influences(), bc.influences());
    }
    Ok(())
}

#[test]
fn projected_ties_and_empty_observations_cannot_invent_precedence() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..18 {
        record(
            &brain,
            &format!("case{i}"),
            &[Observation(TEXT), Action(if i % 2 == 0 { X } else { Y })],
        )?;
    }
    let idx = brain.workflow_index_with(
        Public,
        &live(),
        NOTE,
        ACT,
        spectral::WorkflowConfig::projected(),
    )?;
    let tie = idx.compare(&[Observation(TEXT)])?.unwrap();
    assert!(tie.leading().is_none());
    assert!(tie.majority().is_none());
    let mut cursor = idx.cursor();
    cursor.observe(Observation("unrelatedword"))?;
    let none = cursor.compare().unwrap();
    assert!(none.counts_only && none.leading().is_none());
    assert!(cursor.influences().is_none());
    assert!(none.branches.iter().all(|b| b.projection.is_none()));
    Ok(())
}

#[test]
fn a_labeled_stream_keeps_the_last_reading_of_each_instrument() -> anyhow::Result<()> {
    use spectral::{WorkflowConfig, WorkflowField};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let amber = Observation("Sensor: amber");
    let blue = Observation("Sensor: blue");
    let permit = Observation("Gate-2: closed");
    let check = Action(LOOK);
    let cold = [amber, blue, permit, check];
    let warm = [blue, amber, permit, check];
    for (id, seen, next) in [
        ("a", cold, X),
        ("b", warm, Y),
        ("hidden", cold, Y),
        ("boundary", warm, X),
    ] {
        let mut all = seen.to_vec();
        all.push(Action(next));
        record(&brain, id, &all)?;
    }
    let ordinary =
        brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::projected())?;
    assert!(ordinary.compare(&cold)?.unwrap().leading().is_none());
    let index = brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::labeled())?;
    for (events, want, key, color, other) in [
        (cold, X, "a-4", "blue", "amber"),
        (warm, Y, "b-4", "amber", "blue"),
    ] {
        let full = index.compare(&events)?.unwrap();
        assert_eq!(full.episodes, 2);
        assert_eq!(full.leading().unwrap().action, want);
        assert!(full.majority().is_none());
        for split in 0..=events.len() {
            let mut cursor = index.cursor();
            assert!(cursor.extend(&events[..split])?);
            assert!(cursor.extend(&events[split..])?);
            assert_eq!(cursor.compare().as_ref(), Some(&full));
            let snap = cursor.snapshot();
            let terms = snap.explain(key).unwrap();
            let present = |word: &str| {
                terms
                    .iter()
                    .any(|t| t.field == WorkflowField::LastPerLabel && t.terms == [word])
            };
            assert!(
                present(color) && present("close") && !present(other),
                "{terms:?}"
            );
            let sim = full.leading().unwrap().witnesses[0].similarity;
            assert!((terms.iter().map(|c| c.contribution).sum::<f64>() - sim).abs() < 1e-12);
            assert!(cursor.observe(Observation("Sensor: unseenunique"))?);
            assert!(!cursor
                .explain(key)
                .unwrap()
                .iter()
                .any(|c| c.field == WorkflowField::LastPerLabel && c.terms == [color]));
            assert_eq!(snap.compare().as_ref(), Some(&full));
        }
    }
    Ok(())
}

#[test]
fn ordinary_lines_and_urls_do_not_enable_label_comparison() -> anyhow::Result<()> {
    use spectral::{WorkflowConfig, WorkflowField};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let long = format!("{}: reading", "x".repeat(65));
    let events = [
        Observation("look:here"),
        Observation("https://text"),
        Observation("02:20 clock"),
        Observation("2-way: output"),
        Observation("two words: readings"),
        Observation("blank:   "),
        Observation(&long),
        Action(LOOK),
    ];
    let mut log = events.to_vec();
    log.push(Action(X));
    record(&brain, "a", &log)?;
    record(
        &brain,
        "b",
        &[Observation("other status"), Action(LOOK), Action(Y)],
    )?;
    let base =
        brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::projected())?;
    let aware = brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::labeled())?;
    let mut expected = base.compare(&events)?.unwrap();
    expected.config = WorkflowConfig::labeled();
    let mut cursor = aware.cursor();
    cursor.extend(&events)?;
    assert_eq!(cursor.compare(), Some(expected));
    assert!(cursor
        .explain("a-8")
        .unwrap()
        .iter()
        .all(|c| c.field != WorkflowField::LastPerLabel));
    Ok(())
}

#[test]
fn a_close_runner_up_withholds_the_leader_and_keeps_the_alternatives() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    // Five runs returned the parcel after this complaint and four checked
    // the invoice. One unrelated run has a single recorded continuation.
    for i in 0..9 {
        record(
            &brain,
            &format!("close{i}"),
            &[Observation(TEXT), Action(if i < 5 { X } else { Y })],
        )?;
    }
    record(
        &brain,
        "single",
        &[Action(LOOK), Observation(OTHER), Action(Y)],
    )?;
    let index = brain.workflow_index(Public, &live(), NOTE, ACT)?;

    let close = index.compare(&[Observation(TEXT)])?.unwrap();
    let leader = close.leading().expect("five against four has a leader");
    assert_eq!(leader.action, X);
    let share = close.runner_up_share().unwrap();
    assert!((share - 0.8).abs() < 1e-9, "four of five, got {share}");
    // The same evidence either names the leader or withholds it. Nothing
    // else about the comparison changes with the caller's threshold.
    assert_eq!(close.decisive(1.0), Some(leader));
    assert_eq!(close.decisive(0.8 + 1e-9), Some(leader));
    assert!(close.decisive(0.5).is_none());
    assert!(close.decisive(f64::NAN).is_none());
    // The unrelated run's first action is listed without support. It can
    // never stand in as the runner-up.
    let supported: Vec<_> = close.branches.iter().filter(|b| b.weight > 0.0).collect();
    assert_eq!(supported.len(), 2);
    assert_eq!(supported[1].action, Y);
    assert_eq!(supported[1].witnesses.len(), 4);
    assert!(close
        .branches
        .iter()
        .any(|b| b.action == LOOK && b.weight == 0.0));

    // With one recorded continuation there is no runner-up to weigh.
    let alone = index.compare(&[Action(LOOK), Observation(OTHER)])?.unwrap();
    assert_eq!(alone.leading().map(|b| b.action), Some(Y));
    assert_eq!(alone.runner_up_share(), Some(0.0));
    assert!(alone.decisive(0.0).is_some());

    // No leader means no share, whatever the threshold.
    let tied = TempDir::new()?;
    let even = Brain::open(tied.path())?;
    for i in 0..4 {
        record(
            &even,
            &format!("even{i}"),
            &[Observation(TEXT), Action(if i % 2 == 0 { X } else { Y })],
        )?;
    }
    let level = even.workflow_index(Public, &live(), NOTE, ACT)?;
    let tie = level.compare(&[Observation(TEXT)])?.unwrap();
    assert!(tie.leading().is_none());
    assert!(tie.runner_up_share().is_none());
    assert!(tie.decisive(1.0).is_none());
    Ok(())
}

#[test]
fn indexed_cues_only_explain_completed_visible_cases_at_the_current_action() -> anyhow::Result<()> {
    use spectral::WorkflowConfig;
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    // The start and LOOK each have more than 64 visible cases. Every Y
    // here ends a workflow. None of those terminal offsets has a next key.
    for i in (0..66).rev() {
        let run = [
            Observation(TEXT),
            Action(LOOK),
            Observation(OTHER),
            Action(if i == 23 { X } else { Y }),
        ];
        record(
            &brain,
            &format!("r{i}"),
            &run[..if i == 13 { 3 } else { 4 }],
        )?;
    }
    record(
        &brain,
        "hidden",
        &[
            Observation(TEXT),
            Action(LOOK),
            Observation(OTHER),
            Action(X),
        ],
    )?;
    let index = brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::labeled())?;
    let mut cursor = index.cursor();
    cursor.observe(Observation(TEXT))?;
    let start = cursor.snapshot();
    assert!(start.explain("r13-1").is_some());
    assert!(start.explain("r0-3").is_none());
    cursor.extend(&[Action(LOOK), Observation(OTHER)])?;
    let after = cursor.snapshot();
    let answer = after.compare().unwrap();
    assert_eq!(answer.episodes, 66);
    assert_eq!(answer.unfinished.len(), 1);
    let branch = answer.leading().unwrap();
    assert_eq!(branch.witnesses.len(), 64);
    let rare = after.explain("r23-3").unwrap();
    assert!(!rare.is_empty());
    assert!(rare
        .iter()
        .all(|cue| cue.episodes == 66 && cue.following == 1));
    for witness in &branch.witnesses {
        let key = &witness.next.memory.key;
        let cues = after.explain(key).unwrap();
        assert_eq!(Some(&cues), cursor.explain(key).as_ref());
        assert!(cues
            .iter()
            .all(|cue| cue.episodes == 66 && cue.following == 64));
        assert!(
            (cues.iter().map(|cue| cue.contribution).sum::<f64>() - witness.similarity).abs()
                < 1e-9
        );
    }
    for key in ["", "hidden-3", "r0-1", "r13-2", "r13-3", "r2-30", "zz"] {
        assert!(after.explain(key).is_none(), "{key}");
    }
    cursor.observe(Action(Y))?;
    assert!(cursor.explain("r0-3").is_none());
    assert!(after.explain("r0-3").is_some());
    assert!(start.explain("r0-1").is_some());
    Ok(())
}

#[test]
fn return_evidence_uses_the_first_whole_path_and_preserves_dissent() -> anyhow::Result<()> {
    use spectral::{TurnRequest, WorkflowConfig};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    // The first Y has a different past. Only the later Y matches LOOK -> Y.
    record(
        &brain,
        "later",
        &[
            Action(Y),
            Action(X),
            Action(LOOK),
            Observation(TEXT),
            Action(Y),
            Observation(OTHER),
            Action(LOOK),
        ],
    )?;
    // Looking ahead for a favorable result would wrongly count a second return.
    record(
        &brain,
        "loop",
        &[
            Action(LOOK),
            Action(Y),
            Action(X),
            Action(LOOK),
            Action(Y),
            Action(LOOK),
        ],
    )?;
    record(
        &brain,
        "open",
        &[Action(LOOK), Action(Y), Observation(TEXT)],
    )?;
    for name in ["hidden", "boundary", "outside", "tie"] {
        record(&brain, name, &[Action(LOOK), Action(Y), Action(LOOK)])?;
    }
    drop(brain);
    let brain = Brain::open(dir.path())?;
    let index = brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::labeled())?;
    let mut cursor = index.cursor();
    assert!(cursor.return_path(LOOK).is_none());
    cursor.extend(&[
        Action(LOOK),
        Action(X),
        Action(LOOK),
        Action(Y),
        Observation("other"),
    ])?;
    let original = cursor.compare();
    let frozen = cursor.snapshot();
    let result = cursor.return_path(LOOK).unwrap();
    assert_eq!(
        (
            result.span,
            result.returning(),
            result.unfinished(),
            result.episodes()
        ),
        (2, 1, 1, 3)
    );
    let mut first = Vec::new();
    for w in result.witnesses() {
        let key = w.prior[0].memory.key.as_str();
        first.push(key);
        let next = w.next.map(|r| r.memory.key.as_str());
        match key {
            "later-2" => {
                assert_eq!(next, Some("later-6"));
                assert_eq!(w.prior.len(), 4);
                assert_eq!(w.prior.last().unwrap().memory.content, OTHER);
            }
            "loop-0" => assert_eq!(next, Some("loop-2")),
            "open-0" => {
                assert_eq!(next, None);
                assert_eq!(w.prior.last().unwrap().memory.content, TEXT);
            }
            _ => panic!("out of scope"),
        }
    }
    first.sort_unstable();
    assert_eq!(first, ["later-2", "loop-0", "open-0"]);
    assert_eq!(cursor.compare(), original);
    assert!(cursor.return_path(Y).is_none());
    assert!(cursor.return_path("Read record").is_none());
    let req = TurnRequest::query("quartz", Public).with_context(live());
    let plan = brain.prepare_turn(&req).with_workflow(&cursor);
    assert!(!cursor.observe(Action("unknown"))?);
    assert!(cursor.return_path(LOOK).is_none());
    assert!(cursor.snapshot().return_path(LOOK).is_none());
    let turn = plan.deliver()?;
    let delivered = turn.workflow_return(LOOK).unwrap();
    assert!(delivered.witnesses().eq(result.witnesses()));
    assert!(delivered
        .witnesses()
        .eq(frozen.return_path(LOOK).unwrap().witnesses()));
    assert!(!turn.turn.receipt.delivered_key("later-6"));
    let from_start = brain.workflow_index(Public, &live(), NOTE, ACT)?;
    let mut cursor = from_start.cursor();
    assert!(cursor.extend(&[Action(LOOK), Action(Y)])?);
    let exact = cursor.snapshot();
    assert!(exact.return_path(LOOK).is_none());
    Ok(())
}

#[test]
fn adjacent_pairs_alone_cannot_prove_a_return_or_bridge_an_edit() -> anyhow::Result<()> {
    use spectral::{TurnRequest, WorkflowConfig};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    record(&brain, "one", &[Action(LOOK), Action(X), Action(LOOK)])?;
    record(&brain, "two", &[Action(X), Action(Y), Action(LOOK)])?;
    record(
        &brain,
        "three",
        &[Action(LOOK), Action(X), Action(Y), Action(LOOK)],
    )?;
    let build =
        || brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::latest_action());
    let index = build()?;
    let events = [Action(LOOK), Action(X), Action(Y)];
    let mut cursor = index.cursor();
    cursor.extend(&events)?;
    let hit = cursor.return_path(LOOK).unwrap();
    assert_eq!((hit.returning(), hit.span, hit.episodes()), (1, 3, 1));
    let req = TurnRequest::query("quartz", Public).with_context(live());
    let pending = brain.prepare_turn(&req).with_workflow(&cursor);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET episode_id='changed' WHERE key='three-1'",
        [],
    )?;
    assert!(pending.deliver().is_err());
    let fresh = build()?;
    let mut cursor = fresh.cursor();
    assert!(cursor.extend(&events)?);
    assert_eq!(cursor.return_path(LOOK).unwrap().episodes(), 0);
    assert_eq!(cursor.return_path(X).unwrap().returning(), 0);
    assert!(!cursor.observe(Observation(" "))?);
    assert!(cursor.return_path(LOOK).is_none());
    Ok(())
}

#[test]
fn indexed_return_witnesses_match_an_exhaustive_scan_of_short_loops() -> anyhow::Result<()> {
    use spectral::WorkflowConfig;
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let names = [LOOK, X, Y];
    let runs: Vec<Vec<_>> = (0..81)
        .map(|mut n| {
            (0..4)
                .map(|_| {
                    let action = names[n % 3];
                    n /= 3;
                    action
                })
                .collect()
        })
        .collect();
    let events = |run: &[&'static str]| run.iter().map(|&a| Action(a)).collect::<Vec<_>>();
    for (i, run) in runs.iter().enumerate() {
        record(&brain, &format!("r{i}"), &events(run))?;
    }
    let index =
        brain.workflow_index_with(Public, &live(), NOTE, ACT, WorkflowConfig::latest_action())?;
    for run in &runs {
        let mut cursor = index.cursor();
        assert!(cursor.extend(&events(run))?);
        for name in names {
            let hit = cursor.return_path(name);
            let Some(i) = run
                .iter()
                .rposition(|&a| a == name && run.last() != Some(&name))
            else {
                assert!(hit.is_none());
                continue;
            };
            let path = &run[i..];
            let mut expected = Vec::new();
            let mut returning = 0;
            let mut unfinished = 0;
            for (id, other) in runs.iter().enumerate() {
                if let Some(pos) = other.windows(path.len()).position(|w| w == path) {
                    let next = other.get(pos + path.len());
                    returning += usize::from(next == Some(&name));
                    unfinished += usize::from(next.is_none());
                    expected.push((format!("r{id}-{pos}"), next.copied()));
                }
            }
            let hit = hit.unwrap();
            assert_eq!(hit.span, path.len());
            assert_eq!(hit.episodes(), expected.len());
            assert_eq!((hit.returning(), hit.unfinished()), (returning, unfinished));
            let mut actual: Vec<_> = hit
                .witnesses()
                .map(|w| {
                    (
                        w.prior[0].memory.key.clone(),
                        w.next.map(|r| r.memory.content.as_str()),
                    )
                })
                .collect();
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected);
        }
    }
    Ok(())
}
