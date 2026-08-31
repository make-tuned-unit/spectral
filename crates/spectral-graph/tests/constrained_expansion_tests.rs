//! Constrained vocabulary expansion — query expansion may only add terms the
//! index can actually match.
//!
//! The shipped expansion levers (`BrainConfig::query_aliases_path`,
//! `BrainConfig::number_normalize`) append terms to the FTS MATCH regardless of
//! whether the index has ever seen them. A term with zero postings contributes
//! nothing to bm25 and admits no row, so it is pure noise: it consumes the
//! `MAX_FTS_TERMS` budget, it makes the MATCH wider for no candidates, and —
//! worst — it is invisible, so a consumer curating an alias table gets no signal
//! that half the table is dead against their brain.
//!
//! These tests pin the three properties the constraint must have:
//!   1. no admitted term is absent from the index's real vocabulary;
//!   2. a candidate set with **no** vocabulary overlap yields an explicit
//!      `NoVocabulary` signal, not silent fallback noise;
//!   3. the constraint is decided by the index's **tokenizer**, not by string
//!      equality against a term list — `sisters` must survive against a corpus
//!      that only contains `sister`, because porter stems both to `sister`.

use std::path::{Path, PathBuf};

use spectral_core::visibility::Visibility;
use spectral_graph::brain::{Brain, BrainConfig, ExpansionOutcome, RecallTopKConfig};
use tempfile::TempDir;

fn open_brain(tmp: &Path, aliases: Option<&Path>, constrain: bool) -> Brain {
    let dir = tmp.join("brain");
    std::fs::create_dir_all(&dir).unwrap();
    Brain::open(BrainConfig {
        data_dir: dir,
        ontology_path: PathBuf::from("tests/fixtures/brain_ontology.toml"),
        query_aliases_path: aliases.map(|p| p.to_path_buf()),
        constrain_expansion_to_vocabulary: constrain,
        ..Default::default()
    })
    .unwrap()
}

fn write_aliases(tmp: &Path, json: &str) -> PathBuf {
    let p = tmp.join("aliases.json");
    std::fs::write(&p, json).unwrap();
    p
}

/// (1) The load-bearing property: an admitted expansion term always exists in
/// the index. `kubernetes`/`helm` are in the alias table but not in the brain.
#[test]
fn expansion_never_emits_a_term_absent_from_the_index_vocabulary() {
    let tmp = TempDir::new().unwrap();
    let aliases = write_aliases(
        tmp.path(),
        r#"{"ceo": ["chief", "executive", "kubernetes", "helm"]}"#,
    );
    let brain = open_brain(tmp.path(), Some(&aliases), true);
    brain
        .remember(
            "budget",
            "The chief executive approved the budget",
            Visibility::Private,
        )
        .unwrap();

    let expansion = brain.expand_query_audited("ceo");

    assert_eq!(expansion.outcome, ExpansionOutcome::Expanded);
    for term in &expansion.terms {
        assert!(
            !term.eq_ignore_ascii_case("kubernetes") && !term.eq_ignore_ascii_case("helm"),
            "expansion emitted a term the index cannot match: {term} in {:?}",
            expansion.terms
        );
    }
    assert!(
        expansion.admitted.iter().any(|t| t == "chief")
            && expansion.admitted.iter().any(|t| t == "executive"),
        "in-vocabulary aliases must survive: {:?}",
        expansion.admitted
    );
    assert_eq!(
        expansion.rejected,
        vec!["kubernetes".to_string(), "helm".to_string()],
        "the audit must name every rejected term, in candidate order"
    );
}

/// (2) No overlap at all is an explicit signal, not a fallback.
#[test]
fn an_expansion_with_no_vocabulary_overlap_reports_no_vocabulary_not_noise() {
    let tmp = TempDir::new().unwrap();
    let aliases = write_aliases(tmp.path(), r#"{"k8s": ["kubernetes", "helm"]}"#);
    let brain = open_brain(tmp.path(), Some(&aliases), true);
    brain
        .remember(
            "budget",
            "The chief executive approved the budget",
            Visibility::Private,
        )
        .unwrap();

    let expansion = brain.expand_query_audited("k8s rollout");

    assert_eq!(
        expansion.outcome,
        ExpansionOutcome::NoVocabulary,
        "no candidate exists in the index: the caller must be told so"
    );
    assert!(
        expansion.admitted.is_empty(),
        "nothing may be admitted: {:?}",
        expansion.admitted
    );
    assert_eq!(
        expansion.terms, expansion.base_terms,
        "the query is left exactly as tokenized — no noise terms appended"
    );
}

/// (3) Membership is decided by the index's tokenizer, not by string equality
/// against a dumped term list: the porter index stores `sister`, and the
/// candidate `sisters` must still be admitted because the index matches it.
/// A naive `vocabulary.contains("sisters")` implementation fails here.
#[test]
fn a_stemmed_match_counts_as_vocabulary_even_though_the_surface_form_differs() {
    let tmp = TempDir::new().unwrap();
    let aliases = write_aliases(tmp.path(), r#"{"siblings": ["sisters", "kubernetes"]}"#);
    let brain = open_brain(tmp.path(), Some(&aliases), true);
    brain
        .remember(
            "fam",
            "Alice mentioned her sister often",
            Visibility::Private,
        )
        .unwrap();

    let expansion = brain.expand_query_audited("siblings");

    assert!(
        expansion.admitted.iter().any(|t| t == "sisters"),
        "porter stems `sisters` to `sister`, which the index holds: {expansion:?}"
    );
    assert_eq!(expansion.rejected, vec!["kubernetes".to_string()]);
}

/// The switch is real: with the constraint off, the same brain emits the dead
/// term. Without this the properties above could pass vacuously.
#[test]
fn unconstrained_expansion_still_emits_the_dead_term() {
    let tmp = TempDir::new().unwrap();
    let aliases = write_aliases(tmp.path(), r#"{"ceo": ["chief", "kubernetes"]}"#);
    let brain = open_brain(tmp.path(), Some(&aliases), false);
    brain
        .remember(
            "budget",
            "The chief executive approved the budget",
            Visibility::Private,
        )
        .unwrap();

    let expansion = brain.expand_query_audited("ceo");
    assert_eq!(expansion.outcome, ExpansionOutcome::Unconstrained);
    assert!(
        expansion.terms.iter().any(|t| t == "kubernetes"),
        "unconstrained expansion is the legacy behaviour: {:?}",
        expansion.terms
    );
}

/// Dropping zero-posting terms cannot change what an OR-of-terms FTS query
/// returns, because such a term matches no row and contributes nothing to
/// bm25. This is the retrieval-neutrality guard the eval measures at scale.
#[test]
fn constraining_the_expansion_does_not_change_what_recall_returns() {
    let corpus = [
        ("m1", "The chief executive approved the budget"),
        ("m2", "A chief engineer reviewed the executive summary"),
        ("m3", "Unrelated note about gardening"),
    ];
    let table = r#"{"ceo": ["chief", "executive", "kubernetes", "helm", "kafka"]}"#;

    let mut runs = Vec::new();
    for constrain in [false, true] {
        let tmp = TempDir::new().unwrap();
        let aliases = write_aliases(tmp.path(), table);
        let brain = open_brain(tmp.path(), Some(&aliases), constrain);
        for (k, c) in corpus {
            brain.remember(k, c, Visibility::Private).unwrap();
        }
        let hits = brain
            .recall_topk_fts("ceo", &RecallTopKConfig::default(), Visibility::Private)
            .unwrap();
        runs.push(hits.into_iter().map(|h| h.key).collect::<Vec<_>>());
    }
    assert!(!runs[0].is_empty(), "the bridge must fire at all");
    assert_eq!(
        runs[0], runs[1],
        "constrained recall must return the same rows in the same order"
    );
}

/// The vocabulary is dumpable: an audit can see what the index actually holds.
#[test]
fn the_index_vocabulary_is_dumpable_and_holds_only_indexed_terms() {
    let tmp = TempDir::new().unwrap();
    let brain = open_brain(tmp.path(), None, true);
    brain
        .remember(
            "budget",
            "The chief executive approved the budget",
            Visibility::Private,
        )
        .unwrap();

    let vocab = brain.index_vocabulary(500).unwrap();
    assert!(!vocab.is_empty(), "a populated brain has a vocabulary");
    assert!(
        vocab.iter().any(|v| v.term == "chief"),
        "an indexed term must appear: {vocab:?}"
    );
    assert!(
        !vocab.iter().any(|v| v.term.contains("kubernetes")),
        "a term never written must not appear"
    );
    assert!(
        vocab.iter().all(|v| v.documents >= 1),
        "every dumped term is carried by at least one document"
    );
}
