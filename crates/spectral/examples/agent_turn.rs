//! A complete local handoff from observations to explicit feedback.
//! Run with cargo run -p spectral --example agent_turn
//! For timing add --release and append -- --timing 1000 100
//! For component comparisons use -- --stages 1000 100
use anyhow::{ensure, Result};
use chrono::{Duration, Utc};
use spectral::{
    Brain,
    MemoryOutcome::{Used, Wrong},
    RecognitionContext, RememberOpts, RenderOptions,
    ReviewJudgment::Relevant,
    SituationVerdict, SourceReview, TurnRequest,
    Visibility::Team,
};

const QUERY: &str = "Cobalt export recovery";
const STEPS: &[&str] = &["Monthly ledger opened", "Staging write stalled"];

fn run(id: &str) -> TurnRequest<'static> {
    TurnRequest::query(QUERY, Team)
        .with_observations(STEPS)
        .with_context(RecognitionContext::empty().with_session(id))
}

// Warm, interleaved trials. All routes must deliver the same source through
// the real receipt ledger. No simulated feedback is added during timing.
fn measure(brain: &Brain, review: &SourceReview, extra: usize, samples: usize) -> Result<()> {
    let before = brain.count_retrieval_events()?;
    let build = std::time::Instant::now();
    let index = brain.document_index(Team)?;
    println!(
        "One index build   extra {extra}   {:.3} ms",
        build.elapsed().as_secs_f64() * 1e3
    );
    let reviews = std::slice::from_ref(review);
    let mut times = [Vec::new(), Vec::new(), Vec::new()];
    for round in 0..samples + 8 {
        let mut ranks = None;
        for offset in 0..3 {
            let variant = (round + offset) % 3;
            let full = variant != 0;
            let request = run("timing");
            let start = std::time::Instant::now();
            let plan = brain.prepare_turn(&request);
            let plan = if variant == 2 {
                plan.with_reviewed_index(&index, reviews, 1)
            } else {
                plan.with_reviews(reviews, 1)
            };
            let result = if full {
                plan.with_history().with_graph().with_dialogue(3, 500)
            } else {
                plan
            }
            .deliver()?;
            let prompt = result.turn.context_block(&RenderOptions::published());
            let sequence = result.episodes().and_then(|e| e.sequence);
            let elapsed = start.elapsed().as_nanos();
            ensure!(result.reused_document_index == (variant == 2));
            ensure!(result.turn.hits.len() == 1 && result.turn.receipt.delivered_key("staging"));
            ensure!(prompt.contains("Stale lock checklist") && !prompt.contains("Maintenance"));
            ensure!(result.turn.recognition.len() == 2);
            if full {
                if let Some(expected) = &ranks {
                    ensure!(&result.ranks == expected);
                } else {
                    ranks = Some(result.ranks.clone());
                }
                ensure!(result.graph.as_ref().is_some_and(|g| g.triples.len() == 1));
                ensure!(result.dialogue.iter().any(|d| d.memory.key == "notice"));
                ensure!(result.prior_outcomes.len() == 2);
                ensure!(sequence.is_some_and(
                    |s| s.episodes() == 3 && s.check_follow_up("Rebuilt the folder").is_some()
                ));
            }
            if round >= 8 {
                times[variant].push(elapsed);
            }
        }
    }
    ensure!(brain.count_retrieval_events()? == before);
    for (label, mut data) in ["reviewed", "combined", "combined with reuse"]
        .into_iter()
        .zip(times)
    {
        data.sort_unstable();
        println!(
            "{label}   extra {extra}   n {samples}   median {:.3} ms   p95 {:.3} ms",
            data[samples / 2] as f64 / 1e6,
            data[(samples * 95).div_ceil(100) - 1] as f64 / 1e6
        );
    }
    Ok(())
}

/// Vary one input at a time with a shared index and identical delivery budget.
/// This measures what an option added in this fixture, not answer accuracy.
fn stages(brain: &Brain, review: &SourceReview, extra: usize, samples: usize) -> Result<()> {
    let labels = [
        "direct",
        "observations",
        "reviewed",
        "reviewed + history",
        "reviewed + graph",
        "reviewed + dialogue",
        "combined",
    ];
    let before = brain.count_retrieval_events()?;
    let index = brain.document_index(Team)?;
    let mut times = labels.map(|_| Vec::with_capacity(samples));
    for round in 0..samples + 8 {
        for offset in 0..labels.len() {
            let i = (round + offset) % labels.len();
            let mut request = run("stages");
            if i == 0 {
                request.observations = &[];
            }
            let reviews = if i >= 2 {
                std::slice::from_ref(review)
            } else {
                &[]
            };
            let history = matches!(i, 3 | 6);
            let graph = matches!(i, 4 | 6);
            let dialogue = matches!(i, 5 | 6);
            let start = std::time::Instant::now();
            let mut plan = brain
                .prepare_turn(&request)
                .with_reviewed_index(&index, reviews, 1);
            if history {
                plan = plan.with_history();
            }
            if graph {
                plan = plan.with_graph();
            }
            if dialogue {
                plan = plan.with_dialogue(3, 500);
            }
            let result = plan.deliver()?;
            let rendered = result.turn.context_block(&RenderOptions::published());
            let sequence = result.episodes().and_then(|e| e.sequence);
            let elapsed = start.elapsed().as_nanos();
            let key = if i >= 2 { "staging" } else { "overview" };
            ensure!(result.reused_document_index && result.turn.hits.len() == 1);
            ensure!(
                result.turn.receipt.delivered_key(key) && rendered.contains(key),
                "unexpected delivery for {}",
                labels[i]
            );
            ensure!(result.turn.recognition.len() == request.observations.len());
            ensure!(result.graph.as_ref().map(|g| g.triples.len()) == graph.then_some(1));
            ensure!(result.dialogue.iter().any(|d| d.memory.key == "notice") == dialogue);
            ensure!(result.prior_outcomes.len() == if history { 2 } else { 0 });
            ensure!(
                sequence.is_some_and(
                    |s| s.episodes() == 3 && s.check_follow_up("Rebuilt the folder").is_some()
                ) == history
            );
            if round >= 8 {
                times[i].push(elapsed);
            }
        }
    }
    ensure!(brain.count_retrieval_events()? == before);
    for (name, mut data) in labels.into_iter().zip(times) {
        data.sort_unstable();
        println!(
            "{name}   extra {extra}   n {samples}   median {:.3} ms   p95 {:.3} ms",
            data[samples / 2] as f64 / 1e6,
            data[(samples * 95).div_ceil(100) - 1] as f64 / 1e6
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let home = tempfile::tempdir()?;
    let ontology = home.path().join("sample.toml");
    std::fs::write(
        &ontology,
        r#"
version = 1
[[entity]]
type = "project"
canonical = "cobalt"
aliases = ["Cobalt"]
visibility = "team"
[[entity]]
type = "service"
canonical = "depot"
aliases = ["Depot"]
visibility = "team"
[[predicate]]
name = "uses"
domain = ["project"]
range = ["service"]
"#,
    )?;
    let open = || {
        Brain::builder()
            .data_dir(home.path())
            .ontology_path(&ontology)
            .build()
    };
    let first = {
        let brain = open()?;
        brain.assert("Cobalt", "uses", "Depot", 0.95, Team)?;
        let start = "2025-01-01T12:00:00Z".parse::<chrono::DateTime<Utc>>()?;
        let save = |key: &str, text: &str, ep: &str, offset: i64| {
            brain.remember_with(
                key,
                text,
                RememberOpts {
                    episode_id: Some(ep.into()),
                    created_at: Some(start + Duration::seconds(offset)),
                    visibility: Team,
                    ..Default::default()
                },
            )
        };
        for (i, next) in ["Cleared the lock", "Cleared the lock", "Rebuilt the folder"]
            .iter()
            .enumerate()
        {
            for (j, text) in [STEPS[0], STEPS[1], next].iter().enumerate() {
                save(
                    &format!("run-{i}-{j}"),
                    text,
                    &format!("past-{i}"),
                    (i * 10 + j) as i64,
                )?;
            }
        }
        save("notice", "Maintenance window closes at noon", "handoff", 40)?;
        save(
            "staging",
            "Cobalt export recovery\nStale lock checklist",
            "handoff",
            41,
        )?;
        brain.remember(
            "overview",
            "Cobalt export recovery\nGeneral recovery checklist",
            Team,
        )?;
        let earlier = brain.turn_in_situation(&run("first"))?;
        brain.record_turn_outcome(&earlier.receipt, &[("staging", Used), ("overview", Wrong)])?;
        earlier.receipt
    };

    // Reopen. The caller supplies an explicit relevance judgment separately
    // from the original reports of actual use.
    let brain = open()?;
    let review = brain.review_turn(&first, QUERY, Team, &[("staging", Relevant)])?;
    let before = brain.count_retrieval_events()?;
    let evidence = brain
        .prepare_turn(&run("second"))
        .with_reviews(std::slice::from_ref(&review), 1)
        .with_history()
        .with_graph()
        .with_dialogue(3, 500)
        .deliver()?;
    let turn = &evidence.turn;
    ensure!(turn.recognition.len() == 2 && turn.receipt.delivered_key("staging"));
    ensure!(!turn.receipt.delivered_key("overview") && !turn.receipt.delivered_key("notice"));
    ensure!(evidence
        .graph
        .as_ref()
        .is_some_and(|g| g.triples.len() == 1));
    let sequence = evidence
        .episodes()
        .and_then(|e| e.sequence)
        .expect("repeated sequence");
    let most = sequence.majority().expect("two matching episodes");
    let alternate = sequence
        .check_follow_up("Rebuilt the folder")
        .expect("earlier exception");
    println!(
        "{} observations, {} graph fact, {} matching episodes",
        turn.recognition.len(),
        evidence.graph.as_ref().unwrap().triples.len(),
        sequence.episodes()
    );
    println!(
        "{} runs continued with “{}”. A different outcome is recorded in {}.",
        most.witnesses.len(),
        most.content,
        alternate.witness.next.key
    );
    for r in &evidence.ranks {
        println!(
            "{}   direct {}   reviewed {}   prior {:?}   delivered {}",
            r.key,
            r.passage_rank,
            r.rank,
            r.situation,
            turn.receipt.delivered_key(&r.key)
        );
    }
    let neighbor = evidence
        .dialogue
        .iter()
        .find(|d| d.via.is_some())
        .expect("adjacent note");
    println!("Related note for inspection only   {}", neighbor.memory.key);
    println!(
        "Agent context\n{}",
        turn.context_block(&RenderOptions::published())
    );
    ensure!(brain.count_retrieval_events()? == before);
    // The response cited this source. Simulate a retry on the same receipt.
    for _ in 0..2 {
        brain.record_turn_outcome(&turn.receipt, &[("staging", Used)])?;
    }
    ensure!(brain.count_retrieval_events()? == before + 1);
    drop(brain);

    let brain = open()?;
    let reports = brain.situation_outcomes(STEPS, Team, &run("third").context)?;
    let used = reports
        .iter()
        .find(|r| r.memory.key == "staging")
        .expect("staging reports");
    ensure!(used.verdict() == SituationVerdict::RepeatedUse && used.used_sessions == 2);
    println!(
        "After restart   {} sessions used the staging notes. The retry counted once.",
        used.used_sessions
    );
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        ensure!(
            args.len() == 3 && matches!(args[0].as_str(), "--timing" | "--stages"),
            "expected --timing or --stages followed by <extra records> <samples>"
        );
        let extra = args[1].parse::<usize>()?;
        let samples = args[2].parse::<usize>()?;
        ensure!(extra > 0 && samples > 0);
        let measure = if args[0] == "--stages" {
            stages
        } else {
            measure
        };
        measure(&brain, &review, 0, samples)?;
        let start = "2024-01-01T00:00:00Z".parse::<chrono::DateTime<Utc>>()?;
        for i in 0..extra {
            brain.remember_with(
                &format!("item-{i}"),
                &format!("Inventory {i}\nWarehouse shelf {} checked", i % 100),
                RememberOpts {
                    episode_id: Some(format!("inventory-{}", i / 5)),
                    created_at: Some(start + Duration::seconds(i as i64)),
                    visibility: Team,
                    ..Default::default()
                },
            )?;
        }
        measure(&brain, &review, extra, samples)?;
    }
    Ok(())
}
