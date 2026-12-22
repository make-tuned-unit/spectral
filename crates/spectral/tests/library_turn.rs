//! End-to-end rehearsal on a real local brain. One observation stream,
//! one evidence budget and one receipt across a restart.
use chrono::{Duration, Utc};
use rusqlite::Connection;
use spectral::{
    ArchivistConfig, Brain, HarmonyConfig, MemoryOutcome, RecognitionContext, RememberOpts,
    RenderOptions, TurnRequest,
    Visibility::{Private, Public},
    WorkflowConfig,
    WorkflowEvent::{Action, Observation},
};
use tempfile::TempDir;

const START: &str = "User: The tray jammed during alignment.";
const CHECK: &str = "Assistant: Mark inspected the interlock.";
const STOP: &str =
    "User: We decided against automatic restarts because pressure caused cracked lenses.";
const STEPS: &[&str] = &[START, CHECK, STOP];
const FOLLOW: &str = "Assistant: Schedule a manual inspection.";
const GUIDE: &str = "User: The copper latch checklist requires an inspection.";
const HIDDEN: &str = "mauve729private";

fn open(dir: &TempDir) -> Result<Brain, spectral::Error> {
    Brain::builder()
        .data_dir(dir.path())
        .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
        .spectrogram(cfg!(feature = "spectrogram-legacy"))
        .build()
}

#[test]
fn one_restart_one_turn_one_receipt() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = open(&dir)?;
    let past = Utc::now() - Duration::days(1);
    let note = "observed";
    let act = "operations";
    for (episode, next) in [
        ("one", Some(FOLLOW)),
        ("two", Some(FOLLOW)),
        ("exception", Some("Assistant: Send the tray for service.")),
        ("unfinished", None),
        ("private", Some(HIDDEN)),
        ("live", Some("Assistant: Do not replay the active case.")),
    ] {
        for (i, &content) in STEPS.iter().chain(next.iter()).enumerate() {
            let result = brain.remember_with(
                &format!("{episode}-{i}"),
                content,
                RememberOpts {
                    visibility: if episode == "private" {
                        Private
                    } else {
                        Public
                    },
                    episode_id: Some(episode.into()),
                    created_at: Some(past + Duration::seconds(i as i64)),
                    wing: Some(if i % 2 == 0 { note } else { act }.into()),
                    ..Default::default()
                },
            )?;
            assert!(
                result.derivation_warnings.is_empty(),
                "{:?}",
                result.derivation_warnings
            );
        }
    }
    brain.remember("guide", GUIDE, Public)?;
    brain.remember(
        "analogy",
        "We decided against express delivery because vibrations caused damaged shipments.",
        Public,
    )?;
    brain.assert("Mark", "studies", "Library", 0.9, Public)?;
    brain.assert("Mark", "knows", "Carol", 0.9, Private)?;
    for session in ["prior-1", "prior-2"] {
        let req = TurnRequest::query("copper latch checklist", Public)
            .with_observations(STEPS)
            .with_context(RecognitionContext::empty().with_session(session));
        let old = brain.turn_in_situation(&req)?;
        assert!(old.receipt.delivered_key("guide"));
        brain.record_turn_outcome(&old.receipt, &[("guide", MemoryOutcome::Used)])?;
    }
    drop(brain);

    let brain = open(&dir)?;
    let ctx = RecognitionContext::empty().with_session("live");
    let count = || -> anyhow::Result<i64> {
        let conn = Connection::open(dir.path().join("memory.db"))?;
        Ok(conn.query_row("SELECT COUNT(*) FROM turn_events", [], |r| r.get(0))?)
    };
    let previous = count()?;
    let config = ArchivistConfig::default();
    let before = brain.maintenance_report(Public, &ctx, &config)?;
    assert_eq!(before.memory_count, 17);
    let index =
        brain.workflow_index_with(Public, &ctx, note, act, WorkflowConfig::latest_action())?;
    let mut cursor = index.cursor();
    for event in [Observation(START), Action(CHECK), Observation(STOP)] {
        assert!(cursor.observe(event)?);
    }
    let expected = cursor.compare().unwrap();
    assert_eq!(expected.episodes, 4);
    assert_eq!(expected.unfinished.len(), 1);
    assert_eq!(expected.branches.len(), 2);
    assert_eq!(expected.leading().unwrap().action, FOLLOW);
    let mut stream = brain.routine_tracker(Public, &ctx)?;
    for (text, wing) in STEPS.iter().zip([note, act, note]) {
        stream.observe(text, wing, ctx.now);
    }
    let sources = brain.conversation_index(Public, &ctx)?;
    let req = TurnRequest::query("Mark", Public)
        .with_context(ctx.clone())
        .with_observations(STEPS);
    let plan = brain
        .prepare_turn(&req)
        .with_situated_harmony(Some(&sources), HarmonyConfig::user_exchanges(), 5, 2000)
        .with_workflow(&cursor)
        .with_routine(&stream, 3, 0)
        .with_ledger_outcomes()
        .with_graph()
        .with_structural_analogies(8);
    assert_eq!(count()?, previous);
    let got = plan.deliver()?;
    assert_eq!(count()?, previous + 1);
    assert_eq!(got.turn.recognition.len(), STEPS.len());
    assert_eq!(got.workflow().unwrap(), expected);
    let frozen = got.routine.as_ref().unwrap();
    assert!(matches!(
        frozen.replay_location(),
        Some(spectral::ReplayLocation::Ambiguous(_))
    ));
    let replay = frozen.replay().unwrap();
    assert_eq!(replay.episodes.len(), expected.episodes);
    assert_eq!(replay.majority(), None);
    assert_eq!(got.replay(0).as_ref(), Some(&replay));
    assert!(got.workflow.as_ref().unwrap().explain("one-3").is_some());
    let episodes = got.episodes().unwrap().sequence.unwrap();
    assert_eq!(episodes.episodes(), 4);
    let situation = got
        .prior_outcomes
        .iter()
        .find(|s| s.memory.key == "guide")
        .unwrap();
    assert_eq!(situation.used_sessions, 2);
    assert!(
        got.harmony
            .iter()
            .any(|h| h.key == "guide" && h.situation.is_some()),
        "{:?}",
        got.harmony
    );
    assert!(got.reused_conversation_index);
    assert!(
        got.harmony.iter().any(|h| h
            .exchange_witness
            .as_ref()
            .is_some_and(|hit| { hit.cues.iter().any(|c| c.reply_key.is_some()) })),
        "{:?}",
        got.harmony
    );
    assert!(got.analogies.iter().any(|a| a.memory.key == "analogy"));
    let graph = got.graph.as_ref().unwrap();
    assert_eq!(graph.triples.len(), 1);
    assert_eq!(graph.triples[0].predicate, "studies");
    let rendered = got.render_evidence_pack(&RenderOptions::published());
    assert!(!rendered.contains(HIDDEN) && !rendered.contains("Carol"));
    assert!(rendered.contains(FOLLOW));
    assert_eq!(count()?, previous + 1);
    assert_eq!(cursor.compare().unwrap(), expected);
    let receipt = &got.turn.receipt;
    assert!(receipt.delivered_key("guide"));
    for key in ["private-0", "live-0", "one-1", "one-3", "analogy"] {
        assert!(!receipt.delivered_key(key));
        assert!(brain
            .record_turn_outcome(receipt, &[(key, MemoryOutcome::Used)])
            .is_err());
    }
    brain.record_turn_outcome(receipt, &[("guide", MemoryOutcome::Used)])?;
    let after = brain.maintenance_report(Public, &ctx, &config)?;
    assert_eq!(serde_json::to_vec(&before)?, serde_json::to_vec(&after)?);
    assert_eq!(count()?, previous + 1);
    drop(brain);

    let brain = open(&dir)?;
    let req = TurnRequest::query("Mark", Public)
        .with_context(RecognitionContext::empty().with_session("next"))
        .with_observations(STEPS);
    let later = brain
        .prepare_turn(&req)
        .with_situated_harmony(None, HarmonyConfig::user_exchanges(), 5, 2000)
        .deliver()?;
    let prior = later
        .prior_outcomes
        .iter()
        .find(|source| source.memory.key == "guide")
        .unwrap();
    assert_eq!(prior.used_sessions, 3);
    Ok(())
}
