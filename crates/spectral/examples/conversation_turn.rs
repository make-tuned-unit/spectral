//! One turn that finds a short reply, dates it, cites it and learns from it.
//! Run with cargo run -p spectral --example conversation_turn
use anyhow::{ensure, Result};
use chrono::{Duration, TimeZone, Utc};
use spectral::{
    Brain, CalendarMode, MemoryOutcome::Used, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::Team,
};

const TALKS: &[(&str, &[&str])] = &[
    (
        "trip",
        &[
            "Ana: Did you find out when the Lisbon ferry leaves?",
            "Ben: Next Friday at nine.",
            "Ana: Great, I'll pack tonight.",
        ],
    ),
    (
        "work",
        &[
            "Ana: The quarterly review moved to Friday at nine.",
            "Ben: Fine, I'll tell the team.",
        ],
    ),
];
const STEPS: &[&str] = &["Opened the booking page", "Chose a fare"];

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let start = Utc.with_ymd_and_hms(2026, 3, 2, 18, 0, 0).unwrap();
    for (day, (talk, messages)) in TALKS.iter().enumerate() {
        for (i, text) in messages.iter().enumerate() {
            let opts = RememberOpts {
                visibility: Team,
                episode_id: Some(talk.to_string()),
                created_at: Some(start + Duration::days(day as i64) + Duration::minutes(i as i64)),
                ..Default::default()
            };
            brain.remember_with(&format!("{talk}-{i}"), text, opts)?;
        }
    }

    // Build once, then refresh it before a turn if anything was saved.
    let mut index = brain.conversation_index(Team, &RecognitionContext::empty())?;
    let ask = |session: &str| {
        TurnRequest::query("What time is the ferry to Lisbon?", Team)
            .with_observations(STEPS)
            .with_context(RecognitionContext::empty().with_session(session))
    };
    let turn = brain
        .prepare_turn(&ask("first"))
        .with_conversations(&index, 3, 2000)
        .with_history()
        .with_graph()
        .deliver()?;
    ensure!(turn.reused_conversation_index);

    println!("Why each message was chosen (own words + speaker + neighbors + conversation)");
    for m in &turn.conversation {
        println!(
            "  {:8} {:.2} + {:.2} + {:.2} + {:.2}",
            m.key, m.own, m.speaker, m.nearby, m.conversation
        );
    }
    let cited = brain.cited_context(&turn.turn.receipt, Team, 3, CalendarMode::WithHints)?;
    println!("\nWhat the model sees\n{}\n", cited.text());

    // The reply shares no word with the question. It is still a full source.
    let n = (1..=3)
        .find(|&n| cited.source(n).is_some_and(|s| s.key == "trip-1"))
        .expect("the reply was delivered");
    let key = cited
        .feedback_key(n)
        .expect("direct sources can earn credit");
    brain.record_turn_outcome(&turn.turn.receipt, &[(key, Used)])?;

    // A later session in the same situation sees which source helped.
    let next = brain
        .prepare_turn(&ask("second"))
        .with_conversations(&index, 3, 2000)
        .with_history()
        .deliver()?;
    ensure!(next.reused_conversation_index, "feedback changes no text");
    println!(
        "What helped before: {:?}",
        next.prior_outcomes
            .iter()
            .map(|o| &o.memory.key)
            .collect::<Vec<_>>()
    );

    // Only the new message is indexed, and the refreshed index is reused.
    let opts = RememberOpts {
        visibility: Team,
        episode_id: Some("trip".into()),
        created_at: Some(start + Duration::minutes(3)),
        ..Default::default()
    };
    brain.remember_with("trip-3", "Ben: The ferry is at pier four.", opts)?;
    let done = brain.refresh_conversation_index(&mut index, &RecognitionContext::empty())?;
    ensure!((done.added, done.kept) == (1, 5));
    let last = brain
        .prepare_turn(&ask("third"))
        .with_conversations(&index, 4, 2000)
        .deliver()?;
    ensure!(last.reused_conversation_index);
    println!(
        "After one more message: {:?}",
        last.turn.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
    );

    // Deletion reaches the result at once, even through the old index.
    brain.forget("trip-1")?;
    let after = brain.recall_conversation(
        "What time is the ferry to Lisbon?",
        Team,
        &RecognitionContext::empty(),
        Some(&index),
        3,
        2000,
    )?;
    ensure!(!after.reused_index && after.hits.iter().all(|h| h.key != "trip-1"));
    println!(
        "After forgetting the reply: {:?}",
        after.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
    Ok(())
}
