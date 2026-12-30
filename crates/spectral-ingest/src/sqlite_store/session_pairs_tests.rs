//! Session pairs are worked out when read, never stored, and must count
//! exactly as the stored rows of earlier versions did.
use super::*;
use spectral_core::visibility::Visibility;
use std::collections::{BTreeMap, BTreeSet};

/// A small deterministic generator, so a failure reproduces.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

type Pair = (String, String);

fn pair(a: &str, b: &str) -> Pair {
    if a < b {
        (a.into(), b.into())
    } else {
        (b.into(), a.into())
    }
}

/// Saves into sessions and logs retrievals. Returns the pair counts that
/// the retrieval events and the sessions each imply.
async fn history(store: &SqliteStore, seed: u64) -> (BTreeMap<Pair, i64>, BTreeMap<Pair, i64>) {
    let mut rng = Lcg(seed);
    let ids: Vec<String> = (0..12).map(|i| format!("m{i:02}")).collect();
    for id in &ids {
        let mut memory = super::tests_support::memory(id, "w");
        memory.content = format!("note {id}");
        store.write(&memory, &[]).await.unwrap();
    }
    let mut sessions = BTreeMap::<Pair, i64>::new();
    for s in 0..5 {
        let members: BTreeSet<&String> = (0..rng.below(6))
            .map(|_| &ids[rng.below(12) as usize])
            .collect();
        for &m in &members {
            store
                .associate_memory_session(m, &format!("s{s}"))
                .await
                .unwrap();
        }
        let members: Vec<_> = members.into_iter().collect();
        for (i, a) in members.iter().enumerate() {
            for b in &members[i + 1..] {
                *sessions.entry(pair(a, b)).or_default() += 1;
            }
        }
    }
    let mut events = BTreeMap::<Pair, i64>::new();
    for e in 0..8 {
        let hit: BTreeSet<&String> = (0..rng.below(5))
            .map(|_| &ids[rng.below(12) as usize])
            .collect();
        let hit: Vec<_> = hit.into_iter().collect();
        store
            .conn()
            .execute(
                "INSERT INTO retrieval_events (query_hash, timestamp, memory_ids_json, method)
                 VALUES (?1, '2026-01-01T00:00:00Z', ?2, 'cascade')",
                params![format!("q{e}"), serde_json::to_string(&hit).unwrap()],
            )
            .unwrap();
        for (i, a) in hit.iter().enumerate() {
            for b in &hit[i + 1..] {
                *events.entry(pair(a, b)).or_default() += 1;
            }
        }
    }
    (events, sessions)
}

fn sum(a: &BTreeMap<Pair, i64>, b: &BTreeMap<Pair, i64>) -> BTreeMap<Pair, i64> {
    let mut all = a.clone();
    for (k, v) in b {
        *all.entry(k.clone()).or_default() += v;
    }
    all
}

/// What `related_memories` and `recommend_by_lift` must return for `co`.
async fn check(store: &SqliteStore, co: &BTreeMap<Pair, i64>) {
    let mut occ = BTreeMap::<&str, i64>::new();
    for ((a, b), n) in co {
        *occ.entry(a).or_default() += n;
        *occ.entry(b).or_default() += n;
    }
    let total: i64 = co.values().sum();
    for i in 0..12 {
        let id = format!("m{i:02}");
        let mut related: Vec<(String, i64)> = co
            .iter()
            .filter_map(|((a, b), n)| {
                (*a == id)
                    .then(|| (b.clone(), *n))
                    .or_else(|| (*b == id).then(|| (a.clone(), *n)))
            })
            .collect();
        related.sort_by(|x, y| y.1.cmp(&x.1).then_with(|| x.0.cmp(&y.0)));
        let got = store.related_memories(&id, 100).await.unwrap();
        let got: Vec<_> = got
            .into_iter()
            .map(|r| (r.memory_id, r.co_count as i64))
            .collect();
        assert_eq!(got, related, "related to {id}");

        let lift = |other: &str, n: i64| (n * total) as f64 / (occ[&*id] * occ[other]) as f64;
        let mut want: Vec<(String, i64, f64)> = related
            .iter()
            .filter(|r| r.1 >= 2)
            .map(|(o, n)| (o.clone(), *n, lift(o, *n)))
            .collect();
        want.sort_by(|x, y| {
            y.2.total_cmp(&x.2)
                .then(y.1.cmp(&x.1))
                .then_with(|| x.0.cmp(&y.0))
        });
        let got = store.recommend_by_lift(&id, 100, 2).await.unwrap();
        let got: Vec<_> = got
            .into_iter()
            .map(|r| (r.memory_id, r.co_count as i64, r.lift))
            .collect();
        assert_eq!(got, want, "lift from {id}");
    }
}

#[tokio::test]
async fn sessions_store_no_pairs_and_count_once_per_session() {
    for seed in 1..=20 {
        let store = SqliteStore::open_in_memory().unwrap();
        let (events, sessions) = history(&store, seed).await;
        let rows: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM co_retrieval_pairs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "a session must not store pair rows");
        check(&store, &sessions).await;

        let all = sum(&events, &sessions);
        assert_eq!(store.rebuild_co_retrieval_index().await.unwrap(), all.len());
        check(&store, &all).await;

        let only = vec!["cascade".to_string()];
        let filtered = store.rebuild_co_retrieval_index_for_methods(&only).await;
        assert_eq!(filtered.unwrap(), events.len());
        check(&store, &events).await;
    }
}

/// A brain written by an earlier version stored a row for each pair in a
/// session, on top of the retrieval pairs. Opening it removes those rows once.
#[tokio::test]
async fn an_old_brain_loses_its_stored_session_pairs_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let (events, sessions) = {
        let store = SqliteStore::open(&path).unwrap();
        let (events, sessions) = history(&store, 7).await;
        store
            .rebuild_co_retrieval_index_for_methods(&["cascade".into()])
            .await
            .unwrap();
        let conn = store.conn();
        for ((a, b), n) in &sessions {
            conn.execute(
                "INSERT INTO co_retrieval_pairs (memory_id_a, memory_id_b, co_count, last_updated)
                 VALUES (?1, ?2, ?3, 'then')
                 ON CONFLICT(memory_id_a, memory_id_b) DO UPDATE SET co_count = co_count + ?3",
                params![a, b, n],
            )
            .unwrap();
        }
        conn.execute_batch("DROP TABLE co_retrieval_state").unwrap();
        (events, sessions)
    };
    let all = sum(&events, &sessions);
    let store = SqliteStore::open(&path).unwrap();
    check(&store, &all).await;
    drop(store);
    let store = SqliteStore::open(&path).unwrap();
    check(&store, &all).await;
}

/// Saves that alternate between two supplied episodes count in each one.
#[tokio::test]
async fn alternating_episodes_each_count_their_own_saves() {
    use crate::ingest::{ingest_with, IngestConfig, IngestOpts};
    let store = SqliteStore::open_in_memory().unwrap();
    let config = IngestConfig::default();
    for i in 0..20 {
        let episode = if i % 2 == 0 { "first" } else { "second" };
        let opts = IngestOpts {
            episode_id: Some(episode.into()),
            ..Default::default()
        };
        let text = format!("Message {i} of the {episode} conversation, about the ferry");
        let (id, key) = (format!("m{i}"), format!("k{i}"));
        ingest_with(
            &id, &key, &text, "core", 0.0, "private", &config, &store, opts,
        )
        .await
        .unwrap();
    }
    let episodes = store.list_episodes(None, 10).await.unwrap();
    let mut counts: Vec<_> = episodes
        .iter()
        .map(|e| (e.id.as_str(), e.memory_count))
        .collect();
    counts.sort_unstable();
    assert_eq!(counts, [("first", 10), ("second", 10)]);
    for e in &episodes {
        let preview = e.summary_preview.as_deref().unwrap();
        assert!(preview.starts_with(if e.id == "first" {
            "Message 0 "
        } else {
            "Message 1 "
        }));
    }
}

/// The statement keeps the rule the earlier read-and-rewrite applied: a
/// preview is replaced only by a strong note, and a missing one stays missing.
#[tokio::test]
async fn joining_an_episode_replaces_its_preview_as_before() {
    let store = SqliteStore::open_in_memory().unwrap();
    let join = |id: &str, preview: &str, signal_score: f64| EpisodeJoin {
        id: id.into(),
        wing: "w".into(),
        at: "2026-01-01 00:00:00".into(),
        preview: preview.into(),
        signal_score,
        visibility: Visibility::Private,
    };
    let cases = [
        // (stored preview, new signal, expected preview)
        (Some("a long enough preview"), 0.9, Some("new")),
        (
            Some("a long enough preview"),
            0.7,
            Some("a long enough preview"),
        ),
        (Some("short"), 0.7, Some("new")),
        (Some("short"), 0.4, Some("short")),
        (None, 0.9, None),
    ];
    for (i, (stored, signal, expected)) in cases.into_iter().enumerate() {
        let id = format!("e{i}");
        let episode = Episode {
            id: id.clone(),
            started_at: "2025-12-31 00:00:00".into(),
            ended_at: "2025-12-31 00:00:00".into(),
            memory_count: 3,
            wing: "w".into(),
            summary_preview: stored.map(String::from),
        };
        store.write_episode(&episode).await.unwrap();
        store.join_episode(&join(&id, "new", signal)).await.unwrap();
        let stored = store.list_episodes(None, 100).await.unwrap();
        let got = stored.into_iter().find(|e| e.id == id).unwrap();
        let want = join(&id, "new", signal).applied_to(Some(episode), Visibility::Private);
        assert_eq!(got.summary_preview.as_deref(), expected, "case {i}");
        assert_eq!(
            format!("{got:?}"),
            format!("{want:?}"),
            "case {i}: the statement and the default agree"
        );
    }
}

/// Readers of a public note see which episode it joined. So the choice, the
/// end of the episode and its wing follow only what they may see as well.
#[tokio::test]
async fn hidden_saves_neither_choose_nor_prolong_an_episode_for_others() {
    use Visibility::{Private, Public, Team};
    let at = |minute: u32| format!("2026-01-01 10:{minute:02}:00");
    let store = SqliteStore::open_in_memory().unwrap();
    let save = async |id: &str, wing: &str, minute: u32, visibility| {
        let join = EpisodeJoin {
            id: id.into(),
            wing: wing.into(),
            at: at(minute),
            preview: "a preview that is long enough".into(),
            signal_score: 0.5,
            visibility,
        };
        store.join_episode(&join).await.unwrap();
    };
    let recent = async |since: u32, visibility| {
        let found = store.find_recent_episode("w", &at(since), visibility);
        found.await.unwrap().map(|e| (e.id, e.ended_at))
    };
    let is = |id: &str, minute: u32| Some((id.to_owned(), at(minute)));

    save("open", "w", 1, Public).await;
    save("vault", "w", 5, Private).await;
    save("crew", "w", 7, Team).await;
    assert_eq!(recent(0, Public).await, is("open", 1));
    assert_eq!(recent(0, Team).await, is("crew", 7));
    assert_eq!(recent(6, Public).await, None);

    // A private note in the public episode leaves its end where it was.
    save("open", "w", 9, Private).await;
    assert_eq!(recent(0, Public).await, is("open", 1));
    save("open", "w", 11, Public).await;
    assert_eq!(recent(0, Private).await, is("open", 11));

    // The first public note in a hidden episode gives it its wing.
    save("late", "hidden", 12, Private).await;
    save("late", "w", 13, Public).await;
    save("late", "hidden", 14, Team).await;
    assert_eq!(recent(0, Public).await, is("late", 13));
}
