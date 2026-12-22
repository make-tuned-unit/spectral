//! Run with cargo run -p spectral --example resume_run.
//! Recover a missing step from a separate local log. A majority describes
//! past runs. It does not establish what happened in this one.
use chrono::{Duration, Utc};
use spectral::{Brain, RecognitionContext, RememberOpts, Visibility::Team};

fn main() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let now = Utc::now();
    let observed = ["Opened ledger", "Wrote draft", "Export stalled"];
    {
        let brain = Brain::open(root.path())?;
        for (day, destination, next) in [
            (1, "Staging", "Cleared a lock"),
            (2, "Staging", "Cleared a lock"),
            (3, "Archive", "Requested storage"),
        ] {
            let steps = [observed[0], destination, observed[1], observed[2], next];
            for (i, text) in steps.into_iter().enumerate() {
                brain.remember_with(
                    &format!("export-{day}-{i}"),
                    text,
                    RememberOpts {
                        episode_id: Some(format!("run-{day}")),
                        visibility: Team,
                        created_at: Some(
                            now - Duration::days(4 - day) + Duration::seconds(i as i64),
                        ),
                        ..Default::default()
                    },
                )?;
            }
        }
    }

    let brain = Brain::open(root.path())?;
    let ctx = RecognitionContext::empty()
        .with_session("today")
        .with_now(now);
    let history = brain.inspect_episodes(&observed, Team, &ctx)?;
    let prior = history.replay(1).expect("three historical runs");
    assert_eq!(prior.majority(), Some(("Cleared a lock", 2)));
    assert!(prior.common_following().next().is_none());
    for (next, n) in &prior.branches {
        println!(
            "{n} of {} earlier runs recorded {next:?}",
            prior.episodes.len()
        );
    }
    let ask = prior
        .next_check()
        .expect("destinations distinguish the runs");
    println!(
        "Check the record {} steps before the stall.",
        ask.steps_back
    );
    // In a real restart this must come from an independent, complete log
    // with the same ordering and record boundaries. Never fill this from
    // one of the suggested choices or from retrieved text.
    let local_log = ["Opened ledger", "Archive", "Wrote draft", "Export stalled"];
    let value = local_log[local_log.len() - 1 - ask.steps_back];
    let narrowed = prior
        .confirm_prior(ask.steps_back, value)
        .expect("known destination");
    assert_eq!(narrowed.checks, [(2, "Archive")]);
    let only = narrowed.unique_path().expect("one supporting path");
    let next = &only.following()[0];
    println!(
        "Verified {value:?}. One earlier run recorded {:?} [{}].",
        next.content, next.key
    );
    println!("No evidence here establishes whether that fixed the export.");
    assert_eq!(next.content, "Requested storage");
    assert!(narrowed.majority().is_none());
    assert!(prior.checks.is_empty());
    Ok(())
}
