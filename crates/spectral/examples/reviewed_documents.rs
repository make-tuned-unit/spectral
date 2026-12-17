//! Compare the top source with and without local review history.
//! cargo run -p spectral --example reviewed_documents
use spectral::{
    Brain,
    ReviewJudgment::{Rejected, Relevant},
    Visibility::Team,
};

fn main() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let brain = Brain::open(home.path())?;
    brain.remember(
        "overview",
        "Cobalt export recovery\nGeneral recovery checklist",
        Team,
    )?;
    brain.remember(
        "staging",
        "Cobalt export recovery\nStale lock checklist",
        Team,
    )?;
    let documents = brain.document_index(Team)?;
    let query = "Cobalt export recovery";
    let prior = documents.review("run-17", query, Team, [("staging", Relevant)])?;
    let objection = documents.review("run-22", query, Team, [("staging", Rejected)])?;

    // Use the same snapshot and same shortlist size for all three reads.
    for (title, reports) in [
        ("No reviews", vec![]),
        ("One positive review", vec![&prior]),
        ("Conflicting reviews", vec![&prior, &objection]),
    ] {
        println!("{title}");
        let reviewed = documents.with_reviews(reports)?;
        for hit in reviewed.compare(query, 2)? {
            println!(
                "  {}  direct {}  reviewed {}  support {:?}  rejection {:?}",
                hit.key,
                hit.passage_rank,
                hit.rank,
                hit.support.iter().map(|w| w.review_id).collect::<Vec<_>>(),
                hit.rejection.map(|w| w.review_id)
            );
        }
    }
    Ok(())
}
