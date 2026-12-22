//! Existing keys retain their original visibility across every write path.
use spectral::{
    Brain, HarmonyConfig, MemoryOutcome, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::{Org, Private, Public, Team},
};
use tempfile::TempDir;

#[test]
fn a_write_cannot_inherit_a_wider_audience() -> anyhow::Result<()> {
    let tmp = TempDir::new()?;
    let brain = Brain::open(tmp.path())?;
    let levels = [Public, Org, Team, Private];
    for first in levels {
        for next in levels {
            let key = format!("entry-{first:?}-{next:?}");
            let id = brain
                .remember(&key, "User: Original message.", first)?
                .memory_id;
            let before = brain.get_memory(&id)?.unwrap();
            let new_text = "User: Replacement with different clearance.";
            let update = brain.remember(&key, new_text, next);
            let after = brain.get_memory(&id)?.unwrap();
            assert_eq!(before.visibility, after.visibility);
            if next.allows(first) {
                update?;
                assert_eq!(after.content, new_text);
            } else {
                assert_eq!(after.content, before.content, "{first:?} <- {next:?}");
                assert_eq!(after.content_hash, before.content_hash);
                assert_eq!(after.signature, before.signature);
                assert!(update.is_err());
            }
        }
    }
    Ok(())
}

#[test]
fn failed_save_preserves_episode_indexes_enrollment_and_prior_receipt() -> anyhow::Result<()> {
    let tmp = TempDir::new()?;
    let brain = Brain::open(tmp.path())?;
    let old = "User: The indigo polarimeter entered calibration on Monday.";
    let id = brain.remember("plan", old, Public)?.memory_id;
    let ctx = RecognitionContext::empty().with_session("observer");
    let index = brain.conversation_index(Public, &ctx)?;
    let request = TurnRequest::query("polarimeter", Public).with_context(ctx.clone());
    let delivered = brain
        .prepare_turn(&request)
        .with_harmony_kept(HarmonyConfig::full(), 5, 2000)
        .deliver()?;
    assert!(delivered.turn.receipt.delivered_key("plan"));
    let search = |query| {
        brain.harmony_search(
            Some(&index),
            query,
            Public,
            &ctx,
            &HarmonyConfig::full(),
            5,
            2000,
        )
    };
    let before = search("polarimeter")?;
    let stored = brain.get_memory(&id)?.unwrap();
    let secret = "User: The ultraviolet prototype is restricted.";
    for message in [secret, old] {
        let rejected = brain.remember_with(
            "plan",
            message,
            RememberOpts {
                visibility: Private,
                episode_id: Some("private-episode".into()),
                session_id: Some("private-session".into()),
                ..Default::default()
            },
        );
        assert!(
            rejected.is_err(),
            "a restricted session must not attach to a public row"
        );
        let current = brain.get_memory(&id)?.unwrap();
        assert_eq!(current.episode_id, stored.episode_id);
        assert_eq!(current.signature, stored.signature);
        assert_eq!(current.content_hash, stored.content_hash);
        assert_eq!(current.content, old);
        assert_eq!(search("polarimeter")?.matches, before.matches);
        assert!(search("ultraviolet")?.matches.is_empty());
        assert!(brain.recognize_scoped(old, Public).is_ok());
    }
    brain.record_turn_outcome(&delivered.turn.receipt, &[("plan", MemoryOutcome::Used)])?;
    Ok(())
}
