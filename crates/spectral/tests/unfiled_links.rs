//! A default brain links only memories filed under a wing, by the caller or a
//! rule. Memories that fall back to `general` get no constellation links.
use spectral::RememberOpts;
use spectral_graph::brain::{Brain, BrainConfig};

fn open(dir: &std::path::Path, fingerprints: Option<bool>, rules: Vec<(String, String)>) -> Brain {
    std::fs::create_dir_all(dir).unwrap();
    let ontology = dir.join("ontology.toml");
    std::fs::write(&ontology, "version = 1\n").unwrap();
    Brain::open(BrainConfig {
        data_dir: dir.into(),
        ontology_path: ontology,
        fingerprints,
        wing_rules: Some(rules),
        ..Default::default()
    })
    .unwrap()
}

/// Links made by saving three notes, each told as a decision so it scores
/// above the link threshold.
fn links(brain: &Brain, wing: Option<&str>) -> Vec<usize> {
    (0..3)
        .map(|i| {
            let text = format!("We decided the garden ferry plan {i} must ship on Friday.");
            let opts = RememberOpts {
                wing: wing.map(String::from),
                ..Default::default()
            };
            brain
                .remember_with(&format!("k{i}"), &text, opts)
                .unwrap()
                .fingerprints_created
        })
        .collect()
}

#[test]
fn unfiled_notes_get_links_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let default = open(&dir.path().join("a"), None, vec![]);
    assert_eq!(links(&default, None), [0, 0, 0], "fallback wing: no links");

    let by_caller = open(&dir.path().join("b"), None, vec![]);
    assert_eq!(
        links(&by_caller, Some("garden")),
        [0, 1, 2],
        "the caller filed them"
    );

    let rule = vec![("garden".to_string(), "garden".to_string())];
    let by_rule = open(&dir.path().join("c"), None, rule);
    assert_eq!(links(&by_rule, None), [0, 1, 2], "a rule filed them");

    let asked = open(&dir.path().join("d"), Some(true), vec![]);
    assert_eq!(links(&asked, None), [0, 1, 2], "links were requested");

    let off = open(
        &dir.path().join("e"),
        Some(false),
        vec![("garden".into(), "garden".into())],
    );
    assert_eq!(links(&off, None), [0, 0, 0], "links were turned off");
}

/// The facade's builder reaches the same setting.
#[test]
fn the_builder_can_link_every_note() {
    let dir = tempfile::tempdir().unwrap();
    let save = |brain: &spectral::Brain| -> Vec<usize> {
        (0..3)
            .map(|i| {
                let text = format!("We decided the garden ferry plan {i} must ship on Friday.");
                let opts = RememberOpts::default();
                brain
                    .remember_with(&format!("k{i}"), &text, opts)
                    .unwrap()
                    .fingerprints_created
            })
            .collect()
    };
    let build = |name: &str, links: Option<bool>| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("ontology.toml"), "version = 1\n").unwrap();
        let builder = spectral::Brain::builder()
            .data_dir(&path)
            .ontology_path(path.join("ontology.toml"));
        match links {
            Some(on) => builder.fingerprints(on).build().unwrap(),
            None => builder.build().unwrap(),
        }
    };
    assert_eq!(save(&build("default", None)), [0, 0, 0]);
    assert_eq!(save(&build("all", Some(true))), [0, 1, 2]);
}
