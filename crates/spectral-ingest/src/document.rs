//! Lexical retrieval over a snapshot of titled documents. Build once per
//! clearance, then update it as documents change: only new and edited
//! documents are tokenized again, and every score equals a fresh build's.
//! Even the vocabulary and scores depend on the whole corpus.

use rusqlite::Connection;
use spectral_core::visibility::Visibility;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

mod conversations;
mod porter;
mod reviews;
#[cfg(test)]
mod update_tests;
pub use conversations::{
    AcrBridgeHit, AcrBridgeKind, ClarificationWitness, ConceptBridgeHit, ConstellationHit,
    ConversationChanges, ConversationIndex, ConversationMatch, ConversationQuery, ConversationRank,
    ConversationRow, Embedder, EvidenceSelection, ExchangeBm25, ExchangeBm25Cue, ExchangeCue,
    ExchangeDetail, ExchangeHit, ExchangeSimilarity, FollowUpWitness, IndexedMessage, OperationCue,
    QueryFacetCoverage,
};
pub(crate) use conversations::{Body, KnownRow};
pub(crate) use porter::fts5_api;
pub use reviews::{ReviewJudgment, ReviewWitness, ReviewedDocuments, ReviewedHit, SourceReview};

/// All three methods share the same corpus, Porter tokenizer and tie break.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentRanking {
    /// BM25 with k1 = 1.2, b = 0.75 and positive Robertson IDF.
    Bm25,
    /// Cosine similarity with logarithmic term frequencies and smooth IDF.
    TfIdf,
    /// Word and character BM25, plus title and strongest sentence coverage.
    Passage,
}

impl DocumentRanking {
    /// An opt-in, query-only choice between local and whole-document evidence.
    /// Two multi-word statements request coverage across the document. A lone
    /// abbreviation or a decimal within a token doesn't constitute a statement.
    /// This heuristic was developed after inspecting the initial BEIR results.
    pub fn for_query(query: &str) -> Self {
        let mut statements = 0;
        for line in query.lines() {
            let mut words = 0;
            for token in line.split_whitespace() {
                words += usize::from(token.chars().any(char::is_alphabetic));
                if token.ends_with(['.', '?', '!', ';']) {
                    statements += usize::from(words >= 2);
                    words = 0;
                }
            }
            statements += usize::from(words >= 2);
            if statements >= 2 {
                return Self::TfIdf;
            }
        }
        Self::Passage
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocumentHit<'a> {
    pub key: &'a str,
    /// Scores are comparable only within a single ranked list.
    pub score: f64,
}

type Gram = [char; 4];

/// Values by fragment, under a hash much cheaper than the default for keys
/// this small. Its seed is chosen once per process.
pub(crate) type GramMap<V> = HashMap<Gram, V, GramState>;

#[derive(Clone, Copy)]
pub(crate) struct GramState(u64);

impl Default for GramState {
    fn default() -> Self {
        static SEED: OnceLock<u64> = OnceLock::new();
        Self(*SEED.get_or_init(|| {
            use std::hash::BuildHasher;
            std::collections::hash_map::RandomState::new().hash_one(0u8)
        }))
    }
}

impl std::hash::BuildHasher for GramState {
    type Hasher = GramHasher;

    fn build_hasher(&self) -> GramHasher {
        GramHasher {
            seed: self.0,
            packed: 0,
        }
    }
}

/// Packs each character into 16 bits, which keeps fragments of the Basic
/// Multilingual Plane distinct, then mixes once.
pub(crate) struct GramHasher {
    seed: u64,
    packed: u64,
}

impl std::hash::Hasher for GramHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u32(u32::from(b));
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.packed = self.packed.rotate_left(16) ^ u64::from(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.packed = self.packed.rotate_left(16) ^ n as u64;
    }

    fn finish(&self) -> u64 {
        // A folded multiply carries every input bit into the low bits, which
        // pick the bucket, and the high bits, which tag it.
        let x = u128::from(self.packed ^ self.seed) * 0x9E37_79B9_7F4A_7C15_u128;
        (x as u64) ^ (x >> 64) as u64
    }
}

#[derive(Clone)]
struct Document {
    key: String,
    revision: blake3::Hash,
    /// The content hash SQLite stored with this text, if it came from there.
    stored: Option<blake3::Hash>,
    sentences: usize,
    /// Raw counts. Each search divides by the current corpus averages.
    words: f64,
    grams: f64,
    /// What to take out of the postings when this document goes.
    terms: Vec<Arc<str>>,
    fragments: Vec<Gram>,
}

#[derive(Clone)]
struct Occurrence {
    doc: usize,
    /// Position within its document. The title is sentence 0.
    sentence: usize,
    count: usize,
}

#[derive(Clone, Default)]
struct Term {
    frequency: usize,
    occurrences: Vec<Occurrence>,
}

impl Term {
    // Sentences arrive in reading order, even for a reused document slot.
    // Return true exactly once for each new (word, document) pair.
    fn record(&mut self, doc: usize, sentence: usize) -> bool {
        let list = &mut self.occurrences;
        let end = if list.last().is_none_or(|p| p.doc <= doc) {
            list.len()
        } else {
            list.partition_point(|p| p.doc <= doc)
        };
        let first = end == 0 || list[end - 1].doc != doc;
        if first {
            self.frequency += 1;
        } else if list[end - 1].sentence == sentence {
            list[end - 1].count += 1;
            return false;
        }
        list.insert(
            end,
            Occurrence {
                doc,
                sentence,
                count: 1,
            },
        );
        first
    }

    // Postings are in (document, sentence) order.
    fn documents(&self) -> impl Iterator<Item = &[Occurrence]> {
        let mut rest = self.occurrences.as_slice();
        std::iter::from_fn(move || {
            let doc = rest.first()?.doc;
            let n = rest.iter().take_while(|p| p.doc == doc).count();
            let (group, tail) = rest.split_at(n);
            rest = tail;
            Some(group)
        })
    }
}

#[derive(Clone)]
struct GramPosting {
    doc: usize,
    count: usize,
}

/// What [DocumentIndex::update] or a refresh did. An edited document counts
/// as one removed and one added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentChanges {
    pub added: usize,
    pub removed: usize,
    pub kept: usize,
}

pub(crate) struct NewDocument<'a> {
    pub key: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub stored: Option<blake3::Hash>,
}

/// A reusable in-memory index. No queries, judgments or interaction history
/// are needed to build it. Designed for English text and identifiers.
#[derive(Clone)]
pub struct DocumentIndex {
    // Only a snapshot taken directly from SQLite can carry this proof.
    pub(crate) stamp: Option<crate::sqlite_store::encounter::DocumentStamp>,
    // Each stored row's times, kept so a refresh need not work them out again.
    pub(crate) times: HashMap<String, crate::sqlite_store::encounter::DocumentTimes>,
    // A removed document leaves a free slot for the next one. Scores and
    // their order never depend on which slot holds which document.
    docs: Vec<Option<Document>>,
    free: Vec<usize>,
    keys: HashMap<String, usize>,
    terms: HashMap<Arc<str>, Term>,
    grams: GramMap<Vec<GramPosting>>,
    word_avg: f64,
    gram_avg: f64,
    // Cosine norms change with every document, so they are worked out at
    // the first TF-IDF search after a change.
    norms: OnceLock<Vec<f64>>,
    // Set while a change is applied, so a failed change cannot be searched.
    incomplete: bool,
    visibility: Visibility,
}

/// Conservative FTS stopword set: pure function words with negligible
/// content-homograph risk. Deliberately EXCLUDES ambiguous tokens that are
/// often content in personal memory (e.g. "it"/"IT", "us"/"US", "can",
/// "may", "will", "march", "in", "on", "at") — dropping those would lose real
/// matches. These only ever pollute the candidate pool (a turn matching only
/// "is" has nothing to do with the query).
const FUNCTION_WORDS: &[&str] = &[
    "the", "a", "an", "is", "are", "was", "were", "be", "been", "being", "am", "of", "to", "and",
    "or", "what", "which", "how", "did", "does", "do", "that", "this", "these", "those", "for",
    "with", "there", "here",
];

/// Whether a lowercase word is one of these function words.
pub fn is_function_word(w: &str) -> bool {
    FUNCTION_WORDS.contains(&w)
}

// SQLite supplies identical English stemming and Unicode folding on both
// paths. Index each passage as a row, so term occurrences carry a location.
fn tokenizer() -> rusqlite::Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
         CREATE VIRTUAL TABLE tokens USING fts5(text, tokenize='porter unicode61');
         CREATE VIRTUAL TABLE vocab USING fts5vocab(tokens, 'instance');",
    )?;
    Ok(db)
}

thread_local! {
    static TOKENIZER: RefCell<Option<Connection>> = const { RefCell::new(None) };
}

/// Run `read` on a tokenizer with empty tables, so its rows are numbered from
/// one as in a new tokenizer. Opening one costs more than most uses, so each
/// thread keeps one and rolls back every use.
fn with_tokenizer<T>(read: impl FnOnce(&Connection) -> anyhow::Result<T>) -> anyhow::Result<T> {
    let kept = TOKENIZER
        .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut kept| kept.take()))
        .ok()
        .flatten();
    let db = match kept {
        Some(db) => db,
        None => tokenizer()?,
    };
    db.execute_batch("BEGIN")?;
    let result = read(&db);
    if db.execute_batch("ROLLBACK").is_ok() && db.is_autocommit() {
        let _ = TOKENIZER.try_with(|cell| {
            if let Ok(mut kept) = cell.try_borrow_mut() {
                *kept = Some(db);
            }
        });
    }
    result
}

/// Each stemmed word of a query, in order, and how often it occurs.
fn query_terms(query: &str) -> anyhow::Result<Vec<(String, usize)>> {
    if let Some(grouped) = porter::batch(|batch| {
        // The byte order of UTF-8 str keys matches SQLite BINARY. Allocate
        // one retained string per distinct stem, including on long queries.
        let mut counts = BTreeMap::new();
        for term in batch.tokens(query)? {
            *counts.entry(term).or_insert(0usize) += 1;
        }
        Some(counts.into_iter().map(|(s, n)| (s.to_owned(), n)).collect())
    }) {
        return Ok(grouped);
    }
    with_tokenizer(|db| {
        db.prepare_cached("INSERT INTO tokens(text) VALUES(?1)")?
            .execute([query])?;
        let mut stmt =
            db.prepare_cached("SELECT term, count(*) FROM vocab GROUP BY term ORDER BY term")?;
        let terms = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, usize>(1)?)))?;
        Ok(terms.collect::<rusqlite::Result<_>>()?)
    })
}

/// A single term stream for documents, conversations, workflows and lexical
/// bridges. Number from zero. Finish tokenizing each row before delivering
/// anything so a fallback can never double-count a prefix of that row.
fn visit_terms(items: &[&str], mut visit: impl FnMut(usize, &str)) -> anyhow::Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    if let Some(result) = porter::batch(|batch| {
        Some(items.iter().enumerate().try_for_each(|(i, &text)| {
            if let Some(terms) = batch.tokens(text) {
                for term in terms {
                    visit(i, term);
                }
                Ok(())
            } else {
                sql_terms(&[text], |_, term| visit(i, term))
            }
        }))
    }) {
        return result;
    }
    sql_terms(items, visit)
}

fn sql_terms(items: &[&str], mut visit: impl FnMut(usize, &str)) -> anyhow::Result<()> {
    with_tokenizer(|db| {
        let mut ins = db.prepare_cached("INSERT INTO tokens(text) VALUES(?1)")?;
        for &text in items {
            ins.execute([text])?;
        }
        let mut stmt = db.prepare_cached("SELECT doc, term FROM vocab ORDER BY doc, offset")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let doc = row.get::<_, usize>(0)? - 1;
            visit(doc, row.get_ref(1)?.as_str()?);
        }
        Ok(())
    })
}

/// First Porter token of each input, including an empty slot for no tokens.
fn stem_batch<'a>(words: impl IntoIterator<Item = &'a str>) -> anyhow::Result<Vec<Option<String>>> {
    let items: Vec<&str> = words.into_iter().collect();
    let mut out = vec![None; items.len()];
    visit_terms(&items, |i, word| {
        out[i].get_or_insert_with(|| word.to_owned());
    })?;
    Ok(out)
}

/// Porter tokens per document, in reading order.
pub(crate) fn ordered_doc_terms<'a>(
    docs: impl IntoIterator<Item = &'a str>,
) -> anyhow::Result<Vec<Vec<String>>> {
    let items: Vec<&str> = docs.into_iter().collect();
    let mut out = vec![Vec::new(); items.len()];
    visit_terms(&items, |i, word| out[i].push(word.to_owned()))?;
    Ok(out)
}

// Within-word boundaries keep short identifiers distinct and avoid making
// fragments out of unrelated words on either side of a punctuation mark.
fn grams(text: &str, mut emit: impl FnMut(Gram)) {
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let mut gram = ['^'; 4];
        let mut seen = 0;
        let mut push = |c: char| {
            gram = [gram[1], gram[2], gram[3], c];
            if seen >= 2 {
                emit(gram);
            }
            seen += 1;
        };
        // An ASCII letter lowercases to one ASCII letter.
        if word.is_ascii() {
            word.bytes()
                .for_each(|b| push(char::from(b.to_ascii_lowercase())));
        } else {
            word.chars()
                .flat_map(char::to_lowercase)
                .for_each(&mut push);
        }
        push('$');
    }
}

fn idf(n: f64, freq: usize) -> f64 {
    ((n + 1.0) / (freq as f64 + 0.5)).ln()
}

fn cosine_weight(n: f64, freq: usize, count: usize) -> f64 {
    (1.0 + (count as f64).ln()) * (1.0 + ((n + 1.0) / (freq as f64 + 1.0)).ln())
}

/// What [bm25] approaches as a term repeats.
const BM25_LIMIT: f64 = 2.2;

fn bm25(count: usize, relative_length: f64) -> f64 {
    let tf = count as f64;
    BM25_LIMIT * tf / (tf + 1.2 * (0.25 + 0.75 * relative_length))
}

fn revision(title: &str, body: &str) -> blake3::Hash {
    let mut hash = blake3::Hasher::new_derive_key("spectral.review.document.v1");
    hash.update(&(title.len() as u64).to_le_bytes());
    hash.update(title.as_bytes());
    hash.update(body.as_bytes());
    hash.finalize()
}

impl DocumentIndex {
    pub(crate) fn empty(visibility: Visibility) -> Self {
        let mut index = Self {
            stamp: None,
            times: HashMap::new(),
            docs: Vec::new(),
            free: Vec::new(),
            keys: HashMap::new(),
            terms: HashMap::new(),
            grams: GramMap::default(),
            word_avg: 1.0,
            gram_avg: 1.0,
            norms: OnceLock::new(),
            incomplete: false,
            visibility,
        };
        index.finish();
        index
    }

    pub(crate) fn visibility(&self) -> Visibility {
        self.visibility
    }

    fn document(&self, key: &str) -> Option<&Document> {
        self.docs[*self.keys.get(key)?].as_ref()
    }

    pub(crate) fn revision_of(&self, key: &str) -> Option<&blake3::Hash> {
        self.document(key).map(|d| &d.revision)
    }

    pub(crate) fn stored_hash(&self, key: &str) -> Option<blake3::Hash> {
        self.document(key)?.stored
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &str> {
        self.keys.keys().map(String::as_str)
    }

    /// Whether this key is indexed with exactly this title and body.
    pub(crate) fn holds(&self, key: &str, title: &str, body: &str) -> bool {
        self.revision_of(key) == Some(&revision(title, body))
    }

    /// Record that unchanged text now has this stored hash.
    pub(crate) fn set_stored(&mut self, key: &str, hash: Option<blake3::Hash>) {
        if let Some(&slot) = self.keys.get(key) {
            if let Some(doc) = self.docs[slot].as_mut() {
                doc.stored = hash;
            }
        }
    }

    /// After a failed change nothing in the index can be trusted, so the
    /// next change starts from empty. Call before comparing anything.
    pub(crate) fn recover(&mut self) {
        if self.incomplete {
            self.docs.clear();
            self.free.clear();
            self.keys.clear();
            self.terms.clear();
            self.grams.clear();
        }
    }

    /// Call before a change. [Self::finish] ends it.
    pub(crate) fn begin(&mut self) {
        self.stamp = None;
        self.incomplete = true;
    }

    /// Take out everything that came only from this document.
    pub(crate) fn remove(&mut self, key: &str) -> bool {
        let Some(slot) = self.keys.remove(key) else {
            return false;
        };
        let doc = self.docs[slot]
            .take()
            .expect("an indexed key has a document");
        for word in &doc.terms {
            let term = self.terms.get_mut(&**word).expect("a document's term");
            let at = term.occurrences.partition_point(|p| p.doc < slot);
            let n = term.occurrences[at..]
                .iter()
                .take_while(|p| p.doc == slot)
                .count();
            term.occurrences.drain(at..at + n);
            term.frequency -= 1;
            // A word nobody uses must look unknown to a query.
            if term.frequency == 0 {
                self.terms.remove(&**word);
            }
        }
        for gram in &doc.fragments {
            let list = self.grams.get_mut(gram).expect("a document's fragment");
            let at = list.partition_point(|p| p.doc < slot);
            list.remove(at);
            if list.is_empty() {
                self.grams.remove(gram);
            }
        }
        self.free.push(slot);
        true
    }

    /// Apply a checked diff from either a public update or a scoped SQL
    /// refresh. Only fresh rows need text. A failed update still requires
    /// a full rebuild before any further search.
    pub(crate) fn apply_changes(
        &mut self,
        gone: &[String],
        fresh: Vec<NewDocument<'_>>,
    ) -> anyhow::Result<DocumentChanges> {
        if !self.incomplete && gone.is_empty() && fresh.is_empty() {
            // Keep the valid norms, but a caller-supplied snapshot cannot
            // vouch for a connection, revision, visibility or clock.
            self.stamp = None;
            return Ok(DocumentChanges {
                kept: self.keys.len(),
                ..Default::default()
            });
        }
        self.begin();
        let victims = gone
            .iter()
            .map(String::as_str)
            .chain(fresh.iter().map(|r| r.key));
        let before = self.keys.len();
        let threshold = before.div_ceil(32).max(32);
        let many = before >= threshold
            && victims
                .clone()
                .filter(|key| self.keys.contains_key(*key))
                .take(threshold)
                .count()
                == threshold;
        if many {
            // Sliding a popular word's list once per affected document
            // becomes quadratic. Leave holes, pack once, append replacements.
            for key in victims {
                if let Some(slot) = self.keys.remove(key) {
                    self.docs[slot] = None;
                }
            }
            self.compact();
        } else {
            for key in victims {
                self.remove(key);
            }
        }
        let kept = self.keys.len();
        let added = self.insert(fresh)?;
        self.finish();
        Ok(DocumentChanges {
            added,
            removed: before - kept,
            kept,
        })
    }

    /// Preserve relative slot order. Posting lists stay sorted and the
    /// surviving documents keep their original tokens and stored hashes.
    fn compact(&mut self) {
        self.free.clear();
        if self.keys.is_empty() {
            self.docs.clear();
            self.terms.clear();
            self.grams.clear();
            return;
        }
        let mut slots = vec![usize::MAX; self.docs.len()];
        let mut next = 0;
        for (old, doc) in self.docs.iter().enumerate() {
            if doc.is_some() {
                slots[old] = next;
                next += 1;
            }
        }
        self.docs.retain(Option::is_some);
        for slot in self.keys.values_mut() {
            *slot = slots[*slot];
        }
        self.terms.retain(|_, term| {
            let mut previous = usize::MAX;
            term.frequency = 0;
            term.occurrences.retain_mut(|p| {
                p.doc = slots[p.doc];
                if p.doc == usize::MAX {
                    return false;
                }
                if p.doc != previous {
                    previous = p.doc;
                    term.frequency += 1;
                }
                true
            });
            term.frequency > 0
        });
        self.grams.retain(|_, list| {
            list.retain_mut(|p| {
                p.doc = slots[p.doc];
                p.doc != usize::MAX
            });
            !list.is_empty()
        });
    }

    /// Tokenize and add new documents. Returns how many were added.
    pub(crate) fn insert<'a>(
        &mut self,
        rows: impl IntoIterator<Item = NewDocument<'a>>,
    ) -> anyhow::Result<usize> {
        let mut added = 0;
        let mut fragments = Vec::new();
        let mut texts = Vec::new();
        for row in rows {
            anyhow::ensure!(!self.keys.contains_key(row.key), "duplicate document key");
            let slot = self.free.pop().unwrap_or(self.docs.len());
            if slot == self.docs.len() {
                self.docs.push(None);
            }
            self.keys.insert(row.key.to_owned(), slot);
            texts.clear();
            texts.push(row.title);
            texts.extend(
                row.body
                    .split_inclusive(['.', '?', '!', ';', '\n'])
                    .filter(|s| !s.trim().is_empty()),
            );

            let mut doc = Document {
                key: row.key.to_owned(),
                revision: revision(row.title, row.body),
                stored: row.stored,
                sentences: texts.len(),
                words: 0.0,
                grams: 0.0,
                terms: Vec::new(),
                fragments: Vec::new(),
            };
            visit_terms(&texts, |sentence, word| {
                doc.words += 1.0;
                if let Some(term) = self.terms.get_mut(word) {
                    if term.record(slot, sentence) {
                        let (key, _) = self.terms.get_key_value(word).expect("an indexed word");
                        doc.terms.push(key.clone());
                    }
                } else {
                    let key: Arc<str> = Arc::from(word);
                    let mut term = Term::default();
                    term.record(slot, sentence);
                    self.terms.insert(key.clone(), term);
                    doc.terms.push(key);
                }
            })?;

            fragments.clear();
            for text in &texts {
                grams(text, |g| fragments.push(g));
            }
            doc.grams = fragments.len() as f64;
            fragments.sort_unstable();
            let mut i = 0;
            while i < fragments.len() {
                let gram = fragments[i];
                let count = fragments[i..].iter().take_while(|&&g| g == gram).count();
                i += count;
                let list = self.grams.entry(gram).or_default();
                let at = if list.last().is_none_or(|p| p.doc < slot) {
                    list.len()
                } else {
                    list.partition_point(|p| p.doc < slot)
                };
                list.insert(at, GramPosting { doc: slot, count });
                doc.fragments.push(gram);
            }
            self.docs[slot] = Some(doc);
            added += 1;
        }
        Ok(added)
    }

    /// Recompute what depends on the whole corpus. Counts are whole numbers,
    /// so their sums do not depend on slot order.
    pub(crate) fn finish(&mut self) {
        let n = self.keys.len() as f64;
        let (mut words, mut grams) = (0.0, 0.0);
        for doc in self.docs.iter().flatten() {
            words += doc.words;
            grams += doc.grams;
        }
        self.word_avg = f64::max(words, 1.0) / n.max(1.0);
        self.gram_avg = f64::max(grams, 1.0) / n.max(1.0);
        self.norms = OnceLock::new();
        self.incomplete = false;
    }

    // Sum in a canonical order so randomized map iteration cannot perturb
    // the cosine norm and flip a tie.
    fn norms(&self) -> &[f64] {
        self.norms.get_or_init(|| {
            let n = self.keys.len() as f64;
            let mut norms = vec![0.0; self.docs.len()];
            let mut words = self.terms.keys().collect::<Vec<_>>();
            words.sort_unstable();
            for word in words {
                let term = &self.terms[word];
                for group in term.documents() {
                    let count = group.iter().map(|p| p.count).sum();
                    norms[group[0].doc] += cosine_weight(n, term.frequency, count).powi(2);
                }
            }
            norms.iter_mut().for_each(|x| *x = x.sqrt());
            norms
        })
    }

    /// Check the full ordered corpus before reusing any postings or statistics.
    /// The index does not cache source metadata or feedback.
    pub(crate) fn matches_rows<'a>(
        &self,
        rows: impl ExactSizeIterator<Item = (&'a str, &'a str, &'a str)>,
        visibility: Visibility,
    ) -> bool {
        if self.visibility != visibility || self.incomplete || rows.len() != self.keys.len() {
            return false;
        }
        // Strictly ascending keys are distinct, so equal counts mean equal sets.
        let mut last = None;
        rows.into_iter().all(|(key, title, body)| {
            let ascending = !last.is_some_and(|l| l >= key);
            last = Some(key);
            ascending && self.holds(key, title, body)
        })
    }

    /// Build from unique (key, title, body) triples. Keys are opaque and
    /// never tokenized. Use an empty string for a missing title.
    pub fn build<'a>(
        rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    ) -> anyhow::Result<Self> {
        Self::build_scoped(rows, Visibility::Public)
    }

    /// Build over rows already cleared for this audience. The scope also
    /// limits which explicit reviews can be used with this snapshot.
    pub fn build_scoped<'a>(
        rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
        visibility: Visibility,
    ) -> anyhow::Result<Self> {
        let mut index = Self::empty(visibility);
        index.insert(rows.into_iter().map(|(key, title, body)| NewDocument {
            key,
            title,
            body,
            stored: None,
        }))?;
        index.finish();
        Ok(index)
    }

    /// Make the index hold exactly these unique (key, title, body) triples,
    /// as [Self::build_scoped] would. Only new and changed documents are
    /// tokenized, and search results equal a fresh build's, score for
    /// score. If this fails, searching the index fails until a later update
    /// succeeds.
    pub fn update<'a>(
        &mut self,
        rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    ) -> anyhow::Result<DocumentChanges> {
        let rows: Vec<_> = rows.into_iter().collect();
        let mut seen = std::collections::HashSet::with_capacity(rows.len());
        for &(key, ..) in &rows {
            anyhow::ensure!(seen.insert(key), "duplicate document key");
        }
        self.recover();
        let gone: Vec<String> = self
            .keys()
            .filter(|key| !seen.contains(key))
            .map(str::to_owned)
            .collect();
        let fresh = rows
            .into_iter()
            .filter(|(key, title, body)| !self.holds(key, title, body))
            .map(|(key, title, body)| NewDocument {
                key,
                title,
                body,
                stored: None,
            })
            .collect();
        self.apply_changes(&gone, fresh)
    }

    /// Return at most k positive matches, with ties ordered by ascending key.
    pub fn search(
        &self,
        query: &str,
        k: usize,
        ranking: DocumentRanking,
    ) -> anyhow::Result<Vec<DocumentHit<'_>>> {
        self.search_inner(query, k, ranking, false)
    }

    fn search_inner(
        &self,
        query: &str,
        k: usize,
        ranking: DocumentRanking,
        count_unknown: bool,
    ) -> anyhow::Result<Vec<DocumentHit<'_>>> {
        anyhow::ensure!(
            !self.incomplete,
            "a failed update left this document index incomplete"
        );
        if k == 0 || self.keys.is_empty() || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let words = query_terms(query)?;
        let n = self.keys.len() as f64;
        let mut scores = vec![0.0; self.docs.len()];
        let mut norm = 0.0;
        let passage = ranking == DocumentRanking::Passage;
        let norms = if ranking == DocumentRanking::TfIdf {
            self.norms()
        } else {
            &[]
        };
        // Where each document's sentences start among all sentences.
        let mut first = Vec::new();
        let mut sentences = 0;
        if passage {
            first.reserve(self.docs.len());
            for doc in &self.docs {
                first.push(sentences);
                sentences += doc.as_ref().map_or(0, |d| d.sentences);
            }
        }
        let mut local = vec![0.0; sentences];
        let mut best = vec![0.0_f64; if passage { self.docs.len() } else { 0 }];
        for (word, qt) in words {
            let Some(term) = self.terms.get(word.as_str()) else {
                // A new question with one familiar word and many unknown
                // words must not look identical to a one-word precedent.
                if count_unknown {
                    norm += cosine_weight(n, 0, qt).powi(2);
                }
                continue;
            };
            let rarity = idf(n, term.frequency);
            let qw = cosine_weight(n, term.frequency, qt);
            norm += qw * qw;
            let weight = rarity * bm25(qt, 1.0);
            for group in term.documents() {
                let i = group[0].doc;
                let words = self.docs[i].as_ref().expect("a posted document").words;
                let length = words / self.word_avg;
                let count = group.iter().map(|p| p.count).sum();
                scores[i] += match ranking {
                    DocumentRanking::Bm25 => rarity * bm25(count, length),
                    DocumentRanking::TfIdf => {
                        qw * cosine_weight(n, term.frequency, count) / norms[i]
                    }
                    DocumentRanking::Passage => {
                        // One vote per distinct query word per sentence.
                        // A title gets an extra vote even if another sentence wins.
                        for p in group {
                            let s = first[i] + p.sentence;
                            local[s] += weight;
                            best[i] = best[i].max(local[s]);
                        }
                        0.3 * weight * rarity.sqrt() * bm25(count, length)
                    }
                };
            }
        }
        if passage {
            let mut fragments = BTreeMap::new();
            grams(query, |g| *fragments.entry(g).or_default() += 1);
            for (g, qt) in fragments {
                if let Some(list) = self.grams.get(&g) {
                    let weight = 0.2 * idf(n, list.len()) * bm25(qt, 1.0);
                    for p in list {
                        let grams = self.docs[p.doc].as_ref().expect("a posted document").grams;
                        scores[p.doc] += weight * bm25(p.count, grams / self.gram_avg);
                    }
                }
            }
            for (i, doc) in self.docs.iter().enumerate() {
                // Sentence 0 is the title.
                if doc.is_some() {
                    scores[i] += 0.5 * (best[i] + local[first[i]]);
                }
            }
        } else if ranking == DocumentRanking::TfIdf && norm > 0.0 {
            let length = norm.sqrt();
            scores.iter_mut().for_each(|s| *s /= length);
        }
        let mut hits: Vec<_> = self
            .docs
            .iter()
            .zip(scores)
            .filter(|(_, score)| *score > 0.0)
            .filter_map(|(doc, score)| {
                Some(DocumentHit {
                    key: &doc.as_ref()?.key,
                    score,
                })
            })
            .collect();
        let order = |a: &DocumentHit<'_>, b: &DocumentHit<'_>| {
            b.score.total_cmp(&a.score).then_with(|| a.key.cmp(b.key))
        };
        if hits.len() > k {
            hits.select_nth_unstable_by(k, order);
            hits.truncate(k);
        }
        hits.sort_unstable_by(order);
        Ok(hits)
    }
}
