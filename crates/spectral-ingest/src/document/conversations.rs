//! Rank messages by their own match, who said them, their neighbors and their
//! conversation. The rule has no model, training data or settings for a
//! particular corpus. A caller who runs a local model can add its vectors.
use super::{
    bm25, grams, idf, is_function_word, query_terms, with_tokenizer, GramMap, BM25_LIMIT,
    VOCABULARY,
};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use spectral_core::visibility::Visibility;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

/// Evidence from the messages one and two places away.
const NEARBY: [f64; 2] = [0.5, 0.25];
/// Content bytes at which a message keeps half of its neighbors' evidence.
/// A short reply needs the exchange around it. A long one stands alone.
const SELF_CONTAINED: f64 = 400.0;
const CONVERSATION: f64 = 0.25;
/// Labels that say which side of a chat spoke. In a question they are
/// ordinary words, as in "the user table".
const ROLES: [&str; 4] = ["user", "human", "assistant", "ai"];
/// How much more a message counts when it was saved within a period the
/// question names, relative to what it matched on its own.
const DATE: f64 = 2.0;
const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// Turns text into vectors, for callers who already run a local model. Spectral
/// includes no model and calls nothing unless given one. Closures implement it.
pub trait Embedder: Send + Sync {
    /// One vector per text, in order and all of one length. An index asks
    /// once for each new or edited message, all in a single call.
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>>;

    /// Override this if the model treats questions differently.
    fn embed_query(&self, query: &str) -> anyhow::Result<Vec<f32>> {
        let found = self.embed(&[query])?;
        found
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no query vector"))
    }
}

impl<F: Fn(&[&str]) -> anyhow::Result<Vec<Vec<f32>>> + Send + Sync> Embedder for F {
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        self(texts)
    }
}

/// One authorized message. A message may name its speaker first, as in
/// "Ana: See you at nine." Conversations are ordered by observation time.
pub struct ConversationRow<'a> {
    pub key: &'a str,
    /// Messages without a conversation never share evidence.
    pub conversation: Option<&'a str>,
    pub at: Option<DateTime<Utc>>,
    pub text: &'a str,
}

/// A [ConversationRow] whose text may already be indexed.
pub(crate) struct KnownRow<'a> {
    pub key: &'a str,
    pub conversation: Option<&'a str>,
    pub at: Option<DateTime<Utc>>,
    /// The BLAKE3 digest of the text.
    pub digest: blake3::Hash,
    pub text: Option<&'a str>,
}

/// Why a message was selected. The parts add up to its ranking score.
/// They are comparable only within a single result.
#[derive(Clone, Debug, PartialEq)]
pub struct ConversationMatch {
    pub key: String,
    /// Words and word fragments in the message itself.
    pub own: f64,
    /// Similar meaning, from the caller's [Embedder]. Zero without one.
    pub meaning: f64,
    /// Added because of who said it: the person the question is about, or
    /// someone speaking in the first person. Never selects on its own.
    pub speaker: f64,
    /// Added because it was saved on a day or in a month the question
    /// names. Zero unless the index has its date cue turned on. Never
    /// selects on its own.
    pub date: f64,
    /// The same evidence in the messages up to two places away.
    pub nearby: f64,
    /// The same evidence across the whole conversation.
    pub conversation: f64,
}

impl ConversationMatch {
    pub fn score(&self) -> f64 {
        self.own + self.meaning + self.speaker + self.date + self.nearby + self.conversation
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConversationRank<'a> {
    /// The episode ID shared by its messages.
    pub conversation: &'a str,
    pub score: f64,
}

#[derive(Clone)]
struct Message {
    key: String,
    slot: usize,
    bytes: usize,
    conversation: usize,
    /// Index into `speakers`.
    speaker: Option<usize>,
    /// Both this message and the previous one have an unambiguous position.
    follows: bool,
    /// Its observation time, if it has one.
    at: Option<DateTime<Utc>>,
    /// The UTC day of its observation time, if it has one.
    day: Option<NaiveDate>,
}

/// What tokenizing a message produced. A message keeps its slot while its
/// text is unchanged, and postings name slots. Messages can then move in the
/// reading order, or change conversation, without touching any posting.
#[derive(Clone)]
struct Slot {
    digest: blake3::Hash,
    /// Length of the text in UTF-8 bytes.
    bytes: usize,
    words: f64,
    grams: f64,
    /// Words of the leading speaker label, or nothing.
    speaker: Vec<String>,
    /// How often the message says "I", "me", "my", "mine" or "myself".
    first_person: usize,
    /// Unit length, or empty without an embedder.
    vector: Vec<f32>,
}

#[derive(Clone, Copy)]
struct Posting {
    slot: u32,
    count: u32,
}

/// What [ConversationIndex::update] did. An edited message counts as one
/// removed and one added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConversationChanges {
    pub added: usize,
    pub removed: usize,
    pub kept: usize,
}

#[derive(Clone, Default)]
struct Lengths {
    messages: Vec<f64>,
    conversations: Vec<f64>,
}

impl Lengths {
    fn push(&mut self, length: f64, joined: bool) {
        self.messages.push(length);
        match self.conversations.last_mut() {
            Some(total) if joined => *total += length,
            _ => self.conversations.push(length),
        }
    }

    fn relative(&mut self) {
        for list in [&mut self.messages, &mut self.conversations] {
            let mean = list.iter().sum::<f64>().max(1.0) / list.len().max(1) as f64;
            list.iter_mut().for_each(|n| *n /= mean);
        }
    }
}

/// Own and whole-conversation scores before combining them.
struct Scores {
    messages: Vec<f64>,
    conversations: Vec<f64>,
    /// One term's count in each conversation. Zero between terms.
    totals: Vec<usize>,
}

impl Scores {
    fn new(messages: usize, conversations: usize) -> Self {
        Self {
            messages: vec![0.0; messages],
            conversations: vec![0.0; conversations],
            totals: vec![0; conversations],
        }
    }

    fn add(
        &mut self,
        index: &ConversationIndex,
        list: &[Posting],
        lengths: &Lengths,
        asked: usize,
    ) {
        let repeat = bm25(asked, 1.0);
        let weight = repeat * idf(self.messages.len() as f64, list.len());
        let mut seen = Vec::new();
        for p in list {
            let i = index.places[p.slot as usize];
            self.messages[i] += weight * bm25(p.count as usize, lengths.messages[i]);
            let c = index.messages[i].conversation;
            if self.totals[c] == 0 {
                seen.push(c);
            }
            self.totals[c] += p.count as usize;
        }
        let weight = repeat * idf(self.conversations.len() as f64, seen.len());
        for c in seen {
            let count = std::mem::take(&mut self.totals[c]);
            self.conversations[c] += weight * bm25(count, lengths.conversations[c]);
        }
    }

    fn normalize(&mut self) {
        normalize(&mut self.messages);
        normalize(&mut self.conversations);
    }
}

fn normalize(scores: &mut [f64]) -> f64 {
    let best = scores.iter().copied().fold(0.0, f64::max);
    if best > 0.0 {
        scores.iter_mut().for_each(|s| *s /= best);
    }
    best
}

impl Ranked {
    /// Everything but the conversation's share.
    fn local(&self, i: usize) -> f64 {
        self.own[i] + self.meaning[i] + self.speaker[i] + self.date[i] + self.nearby[i]
    }
}

struct Ranked {
    own: Vec<f64>,
    meaning: Vec<f64>,
    speaker: Vec<f64>,
    date: Vec<f64>,
    nearby: Vec<f64>,
    conversations: Vec<f64>,
}

/// An index of the messages visible to one audience at one time. It stores no
/// message text. Keep it between questions and [update](Self::update) it.
/// Designed for English text and identifiers.
#[derive(Clone)]
pub struct ConversationIndex {
    pub(crate) stamp: Option<crate::sqlite_store::encounter::ConversationStamp>,
    /// The store's worked-out times of each row it has seen, by key.
    pub(crate) times: HashMap<String, crate::sqlite_store::encounter::RowTimes>,
    visibility: Visibility,
    pub(crate) embedder: Option<Arc<dyn Embedder>>,
    pub(crate) speaker_cue: bool,
    pub(crate) date_cue: bool,
    /// By conversation, then time, then key.
    messages: Vec<Message>,
    conversations: Vec<Option<String>>,
    /// Whether one side of each conversation is labeled "User" or "Human".
    with_user: Vec<bool>,
    speakers: Vec<Vec<String>>,
    slots: Vec<Slot>,
    /// Where each slot's message is in `messages`.
    places: Vec<usize>,
    words: HashMap<String, Vec<Posting>>,
    grams: GramMap<Vec<Posting>>,
    word_lengths: Lengths,
    gram_lengths: Lengths,
}

impl ConversationIndex {
    /// Build over rows already cleared for this audience. Keys are opaque
    /// and must be unique. The order of the rows has no effect.
    pub fn build_scoped(
        rows: Vec<ConversationRow<'_>>,
        visibility: Visibility,
    ) -> anyhow::Result<Self> {
        let mut index = Self::empty(visibility, None);
        index.update(rows)?;
        Ok(index)
    }

    pub(crate) fn empty(visibility: Visibility, embedder: Option<Arc<dyn Embedder>>) -> Self {
        Self {
            stamp: None,
            times: HashMap::new(),
            visibility,
            embedder,
            speaker_cue: true,
            date_cue: false,
            messages: Vec::new(),
            conversations: Vec::new(),
            with_user: Vec::new(),
            speakers: Vec::new(),
            slots: Vec::new(),
            places: Vec::new(),
            words: HashMap::new(),
            grams: GramMap::default(),
            word_lengths: Lengths::default(),
            gram_lengths: Lengths::default(),
        }
    }

    /// Make this index describe exactly these rows, as a fresh build would.
    /// Only new and edited text is tokenized. Every word and fragment that
    /// came only from removed text is dropped. An error changes nothing.
    pub fn update(
        &mut self,
        rows: Vec<ConversationRow<'_>>,
    ) -> anyhow::Result<ConversationChanges> {
        let rows = rows.into_iter().map(|row| KnownRow {
            key: row.key,
            conversation: row.conversation,
            at: row.at,
            digest: blake3::hash(row.text.as_bytes()),
            text: Some(row.text),
        });
        self.apply(rows.collect())
    }

    /// The BLAKE3 digest of each indexed message's text, by key.
    pub(crate) fn digests(&self) -> HashMap<&str, blake3::Hash> {
        let slots = &self.slots;
        self.messages
            .iter()
            .map(|m| (m.key.as_str(), slots[m.slot].digest))
            .collect()
    }

    /// [Self::update] for rows whose text may be left out. A row may omit
    /// its text only if [Self::digests] gives its key that digest.
    pub(crate) fn apply(
        &mut self,
        mut rows: Vec<KnownRow<'_>>,
    ) -> anyhow::Result<ConversationChanges> {
        for row in &mut rows {
            row.conversation = row.conversation.filter(|id| !id.is_empty());
        }
        rows.sort_unstable_by(order);
        anyhow::ensure!(u32::try_from(rows.len()).is_ok(), "too many messages");

        let known: HashMap<_, _> = self.messages.iter().map(|m| (&*m.key, m.slot)).collect();
        let mut keys = HashSet::with_capacity(rows.len());
        let mut sources = Vec::with_capacity(rows.len());
        for row in &rows {
            anyhow::ensure!(keys.insert(row.key), "duplicate message key");
            let slot = known.get(row.key).copied();
            sources.push(slot.filter(|&slot| self.slots[slot].digest == row.digest));
        }
        self.apply_sorted(&rows, sources)
    }

    /// The slot and digest of each of these keys the index holds.
    pub(crate) fn held(&self, keys: &HashSet<&str>) -> HashMap<String, (usize, blake3::Hash)> {
        let slots = &self.slots;
        self.messages
            .iter()
            .filter(|m| keys.contains(m.key.as_str()))
            .map(|m| (m.key.clone(), (m.slot, slots[m.slot].digest)))
            .collect()
    }

    /// Messages indexed.
    pub(crate) fn len(&self) -> usize {
        self.messages.len()
    }

    /// Everything a search reads, by key rather than slot, so two indexes of
    /// the same rows describe themselves alike.
    #[cfg(test)]
    pub(crate) fn describe(&self) -> Vec<String> {
        let key = |slot: u32| &self.messages[self.places[slot as usize]].key;
        let mut out: Vec<String> = self
            .messages
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let slot = &self.slots[m.slot];
                format!(
                    "{i} {} {:?} {:?} {:?} {} {:?} {} {} {:?} {} {:x} {:x}",
                    m.key,
                    self.conversations[m.conversation],
                    m.speaker.map(|s| &self.speakers[s]),
                    m.at,
                    m.follows,
                    m.day,
                    m.bytes,
                    slot.first_person,
                    slot.speaker,
                    self.with_user[m.conversation],
                    self.word_lengths.messages[i].to_bits(),
                    self.gram_lengths.messages[i].to_bits(),
                )
            })
            .collect();
        for list in [
            &self.word_lengths.conversations,
            &self.gram_lengths.conversations,
        ] {
            out.push(format!(
                "{:?}",
                list.iter().map(|n| n.to_bits()).collect::<Vec<_>>()
            ));
        }
        let mut postings: Vec<String> = self
            .words
            .iter()
            .map(|(w, list)| (w.clone(), list))
            .chain(self.grams.iter().map(|(g, list)| (format!("{g:?}"), list)))
            .map(|(term, list)| {
                let mut named: Vec<_> = list.iter().map(|p| (key(p.slot), p.count)).collect();
                named.sort();
                format!("{term} {named:?}")
            })
            .collect();
        postings.sort();
        out.extend(postings);
        out
    }

    /// [Self::apply] when only some keys may differ from what the index
    /// holds. `held` must be [Self::held] of every such key, and `rows` gives
    /// those that are still visible and valid, as they now are. Every other
    /// message keeps its conversation, time and text. The result is the same.
    pub(crate) fn apply_changes(
        &mut self,
        held: &HashMap<String, (usize, blake3::Hash)>,
        rows: Vec<KnownRow<'_>>,
    ) -> anyhow::Result<ConversationChanges> {
        let old = std::mem::take(&mut self.messages);
        let conversations = std::mem::take(&mut self.conversations);
        let result = self.apply_kept(&old, &conversations, held, rows);
        if result.is_err() {
            self.messages = old;
            self.conversations = conversations;
        }
        result
    }

    fn apply_kept(
        &mut self,
        old: &[Message],
        conversations: &[Option<String>],
        held: &HashMap<String, (usize, blake3::Hash)>,
        changed: Vec<KnownRow<'_>>,
    ) -> anyhow::Result<ConversationChanges> {
        let mut leaving = vec![false; self.slots.len()];
        for &(slot, _) in held.values() {
            leaving[slot] = true;
        }
        let mut changed: Vec<_> = changed
            .into_iter()
            .map(|mut row| {
                row.conversation = row.conversation.filter(|id| !id.is_empty());
                let slot = held.get(row.key).map(|&(slot, _)| slot);
                let slot = slot.filter(|&slot| self.slots[slot].digest == row.digest);
                (row, slot)
            })
            .collect();
        changed.sort_unstable_by(|a, b| order(&a.0, &b.0));
        // The index keeps its messages in order, so merge the changed rows in.
        let mut changed = changed.into_iter().peekable();
        let mut rows = Vec::with_capacity(old.len() + changed.len());
        for m in old.iter().filter(|m| !leaving[m.slot]) {
            let row = KnownRow {
                key: &m.key,
                conversation: conversations[m.conversation].as_deref(),
                at: m.at,
                digest: self.slots[m.slot].digest,
                text: None,
            };
            while let Some(next) = changed.next_if(|next| order(&next.0, &row).is_lt()) {
                rows.push(next);
            }
            rows.push((row, Some(m.slot)));
        }
        rows.extend(changed);
        anyhow::ensure!(u32::try_from(rows.len()).is_ok(), "too many messages");
        debug_assert!(rows.windows(2).all(|w| order(&w[0].0, &w[1].0).is_lt()));
        debug_assert_eq!(
            rows.iter().map(|r| r.0.key).collect::<HashSet<_>>().len(),
            rows.len(),
            "duplicate message key"
        );
        let (rows, sources): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        self.apply_sorted(&rows, sources)
    }

    /// Lay out rows sorted by [order], where `sources` gives the slot that
    /// already holds each row's text, if any.
    fn apply_sorted(
        &mut self,
        rows: &[KnownRow<'_>],
        sources: Vec<Option<usize>>,
    ) -> anyhow::Result<ConversationChanges> {
        let mut kept = vec![false; self.slots.len()];
        for (row, slot) in rows.iter().zip(&sources) {
            match slot {
                Some(slot) => kept[*slot] = true,
                None => anyhow::ensure!(row.text.is_some(), "text needed"),
            }
        }
        let fresh = rows.iter().zip(&sources).filter(|(_, slot)| slot.is_none());
        let fresh: Vec<_> = fresh
            .filter_map(|(row, _)| Some((row.text?, row.digest)))
            .collect();
        let words = word_postings(fresh.iter().map(|(text, _)| *text))?;
        let vectors = self.vectors(&fresh.iter().map(|(text, _)| *text).collect::<Vec<_>>())?;

        // Nothing below can fail, so the index never holds half an update.
        self.stamp = None;
        let mut next = 0;
        let moved: Vec<_> = kept
            .iter()
            .map(|&kept| {
                next += usize::from(kept);
                kept.then(|| next - 1)
            })
            .collect();
        let changes = ConversationChanges {
            added: fresh.len(),
            removed: self.slots.len() - next,
            kept: next,
        };
        if changes.removed > 0 {
            let mut kept = kept.into_iter();
            self.slots.retain(|_| kept.next() == Some(true));
            self.words.retain(|_, list| renumber(list, &moved));
            self.grams.retain(|_, list| renumber(list, &moved));
        }
        for ((text, digest), vector) in fresh.into_iter().zip(vectors) {
            let slot = self.slots.len();
            let mut total = 0.0;
            grams(text, |g| {
                total += 1.0;
                count(self.grams.entry(g).or_default(), slot);
            });
            self.slots.push(Slot {
                digest,
                bytes: text.len(),
                words: 0.0,
                grams: total,
                speaker: label(text),
                first_person: first_person(text),
                vector,
            });
        }
        for (word, mut list) in words {
            for p in &mut list {
                p.slot += next as u32;
                self.slots[p.slot as usize].words += f64::from(p.count);
            }
            self.words.entry(word).or_default().append(&mut list);
        }
        self.arrange(rows, |i| {
            sources[i].and_then(|slot| moved[slot]).unwrap_or_else(|| {
                next += 1;
                next - 1
            })
        });
        Ok(changes)
    }

    /// One unit vector per text, or empty ones without an embedder.
    fn vectors(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        let Some(embedder) = self.embedder.as_ref().filter(|_| !texts.is_empty()) else {
            return Ok(vec![Vec::new(); texts.len()]);
        };
        let mut vectors = embedder.embed(texts)?;
        anyhow::ensure!(vectors.len() == texts.len(), "one vector per text required");
        let size = self
            .slots
            .first()
            .map_or(vectors[0].len(), |slot| slot.vector.len());
        for vector in &mut vectors {
            unit(vector, size)?;
        }
        Ok(vectors)
    }

    /// Lay out sorted rows. Every mean, boundary and position is recomputed,
    /// because one arrival can change them for messages already indexed.
    fn arrange(&mut self, rows: &[KnownRow<'_>], mut slot: impl FnMut(usize) -> usize) {
        let same = |a: &KnownRow<'_>, b: &KnownRow<'_>| {
            a.conversation.is_some() && a.conversation == b.conversation
        };
        // Equal or missing times leave the order unknown. Never guess it.
        let placed = |i: usize| {
            rows[i].at.is_some()
                && !(i > 0 && same(&rows[i - 1], &rows[i]) && rows[i - 1].at == rows[i].at)
                && !rows
                    .get(i + 1)
                    .is_some_and(|next| same(&rows[i], next) && next.at == rows[i].at)
        };
        self.messages.clear();
        self.conversations.clear();
        self.with_user.clear();
        self.speakers.clear();
        let mut speakers: HashMap<&[String], usize> = HashMap::new();
        self.places = vec![0; self.slots.len()];
        self.word_lengths = Lengths::default();
        self.gram_lengths = Lengths::default();
        for (i, row) in rows.iter().enumerate() {
            let joined = i > 0 && same(&rows[i - 1], row);
            let slot = slot(i);
            if !joined {
                self.conversations.push(row.conversation.map(str::to_owned));
                self.with_user.push(false);
            }
            let label = &self.slots[slot].speaker;
            let speaker = (!label.is_empty()).then(|| {
                *speakers.entry(label.as_slice()).or_insert_with(|| {
                    self.speakers.push(label.clone());
                    self.speakers.len() - 1
                })
            });
            *self.with_user.last_mut().expect("started") |= is_user(label);
            self.places[slot] = i;
            self.word_lengths.push(self.slots[slot].words, joined);
            self.gram_lengths.push(self.slots[slot].grams, joined);
            self.messages.push(Message {
                key: row.key.to_owned(),
                slot,
                bytes: self.slots[slot].bytes,
                conversation: self.conversations.len() - 1,
                speaker,
                follows: joined && placed(i - 1) && placed(i),
                at: row.at,
                day: row.at.map(|at| at.date_naive()),
            });
        }
        self.word_lengths.relative();
        self.gram_lengths.relative();
    }

    pub(crate) fn unchanged(&self) -> ConversationChanges {
        ConversationChanges {
            kept: self.slots.len(),
            ..Default::default()
        }
    }

    /// Let [Self::search] consider who said a message. On by default. It is
    /// English only, and helps most with labeled chats.
    pub fn set_speaker_cue(&mut self, on: bool) {
        self.speaker_cue = on;
    }

    pub fn has_speaker_cue(&self) -> bool {
        self.speaker_cue
    }

    /// Let [Self::search] favor messages saved on a day or in a month the
    /// question names, as in "What did Ana say on 8 May?" or "in June
    /// 2023". Off by default, and unproven. English month names only. A
    /// day is the UTC day of a message's observation time. Without a year,
    /// the period counts in every year the index holds. "May" counts only
    /// with a day, a year or a word such as "in" before it.
    pub fn set_date_cue(&mut self, on: bool) {
        self.date_cue = on;
    }

    pub fn has_date_cue(&self) -> bool {
        self.date_cue
    }

    pub fn has_embedder(&self) -> bool {
        self.embedder.is_some()
    }

    pub fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// Select at most `max_messages` whose UTF-8 text fits `max_bytes`,
    /// counting one newline each. Skip a message that does not fit. Every
    /// selected message, or one within two places, matches the query. With
    /// an [Embedder], any similarity above zero counts as a match.
    pub fn search(
        &self,
        query: &str,
        max_messages: usize,
        max_bytes: usize,
    ) -> anyhow::Result<Vec<ConversationMatch>> {
        if max_messages == 0 || max_bytes == 0 {
            return Ok(Vec::new());
        }
        let Some(ranked) = self.rank(query, self.speaker_cue, self.date_cue)? else {
            return Ok(Vec::new());
        };
        let shared = |i: usize| CONVERSATION * ranked.conversations[self.messages[i].conversation];
        let found = |i: usize| ConversationMatch {
            key: self.messages[i].key.clone(),
            own: ranked.own[i],
            meaning: ranked.meaning[i],
            speaker: ranked.speaker[i],
            date: ranked.date[i],
            nearby: ranked.nearby[i],
            conversation: shared(i),
        };
        let order: Vec<_> = (0..self.messages.len())
            .filter(|&i| ranked.local(i) > 0.0)
            .map(|i| (ranked.local(i) + shared(i), i))
            .collect();
        let cost = |i: usize| self.messages[i].bytes + 1;
        let picked = pick(order, cost, max_messages, max_bytes);
        Ok(picked.into_iter().map(found).collect())
    }

    /// Rank whole conversations by their combined text and best message.
    /// Messages without an episode ID take no part in this ranking. Who said
    /// a message makes no difference here, because it did not help.
    pub fn conversations(
        &self,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<ConversationRank<'_>>> {
        let Some(ranked) = self.rank(query, false, false)? else {
            return Ok(Vec::new());
        };
        let mut best = vec![0.0_f64; self.conversations.len()];
        for (i, message) in self.messages.iter().enumerate() {
            best[message.conversation] = best[message.conversation].max(ranked.local(i));
        }
        let mut order: Vec<_> = self
            .conversations
            .iter()
            .zip(best.iter().zip(&ranked.conversations))
            .filter_map(|(id, (best, whole))| {
                let score = best + whole;
                (score > 0.0).then_some(ConversationRank {
                    conversation: id.as_deref()?,
                    score,
                })
            })
            .collect();
        order.sort_unstable_by(|a, b| {
            let tie = || a.conversation.cmp(b.conversation);
            b.score.total_cmp(&a.score).then_with(tie)
        });
        order.truncate(limit);
        Ok(order)
    }

    fn rank(&self, query: &str, speakers: bool, dates: bool) -> anyhow::Result<Option<Ranked>> {
        let content = content_words(query);
        let (n, c) = (self.messages.len(), self.conversations.len());
        let mut words = Scores::new(n, c);
        let mut fragments = Scores::new(n, c);
        for (term, asked) in query_terms(&content)? {
            if let Some(list) = self.words.get(term.as_str()) {
                words.add(self, list, &self.word_lengths, asked);
            }
        }
        let mut asked = BTreeMap::new();
        grams(&content, |g| *asked.entry(g).or_default() += 1);
        for (g, times) in asked {
            if let Some(list) = self.grams.get(&g) {
                fragments.add(self, list, &self.gram_lengths, times);
            }
        }
        words.normalize();
        fragments.normalize();
        let sum = |a: Vec<f64>, b: Vec<f64>| -> Vec<f64> {
            a.into_iter().zip(b).map(|(a, b)| a + b).collect()
        };
        let mut own = sum(words.messages, fragments.messages);
        let mut conversations = sum(words.conversations, fragments.conversations);
        let mut meaning = self.similarity(query)?;
        normalize(&mut conversations);
        let total = own.iter().zip(&meaning).map(|(a, b)| a + b);
        let mut local: Vec<f64> = total.collect();
        let mut date = match dates.then(|| self.within(query)).flatten() {
            Some(within) => local
                .iter()
                .zip(within)
                .map(|(local, inside)| if inside { local * DATE } else { 0.0 })
                .collect(),
            None => vec![0.0; n],
        };
        let mut speaker = vec![0.0; n];
        if speakers {
            let raised = self.raised(query);
            for ((local, speaker), raised) in local.iter_mut().zip(&mut speaker).zip(raised) {
                *speaker = *local * raised;
                *local += *speaker;
            }
        }
        // Only where it adds something, so a question that names no period
        // scores exactly as it would without the date cue.
        for (local, date) in local.iter_mut().zip(&date) {
            if *date > 0.0 {
                *local += date;
            }
        }
        let mut nearby = vec![0.0; n];
        for i in 1..n {
            for (d, weight) in NEARBY.iter().enumerate() {
                if i <= d || !self.messages[i - d].follows {
                    break;
                }
                nearby[i] += weight * local[i - d - 1];
                nearby[i - d - 1] += weight * local[i];
            }
        }
        for (near, message) in nearby.iter_mut().zip(&self.messages) {
            *near /= 1.0 + ((message.bytes + 1) as f64 / SELF_CONTAINED).powi(2);
        }
        let best = local
            .iter()
            .zip(&nearby)
            .map(|(a, b)| a + b)
            .fold(0.0, f64::max);
        if best == 0.0 {
            return Ok(None);
        }
        for part in [&mut own, &mut meaning, &mut speaker, &mut date, &mut nearby] {
            part.iter_mut().for_each(|score| *score /= best);
        }
        Ok(Some(Ranked {
            own,
            meaning,
            speaker,
            date,
            nearby,
            conversations,
        }))
    }

    /// Whether each message was saved within a period the question names,
    /// or nothing if it names none.
    fn within(&self, query: &str) -> Option<Vec<bool>> {
        let named = named_periods(query);
        if named.is_empty() {
            return None;
        }
        let held: BTreeSet<i32> = self
            .messages
            .iter()
            .filter_map(|m| m.day)
            .map(|d| d.year())
            .collect();
        let mut periods = Vec::new();
        for (month, day, year) in named {
            let years = match year {
                Some(year) => vec![year],
                None => held.iter().copied().collect(),
            };
            for year in years {
                let Some(start) = NaiveDate::from_ymd_opt(year, month, day.unwrap_or(1)) else {
                    continue;
                };
                let end = match (day, month) {
                    (Some(_), _) => start.succ_opt(),
                    (None, 12) => NaiveDate::from_ymd_opt(year + 1, 1, 1),
                    (None, _) => NaiveDate::from_ymd_opt(year, month + 1, 1),
                };
                periods.extend(end.map(|end| (start, end)));
            }
        }
        let inside = |day: NaiveDate| {
            periods
                .iter()
                .any(|&(start, end)| start <= day && day < end)
        };
        Some(
            self.messages
                .iter()
                .map(|m| m.day.is_some_and(inside))
                .collect(),
        )
    }

    /// Cosine similarity to each message, divided by the best. Zero without
    /// an embedder.
    fn similarity(&self, query: &str) -> anyhow::Result<Vec<f64>> {
        let mut scores = vec![0.0; self.messages.len()];
        let Some(embedder) = self.embedder.as_ref().filter(|_| !scores.is_empty()) else {
            return Ok(scores);
        };
        let mut query = embedder.embed_query(query)?;
        unit(&mut query, self.slots[0].vector.len())?;
        for (score, message) in scores.iter_mut().zip(&self.messages) {
            let vector = &self.slots[message.slot].vector;
            let dot: f32 = vector.iter().zip(&query).map(|(a, b)| a * b).sum();
            *score = f64::from(dot).max(0.0);
        }
        normalize(&mut scores);
        Ok(scores)
    }

    /// How much to raise each message for who said it, from 0 to 2. Most
    /// questions are about someone: a speaker they name, the other side if
    /// they say "you", or else the user. That speaker's messages gain 1.
    /// Speaking in the first person gains up to 1 more, unless the speaker
    /// is known to be someone else.
    fn raised(&self, query: &str) -> Vec<f64> {
        let asked: Vec<_> = lowercase_words(query).collect();
        let addressed = addresses_reader(&asked);
        let name = |w: &String| !ROLES.contains(&&**w) && asked.contains(w);
        let names = |label: &Vec<String>| label.iter().any(name);
        let named: Vec<_> = self.speakers.iter().map(names).collect();
        let anyone = named.contains(&true);
        let raised = self.messages.iter().zip(&self.word_lengths.messages);
        raised
            .map(|(message, length)| {
                let about = message.speaker.and_then(|speaker| {
                    if anyone {
                        Some(named[speaker])
                    } else if self.with_user[message.conversation] {
                        Some(is_user(&self.speakers[speaker]) != addressed)
                    } else {
                        None
                    }
                });
                let said = self.slots[message.slot].first_person;
                let first_person = bm25(said, *length) / BM25_LIMIT;
                match about {
                    Some(true) => 1.0 + first_person,
                    None if !addressed => first_person,
                    _ => 0.0,
                }
            })
            .collect()
    }
}

/// Scale to length one. All zeros stay as they are and match nothing.
fn unit(vector: &mut [f32], size: usize) -> anyhow::Result<()> {
    anyhow::ensure!(vector.len() == size && size > 0, "vector length changed");
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    anyhow::ensure!(length.is_finite(), "vector is not finite");
    if length > 0.0 {
        vector.iter_mut().for_each(|v| *v /= length);
    }
    Ok(())
}

/// How many words are "I", "me", "my", "mine" or "myself", in any case.
fn first_person(text: &str) -> usize {
    const WORDS: [&str; 5] = ["i", "me", "my", "mine", "myself"];
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            if w.is_ascii() {
                WORDS.iter().any(|p| w.eq_ignore_ascii_case(p))
            } else {
                WORDS.contains(&w.to_lowercase().as_str())
            }
        })
        .count()
}

fn lowercase_words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
}

/// The words of a leading speaker label, such as "Ana Reis" in "Ana Reis: Yes."
fn label(text: &str) -> Vec<String> {
    let Some((label, _)) = text.split_once(": ") else {
        return Vec::new();
    };
    let role = ROLES.contains(&label);
    let named = label.starts_with(char::is_uppercase)
        && label.chars().count() <= 31
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || " .'-_".contains(c));
    if !role && !named {
        return Vec::new();
    }
    lowercase_words(label)
        .filter(|w| !is_function_word(w))
        .collect()
}

/// The months and days a question names, as month, day and year. "May"
/// counts only with a day, a year or a word such as "in" before it, so
/// "May I ask" names nothing.
fn named_periods(query: &str) -> Vec<(u32, Option<u32>, Option<i32>)> {
    static NAMED: OnceLock<regex::Regex> = OnceLock::new();
    static BEFORE: OnceLock<regex::Regex> = OnceLock::new();
    let named = NAMED.get_or_init(|| {
        let pattern = format!(
            r"(?i)\b(?:([0-9]{{1,2}})(?:st|nd|rd|th)?\s+(?:of\s+)?)?({})\b(?:\s+([0-9]{{1,2}})(?:st|nd|rd|th)?\b)?(?:,?\s+(20[0-9][0-9]))?",
            MONTHS.join("|")
        );
        regex::Regex::new(&pattern).expect("valid pattern")
    });
    let before = BEFORE.get_or_init(|| {
        regex::Regex::new(r"\b(?:in|on|during|since|of|by|before|after|early|late|mid)[ -]+$")
            .expect("valid pattern")
    });
    let mut periods = Vec::new();
    for found in named.captures_iter(query) {
        let name = found[2].to_lowercase();
        let number = |group: usize| found.get(group).map(|m| m.as_str());
        let bare = number(1).is_none() && number(3).is_none() && number(4).is_none();
        let start = found.get(0).expect("whole match").start();
        if name == "may" && bare && !before.is_match(&query[..start].to_lowercase()) {
            continue;
        }
        let Some(month) = MONTHS.iter().position(|m| *m == name) else {
            continue;
        };
        let day = number(1)
            .or(number(3))
            .and_then(|d| d.parse().ok())
            .filter(|&d| d > 0);
        let year = number(4).and_then(|y| y.parse().ok());
        periods.push((month as u32 + 1, day, year));
    }
    periods
}

fn is_user(label: &[String]) -> bool {
    label.iter().any(|w| w == "user" || w == "human")
}

/// "What did you suggest?" asks about the other side. "Can you suggest
/// something?" and "What do you know about me?" do not.
fn addresses_reader(words: &[String]) -> bool {
    words.iter().enumerate().any(|(i, word)| {
        matches!(&**word, "you" | "your" | "yours")
            && !matches!(
                i.checked_sub(1).map(|i| &*words[i]),
                Some("can" | "could" | "would" | "will" | "do" | "thank")
            )
    })
}

fn count(list: &mut Vec<Posting>, slot: usize) {
    let slot = slot as u32;
    match list.last_mut() {
        Some(p) if p.slot == slot => p.count += 1,
        _ => list.push(Posting { slot, count: 1 }),
    }
}

/// Follow the surviving slots to their new numbers. False if none is left.
fn renumber(list: &mut Vec<Posting>, moved: &[Option<usize>]) -> bool {
    list.retain_mut(|p| match moved[p.slot as usize] {
        Some(slot) => {
            p.slot = slot as u32;
            true
        }
        None => false,
    });
    !list.is_empty()
}

/// The places of the best candidates that fit, best first. Each candidate is
/// a score and a place, and `cost` gives the bytes a place takes. Walks down
/// the ranking, skipping what no longer fits, until `max_messages` are taken.
fn pick(
    mut order: Vec<(f64, usize)>,
    cost: impl Fn(usize) -> usize,
    max_messages: usize,
    max_bytes: usize,
) -> Vec<usize> {
    let before = |a: &(f64, usize), b: &(f64, usize)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
    let mut room = max_bytes;
    let mut picked = Vec::new();
    // No two candidates share a place, so the order is total: sorting the
    // best few, then the next few as needed, gives what one sort would.
    let mut rest = &mut order[..];
    let mut size = max_messages.saturating_mul(4).max(64);
    while !rest.is_empty() && picked.len() < max_messages && room > 0 {
        let n = size.min(rest.len());
        if n < rest.len() {
            rest.select_nth_unstable_by(n - 1, before);
        }
        let (best, after) = std::mem::take(&mut rest).split_at_mut(n);
        best.sort_unstable_by(before);
        for &(_, i) in &*best {
            let cost = cost(i);
            if cost <= room {
                room -= cost;
                picked.push(i);
                if picked.len() == max_messages {
                    break;
                }
            }
        }
        rest = after;
        size = size.saturating_mul(4);
    }
    picked
}

/// The reading order: by conversation, then time, then key.
fn order(a: &KnownRow<'_>, b: &KnownRow<'_>) -> std::cmp::Ordering {
    (a.conversation, a.at, a.key).cmp(&(b.conversation, b.at, b.key))
}

/// Stemmed words, numbering the texts from zero.
fn word_postings<'a>(
    texts: impl Iterator<Item = &'a str>,
) -> anyhow::Result<HashMap<String, Vec<Posting>>> {
    let mut words = HashMap::<String, Vec<Posting>>::new();
    let mut texts = texts.peekable();
    if texts.peek().is_none() {
        return Ok(words);
    }
    with_tokenizer(|db| {
        {
            let mut add = db.prepare_cached("INSERT INTO tokens(text) VALUES(?1)")?;
            for text in texts {
                add.execute([text])?;
            }
        }
        // Ordering by term alone needs no sort: FTS5 yields terms in order, and
        // each term's occurrences by row. A list that arrives out of order is
        // sorted, so the postings never depend on that.
        let mut stmt = db.prepare_cached(VOCABULARY)?;
        let mut cursor = stmt.query([])?;
        let mut word = String::new();
        let mut list = Vec::new();
        let mut ordered = true;
        while let Some(row) = cursor.next()? {
            let term = row.get_ref(0)?.as_str()?;
            let i = row.get::<_, usize>(1)? - 1;
            if term != word {
                file(&mut words, &mut word, &mut list, ordered);
                ordered = true;
                word.push_str(term);
            }
            ordered &= list.last().is_none_or(|p: &Posting| p.slot as usize <= i);
            count(&mut list, i);
        }
        file(&mut words, &mut word, &mut list, ordered);
        Ok(words)
    })
}

/// Add one word's postings, one per slot in slot order.
fn file(
    words: &mut HashMap<String, Vec<Posting>>,
    word: &mut String,
    list: &mut Vec<Posting>,
    ordered: bool,
) {
    if list.is_empty() {
        word.clear();
        return;
    }
    let entry = words.entry(std::mem::take(word)).or_default();
    let tidy = !ordered || !entry.is_empty();
    entry.append(list);
    if tidy {
        entry.sort_by_key(|p| p.slot);
        entry.dedup_by(|later, kept| {
            let same = later.slot == kept.slot;
            if same {
                kept.count += later.count;
            }
            same
        });
    }
}

/// Drop function words unless the question has nothing else.
fn content_words(query: &str) -> String {
    let words = || {
        query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
    };
    let kept: Vec<_> = words()
        .filter(|w| !is_function_word(&w.to_lowercase()))
        .collect();
    if kept.is_empty() {
        words().collect::<Vec<_>>().join(" ")
    } else {
        kept.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Gram;

    fn at(second: i64) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(1_700_000_000 + second, 0)
    }

    fn row<'a>(
        key: &'a str,
        conversation: &'a str,
        second: i64,
        text: &'a str,
    ) -> ConversationRow<'a> {
        ConversationRow {
            key,
            conversation: (!conversation.is_empty()).then_some(conversation),
            at: at(second),
            text,
        }
    }

    fn build(rows: Vec<ConversationRow<'_>>) -> ConversationIndex {
        ConversationIndex::build_scoped(rows, Visibility::Private).unwrap()
    }

    fn keys(index: &ConversationIndex, query: &str, n: usize) -> Vec<String> {
        let found = index.search(query, n, usize::MAX).unwrap();
        found.into_iter().map(|m| m.key).collect()
    }

    fn part(index: &ConversationIndex, query: &str, key: &str) -> Option<ConversationMatch> {
        let found = index.search(query, usize::MAX, usize::MAX).unwrap();
        found.into_iter().find(|m| m.key == key)
    }

    #[test]
    fn fast_paths_equal_the_plain_definitions() {
        fn plain_grams(text: &str) -> Vec<Gram> {
            let mut out = Vec::new();
            for word in text.split(|c: char| !c.is_alphanumeric()) {
                let mut gram = ['^'; 4];
                let lower = word.chars().flat_map(char::to_lowercase);
                for (i, c) in lower.chain(['$']).enumerate() {
                    gram.rotate_left(1);
                    gram[3] = c;
                    if i >= 2 {
                        out.push(gram);
                    }
                }
            }
            out
        }
        fn plain_first_person(text: &str) -> usize {
            lowercase_words(text)
                .filter(|w| matches!(&**w, "i" | "me" | "my" | "mine" | "myself"))
                .count()
        }
        let pieces = [
            "I",
            "i",
            "me",
            "ME",
            "My",
            "mINe",
            "Myself",
            "\u{130}",
            "\u{212A}",
            "\u{3A3}",
            "\u{3C3}",
            "\u{DF}",
            "\u{1F600}",
            "a",
            "Z",
            "9",
            " ",
            ":",
            "-",
            "'",
            "\n",
            "\u{307}",
        ];
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut fragments = GramMap::default();
        for round in 0..2000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let text: String = (0..state % 24)
                .map(|i| pieces[((state >> (i % 40)) as usize + i as usize * 7) % pieces.len()])
                .collect();
            let mut got = Vec::new();
            grams(&text, |g| got.push(g));
            let want = plain_grams(&text);
            assert_eq!(got, want, "round {round}: {text:?}");
            assert_eq!(first_person(&text), plain_first_person(&text), "{text:?}");
            for g in want {
                *fragments.entry(g).or_insert(0) += 1;
            }
        }
        // The cheaper hash finds every fragment the default one does.
        let by_default: HashMap<Gram, usize> = fragments.iter().map(|(g, n)| (*g, *n)).collect();
        assert_eq!(by_default.len(), fragments.len());
        assert!(by_default.iter().all(|(g, n)| fragments.get(g) == Some(n)));
    }

    #[test]
    fn picking_in_parts_equals_one_sort() {
        // The rule before parts: sort everything, then walk down it.
        fn whole(
            mut order: Vec<(f64, usize)>,
            cost: &dyn Fn(usize) -> usize,
            max: usize,
            bytes: usize,
        ) -> Vec<usize> {
            order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            let mut room = bytes;
            let mut picked = Vec::new();
            for (_, i) in order {
                if cost(i) <= room {
                    room -= cost(i);
                    picked.push(i);
                    if picked.len() == max {
                        break;
                    }
                }
            }
            picked
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for round in 0..400 {
            let n = next(2000) as usize;
            let levels = 1 + next(40);
            // Few distinct scores, so most candidates tie.
            let order: Vec<_> = (0..n)
                .map(|i| (next(levels) as f64 / 7.0, i * 3 + (round % 3)))
                .collect();
            let sizes: Vec<_> = (0..n * 3 + 3).map(|_| 1 + next(300) as usize).collect();
            let cost = |i: usize| sizes[i];
            let max = match next(4) {
                0 => usize::MAX,
                // A search asks for at least one.
                1 => 1 + next(5) as usize,
                _ => 1 + next(200) as usize,
            };
            let bytes = match next(3) {
                0 => usize::MAX,
                _ => next(20_000) as usize,
            };
            assert_eq!(
                pick(order.clone(), cost, max, bytes),
                whole(order, &cost, max, bytes),
                "round {round}"
            );
        }
    }

    #[test]
    fn named_periods_are_months_with_an_optional_day_and_year() {
        for (query, want) in [
            (
                "What did Ana say on 8 May 2023?",
                vec![(5, Some(8), Some(2023))],
            ),
            (
                "What happened on May 8th, 2023?",
                vec![(5, Some(8), Some(2023))],
            ),
            ("Who called on the 3rd of July?", vec![(7, Some(3), None)]),
            (
                "What did we do in march and APRIL?",
                vec![(3, None, None), (4, None, None)],
            ),
            (
                "May I ask what you did in June 2023?",
                vec![(6, None, Some(2023))],
            ),
            ("Where were they in early May?", vec![(5, None, None)]),
            ("Who was born on 30 February?", vec![(2, Some(30), None)]),
            (
                "What did we plan for December 2024?",
                vec![(12, None, Some(2024))],
            ),
            ("Did the Mayday call reach the ferry?", vec![]),
            ("Is there a date here?", vec![]),
        ] {
            assert_eq!(named_periods(query), want, "{query}");
        }
    }

    fn day(date: &str) -> Option<DateTime<Utc>> {
        Some(format!("{date}T12:00:00Z").parse().unwrap())
    }

    fn dated() -> ConversationIndex {
        let mut index = build(vec![
            ConversationRow {
                key: "may22",
                conversation: Some("a"),
                at: day("2022-05-08"),
                text: "Ana: We went hiking by the lake.",
            },
            ConversationRow {
                key: "may23",
                conversation: Some("b"),
                at: day("2023-05-08"),
                text: "Ana: We went hiking in the hills.",
            },
            ConversationRow {
                key: "june",
                conversation: Some("c"),
                at: day("2023-06-10"),
                text: "Ana: We went hiking again, finally.",
            },
            ConversationRow {
                key: "late",
                conversation: Some("c"),
                at: day("2023-06-10"),
                text: "Ben: The ferry was late.",
            },
            ConversationRow {
                key: "untimed",
                conversation: None,
                at: None,
                text: "Ana: Hiking in May is the best.",
            },
        ]);
        index.set_date_cue(true);
        index
    }

    fn raised(index: &ConversationIndex, query: &str) -> Vec<String> {
        let found = index.search(query, usize::MAX, usize::MAX).unwrap();
        found
            .into_iter()
            .filter(|m| m.date > 0.0)
            .map(|m| m.key)
            .collect()
    }

    #[test]
    fn a_named_period_raises_what_was_saved_within_it() {
        let index = dated();
        assert_eq!(
            raised(&index, "When did Ana go hiking on 8 May 2023?"),
            ["may23"]
        );
        let mut every_year = raised(&index, "Where did Ana go hiking on May 8?");
        every_year.sort();
        assert_eq!(every_year, ["may22", "may23"]);
        assert_eq!(raised(&index, "Who went hiking in June?"), ["june"]);
        assert_eq!(keys(&index, "Who went hiking in June?", 1), ["june"]);
        // A raise scales a match. It never selects a message on its own.
        assert!(part(&index, "Who went hiking in June?", "late").is_none());
        assert!(raised(&index, "Who went hiking in July?").is_empty());
        assert!(raised(&index, "May I ask who went hiking?").is_empty());
    }

    #[test]
    fn without_a_named_period_the_date_cue_changes_nothing() {
        let on = dated();
        let mut off = on.clone();
        off.set_date_cue(false);
        let bits = |index: &ConversationIndex, query: &str| -> Vec<(String, [u64; 6])> {
            let found = index.search(query, usize::MAX, usize::MAX).unwrap();
            found
                .into_iter()
                .map(|m| {
                    let parts = [
                        m.own,
                        m.meaning,
                        m.speaker,
                        m.date,
                        m.nearby,
                        m.conversation,
                    ];
                    (m.key, parts.map(f64::to_bits))
                })
                .collect()
        };
        for query in [
            "Who went hiking?",
            "Was the ferry late?",
            "When did Ana go hiking in July?",
            "May I ask who went hiking?",
            "Did Ben mention the lake on 31 June?",
        ] {
            assert_eq!(bits(&on, query), bits(&off, query), "{query}");
        }
        assert_ne!(
            bits(&on, "Who went hiking in June?"),
            bits(&off, "Who went hiking in June?")
        );
    }

    #[test]
    fn a_short_reply_borrows_from_the_question_before_it() {
        let index = build(vec![
            row("ask", "trip", 0, "When does the Lisbon ferry leave?"),
            row("reply", "trip", 1, "Friday at nine."),
            row("other", "work", 0, "Friday at nine works for the review."),
        ]);
        assert_eq!(keys(&index, "Lisbon ferry", 3), ["ask", "reply"]);
        let reply = part(&index, "Lisbon ferry", "reply").unwrap();
        assert_eq!(reply.own, 0.0);
        assert!(reply.nearby > 0.0 && reply.conversation > 0.0);
        assert!((part(&index, "Lisbon ferry", "ask").unwrap().own - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_long_neighbor_borrows_much_less_than_a_short_one() {
        let essay = "Consider the weather and pack light. ".repeat(60);
        let rows = |reply| {
            vec![
                row("ask", "trip", 0, "When does the Lisbon ferry leave?"),
                row("reply", "trip", 1, reply),
            ]
        };
        let nearby = |reply| {
            part(&build(rows(reply)), "Lisbon ferry", "reply")
                .unwrap()
                .nearby
        };
        assert!(nearby("Friday at nine.") > 20.0 * nearby(&essay));
    }

    #[test]
    fn the_conversation_breaks_a_tie_between_equal_messages() {
        let index = build(vec![
            row("a", "garden", 0, "It arrived on Tuesday."),
            row("pad1", "garden", 1, "Fine."),
            row("pad2", "garden", 2, "Good."),
            row("pad3", "garden", 3, "Right."),
            row("b", "kayak", 0, "It arrived on Tuesday."),
            row("pad4", "kayak", 1, "Fine."),
            row("pad5", "kayak", 2, "Good."),
            row("boat", "kayak", 3, "The kayak is blue."),
        ]);
        assert_eq!(keys(&index, "arrived Tuesday kayak", 2)[0], "b");
        let ranks = index.conversations("arrived Tuesday kayak", 5).unwrap();
        assert_eq!(ranks[0].conversation, "kayak");
    }

    #[test]
    fn unknown_order_and_separate_conversations_share_nothing() {
        for rows in [
            // Two messages in the same second.
            vec![row("hit", "x", 0, "cobalt"), row("near", "x", 0, "yes")],
            // Different conversations.
            vec![row("hit", "x", 0, "cobalt"), row("near", "y", 1, "yes")],
            // No conversation at all.
            vec![row("hit", "", 0, "cobalt"), row("near", "", 1, "yes")],
        ] {
            assert_eq!(keys(&build(rows), "cobalt", 5), ["hit"]);
        }
        let mut undated = row("near", "x", 1, "yes");
        undated.at = None;
        let index = build(vec![row("hit", "x", 0, "cobalt"), undated]);
        assert_eq!(keys(&index, "cobalt", 5), ["hit"]);
    }

    #[test]
    fn evidence_reaches_two_places_but_not_past_an_ambiguous_message() {
        let chain = |tie: bool| {
            build(vec![
                row("hit", "x", 0, "cobalt"),
                row("one", "x", 1, "yes"),
                row("two", "x", if tie { 1 } else { 2 }, "okay"),
                row("three", "x", 3, "fine"),
            ])
        };
        assert_eq!(keys(&chain(false), "cobalt", 9), ["hit", "one", "two"]);
        assert_eq!(keys(&chain(true), "cobalt", 9), ["hit"]);
    }

    #[test]
    fn limits_skip_what_does_not_fit_and_row_order_is_irrelevant() {
        let rows = || {
            vec![
                row("long", "", 0, "cobalt cobalt cobalt shipment ledger"),
                row("short", "", 1, "cobalt pin"),
                row("none", "", 2, "unrelated"),
            ]
        };
        let index = build(rows());
        let fits = index.search("cobalt", 5, "cobalt pin".len() + 1).unwrap();
        assert_eq!(fits.len(), 1);
        assert_eq!(fits[0].key, "short");
        assert!(index.search("cobalt", 0, 99).unwrap().is_empty());
        assert!(index.search("cobalt", 9, 0).unwrap().is_empty());
        assert!(index.search("zirconium", 9, 99).unwrap().is_empty());
        assert!(index.search(" ?! ", 9, 99).unwrap().is_empty());
        let mut reversed = rows();
        reversed.reverse();
        assert_eq!(
            build(reversed).search("cobalt", 5, 999).unwrap(),
            index.search("cobalt", 5, 999).unwrap()
        );
        assert!(build(Vec::new())
            .search("cobalt", 5, 999)
            .unwrap()
            .is_empty());
        let twice = vec![row("k", "", 0, "a"), row("k", "", 1, "b")];
        assert!(ConversationIndex::build_scoped(twice, Visibility::Private).is_err());
    }

    /// Everything the index holds, with slots replaced by message keys.
    type Contents = Vec<(String, Vec<(String, u32)>)>;
    fn contents(index: &ConversationIndex) -> Contents {
        let name = |list: &Vec<Posting>| {
            assert!(list.windows(2).all(|p| p[0].slot < p[1].slot));
            let key = |p: &Posting| index.messages[index.places[p.slot as usize]].key.clone();
            let mut named: Vec<_> = list.iter().map(|p| (key(p), p.count)).collect();
            named.sort();
            named
        };
        let words = index.words.iter().map(|(w, list)| (w.clone(), name(list)));
        let grams = index
            .grams
            .iter()
            .map(|(g, list)| (format!("{g:?}"), name(list)));
        let mut all: Vec<_> = words.chain(grams).collect();
        all.sort();
        all
    }

    /// A stand-in model: how often each letter occurs.
    fn letters(texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        let count = |text: &str| {
            let mut vector = vec![0.0; 26];
            let letters = text.bytes().map(|b| b.to_ascii_lowercase());
            for b in letters.filter(u8::is_ascii_lowercase) {
                vector[usize::from(b - b'a')] += 1.0;
            }
            vector
        };
        Ok(texts.iter().map(|text| count(text)).collect())
    }

    fn assert_fresh(index: &ConversationIndex, rows: Vec<ConversationRow<'_>>) {
        let mut fresh = ConversationIndex::empty(Visibility::Private, index.embedder.clone());
        fresh.update(rows).unwrap();
        assert_eq!(contents(index), contents(&fresh));
        for query in [
            "cobalt ferry",
            "Who moved the ledger?",
            "What did you say about Lisbon?",
            "Has Ana reviewed the harbor?",
        ] {
            let all = |i: &ConversationIndex| i.search(query, usize::MAX, usize::MAX).unwrap();
            // Bit for bit, including the order of ties.
            assert_eq!(all(index), all(&fresh), "{query}");
            assert_eq!(
                index.conversations(query, 99).unwrap(),
                fresh.conversations(query, 99).unwrap()
            );
        }
    }

    #[test]
    fn any_sequence_of_updates_equals_a_fresh_build() {
        const WORDS: [&str; 12] = [
            "cobalt", "ferry", "ferries", "ledger", "moved", "review", "harbor", "my", "yes", "I",
            "reviewed", "Lisbon",
        ];
        let mut seed = 421_u64;
        let mut pick = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as usize
        };
        // Key, conversation, second (None when undated) and text.
        type Record = (String, String, Option<i64>, String);
        let mut live: Vec<Record> = Vec::new();
        let mut index = ConversationIndex::empty(Visibility::Private, Some(Arc::new(letters)));
        let mut seen = ConversationChanges::default();
        for step in 0..400 {
            for _ in 0..=pick(3) {
                let said_by = ["", "", "User: ", "Assistant: ", "Ana Reis: "][pick(5)];
                let text = (0..1 + pick(9)).map(|_| WORDS[pick(12)]);
                let text = said_by.to_owned() + &text.collect::<Vec<_>>().join(" ");
                let talk = ["", "dock", "office", "quay"][pick(4)].to_owned();
                // Few distinct times, so that ties come and go.
                let second = (pick(9) > 0).then(|| pick(30) as i64);
                let i = (!live.is_empty()).then(|| pick(live.len() as u64));
                match (pick(7), i) {
                    (0, Some(i)) => live[i].3 = text,
                    (1, Some(i)) => live[i].2 = second,
                    (2, Some(i)) => live[i].1 = talk,
                    (3, Some(i)) => drop(live.remove(i)),
                    (4, Some(_)) if pick(12) == 0 => live.clear(),
                    _ => live.push((
                        format!("{:02}-{step}-{}", pick(90), live.len()),
                        talk,
                        second,
                        text,
                    )),
                }
            }
            let rows = || {
                let rows = live
                    .iter()
                    .map(|(key, talk, second, text)| ConversationRow {
                        key,
                        conversation: Some(talk),
                        at: second.and_then(at),
                        text,
                    });
                rows.collect::<Vec<_>>()
            };
            let before = index.messages.len();
            let changes = index.update(rows()).unwrap();
            assert_eq!(changes.kept + changes.added, live.len());
            assert_eq!(changes.kept + changes.removed, before);
            seen.added += changes.added;
            seen.removed += changes.removed;
            seen.kept += changes.kept;
            assert_fresh(&index, rows());
        }
        assert!(
            seen.removed > 100 && seen.kept > 10 * seen.added,
            "{seen:?}"
        );
    }

    #[test]
    fn who_said_it_counts() {
        let first = |index: &ConversationIndex, query| keys(index, query, 1).remove(0);
        // An assistant chat: the question is about the user unless it says "you".
        let chat = build(vec![
            row("hers", "c", 0, "User: A quiet mystery novel suits me."),
            row("pad", "c", 1, "User: Fine."),
            row("pad2", "c", 2, "User: Good."),
            row("its", "c", 3, "Assistant: A quiet mystery novel it is."),
        ]);
        assert_eq!(
            first(&chat, "Can you suggest a quiet mystery novel?"),
            "hers"
        );
        assert_eq!(
            first(&chat, "Which quiet mystery novel did you suggest?"),
            "its"
        );

        let asked = "Which quiet mystery novel did you suggest to the user?";
        assert_eq!(first(&chat, asked), "its", "a role is not a name");

        // A chat between people: the question may name one of them.
        let talk = build(vec![
            row("ana", "t", 0, "Ana Reis: I love the harbor ferry."),
            row("pad", "t", 1, "Ben: Fine."),
            row("pad2", "t", 2, "Ana Reis: Good."),
            row("ben", "t", 3, "Ben: I love the harbor ferry."),
        ]);
        assert_eq!(first(&talk, "Does Ana love the harbor ferry?"), "ana");
        assert_eq!(first(&talk, "Does Ben love the harbor ferry?"), "ben");
        let parts = part(&talk, "Does Ben love the harbor ferry?", "ana").unwrap();
        assert_eq!(parts.speaker, 0.0);

        // Plain notes: speaking in the first person is the only hint.
        let notes = build(vec![
            row("fact", "", 0, "Sushi Ko is the best place on Pine Street."),
            row("mine", "", 1, "Sushi Ko is my best place on Pine Street."),
        ]);
        assert_eq!(first(&notes, "best place Sushi Ko"), "mine");
        let parts = part(&notes, "best place Sushi Ko", "fact").unwrap();
        assert_eq!((parts.speaker, parts.meaning), (0.0, 0.0));
        let mut off = notes.clone();
        off.set_speaker_cue(false);
        let parts = part(&off, "best place Sushi Ko", "mine").unwrap();
        assert_eq!(parts.speaker, 0.0);
        // It never selects a message on its own.
        assert!(keys(&notes, "kayak", 9).is_empty());
    }

    #[test]
    fn labels_and_questions_to_the_other_side_are_recognized() {
        for (text, want) in [
            ("Ana Reis: Yes.", vec!["ana", "reis"]),
            ("Dr. O'Neil: Yes.", vec!["dr", "o", "neil"]),
            ("user: hi", vec!["user"]),
            ("one more thing: pack light", vec![]),
            ("See https://example.com: it works", vec![]),
            ("The plan, in short: go", vec![]),
            ("No label here.", vec![]),
            (": empty", vec![]),
        ] {
            assert_eq!(label(text), want, "{text}");
        }
        for (query, want) in [
            ("What did you recommend?", true),
            ("What was your second idea?", true),
            ("Can you recommend a book?", false),
            ("What do you know about my sister?", false),
            ("Where did I park?", false),
        ] {
            let words: Vec<_> = lowercase_words(query).collect();
            assert_eq!(addresses_reader(&words), want, "{query}");
        }
    }

    #[test]
    fn a_callers_vectors_add_meaning_and_are_asked_for_once() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        let (asked, broken) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (count, mode) = (asked.clone(), broken.clone());
        let model = move |texts: &[&str]| {
            count.fetch_add(texts.len(), Relaxed);
            let about_sea = |t: &str| ["ferry", "boat"].iter().any(|w| t.contains(w));
            let vector = |t: &&str| vec![f32::from(u8::from(about_sea(t))), 0.0];
            let mut found: Vec<_> = texts.iter().map(vector).collect();
            match mode.load(Relaxed) {
                1 => anyhow::bail!("the model is offline"),
                2 => drop(found.pop()),
                3 => found[0].push(1.0),
                4 => found[0][0] = f32::NAN,
                _ => {}
            }
            Ok(found)
        };
        let mut index = ConversationIndex::empty(Visibility::Private, Some(Arc::new(model)));
        let first = || {
            vec![
                row("a", "", 0, "The boat was late."),
                row("b", "", 1, "Rent is due."),
            ]
        };
        index.update(first()).unwrap();
        assert_eq!(asked.load(Relaxed), 2);
        // No word in common, and no match for the unrelated message.
        assert_eq!(keys(&index, "ferry", 9), ["a"]);
        let a = part(&index, "ferry", "a").unwrap();
        assert_eq!((a.own, a.meaning), (0.0, 1.0));
        assert!(keys(&build(first()), "ferry", 9).is_empty());

        let more = || {
            let mut rows = first();
            rows.push(row("c", "", 2, "Another boat."));
            rows
        };
        for mode in 1..=4 {
            broken.store(mode, Relaxed);
            assert!(index.update(more()).is_err(), "{mode}");
            assert!(index.search("ferry", 9, 99).is_err(), "{mode}");
        }
        broken.store(0, Relaxed);
        assert_eq!(keys(&index, "ferry", 9), ["a"]);
        asked.store(0, Relaxed);
        index.update(more()).unwrap();
        assert_eq!(asked.load(Relaxed), 1);
        assert_eq!(keys(&index, "ferry", 9), ["a", "c"]);
    }

    #[test]
    fn an_update_reads_only_what_changed_and_a_failed_one_changes_nothing() {
        let first = || row("a", "x", 0, "cobalt shipment");
        let mut index = build(vec![first(), row("b", "x", 1, "yes")]);
        // A message in the same second makes the order around it unknown.
        let tie = || {
            vec![
                first(),
                row("b", "x", 1, "yes"),
                row("c", "x", 0, "vermilion"),
            ]
        };
        assert_eq!(keys(&index, "cobalt", 9), ["a", "b"]);
        let changes = index.update(tie()).unwrap();
        assert_eq!((changes.added, changes.removed, changes.kept), (1, 0, 2));
        assert_eq!(keys(&index, "cobalt", 9), ["a"]);

        let before = contents(&index);
        let twice = vec![first(), row("z", "x", 2, "new"), row("z", "x", 3, "words")];
        assert!(index.update(twice).is_err());
        assert_eq!(contents(&index), before);
        assert_eq!(keys(&index, "vermilion", 9), ["c"]);

        let changes = index
            .update(vec![first(), row("b", "x", 1, "yes")])
            .unwrap();
        assert_eq!((changes.added, changes.removed, changes.kept), (0, 1, 2));
        assert!(contents(&index)
            .iter()
            .all(|(term, _)| !term.contains("vermil")));
        assert!(!index.grams.contains_key(&['v', 'e', 'r', 'm']));
    }

    #[test]
    fn a_question_of_function_words_still_searches() {
        assert_eq!(content_words("What is the US ferry?"), "US ferry");
        assert_eq!(content_words("What was that?"), "What was that");
    }
}
