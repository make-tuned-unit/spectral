use spectral::{
    recognition::{
        normalized_tokens,
        order::{OrderCues, OrderExample, OrderModel},
        InMemoryRecognitionStore, RecognitionConfig, RecognitionEngine,
    },
    Brain, RecognitionContext, RememberOpts,
    Visibility::{Private, Public},
};

const PRIOR: &str = "Helena sent the revised invoice from Madrid to Seattle on Tuesday morning";
const SWAP: &str = "Helena sent the revised invoice from Seattle to Madrid on Tuesday morning";

fn model() -> OrderModel {
    let samples: Vec<_> = (0..64)
        .map(|i| {
            OrderExample::new(
                PRIOR,
                if i % 2 == 0 { PRIOR } else { SWAP },
                i % 2 == 0,
                OrderCues::Landmarks,
            )
            .unwrap()
        })
        .collect();
    OrderModel::fit(&samples, 8).unwrap()
}

#[test]
fn inspectable_reversal_and_no_guess_for_repeated_keys() {
    let m = model();
    let original = m.review(PRIOR, PRIOR).unwrap();
    let moved = m.review(PRIOR, SWAP).unwrap();
    assert!(original.margin > 0.0 && moved.margin < 0.0);
    assert!(original.witness.is_none());
    let w = moved.witness.unwrap();
    assert!(w.first.prior < w.second.prior && w.first.observed > w.second.observed);
    let left = normalized_tokens(PRIOR);
    let right = normalized_tokens(SWAP);
    for link in [w.first, w.second] {
        assert_eq!(left[link.prior], right[link.observed]);
    }
    let repeated = m
        .review("Madrid Seattle Madrid", "Seattle Madrid Madrid")
        .unwrap();
    assert_eq!(repeated.shared_landmarks, 1);
    assert!(repeated.witness.is_none());
    assert!(m.review("", SWAP).is_none());
    assert!(m.review(PRIOR, &"cargo ".repeat(129)).is_none());
    assert!(m.review(&"x".repeat(16385), SWAP).is_none());
}

#[test]
fn scores_are_reproducible_and_models_have_no_source_text() {
    let bytes = model().to_bytes();
    assert_eq!(bytes, model().to_bytes());
    assert!(!String::from_utf8_lossy(&bytes).contains("Madrid"));
    let loaded = OrderModel::from_bytes(&bytes).unwrap();
    assert_eq!(loaded.review(PRIOR, SWAP), model().review(PRIOR, SWAP));
    let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for (key, v) in [
        ("version", serde_json::json!(0)),
        ("trees", serde_json::json!([])),
        ("text", serde_json::json!(PRIOR)),
        ("cues", serde_json::json!("unknown")),
    ] {
        let mut altered = wire.clone();
        altered[key] = v;
        assert!(OrderModel::from_bytes(&serde_json::to_vec(&altered).unwrap()).is_none());
    }
    let mut altered = wire.clone();
    altered["trees"][0]["splits"][0][0] = serde_json::json!(255);
    assert!(OrderModel::from_bytes(&serde_json::to_vec(&altered).unwrap()).is_none());
    assert!(OrderModel::fit(&[], 1).is_none());
    let samples = [
        OrderExample::new(PRIOR, PRIOR, true, OrderCues::Landmarks).unwrap(),
        OrderExample::new(PRIOR, SWAP, false, OrderCues::Bag).unwrap(),
    ];
    assert!(OrderModel::fit(&samples, 1).is_none());
}

#[test]
fn missing_source_and_no_overlap_are_distinct() -> anyhow::Result<()> {
    let mut engine = RecognitionEngine::new(
        InMemoryRecognitionStore::default(),
        RecognitionConfig::default(),
    );
    engine.enroll("prior", PRIOR)?;
    let hits = engine.recognize(PRIOR)?;
    assert!(!hits.traces.is_empty());
    let m = model();
    assert!(m.review_traces(PRIOR, &hits, |_| None).is_none());
    let unrelated = "A morning ferry leaves Madrid for the northern harbor";
    engine.enroll("other", unrelated)?;
    let candidates = engine
        .recognize("A morning ferry leaves Seattle for the long crossing to Victoria today")?;
    let checked = m
        .review_traces(
            "A morning ferry leaves Seattle for the long crossing to Victoria today",
            &candidates,
            |id| Some(if id == "prior" { PRIOR } else { unrelated }),
        )
        .unwrap();
    assert!(!candidates.traces.is_empty());
    assert_eq!(checked.agreement(), None);
    Ok(())
}

#[test]
fn review_respects_scope_after_restart_without_mutating_recognition() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut ids = Vec::new();
    {
        let brain = Brain::open(dir.path())?;
        for (key, body, day, visibility, session) in [
            ("prior", PRIOR, 1, Public, "closed"),
            ("hidden", SWAP, 1, Private, "hidden"),
            ("self", SWAP, 2, Public, "current"),
            ("same time", SWAP, 3, Public, "other"),
            ("future", SWAP, 4, Public, "future"),
        ] {
            let saved = brain.remember_with(
                key,
                body,
                RememberOpts {
                    visibility,
                    session_id: Some(session.into()),
                    created_at: Some(format!("2025-04-0{day}T00:00:00Z").parse()?),
                    ..Default::default()
                },
            )?;
            assert!(saved.derivation_warnings.is_empty());
            ids.push(saved.memory_id);
        }
    }
    let brain = Brain::open(dir.path())?;
    let ctx = RecognitionContext::empty()
        .with_session("current")
        .with_now("2025-04-03T00:00:00Z".parse()?);
    let m = model();
    let baseline = brain.recognize_situation(&[SWAP], Public, &ctx, 0)?;
    let (verdict, reviews) = brain.review_recognition(SWAP, Public, &ctx, &m)?;
    assert_eq!(
        serde_json::to_value(&baseline.recognition[0])?,
        serde_json::to_value(&verdict)?
    );
    assert_eq!(
        reviews.sources,
        vec![(ids[0].clone(), m.review(PRIOR, SWAP).unwrap())]
    );
    assert!(reviews.agreement().unwrap() < 0.5);
    let (_, more) = brain.review_recognition(SWAP, Private, &ctx, &m)?;
    assert!(more.sources.iter().any(|(id, _)| id == &ids[1]));
    assert!(more.sources.iter().all(|(id, _)| ids[..2].contains(id)));
    for (visibility, expected) in [(Public, reviews), (Private, more)] {
        let (ordinary, _) = brain.review_recognition(SWAP, visibility, &ctx, &m)?;
        let (same, consensus) = brain.review_consensus(SWAP, visibility, &ctx, &m)?;
        assert_eq!(serde_json::to_value(ordinary)?, serde_json::to_value(same)?);
        assert_eq!(consensus.sources, expected.sources);
        assert!(!consensus.omitted_boundary);
    }
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn review_limit_is_independent_of_the_display_limit() -> anyhow::Result<()> {
    let m = model();
    for limit in [0, 1, 5, 40] {
        let mut config = RecognitionConfig::default();
        config.score.max_traces = limit;
        let mut engine = RecognitionEngine::new(InMemoryRecognitionStore::default(), config);
        for i in (0..20).rev() {
            engine.enroll(&i.to_string(), PRIOR)?;
        }
        let before = serde_json::to_value(engine.recognize(SWAP)?)?;
        let (hits, window) = engine.recognize_for_review(SWAP)?;
        assert_eq!(before, serde_json::to_value(hits)?);
        assert_eq!(before, serde_json::to_value(engine.recognize(SWAP)?)?);
        assert_eq!(window.traces().len(), 20);
        let last = window.traces().last().unwrap().memory_id.as_str();
        assert!(window
            .review(SWAP, &m, |id| (id != last).then_some(PRIOR))
            .is_none());
        let review = window.review(SWAP, &m, |_| Some(PRIOR)).unwrap();
        assert_eq!(review.sources.len(), 20);
        assert!(review.agreement().unwrap() < 0.5);
    }
    Ok(())
}

#[test]
fn exclusions_precede_boundary_selection_even_for_large_sqlite_ties() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let m = model();
    for i in 0..40 {
        let saved = brain.remember_with(
            &format!("source-{i}"),
            PRIOR,
            RememberOpts {
                visibility: if i < 36 { Public } else { Private },
                session_id: Some(if i < 32 { "past" } else { "current" }.into()),
                created_at: Some("2025-04-01T00:00:00Z".parse()?),
                ..Default::default()
            },
        )?;
        assert!(saved.derivation_warnings.is_empty());
    }
    let ctx = RecognitionContext::empty().with_now("2025-04-02T00:00:00Z".parse()?);
    let (ordinary, none) = brain.review_consensus(SWAP, Public, &ctx, &m)?;
    assert_eq!(ordinary.traces.len(), 5);
    assert!(none.omitted_boundary);
    assert_eq!(none.agreement(), None);
    let ctx = ctx.with_session("current");
    let (hits, complete) = brain.review_consensus(SWAP, Public, &ctx, &m)?;
    assert_eq!(hits.traces.len(), 5);
    assert_eq!(complete.sources.len(), 32);
    assert!(!complete.omitted_boundary);
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
