//! cargo run --release -p spectral --example recognition_map -- 256 64
//! Compare the same live turn with a separate versus shared routine catalogue.
//! Each sample includes a synchronous delivery and inspection of the answers.
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use spectral::{
    Brain, HarmonyConfig, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::Team,
    WorkflowConfig,
    WorkflowEvent::{Action, Observation},
};
use std::time::Instant;

fn run(i: usize) -> [String; 5] {
    [
        format!("Worker requested export for tenant {i}"),
        format!("Read destination number {i}"),
        format!("Archive volume {} mounted", i % 7),
        format!("Worker paused transfer of object {i}"),
        [
            "Inspect staging lease",
            "Review archive quota",
            "Check backup replica",
        ][i % 3]
            .into(),
    ]
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let runs: usize = args.next().unwrap_or_else(|| "256".into()).parse()?;
    let rounds: usize = args.next().unwrap_or_else(|| "64".into()).parse()?;
    ensure!(
        runs >= 3 && rounds >= 8 && args.next().is_none(),
        "expected [runs >= 3] [samples >= 8]"
    );
    let root = tempfile::tempdir()?;
    let now = "2026-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    {
        let brain = Brain::open(root.path())?;
        for i in 0..runs {
            for (k, text) in run(i).iter().enumerate() {
                brain.remember_with(
                    &format!("m{i:05}-{k}"),
                    text,
                    RememberOpts {
                        visibility: Team,
                        wing: Some(if k == 1 || k == 4 { "act" } else { "observe" }.into()),
                        episode_id: Some(format!("run{i:05}")),
                        created_at: Some(now - Duration::seconds((runs * 5 - i * 5 - k) as i64)),
                        ..Default::default()
                    },
                )?;
            }
        }
    }

    let brain = Brain::open(root.path())?;
    let ctx = RecognitionContext::empty()
        .with_now(now)
        .with_session("today");
    let start = Instant::now();
    let mut tracker = brain.routine_tracker(Team, &ctx)?;
    let index =
        brain.workflow_index_with(Team, &ctx, "observe", "act", WorkflowConfig::projected())?;
    println!(
        "{} records, tracker and workflow setup {:?}",
        runs * 5,
        start.elapsed()
    );
    let mut samples = [Vec::new(), Vec::new()];
    for i in 0..rounds + 8 {
        let texts = run((i * 37) % runs);
        // The volume observation is missing. The turn must locate a gap.
        let seen = [texts[0].as_str(), &texts[1], &texts[3]];
        let context = ctx.clone().with_now(now + Duration::milliseconds(i as i64));
        let mut flow = index.cursor();
        for (k, text) in seen.iter().enumerate() {
            tracker.observe(text, if k == 1 { "act" } else { "observe" }, context.now);
            flow.observe(if k == 1 {
                Action(text)
            } else {
                Observation(text)
            })?;
        }
        let query = [
            "what to inspect on staging",
            "archive quota",
            "inspect replica",
        ][i % 3];
        let req = TurnRequest::query(query, Team)
            .with_context(context.clone())
            .with_observations(&seen);
        let mut measure = |shared: bool| -> Result<_> {
            let started = Instant::now();
            let plan = brain
                .prepare_turn(&req)
                .with_graph()
                .with_ledger_outcomes()
                .with_dialogue(8, 4000)
                .with_structural_analogies(3)
                .with_workflow(&flow)
                .with_situated_harmony(None, HarmonyConfig::full(), 8, 4000);
            let (answer, separate) = if shared {
                (plan.with_routine(&tracker, 3, 1).deliver()?, None)
            } else {
                // Control on this isolated brain. Verify the same endpoints
                // and inspect the stream separately from the turn.
                if i > 0 {
                    brain.verify_routine(&tracker, Team, &ctx)?;
                }
                brain.verify_routine(&tracker, Team, &context)?;
                let frozen = tracker.snapshot(3, 1)?;
                (plan.deliver()?, Some(frozen))
            };
            let exact = answer.episodes().unwrap();
            let patterns = answer.pattern_episodes().unwrap();
            let map = answer.recognition_map(1).unwrap();
            let location = answer
                .routine
                .as_ref()
                .or(separate.as_ref())
                .unwrap()
                .replay_location();
            let workflow = answer.workflow();
            let elapsed = started.elapsed().as_micros();
            if i >= 8 {
                samples[usize::from(shared)].push(elapsed);
            }
            ensure!(patterns.cue.episodes() == runs && exact.cue.episodes() == 1);
            ensure!(map.replay.unique_path().is_some() && location.is_some() && workflow.is_some());
            ensure!(map.observations.iter().all(|p| p.fixed.is_some()));
            Ok(answer)
        };
        // Swap which arm goes first. Equality checks stay outside the timer.
        let a = measure(i % 2 == 0)?;
        let b = measure(i % 2 != 0)?;
        ensure!(a.turn.receipt.delivery_digest == b.turn.receipt.delivery_digest);
        ensure!(a.harmony == b.harmony && a.harmony_telemetry == b.harmony_telemetry);
        ensure!(a.episodes() == b.episodes() && a.pattern_episodes() == b.pattern_episodes());
        ensure!(a.replay(1) == b.replay(1) && a.workflow() == b.workflow());
        ensure!(a.recognition_map(1).unwrap().agreement == b.recognition_map(1).unwrap().agreement);
        ensure!(
            serde_json::to_vec(&a.turn.recognition)? == serde_json::to_vec(&b.turn.recognition)?
        );
    }
    for (label, mut times) in ["separate", "shared"].into_iter().zip(samples) {
        times.sort_unstable();
        println!(
            "{label} {rounds} samples, median {} us, p95 {} us",
            times[rounds / 2],
            times[(rounds * 95).div_ceil(100) - 1]
        );
    }
    Ok(())
}
