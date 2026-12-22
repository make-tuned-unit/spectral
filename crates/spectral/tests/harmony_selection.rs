//! Delivery rules are separate from authorization and apply to every channel.
use spectral::{
    Brain,
    EvidenceSelection::{self, All, Distinct, ToolResults, UserMessages},
    HarmonyConfig, MemoryOutcome, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

fn store(brain: &Brain, key: &str, text: &str) -> anyhow::Result<()> {
    brain.remember_with(
        key,
        text,
        RememberOpts {
            visibility: Public,
            episode_id: Some(key.into()),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn config(selection: EvidenceSelection) -> HarmonyConfig {
    HarmonyConfig {
        selection,
        lexical_pool: 2,
        ..HarmonyConfig::full()
    }
}

#[test]
fn unique_sources_survive_the_cutoff_and_only_delivered_copies_can_get_credit() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for i in 0..8 {
        store(&brain, &format!("copy{i}"), "User: cobalt gateway")?;
    }
    store(&brain, "second", "User: The cobalt rail needs maintenance.")?;
    let req = TurnRequest::query("cobalt gateway", Public);
    let all = brain
        .prepare_turn(&req)
        .with_harmony_kept(config(All), 2, 6000)
        .deliver()?;
    assert_eq!(all.turn.hits.len(), 2);
    assert!(all.turn.hits.iter().all(|h| h.key.starts_with("copy")));
    for selection in [Distinct, UserMessages] {
        let found = brain
            .prepare_turn(&req)
            .with_harmony_kept(config(selection), 2, 6000)
            .deliver()?;
        assert_eq!(found.harmony.len(), 2);
        assert!(found.turn.receipt.delivered_key("second"));
        let delivered = (0..8)
            .map(|i| format!("copy{i}"))
            .filter(|k| found.turn.receipt.delivered_key(k))
            .collect::<Vec<_>>();
        assert_eq!(delivered.len(), 1);
        let skipped = if delivered[0] == "copy0" {
            "copy1"
        } else {
            "copy0"
        };
        assert!(brain
            .record_turn_outcome(&found.turn.receipt, &[(skipped, MemoryOutcome::Used)])
            .is_err());
    }
    Ok(())
}

#[test]
fn oversized_matches_do_not_exhaust_the_candidate_pool() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let short = "User: cobalt";
    for i in 0..5 {
        store(
            &brain,
            &format!("report{i}"),
            &format!("User: cobalt gateway portal {i}"),
        )?;
    }
    store(&brain, "fits", short)?;
    let req = TurnRequest::query("cobalt gateway portal", Public);
    for selection in [All, UserMessages] {
        let ranked = brain
            .prepare_turn(&req)
            .with_harmony_kept(config(selection), 2, 6000)
            .deliver()?;
        assert!(!ranked.turn.receipt.delivered_key("fits"));
        for bytes in [0, short.len(), short.len() + 1] {
            let found = brain
                .prepare_turn(&req)
                .with_harmony_kept(config(selection), 2, bytes)
                .deliver()?;
            assert_eq!(
                found.turn.receipt.delivered_key("fits"),
                bytes > short.len()
            );
            assert_eq!(found.harmony.len(), usize::from(bytes > short.len()));
            if let Some(hit) = found.harmony.first() {
                assert!(hit.rescued_by.is_empty(), "fits in lexical search too");
            }
        }
    }
    Ok(())
}

#[test]
fn role_filters_use_only_explicit_labels_and_track_revisions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, text) in [
        ("assistant", "Assistant: User: cobalt gateway"),
        ("group", "User Group: cobalt gateway"),
        ("plain", "Note about User: cobalt gateway"),
        ("tool", "tOoL: cobalt gateway"),
        ("human", "HUMAN: updated the cobalt gateway."),
        ("user", "User: I use the cobalt gateway."),
    ] {
        store(&brain, key, text)?;
    }
    brain.remember_with(
        "private",
        "User: cobalt gateway",
        RememberOpts {
            visibility: Private,
            ..Default::default()
        },
    )?;
    let index = brain.conversation_index(Public, &RecognitionContext::empty())?;
    for edit in [false, true] {
        if edit {
            store(&brain, "user", "Tool: I use the cobalt gateway.")?;
        }
        let req = TurnRequest::query("cobalt gateway", Public);
        for selection in [UserMessages, ToolResults] {
            let expected = match (selection, edit) {
                (UserMessages, false) => vec!["human", "user"],
                (UserMessages, true) => vec!["human"],
                (ToolResults, false) => vec!["tool"],
                _ => vec!["tool", "user"],
            };
            for cfg in [
                config(selection),
                HarmonyConfig {
                    selection,
                    ..HarmonyConfig::lexical_only()
                },
            ] {
                let kept = brain
                    .prepare_turn(&req)
                    .with_harmony_kept(cfg.clone(), 10, 6000)
                    .deliver()?;
                let supplied = brain
                    .prepare_turn(&req)
                    .with_harmony(&index, cfg, 10, 6000)
                    .deliver()?;
                assert_eq!(kept.harmony, supplied.harmony);
                let mut keys = kept
                    .harmony
                    .iter()
                    .map(|m| m.key.as_str())
                    .collect::<Vec<_>>();
                keys.sort_unstable();
                assert_eq!(keys, expected);
            }
        }
    }
    Ok(())
}

#[test]
fn prior_use_cannot_override_the_requested_source_type() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    store(&brain, "report", "Tool: The cobalt gateway failed again.")?;
    store(&brain, "user", "User: Please examine the quartz switch.")?;
    let steps = ["restart server", "open error log"];
    let past = TurnRequest::query("cobalt gateway", Public)
        .with_observations(&steps)
        .with_context(RecognitionContext::empty().with_session("prior"));
    let receipt = brain.turn_in_situation(&past)?.receipt;
    brain.record_turn_outcome(&receipt, &[("report", MemoryOutcome::Used)])?;
    let live = TurnRequest::query("quartz switch", Public)
        .with_observations(&steps)
        .with_context(RecognitionContext::empty().with_session("live"));
    for selection in [ToolResults, UserMessages] {
        let got = brain
            .prepare_turn(&live)
            .with_situated_harmony(None, config(selection), 4, 6000)
            .deliver()?;
        assert_eq!(got.harmony.len(), 1);
        assert_eq!(
            got.turn.receipt.delivered_key("report"),
            selection == ToolResults
        );
        assert_eq!(
            got.turn.receipt.delivered_key("user"),
            selection == UserMessages
        );
    }
    Ok(())
}
