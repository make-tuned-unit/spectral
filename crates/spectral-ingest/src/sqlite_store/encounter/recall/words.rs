//! Word search from lists kept in memory, with the results SQL would give.
//!
//! FTS5 scores every note that shares a word with the question, and looks up
//! the length and the row of each. With common words that is most of the
//! store. Which notes hold a word changes only when a note does, so the list
//! is read from FTS5 once per word and kept, as are the lengths. FTS5 alone
//! decides what a word matches. Scores equal its `bm25()` to the last bit,
//! or SQL answers instead: see [`Rounding`].
//!
//! Notes the reader may not see are left out of every count, as if they had
//! never been stored.
use super::super::SqliteStore;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

mod counts;
#[cfg(test)]
mod tests;

/// What the writing connection knows of a state of the store.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct State {
    /// Its changes to records, to their descriptions, and to which ones have
    /// other names or were merged.
    pub(super) records: u64,
    pub(super) descriptions: u64,
    pub(super) names: u64,
    /// Changes with each commit by another connection.
    pub(super) others: i64,
}

/// Changes to remember before every list is read again.
const CHANGES: usize = 4096;
/// Changed notes to look up one by one before a list is read again.
const EDITS: usize = 64;

#[derive(Debug, Clone, Copy)]
pub(super) enum Index {
    Stemmed,
    Raw,
}

impl Index {
    pub(super) fn table(self) -> &'static str {
        match self {
            Self::Stemmed => "memories_fts",
            Self::Raw => "memories_fts_raw",
        }
    }
}

/// Every indexed note by row number, with its length in tokens.
#[derive(Clone, Default)]
struct Notes {
    rows: Vec<i64>,
    tokens: Vec<u32>,
    total: u64,
    /// The sum of the row numbers.
    sum: i64,
}

impl Notes {
    fn read(conn: &Connection, table: &str) -> Result<Self> {
        let mut read =
            conn.prepare_cached(&format!("SELECT id,sz FROM {table}_docsize ORDER BY id"))?;
        let mut found = read.query([])?;
        let mut notes = Self::default();
        while let Some(row) = found.next()? {
            notes.push(row.get(0)?, tokens(row.get_ref(1)?.as_blob()?)?);
        }
        Ok(notes)
    }

    fn push(&mut self, row: i64, tokens: u32) {
        self.rows.push(row);
        self.tokens.push(tokens);
        self.total += u64::from(tokens);
        self.sum = self.sum.wrapping_add(row);
    }

    /// Only the gaps deletions leave put a note before its row number.
    fn position(&self, row: i64) -> Option<usize> {
        let (first, last) = (*self.rows.first()?, *self.rows.last()?);
        if row < first || row > last {
            return None;
        }
        let end = usize::try_from(row.abs_diff(first)).map_or(usize::MAX, |n| n.saturating_add(1));
        let gaps = usize::try_from(last.abs_diff(first))
            .map_or(usize::MAX, |n| n.saturating_add(1))
            - self.rows.len();
        let from = end.saturating_sub(gaps.saturating_add(1));
        let end = end.min(self.rows.len());
        Some(from + self.rows[from..end].binary_search(&row).ok()?)
    }
}

/// FTS5 stores the length of a note as one varint per column.
fn tokens(sizes: &[u8]) -> Result<u32> {
    let (mut total, mut column) = (0u64, 0u64);
    for byte in sizes {
        column = column << 7 | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            total += std::mem::take(&mut column);
        }
    }
    u32::try_from(total).context("note too long to rank")
}

/// How often a note holds a word. The description counts half.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Posting {
    note: u32,
    count: f32,
}

struct List {
    postings: Arc<Vec<Posting>>,
    /// Notes and changes when the list was last read.
    notes: usize,
    changes: usize,
    used: u64,
}

impl List {
    /// The memory it takes, in postings. All that surrounds a short list
    /// takes more than the list, and a word can be as long as the question.
    fn room(&self, word: &str) -> usize {
        24 + word.len() / std::mem::size_of::<Posting>() + self.postings.len()
    }
}

struct Lists {
    table: &'static str,
    notes: Arc<Notes>,
    words: HashMap<String, List>,
    /// What all lists take together.
    room: usize,
    changed: Vec<u32>,
    questions: u64,
    /// False once FTS5 holds other notes or totals than these. Then only
    /// its `bm25()` knows its scores.
    sound: bool,
}

#[cfg(test)]
thread_local! {
    /// How often this thread read all lengths, and a whole list.
    pub(super) static READS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

impl Lists {
    fn new(conn: &Connection, index: Index) -> Result<Self> {
        #[cfg(test)]
        READS.with(|reads| reads.set((reads.get().0 + 1, reads.get().1)));
        Ok(Self {
            table: index.table(),
            notes: Arc::new(Notes::read(conn, index.table())?),
            words: HashMap::new(),
            room: 0,
            changed: Vec::new(),
            questions: 0,
            sound: true,
        })
    }

    /// Take in a note that was added or edited. False if only reading all
    /// notes again can.
    fn update(&mut self, conn: &Connection, row: i64) -> Result<bool> {
        let size = conn
            .prepare_cached(&format!(
                "SELECT sz FROM {}_docsize WHERE id=?1",
                self.table
            ))?
            .query_row([row], |r| Ok(tokens(r.get_ref(0)?.as_blob()?)))
            .optional()?
            .transpose()?;
        let Some(size) = size else { return Ok(false) };
        let known = self.notes.position(row);
        if known.is_none() && self.notes.rows.last().is_some_and(|&last| row < last) {
            return Ok(false);
        }
        let notes = Arc::make_mut(&mut self.notes);
        let note = known.unwrap_or(notes.rows.len());
        if known.is_some() {
            notes.total = notes.total - u64::from(notes.tokens[note]) + u64::from(size);
            notes.tokens[note] = size;
        } else {
            notes.push(row, size);
        }
        self.changed.push(u32::try_from(note)?);
        if self.changed.len() > CHANGES {
            self.words.clear();
            self.changed.clear();
            self.room = 0;
        }
        Ok(true)
    }

    fn list(&mut self, conn: &Connection, word: &str) -> Result<Arc<Vec<Posting>>> {
        self.questions += 1;
        let (notes, changes) = (self.notes.rows.len(), self.changed.len());
        if let Some(mut list) = self.words.remove(word) {
            self.room -= list.room(word);
            let mut edited: Vec<u32> = self.changed[list.changes..]
                .iter()
                .copied()
                .filter(|&note| (note as usize) < list.notes)
                .collect();
            edited.sort_unstable();
            edited.dedup();
            if edited.len() <= EDITS {
                if list.changes < changes {
                    let postings = Arc::make_mut(&mut list.postings);
                    for note in edited {
                        let row = self.notes.rows[note as usize];
                        let new = self.read(conn, word, Some((row, row)))?;
                        let at = postings.binary_search_by_key(&note, |p| p.note);
                        match (at, new.first()) {
                            (Ok(at), Some(&new)) => postings[at] = new,
                            (Err(at), Some(&new)) => postings.insert(at, new),
                            (Ok(at), None) => drop(postings.remove(at)),
                            (Err(_), None) => {}
                        }
                    }
                    if list.notes < notes {
                        let rows = (self.notes.rows[list.notes], i64::MAX);
                        postings.extend(self.read(conn, word, Some(rows))?);
                    }
                }
                return Ok(self.keep(word, list.postings));
            }
        }
        #[cfg(test)]
        READS.with(|reads| reads.set((reads.get().0, reads.get().1 + 1)));
        let postings = self.read(conn, word, None)?;
        Ok(self.keep(word, Arc::new(postings)))
    }

    fn keep(&mut self, word: &str, postings: Arc<Vec<Posting>>) -> Arc<Vec<Posting>> {
        let list = List {
            postings: postings.clone(),
            notes: self.notes.rows.len(),
            changes: self.changed.len(),
            used: self.questions,
        };
        self.room += list.room(word);
        self.words.insert(word.to_owned(), list);
        postings
    }

    /// The notes that hold a word, in all rows or between two.
    fn read(
        &mut self,
        conn: &Connection,
        word: &str,
        rows: Option<(i64, i64)>,
    ) -> Result<Vec<Posting>> {
        let table = self.table;
        let mut postings = Vec::new();
        let mut add = |found: counts::Counts<'_>| -> Result<()> {
            let notes = &self.notes;
            self.sound &= found.notes == notes.rows.len() as i64
                && u64::try_from(found.tokens) == Ok(notes.total);
            postings.reserve(found.len());
            for (row, count) in found {
                self.sound &= !count.is_nan();
                if let Some(note) = notes.position(row) {
                    let note = u32::try_from(note)?;
                    postings.push(Posting { note, count });
                } else {
                    self.sound = false;
                }
            }
            Ok(())
        };
        if let Some((from, to)) = rows {
            let mut read = counts::prepare(
                conn,
                &format!(
                    "SELECT word_counts({table},1) FROM {table}
                     WHERE {table} MATCH ?1 AND rowid BETWEEN ?2 AND ?3 ORDER BY rowid"
                ),
            )?;
            let mut found = read.query(params![word, from, to])?;
            while let Some(row) = found.next()? {
                add(counts::Counts::new(row.get_ref(0)?.as_blob()?)?)?;
            }
        } else {
            let mut read = counts::prepare(
                conn,
                &format!("SELECT word_counts({table}) FROM {table} WHERE {table} MATCH ?1 LIMIT 1"),
            )?;
            let mut found = read.query([word])?;
            if let Some(row) = found.next()? {
                add(counts::Counts::new(row.get_ref(0)?.as_blob()?)?)?;
            }
        }
        Ok(postings)
    }

    fn question(&mut self, conn: &Connection, words: &[String]) -> Result<Question> {
        let before = self.questions;
        let lists = words
            .iter()
            .map(|word| self.list(conn, word))
            .collect::<Result<_>>()?;
        // Room for the words most questions share. Rare ones are cheap to
        // read again. Free some in advance, for finding old words is not.
        let most = 500_000 + 8 * self.notes.rows.len();
        if self.room > most {
            self.drop_oldest(before, most / 4 * 3);
        }
        Ok(Question {
            notes: self.notes.clone(),
            lists,
            sound: self.sound,
        })
    }

    /// Drop the words asked for longest ago until no more than `room` is
    /// taken, but none asked for after `last`.
    fn drop_oldest(&mut self, last: u64, room: usize) {
        let mut old: Vec<_> = self
            .words
            .iter()
            .filter(|(_, list)| list.used <= last)
            .map(|(word, list)| (list.used, list.room(word)))
            .collect();
        old.sort_unstable();
        let mut dropped = 0;
        for (used, freed) in old {
            if self.room <= room {
                break;
            }
            self.room -= freed;
            dropped = used;
        }
        // No two words were used last at the same time.
        self.words.retain(|_, list| list.used > dropped);
    }
}

/// The lists of each full-text index in one state of the store.
pub(crate) struct KeptWords {
    pub(super) state: State,
    stemmed: Option<Lists>,
    raw: Option<Lists>,
}

impl KeptWords {
    pub(super) fn new(state: State) -> Self {
        Self {
            state,
            stemmed: None,
            raw: None,
        }
    }

    /// Follow the store to its state now, which `snapshot` shows. `main` must
    /// be the writing connection, which alone knows what changed. It may see
    /// more than the snapshot: another program can commit at any time.
    pub(super) fn follow(
        kept: Option<Self>,
        main: &Connection,
        snapshot: &Connection,
        now: State,
    ) -> Result<Self> {
        let Some(mut kept) = kept else {
            return Ok(Self::new(now));
        };
        if kept.state != now && !kept.update(main, snapshot, now)? {
            return Ok(Self::new(now));
        }
        kept.state = now;
        Ok(kept)
    }

    /// False if what changed since is no longer known.
    fn update(&mut self, main: &Connection, snapshot: &Connection, now: State) -> Result<bool> {
        let then = self.state;
        if then.others != now.others {
            return Ok(false);
        }
        let mut rows = Vec::new();
        if then.records != now.records {
            let Some(keys) = SqliteStore::changed_keys(main, then.records, now.records)? else {
                return Ok(false);
            };
            let mut find = snapshot.prepare_cached("SELECT rowid FROM memories WHERE key=?1")?;
            for key in keys {
                // A renamed note is also listed under its new key.
                rows.extend(find.query_row([key], |r| r.get::<_, i64>(0)).optional()?);
            }
        }
        if then.descriptions != now.descriptions {
            let described = super::described_rows(main, then.descriptions, now.descriptions)?;
            let Some(described) = described else {
                return Ok(false);
            };
            rows.extend(described);
        }
        // New notes go to the end in the order of their rows.
        rows.sort_unstable();
        rows.dedup();
        for row in rows {
            for lists in [&mut self.stemmed, &mut self.raw].into_iter().flatten() {
                if !lists.update(snapshot, row)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// How many notes are indexed, as far as the lists know.
    pub(super) fn notes(&self) -> usize {
        self.stemmed
            .as_ref()
            .map_or(0, |lists| lists.notes.rows.len())
    }

    /// How many words have a list.
    pub(super) fn len(&self) -> usize {
        let lists = [&self.stemmed, &self.raw].into_iter().flatten();
        lists.map(|lists| lists.words.len()).sum()
    }

    /// Whether lists of the whole index can score as `bm25()` does.
    pub(super) fn exact(&self, index: Index) -> bool {
        let lists = match index {
            Index::Stemmed => &self.stemmed,
            Index::Raw => &self.raw,
        };
        Rounding::of_this_build().is_some() && lists.as_ref().is_none_or(|lists| lists.sound)
    }

    pub(super) fn question(
        &mut self,
        conn: &Connection,
        index: Index,
        words: &[String],
    ) -> Result<Question> {
        let slot = match index {
            Index::Stemmed => &mut self.stemmed,
            Index::Raw => &mut self.raw,
        };
        if slot.is_none() {
            *slot = Some(Lists::new(conn, index)?);
        }
        let lists = slot.as_mut().expect("lists were just made");
        lists.question(conn, words)
    }
}

/// The lists of one question. Later changes to the store do not touch them.
pub(super) struct Question {
    notes: Arc<Notes>,
    lists: Vec<Arc<Vec<Posting>>>,
    sound: bool,
}

impl Question {
    /// Whether the scores are those of `bm25()` over the whole index.
    pub(super) fn exact(&self) -> bool {
        self.sound && Rounding::of_this_build().is_some()
    }

    /// Whether the index holds as many rows, with the same sum of numbers.
    /// A row too many, or one missing, changes at least one of the two.
    pub(super) fn covers(&self, rows: usize, sum: i64) -> bool {
        self.notes.rows.len() == rows && self.notes.sum == sum
    }

    /// The rows that hold any of the words. A row with several is repeated.
    pub(super) fn rows(&self) -> impl Iterator<Item = i64> + '_ {
        let postings = self.lists.iter().flat_map(|list| list.iter());
        postings.map(|posting| self.notes.rows[posting.note as usize])
    }

    /// Rows of the best `max` notes with their scores, and of every note that
    /// ties with the last. `within` limits the result but not the counts.
    pub(super) fn best(
        &self,
        hidden: &HashSet<i64>,
        within: Option<&[i64]>,
        max: usize,
    ) -> Vec<(i64, f64)> {
        let rounding = Rounding::of_this_build().unwrap_or(Rounding::Plain);
        let mut scores = self.scores(rounding, hidden);
        if let Some(rows) = within {
            let mut inside = vec![false; scores.len()];
            for note in rows.iter().filter_map(|&row| self.notes.position(row)) {
                inside[note] = true;
            }
            for (score, inside) in scores.iter_mut().zip(inside) {
                if !inside {
                    *score = 0.0;
                }
            }
        }
        // Keep the best scores of two rounds, and raise the bar each time.
        let mut bar = 0.0;
        if max < scores.len() {
            let mut top = Vec::with_capacity(2 * max);
            for &score in &scores {
                if score > bar {
                    top.push(score);
                    if top.len() == 2 * max {
                        bar = keep_best(&mut top, max);
                    }
                }
            }
            if top.len() > max {
                bar = keep_best(&mut top, max);
            }
        }
        let rows = self.notes.rows.iter().zip(scores);
        rows.filter(|&(_, score)| score > 0.0 && score >= bar)
            .map(|(&row, score)| (row, score))
            .collect()
    }

    /// BM25 as FTS5 computes it: k1 is 1.2, b is 0.75, and a word in most
    /// notes still counts a little.
    fn scores(&self, rounding: Rounding, hidden: &HashSet<i64>) -> Vec<f64> {
        let notes = &*self.notes;
        let mut scores = vec![0.0; notes.rows.len()];
        let (mut count, mut total) = (notes.rows.len(), notes.total);
        let hidden = (!hidden.is_empty()).then(|| {
            let mut mask = vec![false; notes.rows.len()];
            for note in hidden.iter().filter_map(|&row| notes.position(row)) {
                mask[note] = true;
                count -= 1;
                total -= u64::from(notes.tokens[note]);
            }
            mask
        });
        let hidden = hidden.as_deref();
        let average = total as f64 / count as f64;
        for (word, list) in self.lists.iter().enumerate() {
            let holding = match hidden {
                None => list.len(),
                Some(hidden) => list.iter().filter(|p| !hidden[p.note as usize]).count(),
            };
            if holding == 0 {
                continue;
            }
            let mut weight = (((count - holding) as f64 + 0.5) / (holding as f64 + 0.5)).ln();
            if weight <= 0.0 {
                weight = 1e-6;
            }
            let add = match rounding {
                Rounding::Plain => add::<false, false>,
                Rounding::Fused { block } if word < self.lists.len() / block * block => {
                    add::<true, false>
                }
                Rounding::Fused { .. } => add::<true, true>,
            };
            add(&mut scores, list, &notes.tokens, hidden, weight, average);
        }
        scores
    }
}

fn keep_best(scores: &mut Vec<f64>, max: usize) -> f64 {
    let (_, &mut last, _) = scores.select_nth_unstable_by(max - 1, |a, b| b.total_cmp(a));
    scores.truncate(max);
    last
}

/// Add one word's part to the score of every note that holds it.
fn add<const FUSED: bool, const FUSED_SUM: bool>(
    scores: &mut [f64],
    list: &[Posting],
    tokens: &[u32],
    hidden: Option<&[bool]>,
    weight: f64,
    average: f64,
) {
    const K: f64 = 1.2;
    const B: f64 = 0.75;
    for posting in list {
        let note = posting.note as usize;
        if hidden.is_some_and(|hidden| hidden[note]) {
            continue;
        }
        let count = f64::from(posting.count);
        let length = 1.0 - B + B * f64::from(tokens[note]) / average;
        let below = if FUSED {
            K.mul_add(length, count)
        } else {
            count + K * length
        };
        let part = count * (K + 1.0) / below;
        let score = &mut scores[note];
        *score = if FUSED_SUM {
            weight.mul_add(part, *score)
        } else {
            *score + weight * part
        };
    }
}

/// How `bm25()` rounds in the SQLite this program runs.
///
/// Some processors multiply and add in one step, which rounds once instead
/// of twice. Compilers use that step where they like, and for the sum they
/// may not where they handle words in blocks. The last bit decides only
/// between notes that score almost the same, but it decides. So compare with
/// SQLite once per program.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Rounding {
    Plain,
    /// In one step, except the sum over whole blocks of words.
    Fused {
        block: usize,
    },
}

impl Rounding {
    /// Compilers handle a power of two at once, or no words together.
    const KNOWN: [Self; 8] = [
        Self::Plain,
        Self::Fused { block: usize::MAX },
        Self::Fused { block: 1 },
        Self::Fused { block: 2 },
        Self::Fused { block: 4 },
        Self::Fused { block: 8 },
        Self::Fused { block: 16 },
        Self::Fused { block: 32 },
    ];

    fn of_this_build() -> Option<Self> {
        static FOUND: OnceLock<Option<Rounding>> = OnceLock::new();
        *FOUND.get_or_init(|| Self::find().unwrap_or(None))
    }

    fn find() -> Result<Option<Self>> {
        let sample = Sample::new();
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE t USING fts5(key,content,description,content='');BEGIN",
        )?;
        let mut add =
            conn.prepare("INSERT INTO t(rowid,key,content,description) VALUES(?1,'',?2,?3)")?;
        for (note, [content, description]) in sample.texts.iter().enumerate() {
            add.execute(params![note, content, description])?;
        }
        let mut rank = conn.prepare("SELECT rowid,-bm25(t,1.0,1.0,0.5) FROM t WHERE t MATCH ?1")?;
        let mut left = Self::KNOWN.to_vec();
        for count in Sample::COUNTS {
            let (words, question) = sample.question(count);
            let expected: Vec<(usize, f64)> = rank
                .query_map([words.join(" OR ")], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            left.retain(|&rounding| {
                let scores = question.scores(rounding, &HashSet::new());
                let mut pairs = expected.iter().map(|&(note, score)| (scores[note], score));
                pairs.all(|(ours, score)| ours.to_bits() == score.to_bits())
            });
        }
        Ok(left.first().copied())
    }
}

/// Notes made of a few words, which the known ways to round score
/// differently.
struct Sample {
    texts: Vec<[String; 2]>,
    notes: Arc<Notes>,
    lists: Vec<Arc<Vec<Posting>>>,
}

impl Sample {
    /// Words to ask for at once: with and without some left over from the
    /// blocks, and more than the largest block.
    const COUNTS: [usize; 5] = [3, 5, 7, 15, 63];

    fn new() -> Self {
        let mut texts = vec![[String::new(), String::new()]; 12];
        let mut notes = Notes::default();
        let mut lists = vec![Vec::new(); 7];
        for (note, text) in (0u8..).zip(&mut texts) {
            let mut tokens = 0;
            for (word, list) in (0u8..).zip(&mut lists) {
                let content = ((note + word) * 3 % 7).saturating_sub(3);
                let description = ((3 * note + word * word) % 5).saturating_sub(2);
                let times = [content, description];
                for (text, times) in text.iter_mut().zip(times) {
                    text.push_str(&format!("w{word} ").repeat(times.into()));
                    tokens += u32::from(times);
                }
                if times != [0, 0] {
                    list.push(Posting {
                        note: note.into(),
                        count: f32::from(times[0]) + f32::from(times[1]) / 2.0,
                    });
                }
            }
            notes.push(note.into(), tokens);
        }
        Self {
            texts,
            notes: Arc::new(notes),
            lists: lists.into_iter().map(Arc::new).collect(),
        }
    }

    fn question(&self, count: usize) -> (Vec<String>, Question) {
        let words = (0..count).map(|n| format!("w{}", n % self.lists.len()));
        let question = Question {
            notes: self.notes.clone(),
            lists: self.lists.iter().cycle().take(count).cloned().collect(),
            sound: true,
        };
        (words.collect(), question)
    }
}
