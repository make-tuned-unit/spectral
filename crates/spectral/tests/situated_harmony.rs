//! Can prior use change retrieval, without turning a guess into an observation?
use spectral::{
    Brain, HarmonyConfig, HarmonyLayer,
    MemoryOutcome::{self, Ignored, Used, Wrong},
    RecognitionContext, RenderOptions, SituationBasis, TurnPolicyVersion, TurnRequest,
    Visibility::{self, Private, Public},
};
use tempfile::TempDir;

const A: &[&str] = &["open ledger", "write staging file", "row 218 paused"];
const B: &[&str] = &["write staging file", "open ledger", "row 218 paused"];
const SIMILAR: &[&str] = &["open ledger", "write staging file", "row 537 paused"];
const QUESTION: &str = "quartz";
const GUIDE: &str = "Restart the cobalt spindle after cooling.";

fn fixture(dir: &TempDir) -> anyhow::Result<Brain> {
    let b = Brain::open(dir.path())?;
    for (key, text) in [
        ("guide", GUIDE),
        ("other", "Rebalance the indigo valve."),
        ("literal", "Quartz inspection labels."),
    ] {
        b.remember_with(
            key,
            text,
            spectral::RememberOpts {
                visibility: Public,
                episode_id: Some(key.to_string()),
                ..Default::default()
            },
        )?;
    }
    Ok(b)
}

fn report(
    brain: &Brain,
    steps: &[&str],
    session: &str,
    source: &str,
    result: MemoryOutcome,
    visibility: Visibility,
) -> anyhow::Result<()> {
    let q = if source == "guide" {
        "cobalt spindle"
    } else {
        "indigo valve"
    };
    let req = TurnRequest::query(q, visibility)
        .with_observations(steps)
        .with_context(RecognitionContext::empty().with_session(session));
    let receipt = brain.turn_in_situation(&req)?.receipt;
    assert!(receipt.delivered_key(source));
    brain.record_turn_outcome(&receipt, &[(source, result)])?;
    Ok(())
}

fn live<'a>(steps: &'a [&'a str], session: &str) -> TurnRequest<'a> {
    TurnRequest::query(QUESTION, Public)
        .with_context(RecognitionContext::empty().with_session(session))
        .with_observations(steps)
}

#[test]
fn a_repeated_situation_can_recover_a_missing_source_before_packing() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = fixture(&dir)?;
    for id in ["one", "two"] {
        report(&brain, A, id, "guide", Used, Public)?;
        report(&brain, B, id, "other", Used, Public)?;
    }
    drop(brain);
    let brain = Brain::open(dir.path())?;
    for (steps, expected) in [(A, "guide"), (B, "other")] {
        let req = live(steps, "new-run");
        let cfg = HarmonyConfig {
            lexical_pool: 1,
            ..HarmonyConfig::lexical_only()
        };
        let old = brain
            .prepare_turn(&req)
            .with_harmony_kept(cfg.clone(), 1, 500)
            .with_history()
            .with_ledger_outcomes()
            .deliver()?;
        assert_eq!(old.turn.hits[0].key, "literal");
        let found = brain
            .prepare_turn(&req)
            .with_situated_harmony(None, cfg, 1, 500)
            .with_ledger_outcomes()
            .with_graph()
            .with_structural_analogies(2)
            .deliver()?;
        assert_eq!(
            found.turn.receipt.policy,
            TurnPolicyVersion::SituatedHarmonyV1
        );
        assert_eq!(found.turn.hits.len(), 1);
        assert_eq!(found.turn.hits[0].key, expected);
        assert!(found.turn.receipt.delivered_key(expected));
        assert!(!found.turn.receipt.delivered_key("literal"));
        assert_eq!(found.prior_outcomes.len(), 1);
        assert!(found.similar_outcomes.is_empty());
        let h = &found.harmony[0];
        assert_eq!(h.key, expected);
        assert_eq!(h.lexical_rank, None);
        assert_eq!(h.rescued_by, [HarmonyLayer::Situation]);
        let support = h.situation.unwrap();
        assert_eq!(support.basis, SituationBasis::Exact);
        assert_eq!(support.used_sessions, 2);
        assert_eq!(h.fused_score, support.contribution);
        assert_eq!(
            found
                .harmony_telemetry
                .as_ref()
                .unwrap()
                .rescued_by_situation,
            1
        );
        assert_eq!(found.outcome_adjustments[0].multiplier, 1.0);
        assert!(found
            .render_evidence_pack(&RenderOptions::published())
            .contains("situation"));
        assert!(brain
            .record_turn_outcome(&found.turn.receipt, &[("literal", Used)])
            .is_err());
        brain.record_turn_outcome(&found.turn.receipt, &[(expected, Used)])?;
        assert_eq!(
            brain.situation_outcomes(
                steps,
                Public,
                &RecognitionContext::empty().with_session("audit")
            )?[0]
                .used_sessions,
            3
        );
    }
    Ok(())
}

/// Ranking stops counting uses where no more of them can change a score.
/// Neither a precedent nor the counts shown to the caller may be cut short.
#[test]
fn every_use_that_matters_is_counted() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = fixture(&dir)?;
    let ask = |steps: &[&str], shown: bool| {
        let mut request = live(steps, "live");
        request.query = Some("cobalt spindle");
        let words_and_reports = HarmonyConfig {
            enable_ledger_veto: true,
            ..HarmonyConfig::lexical_only()
        };
        let plan =
            brain
                .prepare_turn(&request)
                .with_situated_harmony(None, words_and_reports, 1, 500);
        match shown {
            true => plan.with_ledger_outcomes().deliver(),
            false => plan.deliver(),
        }
    };
    let elsewhere = ["inspect hinge", "close hatch"];
    let score = || -> anyhow::Result<f64> {
        let found = ask(&elsewhere, false)?.harmony.remove(0);
        assert_eq!((found.key.as_str(), found.situation), ("guide", None));
        Ok(found.fused_score)
    };
    let unused = score()?;
    for uses in 1..=5 {
        report(&brain, A, &format!("run {uses}"), "guide", Used, Public)?;
        let bonus = 1.0 + 0.14 * f64::from(uses.min(3)).ln_1p();
        let ratio = score()? / unused;
        assert!((ratio - bonus).abs() < 1e-9, "{uses} uses: {ratio}");
        let precedent = ask(A, false)?.harmony[0].situation.unwrap();
        assert_eq!(precedent.used_sessions, uses as usize);
    }
    report(&brain, A, "run 6", "guide", Ignored, Public)?;
    let shown = &ask(&elsewhere, true)?.outcome_adjustments[0];
    assert_eq!((shown.used_sessions, shown.ignored_sessions), (5, 1));
    Ok(())
}

#[test]
fn a_template_requires_independent_support_and_yields_to_exact_reports() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = fixture(&dir)?;
    let inspect = |session: &str| {
        let request = live(SIMILAR, session);
        brain
            .prepare_turn(&request)
            .with_situated_harmony(None, HarmonyConfig::lexical_only(), 4, 500)
            .deliver()
    };
    let baseline = inspect("live")?;
    assert_eq!(baseline.harmony.len(), 1, "{:?}", baseline.harmony);
    assert_eq!(baseline.harmony[0].key, "literal");
    for _ in 0..3 {
        report(&brain, A, "one", "guide", Used, Public)?;
    }
    assert!(!inspect("live")?.turn.receipt.delivered_key("guide"));
    report(&brain, A, "two", "guide", Used, Public)?;
    assert!(!inspect("two")?.turn.receipt.delivered_key("guide"));
    let prior = inspect("live")?;
    let trace = prior.harmony.iter().find(|h| h.key == "guide").unwrap();
    assert_eq!(trace.situation.unwrap().basis, SituationBasis::Template);
    assert_eq!(trace.situation.unwrap().used_sessions, 2);
    assert!(prior.prior_outcomes.is_empty());
    assert_eq!(prior.similar_outcomes.len(), 1);
    assert_eq!(prior.turn.hits[0].key, "literal");
    report(&brain, SIMILAR, "new", "guide", Ignored, Public)?;
    assert!(!inspect("live")?.turn.receipt.delivered_key("guide"));
    Ok(())
}

#[test]
fn scoped_feedback_can_never_bypass_the_dispute_veto_or_byte_budget() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = fixture(&dir)?;
    let empty = RecognitionContext::empty().with_session("live");
    let old = brain.conversation_index(Public, &empty)?;
    let inspect = |bytes: usize| {
        let mut request = live(A, "live");
        request.query = Some("xzyvq");
        brain
            .prepare_turn(&request)
            .with_situated_harmony(Some(&old), HarmonyConfig::full(), 1, bytes)
            .deliver()
    };
    report(&brain, A, "hidden", "guide", Used, Private)?;
    assert!(inspect(500)?.turn.hits.is_empty());
    report(&brain, A, "first", "guide", Used, Public)?;
    assert!(inspect(GUIDE.len())?.turn.hits.is_empty());
    assert_eq!(inspect(GUIDE.len() + 1)?.turn.hits[0].key, "guide");
    report(&brain, A, "hidden-dispute", "guide", Wrong, Private)?;
    assert_eq!(inspect(500)?.turn.hits[0].key, "guide");
    report(&brain, B, "second", "guide", Wrong, Public)?;
    assert!(inspect(500)?.turn.hits.is_empty());
    report(&brain, B, "second", "guide", Used, Public)?;
    assert!(inspect(500)?.turn.hits.is_empty());
    brain.remember("guide", "Changed advice.", Public)?;
    assert!(inspect(500)?.prior_outcomes.is_empty());
    brain.remember("guide", GUIDE, Public)?;
    assert!(inspect(500)?.turn.hits.is_empty());
    Ok(())
}

#[test]
fn no_feedback_no_new_hit_and_no_unlinked_delivery() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = fixture(&dir)?;
    let cfg = HarmonyConfig::full();
    let req = live(A, "live");
    let plain = brain
        .prepare_turn(&req)
        .with_harmony_kept(cfg.clone(), 5, 500)
        .deliver()?;
    let situated = brain
        .prepare_turn(&req)
        .with_situated_harmony(None, cfg.clone(), 5, 500)
        .deliver()?;
    assert_eq!(plain.harmony, situated.harmony);
    assert!(situated.prior_outcomes.is_empty());
    for req in [live(&[], "new"), live(A, "  "), live(&["x", "x"], "new")] {
        assert!(brain
            .prepare_turn(&req)
            .with_situated_harmony(None, cfg.clone(), 1, 500)
            .deliver()
            .is_err());
    }
    let mut manual = live(A, "new");
    manual.policy = TurnPolicyVersion::SituatedHarmonyV1;
    assert!(brain.turn(&manual).is_err());
    Ok(())
}
