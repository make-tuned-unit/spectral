//! Every search tier fills its results from what the audience may see, and a
//! topic is searched by whole words.
use spectral::{Brain, RememberOpts, Visibility};
use spectral_graph::brain::{Brain as Core, BrainConfig};
use spectral_ingest::ConsolidateOpts;
use Visibility::{Private, Team};

fn brain(dir: &std::path::Path, rules: &[(&str, &str)]) -> Core {
    let ontology_path = dir.join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
    Core::open(BrainConfig {
        data_dir: dir.into(),
        ontology_path,
        wing_rules: Some(rules.iter().map(own).collect()),
        ..Default::default()
    })
    .unwrap()
}

fn keys(hits: &[spectral_ingest::MemoryHit]) -> Vec<&str> {
    hits.iter().map(|hit| &*hit.key).collect()
}

/// Ten private notes match better than the one that the team may read.
#[test]
fn private_notes_never_use_up_a_team_members_results() {
    let dir = tempfile::tempdir().unwrap();
    let brain = Brain::open(dir.path()).unwrap();
    for i in 0..10 {
        brain
            .remember(
                &format!("p{i}"),
                &format!("ferry lisbon ferry {i}"),
                Private,
            )
            .unwrap();
    }
    let text = "The Lisbon ferry leaves from the north pier at nine in summer";
    brain.remember("team", text, Team).unwrap();
    let found = brain.recall("lisbon ferry", Team).unwrap();
    assert_eq!(keys(&found.memory_hits), ["team"]);
    assert!(found.tact.context_block.contains(text));
    assert!(!found.tact.context_block.contains("ferry lisbon ferry"));
    assert_eq!(
        brain
            .recall("lisbon ferry", Private)
            .unwrap()
            .memory_hits
            .len(),
        5
    );
}

/// The same for the two tiers that need topics.
#[test]
fn topics_and_links_respect_the_audience_before_their_limit() {
    let dir = tempfile::tempdir().unwrap();
    let brain = brain(dir.path(), &[("apollo", "apollo")]);
    let save = |key: &str, text: &str, visibility| {
        let opts = RememberOpts {
            visibility,
            ..Default::default()
        };
        brain.remember_with(key, text, opts).unwrap();
    };
    for i in 0..10 {
        save(
            &format!("p{i}"),
            &format!("Apollo decided on budget {i}"),
            Private,
        );
    }
    save(
        "team-1",
        "Apollo decided to ship the budget report on Friday",
        Team,
    );
    save(
        "team-2",
        "Apollo decided that the budget review moves to May",
        Team,
    );
    // Each question reaches a different tier.
    for (question, method) in [
        ("what was decided on the apollo budget", "fingerprint"),
        ("apollo budget", "wing_only"),
    ] {
        let found = brain.recall(question, Team).unwrap();
        assert_eq!(found.tact.method.to_string(), method);
        let mut got = keys(&found.memory_hits);
        got.sort_unstable();
        assert_eq!(got, ["team-1", "team-2"], "{question}");
    }
}

#[test]
fn a_topic_is_searched_by_whole_words() {
    let dir = tempfile::tempdir().unwrap();
    let brain = brain(dir.path(), &[("garden", "garden")]);
    for (key, text) in [
        ("start", "We start the party in the garden"),
        ("cart", "The cart carts parts past the garden"),
        ("art", "Art lessons happen behind the garden on Mondays"),
        ("other", "The garden wall is green"),
    ] {
        brain.remember(key, text, Private).unwrap();
    }
    let found = brain.recall("garden art", Private).unwrap();
    assert_eq!(found.tact.method.to_string(), "wing_only");
    assert_eq!(found.memory_hits[0].key, "art");
    assert_eq!(found.memory_hits.len(), 4);
}

#[test]
fn a_topic_shows_a_summary_instead_of_the_notes_it_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let brain = brain(dir.path(), &[("garden", "garden")]);
    for (key, text) in [
        ("a", "garden hose bought"),
        ("b", "garden hose repaired"),
        ("summary", "The garden hose was bought, then repaired"),
    ] {
        brain.remember(key, text, Private).unwrap();
    }
    let sources = ["a".to_string(), "b".to_string()];
    brain
        .consolidate_into(&sources, "summary", &ConsolidateOpts::default())
        .unwrap();
    let found = brain.recall("garden hose", Private).unwrap();
    assert_eq!(found.tact.method.to_string(), "wing_only");
    assert_eq!(keys(&found.memory_hits), ["summary"]);
}
