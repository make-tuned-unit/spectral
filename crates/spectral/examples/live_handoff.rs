//! cargo run -p spectral --example live_handoff
//! One restarted agent asks for its manual and compares independent logs.
use chrono::{Duration, Utc};
use spectral::{
    ArchivistConfig, Brain, HarmonyConfig, MemoryOutcome, RecognitionContext, RememberOpts,
    ReplayLocation, TurnRequest,
    Visibility::Team,
    WorkflowConfig,
    WorkflowEvent::{Action, Observation},
};

const START: &str = "Worker: Export started";
const CHECK: &str = "Read destination";
const STOP: &str = "Worker: Transfer paused";

fn main() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let past = Utc::now() - Duration::days(10);
    {
        let brain = Brain::open(root.path())?;
        for (day, target, next) in [
            (1, "Staging", Some("Inspect the lease")),
            (2, "Staging", Some("Inspect the lease")),
            (3, "Archive", Some("Review the quota")),
            (4, "Scratch", None),
        ] {
            let log = [START, CHECK, target, STOP];
            for (i, text) in log.into_iter().chain(next).enumerate() {
                brain.remember_with(
                    &format!("run-{day}-{i}"),
                    text,
                    RememberOpts {
                        episode_id: Some(format!("day-{day}")),
                        visibility: Team,
                        created_at: Some(past + Duration::days(day) + Duration::seconds(i as i64)),
                        wing: Some(if matches!(i, 1 | 4) { "act" } else { "observe" }.into()),
                        ..Default::default()
                    },
                )?;
            }
        }
        brain.remember(
            "guide",
            "Checkpoint manual. Check the destination in the separate audit log.",
            Team,
        )?;
    }

    let brain = Brain::open(root.path())?;
    let ctx = RecognitionContext::empty().with_session("today");
    let mut stream = brain.routine_tracker(Team, &ctx)?;
    let index =
        brain.workflow_index_with(Team, &ctx, "observe", "act", WorkflowConfig::projected())?;
    let mut flow = index.cursor();
    // These three events were independently observed. The destination is missing.
    let seen = [START, CHECK, STOP];
    for (text, wing) in seen.into_iter().zip(["observe", "act", "observe"]) {
        stream.observe(text, wing, ctx.now);
        flow.observe(if wing == "act" {
            Action(text)
        } else {
            Observation(text)
        })?;
    }

    let req = TurnRequest::query("checkpoint manual", Team)
        .with_observations(&seen)
        .with_context(ctx.clone());
    let answer = brain
        .prepare_turn(&req)
        .with_harmony_kept(HarmonyConfig::full(), 1, 1024)
        .with_history()
        .with_routine(&stream, 3, 1)
        .with_workflow(&flow)
        .deliver()?;

    let recorded = answer.workflow().expect("previous decisions");
    assert_eq!((recorded.episodes, recorded.unfinished.len()), (4, 1));
    assert!(recorded.majority().is_none());
    for branch in &recorded.branches {
        println!(
            "{} of {} earlier runs recorded {:?}.",
            branch.witnesses.len(),
            recorded.episodes,
            branch.action
        );
    }
    println!("One run ended without a recorded next action.");
    // Check the original, independently observed inputs before consulting
    // the manual. All four runs still fit if the destination is missing.
    assert_eq!(answer.workflow_replay(0).unwrap().episodes(), 0);
    let window = recorded.replay(&seen, 1).unwrap();
    assert_eq!(window.episodes(), 4);
    assert!(window.majority().is_none());
    println!("{}", answer.render_handoff(&Default::default(), 1).unwrap());

    let frozen = answer.routine.as_ref().unwrap();
    assert!(matches!(
        frozen.replay_location(),
        Some(ReplayLocation::Ambiguous(_))
    ));
    let paths = frozen.replay().unwrap();
    assert_eq!(answer.replay(1).as_ref(), Some(&paths));
    let ask = paths.next_check().unwrap();
    println!("Check {} record back in the audit log.", ask.steps_back);
    // The caller consulted the delivered manual and an independent log.
    // A proposed branch must never supply this confirmation.
    let audit = [START, CHECK, "Archive", STOP];
    let answer_from_log = audit[audit.len() - 1 - ask.steps_back];
    let one = paths
        .confirm_prior(ask.steps_back, answer_from_log)
        .unwrap();
    let prior = &one.unique_path().unwrap().following()[0];
    assert_eq!(prior.key, "run-3-4");
    let checked = recorded.replay(&audit, 0).unwrap();
    assert_eq!(checked.episodes(), 1);
    assert!(checked.majority().is_none());
    assert_eq!(checked.branches[0].witnesses[0].next.memory, *prior);
    println!(
        "For {answer_from_log:?}, {:?} came next in record {:?}.",
        prior.content, prior.key
    );
    println!("This tells us what someone did. We still need evidence that it worked.");

    let receipt = &answer.turn.receipt;
    assert!(receipt.delivered_key("guide"));
    assert!(!receipt.delivered_key(&prior.key));
    brain.record_turn_outcome(receipt, &[("guide", MemoryOutcome::Used)])?;
    let report = brain.maintenance_report(Team, &ctx, &ArchivistConfig::default())?;
    println!(
        "{} visible records. Only the manual received use credit.",
        report.memory_count
    );
    Ok(())
}
