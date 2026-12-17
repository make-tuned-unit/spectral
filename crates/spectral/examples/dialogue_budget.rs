//! Time only the scoped dialogue selection after ranking 40 direct hits.
//! Keep the full source order and provenance for comparison across builds.
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use serde_json::json;
use spectral::{Brain, RememberOpts, TurnRequest, Visibility::Public};
use spectral_ingest::sqlite_store::SqliteStore;
use std::hint::black_box;
use std::time::Instant;

fn main() -> Result<()> {
    let rounds: usize = std::env::args()
        .nth(1)
        .as_deref()
        .unwrap_or("101")
        .parse()?;
    ensure!(rounds > 0);
    let start = "2024-02-29T12:00:00Z".parse::<chrono::DateTime<Utc>>()?;
    for grouped in [false, true] {
        let dir = tempfile::tempdir()?;
        let hits = {
            let brain = Brain::open(dir.path())?;
            for i in 0..120 {
                let label = if i % 3 == 1 {
                    "cobalt delivery"
                } else {
                    "operator reply"
                };
                brain.remember_with(
                    &format!("source-{i:03}"),
                    &format!("{label} {i:03} {}", "record ".repeat(18)),
                    RememberOpts {
                        visibility: Public,
                        created_at: Some(start + Duration::seconds(i)),
                        episode_id: Some(format!("episode-{}", if grouped { i / 12 } else { i })),
                        ..Default::default()
                    },
                )?;
            }
            brain
                .prepare_turn(&TurnRequest::query("cobalt delivery", Public))
                .with_reviews(&[], 40)
                .deliver()?
                .turn
                .hits
        };
        ensure!(hits.len() == 40);
        let store = SqliteStore::open(&dir.path().join("memory.db"))?;
        let cutoff = start + Duration::minutes(10);
        for limit in [1, 6, 12, 40] {
            let select = || store.dialogue_context(&hits, Public, cutoff, limit, 6000);
            let expected = select()?;
            ensure!(expected.iter().any(|turn| turn.via.is_some()) == (grouped && limit > 2));
            for _ in 0..8 {
                ensure!(select()? == expected);
            }
            let mut ns = Vec::with_capacity(rounds);
            for _ in 0..rounds {
                let now = Instant::now();
                let selected = black_box(select()?);
                ns.push(now.elapsed().as_nanos());
                ensure!(selected == expected);
            }
            let sources: Vec<_> = expected
                .iter()
                .map(|turn| {
                    let via = turn.via.as_ref().map(|id| {
                        &hits
                            .iter()
                            .find(|hit| &hit.id == id)
                            .expect("missing anchor")
                            .key
                    });
                    (&turn.memory.key, via)
                })
                .collect();
            println!(
                "{}",
                json!({"grouped":grouped, "limit":limit, "sources":sources, "ns":ns})
            );
        }
    }
    Ok(())
}
