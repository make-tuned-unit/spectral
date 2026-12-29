use super::super::{RecallProjection, RecallReader, FEW};
use super::*;
use crate::sqlite_store::{word_search, SqliteStoreConfig, WordQuery};
use crate::MemoryStore;
use chrono::{DateTime, Utc};
use spectral_core::visibility::Visibility;
use tempfile::TempDir;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % sides
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }

    fn text(&mut self, words: usize) -> String {
        let text: Vec<_> = (0..words).map(|_| self.pick(WORDS)).collect();
        text.join(" ")
    }
}

// Common and rare words, shared stems, phrases of several tokens, accents,
// and "words" the tokenizer finds nothing in.
const WORDS: &[&str] = &[
    "the",
    "the",
    "the",
    "The",
    "a",
    "to",
    "ferry",
    "ferries",
    "Ferry",
    "garden",
    "gardens",
    "gardener",
    "re-entry",
    "entry",
    "re",
    "café",
    "cafe",
    "naïve",
    "42",
    "4",
    "x_y",
    "o'clock",
    "clock",
    "orchid",
    "run",
    "running",
    "runs",
    "日本",
    "--",
    "ß",
    "élan",
    "ultraviolet",
];
const VISIBILITIES: &[&str] = &["private", "team", "org", "public"];
const NOW: &str = "2024-02-02T02:02:02Z";
const TIMES: &[&str] = &[
    "2023-01-01T00:00:01Z",
    "2023-05-05T05:05:05Z",
    "2024-06-06T06:06:06Z",
];

/// Change one thing, on this connection or as another program would.
fn change(dice: &mut Dice, conn: &Connection, n: usize, shared: bool) -> Result<String> {
    // In a store that is hardly shared, almost every note is private.
    let audience = match shared || dice.roll(40) == 0 {
        true => dice.pick(VISIBILITIES),
        false => "private",
    };
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM memories ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let id = (!ids.is_empty()).then(|| ids[dice.roll(ids.len())].clone());
    let kind = if id.is_none() { 0 } else { dice.roll(20) };
    let id = id.unwrap_or_default();
    let words = dice.roll(9);
    let (sql, values) = match kind {
        0..=9 => {
            let id = format!("{:04x}", dice.roll(0x10000));
            let description = (dice.roll(3) == 0).then(|| dice.text(3));
            conn.execute(
                "INSERT OR IGNORE INTO memories(id,key,content,description,wing,visibility,created_at,episode_id)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    id,
                    format!("{}-{n}", dice.pick(WORDS)),
                    dice.text(words),
                    description,
                    dice.pick(&["harbor", "museum", "office"]),
                    audience,
                    dice.pick(TIMES),
                    dice.pick(&["earlier", "later", "now"]),
                ],
            )?;
            return Ok(format!("insert {id}"));
        }
        10 | 11 => (
            "UPDATE memories SET content=?2 WHERE id=?1",
            dice.text(words),
        ),
        12 => (
            "UPDATE memories SET description=?2 WHERE id=?1",
            dice.text(words),
        ),
        13 => (
            "UPDATE memories SET key=?2
             WHERE id=?1 AND key NOT IN (SELECT source_key FROM consolidation_edges)",
            format!("renamed ferry {n}"),
        ),
        14 => (
            "UPDATE memories SET visibility=?2 WHERE id=?1",
            audience.to_owned(),
        ),
        15 => (
            "UPDATE memories SET wing=?2 WHERE id=?1",
            "museum".to_owned(),
        ),
        16 => (
            "INSERT OR IGNORE INTO memory_sessions(memory_id,session_id) VALUES(?1,?2)",
            "now".to_owned(),
        ),
        17 => (
            "INSERT OR IGNORE INTO consolidation_edges(source_key,target_key)
             SELECT key,?2 FROM memories WHERE id=?1",
            "summary".to_owned(),
        ),
        18 => (
            "DELETE FROM consolidation_edges WHERE ?1<>?2",
            String::new(),
        ),
        _ => ("DELETE FROM memories WHERE id=?1 AND ?2=''", String::new()),
    };
    conn.execute(sql, [&id, &values])?;
    Ok(format!("{sql} {id} {values}"))
}

/// Fill `other` as if the notes a read leaves out had never existed.
fn copy_visible(conn: &Connection, p: &RecallProjection, other: &Connection) -> Result<()> {
    let tx = other.unchecked_transaction()?;
    tx.execute_batch("DELETE FROM memories")?;
    let mut read =
        conn.prepare("SELECT id,key,content,description,wing,visibility FROM memories")?;
    let mut rows = read.query([])?;
    let mut add = tx.prepare(
        "INSERT INTO memories(id,key,content,description,wing,visibility)
         VALUES(?1,?2,?3,?4,?5,?6)",
    )?;
    while let Some(row) = rows.next()? {
        if !p.excluded.contains(row.get_ref(0)?.as_str()?) {
            let values: Vec<rusqlite::types::Value> = (0..6)
                .map(|n| row.get(n))
                .collect::<rusqlite::Result<_>>()?;
            add.execute(rusqlite::params_from_iter(values))?;
        }
    }
    drop(add);
    Ok(tx.commit()?)
}

fn keys(hits: Vec<crate::MemoryHit>) -> Vec<String> {
    hits.into_iter().map(|hit| hit.key).collect()
}

fn compare(
    reader: RecallReader<'_>,
    dice: &mut Dice,
    fusion: bool,
    other: &SqliteStore,
    open: bool,
) -> Result<[usize; 3]> {
    let count = [1, 2, 3, 7, 8, 9, 17, 70][dice.roll(8)];
    let mut words: Vec<String> = (0..count).map(|_| dice.pick(WORDS).to_owned()).collect();
    if dice.roll(4) == 0 {
        words.extend(["", "\"", "café \"ferry"].map(String::from));
    }
    let query = WordQuery::new(&words, fusion);
    let wing = [None, None, Some("museum"), Some("nowhere")][dice.roll(4)];
    let max = [1, 2, 5, 40, 1000][dice.roll(5)];
    reader.view(true, |conn, p| {
        let hits = reader.by_words(conn, p, &query, max, wing)?;
        let expected = if p.hidden.is_empty() {
            // The lists answered, unless a transaction is open.
            let ours = reader.question(conn, p, Index::Stemmed, &query.stemmed)?;
            assert_eq!(ours.is_none(), open);
            if fusion {
                let ours = reader.question(conn, p, Index::Raw, &query.raw)?;
                assert_eq!(ours.is_none(), open);
            }
            let expected = word_search(conn, fusion, &query, max, reader.scope, wing, None)?;
            assert_eq!(format!("{hits:?}"), format!("{expected:?}"), "{words:?}");
            expected
        } else {
            let other = other.conn();
            copy_visible(conn, p, &other)?;
            let any = |word: &String| -> Result<bool> {
                let query = WordQuery::new(std::slice::from_ref(word), fusion);
                Ok(
                    !word_search(&other, fusion, &query, 1, Visibility::Private, None, None)?
                        .is_empty(),
                )
            };
            for word in words.iter().filter(|word| !word.is_empty()) {
                let query = WordQuery::new(std::slice::from_ref(word), fusion);
                let held = reader.holds(conn, p, Index::Stemmed, &query.stemmed)?
                    || (fusion && reader.holds(conn, p, Index::Raw, &query.raw)?);
                assert_eq!(held, any(word)?, "{word}");
            }
            word_search(&other, fusion, &query, max, Visibility::Private, wing, None)?
        };
        let found = usize::from(!hits.is_empty());
        assert_eq!(keys(hits), keys(expected), "{words:?} {wing:?} {max}");
        let copied = usize::from(p.copy.is_some() && found > 0);
        Ok([found, usize::from(!p.hidden.is_empty()), copied])
    })
}

/// Random changes and questions, with and without pooled readers, a second
/// index, an audience, a clock and a session. Every answer must be the one
/// the full-text index gives.
#[test]
fn kept_lists_rank_like_the_index() -> Result<()> {
    let now: DateTime<Utc> = NOW.parse()?;
    let mut seen = [0, 0, 0];
    for (seed, fusion, pool, shared) in [
        (1, false, 0, true),
        (2, false, 3, true),
        (3, true, 0, true),
        (4, true, 2, true),
        (5, false, 2, false),
        (6, true, 0, false),
    ] {
        let dice = &mut Dice(seed);
        let dir = TempDir::new()?;
        let path = dir.path().join("memory.db");
        let store = SqliteStore::open_with_config(
            &path,
            &SqliteStoreConfig {
                read_pool_size: Some(pool),
                fts_fusion: fusion,
                ..Default::default()
            },
        )?;
        let other = Connection::open(&path)?;
        let visible = SqliteStore::open_in_memory()?;
        if fusion {
            SqliteStore::ensure_fusion_index(&visible.conn())?;
        }
        for n in 0..260 {
            let open = dice.roll(8) == 0;
            if open {
                store.conn().execute_batch("BEGIN")?;
            }
            let last = if !open && dice.roll(10) == 0 {
                change(dice, &other, n, shared)?
            } else {
                change(dice, &store.conn(), n, shared)?
            };
            for _ in 0..2 {
                let scope = [
                    Visibility::Private,
                    Visibility::Private,
                    Visibility::Team,
                    Visibility::Public,
                ][dice.roll(4)];
                let session = [None, Some("now"), Some("empty")][dice.roll(3)];
                let reader = match dice.roll(3) {
                    0 => store.visible_reader(scope),
                    _ => store.recall_reader(scope, now, session),
                };
                let found = compare(reader, dice, fusion, &visible, open)
                    .with_context(|| format!("seed {seed}, change {n}: {last}"))?;
                for (sum, found) in seen.iter_mut().zip(found) {
                    *sum += found;
                }
            }
            if open {
                let end = dice.pick(&["COMMIT", "ROLLBACK"]);
                store.conn().execute_batch(end)?;
            }
        }
    }
    // The comparison is worth something only if all kinds occur often:
    // notes found, others left out, and few enough visible for a copy.
    assert!(
        seen[0] > 1500 && seen[1] > 1000 && seen[2] > 100,
        "{seen:?}"
    );
    Ok(())
}

/// The way that agrees with SQLite is the right one only if no other could.
#[test]
fn the_sample_tells_all_ways_to_round_apart() {
    let sample = Sample::new();
    let bits = |rounding| -> Vec<u64> {
        let scores = Sample::COUNTS.map(|count| {
            let (_, question) = sample.question(count);
            question.scores(rounding, &HashSet::new())
        });
        let all = scores.iter().flatten();
        all.map(|score| score.to_bits()).collect()
    };
    let all = Rounding::KNOWN.map(|known| (known, bits(known)));
    for (n, (a, ours)) in all.iter().enumerate() {
        for (b, theirs) in &all[..n] {
            let differ = ours.iter().zip(theirs).filter(|(a, b)| a != b).count();
            assert!(differ >= 3, "{a:?} and {b:?} differ in {differ} scores");
        }
    }
}

/// Not only the order: every score has the bits of `bm25()`.
#[test]
fn scores_equal_bm25_to_the_last_bit() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let dice = &mut Dice(9);
    let conn = store.conn();
    for n in 0..400 {
        let words = 1 + dice.roll(60);
        conn.execute(
            "INSERT INTO memories(id,key,content,description) VALUES(?1,?1,?2,?3)",
            params![format!("{n:03}"), dice.text(words), dice.text(2)],
        )?;
    }
    let rounding = Rounding::of_this_build().expect("a known way to round");
    let mut lists = Lists::new(&conn, Index::Stemmed)?;
    for count in 1..=64 {
        let words: Vec<String> = (0..count)
            .map(|_| format!("\"{}\"", dice.pick(WORDS)))
            .collect();
        let scores = lists
            .question(&conn, &words)?
            .scores(rounding, &HashSet::new());
        let expected: HashMap<i64, f64> = conn
            .prepare("SELECT rowid,-bm25(memories_fts,1.0,1.0,0.5) FROM memories_fts WHERE memories_fts MATCH ?1")?
            .query_map([words.join(" OR ")], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (row, score) in lists.notes.rows.iter().zip(scores) {
            let expected = expected.get(row).copied().unwrap_or(0.0);
            assert_eq!(score.to_bits(), expected.to_bits(), "{words:?}");
        }
    }
    assert!(lists.sound);
    Ok(())
}

/// A damaged index still answers, or fails, as SQL does.
#[test]
fn a_damaged_index_is_left_to_sql() -> Result<()> {
    let mut answers = Vec::new();
    // One note loses its length, another is counted twice, and one length
    // belongs to no note while the totals stay right.
    for damage in [
        "INSERT INTO memories_fts(memories_fts,rowid,key,content,description)
         SELECT 'delete',rowid,'a','never stored',NULL FROM memories WHERE id='a'",
        "INSERT INTO memories_fts(rowid,key,content,description)
         SELECT rowid,'b','ferry again',NULL FROM memories WHERE id='b'",
        "UPDATE memories_fts_docsize SET id=99
         WHERE id=(SELECT rowid FROM memories WHERE id='a')",
    ] {
        let store = SqliteStore::open_in_memory()?;
        store.conn().execute_batch(
            "INSERT INTO memories(id,key,content) VALUES
               ('a','a','ferry'),('b','b','ferry too'),('c','c','garden'),('d','d','garden')",
        )?;
        store.conn().execute_batch(damage)?;
        let reader = store.visible_reader(Visibility::Private);
        let query = WordQuery::new(&["ferry".to_owned()], false);
        for _ in 0..2 {
            reader.view(true, |conn, p| {
                let ours = reader.question(conn, p, Index::Stemmed, &query.stemmed)?;
                assert!(ours.is_none(), "{damage}");
                let show = |hits: Result<_>| hits.map(keys).map_err(|e| e.to_string());
                let expected = show(word_search(
                    conn,
                    false,
                    &query,
                    9,
                    reader.scope,
                    None,
                    None,
                ));
                assert_eq!(show(reader.by_words(conn, p, &query, 9, None)), expected);
                answers.push(expected.is_ok());
                Ok(())
            })?;
        }
    }
    assert_eq!(answers, [false, false, true, true, false, false]);
    Ok(())
}

/// An entry of the index without a note takes no place among the best.
#[test]
fn an_entry_without_a_note_takes_no_place() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    store.conn().execute_batch(
        "INSERT INTO memories(id,key,content) VALUES('a','a','ferry too');
         INSERT INTO memories_fts(rowid,key,content,description) VALUES(99,'x','ferry',NULL)",
    )?;
    let reader = store.visible_reader(Visibility::Private);
    assert_eq!(keys(reader.search(&["ferry".to_owned()], 1, None)?), ["a"]);
    Ok(())
}

/// Who may not see every note is answered from the notes themselves if an
/// index does not match them.
#[test]
fn a_restricted_reader_does_not_notice_a_damaged_index() -> Result<()> {
    let visible = SqliteStore::open_in_memory()?;
    SqliteStore::ensure_fusion_index(&visible.conn())?;
    let delete = "INSERT INTO memories_fts(memories_fts,rowid,key,content,description)
                  SELECT 'delete',rowid,key,content,description FROM memories WHERE id='n4'";
    let insert = "INSERT INTO memories_fts(rowid,key,content,description)
                  VALUES(999,'x','the ferry and a garden clock',NULL)";
    for (fusion, damage, in_step) in [
        (false, "", true),
        (true, "", true),
        (false, delete, false),
        (true, delete, false),
        (false, insert, false),
        (true, &format!("{delete};{insert}"), false),
        (false, &format!("{delete};{insert}"), false),
        (
            false,
            "UPDATE memories_fts_docsize SET id=998 WHERE id=4",
            false,
        ),
        (
            true,
            "UPDATE memories_fts_docsize SET sz=x'010900' WHERE id=4",
            false,
        ),
        (true, "DELETE FROM memories_fts_raw WHERE rowid=4", false),
    ] {
        let dice = &mut Dice(11);
        let dir = TempDir::new()?;
        let store = SqliteStore::open_with_config(
            &dir.path().join("memory.db"),
            &SqliteStoreConfig {
                fts_fusion: fusion,
                ..Default::default()
            },
        )?;
        let save = |dice: &mut Dice, n: usize| -> Result<()> {
            let shared = ["private", "public", "public"][n % 3];
            store.conn().execute(
                "INSERT INTO memories(id,key,content,visibility) VALUES(?1,?1,?2,?3)",
                [&format!("n{n}"), &dice.text(4), shared],
            )?;
            Ok(())
        };
        for n in 1..=40 {
            save(dice, n)?;
        }
        store.conn().execute_batch(damage)?;
        let mut found = 0;
        for n in 41..=60 {
            // Half the time follow the last save, otherwise start anew.
            if n % 2 == 0 {
                store.recall_projection.lock().unwrap().take();
            }
            for keeps_words in [false, true, false, true] {
                let mut reader = store.visible_reader(Visibility::Public);
                reader.keeps_words = keeps_words;
                found += compare(reader, dice, fusion, &visible, false)
                    .with_context(|| format!("{fusion} {damage}"))?[0];
            }
            let kept = store.recall_projection.lock().unwrap();
            let p = kept.as_ref().context("no view")?;
            assert_eq!(
                (p.damaged, p.copy.is_some()),
                (!in_step, !in_step),
                "{damage}"
            );
            drop(kept);
            save(dice, n)?;
        }
        assert!(found > 20, "{found}");
        // Once nothing is hidden, everyone shares the index as it is.
        let sql = "UPDATE memories SET visibility='public'";
        store.conn().execute_batch(sql)?;
        let reader = store.visible_reader(Visibility::Public);
        reader.search(&["ferry".to_owned()], 9, None)?;
        let kept = store.recall_projection.lock().unwrap();
        assert!(kept.as_ref().is_none_or(|p| p.copy.is_none()), "{damage}");
    }
    Ok(())
}

#[test]
fn a_kept_list_is_patched_and_not_read_again() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let sql = |text: &str| store.conn().execute_batch(text);
    // The keys found, and what this thread read in full to find them.
    let find = |word: &str| -> Result<(Vec<String>, (usize, usize))> {
        let before = READS.get();
        let hits = store
            .visible_reader(Visibility::Private)
            .search(&[word.to_owned()], 9, None)?;
        let after = READS.get();
        Ok((keys(hits), (after.0 - before.0, after.1 - before.1)))
    };
    let names = |all: &str| -> Vec<String> { all.split(' ').map(str::to_owned).collect() };
    // Its own comparison of the rounding also reads lists, once per program.
    Rounding::of_this_build();
    sql("INSERT INTO memories(id,key,content) VALUES('a','a','ferry'),('b','b','garden')")?;
    assert_eq!(find("ferry")?, (names("a"), (1, 1)));
    assert_eq!(find("ferry")?, (names("a"), (0, 0)));
    // Several new notes at once, and edits that add and remove the word.
    sql("INSERT INTO memories(id,key,content) VALUES
           ('z','z','ferry ferry'),('c','c','ferry ferry a'),('y','y','ferry a a a');
         UPDATE memories SET content='ferry too' WHERE id='b';
         UPDATE memories SET content='garden' WHERE id='a'")?;
    assert_eq!(find("ferry")?, (names("z c b y"), (0, 0)));
    // Descriptions are read too. Wings and merged notes change no list.
    sql("UPDATE memories SET description='ferry ferry ferry' WHERE id IN ('a','y')")?;
    assert_eq!(find("ferry")?, (names("z c y a b"), (0, 0)));
    sql("UPDATE memories SET description=NULL WHERE id IN ('a','y')")?;
    sql("UPDATE memories SET wing='museum' WHERE id='c'")?;
    sql("INSERT INTO consolidation_edges(source_key,target_key) VALUES('z','c')")?;
    assert_eq!(find("ferry")?, (names("c b y"), (0, 0)));
    sql("DELETE FROM consolidation_edges")?;
    assert_eq!(find("ferry")?, (names("z c b y"), (0, 0)));
    // More edits than are worth looking up one by one: one list is read.
    for n in 0..=EDITS {
        sql(&format!(
            "INSERT INTO memories(id,key,content) VALUES('n{n}','n{n}','garden')"
        ))?;
    }
    assert_eq!(find("ferry")?, (names("z c b y"), (0, 0)));
    sql("UPDATE memories SET content='ferry' WHERE id LIKE 'n%'")?;
    let (found, reads) = find("ferry")?;
    assert_eq!((found.len(), reads), (9, (0, 1)));
    // More changes than are remembered. The words are read when asked again.
    for _ in 0..=CHANGES / (EDITS + 1) {
        sql("UPDATE memories SET content=content||' ferry' WHERE id LIKE 'n%'")?;
        find("garden")?;
    }
    let (found, reads) = find("ferry")?;
    assert_eq!((found.len(), reads), (9, (0, 1)));
    let kept = store.kept_words();
    let lists = kept.as_ref().unwrap().stemmed.as_ref().unwrap();
    assert!(lists.changed.len() <= CHANGES);
    Ok(())
}

/// Another program may commit while a search brings its lists up to date.
/// The lists must then show what the search sees, not the newest state.
#[test]
fn kept_lists_follow_the_snapshot_of_the_search() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let [reads, other] = [Connection::open(&path)?, Connection::open(&path)?];
    let sql = |text: &str| store.conn().execute_batch(text);
    sql("INSERT INTO memories(id,key,content) VALUES('a','a','ferry'),('b','b','ferry')")?;
    let ferry = ["ferry".to_owned()];
    let reader = store.visible_reader(Visibility::Private);
    assert_eq!(reader.search(&ferry, 9, None)?.len(), 2);
    sql("UPDATE memories SET content='ferry garden' WHERE id='a'")?;
    sql("UPDATE memories SET description='clock' WHERE id='b'")?;
    let main = store.conn();
    let state = super::super::stamp(&main)?;
    let snapshot = reads.unchecked_transaction()?;
    assert!(snapshot.prepare("SELECT 1 FROM memories")?.exists([])?);
    other.execute_batch("UPDATE memories SET key=key||'2',content='no word of it is left'")?;
    store.follow_words(&main, &snapshot, state)?;
    let mut kept = store.kept_words().take().context("no lists")?;
    let lists = kept.stemmed.as_mut().context("no lists")?;
    let new = Lists::new(&snapshot, Index::Stemmed)?;
    assert_eq!(lists.notes.tokens, new.notes.tokens);
    assert_eq!(lists.notes.total, new.notes.total);
    assert_eq!(lists.list(&snapshot, "\"ferry\"")?.len(), 2);
    Ok(())
}

/// Inside an open transaction the writing connection does not notice what
/// another program commits. Its counters then say nothing about what a
/// pooled reader sees, such as a note that has just become private.
#[test]
fn an_open_transaction_vouches_for_no_newer_snapshot() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let other = Connection::open(&path)?;
    let sql = |text: &str| store.conn().execute_batch(text);
    sql("INSERT INTO memories(id,key,content) VALUES('a','a','')")?;
    // Who may see everything reads the newest state. Anyone else is answered
    // inside the transaction, as of its start.
    for (scope, meanwhile, then) in [
        (Visibility::Public, &["ferry"][..], &[][..]),
        (Visibility::Private, &["sealed ferry"], &["sealed ferry"]),
    ] {
        let find = |word: &str| -> Result<Vec<String>> {
            let reader = store.visible_reader(scope);
            let hits = reader.search(&[word.to_owned()], 9, None)?;
            Ok(hits.into_iter().map(|hit| hit.content).collect())
        };
        other.execute_batch("UPDATE memories SET content='ferry',visibility='public'")?;
        // Now nothing is known to be hidden, and the word has a list.
        for _ in 0..2 {
            assert_eq!(find("ferry")?, ["ferry"]);
        }
        sql("BEGIN; SELECT count(*) FROM memories")?;
        other.execute_batch("UPDATE memories SET content='sealed ferry',visibility='private'")?;
        assert_eq!(find("ferry")?, meanwhile);
        assert_eq!(find("sealed")?, then);
        sql("COMMIT")?;
        assert_eq!(find("ferry")?, then);
    }
    Ok(())
}

/// The limit holds for words that no note has and for very long ones too.
#[test]
fn old_words_make_room_for_new_ones() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let conn = store.conn();
    conn.execute_batch("INSERT INTO memories(id,key,content) VALUES('a','a','ferry')")?;
    let mut lists = Lists::new(&conn, Index::Stemmed)?;
    let ferry = ["ferry".to_owned()];
    let long = "x".repeat(8_000);
    let (mut words, mut sweeps) = (0, 0);
    for n in 0..6_000 {
        let end = if n % 10 == 0 { &long } else { "" };
        lists.question(&conn, &[format!("none{n}{end}")])?;
        if n % 100 == 0 {
            lists.question(&conn, &ferry)?;
        }
        sweeps += usize::from(lists.words.len() < words);
        words = lists.words.len();
        assert!(lists.room <= 500_008, "{}", lists.room);
    }
    let taken = lists.words.iter().map(|(word, list)| list.room(word));
    assert_eq!(lists.room, taken.sum::<usize>());
    // Many went at once, and none that is asked for again and again.
    assert!((1..5).contains(&sweeps), "{sweeps}");
    assert!(lists.words.contains_key("ferry"));
    // The words of one question stay, however much room they take.
    let question: Vec<_> = (0..600).map(|n| format!("{n}{long}")).collect();
    lists.question(&conn, &question)?;
    assert_eq!(lists.words.len(), question.len());
    assert!(question.iter().all(|word| lists.words.contains_key(word)));
    Ok(())
}

/// SQL scores a note that holds a word more often than a list can tell. Who
/// may not see the note does not notice it.
#[test]
fn a_word_repeated_without_end_is_left_to_sql() -> Result<()> {
    let store = SqliteStore::open_in_memory()?;
    let ferry = ["ferry".to_owned()];
    let find = |scope| store.visible_reader(scope).search(&ferry, 9, None);
    for (id, times, audience) in [("a", 3, "public"), ("b", 1, "public"), ("c", 256, "team")] {
        store.conn().execute(
            "INSERT INTO memories(id,key,content,visibility) VALUES(?1,?1,?2,?3)",
            params![id, "ferry ".repeat(times), audience],
        )?;
    }
    let sound = |store: &SqliteStore| store.kept_words().as_ref().unwrap().exact(Index::Stemmed);
    assert_eq!(keys(find(Visibility::Private)?), ["c", "a", "b"]);
    assert!(sound(&store));
    store.conn().execute(
        "UPDATE memories SET content=content||'ferry' WHERE id='c'",
        [],
    )?;
    let query = WordQuery::new(&ferry, false);
    let expected = word_search(
        &store.conn(),
        false,
        &query,
        9,
        Visibility::Private,
        None,
        None,
    )?;
    assert_eq!(
        format!("{:?}", find(Visibility::Private)?),
        format!("{expected:?}")
    );
    assert!(!sound(&store));
    assert_eq!(keys(find(Visibility::Public)?), ["a", "b"]);
    Ok(())
}

/// A long write holds the writing connection. A plain search must not wait.
#[test]
fn a_busy_writer_does_not_delay_a_search() -> Result<()> {
    let dir = TempDir::new()?;
    let store = &SqliteStore::open(&dir.path().join("memory.db"))?;
    let sql = "INSERT INTO memories(id,key,content) VALUES('a','a','ferry')";
    store.conn().execute_batch(sql)?;
    let (send, found) = std::sync::mpsc::channel();
    let search = || {
        let reader = store.visible_reader(Visibility::Private);
        reader.search(&["ferry".to_owned()], 9, None).map(keys)
    };
    std::thread::scope(|threads| {
        for lists_are_kept in [false, true] {
            if lists_are_kept {
                search()?;
            }
            let write = store.conn();
            write.execute_batch("BEGIN; UPDATE memories SET content='garden'")?;
            let send = send.clone();
            threads.spawn(move || send.send(search()));
            let answer = found.recv_timeout(std::time::Duration::from_secs(20));
            write.execute_batch("ROLLBACK")?;
            assert_eq!(answer.context("the search waited")??, ["a"]);
        }
        Ok(())
    })
}

/// Deleting through the store must leave no list, whoever reads meanwhile.
#[test]
fn a_deletion_leaves_no_word_lists() -> Result<()> {
    let dir = TempDir::new()?;
    let store = SqliteStore::open(&dir.path().join("memory.db"))?;
    store.conn().execute_batch(
        "INSERT INTO memories(id,key,content) VALUES('a','a','ferry timetable'),('b','b','ferry')",
    )?;
    let reader = store.visible_reader(Visibility::Private);
    let words = ["ferry", "timetable"].map(String::from);
    assert_eq!(reader.search(&words, 9, None)?.len(), 2);
    assert_eq!(store.kept_word_count(), 2);
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    // A read that started before the deletion ends after it.
    reader.view(true, |conn, p| {
        runtime.block_on(store.delete_memory_by_key("a"))?;
        assert_eq!(store.kept_word_count(), 0);
        let stemmed = words.each_ref().map(|word| format!("\"{word}\""));
        assert_eq!(
            reader.best(conn, p, Index::Stemmed, &stemmed, None, 9)?,
            None
        );
        assert_eq!(store.kept_word_count(), 0);
        Ok(())
    })?;
    // Checking that a deleted note is gone keeps none of its words.
    assert_eq!(reader.keeping_nothing().search(&words, 9, None)?.len(), 1);
    assert_eq!(store.kept_word_count(), 0);
    assert_eq!(reader.search(&words, 9, None)?.len(), 1);
    store.vacuum()?;
    assert_eq!(store.kept_word_count(), 0);
    // The same where some notes are left out, and lists always answer.
    let sql = |text: &str| store.conn().execute_batch(text);
    sql("INSERT INTO memories(id,key,content,visibility) VALUES('c','c','ferry','public')")?;
    let public = store.visible_reader(Visibility::Public);
    assert_eq!(public.keeping_nothing().search(&words, 9, None)?.len(), 1);
    assert_eq!(store.kept_word_count(), 0);
    let copied = || {
        let projection = store.recall_projection.lock().unwrap();
        projection
            .as_ref()
            .map(|p| (p.own.is_some(), p.copy.is_some()))
    };
    assert_eq!(copied(), Some((false, false)));
    // Few visible notes have an index of their own. A deletion ends it too.
    for n in 0..=FEW {
        sql(&format!(
            "INSERT INTO memories(id,key,content) VALUES('n{n}','n{n}','ferry')"
        ))?;
    }
    assert_eq!(public.search(&words, 9, None)?.len(), 1);
    assert_eq!(copied(), Some((false, true)));
    runtime.block_on(store.delete_memory_by_key("c"))?;
    assert_eq!(copied(), None);
    assert_eq!(public.search(&words, 9, None)?.len(), 0);
    Ok(())
}

/// After a deletion by another program, the next search ends all lists,
/// whatever it asks for. Until then they may hold words of the note.
#[test]
fn a_deletion_elsewhere_ends_the_lists_at_the_next_search() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("memory.db");
    let [here, there] = [SqliteStore::open(&path)?, SqliteStore::open(&path)?];
    let sql = |text: &str| here.conn().execute_batch(text);
    sql("INSERT INTO memories(id,key,content,visibility) VALUES
           ('a','a','ferry timetable','public'),('b','b','garden','public')")?;
    for n in 0..=2 * FEW {
        sql(&format!(
            "INSERT INTO memories(id,key,content) VALUES('n{n}','n{n}','clock')"
        ))?;
    }
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let find = |scope, words: &[&str]| {
        let words: Vec<_> = words.iter().map(|&word| word.to_owned()).collect();
        there
            .visible_reader(scope)
            .search(&words, 9, None)
            .map(keys)
    };
    let deleted = ["ferry", "timetable"];
    assert_eq!(find(Visibility::Private, &deleted)?, ["a"]);
    assert_eq!(find(Visibility::Public, &deleted)?, ["a"]);
    let copied = || -> Result<i64> {
        let projection = there.recall_projection.lock().unwrap();
        let copy = projection.as_ref().and_then(|p| p.copy.as_ref());
        let sql = "SELECT count(*) FROM memories_fts WHERE memories_fts MATCH 'ferry'";
        Ok(copy.context("no copy")?.query_row(sql, [], |r| r.get(0))?)
    };
    assert_eq!((there.kept_word_count(), copied()?), (2, 1));
    runtime.block_on(here.delete_memory_by_key("a"))?;
    assert_eq!((there.kept_word_count(), copied()?), (2, 1));
    assert_eq!(find(Visibility::Private, &["garden"])?, ["b"]);
    assert_eq!(there.kept_word_count(), 1);
    assert_eq!(find(Visibility::Public, &["garden"])?, ["b"]);
    assert_eq!(copied()?, 0);
    assert!(find(Visibility::Private, &deleted)?.is_empty());
    Ok(())
}

/// Readers on several threads see each note as soon as its save returns.
#[test]
fn concurrent_readers_find_every_saved_note() -> Result<()> {
    let dir = TempDir::new()?;
    let store = SqliteStore::open(&dir.path().join("memory.db"))?;
    let saved = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|threads| {
        let readers: Vec<_> = (0..3)
            .map(|_| {
                threads.spawn(|| -> Result<()> {
                    let reader = store.visible_reader(Visibility::Private);
                    while saved.load(std::sync::atomic::Ordering::Acquire) < 200 {
                        let n = saved.load(std::sync::atomic::Ordering::Acquire);
                        let words = ["ferry".to_owned(), format!("n{}", n.max(1))];
                        let hits = reader.search(&words, 500, None)?;
                        assert!(hits.len() >= n, "{} of {n}", hits.len());
                        assert!(
                            n == 0 || hits[0].key == format!("n{n}"),
                            "{n}: {}",
                            hits[0].key
                        );
                    }
                    Ok(())
                })
            })
            .collect();
        for n in 1..=200 {
            store.conn().execute(
                "INSERT INTO memories(id,key,content) VALUES(?1,?1,'ferry')",
                [format!("n{n}")],
            )?;
            saved.store(n, std::sync::atomic::Ordering::Release);
        }
        readers
            .into_iter()
            .try_for_each(|r| r.join().expect("a reader panicked"))
    })
}
