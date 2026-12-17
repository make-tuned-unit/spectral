//! cargo run -p spectral --example encounter
//! A repeated observation, two different responses and a private note.

use spectral::{Brain, MatchBasis, MemoryOutcome, RememberOpts, TurnRequest, Visibility};

const ALERT: &str = "Nightly export stopped at row 219 because the destination volume is full";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use Visibility::{Private, Team};
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let records = [
        ("mon", 1, "mon-alert", ALERT, Team),
        ("mon", 2, "cleanup", "Deleted old export archives.", Team),
        ("tue", 3, "tue-alert", ALERT, Team),
        (
            "tue",
            4,
            "note",
            "Private review of the storage budget.",
            Private,
        ),
        (
            "tue",
            5,
            "quota",
            "Raised the export volume quota to 40 GB.",
            Team,
        ),
        (
            "tue",
            6,
            "result",
            "The export completed with 2,840 rows.",
            Team,
        ),
    ];
    for (episode, minute, key, text, visibility) in records {
        let day = if episode == "mon" { 12 } else { 13 };
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility,
                episode_id: Some(episode.into()),
                created_at: Some(format!("2026-01-{day}T09:{minute:02}:00Z").parse()?),
                source: Some("export-log".into()),
                ..Default::default()
            },
        )?;
    }

    // First ask about the observation, without logging a delivery.
    let seen = brain.encounter(ALERT, Team, 2)?;
    if let Some(signal) = seen.recognition {
        println!("Fingerprint verdict  {:?}", signal.verdict);
    }
    let history = seen.history.expect("the alert was stored");
    assert_eq!(history.basis, MatchBasis::Exact { occurrences: 2 });
    println!("Visible history      {:?}", history.basis);
    println!("Latest occurrence    {}", history.prior.key);
    for item in history.following {
        println!("  [{}] {}", item.key, item.content);
    }

    // Separately ask a question. Credit only a delivered source the agent used.
    let turn = brain.turn(&TurnRequest::query("export volume quota", Team))?;
    let used = turn
        .hits
        .iter()
        .find(|hit| hit.key == "quota")
        .expect("quota source");
    let feedback = [(used.key.as_str(), MemoryOutcome::Used)];
    brain.record_turn_outcome(&turn.receipt, &feedback)?;
    brain.record_turn_outcome(&turn.receipt, &feedback)?; // retry
    println!("Credited source      {}", used.key);
    println!(
        "Use events           {}",
        brain.count_retrieval_events_by_method("turn:v1")?
    );
    Ok(())
}
