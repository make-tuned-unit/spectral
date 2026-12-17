//! Exercise the delivery, citation and feedback path without a model.
use anyhow::{ensure, Context, Result};
use spectral::{
    Brain, CalendarMode, MemoryOutcome::Used, RememberOpts, TurnRequest, Visibility::Team,
};

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, text, at) in [
        (
            "dock",
            "Cobalt shipment reached the dock yesterday.",
            "2024-03-01T09:00:00Z",
        ),
        (
            "depot",
            "Cobalt shipment left the depot yesterday.",
            "2024-02-27T09:00:00Z",
        ),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility: Team,
                created_at: Some(at.parse()?),
                ..Default::default()
            },
        )?;
    }
    let turn = brain
        .prepare_turn(&TurnRequest::query("Cobalt shipment dock", Team))
        .with_reviews(&[], 2)
        .deliver()?
        .turn;
    let context = brain.cited_context(&turn.receipt, Team, 2, CalendarMode::WithHints)?;
    println!("{}", context.text());
    ensure!(context.text().contains("yesterday = 26 February 2024"));
    ensure!(context.source(0).is_none() && context.source(3).is_none());

    // A fixed reply stands in for an actor. This example checks its one
    // known fact. Real applications must check support before reporting use.
    let (answer, number) = ("29 February 2024", 1);
    let source = context
        .source(number)
        .context("citation outside delivery")?;
    ensure!(source.key == "dock");
    ensure!(source.content == "Cobalt shipment reached the dock yesterday.");
    ensure!(context
        .text()
        .lines()
        .nth(number - 1)
        .context("missing line")?
        .ends_with(&format!("[Calendar: yesterday = {answer}]")));
    ensure!(brain.count_retrieval_events()? == 0);
    println!("Dock arrival on {answer} [{number}]");
    brain.record_turn_outcome(&turn.receipt, &[(&source.key, Used)])?;
    ensure!(brain.count_retrieval_events()? == 1);
    Ok(())
}
