//! cargo run --release -p spectral --example situation
//! Add -- --time for timings on the same small, temporary brain.
use spectral::{
    Brain, MemoryOutcome, RecognitionContext, RememberOpts, TurnRequest, Verdict, Visibility,
};
use std::time::Instant;

const SITTER: &str = "Picked Juniper up from the sitter";
const CHECK_IN: &str = "Checked in for the Dartmouth crossing";
const FERRY: &str = "Boarded the early ferry with Juniper";
const CLINIC: &str = "Arrived at the veterinary clinic";
const CARRIER: &str = "The blue carrier is under the basement stairs";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use Visibility::Public;
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    // The same four clues in different orders. The newer trip ends at
    // the same place and has a different continuation.
    for (day, trip, steps) in [
        (
            1,
            "first",
            [
                SITTER,
                CHECK_IN,
                FERRY,
                CLINIC,
                "Collected a vaccination certificate",
            ],
        ),
        (
            8,
            "second",
            [
                FERRY,
                CHECK_IN,
                SITTER,
                CLINIC,
                "Scheduled a dental cleaning",
            ],
        ),
    ] {
        for (i, content) in steps.iter().enumerate() {
            brain.remember_with(
                &format!("{trip}-{i}"),
                content,
                RememberOpts {
                    visibility: Public,
                    episode_id: Some(trip.into()),
                    created_at: Some(format!("2026-01-{day:02}T09:{i:02}:00Z").parse()?),
                    ..Default::default()
                },
            )?;
        }
    }
    brain.remember("packing", CARRIER, Public)?;

    // The carrier has never appeared in either trip. It helped with
    // two different observations in separate conversations.
    for (cue, query) in [("first-0", "sitter carrier"), ("first-2", "ferry carrier")] {
        for _ in 0..2 {
            let turn = brain.turn(&TurnRequest::query(query, Public))?;
            brain.record_turn_outcome(
                &turn.receipt,
                &[(cue, MemoryOutcome::Used), ("packing", MemoryOutcome::Used)],
            )?;
        }
    }
    let ctx = RecognitionContext::empty().with_session("today");
    let observed = [SITTER, FERRY, CLINIC];
    let recognize = || brain.recognize_situation(&observed, Public, &ctx, 1);
    let r = recognize()?;
    assert!(r.recognition.iter().all(|v| v.verdict == Verdict::Familiar));
    assert!(r.sequence.is_none() && r.used_together.is_empty());
    let run = r.completion.expect("one prior trip fits");
    assert_eq!(run.missing.content, CHECK_IN);
    assert_eq!(run.following[0].key, "first-4");
    assert_eq!(r.connections[0].memory.content, CARRIER);
    println!("All three observations were individually familiar.");
    println!(
        "Earlier trip, before cue {}   {}",
        run.before_observation + 1,
        run.missing.content
    );
    println!("Next recorded event          {}", run.following[0].content);
    for link in r.connections {
        println!("Related memory               {}", link.memory.content);
        for path in link.via {
            println!(
                "  Used together {} times with “{}”",
                path.turns, observed[path.observation]
            );
        }
    }
    if std::env::args().any(|a| a == "--time") {
        let mut samples = Vec::with_capacity(1000);
        for _ in 0..1000 {
            let start = Instant::now();
            let hit = std::hint::black_box(recognize()?);
            samples.push(start.elapsed());
            assert!(hit.completion.is_some() && hit.connections.len() == 1);
        }
        samples.sort_unstable();
        println!(
            "1,000 warm lookups on 11 memories and 4 feedback turns, median {:?}, p95 {:?}",
            samples[499], samples[949]
        );
    }
    Ok(())
}
