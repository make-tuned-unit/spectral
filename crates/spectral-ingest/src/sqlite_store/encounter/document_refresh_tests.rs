//! A refresh works out each row's times once and keeps them. The rows it
//! keeps and the stamp it proves must equal what the old queries computed
//! over every row, on every refresh.
use super::*;
use crate::sqlite_store::VALID_TO_SENTINEL;
use std::collections::BTreeSet;

const CREATED: &[&str] = &[
    "2025-01-01 10:00:00",
    "2025-01-01T10:00:00Z",
    "2025-01-01T10:00:00.123456+02:00",
    "2025-01-01T10:00:00-05:30",
    "2025-03-01T00:00:00.5z",
    "not a date",
];
const FROM: &[Option<&str>] = &[
    None,
    None,
    Some("2020-06-01T00:00:00.5Z"),
    Some("2999-01-01"),
    Some("2024-12-31T23:59:59+14:00"),
];
const TO: &[&str] = &[
    VALID_TO_SENTINEL,
    VALID_TO_SENTINEL,
    "2001-01-01",
    "2999-12-31T23:59:59.999999999Z",
    "2998-01-01 00:00:00",
    "never",
];
const OBSERVED: &[Option<&str>] = &[
    None,
    None,
    Some("2025-02-01T08:00:00+01:00"),
    Some("2030-01-01"),
];

type OldStamp = (usize, Option<String>, Option<String>, usize, usize);

// The aggregate and filter that the index used before it cached times.
fn old(store: &SqliteStore, visibility: Visibility) -> Result<(BTreeSet<String>, OldStamp)> {
    let conn = store.read_conn();
    let conn = conn.lock().unwrap();
    let rank = visibility_rank(visibility);
    let mut stmt = conn.prepare(&format!(
        "SELECT m.key FROM memories m WHERE {VIS_RANK_SQL} >= ?1
         AND julianday(COALESCE(m.valid_from, m.created_at)) <= julianday('now')
         AND julianday('now') < julianday(m.valid_to)"
    ))?;
    let valid = stmt
        .query_map([rank], |r| r.get(0))?
        .collect::<rusqlite::Result<BTreeSet<String>>>()?;
    let observed = utc_sql(store.observation_time());
    let start = utc_sql("COALESCE(m.valid_from,m.created_at)");
    let end = utc_sql("m.valid_to");
    let stamp = conn.query_row(
        &format!(
            "SELECT count(*), max(lo), min(hi), count(lo), count(hi)
             FROM (SELECT max({observed}, {start}) lo, {end} hi
                   FROM memories m WHERE {VIS_RANK_SQL} >= ?1)"
        ),
        [rank],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    Ok((valid, stamp))
}

fn check(store: &SqliteStore, index: &DocumentIndex) -> Result<()> {
    let (valid, (total, since, until, starts, ends)) = old(store, index.visibility())?;
    let held: BTreeSet<String> = index.keys().map(str::to_owned).collect();
    assert_eq!(held, valid);
    let n = valid.len();
    let expected = (n > 0 && [total, starts, ends] == [n; 3]).then_some((since, until));
    let stamp = index
        .stamp
        .as_ref()
        .map(|s| (Some(s.since.clone()), Some(s.until.clone())));
    assert_eq!(stamp, expected);
    Ok(())
}

#[test]
fn cached_times_keep_the_old_rows_and_stamp() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut pick = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let insert = |i: usize, created: &str, from: Option<&str>, to: &str, seen: Option<&str>| {
        let conn = store.conn.lock().unwrap();
        let text = format!("note {i} about the ferry");
        let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
        conn.execute(
            "INSERT INTO memories(id, key, content, visibility, created_at, valid_from,
                 valid_to, content_observed_at, content_hash)
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                format!("k{i}"),
                text,
                ["private", "team", "public"][i % 3],
                created,
                from,
                to,
                seen,
                hash
            ],
        )
        .map(drop)
    };
    for i in 0..30 {
        insert(i, CREATED[i % 4], None, VALID_TO_SENTINEL, None)?;
    }
    let mut indexes = [Visibility::Private, Visibility::Team, Visibility::Public]
        .map(|v| store.document_index(v))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    for index in &indexes {
        check(&store, index)?;
        // Every row is valid and dated, so each audience has a stamp.
        assert!(index.stamp.is_some());
    }
    for round in 0..40 {
        for _ in 0..1 + pick(4) {
            let key = format!("k{}", pick(30));
            let conn = store.conn.lock().unwrap();
            let changed = match pick(5) {
                0 => conn.execute(
                    "UPDATE memories SET created_at = ?1 WHERE key = ?2",
                    params![CREATED[pick(CREATED.len())], key],
                ),
                1 => conn.execute(
                    "UPDATE memories SET valid_from = ?1 WHERE key = ?2",
                    params![FROM[pick(FROM.len())], key],
                ),
                2 => conn.execute(
                    "UPDATE memories SET valid_to = ?1 WHERE key = ?2",
                    params![TO[pick(TO.len())], key],
                ),
                3 => conn.execute(
                    "UPDATE memories SET content_observed_at = ?1 WHERE key = ?2",
                    params![OBSERVED[pick(OBSERVED.len())], key],
                ),
                // Back to plain times, so stamps keep reappearing.
                _ => conn.execute(
                    "UPDATE memories SET created_at = ?1, valid_from = NULL,
                         valid_to = ?2, content_observed_at = NULL WHERE key = ?3",
                    params![CREATED[pick(4)], VALID_TO_SENTINEL, key],
                ),
            }?;
            assert_eq!(changed, 1);
        }
        for index in &mut indexes {
            store.refresh_document_index(index)?;
            check(&store, index)?;
            let fresh = store.document_index(index.visibility())?;
            check(&store, &fresh)?;
            let bits = |i: &DocumentIndex| -> Result<Vec<(String, u64)>> {
                Ok(i.search("ferry note", 100, DocumentRanking::Passage)?
                    .into_iter()
                    .map(|h| (h.key.to_owned(), h.score.to_bits()))
                    .collect())
            };
            assert_eq!(bits(index)?, bits(&fresh)?, "round {round}");
        }
    }
    Ok(())
}
