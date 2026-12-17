//! Run with cargo run -p spectral --example situation_outcomes.
//! Two workflows share the same alert. Only explicit outcomes build evidence.
use spectral::{
    Brain,
    MemoryOutcome::{Ignored, Used, Wrong},
    RecognitionContext, TurnRequest,
    Visibility::Team,
};
use std::collections::HashMap;

const LEDGER: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 219",
];
const ARCHIVE: &[&str] = &[
    "Opened annual archive",
    "Connected to remote storage",
    "Export stopped at row 219",
];

fn session(id: &str) -> RecognitionContext {
    RecognitionContext::empty().with_session(id)
}

fn main() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    // The caller keeps its own run labels. Spectral returns receipt IDs.
    let mut labels = HashMap::new();
    {
        let brain = Brain::open(home.path())?;
        brain.remember(
            "staging",
            "Export recovery notes for clearing stale staging locks",
            Team,
        )?;
        brain.remember(
            "storage",
            "Export recovery notes for refreshing remote storage credentials",
            Team,
        )?;
        brain.remember(
            "legacy",
            "Export recovery notes for the retired migration service",
            Team,
        )?;
        for (id, cues, a, b, c) in [
            ("jan", LEDGER, Used, Wrong, Used),
            ("feb", LEDGER, Used, Ignored, Wrong),
            ("mar", ARCHIVE, Wrong, Used, Ignored),
            ("apr", ARCHIVE, Ignored, Used, Ignored),
        ] {
            let turn = brain.turn_in_situation(
                &TurnRequest::query("export recovery notes", Team)
                    .with_observations(cues)
                    .with_context(session(id)),
            )?;
            let feedback = [("staging", a), ("storage", b), ("legacy", c)];
            brain.record_turn_outcome(&turn.receipt, &feedback)?;
            brain.record_turn_outcome(&turn.receipt, &feedback)?;
            labels.insert(turn.receipt.id, id);
        }
    }
    // No query or new delivery is needed to inspect evidence after restart.
    let brain = Brain::open(home.path())?;
    for (name, cues) in [("Monthly ledger", LEDGER), ("Annual archive", ARCHIVE)] {
        println!("{name}");
        let rows = brain.situation_outcomes(cues, Team, &session("today"))?;
        anyhow::ensure!(rows.len() == 3);
        for source in rows {
            println!(
                "  [{}] {:?}  used {}  wrong {}  mixed {}  ignored {}",
                source.memory.key,
                source.verdict(),
                source.used_sessions,
                source.wrong_sessions,
                source.mixed_sessions,
                source.ignored_sessions
            );
            if let ([used], Some(wrong)) =
                (source.witnesses.used.as_slice(), &source.witnesses.wrong)
            {
                println!(
                    "    Receipts match the {} use and {} rejection.",
                    labels[used], labels[wrong]
                );
            }
        }
    }
    Ok(())
}
