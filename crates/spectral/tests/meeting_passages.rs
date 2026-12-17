use spectral::{
    turn::{
        passages::{PassageCues, PassageExample, PassageModel, PassagePacking},
        ReplyRanking,
    },
    Brain, CalendarMode, DialogueTurn, EncounterMemory, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};
use std::collections::HashSet;

fn record(id: &str, text: &str, via: Option<&str>) -> DialogueTurn {
    DialogueTurn {
        memory: EncounterMemory {
            id: id.into(),
            key: id.into(),
            content: text.into(),
            created_at: None,
            source: None,
            visibility: "public".into(),
        },
        via: via.map(str::to_owned),
    }
}
fn groups() -> Vec<Vec<DialogueTurn>> {
    vec![
        vec![
            record("a", "R: cobalt ferry", None),
            record("b", "Q: Montréal", Some("a")),
            record("c", "S: departure", Some("a")),
        ],
        vec![
            record("a", "R: cobalt ferry", Some("c")),
            record("b", "Q: Montréal", Some("c")),
            record("c", "S: departure", None),
        ],
        vec![record("d", "T: late", None)],
    ]
}
fn example(cues: PassageCues) -> PassageExample {
    PassageExample::new(
        "cobalt ferry",
        &groups(),
        &HashSet::from(["b".into(), "c".into()]),
        cues,
    )
    .unwrap()
}
fn selector() -> PassageModel {
    PassageModel::fit(&[example(PassageCues::Neighborhood)], 8).unwrap()
}

#[test]
fn coefficients_are_repeatable_text_free_and_versioned() {
    let bytes = selector().to_bytes();
    assert_eq!(bytes, selector().to_bytes());
    assert_eq!(PassageModel::from_bytes(&bytes).unwrap().to_bytes(), bytes);
    let w: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(w.as_object().unwrap().len(), 3);
    assert!(w["weights"].as_array().unwrap().iter().all(|v| v.is_i64()));
    for (k, v) in [
        ("version", serde_json::json!(2)),
        ("weights", serde_json::json!([0])),
        ("words", serde_json::json!("secret")),
        ("cues", serde_json::json!("other")),
    ] {
        let mut corrupt = w.clone();
        corrupt[k] = v;
        assert!(PassageModel::from_bytes(&serde_json::to_vec(&corrupt).unwrap()).is_none());
    }
    assert!(PassageModel::fit(&[], 4).is_none());
    assert!(PassageModel::fit(&[example(PassageCues::Neighborhood)], 0).is_none());
    assert!(PassageModel::fit(
        &[
            example(PassageCues::Individual),
            example(PassageCues::Literal)
        ],
        4
    )
    .is_none());
    assert!(PassageExample::new("q", &[], &HashSet::new(), PassageCues::Neighborhood).is_none());
}

#[test]
fn overlapping_windows_use_one_copy_respect_utf8_budgets_and_preserve_provenance() {
    let rows = groups();
    for cues in [
        PassageCues::Neighborhood,
        PassageCues::Literal,
        PassageCues::Individual,
    ] {
        let model = PassageModel::fit(&[example(cues)], 4).unwrap();
        for packing in [PassagePacking::Ranked, PassagePacking::Spread] {
            let run = |n, b| model.select("cobalt ferry", &rows, n, b, packing);
            let all = run(40, 6000);
            assert_eq!(all.len(), 4);
            assert_eq!(
                all.iter()
                    .map(|t| &t.memory.id)
                    .collect::<HashSet<_>>()
                    .len(),
                4
            );
            for t in &all {
                assert_eq!(
                    t.via.as_deref(),
                    if t.memory.id == "b" { Some("a") } else { None }
                );
            }
            for n in 0..=4 {
                assert_eq!(run(n, 6000), all[..n]);
            }
            for budget in 0..60 {
                let picked = run(6, budget);
                let used: usize = picked.iter().map(|t| t.memory.content.len() + 1).sum();
                assert!(used <= budget);
                assert!(all
                    .iter()
                    .all(|t| picked.contains(t) || t.memory.content.len() >= budget - used));
            }
        }
    }
}

#[test]
fn ordered_context_stays_in_the_visible_episode_and_stops_at_uncertain_boundaries(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, text, ep, day, visibility) in [
        ("past", "Jo: earlier", "water", 1, Public),
        ("anchor", "Ali: cobalt ferry", "water", 2, Public),
        ("private", "Kai: secret", "water", 3, Private),
        ("other", "Z: not here", "road", 3, Public),
        ("one", "Kai: tomorrow", "water", 4, Public),
        ("two", "Mo: at noon", "water", 5, Public),
        ("tie1", "Jo: east", "water", 6, Public),
        ("tie2", "Mo: west", "water", 6, Public),
        ("beyond", "Ali: later", "water", 7, Public),
        ("future", "Kai: later still", "water", 9, Public),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility,
                episode_id: Some(ep.into()),
                created_at: Some(format!("2025-04-0{day}T12:00:00Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let mut request = TurnRequest::query("cobalt ferry", Public);
    request.context.now = "2025-04-08T00:00:00Z".parse()?;
    let model = selector();
    let plan = || brain.prepare_turn(&request).with_reviews(&[], 1);
    let (turn, block) = plan()
        .with_reply_ranking(ReplyRanking::Combined)
        .with_passages(&model, PassagePacking::Spread)
        .deliver_cited_dialogue(40, 6000, CalendarMode::WithHints)?;
    assert_eq!(turn.turn.hits.len(), 1);
    let hit = &turn.turn.hits[0];
    assert_eq!(hit.key, "anchor");
    let keys = turn
        .dialogue
        .iter()
        .map(|t| t.memory.key.as_str())
        .collect::<HashSet<_>>();
    assert_eq!(keys, HashSet::from(["past", "anchor", "one", "two"]));
    for (i, t) in turn.dialogue.iter().enumerate() {
        assert_eq!(block.source(i + 1), Some(&t.memory));
        if t.memory.key == "anchor" {
            assert_eq!(block.feedback_key(i + 1), Some("anchor"));
        } else {
            assert_eq!(block.via(i + 1), Some(hit.id.as_str()));
            assert!(block.feedback_key(i + 1).is_none());
        }
    }
    let (old, _) = plan()
        .with_passages(&model, PassagePacking::Spread)
        .with_reply_ranking(ReplyRanking::Combined)
        .deliver_cited_dialogue(40, 6000, CalendarMode::Recorded)?;
    assert!(!old.dialogue.iter().any(|t| t.memory.key == "two"));
    let (empty, _) = plan()
        .with_passages(&model, PassagePacking::Spread)
        .deliver_cited_dialogue(40, 0, CalendarMode::Recorded)?;
    assert!(empty.dialogue.is_empty());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
