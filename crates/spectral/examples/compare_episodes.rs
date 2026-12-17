//! Run with cargo run -p spectral --example compare_episodes.
//! Reconstruct what followed a repeated alert without choosing a single past.
use chrono::{Duration, Utc};
use spectral::{Brain, Continuations, RecognitionContext, RememberOpts, Visibility};

fn show(label: &str, evidence: &Continuations<'_>) {
    println!(
        "{label} ({} steps, {} episodes)",
        evidence.matched_steps,
        evidence.episodes()
    );
    for branch in &evidence.branches {
        let sources = branch
            .witnesses
            .iter()
            .map(|w| w.next.key.as_str())
            .collect::<Vec<_>>();
        println!(
            "  {}  {} [{}]",
            sources.len(),
            branch.content,
            sources.join(", ")
        );
    }
    if let Some(common) = evidence.majority() {
        println!("  Majority  {}", common.content);
    } else {
        println!("  No majority");
    }
}

fn main() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let now = Utc::now();
    let context = RecognitionContext::empty()
        .with_session("today")
        .with_now(now);
    let cues = [
        "Opened the monthly ledger",
        "Wrote a draft to staging",
        "Export stopped at row 219",
    ];
    let other = [
        "Opened the annual archive",
        "Connected to remote storage",
        cues[2],
    ];
    for day in 1..=7 {
        let (steps, after) = match day {
            1..=4 => (other, "Renewed the storage credentials"),
            5..=6 => (cues, "Cleared a stale staging lock"),
            _ => (cues, "Rebuilt the staging folder"),
        };
        for (i, text) in steps.into_iter().chain([after]).enumerate() {
            brain.remember_with(
                &format!("day-{day}-step-{}", i + 1),
                text,
                RememberOpts {
                    episode_id: Some(format!("run-{day}")),
                    visibility: Visibility::Team,
                    created_at: Some(now - Duration::days(8 - day) + Duration::seconds(i as i64)),
                    ..Default::default()
                },
            )?;
        }
    }
    // Three exact histories, so the single-episode API must still abstain.
    assert!(brain
        .recognize_sequence(&cues, Visibility::Team, &context, 1)?
        .is_none());
    let history = brain.episode_index(Visibility::Team, &context)?;
    let comparison = history.compare(&cues).expect("seen cue");
    show("Alert alone", &comparison.cue);
    let repeated = comparison.sequence.expect("repeated steps");
    show("Including the earlier steps", &repeated);
    // Only after selecting a history, inspect what actually happened next.
    let actual = "Rebuilt the staging folder";
    let prior = repeated.check_follow_up(actual).expect("precedent");
    println!("Observed  {actual}");
    println!(
        "{:?}  {} prior episode [{}]",
        prior.basis, prior.seen_in, prior.witness.next.key
    );
    Ok(())
}
