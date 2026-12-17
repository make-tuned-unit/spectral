//! A refresh that reads only the logged rows must leave the index exactly as
//! a fresh one, after any mix of local writes and clock moves.
use super::*;
use crate::sqlite_store::VALID_TO_SENTINEL;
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
