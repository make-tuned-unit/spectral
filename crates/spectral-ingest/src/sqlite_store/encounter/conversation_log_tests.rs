//! A refresh that reads only the logged rows must leave the index exactly as
//! a fresh one, after any mix of local writes and clock moves.
use super::*;
use crate::sqlite_store::{CHANGE_LOG, VALID_TO_SENTINEL};
use chrono::Duration;

const QUERIES: &[&str] = &[
    "When does the ferry to Lisbon leave?",
    "What did Ana say about the pier in May 2025?",
    "Did I book seats?",
];

fn search_bits(index: &ConversationIndex) -> Result<Vec<(String, u64)>> {
    let mut out = Vec::new();
    for query in QUERIES {
        for (speaker, dates) in [(true, false), (false, true)] {
            let mut index = index.clone();
            index.set_speaker_cue(speaker);
            index.set_date_cue(dates);
            for m in index.search(query, 40, usize::MAX)? {
                out.push((m.key.clone(), m.score().to_bits()));
            }
        }
    }
    Ok(out)
}

#[test]
fn logged_refresh_equals_a_fresh_index() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut pick = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let start = parse_store_time("2025-05-01T09:00:00Z").expect("a time");
    let text = |i: usize, v: usize| {
        let who = ["Ana", "Ben", "User", "Assistant", "TODO"][i % 5];
        let what = [
            "the ferry to Lisbon",
            "seats for both of us",
            "the south pier",
            "my locker",
        ];
        format!(
            "{who}: version {v} of note {i}, about {}.",
            what[(i + v) % 4]
        )
    };
    let write = |sql: &str, values: &[&dyn rusqlite::ToSql]| -> Result<()> {
        store.conn.lock().unwrap().execute(sql, values)?;
        Ok(())
    };
    let insert = |i: usize, v: usize, episode: Option<String>, at: String, vis: &str| {
        let content = text(i, v);
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        write(
            "INSERT INTO memories(id, key, content, visibility, created_at, valid_to,
                 episode_id, content_hash)
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            &[
                &format!("k{i}"),
                &content,
                &vis,
                &at,
                &VALID_TO_SENTINEL,
                &episode,
                &hash,
            ],
        )
    };
    let stamp = |minutes: i64| (start + Duration::minutes(minutes)).to_rfc3339();
    let mut next = 0;
    for _ in 0..40 {
        let episode = Some(format!("e{}", pick(6)));
        insert(
            next,
            0,
            episode,
            stamp(next as i64),
            ["private", "team", "public"][pick(3)],
        )?;
        next += 1;
    }
    let mut clock = 60;
    let before = |clock: i64| start + Duration::minutes(clock);
    let mut indexes = [Visibility::Private, Visibility::Team, Visibility::Public]
        .map(|v| store.conversation_index(v, before(clock), None))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let mut logged = 0;
    for round in 0..120 {
        for _ in 0..1 + pick(3) {
            let key = format!("k{}", pick(next));
            let version = 1 + pick(3);
            match pick(9) {
                0 | 1 => {
                    let episode = [None, Some(String::new()), Some(format!("e{}", pick(6)))];
                    let at = stamp(clock - pick(30) as i64);
                    let vis = ["private", "team", "public"][pick(3)];
                    insert(next, 0, episode[pick(3)].clone(), at, vis)?;
                    next += 1;
                }
                2 => {
                    let i: usize = key[1..].parse()?;
                    let content = text(i, version);
                    let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
                    write(
                        "UPDATE memories SET content = ?1, content_hash = ?2,
                             episode_id = ?3 WHERE key = ?4",
                        &[&content, &hash, &format!("e{}", pick(6)), &key],
                    )?;
                }
                3 => write("DELETE FROM memories WHERE key = ?1", &[&key])?,
                4 => write(
                    "UPDATE memories SET visibility = ?1 WHERE key = ?2",
                    &[&["private", "team", "public"][pick(3)], &key],
                )?,
                5 => write(
                    "UPDATE memories SET content_observed_at = ?1 WHERE key = ?2",
                    &[&stamp(pick(40) as i64), &key],
                )?,
                // Leaves soon, or starts later: the clock will cross both.
                6 => write(
                    "UPDATE memories SET valid_to = ?1 WHERE key = ?2",
                    &[&stamp(clock + 1 + pick(5) as i64), &key],
                )?,
                7 => write(
                    "UPDATE memories SET valid_from = ?1 WHERE key = ?2",
                    &[&stamp(clock + pick(5) as i64), &key],
                )?,
                // The same text again: logged, and nothing to read.
                _ => write(
                    "UPDATE memories SET content = content WHERE key = ?1",
                    &[&key],
                )?,
            }
        }
        clock += pick(3) as i64;
        let cutoff = connection_cutoff(before(clock));
        for index in &mut indexes {
            let visibility = index.visibility();
            let fresh = store.conversation_index(visibility, before(clock), None)?;
            let mut copy = index.clone();
            if !store.describes(&copy, copy.visibility(), &cutoff)?
                && store
                    .refresh_from_log(&mut copy, visibility, &cutoff)?
                    .is_some()
            {
                logged += 1;
                assert_eq!(copy.describe(), fresh.describe(), "round {round}");
                assert_eq!(search_bits(&copy)?, search_bits(&fresh)?, "round {round}");
                // The proven interval is never wider than a full scan's.
                let (a, b) = (copy.stamp.as_ref(), fresh.stamp.as_ref());
                let a = a.expect("a logged refresh stamps the index");
                if let Some(b) = b {
                    assert!(a.since >= b.since && (a.until.is_some() || b.until.is_none()));
                    assert!(b.until.is_none() || a.until <= b.until);
                }
            }
            store.refresh_conversation_index(index, before(clock))?;
            assert_eq!(index.describe(), fresh.describe(), "round {round}");
            assert_eq!(search_bits(index)?, search_bits(&fresh)?, "round {round}");
        }
    }
    assert!(logged > 100, "the log was used {logged} times");
    Ok(())
}

#[test]
fn a_write_by_another_handle_or_an_old_stamp_reads_every_row() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("brain.db");
    let store = SqliteStore::open(&path)?;
    let other = SqliteStore::open(&path)?;
    let add = |store: &SqliteStore, key: &str| -> Result<()> {
        let content = format!("Ana: the ferry leaves from pier {key}");
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        store.conn.lock().unwrap().execute(
            "INSERT INTO memories(id, key, content, created_at, episode_id, content_hash)
             VALUES (?1, ?1, ?2, '2025-05-01T09:00:00Z', 'trip', ?3)",
            params![key, content, hash],
        )?;
        Ok(())
    };
    add(&store, "a")?;
    let now = parse_store_time("2025-06-01T00:00:00Z").expect("a time");
    let cutoff = connection_cutoff(now);
    let mut index = store.conversation_index(Visibility::Private, now, None)?;
    add(&store, "b")?;
    let mut copy = index.clone();
    assert!(store
        .refresh_from_log(&mut copy, Visibility::Private, &cutoff)?
        .is_some());
    add(&other, "c")?;
    assert!(store
        .refresh_from_log(&mut index, Visibility::Private, &cutoff)?
        .is_none());
    store.refresh_conversation_index(&mut index, now)?;
    assert_eq!(index.len(), 3);
    // More changes than the log keeps.
    for i in 0..CHANGE_LOG + 1 {
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE memories SET content = content WHERE key = 'a'", [])?;
        if i == 0 {
            assert!(store
                .refresh_from_log(&mut index.clone(), Visibility::Private, &cutoff)?
                .is_some());
        }
    }
    assert!(store
        .refresh_from_log(&mut index, Visibility::Private, &cutoff)?
        .is_none());
    Ok(())
}

/// A first build takes its rows in one scan, a refresh in up to three.
#[test]
fn a_first_build_takes_any_time_a_row_can_hold() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("brain.db");
    let store = SqliteStore::open(&path)?;
    let other = SqliteStore::open(&path)?;
    let add = |key: &str, created: &str, from: Option<&str>, to: &str| -> Result<()> {
        let content = format!("Ana: the ferry leaves from pier {key}");
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        other.conn.lock().unwrap().execute(
            "INSERT INTO memories(id, key, content, created_at, valid_from, valid_to, content_hash)
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6)",
            params![key, content, created, from, to, hash],
        )?;
        Ok(())
    };
    add("first", "2025-05-01T09:00:00Z", None, VALID_TO_SENTINEL)?;
    let now = parse_store_time("2025-06-01T00:00:00Z").expect("a time");
    let mut refreshed = store.conversation_index(Visibility::Private, now, None)?;
    assert_eq!(refreshed.len(), 1);
    let created = [
        "2025-05-01T09:00:00Z",
        "2025-05-01 09:00:00",
        "2025-05-01T09:00:00.123456789+00:00",
        "2025-05-01T11:30:00+02:00",
        "2025-05-01T09:00:00.5z",
        "2025-05-01",
        "2025-06-01T00:00:00Z",
        "2025-06-01T00:00:00.000000001Z",
        "2025-02-30T00:00:00Z",
        "soon",
        "",
    ];
    let from = [
        None,
        Some("2025-05-31T23:59:59Z"),
        Some("2025-06-01T01:00:00+01:00"),
        Some("later"),
    ];
    let to = [
        VALID_TO_SENTINEL,
        "2025-06-01T00:00:00.000Z",
        "2025-06-01T09:00:00+05:30",
        "never",
    ];
    for (i, created) in created.iter().enumerate() {
        for (j, from) in from.iter().enumerate() {
            for (k, to) in to.iter().enumerate() {
                add(&format!("k{i}-{j}-{k}"), created, *from, to)?;
            }
        }
    }
    let first = store.conversation_index(Visibility::Private, now, None)?;
    store.refresh_conversation_index(&mut refreshed, now)?;
    assert_eq!(first.describe(), refreshed.describe());
    let valid: usize = store.conn.lock().unwrap().query_row(
        &format!(
            "SELECT count(*) FROM memories m WHERE max({}, {}) <= ?1 AND ?1 < {}",
            dialogue_start(store.observation_time()),
            dialogue_start("COALESCE(m.valid_from,m.created_at)"),
            dialogue_end("m.valid_to"),
        ),
        [connection_cutoff(now)],
        |r| r.get(0),
    )?;
    assert_eq!(first.len(), valid);
    // Seven of these clocks can be read and have come, as have three of the
    // starts. Two of the ends are still to come.
    assert_eq!(valid, 1 + 7 * 3 * 2);
    Ok(())
}

#[test]
fn plain_times_are_worked_out_as_sqlite_does() -> Result<()> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut pick = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % n
    };
    // Mostly clocks this store could write, some that are nearly right.
    let mut clock = || {
        let odd = usize::from(pick(6) == 0);
        let year = [2025, 2024, 1900, 2000, 0, 9999, pick(10_000)][pick(7)];
        let (month, day) = (1 - odd + pick(12 + 2 * odd), 1 - odd + pick(31 + 2 * odd));
        let (hour, minute, second) = (pick(24 + odd), pick(60 + odd), pick(60 + odd));
        let between = ["T", " ", "t"][pick(2 + odd)];
        let digits = pick(1_000_000_000).to_string().repeat(2);
        let digits = &digits[..1 - odd + pick(digits.len())];
        let fraction = [String::new(), format!(".{digits}")];
        let zones = ["", "Z", "+00:00", "+00:00", "-00:00", "+05:30", "z", "Z "];
        let (fraction, zone) = (&fraction[pick(2)], zones[pick(4 + 4 * odd)]);
        format!("{year:04}-{month:02}-{day:02}{between}{hour:02}:{minute:02}:{second:02}{fraction}{zone}")
    };
    let conn = rusqlite::Connection::open_in_memory()?;
    let (observed, start) = (dialogue_start("m.a"), dialogue_start("m.b"));
    let mut read = conn.prepare(&format!(
        "SELECT m.a, max({observed}, {start}), {} FROM (SELECT ?1 AS a, ?2 AS b, ?3 AS c) m",
        dialogue_end("m.c")
    ))?;
    let mut plain = 0;
    for i in 0..20_000 {
        let observed = clock();
        let start = if i % 3 == 0 {
            observed.clone()
        } else {
            clock()
        };
        let end = if i % 2 == 0 {
            VALID_TO_SENTINEL.to_owned()
        } else {
            clock()
        };
        let raw = [&observed, &start, &end].map(|time| ValueRef::from(time.as_str()));
        let (mut quick, mut slow) = (RowTimes::of(raw), RowTimes::of(raw));
        let mut rows = read.query([&observed, &start, &end])?;
        work(&mut slow, rows.next()?.expect("one row"), 0)?;
        if quick.work_plain() {
            plain += 1;
            assert_eq!(quick.at, slow.at, "{raw:?}");
            assert_eq!(quick.enters, slow.enters, "{raw:?}");
            assert_eq!(quick.leaves, slow.leaves, "{raw:?}");
        } else {
            assert!(quick.at.is_none() && quick.enters.is_none() && quick.leaves.is_none());
        }
    }
    assert!((8_000..18_000).contains(&plain), "{plain}");
    Ok(())
}

#[tokio::test]
async fn a_deleted_key_never_stays_in_the_change_log() -> Result<()> {
    use crate::MemoryStore;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    for key in ["a", "b", "c"] {
        let content = format!("Ana: the ferry leaves from pier {key}");
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        store.conn.lock().unwrap().execute(
            "INSERT INTO memories(id, key, content, created_at, episode_id, content_hash)
             VALUES (?1, ?1, ?2, '2025-05-01T09:00:00Z', 'trip', ?3)",
            params![key, content, hash],
        )?;
    }
    let logged = || -> Result<i64> {
        Ok(store.conn.lock().unwrap().query_row(
            "SELECT count(*) FROM temp.memory_changes",
            [],
            |r| r.get(0),
        )?)
    };
    let now = parse_store_time("2025-06-01T00:00:00Z").expect("a time");
    let cutoff = connection_cutoff(now);
    let mut index = store.conversation_index(Visibility::Private, now, None)?;
    store
        .conn
        .lock()
        .unwrap()
        .execute("UPDATE memories SET key = 'a2' WHERE key = 'a'", [])?;
    let touch = |key: &str| -> Result<()> {
        store.conn.lock().unwrap().execute(
            "UPDATE memories SET content = content WHERE key = ?1",
            [key],
        )?;
        Ok(())
    };
    // The insert of "a" and its rename both name it. Forgetting it, by its
    // new key, empties the log.
    assert_eq!(logged()?, 4);
    assert!(store.delete_memory_by_key("a2").await?.existed);
    assert_eq!(logged()?, 0);
    // The gap sends the refresh back to every row, which drops the note.
    assert!(store
        .refresh_from_log(&mut index.clone(), Visibility::Private, &cutoff)?
        .is_none());
    store.refresh_conversation_index(&mut index, now)?;
    let fresh = store.conversation_index(Visibility::Private, now, None)?;
    assert_eq!(index.describe(), fresh.describe());
    assert_eq!(index.len(), 2);
    // So does any other delete through this connection.
    touch("b")?;
    assert_eq!(logged()?, 1);
    store
        .conn
        .lock()
        .unwrap()
        .execute("DELETE FROM memories WHERE key = 'b'", [])?;
    assert_eq!(logged()?, 0);
    // A delete through another connection leaves this log naming the note
    // until a vacuum.
    touch("c")?;
    SqliteStore::open(&path)?
        .conn
        .lock()
        .unwrap()
        .execute("DELETE FROM memories WHERE key = 'c'", [])?;
    assert_eq!(logged()?, 1);
    store.vacuum()?;
    assert_eq!(logged()?, 0);
    Ok(())
}

#[test]
fn moving_a_message_alone_refreshes_neighbors_and_revokes_landmark_support() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let now = parse_store_time("2025-06-01T00:00:00Z").unwrap();
    let clearance = Visibility::Private;
    store.conn.lock().unwrap().execute_batch(
        "INSERT INTO memories(id,key,content,created_at,episode_id) VALUES
            ('a','a','Ana: cobalt','2025-05-01 09:00:00','trip'),
            ('b','b','Ben: quartz','2025-05-01 09:01:00','trip');",
    )?;
    let mut index = store.conversation_index(clearance, now, None)?;
    let pairs = index.extract_landmark_constellations(5, 2);
    let hashes = index.query_landmark_hashes("cobalt quartz")?;
    assert_eq!(pairs.len(), 1);
    assert_eq!(store.store_landmark_constellations(&pairs)?, 1);
    assert_eq!(
        store
            .query_landmark_constellations(&hashes, clearance, now, 2)?
            .len(),
        2
    );
    store.conn.lock().unwrap().execute(
        "UPDATE memories SET episode_id='separate' WHERE key='b'",
        [],
    )?;
    assert!(!store.conversation_index_is_current(&index, clearance, now)?);
    store.refresh_conversation_index(&mut index, now)?;
    assert!(index.next_in_conversation("a").is_none());
    assert!(index.extract_landmark_constellations(5, 2).is_empty());
    assert!(store
        .query_landmark_constellations(&hashes, clearance, now, 2)?
        .is_empty());
    Ok(())
}

#[test]
fn stored_landmarks_require_a_fresh_owner_clock_audience_and_an_ordered_pair() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let other = SqliteStore::open_in_memory()?;
    let t = parse_store_time("2025-06-01T00:00:00Z").unwrap();
    store.conn.lock().unwrap().execute_batch(
        "INSERT INTO memories(id,key,content,created_at,episode_id,visibility,valid_to) VALUES
            ('a','a','Ana: cobalt','2025-04-01 09:00:00','trip','public','2025-07-01 00:00:00'),
            ('b','b','Ben: quartz','2025-04-01 09:02:00','trip','public','2025-09-01 00:00:00');",
    )?;
    let mut public = store.conversation_index(Visibility::Public, t, None)?;
    let private = store.conversation_index(Visibility::Private, t, None)?;
    let query = ConversationQuery::new("quartz cobalt");
    let hits =
        |idx: &ConversationIndex, max_gap| store.indexed_landmark_hits(idx, &query, t, max_gap, 12);
    assert!(other.persist_index_landmarks(&public, t, 6, 10).is_err());
    assert!(store
        .persist_index_landmarks(&public, t - Duration::days(90), 6, 10)
        .is_err());
    // Imported rows have no audience. The scoped engine requires proof.
    let pairs = public.extract_landmark_constellations(6, 10);
    assert_eq!(store.store_landmark_constellations(&pairs)?, 1);
    assert!(hits(&public, 6)?.is_empty());
    assert_eq!(store.persist_index_landmarks(&private, t, 6, 10)?, 1);
    assert!(hits(&public, 6)?.is_empty());
    assert_eq!(hits(&private, 6)?.len(), 2);
    assert_eq!(store.persist_index_landmarks(&public, t, 6, 10)?, 1);
    assert_eq!(store.persist_index_landmarks(&public, t, 6, 10)?, 0);
    assert!(hits(&public, 0)?.is_empty());
    let result = hits(&public, 1)?;
    assert_eq!(result.len(), 2);
    let hit = &result[0];
    assert_eq!((hit.key.as_str(), hit.partner_key.as_str()), ("a", "b"));
    assert_eq!(
        (hit.anchor_term.as_str(), hit.target_term.as_str()),
        ("cobalt", "quartz")
    );
    assert!(hit.same_episode && hit.turn_gap == 1);
    let end = parse_store_time("2025-07-01T00:00:00Z").unwrap();
    assert!(store
        .indexed_landmark_hits(&public, &query, end, 6, 12)
        .is_err());
    let expired = store.conversation_index(Visibility::Public, end, None)?;
    assert!(store
        .indexed_landmark_hits(&expired, &query, end, 6, 12)?
        .is_empty());

    let rev = store.conversation_revision(false)?;
    store.conn.lock().unwrap().execute_batch(
        "INSERT INTO memories(id,key,content,created_at,episode_id,visibility) VALUES
            ('c','c','Ana: pause','2025-04-01 09:01:00','trip','public');",
    )?;
    assert!(store
        .store_landmarks(&pairs, Some((Visibility::Public, rev)))
        .is_err());
    assert!(store.persist_index_landmarks(&public, t, 6, 10).is_err());
    store.refresh_conversation_index(&mut public, t)?;
    assert!(hits(&public, 1)?.is_empty());
    assert_eq!(hits(&public, 2)?[0].turn_gap, 2);
    store.conn.lock().unwrap().execute(
        "UPDATE memories SET created_at='2025-04-01 09:02:00' WHERE key='c'",
        [],
    )?;
    store.refresh_conversation_index(&mut public, t)?;
    assert!(hits(&public, 6)?.is_empty());
    Ok(())
}

#[test]
fn repeated_landmark_parameters_cannot_multiply_one_pair() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let t = parse_store_time("2025-06-01T00:00:00Z").unwrap();
    store.conn.lock().unwrap().execute_batch(
        "INSERT INTO memories(id,key,content,created_at,episode_id,visibility) VALUES
            ('a','a','Ana: cobalt','2025-05-01 09:00:00','trip','public'),
            ('b','b','Ben: quartz','2025-05-01 09:01:00','trip','public');",
    )?;
    let index = store.conversation_index(Visibility::Public, t, None)?;
    store.persist_index_landmarks(&index, t, 6, 12)?;
    let hash = index.extract_landmark_constellations(6, 12)[0].2.clone();
    let matches =
        store.query_landmark_constellations(&vec![hash; 500], Visibility::Public, t, 10)?;
    assert_eq!(matches, [("a".into(), 1), ("b".into(), 1)]);
    Ok(())
}

fn vector_fixture() -> Result<Arc<SqliteStore>> {
    let store = Arc::new(SqliteStore::open_in_memory()?);
    store.conn().execute_batch(
        "INSERT INTO memories(id,key,content,created_at,visibility) VALUES
            ('1','a','same text','2025-05-01 09:00:00','public'),
            ('2','b','same text','2025-05-01 09:01:00','public'),
            ('3','c','other text','2025-05-01 09:02:00','public'),
            ('4','d','secret','2025-05-01 09:03:00','private');",
    )?;
    Ok(store)
}

#[test]
fn vector_cache_never_persists_an_invalid_partial_batch() -> Result<()> {
    let now = parse_store_time("2025-06-01T00:00:00Z").unwrap();
    for malformed in [vec![1.0], vec![0.0, f32::NAN], vec![f32::MAX, 1.0]] {
        let store = vector_fixture()?;
        let invalid = Arc::new(move |texts: &[&str]| -> Result<Vec<Vec<f32>>> {
            let mut vectors = vec![vec![0.0, 1.0]; texts.len()];
            vectors[0] = malformed.clone();
            Ok(vectors)
        });
        assert!(store
            .conversation_index_cached(Visibility::Public, now, "model", invalid)
            .is_err());
        let rows: usize =
            store
                .conn()
                .query_row("SELECT count(*) FROM memory_vectors", [], |r| r.get(0))?;
        assert_eq!(rows, 0);
    }
    Ok(())
}

#[test]
fn vector_cache_never_publishes_a_result_after_a_concurrent_edit() -> Result<()> {
    let store = vector_fixture()?;
    let during = Arc::clone(&store);
    let now = parse_store_time("2025-06-01T00:00:00Z").unwrap();
    let embedder = Arc::new(move |texts: &[&str]| -> Result<Vec<Vec<f32>>> {
        during
            .conn()
            .execute("UPDATE memories SET content='edited' WHERE key='a'", [])?;
        Ok(vec![vec![0.0, 1.0]; texts.len()])
    });
    let result = store.conversation_index_cached(Visibility::Public, now, "slow", embedder);
    let rows: usize = store
        .conn()
        .query_row("SELECT count(*) FROM memory_vectors", [], |r| r.get(0))?;
    assert_eq!(rows, 0);
    assert!(result.is_err());
    Ok(())
}

#[test]
fn vector_cache_embeds_distinct_visible_misses_once_and_repairs_bad_blobs() -> Result<()> {
    let store = vector_fixture()?;
    let now = parse_store_time("2025-06-01T00:00:00Z").unwrap();
    let calls = Arc::new(Mutex::new(Vec::<usize>::new()));
    let audit = Arc::clone(&calls);
    let embedder: Arc<dyn Embedder> = Arc::new(move |texts: &[&str]| -> Result<Vec<Vec<f32>>> {
        assert!(!texts.contains(&"secret"));
        audit.lock().unwrap().push(texts.len());
        Ok(texts
            .iter()
            .map(|x| {
                if *x == "same text" {
                    vec![1.0, 0.0]
                } else {
                    vec![0.0, 1.0]
                }
            })
            .collect())
    });
    let read =
        || store.conversation_index_cached(Visibility::Public, now, "model", Arc::clone(&embedder));
    let first = read()?;
    read()?;
    assert_eq!(*calls.lock().unwrap(), [2]);
    let rows: usize = store
        .conn()
        .query_row("SELECT count(*) FROM memory_vectors", [], |r| r.get(0))?;
    assert_eq!(rows, 3);
    store.conn().execute(
        "UPDATE memory_vectors SET vector=x'ffff' WHERE memory_id='3'",
        [],
    )?;
    let repaired = read()?;
    read()?;
    assert_eq!(*calls.lock().unwrap(), [2, 1]);
    assert_eq!(
        first.search("same text", 3, 6000)?,
        repaired.search("same text", 3, 6000)?
    );
    Ok(())
}
