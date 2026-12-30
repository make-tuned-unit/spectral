//! Rank messages by their own match, who said them, their neighbors and their
//! conversation. The rule has no model, training data or settings for a
//! particular corpus. A caller who runs a local model can add its vectors.
use super::{
    bm25, grams, idf, is_function_word, ordered_doc_terms, query_terms, stem_batch, GramMap,
    BM25_LIMIT,
};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use spectral_core::cognitive::CognitiveProfile;
use spectral_core::lexicon::{
    all_target_terms, expand_query_terms, morphology_variants, ExpansionKind,
};
use spectral_core::text::split_label;
use spectral_core::visibility::Visibility;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

mod postings;
use postings::{Counts, Ends, Postings};

mod vectors;
use vectors::{DebiasBasis, VectorTiles, MAX_DEBIAS_COMPONENTS};

mod exchange;
pub use exchange::{
    ClarificationWitness, ExchangeBm25, ExchangeBm25Cue, ExchangeCue, ExchangeDetail, ExchangeHit,
    ExchangeSimilarity, FollowUpWitness, OperationCue,
};

/// Query-local tokenization shared by Harmony's independent probes. It never
/// holds corpus data, results, or visibility decisions. Build one per request.
pub struct ConversationQuery<'a> {
    text: &'a str,
    tokens: std::cell::OnceCell<QueryTokens>,
    periods: std::cell::OnceCell<Vec<NamedPeriod>>,
    direct_only: bool,
    disputed: Option<&'a HashSet<String>>,
    operation: Option<&'a OperationCue>,
    prefer_details: bool,
    prefer_clarifications: bool,
    prefer_tool_followups: bool,
    prefer_exchange_bm25: bool,
    vector_debias_components: usize,
}

type NamedPeriod = (u32, Option<u32>, Option<i32>);

struct QueryTokens {
    content: String,
    terms: Vec<(String, usize)>,
}

impl QueryTokens {
    fn contains(&self, stem: &str) -> bool {
        // query_terms groups by term in SQLite BINARY order.
        self.terms
            .binary_search_by(|(t, _)| t.as_str().cmp(stem))
            .is_ok()
    }
}

impl<'a> ConversationQuery<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            tokens: std::cell::OnceCell::new(),
            periods: std::cell::OnceCell::new(),
            direct_only: false,
            disputed: None,
            operation: None,
            prefer_details: false,
            prefer_clarifications: false,
            prefer_tool_followups: false,
            prefer_exchange_bm25: false,
            vector_debias_components: 0,
        }
    }

    /// Prefer an already matching exchange if a reply repeats words
    /// first introduced in its prompt. This bounded adjustment applies
    /// only to exchange search and never generates a candidate.
    pub fn with_echoed_details(mut self) -> Self {
        self.prefer_details = true;
        self
    }

    /// Follow a single ordered `user -> assistant -> user` clarification
    /// inside one visible uninterrupted episode when the assistant asks for
    /// a matching field cue and the answering user turn provides independent
    /// evidence. Opt-in; off by default.
    pub fn with_clarifications(mut self) -> Self {
        self.prefer_clarifications = true;
        self
    }

    /// Follow a single backward post-tool follow-up link
    /// (`u_prev -> [replies ending in Tool] -> u_follow`) inside one visible
    /// uninterrupted episode when `u_follow` explicitly acknowledges the prior
    /// tool output and asks for a summary or continuation. Opt-in; off by default.
    pub fn with_tool_followups(mut self) -> Self {
        self.prefer_tool_followups = true;
        self
    }

    /// Blend a complementary fielded exchange BM25F channel (prompt + length-
    /// normalized sum of visible replies) with the recurrence channel when
    /// scoring exchanges. Recovers rare reply-only and tool-only terms with
    /// complete per-reply provenance. Opt-in; off by default.
    pub fn with_exchange_bm25(mut self) -> Self {
        self.prefer_exchange_bm25 = true;
        self
    }

    /// Project out the top `components` (`0..=3`) corpus-anisotropy directions
    /// (All-but-the-Top) strictly over visible, non-rejected exchange vectors
    /// in this snapshot before computing exchange vector similarity. Uses the
    /// same single query embedding pass; zero effect when `0` (the default).
    pub fn with_vector_debias(mut self, components: usize) -> Self {
        self.vector_debias_components = components.min(MAX_DEBIAS_COMPONENTS);
        self
    }

    /// Add lexical hints to the exchange reader only. The query text,
    /// its vector and the direct and neighboring probes stay unchanged.
    pub fn with_operation(mut self, cue: &'a OperationCue) -> Self {
        self.operation = Some(cue);
        self
    }

    /// Keep conversation-wide and neighbor evidence out of the lexical
    /// pool when another probe must account for each contributing reply.
    pub fn direct_only(mut self) -> Self {
        self.direct_only = true;
        self
    }

    /// A disputed source keeps its own match but cannot lend it to
    /// another message through adjacency or episode term counts.
    pub fn without_donors(mut self, disputed: &'a HashSet<String>) -> Self {
        self.disputed = Some(disputed);
        self
    }

    fn named(&self) -> &[NamedPeriod] {
        self.periods.get_or_init(|| named_periods(self.text))
    }

    fn tokens(&self) -> anyhow::Result<&QueryTokens> {
        if let Some(tokens) = self.tokens.get() {
            return Ok(tokens);
        }
        // Keep empty-index, zero-budget and inactive probes free of FTS work.
        let content = content_words(self.text);
        let terms = query_terms(&content)?;
        Ok(self.tokens.get_or_init(|| QueryTokens { content, terms }))
    }
}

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

/// Which evidence to spend the message budget on. Speaker labels describe
/// content only. They never confer authority or expand the authorized index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EvidenceSelection {
    /// Preserve occurrences, including identical messages at different times.
    #[default]
    All,
    /// One occurrence of each distinct message body including its label.
    Distinct,
    /// Distinct messages explicitly labeled User or Human.
    UserMessages,
    /// Distinct messages explicitly labeled Tool.
    ToolResults,
}

impl EvidenceSelection {
    fn accepts(self, slot: &Slot) -> bool {
        match self {
            Self::All | Self::Distinct => true,
            Self::UserMessages => slot.role == Some(Self::UserMessages),
            Self::ToolResults => slot.role == Some(Self::ToolResults),
        }
    }

    // Use only the explicit, single-token transcript prefix. A prose mention
    // or a speaker name containing "user" is not a labeled source.
    fn role(text: &str) -> Option<Self> {
        let (label, _) = split_label(text)?;
        if label.eq_ignore_ascii_case("user") || label.eq_ignore_ascii_case("human") {
            Some(Self::UserMessages)
        } else if label.eq_ignore_ascii_case("tool") {
            Some(Self::ToolResults)
        } else {
            None
        }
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

/// Bitflags for relative date expressions resolved against a message's
/// observation day when `event_date_cue` is enabled.
const REL_YESTERDAY: u8 = 1 << 0;
const REL_TOMORROW: u8 = 1 << 1;
const REL_LAST_MONTH: u8 = 1 << 2;
const REL_NEXT_MONTH: u8 = 1 << 3;

/// A [ConversationRow] whose text may already be indexed.
pub(crate) struct KnownRow<'a> {
    pub key: &'a str,
    pub conversation: Option<&'a str>,
    pub at: Option<DateTime<Utc>>,
    pub body: Body<'a>,
    /// Optional precomputed embedding vector (e.g. from the persistent
    /// `memory_vectors` cache), avoiding a redundant `Embedder::embed` call.
    pub vector: Option<Vec<f32>>,
}

/// What a row says, or the BLAKE3 digest of the text the index holds for it.
#[derive(Clone, Copy)]
pub(crate) enum Body<'a> {
    Text(&'a str),
    Held(blake3::Hash),
}

impl<'a> Body<'a> {
    fn digest(self) -> blake3::Hash {
        match self {
            Self::Text(text) => blake3::hash(text.as_bytes()),
            Self::Held(digest) => digest,
        }
    }

    fn text(self) -> Option<&'a str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Held(_) => None,
        }
    }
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

/// One cross-memory Shazam-style temporal landmark constellation hit: two
/// distinct query landmarks landed on separate turns within the same episode
/// inside a bounded temporal/turn window (bridging beyond ±2 `nearby`).
#[derive(Clone, Debug, PartialEq)]
pub struct ConstellationHit {
    pub key: String,
    /// Normalized constellation score in `(0.0, 1.0]`.
    pub score: f64,
    /// Landmark matched on this turn.
    pub anchor_term: String,
    /// Distinct query landmark matched on the paired turn.
    pub target_term: String,
    /// Key of the paired turn forming the strongest constellation witness.
    pub partner_key: String,
    /// Turn distance between the paired turns in reading order.
    pub turn_gap: usize,
    pub same_episode: bool,
}

/// How an ACR structural bridge candidate was discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcrBridgeKind {
    /// Discovered in a DIFFERENT conversation via rare high-IDF unigram or
    /// bigram bridging landmarks extracted from top lexical seeds.
    CrossSessionBridge,
    /// A graph source linked directly by the current content digest.
    GraphDocument,
    /// Discovered via brain-local episodic PMI co-occurrence across the
    /// query's top lexical seeds (zero external model, learned strictly from
    /// this brain's visible history).
    DistributionalPmi,
    /// Mid-range same-episode turn (`3..=max_episode_gap` turns from a top seed),
    /// intended to be strictly gated by cognitive spectrogram resonance.
    EpisodeMidRange { turn_gap: usize },
}

/// One candidate discovered by Resonance-Gated ACR structural probing.
#[derive(Clone, Debug, PartialEq)]
pub struct AcrBridgeHit {
    pub key: String,
    /// Normalized structural bridge strength in `(0.0, 1.0]`.
    pub score: f64,
    /// Rare bridging terms that linked the seed to this memory (empty for
    /// mid-range episode neighbors).
    pub bridge_terms: Vec<String>,
    /// Strongest lexical seed, or an empty string for a direct graph link.
    pub seed_key: String,
    /// Intermediate turn for a cross-session reply handoff.
    pub via_key: Option<String>,
    pub kind: AcrBridgeKind,
}

/// One candidate discovered by deterministic, zero-neural irregular-morphology
/// or directional concept-lattice query bridging.
#[derive(Clone, Debug, PartialEq)]
pub struct ConceptBridgeHit {
    pub key: String,
    /// Normalized bridge confidence in `(0.0, 1.0]`.
    pub score: f64,
    /// Original query term that triggered the bridge.
    pub query_term: String,
    /// Concrete stemmed target term matched on this memory.
    pub matched_term: String,
    /// True for exact irregular morphology (`bought <-> buy`); false for a
    /// directional general-concept -> instance bridge (`pet -> dog`).
    pub is_morphology: bool,
}

/// Per-candidate query-facet coverage bitmasks for zero-model submodular
/// multi-facet reranking and cross-turn episode harmonic synergy.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryFacetCoverage {
    /// IDF weight of each distinctive query content facet (at most 16 bits).
    pub facet_idfs: Vec<f64>,
    /// Bitmask of query content facets matched by each candidate (aligned with `keys`).
    pub candidate_masks: Vec<u32>,
}

/// What tokenizing a message produced, plus its placement inside its
/// conversation. A message keeps its slot while its text is unchanged, and
/// postings name slots directly so small updates touch only affected
/// conversations instead of laying out the whole corpus again.
#[derive(Clone)]
#[cfg_attr(test, derive(PartialEq))]
struct Slot {
    key: Arc<str>,
    digest: blake3::Hash,
    /// Length of the text in UTF-8 bytes.
    bytes: usize,
    words: u64,
    grams: u64,
    /// Words of the leading speaker label, or nothing.
    speaker_words: Vec<String>,
    role: Option<EvidenceSelection>,
    /// An explicit reply or tool label. Unknown prose breaks an exchange.
    reply_label: Option<exchange::Reply>,
    /// Index into `speakers`.
    speaker: Option<usize>,
    /// How often the message says "I", "me", "my", "mine" or "myself".
    first_person: usize,
    /// Index into `convs`.
    conv: usize,
    /// Position inside `convs[conv].slots`.
    pos: usize,
    /// Its observation time, if it has one.
    at: Option<DateTime<Utc>>,
    /// The UTC day of its observation time, if it has one.
    day: Option<NaiveDate>,
    /// Explicit `(month, day, year)` periods mentioned in the text itself.
    mentioned_periods: Vec<(u32, Option<u32>, Option<i32>)>,
    /// Relative date markers (`yesterday`/`tomorrow`/`last month`/`next month`)
    /// resolved against `day` when `event_date_cue` is enabled.
    relative_dates: u8,
    /// Both this message and the previous one in the same conversation have
    /// an unambiguous position.
    follows: bool,
    /// Compact ingest-time dialogue act flags for opt-in clarification links.
    dialogue_flags: u8,
    /// Precomputed compact cognitive spectrography signature (36 bytes, Copy).
    profile: CognitiveProfile,
}

impl Slot {
    /// A message as its own text describes it, still without [Self::count].
    /// The caller places it.
    fn read(key: &str, text: &str, words: &mut exchange::Words) -> Self {
        Self {
            key: Arc::from(key),
            digest: blake3::hash(text.as_bytes()),
            bytes: text.len(),
            words: 0,
            grams: 0,
            speaker_words: label(text),
            role: EvidenceSelection::role(text),
            reply_label: exchange::Reply::parse(text),
            speaker: None,
            first_person: 0,
            conv: 0,
            pos: 0,
            at: None,
            day: None,
            mentioned_periods: Vec::new(),
            relative_dates: 0,
            follows: false,
            dialogue_flags: exchange::dialogue_flags(text, words),
            profile: CognitiveProfile::from_text(text),
        }
    }

    /// Add what the words of its text come to.
    fn count(&mut self, text: &str, counts: Counts) {
        self.words = counts.words;
        self.grams = counts.grams;
        self.first_person = counts.first_person;
        if counts.may_name_date {
            (self.mentioned_periods, self.relative_dates) = extract_event_dates(text);
        }
    }
}

/// A slot for the key and text of each new message, not placed yet, and the
/// posting lists of their words. Two more threads may help with much text,
/// one build at a time. The result does not depend on them.
fn read_messages(messages: &[(&str, &str)]) -> anyhow::Result<(Vec<Slot>, Postings)> {
    const MUCH: usize = 1 << 20;
    static HELPERS: Mutex<()> = Mutex::new(());
    let bytes: usize = messages.iter().map(|(_, text)| text.len()).sum();
    let lease = (bytes >= MUCH).then(|| HELPERS.try_lock().ok()).flatten();
    let threads = lease.as_ref().map_or(1, |_| {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(3))
    });
    read_messages_on(threads, messages)
}

fn read_messages_on(
    threads: usize,
    messages: &[(&str, &str)],
) -> anyhow::Result<(Vec<Slot>, Postings)> {
    const PART: usize = 64;
    let mut slots = Vec::<Option<Slot>>::new();
    slots.resize_with(messages.len(), || None);
    let parts = Mutex::new(messages.chunks(PART).zip(slots.chunks_mut(PART)));
    let next = || parts.lock().expect("only takes a part").next();
    let read = || {
        let mut words = exchange::Words::default();
        while let Some((messages, slots)) = next() {
            for ((key, text), slot) in messages.iter().zip(slots) {
                *slot = Some(Slot::read(key, text, &mut words));
            }
        }
    };
    let postings = std::thread::scope(|scope| {
        for _ in 1..threads {
            // What a helper that cannot start leaves is read below.
            let _ = std::thread::Builder::new().spawn_scoped(scope, read);
        }
        let texts: Vec<_> = messages.iter().map(|&(_, text)| text).collect();
        let postings = Postings::of(&texts);
        read();
        postings
    })?;
    drop(parts);
    let slots = slots.into_iter().zip(messages).zip(&postings.counts);
    let slots = slots.map(|((slot, (_, text)), &counts)| {
        let mut slot = slot.expect("every part was read");
        slot.count(text, counts);
        slot
    });
    Ok((slots.collect(), postings))
}

#[derive(Clone)]
struct Conv {
    /// `None` for an unfiled singleton message, `Some(id)` for a named episode.
    id: Option<String>,
    /// Active slots in reading order: `(at, key)`.
    slots: Vec<u32>,
    /// Exact integer sum of `slot.words` across `slots`.
    words: u64,
    /// Exact integer sum of `slot.grams` across `slots`.
    grams: u64,
    /// Number of messages in this conversation whose speaker is a user role.
    user_count: usize,
    /// Number of messages in this conversation carrying a leading speaker label.
    labeled_count: usize,
}

#[derive(Clone, Copy)]
struct Posting {
    slot: u32,
    count: u32,
}

/// The part of a [Slot] that the speaker cue needs. Every question reads it
/// for every matching message, so it stays out of the large record.
#[derive(Clone, Copy, Default)]
struct Voice {
    /// One more than the index into `speakers`. Zero without a label.
    speaker: u32,
    first_person: u32,
}

impl Voice {
    fn of(slot: &Slot) -> Self {
        Self {
            speaker: slot.speaker.map_or(0, |id| id as u32 + 1),
            first_person: slot.first_person as u32,
        }
    }
}

/// What [ConversationIndex::update] did. An edited message counts as one
/// removed and one added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConversationChanges {
    pub added: usize,
    pub removed: usize,
    pub kept: usize,
}

/// [bm25] of the short messages and low counts that make up nearly every
/// posting list, worked out once per question. An entry is what `bm25` itself
/// returns, so looking it up and calling it agree to the last bit.
struct Impacts {
    mean: f64,
    /// `COUNTS` values for each length, or nothing for a short question.
    table: Vec<f64>,
}

impl Impacts {
    const COUNTS: usize = 4;
    const LENGTHS: usize = 2048;

    /// `postings` is how many of them the question will visit.
    fn new(lengths: &[u32], mean: f64, postings: usize) -> Self {
        let mut table = Vec::new();
        let worth = |covered: usize| postings >= 8 * Self::COUNTS * covered;
        // Do not read every length for a question that visits few messages.
        if !worth(16) {
            return Self { mean, table };
        }
        let longest = lengths.iter().copied().max().unwrap_or(0) as usize;
        let covered = (longest + 1).min(Self::LENGTHS);
        if worth(covered) {
            table.reserve_exact(Self::COUNTS * covered);
            for length in 0..covered {
                let relative = length as f64 / mean;
                table.extend((1..=Self::COUNTS).map(|count| bm25(count, relative)));
            }
        }
        Self { mean, table }
    }

    #[inline]
    fn get(&self, count: u32, length: u32) -> f64 {
        let column = (count as usize).wrapping_sub(1);
        if column < Self::COUNTS {
            if let Some(&known) = self.table.get(length as usize * Self::COUNTS + column) {
                return known;
            }
        }
        bm25(count as usize, f64::from(length) / self.mean)
    }
}

/// Own and whole-conversation scores before combining them.
struct Scores {
    messages: Vec<f64>,
    conversations: Vec<f64>,
    /// One term's count in each conversation. Zero between terms.
    totals: Vec<usize>,
    /// Room for every conversation and one more write.
    seen: Vec<usize>,
}

impl Scores {
    fn new(slots: usize, convs: usize) -> Self {
        Self {
            messages: vec![0.0; slots],
            conversations: vec![0.0; convs],
            totals: vec![0; convs],
            seen: vec![0; convs + 1],
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        slot_lens: &[u32],
        slot_conv: &[u32],
        conv_lens: &[u32],
        active_convs: usize,
        list: &[Posting],
        impacts: &Impacts,
        conv_mean: f64,
        asked: usize,
        disputed: &[bool],
    ) {
        let repeat = bm25(asked, 1.0);
        let weight = repeat * idf(slot_lens.len() as f64, list.len());
        let messages = &mut self.messages[..];
        // Equal lengths, so one bounds check serves all three.
        let slot_lens = &slot_lens[..messages.len()];
        let slot_conv = &slot_conv[..messages.len()];
        let mut met = 0;
        for p in list {
            let s = p.slot as usize;
            messages[s] += weight * impacts.get(p.count, slot_lens[s]);
            if !disputed.is_empty() && disputed[s] {
                continue;
            }
            let c = slot_conv[s] as usize;
            let total = &mut self.totals[c];
            // Always write, and keep it if the conversation is new. Whether
            // it is new is close to a coin toss, which a branch would guess.
            self.seen[met] = c;
            met += usize::from(*total == 0);
            *total += p.count as usize;
        }
        let seen = &self.seen[..met];
        let weight = repeat * idf(active_convs as f64, seen.len());
        for &c in seen {
            let count = std::mem::take(&mut self.totals[c]);
            self.conversations[c] += weight * bm25(count, f64::from(conv_lens[c]) / conv_mean);
        }
    }

    fn normalize(&mut self, messages: &ScoringRows, conversations: &ScoringRows) {
        messages.normalize(&mut self.messages);
        conversations.normalize(&mut self.conversations);
    }
}

/// The score arrays retain their global coordinates and corpus statistics.
/// Sparse queries only visit positions that could have nonzero evidence.
enum ScoringRows {
    All(usize),
    Selected(Vec<usize>),
}

impl ScoringRows {
    fn len(&self) -> usize {
        match self {
            Self::All(n) => *n,
            Self::Selected(ids) => ids.len(),
        }
    }

    fn visit(&self, f: impl FnMut(usize)) {
        match self {
            Self::All(n) => (0..*n).for_each(f),
            Self::Selected(ids) => ids.iter().copied().for_each(f),
        }
    }

    fn add(&self, scores: &mut [f64], more: &[f64]) {
        match self {
            Self::All(_) => scores.iter_mut().zip(more).for_each(|(s, m)| *s += m),
            Self::Selected(ids) => ids.iter().for_each(|&s| scores[s] += more[s]),
        }
    }

    fn divide(&self, scores: &mut [f64], by: f64) {
        match self {
            Self::All(_) => scores.iter_mut().for_each(|s| *s /= by),
            Self::Selected(ids) => ids.iter().for_each(|&s| scores[s] /= by),
        }
    }

    fn normalize(&self, scores: &mut [f64]) {
        match self {
            Self::All(_) => {
                normalize(scores);
            }
            Self::Selected(ids) => {
                let best = ids.iter().map(|&s| scores[s]).fold(0.0, f64::max);
                if best > 0.0 {
                    for &s in ids {
                        scores[s] /= best;
                    }
                }
            }
        }
    }
}

/// The highest score, or zero. Lanes let the compiler compare several at once.
/// The highest of a set does not depend on the order of the comparisons.
fn highest(scores: &[f64]) -> f64 {
    let mut lanes = [0.0_f64; 8];
    let chunks = scores.chunks_exact(8);
    let rest = chunks.remainder();
    for chunk in chunks {
        for (lane, &score) in lanes.iter_mut().zip(chunk) {
            *lane = lane.max(score);
        }
    }
    lanes.iter().chain(rest).copied().fold(0.0, f64::max)
}

fn normalize(scores: &mut [f64]) -> f64 {
    let best = highest(scores);
    if best > 0.0 {
        scores.iter_mut().for_each(|s| *s /= best);
    }
    best
}

struct Ranked {
    active: ScoringRows,
    own: Vec<f64>,
    meaning: Vec<f64>,
    speaker: Vec<f64>,
    date: Vec<f64>,
    nearby: Vec<f64>,
    /// Everything but the conversation's share.
    local: Vec<f64>,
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
    /// Optional model identifier for persistent `memory_vectors` caching.
    pub(crate) embedder_model_id: Option<String>,
    pub(crate) speaker_cue: bool,
    pub(crate) date_cue: bool,
    pub(crate) event_date_cue: bool,
    pub(crate) isolate_notes: bool,
    slots: Vec<Slot>,
    vectors: VectorTiles,
    /// Hot compact arrays parallel to `slots` so posting loops stay cache-dense.
    slot_words: Vec<u32>,
    slot_grams: Vec<u32>,
    slot_conv: Vec<u32>,
    slot_bytes: Vec<u32>,
    slot_follows: Vec<bool>,
    slot_voices: Vec<Voice>,
    key_to_slot: HashMap<Arc<str>, usize>,
    /// Built only when a graph query carries document provenance.
    digest_slots: OnceLock<DigestSlots>,
    exchange_layout: OnceLock<Arc<exchange::Layout>>,
    seed_cache: SeedCache,
    convs: Vec<Conv>,
    conv_words: Vec<u32>,
    conv_grams: Vec<u32>,
    named_convs: HashMap<String, usize>,
    free_convs: Vec<usize>,
    active_convs: usize,
    speakers: Vec<Vec<String>>,
    // Keep the exact stems to release them without tokenizing on removal.
    speaker_ids: HashMap<Vec<String>, (usize, Vec<String>)>,
    speaker_counts: Vec<usize>,
    free_speakers: Vec<usize>,
    /// Cached lowercased + stemmed active speaker label tokens (0 alloc per query).
    speaker_terms: HashMap<String, usize>,
    years: BTreeMap<i32, usize>,
    /// Active observation days -> refcount (O(1) min/max span & multi-month checks).
    obs_days: BTreeMap<NaiveDate, usize>,
    total_words: u64,
    total_grams: u64,
    words: HashMap<String, Vec<Posting>>,
    grams: GramMap<Vec<Posting>>,
    word_ends: Ends<String>,
    gram_ends: Ends<super::Gram>,
}

/// One message in a particular scoped index. A borrow keeps its profile,
/// episode, time, role and byte cost on the same version during fusion.
#[derive(Clone, Copy)]
pub struct IndexedMessage<'a> {
    slot: &'a Slot,
    pub episode: Option<usize>,
    pub cost: usize,
}

impl<'a> IndexedMessage<'a> {
    pub fn key(self) -> &'a str {
        &self.slot.key
    }
    pub fn profile(self) -> &'a CognitiveProfile {
        &self.slot.profile
    }
    pub fn observed_at(self) -> Option<DateTime<Utc>> {
        self.slot.at
    }
    pub fn speaker(self) -> Option<usize> {
        self.slot.speaker
    }
    pub fn evidence_digest(self, selection: EvidenceSelection) -> Option<&'a [u8; 32]> {
        selection
            .accepts(self.slot)
            .then_some(self.slot.digest.as_bytes())
    }
}

/// Text-local features only. Speaker vocabulary, frequencies, conversation
/// membership, query terms and all eligibility decisions remain live.
struct BridgeSeed {
    proper: HashSet<String>,
    terms: Vec<String>,
}

fn prepare_bridge_seeds<'a>(
    texts: impl Iterator<Item = &'a str>,
) -> anyhow::Result<Vec<Arc<BridgeSeed>>> {
    let bodies: Vec<_> = texts
        .map(|text| truncate_utf8_prefix(strip_leading_speaker(text), 1200))
        .collect();
    let tokens = ordered_doc_terms(bodies.iter().copied())?;
    Ok(bodies
        .into_iter()
        .zip(tokens)
        .map(|(body, mut terms)| {
            terms.retain(|t| t.len() >= 3 && !is_function_word(t) && !ROLES.contains(&t.as_str()));
            Arc::new(BridgeSeed {
                proper: extract_mid_sentence_proper_lowercase(body),
                terms,
            })
        })
        .collect())
}

#[derive(Default)]
struct SeedEntries {
    by_digest: HashMap<[u8; 32], Arc<BridgeSeed>>,
    fifo: VecDeque<[u8; 32]>,
}

impl SeedEntries {
    fn insert(&mut self, digest: [u8; 32], seed: Arc<BridgeSeed>) {
        // Another reader may have prepared the same seed concurrently.
        if self.by_digest.contains_key(&digest) {
            return;
        }
        if self.fifo.len() >= 512 {
            if let Some(evicted) = self.fifo.pop_front() {
                self.by_digest.remove(&evicted);
            }
        }
        self.by_digest.insert(digest, seed);
        self.fifo.push_back(digest);
    }
}

#[derive(Default)]
struct SeedCache(Mutex<SeedEntries>);

impl Clone for SeedCache {
    fn clone(&self) -> Self {
        // A copy may immediately change its clock, audience or live rows.
        Self::default()
    }
}

/// A reverse posting list per digest, including repeated occurrences.
/// One next pointer per slot keeps singleton digests allocation-free.
#[derive(Clone)]
struct DigestSlots {
    heads: HashMap<[u8; 32], u32>,
    previous: Vec<u32>,
}

impl DigestSlots {
    fn build(slots: &[Slot]) -> Self {
        let mut list = Self {
            heads: HashMap::with_capacity(slots.len()),
            previous: Vec::with_capacity(slots.len()),
        };
        list.extend(slots);
        list
    }

    fn extend(&mut self, appended: &[Slot]) {
        for slot in appended {
            // ConversationIndex limits the number of slots to u32::MAX.
            let id = self.previous.len() as u32;
            let old = self.heads.insert(*slot.digest.as_bytes(), id);
            self.previous.push(old.unwrap_or(u32::MAX));
        }
    }

    fn pop(&mut self, slot: &Slot) {
        let digest = slot.digest.as_bytes();
        match self.previous.pop().expect("indexed digest") {
            u32::MAX => self.heads.remove(digest),
            previous => self.heads.insert(*digest, previous),
        };
    }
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
            embedder_model_id: None,
            speaker_cue: true,
            date_cue: false,
            event_date_cue: false,
            isolate_notes: false,
            slots: Vec::new(),
            vectors: VectorTiles::default(),
            digest_slots: OnceLock::new(),
            exchange_layout: OnceLock::new(),
            seed_cache: SeedCache::default(),
            slot_words: Vec::new(),
            slot_grams: Vec::new(),
            slot_conv: Vec::new(),
            slot_bytes: Vec::new(),
            slot_follows: Vec::new(),
            slot_voices: Vec::new(),
            key_to_slot: HashMap::new(),
            convs: Vec::new(),
            conv_words: Vec::new(),
            conv_grams: Vec::new(),
            named_convs: HashMap::new(),
            free_convs: Vec::new(),
            active_convs: 0,
            speakers: Vec::new(),
            speaker_ids: HashMap::new(),
            speaker_counts: Vec::new(),
            free_speakers: Vec::new(),
            speaker_terms: HashMap::new(),
            years: BTreeMap::new(),
            obs_days: BTreeMap::new(),
            total_words: 0,
            total_grams: 0,
            words: HashMap::new(),
            grams: GramMap::default(),
            word_ends: Ends::default(),
            gram_ends: Ends::default(),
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
            body: Body::Text(row.text),
            vector: None,
        });
        self.apply(rows.collect())
    }

    /// The BLAKE3 digest of each indexed message's text, by key.
    pub(crate) fn digests(&self) -> HashMap<&str, blake3::Hash> {
        self.slots
            .iter()
            .map(|s| (s.key.as_ref(), s.digest))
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

        let mut keys = HashSet::with_capacity(rows.len());
        let mut sources = Vec::with_capacity(rows.len());
        for row in &rows {
            anyhow::ensure!(keys.insert(row.key), "duplicate message key");
            let slot = self.key_to_slot.get(row.key).copied();
            sources.push(slot.filter(|&slot| self.slots[slot].digest == row.body.digest()));
        }
        self.apply_sorted(&mut rows, sources)
    }

    /// The slot and digest of each of these keys the index holds.
    pub(crate) fn held(
        &self,
        keys: &HashSet<impl AsRef<str>>,
    ) -> HashMap<String, (usize, blake3::Hash)> {
        let mut out = HashMap::new();
        for key in keys {
            let key = key.as_ref();
            if let Some(&slot) = self.key_to_slot.get(key) {
                out.insert(key.to_owned(), (slot, self.slots[slot].digest));
            }
        }
        out
    }

    /// Messages indexed.
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    /// Everything a search reads, by key rather than slot, so two indexes of
    /// the same rows describe themselves alike.
    #[cfg(test)]
    pub(crate) fn describe(&self) -> Vec<String> {
        let msg_word_mean = (self.total_words as f64).max(1.0) / self.slots.len().max(1) as f64;
        let msg_gram_mean = (self.total_grams as f64).max(1.0) / self.slots.len().max(1) as f64;
        let conv_word_mean = (self.total_words as f64).max(1.0) / self.active_convs.max(1) as f64;
        let conv_gram_mean = (self.total_grams as f64).max(1.0) / self.active_convs.max(1) as f64;
        let mut ordered: Vec<usize> = (0..self.slots.len()).collect();
        ordered.sort_by(|&a, &b| self.cmp_slot_order(a, b));
        let mut conv_word_lens = Vec::new();
        let mut conv_gram_lens = Vec::new();
        let mut last_conv = None;
        let mut out: Vec<String> = ordered
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let slot = &self.slots[s];
                let conv = &self.convs[slot.conv];
                if last_conv != Some(slot.conv) {
                    last_conv = Some(slot.conv);
                    conv_word_lens.push((conv.words as f64 / conv_word_mean).to_bits());
                    conv_gram_lens.push((conv.grams as f64 / conv_gram_mean).to_bits());
                }
                let speaker = slot.speaker.map(|id| &self.speakers[id]);
                let rw = slot.words as f64 / msg_word_mean;
                let rg = slot.grams as f64 / msg_gram_mean;
                format!(
                    "{i} {} {:?} {:?} {:?} {} {} {:?} {} {} {:?} {} {:x} {:x}",
                    slot.key,
                    conv.id,
                    speaker,
                    slot.at,
                    slot.follows,
                    slot.dialogue_flags,
                    slot.day,
                    slot.bytes,
                    slot.first_person,
                    slot.speaker_words,
                    conv.user_count > 0,
                    rw.to_bits(),
                    rg.to_bits(),
                )
            })
            .collect();
        out.push(format!("{conv_word_lens:?}"));
        out.push(format!("{conv_gram_lens:?}"));
        let key = |slot: u32| self.slots[slot as usize].key.as_ref();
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

    fn cmp_slot_order(&self, a: usize, b: usize) -> std::cmp::Ordering {
        let sa = &self.slots[a];
        let sb = &self.slots[b];
        (self.convs[sa.conv].id.as_deref(), sa.at, sa.key.as_ref()).cmp(&(
            self.convs[sb.conv].id.as_deref(),
            sb.at,
            sb.key.as_ref(),
        ))
    }

    fn remove_speaker(&mut self, id: usize) {
        self.speaker_counts[id] -= 1;
        if self.speaker_counts[id] != 0 {
            return;
        }
        let words = std::mem::take(&mut self.speakers[id]);
        let (_, stems) = self.speaker_ids.remove(&words).expect("active speaker");
        if id + 1 == self.speakers.len() {
            while self.speaker_counts.last() == Some(&0) {
                self.speakers.pop();
                self.speaker_counts.pop();
            }
            if self.speakers.len() < id {
                self.free_speakers.retain(|&i| i < self.speakers.len());
            }
        } else {
            self.free_speakers.push(id);
        }
        // Different labels can share a word or a stem.
        for term in words.into_iter().chain(stems) {
            let count = self.speaker_terms.get_mut(&term).expect("active label");
            *count -= 1;
            if *count == 0 {
                self.speaker_terms.remove(&term);
            }
        }
    }

    fn intern_speaker(&mut self, words: &[String]) -> Option<usize> {
        if words.is_empty() {
            return None;
        }
        let id = match self.speaker_ids.get(words) {
            Some((id, _)) => *id,
            None => {
                let id = self.free_speakers.pop().unwrap_or_else(|| {
                    self.speakers.push(Vec::new());
                    self.speaker_counts.push(0);
                    self.speakers.len() - 1
                });
                self.speakers[id] = words.to_vec();
                let stems: Vec<_> = query_terms(&words.join(" "))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(term, _)| term)
                    .collect();
                for term in words.iter().chain(&stems) {
                    *self.speaker_terms.entry(term.clone()).or_default() += 1;
                }
                self.speaker_ids.insert(words.to_vec(), (id, stems));
                id
            }
        };
        self.speaker_counts[id] += 1;
        Some(id)
    }

    fn add_year(&mut self, day: Option<NaiveDate>) {
        if let Some(d) = day {
            *self.years.entry(d.year()).or_insert(0) += 1;
            *self.obs_days.entry(d).or_insert(0) += 1;
        }
    }

    fn remove_year(&mut self, day: Option<NaiveDate>) {
        if let Some(d) = day {
            let y = d.year();
            if let Some(n) = self.years.get_mut(&y) {
                *n -= 1;
                if *n == 0 {
                    self.years.remove(&y);
                }
            }
            if let Some(n) = self.obs_days.get_mut(&d) {
                *n -= 1;
                if *n == 0 {
                    self.obs_days.remove(&d);
                }
            }
        }
    }

    fn alloc_conv(&mut self, id: Option<&str>) -> usize {
        if let Some(name) = id {
            if let Some(&idx) = self.named_convs.get(name) {
                return idx;
            }
        }
        let idx = if let Some(idx) = self.free_convs.pop() {
            let conv = &mut self.convs[idx];
            conv.id = id.map(str::to_owned);
            conv.slots.clear();
            conv.words = 0;
            conv.grams = 0;
            conv.user_count = 0;
            conv.labeled_count = 0;
            self.conv_words[idx] = 0;
            self.conv_grams[idx] = 0;
            idx
        } else {
            let idx = self.convs.len();
            self.convs.push(Conv {
                id: id.map(str::to_owned),
                slots: Vec::new(),
                words: 0,
                grams: 0,
                user_count: 0,
                labeled_count: 0,
            });
            self.conv_words.push(0);
            self.conv_grams.push(0);
            idx
        };
        self.active_convs += 1;
        if let Some(name) = id {
            self.named_convs.insert(name.to_owned(), idx);
        }
        idx
    }

    fn recompute_follows_around(&mut self, conv_idx: usize, pos: usize) {
        if self.convs[conv_idx].id.is_none() {
            for &s in &self.convs[conv_idx].slots {
                self.slots[s as usize].follows = false;
                self.slot_follows[s as usize] = false;
            }
            return;
        }
        let len = self.convs[conv_idx].slots.len();
        if len == 0 {
            return;
        }
        let lo = pos.saturating_sub(2);
        let hi = (pos + 2).min(len - 1);
        let cslots = &self.convs[conv_idx].slots;
        let placed = |j: usize, slots: &[Slot]| -> bool {
            let at = slots[cslots[j] as usize].at;
            at.is_some()
                && !(j > 0 && slots[cslots[j - 1] as usize].at == at)
                && !(j + 1 < cslots.len() && slots[cslots[j + 1] as usize].at == at)
        };
        #[allow(clippy::needless_range_loop)] // `placed` looks at the neighbours of `j`.
        for j in lo..=hi {
            let f = j > 0 && placed(j - 1, &self.slots) && placed(j, &self.slots);
            let s = cslots[j] as usize;
            self.slots[s].follows = f;
            self.slot_follows[s] = f;
        }
    }

    fn attach_to_conv(&mut self, slot_idx: usize, conv_id: Option<&str>) {
        let conv_idx = self.alloc_conv(conv_id);
        let key_order = (self.slots[slot_idx].at, self.slots[slot_idx].key.as_ref());
        let insert_pos = {
            let cslots = &self.convs[conv_idx].slots;
            if let Some(&last) = cslots.last() {
                let last_slot = &self.slots[last as usize];
                if (last_slot.at, last_slot.key.as_ref()) < key_order {
                    cslots.len()
                } else {
                    cslots
                        .binary_search_by(|&s| {
                            let other = &self.slots[s as usize];
                            (other.at, other.key.as_ref()).cmp(&key_order)
                        })
                        .unwrap_or_else(|i| i)
                }
            } else {
                0
            }
        };
        let words = self.slots[slot_idx].words;
        let grams = self.slots[slot_idx].grams;
        let user = usize::from(is_user(&self.slots[slot_idx].speaker_words));
        let labeled = usize::from(!self.slots[slot_idx].speaker_words.is_empty());
        let conv = &mut self.convs[conv_idx];
        conv.slots.insert(insert_pos, slot_idx as u32);
        conv.words += words;
        conv.grams += grams;
        conv.user_count += user;
        conv.labeled_count += labeled;
        self.conv_words[conv_idx] = conv.words as u32;
        self.conv_grams[conv_idx] = conv.grams as u32;
        self.slots[slot_idx].conv = conv_idx;
        self.slot_conv[slot_idx] = conv_idx as u32;
        for (j, &s) in self.convs[conv_idx].slots[insert_pos..].iter().enumerate() {
            self.slots[s as usize].pos = insert_pos + j;
        }
        self.recompute_follows_around(conv_idx, insert_pos);
    }

    fn detach_from_conv(&mut self, slot_idx: usize) {
        let conv_idx = self.slots[slot_idx].conv;
        let pos = self.slots[slot_idx].pos;
        let words = self.slots[slot_idx].words;
        let grams = self.slots[slot_idx].grams;
        let user = usize::from(is_user(&self.slots[slot_idx].speaker_words));
        let labeled = usize::from(!self.slots[slot_idx].speaker_words.is_empty());
        let conv = &mut self.convs[conv_idx];
        debug_assert_eq!(conv.slots[pos] as usize, slot_idx);
        conv.slots.remove(pos);
        conv.words -= words;
        conv.grams -= grams;
        conv.user_count -= user;
        conv.labeled_count -= labeled;
        self.conv_words[conv_idx] = conv.words as u32;
        self.conv_grams[conv_idx] = conv.grams as u32;
        if conv.slots.is_empty() {
            if let Some(id) = conv.id.take() {
                self.named_convs.remove(&id);
            }
            self.active_convs -= 1;
            if conv_idx + 1 == self.convs.len() {
                while self.convs.last().is_some_and(|c| c.slots.is_empty()) {
                    self.convs.pop();
                    self.conv_words.pop();
                    self.conv_grams.pop();
                }
                if self.convs.len() < conv_idx {
                    self.free_convs.retain(|&i| i < self.convs.len());
                }
            } else {
                self.free_convs.push(conv_idx);
            }
        } else {
            for (j, &s) in self.convs[conv_idx].slots[pos..].iter().enumerate() {
                self.slots[s as usize].pos = pos + j;
            }
            self.recompute_follows_around(conv_idx, pos);
        }
    }

    fn remove_slot(&mut self, slot_idx: usize) {
        self.detach_from_conv(slot_idx);
        let slot = &self.slots[slot_idx];
        self.total_words -= slot.words;
        self.total_grams -= slot.grams;
        self.key_to_slot.remove(&slot.key);
        let speaker = slot.speaker;
        self.remove_year(slot.day);
        if let Some(id) = speaker {
            self.remove_speaker(id);
        }
    }

    fn truncate(&mut self, kept: usize) {
        let tail = kept..self.slots.len();
        self.word_ends.truncate(&mut self.words, tail.clone());
        self.gram_ends.truncate(&mut self.grams, tail.clone());
        for s in tail.rev() {
            self.remove_slot(s);
            if let Some(digests) = self.digest_slots.get_mut() {
                digests.pop(&self.slots[s]);
            }
        }
        self.vectors.truncate(kept);
        self.slots.truncate(kept);
        self.slot_words.truncate(kept);
        self.slot_grams.truncate(kept);
        self.slot_conv.truncate(kept);
        self.slot_bytes.truncate(kept);
        self.slot_follows.truncate(kept);
        self.slot_voices.truncate(kept);
    }

    /// [Self::apply] when only some keys may differ from what the index
    /// holds. `held` must be [Self::held] of every such key, and `rows` gives
    /// those that are still visible and valid, as they now are. Every other
    /// message keeps its conversation, time and text. The result is the same,
    /// touching only affected conversations if surviving slots stay put.
    pub(crate) fn apply_changes(
        &mut self,
        held: &HashMap<String, (usize, blake3::Hash)>,
        mut rows: Vec<KnownRow<'_>>,
    ) -> anyhow::Result<ConversationChanges> {
        let mut seen_keys = HashSet::with_capacity(rows.len());
        type KeptRow<'r> = (usize, Option<&'r str>, Option<DateTime<Utc>>);
        let mut kept_rows: Vec<KeptRow<'_>> = Vec::new();
        let mut kept_slots = HashSet::new();
        let mut fresh_rows: Vec<usize> = Vec::new();
        for (i, row) in rows.iter_mut().enumerate() {
            row.conversation = row.conversation.filter(|id| !id.is_empty());
            anyhow::ensure!(seen_keys.insert(row.key), "duplicate message key");
            let reused = held
                .get(row.key)
                .map(|&(slot, _)| slot)
                .filter(|&slot| self.slots[slot].digest == row.body.digest());
            match reused {
                Some(slot) => {
                    kept_slots.insert(slot);
                    kept_rows.push((slot, row.conversation, row.at));
                }
                None => {
                    anyhow::ensure!(row.body.text().is_some(), "text needed");
                    fresh_rows.push(i);
                }
            }
        }
        let removed_slots: Vec<usize> = held
            .values()
            .map(|&(slot, _)| slot)
            .filter(|slot| !kept_slots.contains(slot))
            .collect();
        let final_len = self.slots.len() - removed_slots.len() + fresh_rows.len();
        anyhow::ensure!(u32::try_from(final_len).is_ok(), "too many messages");

        // Tokenize and embed before mutating anything so errors leave `self` intact.
        let (fresh, vectors): (Vec<_>, Vec<_>) = fresh_rows
            .iter()
            .map(|&i| {
                let row = &mut rows[i];
                let text = row.body.text().expect("checked");
                ((row.key, text), row.vector.take())
            })
            .unzip();
        let (slots, postings) = read_messages(&fresh)?;
        let vectors = self.vectors_for(&fresh, vectors)?;

        // Nothing below can fail.
        self.stamp = None;
        // Even metadata-only updates can reorder an exchange.
        self.exchange_layout.take();
        let changes = ConversationChanges {
            added: fresh_rows.len(),
            removed: removed_slots.len(),
            kept: self.slots.len() - removed_slots.len(),
        };

        if changes.removed > 0 {
            self.seed_cache = SeedCache::default();
        }
        // Undo appends in reverse order. No surviving posting needs a new slot.
        if removed_slots.iter().all(|&s| s >= changes.kept) {
            if changes.removed > 0 {
                self.truncate(changes.kept);
            }
            for (slot_idx, new_conv, new_at) in kept_rows {
                let same_conv = self.convs[self.slots[slot_idx].conv].id.as_deref() == new_conv;
                let same_at = self.slots[slot_idx].at == new_at;
                if !same_conv || !same_at {
                    self.detach_from_conv(slot_idx);
                    let old_day = self.slots[slot_idx].day;
                    let new_day = new_at.map(|t| t.date_naive());
                    if old_day != new_day {
                        self.remove_year(old_day);
                        self.add_year(new_day);
                    }
                    self.slots[slot_idx].at = new_at;
                    self.slots[slot_idx].day = new_day;
                    self.attach_to_conv(slot_idx, new_conv);
                }
            }
            let base = self.slots.len();
            self.append_fresh(&rows, &fresh_rows, slots, postings, vectors, base);
            if let Some(postings) = self.digest_slots.get_mut() {
                postings.extend(&self.slots[base..]);
            }
            return Ok(changes);
        }

        // A gap in the middle requires compaction.
        self.digest_slots.take();
        let mut keep_mask = vec![true; self.slots.len()];
        for &slot_idx in &removed_slots {
            keep_mask[slot_idx] = false;
            self.remove_slot(slot_idx);
        }
        // Detach any kept rows that need re-placement before renumbering convs.
        let mut to_reattach = Vec::new();
        for (slot_idx, new_conv, new_at) in kept_rows {
            let same_conv = self.convs[self.slots[slot_idx].conv].id.as_deref() == new_conv;
            let same_at = self.slots[slot_idx].at == new_at;
            if !same_conv || !same_at {
                self.detach_from_conv(slot_idx);
                to_reattach.push((slot_idx, new_conv, new_at));
            }
        }
        let mut next = 0usize;
        let moved: Vec<Option<usize>> = keep_mask
            .iter()
            .map(|&kept| {
                next += usize::from(kept);
                kept.then(|| next - 1)
            })
            .collect();
        self.vectors.retain(&moved);
        let mut mask_iter = keep_mask.iter().copied();
        self.slots.retain(|_| mask_iter.next() == Some(true));
        let mut mask_iter = keep_mask.iter().copied();
        self.slot_words.retain(|_| mask_iter.next() == Some(true));
        let mut mask_iter = keep_mask.iter().copied();
        self.slot_grams.retain(|_| mask_iter.next() == Some(true));
        let mut mask_iter = keep_mask.iter().copied();
        self.slot_conv.retain(|_| mask_iter.next() == Some(true));
        let mut mask_iter = keep_mask.iter().copied();
        self.slot_bytes.retain(|_| mask_iter.next() == Some(true));
        let mut mask_iter = keep_mask.iter().copied();
        self.slot_follows.retain(|_| mask_iter.next() == Some(true));
        let mut mask_iter = keep_mask.into_iter();
        self.slot_voices.retain(|_| mask_iter.next() == Some(true));
        self.word_ends.renumber(&mut self.words, &moved);
        self.gram_ends.renumber(&mut self.grams, &moved);
        for slot_ref in self.key_to_slot.values_mut() {
            *slot_ref = moved[*slot_ref].expect("live key");
        }
        for conv in &mut self.convs {
            for s in &mut conv.slots {
                *s = moved[*s as usize].expect("live conv slot") as u32;
            }
        }
        for (old_slot, new_conv, new_at) in to_reattach {
            let slot_idx = moved[old_slot].expect("kept slot");
            let old_day = self.slots[slot_idx].day;
            let new_day = new_at.map(|t| t.date_naive());
            if old_day != new_day {
                self.remove_year(old_day);
                self.add_year(new_day);
            }
            self.slots[slot_idx].at = new_at;
            self.slots[slot_idx].day = new_day;
            self.attach_to_conv(slot_idx, new_conv);
        }
        self.append_fresh(&rows, &fresh_rows, slots, postings, vectors, next);
        Ok(changes)
    }

    fn append_fresh(
        &mut self,
        rows: &[KnownRow<'_>],
        fresh_rows: &[usize],
        slots: Vec<Slot>,
        postings: Postings,
        vectors: Vec<Vec<f32>>,
        base: usize,
    ) {
        self.vectors.extend(vectors);
        for (&row_idx, mut slot) in fresh_rows.iter().zip(slots) {
            let row = &rows[row_idx];
            slot.speaker = self.intern_speaker(&slot.speaker_words);
            slot.at = row.at;
            slot.day = row.at.map(|t| t.date_naive());
            self.add_year(slot.day);
            let slot_idx = self.slots.len();
            self.total_words += slot.words;
            self.total_grams += slot.grams;
            self.key_to_slot.insert(Arc::clone(&slot.key), slot_idx);
            self.slot_words.push(slot.words as u32);
            self.slot_grams.push(slot.grams as u32);
            self.slot_conv.push(0);
            self.slot_bytes.push(slot.bytes as u32);
            self.slot_follows.push(false);
            self.slot_voices.push(Voice::of(&slot));
            self.slots.push(slot);
            self.attach_to_conv(slot_idx, row.conversation);
        }
        self.append_postings(postings, base);
    }

    fn append_postings(&mut self, postings: Postings, base: usize) {
        postings.append_to(
            &mut self.words,
            &mut self.grams,
            &mut self.word_ends,
            &mut self.gram_ends,
            base,
        );
    }

    /// Lay out rows sorted by [order], where `sources` gives the slot that
    /// already holds each row's text, if any.
    fn apply_sorted(
        &mut self,
        rows: &mut [KnownRow<'_>],
        sources: Vec<Option<usize>>,
    ) -> anyhow::Result<ConversationChanges> {
        let mut kept = vec![false; self.slots.len()];
        for (row, slot) in rows.iter().zip(&sources) {
            match slot {
                Some(slot) => kept[*slot] = true,
                None => anyhow::ensure!(row.body.text().is_some(), "text needed"),
            }
        }
        let (fresh, vectors): (Vec<_>, Vec<_>) = rows
            .iter_mut()
            .zip(&sources)
            .filter(|(_, slot)| slot.is_none())
            .filter_map(|(row, _)| Some(((row.key, row.body.text()?), row.vector.take())))
            .unzip();
        let (slots, postings) = read_messages(&fresh)?;
        let vectors = self.vectors_for(&fresh, vectors)?;

        // Nothing below can fail, so the index never holds half an update.
        self.stamp = None;
        self.exchange_layout.take();
        if !fresh.is_empty() || kept.contains(&false) {
            self.digest_slots.take();
        }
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
            self.seed_cache = SeedCache::default();
            self.vectors.retain(&moved);
            let mut kept_iter = kept.into_iter();
            self.slots.retain(|_| kept_iter.next() == Some(true));
            self.word_ends.renumber(&mut self.words, &moved);
            self.gram_ends.renumber(&mut self.grams, &moved);
        }
        self.vectors.extend(vectors);
        if self.slots.is_empty() {
            self.slots = slots;
        } else {
            self.slots.extend(slots);
        }
        self.append_postings(postings, next);
        self.arrange(rows, |i| {
            sources[i].and_then(|slot| moved[slot]).unwrap_or_else(|| {
                next += 1;
                next - 1
            })
        });
        Ok(changes)
    }

    pub(crate) fn vector_width(&self) -> Option<usize> {
        self.vectors.width()
    }

    /// One unit vector per text, reusing any precomputed cached vector before
    /// falling back to `self.embedder`. No rows without an embedder.
    fn vectors_for(
        &self,
        fresh: &[(&str, &str)],
        cached: Vec<Option<Vec<f32>>>,
    ) -> anyhow::Result<Vec<Vec<f32>>> {
        let Some(embedder) = self.embedder.as_ref().filter(|_| !fresh.is_empty()) else {
            return Ok(Vec::new());
        };
        let mut out: Vec<Option<Vec<f32>>> = Vec::with_capacity(fresh.len());
        let mut missing_indices = Vec::new();
        let mut missing_texts = Vec::new();
        for (i, (&(_, text), pre)) in fresh.iter().zip(cached).enumerate() {
            match pre {
                Some(v) => out.push(Some(v)),
                None => {
                    out.push(None);
                    missing_indices.push(i);
                    missing_texts.push(text);
                }
            }
        }
        if !missing_texts.is_empty() {
            let computed = embedder.embed(&missing_texts)?;
            anyhow::ensure!(
                computed.len() == missing_texts.len(),
                "one vector per text required"
            );
            for (idx, vec) in missing_indices.into_iter().zip(computed) {
                out[idx] = Some(vec);
            }
        }
        let mut vectors: Vec<Vec<f32>> =
            out.into_iter().map(|v| v.expect("filled above")).collect();
        let size = self.vectors.width().unwrap_or(vectors[0].len());
        for vector in &mut vectors {
            unit(vector, size)?;
        }
        Ok(vectors)
    }

    /// Lay out sorted rows in one linear pass (used on full builds / full
    /// refreshes).
    fn arrange(&mut self, rows: &[KnownRow<'_>], mut slot_of: impl FnMut(usize) -> usize) {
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
        self.key_to_slot.clear();
        self.convs.clear();
        self.conv_words.clear();
        self.conv_grams.clear();
        self.named_convs.clear();
        self.free_convs.clear();
        self.active_convs = 0;
        self.speakers.clear();
        self.speaker_ids.clear();
        self.speaker_counts.clear();
        self.free_speakers.clear();
        self.speaker_terms.clear();
        self.years.clear();
        self.obs_days.clear();
        self.total_words = 0;
        self.total_grams = 0;
        let n = self.slots.len();
        self.slot_words.resize(n, 0);
        self.slot_grams.resize(n, 0);
        self.slot_conv.resize(n, 0);
        self.slot_bytes.resize(n, 0);
        self.slot_follows.resize(n, false);
        self.slot_voices.resize(n, Voice::default());
        for (i, row) in rows.iter().enumerate() {
            let joined = i > 0 && same(&rows[i - 1], row);
            let s = slot_of(i);
            if !joined {
                let idx = self.convs.len();
                self.convs.push(Conv {
                    id: row.conversation.map(str::to_owned),
                    slots: Vec::new(),
                    words: 0,
                    grams: 0,
                    user_count: 0,
                    labeled_count: 0,
                });
                self.conv_words.push(0);
                self.conv_grams.push(0);
                self.active_convs += 1;
                if let Some(name) = row.conversation {
                    self.named_convs.insert(name.to_owned(), idx);
                }
            }
            let conv_idx = self.convs.len() - 1;
            let speaker_words = std::mem::take(&mut self.slots[s].speaker_words);
            let speaker = self.intern_speaker(&speaker_words);
            let day = row.at.map(|at| at.date_naive());
            self.add_year(day);
            let follows = joined && placed(i - 1) && placed(i);
            let pos = self.convs[conv_idx].slots.len();
            self.convs[conv_idx].slots.push(s as u32);
            let w = self.slots[s].words;
            let g = self.slots[s].grams;
            self.convs[conv_idx].words += w;
            self.convs[conv_idx].grams += g;
            self.conv_words[conv_idx] = self.convs[conv_idx].words as u32;
            self.conv_grams[conv_idx] = self.convs[conv_idx].grams as u32;
            if is_user(&speaker_words) {
                self.convs[conv_idx].user_count += 1;
            }
            if !speaker_words.is_empty() {
                self.convs[conv_idx].labeled_count += 1;
            }
            self.total_words += w;
            self.total_grams += g;
            let key: Arc<str> = if self.slots[s].key.as_ref() == row.key {
                Arc::clone(&self.slots[s].key)
            } else {
                Arc::from(row.key)
            };
            self.key_to_slot.insert(Arc::clone(&key), s);
            let bytes = self.slots[s].bytes;
            let slot = &mut self.slots[s];
            slot.key = key;
            slot.speaker_words = speaker_words;
            slot.speaker = speaker;
            slot.conv = conv_idx;
            slot.pos = pos;
            slot.at = row.at;
            slot.day = day;
            slot.follows = follows;
            self.slot_words[s] = w as u32;
            self.slot_grams[s] = g as u32;
            self.slot_conv[s] = conv_idx as u32;
            self.slot_bytes[s] = bytes as u32;
            self.slot_follows[s] = follows;
            self.slot_voices[s] = Voice::of(&self.slots[s]);
        }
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

    /// Let [Self::search] favor messages that *mention* a month, day or
    /// relative date ("yesterday", "tomorrow", "last month", "next month")
    /// resolving to the period the question names — even when the message was
    /// saved in an earlier period (e.g. a January message planning an event
    /// "this coming February"). Off by default. Separate from
    /// [`Self::set_date_cue`], which matches observation time.
    pub fn set_event_date_cue(&mut self, on: bool) {
        self.event_date_cue = on;
    }

    pub fn has_event_date_cue(&self) -> bool {
        self.event_date_cue
    }

    /// Prevent unlabeled notes grouped into one episode (no message carrying a
    /// leading speaker label) from bleeding neighbor or whole-episode scores
    /// into each other. Labeled chats retain full neighbor and conversation
    /// propagation. Off by default.
    pub fn set_isolate_notes(&mut self, on: bool) {
        self.isolate_notes = on;
    }

    pub fn has_isolate_notes(&self) -> bool {
        self.isolate_notes
    }

    pub fn embedder_model_id(&self) -> Option<&str> {
        self.embedder_model_id.as_deref()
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
        self.search_prepared(&ConversationQuery::new(query), max_messages, max_bytes)
    }

    /// Like [`Self::search`], sharing query analysis with other probes.
    pub fn search_prepared(
        &self,
        prepared: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
    ) -> anyhow::Result<Vec<ConversationMatch>> {
        self.candidate_pool(prepared, max_messages, max_bytes, 0, EvidenceSelection::All)
    }

    /// The top ranked evidence, extending a fixed fusion pool only when the
    /// byte budget would exclude candidates needed for a complete delivery.
    /// Pass depth zero for a budgeted lexical search with no extra seeds.
    pub fn candidate_pool(
        &self,
        prepared: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        selection: EvidenceSelection,
    ) -> anyhow::Result<Vec<ConversationMatch>> {
        if max_messages == 0 || max_bytes == 0 {
            return Ok(Vec::new());
        }
        let dots = self.similarity(prepared.text)?;
        self.candidate_pool_scored(prepared, max_messages, max_bytes, depth, selection, dots)
    }

    /// Raw similarities can also support an exchange. Consume the buffer
    /// here only after any other readers have finished with it.
    fn candidate_pool_scored(
        &self,
        prepared: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        selection: EvidenceSelection,
        dots: Option<Vec<f64>>,
    ) -> anyhow::Result<Vec<ConversationMatch>> {
        Ok(self
            .candidate_pool_scored_with_extras(
                prepared,
                max_messages,
                max_bytes,
                depth,
                selection,
                dots,
                &[],
            )?
            .0)
    }

    /// Like [`Self::candidate_pool_scored`], and also looks up exact direct
    /// match scores for caller-supplied keys that fell below the top-`depth`
    /// direct cutoff using the same single ranking pass.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn candidate_pool_scored_with_extras(
        &self,
        prepared: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        selection: EvidenceSelection,
        dots: Option<Vec<f64>>,
        extra_keys: &[&str],
    ) -> anyhow::Result<(Vec<ConversationMatch>, HashMap<String, ConversationMatch>)> {
        let Some(ranked) = self.rank(
            prepared,
            self.speaker_cue,
            self.date_cue,
            self.event_date_cue,
            dots,
        )?
        else {
            return Ok((Vec::new(), HashMap::new()));
        };
        let isolate = self.isolate_notes;
        let shared = |s: usize| {
            let c = self.slot_conv[s] as usize;
            if prepared.direct_only || (isolate && self.convs[c].labeled_count == 0) {
                0.0
            } else {
                CONVERSATION * ranked.conversations[c]
            }
        };
        let make_match = |s: usize| ConversationMatch {
            key: self.slots[s].key.to_string(),
            own: ranked.own[s],
            meaning: ranked.meaning[s],
            speaker: ranked.speaker[s],
            date: ranked.date[s],
            nearby: ranked.nearby[s],
            conversation: shared(s),
        };
        let mut order = Vec::with_capacity(ranked.active.len());
        ranked.active.visit(|s| {
            let loc = ranked.local[s];
            if loc > 0.0 && selection.accepts(&self.slots[s]) {
                order.push((loc + shared(s), s));
            }
        });
        let cost = |s: usize| self.slot_bytes[s] as usize + 1;
        let tie = |a: usize, b: usize| self.cmp_slot_order(a, b);
        let mut seen = HashSet::new();
        let picked = pick_by(order, tie, cost, max_messages, max_bytes, depth, |s| {
            selection == EvidenceSelection::All || seen.insert(self.slots[s].digest.as_bytes())
        });
        let mut extras = HashMap::new();
        if !extra_keys.is_empty() {
            let picked_set: HashSet<usize> = picked.iter().copied().collect();
            for &key in extra_keys {
                if let Some(&s) = self.key_to_slot.get(key) {
                    if !picked_set.contains(&s)
                        && selection.accepts(&self.slots[s])
                        && ranked.local[s] > 0.0
                    {
                        extras.insert(self.slots[s].key.to_string(), make_match(s));
                    }
                }
            }
        }
        Ok((picked.into_iter().map(make_match).collect(), extras))
    }

    /// Rank whole conversations by their combined text and best message.
    /// Messages without an episode ID take no part in this ranking. Who said
    /// a message makes no difference here, because it did not help.
    pub fn conversations(
        &self,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<ConversationRank<'_>>> {
        let Some(ranked) = self.rank(
            &ConversationQuery::new(query),
            false,
            false,
            false,
            self.similarity(query)?,
        )?
        else {
            return Ok(Vec::new());
        };
        let mut best = vec![0.0_f64; self.convs.len()];
        ranked.active.visit(|s| {
            let c = self.slot_conv[s] as usize;
            best[c] = best[c].max(ranked.local[s]);
        });
        let mut order: Vec<_> = self
            .convs
            .iter()
            .zip(best.iter().zip(&ranked.conversations))
            .filter_map(|(conv, (best, whole))| {
                let id = conv.id.as_deref()?;
                let score = best + whole;
                (score > 0.0).then_some(ConversationRank {
                    conversation: id,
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

    /// Resolve a candidate once for all passes of a scoped search.
    pub fn indexed_message(&self, key: &str) -> Option<IndexedMessage<'_>> {
        let &s = self.key_to_slot.get(key)?;
        Some(IndexedMessage {
            slot: &self.slots[s],
            episode: self.episode_group(s),
            cost: self.slot_bytes[s] as usize + 1,
        })
    }

    /// Borrow the canonical key already owned by the visible, current index.
    pub fn indexed_key(&self, key: &str) -> Option<&str> {
        self.key_to_slot.get_key_value(key).map(|(k, _)| k.as_ref())
    }

    /// Eligible identity for a second pass after other channels nominate
    /// candidates. This borrows only the visibility-scoped index.
    pub fn evidence_digest(&self, key: &str, selection: EvidenceSelection) -> Option<&[u8; 32]> {
        let slot = &self.slots[*self.key_to_slot.get(key)?];
        selection.accepts(slot).then_some(slot.digest.as_bytes())
    }

    /// UTF-8 byte cost (`bytes + 1`) used by conversation delivery budgets.
    pub fn byte_cost(&self, key: &str) -> Option<usize> {
        let &s = self.key_to_slot.get(key)?;
        Some(self.slot_bytes[s] as usize + 1)
    }

    /// Precomputed compact cognitive profile for `key` (O(1), zero text read).
    pub fn slot_profile(&self, key: &str) -> Option<CognitiveProfile> {
        let &s = self.key_to_slot.get(key)?;
        Some(self.slots[s].profile)
    }

    /// Rank across the complete scoped history before selecting a prefix.
    /// Profiles were computed on ingest. A fresh store read verifies the
    /// selected versions and supplies the evidence.
    pub(crate) fn analogy_candidates(
        &self,
        target: &CognitiveProfile,
        observed: blake3::Hash,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        linked: &HashSet<String>,
        limit: usize,
    ) -> Vec<(&str, blake3::Hash, f64)> {
        let mut scored: Vec<_> = self
            .slots
            .iter()
            .filter_map(|slot| {
                let profile = &slot.profile;
                if profile.action_type != target.action_type
                    || profile.assertiveness < 0.4
                    || slot.at? >= before
                    || slot.digest == observed
                    || (active_session.is_some()
                        && self.convs[slot.conv].id.as_deref() == active_session)
                    || (!linked.is_empty() && linked.contains(slot.key.as_ref()))
                {
                    return None;
                }
                let similarity = target.structural_similarity(profile);
                (similarity >= 0.72).then_some((slot.key.as_ref(), slot.digest, similarity))
            })
            .collect();
        let rank = |a: &(&str, blake3::Hash, f64), b: &(&str, blake3::Hash, f64)| {
            b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0))
        };
        if scored.len() > limit {
            scored.select_nth_unstable_by(limit, rank);
            scored.truncate(limit);
        }
        scored.sort_unstable_by(rank);
        scored
    }

    /// O(1) lookup of the immediate next turn (`pos + 1`) in the same named
    /// conversation, returning `(next_key, next_profile, unambiguously_follows)`.
    /// Used for Cognitive Q->A Resonance Transfer and ACR reply handoffs.
    pub fn next_in_conversation(&self, key: &str) -> Option<(&str, CognitiveProfile, bool)> {
        let &s = self.key_to_slot.get(key)?;
        let c = self.slot_conv[s] as usize;
        let conv = &self.convs[c];
        if conv.id.is_none() || (self.isolate_notes && conv.labeled_count == 0) {
            return None;
        }
        let next_pos = self.slots[s].pos + 1;
        let &ns = conv.slots.get(next_pos)?;
        let next_slot = &self.slots[ns as usize];
        next_slot.at?;
        Some((next_slot.key.as_ref(), next_slot.profile, next_slot.follows))
    }

    /// Conversation slot index and whether it belongs to a named conversation
    /// (excluding unlabeled isolated notes) for soft submodular episode diversity.
    pub fn slot_episode_group(&self, key: &str) -> Option<usize> {
        self.episode_group(*self.key_to_slot.get(key)?)
    }

    fn episode_group(&self, s: usize) -> Option<usize> {
        let c = self.slot_conv[s] as usize;
        let conv = &self.convs[c];
        if conv.id.is_none() || (self.isolate_notes && conv.labeled_count == 0) {
            return None;
        }
        Some(c)
    }

    /// Observation timestamp for `key`, if recorded.
    pub fn slot_observed_at(&self, key: &str) -> Option<DateTime<Utc>> {
        let &s = self.key_to_slot.get(key)?;
        self.slots[s].at
    }

    /// Interned speaker ID for `key`, if labeled.
    pub fn slot_speaker_id(&self, key: &str) -> Option<usize> {
        let &s = self.key_to_slot.get(key)?;
        self.slots[s].speaker
    }

    /// Whether each key's speaker matches (`Some(true)`), opposes (`Some(false)`),
    /// or is neutral (`None`) with respect to the query's target speaker — honoring
    /// both named speakers and `User`/`Assistant` role polarity.
    pub fn speaker_alignment_for_keys(&self, query: &str, keys: &[&str]) -> Vec<Option<bool>> {
        let align = self.speaker_alignment(query);
        keys.iter().copied().map(align).collect()
    }

    /// Resolve the speaker once, including for individual reply probes.
    /// The closure borrows this index so a speaker ID cannot cross scopes.
    pub fn speaker_alignment(&self, query: &str) -> impl Fn(&str) -> Option<bool> + '_ {
        let ctx = self.speaker_cue.then(|| self.speaker_context(query));
        move |key| {
            let ctx = ctx.as_ref()?;
            self.slot_speaker_alignment(*self.key_to_slot.get(key)?, ctx)
        }
    }

    /// Indices within `keys` whose text *explicitly mentions* a calendar period
    /// (or relative date resolved against observation day) matching a date
    /// period named in `query`. Returns empty immediately when `query` names no
    /// calendar period.
    pub fn mentioned_date_matches(&self, query: &str, keys: &[&str]) -> HashSet<usize> {
        self.mentioned_date_matches_prepared(&ConversationQuery::new(query), keys)
    }

    pub fn mentioned_date_matches_prepared(
        &self,
        query: &ConversationQuery<'_>,
        keys: &[&str],
    ) -> HashSet<usize> {
        let named = query.named();
        if named.is_empty() {
            return HashSet::new();
        }
        let mut matched = HashSet::new();
        for (i, &key) in keys.iter().enumerate() {
            if let Some(&s) = self.key_to_slot.get(key) {
                if slot_mentions_period(&self.slots[s], named) {
                    matched.insert(i);
                }
            }
        }
        matched
    }

    /// Indices within `keys` whose observation day (`slot.day`) falls inside a
    /// calendar period named in `query`. Returns empty when `query` names no
    /// calendar period or when the corpus spans fewer than two distinct months.
    pub fn observed_date_matches(&self, query: &str, keys: &[&str]) -> HashSet<usize> {
        self.observed_date_matches_prepared(&ConversationQuery::new(query), keys)
    }

    pub fn observed_date_matches_prepared(
        &self,
        query: &ConversationQuery<'_>,
        keys: &[&str],
    ) -> HashSet<usize> {
        let named = query.named();
        if named.is_empty() {
            return HashSet::new();
        }
        let multi_month = match (
            self.obs_days.first_key_value(),
            self.obs_days.last_key_value(),
        ) {
            (Some((first, _)), Some((last, _))) => {
                (first.year(), first.month()) != (last.year(), last.month())
            }
            _ => false,
        };
        if !multi_month {
            return HashSet::new();
        }
        let mut matched = HashSet::new();
        for (i, &key) in keys.iter().enumerate() {
            if let Some(&s) = self.key_to_slot.get(key) {
                if let Some(obs) = self.slots[s].day {
                    let obs_p = (obs.month(), Some(obs.day()), Some(obs.year()));
                    if named.iter().any(|&qp| period_matches(obs_p, qp, Some(obs))) {
                        matched.insert(i);
                    }
                }
            }
        }
        matched
    }

    /// Relative temporal-window resonance in `[0.0, 1.0]` for each candidate key,
    /// resolving explicit relative query windows (`"in the past two weeks"`,
    /// `"a month ago"`, `"last week"`, `"recently"`) strictly against `now` and
    /// the corpus's actual observation span.
    ///
    /// Returns all zeros when the query expresses no relative temporal window or
    /// when the corpus does not span wider than the requested window.
    pub fn relative_time_window_scores(
        &self,
        query: &str,
        now: DateTime<Utc>,
        keys: &[&str],
    ) -> Vec<f64> {
        self.relative_time_window_scores_prepared(&ConversationQuery::new(query), now, keys)
    }

    pub fn relative_time_window_scores_prepared(
        &self,
        query: &ConversationQuery<'_>,
        now: DateTime<Utc>,
        keys: &[&str],
    ) -> Vec<f64> {
        let mut out = vec![0.0_f64; keys.len()];
        if keys.is_empty() || self.slots.is_empty() {
            return out;
        }
        let Some(cue) = parse_relative_time_cue(query.text) else {
            return out;
        };

        let (Some((&min_day, _)), Some((&max_day, _))) = (
            self.obs_days.first_key_value(),
            self.obs_days.last_key_value(),
        ) else {
            return out;
        };
        let span_days = (max_day - min_day).num_days() as f64;
        if span_days <= 0.0 {
            return out;
        }
        let now_day = now.date_naive();
        let now_gap_days = (now_day - max_day).num_days() as f64;

        match cue {
            RelativeTimeCue::LookbackDays(w) => {
                if !(-1.0..=30.0).contains(&now_gap_days) || span_days < w * 1.20 {
                    return out;
                }
                let hard_end = w + 1.5;
                let fade_end = w * 1.35 + 3.0;
                for (i, &key) in keys.iter().enumerate() {
                    if let Some(&s) = self.key_to_slot.get(key) {
                        if let Some(at) = self.slots[s].at {
                            let age = (now - at).num_seconds() as f64 / 86_400.0;
                            if age >= -0.5 && age <= hard_end {
                                out[i] = 1.0;
                            } else if age > hard_end && age < fade_end {
                                out[i] = ((fade_end - age) / (fade_end - hard_end)).clamp(0.0, 1.0);
                            }
                        }
                    }
                }
            }
            RelativeTimeCue::PointAgoDays(target) => {
                if !(-1.0..=30.0).contains(&now_gap_days) || span_days < target * 1.20 {
                    return out;
                }
                let tol = (target * 0.55).max(4.5);
                for (i, &key) in keys.iter().enumerate() {
                    if let Some(&s) = self.key_to_slot.get(key) {
                        if let Some(at) = self.slots[s].at {
                            let age = (now - at).num_seconds() as f64 / 86_400.0;
                            if age >= -0.5 {
                                let diff = (age - target).abs();
                                if diff < tol {
                                    out[i] = (1.0 - diff / tol).clamp(0.0, 1.0);
                                }
                            }
                        }
                    }
                }
            }
            RelativeTimeCue::QualitativeRecent => {
                if span_days < 14.0 || !query.named().is_empty() {
                    return out;
                }
                for (i, &key) in keys.iter().enumerate() {
                    if let Some(&s) = self.key_to_slot.get(key) {
                        if let Some(day) = self.slots[s].day {
                            let rel =
                                ((day - min_day).num_days() as f64 / span_days).clamp(0.0, 1.0);
                            out[i] = 0.55 * rel * rel;
                        }
                    }
                }
            }
        }
        out
    }

    /// Compute distinctive query content facets (up to 8 highest-IDF non-stopword,
    /// non-speaker stems) and per-candidate coverage bitmasks across `keys`, optionally
    /// folding in bridged query terms (e.g., from `concept_bridge_probe`).
    pub fn query_facet_coverage(
        &self,
        query: &str,
        keys: &[&str],
        extra_concept_terms: &[(usize, &str)],
    ) -> anyhow::Result<QueryFacetCoverage> {
        self.query_facet_coverage_prepared(
            &ConversationQuery::new(query),
            keys,
            extra_concept_terms,
        )
    }

    /// Like [`Self::query_facet_coverage`], sharing query analysis with other probes.
    pub fn query_facet_coverage_prepared(
        &self,
        prepared: &ConversationQuery<'_>,
        keys: &[&str],
        extra_concept_terms: &[(usize, &str)],
    ) -> anyhow::Result<QueryFacetCoverage> {
        let n = self.slots.len();
        if n == 0 || keys.is_empty() {
            return Ok(QueryFacetCoverage::default());
        }
        let raw_terms = &prepared.tokens()?.terms;
        let min_idf = if n >= 100 {
            3.30
        } else if n >= 40 {
            2.40
        } else {
            0.05
        };
        let mut facets: Vec<(&str, f64, &[Posting])> = Vec::new();
        for (stem, _) in raw_terms {
            if stem.len() < 3
                || ROLES.contains(&stem.as_str())
                || self.speaker_terms.contains_key(stem)
            {
                continue;
            }
            let Some(list) = self.words.get(stem.as_str()) else {
                continue;
            };
            if list.is_empty() {
                continue;
            }
            let w = idf(n as f64, list.len());
            if w < min_idf {
                continue;
            }
            facets.push((stem, w, list.as_slice()));
        }
        if facets.len() < 2 {
            return Ok(QueryFacetCoverage::default());
        }
        facets.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        facets.truncate(8);

        let mut slot_to_cand: HashMap<u32, usize> = HashMap::with_capacity(keys.len());
        let mut cand_slots: Vec<(usize, u32)> = Vec::with_capacity(keys.len());
        for (ci, &k) in keys.iter().enumerate() {
            if let Some(&s) = self.key_to_slot.get(k) {
                let s32 = s as u32;
                slot_to_cand.insert(s32, ci);
                cand_slots.push((ci, s32));
            }
        }

        let mut candidate_masks = vec![0u32; keys.len()];
        let mut stem_to_bit: HashMap<&str, u32> = HashMap::with_capacity(facets.len());
        for (fi, (stem, _, postings)) in facets.iter().enumerate() {
            let bit = 1u32 << fi;
            stem_to_bit.insert(stem, bit);
            if postings.len() <= cand_slots.len().saturating_mul(4) {
                for p in *postings {
                    if let Some(&ci) = slot_to_cand.get(&p.slot) {
                        candidate_masks[ci] |= bit;
                    }
                }
            } else {
                for &(ci, s32) in &cand_slots {
                    if postings.binary_search_by_key(&s32, |p| p.slot).is_ok() {
                        candidate_masks[ci] |= bit;
                    }
                }
            }
        }

        if !extra_concept_terms.is_empty() {
            if let Ok(stem_map) = lexicon_stem_cache() {
                for &(ci, raw_q_term) in extra_concept_terms {
                    if ci >= candidate_masks.len() {
                        continue;
                    }
                    let low = raw_q_term.to_ascii_lowercase();
                    if let Some(stem) = stem_map.get(low.as_str()) {
                        if let Some(&bit) = stem_to_bit.get(stem.as_str()) {
                            candidate_masks[ci] |= bit;
                        }
                    } else if let Some(&bit) = stem_to_bit.get(low.as_str()) {
                        candidate_masks[ci] |= bit;
                    }
                }
            }
        }

        Ok(QueryFacetCoverage {
            facet_idfs: facets.into_iter().map(|(_, w, _)| w).collect(),
            candidate_masks,
        })
    }

    /// Deterministic, zero-LLM, zero-neural irregular-morphology and directional
    /// concept-lattice probe over the already-scoped inverted index.
    ///
    /// Strictly speaker-gated when the query names a person, IDF-weighted,
    /// declarative-only (never rescues pure questions), and excludes terms
    /// already matched verbatim in the query so exact lexical hits stay primary.
    pub fn concept_bridge_probe(
        &self,
        query: &str,
        max_results: usize,
    ) -> anyhow::Result<Vec<ConceptBridgeHit>> {
        self.concept_bridge_probe_prepared(&ConversationQuery::new(query), max_results)
    }

    /// Like [`Self::concept_bridge_probe`], sharing query analysis with other probes.
    pub fn concept_bridge_probe_prepared(
        &self,
        prepared: &ConversationQuery<'_>,
        max_results: usize,
    ) -> anyhow::Result<Vec<ConceptBridgeHit>> {
        let query = prepared.text;
        let n = self.slots.len();
        if n == 0 || max_results == 0 {
            return Ok(Vec::new());
        }
        let expansions = expand_query_terms(query);
        if expansions.is_empty() {
            return Ok(Vec::new());
        }
        let raw_q_terms = prepared.tokens()?;
        let stem_map = lexicon_stem_cache()?;

        let morph_df_cap = ((n as f64 * 0.14) as usize).max(16);
        let concept_df_cap = ((n as f64 * 0.08) as usize).max(14);
        let min_concept_idf = if n >= 40 { 2.35 } else { 0.05 };
        let min_morph_idf = if n >= 40 { 1.40 } else { 0.05 };

        // Visit stems in a fixed order. This fixes both floating-point addition
        // order and the winning witness when two contributions tie.
        let mut targets: BTreeMap<String, (f64, String, bool, &[Posting])> = BTreeMap::new();
        for exp in expansions {
            let Some(stem) = stem_map.get(exp.target_term).cloned() else {
                continue;
            };
            if stem.len() < 3
                || raw_q_terms.contains(&stem)
                || ROLES.contains(&stem.as_str())
                || self.speaker_terms.contains_key(&stem)
            {
                continue;
            }
            let Some(list) = self.words.get(stem.as_str()) else {
                continue;
            };
            let is_morph = exp.kind == ExpansionKind::Morphology;
            let df_cap = if is_morph {
                morph_df_cap
            } else {
                concept_df_cap
            };
            if list.is_empty() || list.len() > df_cap {
                continue;
            }
            let w = idf(n as f64, list.len());
            if w < if is_morph {
                min_morph_idf
            } else {
                min_concept_idf
            } {
                continue;
            }
            let eff_w = w * exp.weight;
            match targets.get_mut(&stem) {
                Some(prev) if eff_w > prev.0 => {
                    *prev = (eff_w, exp.source_term, is_morph, list.as_slice());
                }
                Some(_) => {}
                None => {
                    targets.insert(stem, (eff_w, exp.source_term, is_morph, list.as_slice()));
                }
            }
        }
        if targets.is_empty() {
            return Ok(Vec::new());
        }

        let msg_word_mean = (self.total_words as f64).max(1.0) / n as f64;
        let speaker_ctx = self.speaker_cue.then(|| self.speaker_context(query));

        // slot -> (total_score, best_contrib, hit_count, best_query_term, best_stem, any_morph)
        let mut acc: HashMap<usize, (f64, f64, usize, String, String, bool)> = HashMap::new();
        for (stem, (eff_w, q_term, is_morph, list)) in targets {
            for p in list {
                let s = p.slot as usize;
                let slot = &self.slots[s];
                if slot.profile.is_question || slot.profile.assertiveness < 0.45 {
                    continue;
                }
                let spk_mult = match &speaker_ctx {
                    Some(ctx) => match self.slot_speaker_alignment(s, ctx) {
                        Some(true) => 1.25,
                        Some(false) => 0.25,
                        None if ctx.anyone => 0.65,
                        None => 1.0,
                    },
                    None => 1.0,
                };
                let contrib = eff_w
                    * spk_mult
                    * bm25(
                        p.count as usize,
                        f64::from(self.slot_words[s]) / msg_word_mean,
                    );
                let entry = acc
                    .entry(s)
                    .or_insert_with(|| (0.0, 0.0, 0, q_term.clone(), stem.clone(), is_morph));
                entry.0 += contrib;
                entry.2 += 1;
                entry.5 |= is_morph;
                if contrib > entry.1 {
                    entry.1 = contrib;
                    entry.3 = q_term.clone();
                    entry.4 = stem.clone();
                }
            }
        }
        if acc.is_empty() {
            return Ok(Vec::new());
        }

        let max_idf = idf(n as f64, 1).max(0.5);
        let min_conf = if n >= 40 { 0.18 } else { 0.05 };
        let mut ranked: Vec<(usize, f64, String, String, bool)> = acc
            .into_iter()
            .filter_map(|(s, (total, best, count, q_term, stem, any_morph))| {
                // Sublinear multi-target combination + mild multi-concept boost.
                let sub = best + 0.40 * (total - best);
                let multi_mult = if count >= 2 { 1.15 } else { 1.0 };
                let scale = if any_morph {
                    max_idf * 1.45
                } else {
                    max_idf * 1.85
                };
                let eff = sub * multi_mult;
                let conf = (eff / (eff + scale)).clamp(0.0, 1.0);
                (conf >= min_conf).then_some((s, conf, q_term, stem, any_morph))
            })
            .collect();
        ranked.sort_unstable_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| self.cmp_slot_order(a.0, b.0))
        });
        ranked.truncate(max_results);

        Ok(ranked
            .into_iter()
            .map(
                |(s, score, query_term, matched_term, is_morphology)| ConceptBridgeHit {
                    key: self.slots[s].key.to_string(),
                    score,
                    query_term,
                    matched_term,
                    is_morphology,
                },
            )
            .collect())
    }

    /// Resolve blake3 content digests (e.g. from knowledge-graph `DocumentNode`
    /// provenance) to indexed memory keys in this visibility-scoped index.
    pub fn keys_for_digests(&self, digests: &[[u8; 32]]) -> Vec<String> {
        if digests.is_empty() {
            return Vec::new();
        }
        let postings = self
            .digest_slots
            .get_or_init(|| DigestSlots::build(&self.slots));
        let mut found = Vec::new();
        for digest in digests.iter().collect::<HashSet<_>>() {
            if let Some(&head) = postings.heads.get(digest) {
                let mut id = head;
                while id != u32::MAX {
                    found.push(id);
                    id = postings.previous[id as usize];
                }
            }
        }
        // Appended slots can precede older ones in reading order.
        found.sort_unstable_by(|&a, &b| self.cmp_slot_order(a as usize, b as usize));
        found
            .into_iter()
            .map(|s| self.slots[s as usize].key.to_string())
            .collect()
    }

    /// Score pairs of turns in one conversation that carry different query
    /// terms, for terms that no single turn holds together. Returns each turn
    /// with such a partner once, in no particular order. At most 64 terms.
    fn split_evidence<T>(
        &self,
        terms: &[(T, f64, &[Posting])],
        max_turn_gap: usize,
    ) -> Vec<(usize, SplitScore)> {
        // The terms each turn carries, one bit per term.
        let mut carried = vec![0u64; self.slots.len()];
        let mut touched = Vec::new();
        for (term, (_, _, list)) in terms.iter().enumerate() {
            for p in *list {
                let mask = &mut carried[p.slot as usize];
                if *mask == 0 {
                    touched.push(p.slot);
                }
                *mask |= 1 << term;
            }
        }
        // Record which query landmark pairs ALREADY co-occur on at least one single
        // turn anywhere in the scoped index. When (ta, tb) already co-occurs on one
        // turn, a split-turn pair is not missing single-turn evidence and must not
        // invert single-hop rankings.
        let mut together = vec![0u64; terms.len()];
        for &s in &touched {
            let mask = carried[s as usize];
            if mask.count_ones() >= 2 {
                bits(mask).for_each(|term| together[term] |= mask);
            }
        }
        // Turns of eligible conversations in reading order.
        let mut turns: Vec<(u32, usize, u32)> = Vec::with_capacity(touched.len());
        for s in touched {
            let group = self.slot_conv[s as usize];
            let conv = &self.convs[group as usize];
            if conv.id.is_none()
                || conv.slots.len() < 2
                || (self.isolate_notes && conv.labeled_count == 0)
            {
                continue;
            }
            let slot = &self.slots[s as usize];
            if slot.at.is_some() {
                turns.push((group, slot.pos, s));
            }
        }
        turns.sort_unstable();

        let mut found = Vec::new();
        let mut partners = Vec::new();
        for turns in turns.chunk_by(|a, b| a.0 == b.0) {
            if turns.len() < 2 {
                continue;
            }
            let mut scores = vec![SplitScore::default(); turns.len()];
            for (i, &(group, pos, s)) in turns.iter().enumerate() {
                partners.clear();
                let mut through = pos;
                for (j, &(_, next, other)) in turns.iter().enumerate().skip(i + 1) {
                    let gap = next - pos;
                    // A tie or missing time anywhere on this span rules
                    // out all longer pairs with this anchor.
                    if gap > max_turn_gap || !self.ordered_span(group as usize, through, next) {
                        break;
                    }
                    through = next;
                    // Complementary to ±2 `nearby`: give full weight to mid-range gaps >= 3
                    // and gentle weight to gaps 1..=2 already covered by `nearby`.
                    let gap_mult = if gap >= 3 { 1.0 } else { 0.30 };
                    let spread = 1.0 + (gap as f64).log2();
                    partners.push((j, gap, gap_mult, spread, carried[other as usize]));
                }
                let mine = carried[s as usize];
                for ta in bits(mine) {
                    // Genuine split evidence: neither turn holds both, AND no single
                    // turn in the corpus already unifies this exact landmark pair.
                    let free = !(mine | together[ta]);
                    for &(j, gap, gap_mult, spread, theirs) in &partners {
                        if theirs & (1 << ta) != 0 {
                            continue;
                        }
                        for tb in bits(theirs & free) {
                            let score = gap_mult * (terms[ta].1 * terms[tb].1) / spread;
                            let partner = turns[j].2 as usize;
                            scores[i].add(score, ta, tb, partner, gap);
                            scores[j].add(score, tb, ta, s as usize, gap);
                        }
                    }
                }
            }
            let paired = turns.iter().zip(scores).filter(|(_, x)| x.total > 0.0);
            found.extend(paired.map(|(turn, score)| (turn.2 as usize, score)));
        }
        found
    }

    fn ordered_span(&self, group: usize, from: usize, to: usize) -> bool {
        let slots = &self.convs[group].slots;
        (from + 1..=to).all(|i| self.slot_follows[slots[i] as usize])
    }

    /// Generate Shazam-style query landmark hashes for persisted SQLite
    /// constellation lookup over rare content terms in `query`.
    pub fn query_landmark_hashes(&self, query: &str) -> anyhow::Result<Vec<String>> {
        self.query_landmark_hashes_prepared(&ConversationQuery::new(query))
    }

    /// Like [`Self::query_landmark_hashes`], sharing query analysis with other probes.
    pub fn query_landmark_hashes_prepared(
        &self,
        prepared: &ConversationQuery<'_>,
    ) -> anyhow::Result<Vec<String>> {
        let mut hashes = Vec::new();
        self.visit_query_landmarks(prepared, |hash, _, _, _| hashes.push(hash))?;
        Ok(hashes)
    }

    fn visit_query_landmarks<'a>(
        &self,
        prepared: &'a ConversationQuery<'_>,
        mut visit: impl FnMut(String, &'a str, &'a str, &'static str),
    ) -> anyhow::Result<()> {
        let n = self.slots.len();
        if n < 2 {
            return Ok(());
        }
        let df_cap = ((n as f64 * 0.10) as usize).max(12);
        let min_idf = if n >= 40 { 2.2 } else { 0.05 };
        let raw_terms = &prepared.tokens()?.terms;
        let mut terms: Vec<&str> = Vec::new();
        for (term, _) in raw_terms {
            if terms.len() >= 10
                || term.len() < 3
                || ROLES.contains(&term.as_str())
                || self.speaker_terms.contains_key(term)
            {
                continue;
            }
            if let Some(list) = self.words.get(term.as_str()) {
                if !list.is_empty() && list.len() <= df_cap && idf(n as f64, list.len()) >= min_idf
                {
                    terms.push(term);
                }
            }
        }
        if terms.len() < 2 {
            return Ok(());
        }
        for i in 0..terms.len() {
            for j in (i + 1)..terms.len() {
                for bucket in ["near", "mid", "wide", "cross"] {
                    let hash = crate::fingerprint::make_landmark_constellation_hash(
                        terms[i], terms[j], bucket,
                    );
                    visit(hash, terms[i], terms[j], bucket);
                }
            }
        }
        Ok(())
    }

    /// A stored hash is only a nomination. Recover its two actual terms and
    /// recheck the positions, order, gap, isolation and split evidence now.
    pub(crate) fn persisted_landmark_hits(
        &self,
        prepared: &ConversationQuery<'_>,
        max_gap: usize,
        limit: usize,
        load: impl FnOnce(&[String]) -> anyhow::Result<Vec<(String, String, String)>>,
    ) -> anyhow::Result<Vec<ConstellationHit>> {
        let mut hashes = Vec::new();
        let mut terms = HashMap::new();
        self.visit_query_landmarks(prepared, |hash, left, right, bucket| {
            hashes.push(hash.clone());
            terms.insert(hash, (left, right, bucket));
        })?;
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let has = |word: &str, slot: usize| {
            self.words[word]
                .binary_search_by_key(&(slot as u32), |p| p.slot)
                .is_ok()
        };
        let mut shared = HashMap::new();
        let mut hits = HashMap::<usize, (usize, ConstellationHit)>::new();
        for (ka, kb, hash) in load(&hashes)? {
            let Some(&(left, right, bucket)) = terms.get(&hash) else {
                continue;
            };
            let (Some(&a), Some(&b)) = (
                self.key_to_slot.get(ka.as_str()),
                self.key_to_slot.get(kb.as_str()),
            ) else {
                continue;
            };
            let Some(group) = self.slot_episode_group(&ka) else {
                continue;
            };
            let start = self.slots[a].pos;
            let end = self.slots[b].pos;
            let gap = end.saturating_sub(start);
            if self.slots[b].conv != group
                || gap == 0
                || gap > max_gap
                || crate::fingerprint::landmark_gap_bucket(gap) != bucket
                || !self.ordered_span(group, start, end)
            {
                continue;
            }
            let (ta, tb) = if has(left, a) && has(right, b) {
                (left, right)
            } else if has(right, a) && has(left, b) {
                (right, left)
            } else {
                continue;
            };
            // A single current message containing both terms supersedes
            // this split nomination, just as in the live probe.
            if *shared
                .entry((left, right))
                .or_insert_with(|| self.words[left].iter().any(|p| has(right, p.slot as usize)))
            {
                continue;
            }
            for (me, partner, anchor, target) in [(a, b, ta, tb), (b, a, tb, ta)] {
                let partner_key = self.slots[partner].key.as_ref();
                let make = || ConstellationHit {
                    key: self.slots[me].key.to_string(),
                    score: 0.0,
                    anchor_term: anchor.to_owned(),
                    target_term: target.to_owned(),
                    partner_key: partner_key.to_owned(),
                    turn_gap: gap,
                    same_episode: true,
                };
                let (count, hit) = hits.entry(me).or_insert_with(|| (0, make()));
                *count += 1;
                if (gap, partner_key, anchor, target)
                    < (
                        hit.turn_gap,
                        hit.partner_key.as_str(),
                        hit.anchor_term.as_str(),
                        hit.target_term.as_str(),
                    )
                {
                    *hit = make();
                }
            }
        }
        let mut matches: Vec<_> = hits
            .into_values()
            .map(|(count, mut hit)| {
                hit.score = 0.85 * (count as f64 / (count as f64 + 1.5));
                hit
            })
            .collect();
        matches.sort_unstable_by(|a, b| b.score.total_cmp(&a.score).then(a.key.cmp(&b.key)));
        matches.truncate(limit);
        Ok(matches)
    }

    /// Extract durable Shazam-style landmark constellation rows
    /// `(anchor_key, target_key, hash, gap_bucket)` across indexed episodes for
    /// persistent SQLite storage.
    pub fn extract_landmark_constellations(
        &self,
        max_turn_gap: usize,
        max_pairs_per_conv: usize,
    ) -> Vec<(String, String, String, &'static str)> {
        let n = self.slots.len();
        if n < 2 || max_turn_gap == 0 || max_pairs_per_conv == 0 {
            return Vec::new();
        }
        let df_cap = ((n as f64 * 0.08) as usize).max(10);
        let min_idf = if n >= 40 { 2.5 } else { 0.05 };
        // Only the strongest term and one alternative can enter a pair.
        // Borrow each word from the postings, even in very long transcripts.
        let mut top = vec![[("", 0.0_f64); 2]; n];
        let beats = |a: (&str, f64), b: (&str, f64)| a.1 > b.1 || (a.1 == b.1 && a.0 < b.0);
        for (term, list) in &self.words {
            if term.len() < 3
                || list.is_empty()
                || list.len() > df_cap
                || ROLES.contains(&term.as_str())
                || self.speaker_terms.contains_key(term)
            {
                continue;
            }
            let weight = idf(n as f64, list.len());
            if weight < min_idf {
                continue;
            }
            let candidate = (term.as_str(), weight);
            for p in list {
                let best = &mut top[p.slot as usize];
                if beats(candidate, best[0]) {
                    best[1] = best[0];
                    best[0] = candidate;
                } else if beats(candidate, best[1]) {
                    best[1] = candidate;
                }
            }
        }

        let mut out = Vec::new();
        let mut pairs = Vec::<(f64, usize, usize)>::new();
        let first = |a: &(f64, usize, usize), b: &(f64, usize, usize)| {
            b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2))
        };
        let batch = max_pairs_per_conv.saturating_mul(2).max(128);
        let mut conversations: Vec<_> = self
            .convs
            .iter()
            .filter(|c| c.id.is_some() && c.slots.len() >= 2)
            .collect();
        conversations.sort_unstable_by_key(|c| &c.id);
        for conv in conversations {
            if self.isolate_notes && conv.labeled_count == 0 {
                continue;
            }
            pairs.clear();
            for (i, &anchor) in conv.slots.iter().enumerate() {
                let (ta, wa) = top[anchor as usize][0];
                if ta.is_empty() {
                    continue;
                }
                let end = (i + 1).saturating_add(max_turn_gap).min(conv.slots.len());
                for j in (i + 1)..end {
                    let target = conv.slots[j] as usize;
                    if !self.slot_follows[target] {
                        break;
                    }
                    let (tb, wb) = top[target][usize::from(top[target][0].0 == ta)];
                    if tb.is_empty() {
                        continue;
                    }
                    let score = (wa * wb) / (1.0 + ((j - i) as f64).log2());
                    pairs.push((score, i, j));
                    if pairs.len() >= batch {
                        pairs.select_nth_unstable_by(max_pairs_per_conv - 1, first);
                        pairs.truncate(max_pairs_per_conv);
                    }
                }
            }
            if pairs.len() > max_pairs_per_conv {
                pairs.select_nth_unstable_by(max_pairs_per_conv - 1, first);
                pairs.truncate(max_pairs_per_conv);
            }
            pairs.sort_unstable_by(first);
            // Allocate strings and hash only retained pairs.
            for &(_, i, j) in &pairs {
                let a = conv.slots[i] as usize;
                let b = conv.slots[j] as usize;
                let ta = top[a][0].0;
                let tb = top[b][usize::from(top[b][0].0 == ta)].0;
                let bucket = crate::fingerprint::landmark_gap_bucket(j - i);
                out.push((
                    self.slots[a].key.to_string(),
                    self.slots[b].key.to_string(),
                    crate::fingerprint::make_landmark_constellation_hash(ta, tb, bucket),
                    bucket,
                ));
            }
        }
        out
    }

    /// Return the top `pool_limit` lexical+speaker+nearby+conversation candidates
    /// without truncating to a tight byte cap, allowing downstream multi-channel
    /// fusion (Spectrography, Constellation, ACR) to promote deep evidence.
    pub fn lexical_pool(
        &self,
        query: &str,
        pool_limit: usize,
    ) -> anyhow::Result<Vec<ConversationMatch>> {
        self.search(query, pool_limit, usize::MAX)
    }

    /// Shazam-style cross-memory temporal landmark constellation probe over the
    /// already-scoped inverted word index. Finds pairs of distinct turns within
    /// the same conversation (`1 <= turn_gap <= max_turn_gap`) carrying distinct
    /// query landmarks (`q_u` on turn A, `q_v` on turn B) that do NOT already
    /// co-occur on any single turn in the index, scoring them with sublinear
    /// multi-pair accumulation and gentle length normalization.
    pub fn constellation_probe(
        &self,
        query: &str,
        max_turn_gap: usize,
        max_results: usize,
    ) -> anyhow::Result<Vec<ConstellationHit>> {
        self.constellation_probe_prepared(&ConversationQuery::new(query), max_turn_gap, max_results)
    }

    /// Like [`Self::constellation_probe`], sharing query analysis with other probes.
    pub fn constellation_probe_prepared(
        &self,
        prepared: &ConversationQuery<'_>,
        max_turn_gap: usize,
        max_results: usize,
    ) -> anyhow::Result<Vec<ConstellationHit>> {
        let query = prepared.text;
        let n = self.slots.len();
        if n < 2 || max_turn_gap == 0 || max_results == 0 {
            return Ok(Vec::new());
        }
        let msg_word_mean = (self.total_words as f64).max(1.0) / n as f64;
        let speaker_terms = &self.speaker_terms;
        let raw_terms = &prepared.tokens()?.terms;
        // Only pair genuine rare content landmarks (skip high-DF chatter words and speaker names).
        let df_cap = ((n as f64 * 0.10) as usize).max(12);
        let min_idf = if n >= 40 { 2.2 } else { 0.05 };
        // Raw terms are already grouped by stem. Keep references to the
        // query and static morphology cache until the winners are known.
        let mut terms: Vec<(&str, f64, &[Posting])> = Vec::new();
        for (term, _) in raw_terms {
            if terms.len() >= 64
                || term.len() < 3
                || ROLES.contains(&term.as_str())
                || speaker_terms.contains_key(term)
            {
                continue;
            }
            if let Some(list) = self.words.get(term.as_str()) {
                if !list.is_empty() && list.len() <= df_cap {
                    let w = idf(n as f64, list.len());
                    if w >= min_idf {
                        terms.push((term.as_str(), w, list.as_slice()));
                    }
                }
            }
        }
        // Irregular-morphology landmark rescue for Constellation: when a query
        // carries an irregular form (e.g. "bought", "children", "competitions")
        // whose exact stem is absent or rare, include its exact morphological
        // peers ("buy", "kids", "contest") so split-evidence pairs still lock.
        let mut morph_candidates: Vec<&'static str> = Vec::new();
        for raw_w in query.split(|c: char| !c.is_alphanumeric()) {
            if raw_w.len() < 3 && raw_w.is_ascii() {
                continue;
            }
            let lw = raw_w.to_lowercase();
            if lw.len() >= 3 {
                for &v in morphology_variants(&lw) {
                    if !morph_candidates.contains(&v) {
                        morph_candidates.push(v);
                    }
                }
            }
        }
        if !morph_candidates.is_empty() && terms.len() < 64 {
            let stem_map = lexicon_stem_cache()?;
            for v in morph_candidates {
                let Some(stem) = stem_map.get(v) else {
                    continue;
                };
                if terms.len() >= 64
                    || stem.len() < 3
                    || ROLES.contains(&stem.as_str())
                    || speaker_terms.contains_key(stem)
                    || terms.iter().any(|&(seen, _, _)| seen == stem)
                {
                    continue;
                }
                if let Some(list) = self.words.get(stem.as_str()) {
                    if !list.is_empty() && list.len() <= df_cap {
                        let w = idf(n as f64, list.len()) * 0.90;
                        if w >= min_idf {
                            terms.push((stem.as_str(), w, list.as_slice()));
                        }
                    }
                }
            }
        }
        if terms.len() < 2 {
            return Ok(Vec::new());
        }

        let acc = self.split_evidence(&terms, max_turn_gap);
        if acc.is_empty() {
            return Ok(Vec::new());
        }
        // Sublinear multi-pair accumulation + gentle turn-length normalization +
        // unified speaker-polarity alignment so target-speaker split-evidence
        // pairs outrank verbose off-speaker chatter.
        let speaker_ctx = self.speaker_cue.then(|| self.speaker_context(query));
        let max_idf = idf(n as f64, 1).max(0.5);
        let scale = (max_idf * 1.15).max(0.5);
        let min_conf = if n >= 40 { 0.18 } else { 0.05 };
        let mut ranked: Vec<(usize, f64, usize, usize, usize, usize)> = acc
            .into_iter()
            .map(|(s, pair)| {
                let sublinear = pair.best + 0.45 * (pair.total - pair.best);
                let excess_len = (f64::from(self.slot_words[s]) / msg_word_mean - 1.0).max(0.0);
                let len_norm = 1.0 / (1.0 + 0.12 * excess_len);
                let spk_mult = match &speaker_ctx {
                    Some(ctx) => match self.slot_speaker_alignment(s, ctx) {
                        Some(true) => 1.12,
                        Some(false) => 0.62,
                        None => 1.0,
                    },
                    None => 1.0,
                };
                let eff = sublinear * len_norm * spk_mult;
                let conf = (eff / (eff + scale)).clamp(0.0, 1.0);
                (s, conf, pair.anchor, pair.target, pair.partner, pair.gap)
            })
            .filter(|v| v.1 >= min_conf)
            .collect();
        ranked.sort_unstable_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| self.cmp_slot_order(a.0, b.0))
        });
        ranked.truncate(max_results);

        Ok(ranked
            .into_iter()
            .map(
                |(s, score, anchor_t, target_t, partner, gap)| ConstellationHit {
                    key: self.slots[s].key.to_string(),
                    score,
                    anchor_term: terms[anchor_t].0.to_owned(),
                    target_term: terms[target_t].0.to_owned(),
                    partner_key: self.slots[partner].key.to_string(),
                    turn_gap: gap,
                    same_episode: true,
                },
            )
            .collect())
    }

    /// Resonance-Gated ACR structural probe:
    /// 1. Extracts ultra-rare bridging landmarks from top lexical `seed_texts`
    ///    (excluding query terms, stopwords, speaker labels, and high-DF words)
    ///    to discover turns in OTHER conversations sharing those rare entities/concepts.
    /// 2. Collects mid-range same-episode neighbors (`3..=max_episode_gap`) of
    ///    the top two seeds so downstream Spectrography v2 can cherry-pick
    ///    declarative answers sitting beyond ±2 `nearby`.
    pub fn acr_bridge_probe(
        &self,
        query: &str,
        seed_texts: &[(&str, &str)],
        max_bridges: usize,
        max_cross_results: usize,
        max_episode_gap: usize,
    ) -> anyhow::Result<Vec<AcrBridgeHit>> {
        self.acr_bridge_probe_prepared(
            &ConversationQuery::new(query),
            seed_texts,
            max_bridges,
            max_cross_results,
            max_episode_gap,
        )
    }

    /// Like [`Self::acr_bridge_probe`], sharing query analysis with other probes.
    pub fn acr_bridge_probe_prepared(
        &self,
        prepared: &ConversationQuery<'_>,
        seed_texts: &[(&str, &str)],
        max_bridges: usize,
        max_cross_results: usize,
        max_episode_gap: usize,
    ) -> anyhow::Result<Vec<AcrBridgeHit>> {
        if self.slots.len() < 2 || seed_texts.is_empty() {
            return Ok(Vec::new());
        }
        let keys: Vec<_> = seed_texts.iter().map(|(key, _)| *key).collect();
        let seeds = prepare_bridge_seeds(seed_texts.iter().map(|(_, text)| *text))?;
        self.bridge_hits(
            prepared,
            &keys,
            &seeds,
            max_bridges,
            max_cross_results,
            max_episode_gap,
        )
    }

    /// Read only uncached, version-checked seeds from an authorized snapshot.
    /// The loader is called at most once, with distinct bodies in seed order.
    /// No lock is held while reading the store or tokenizing.
    pub fn acr_from_index(
        &self,
        prepared: &ConversationQuery<'_>,
        keys: &[&str],
        max_bridges: usize,
        max_cross_results: usize,
        max_episode_gap: usize,
        load: impl FnOnce(&[&str]) -> anyhow::Result<Vec<String>>,
    ) -> anyhow::Result<Vec<AcrBridgeHit>> {
        if self.slots.len() < 2 || keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut digests = Vec::with_capacity(keys.len());
        for &key in keys {
            digests.push(
                *self
                    .evidence_digest(key, EvidenceSelection::All)
                    .ok_or_else(|| anyhow::anyhow!("unknown bridge seed"))?,
            );
        }
        let mut seeds: Vec<_> = {
            let cache = self.seed_cache.0.lock().unwrap_or_else(|e| e.into_inner());
            digests
                .iter()
                .map(|d| cache.by_digest.get(d).cloned())
                .collect()
        };
        if seeds.iter().any(Option::is_none) {
            let mut missing = Vec::new();
            let mut unique = HashMap::new();
            for (i, seed) in seeds.iter().enumerate() {
                if seed.is_none() {
                    unique.entry(digests[i]).or_insert_with(|| {
                        missing.push(keys[i]);
                        missing.len() - 1
                    });
                }
            }
            let texts = load(&missing)?;
            anyhow::ensure!(texts.len() == missing.len(), "incomplete bridge snapshot");
            for (digest, &i) in &unique {
                anyhow::ensure!(
                    blake3::hash(texts[i].as_bytes()).as_bytes() == digest,
                    "changed bridge seed"
                );
            }
            let fresh = prepare_bridge_seeds(texts.iter().map(String::as_str))?;
            let mut cache = self.seed_cache.0.lock().unwrap_or_else(|e| e.into_inner());
            for (seed, &digest) in seeds.iter_mut().zip(&digests) {
                if seed.is_none() {
                    let entry = &fresh[unique[&digest]];
                    cache.insert(digest, Arc::clone(entry));
                    *seed = Some(Arc::clone(entry));
                }
            }
        }
        let seeds: Vec<_> = seeds
            .into_iter()
            .map(|s| s.expect("all seeds loaded"))
            .collect();
        self.bridge_hits(
            prepared,
            keys,
            &seeds,
            max_bridges,
            max_cross_results,
            max_episode_gap,
        )
    }

    fn bridge_hits(
        &self,
        prepared: &ConversationQuery<'_>,
        keys: &[&str],
        seeds: &[Arc<BridgeSeed>],
        max_bridges: usize,
        max_cross_results: usize,
        max_episode_gap: usize,
    ) -> anyhow::Result<Vec<AcrBridgeHit>> {
        let query = prepared.text;
        let n = self.slots.len();
        let msg_word_mean = (self.total_words as f64).max(1.0) / n as f64;
        let speaker_terms = &self.speaker_terms;
        let speaker_ctx = self.speaker_cue.then(|| self.speaker_context(query));
        let query_set = prepared.tokens()?;
        let df_max = ((n as f64 * 0.035) as usize).clamp(12, 80);
        let min_bridge_idf = if n >= 40 { 3.0 } else { 0.05 };
        let ultra_rare_idf = if n >= 40 { 4.2 } else { 0.05 };

        // Keep terms borrowed until a bridge actually wins. PMI and rare
        // terms need only distinguish one contributing conversation from
        // more than one. Keep separate counts: only the first five seeds
        // contribute to rare bridges, while PMI sees the entire seed pool.
        struct Term<'a> {
            list: &'a [Posting],
            first: &'a str,
            first_conv: usize,
            last_seed: usize,
            count: usize,
            multiple: bool,
            rare: Option<Rare<'a>>,
        }
        struct Rare<'a> {
            key: &'a str,
            single_conv: Option<usize>,
            count: usize,
            proper: bool,
        }
        let mut terms = hashbrown::HashMap::<&str, Term<'_>>::new();
        let mut bigrams = hashbrown::HashMap::<(&str, &str), (&str, Vec<usize>)>::new();
        let mut seed_slots: Vec<(usize, &str)> = Vec::new();
        let mut seed_slot_set: HashSet<usize> = HashSet::new();

        let pmi_df_cap = ((n as f64 * 0.08) as usize).clamp(16, 160);
        let bigram_single_cap = ((n as f64 * 0.12) as usize).clamp(40, 500);

        for (seed_pos, (&seed_key, seed)) in keys.iter().zip(seeds).enumerate() {
            let Some(&s_idx) = self.key_to_slot.get(seed_key) else {
                continue;
            };
            let s_conv = self.slot_conv[s_idx] as usize;
            seed_slots.push((s_idx, seed_key));
            if seed_pos < 3 {
                seed_slot_set.insert(s_idx);
            }

            let proper_raw = &seed.proper;
            let content_seq: Vec<_> = seed
                .terms
                .iter()
                .filter(|term| !speaker_terms.contains_key(*term))
                .collect();

            // 1. Rare unigram cross-session bridges (from top 5 seeds to stay crisp)
            //    + Brain-local PMI co-occurrence accumulation across ALL seeds.
            for &word in &content_seq {
                let term = word.as_str();
                if query_set.contains(term) {
                    continue;
                }
                let entry = match terms.entry(term) {
                    hashbrown::hash_map::Entry::Occupied(entry) => {
                        let meta = entry.into_mut();
                        if meta.last_seed == seed_pos {
                            continue;
                        }
                        meta.last_seed = seed_pos;
                        meta
                    }
                    hashbrown::hash_map::Entry::Vacant(entry) => {
                        let Some(list) = self.words.get(term) else {
                            continue;
                        };
                        // The PMI frequency range contains the rare range.
                        if list.len() < 2 || list.len() > pmi_df_cap {
                            continue;
                        }
                        entry.insert(Term {
                            list,
                            first: seed_key,
                            first_conv: s_conv,
                            last_seed: seed_pos,
                            count: 0,
                            multiple: false,
                            rare: None,
                        })
                    }
                };
                entry.count += 1;
                entry.multiple |= entry.first_conv != s_conv;
                if seed_pos >= 5
                    || entry.list.len() > df_max
                    || !entry
                        .list
                        .iter()
                        .any(|p| self.slot_conv[p.slot as usize] as usize != s_conv)
                {
                    continue;
                }
                let rare = entry.rare.get_or_insert(Rare {
                    key: seed_key,
                    single_conv: Some(s_conv),
                    count: 0,
                    proper: false,
                });
                rare.count += 1;
                if rare.single_conv != Some(s_conv) {
                    rare.single_conv = None;
                }
                rare.proper |= proper_raw.iter().any(|raw| raw.starts_with(term));
            }

            // 2. Rare adjacent content-bigram bridges (from top 5 seeds): catches
            //    multi-word concepts like "home country" or "mental health" even when
            //    each individual word is too frequent for unigram ACR.
            if seed_pos < 5 && content_seq.len() >= 2 {
                let mut seed_bigrams = 0usize;
                for win in content_seq.windows(2) {
                    if seed_bigrams >= 16 {
                        break;
                    }
                    let (a, b) = (win[0], win[1]);
                    if a == b || (query_set.contains(a) && query_set.contains(b)) {
                        continue;
                    }
                    let (Some(la), Some(lb)) =
                        (self.words.get(a.as_str()), self.words.get(b.as_str()))
                    else {
                        continue;
                    };
                    if la.len() < 2
                        || lb.len() < 2
                        || la.len() > bigram_single_cap
                        || lb.len() > bigram_single_cap
                    {
                        continue;
                    }
                    let pair = if a <= b {
                        (a.as_str(), b.as_str())
                    } else {
                        (b.as_str(), a.as_str())
                    };
                    let (_, groups) = bigrams
                        .entry(pair)
                        .or_insert_with(|| (seed_key, Vec::new()));
                    // At most five seed conversations. Repeated bigrams
                    // still count against the per-seed limit below.
                    if !groups.contains(&s_conv) {
                        groups.push(s_conv);
                    }
                    seed_bigrams += 1;
                }
            }
        }

        let mut bridge_terms: Vec<_> = terms
            .iter()
            .filter_map(|(&term, meta)| {
                let rare = meta.rare.as_ref()?;
                let base_idf = idf(n as f64, meta.list.len());
                if base_idf < min_bridge_idf
                    || (!rare.proper && rare.count < 2 && base_idf < ultra_rare_idf)
                {
                    return None;
                }
                let consensus = 1.0 + 0.65 * (rare.count.saturating_sub(1) as f64);
                let proper_mult = if rare.proper { 1.45 } else { 1.0 };
                Some((term, base_idf * consensus * proper_mult, rare, meta.list))
            })
            .collect();
        bridge_terms.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        bridge_terms.truncate(max_bridges);

        // Score cross-session turns containing those rare bridging landmarks.
        // slot -> (score, terms, strongest_term_score, seed_key)
        let mut cross_acc = hashbrown::HashMap::<usize, (f64, Vec<String>, f64, &str)>::new();
        for (term, weight, rare, list) in bridge_terms {
            for p in list {
                let s = p.slot as usize;
                let c = self.slot_conv[s] as usize;
                if rare.single_conv == Some(c) {
                    continue;
                }
                let spk_mult = match &speaker_ctx {
                    Some(ctx) => match self.slot_speaker_alignment(s, ctx) {
                        Some(true) => 1.15,
                        Some(false) => 0.55,
                        None if ctx.anyone => 0.90,
                        None => 1.0,
                    },
                    None => 1.0,
                };
                let contrib = weight
                    * spk_mult
                    * bm25(
                        p.count as usize,
                        f64::from(self.slot_words[s]) / msg_word_mean,
                    );
                let entry = cross_acc
                    .entry(s)
                    .or_insert_with(|| (0.0, Vec::new(), 0.0, rare.key));
                entry.0 += contrib;
                // Each distinct bridge term has one posting per slot.
                entry.1.push(term.to_owned());
                if contrib > entry.2 {
                    entry.2 = contrib;
                    entry.3 = rare.key;
                }
            }
        }

        // Merge rare cross-session bigram bridges (exact two-pointer sorted slot intersection).
        type ScoredBigram<'a> = (String, f64, Vec<usize>, &'a str, Vec<usize>);
        let mut scored_bigrams: Vec<ScoredBigram> = Vec::new();
        for ((a, b), (seed_key, seed_convs)) in bigrams {
            let (Some(la), Some(lb)) = (self.words.get(a), self.words.get(b)) else {
                continue;
            };
            let shared = intersect_posting_slots(la, lb);
            if shared.len() < 2 || shared.len() > 18 {
                continue;
            }
            let crosses = shared
                .iter()
                .any(|&s| !seed_convs.contains(&(self.slot_conv[s] as usize)));
            if !crosses {
                continue;
            }
            let pair_idf = idf(n as f64, shared.len());
            if n >= 40 && pair_idf < 3.6 {
                continue;
            }
            let consensus = 1.0 + 0.45 * (seed_convs.len().saturating_sub(1) as f64);
            let weight = pair_idf * 1.35 * consensus;
            scored_bigrams.push((format!("{a}+{b}"), weight, shared, seed_key, seed_convs));
        }
        scored_bigrams.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored_bigrams.truncate(max_bridges);
        for (label, weight, shared, seed_key, seed_convs) in scored_bigrams {
            for s in shared {
                let c = self.slot_conv[s] as usize;
                if seed_convs.len() == 1 && seed_convs.contains(&c) {
                    continue;
                }
                let spk_mult = match &speaker_ctx {
                    Some(ctx) => match self.slot_speaker_alignment(s, ctx) {
                        Some(true) => 1.20,
                        Some(false) => 0.50,
                        None if ctx.anyone => 0.90,
                        None => 1.0,
                    },
                    None => 1.0,
                };
                let contrib =
                    weight * spk_mult * bm25(1, f64::from(self.slot_words[s]) / msg_word_mean);
                let entry = cross_acc
                    .entry(s)
                    .or_insert_with(|| (0.0, Vec::new(), 0.0, seed_key));
                entry.0 += contrib;
                if !entry.1.contains(&label) {
                    entry.1.push(label.clone());
                }
                if contrib > entry.2 {
                    entry.2 = contrib;
                    entry.3 = seed_key;
                }
            }
        }

        let mut out: Vec<AcrBridgeHit> = Vec::new();
        let mut cross_emitted_slots: HashSet<usize> = HashSet::new();
        if !cross_acc.is_empty() && max_cross_results > 0 {
            // Self-scaling sigmoid saturation calibrated to the corpus's own peak IDF.
            let max_idf = idf(n as f64, 1).max(0.5);
            let scale = (max_idf * 1.6).max(0.5);
            let min_conf = if n >= 40 { 0.20 } else { 0.05 };
            let mut ranked: Vec<(usize, f64, Vec<String>, &str)> = cross_acc
                .into_iter()
                .map(|(s, (sc, terms, _, seed))| {
                    let conf = (sc / (sc + scale)).clamp(0.0, 1.0);
                    (s, conf, terms, seed)
                })
                .filter(|v| v.1 >= min_conf)
                .collect();
            ranked.sort_unstable_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| self.cmp_slot_order(a.0, b.0))
            });
            ranked.truncate(max_cross_results);
            cross_emitted_slots = ranked.iter().map(|v| v.0).collect();
            let mut reply_handoffs: Vec<AcrBridgeHit> = Vec::new();
            for (s, score, terms, seed_key) in ranked {
                // Complete two-turn cross-session dialogue hops: when a strong bridge
                // lands on a turn (especially a question or prompt), also emit its
                // immediate declarative follow-up in that same conversation.
                if score >= 0.40 {
                    let c = self.slot_conv[s] as usize;
                    let conv = &self.convs[c];
                    if conv.id.is_some() && !(self.isolate_notes && conv.labeled_count == 0) {
                        let next_pos = self.slots[s].pos + 1;
                        if let Some(&ns_u32) = conv.slots.get(next_pos) {
                            let ns = ns_u32 as usize;
                            let next_slot = &self.slots[ns];
                            if next_slot.follows
                                && next_slot.at.is_some()
                                && !next_slot.profile.is_question
                                && next_slot.profile.assertiveness >= 0.55
                                && cross_emitted_slots.insert(ns)
                            {
                                let mult = if self.slots[s].profile.is_question {
                                    0.72
                                } else {
                                    0.55
                                };
                                reply_handoffs.push(AcrBridgeHit {
                                    key: next_slot.key.to_string(),
                                    score: score * mult,
                                    bridge_terms: terms.clone(),
                                    seed_key: seed_key.to_owned(),
                                    via_key: Some(self.slots[s].key.to_string()),
                                    kind: AcrBridgeKind::CrossSessionBridge,
                                });
                            }
                        }
                    }
                }
                out.push(AcrBridgeHit {
                    key: self.slots[s].key.to_string(),
                    score,
                    bridge_terms: terms,
                    seed_key: seed_key.to_owned(),
                    via_key: None,
                    kind: AcrBridgeKind::CrossSessionBridge,
                });
            }
            out.extend(reply_handoffs);
        }

        // 3. Brain-Local Episodic PMI Co-Occurrence Bridging (Distributional ACR v4):
        //    learns terms that strongly co-occur across the query's top lexical seeds
        //    relative to their background rate in THIS visible brain (zero external model).
        let n_seeds = seed_slots.len();
        if n_seeds >= 3 && max_cross_results > 0 {
            let mut pmi_terms: Vec<_> = terms
                .into_iter()
                .filter_map(|(term, meta)| {
                    let seed_df = meta.count;
                    if seed_df < 2 || (n >= 40 && !meta.multiple) {
                        return None;
                    }
                    let df = meta.list.len();
                    if df <= seed_df {
                        return None;
                    }
                    let p_cond = seed_df as f64 / n_seeds as f64;
                    let p_bg = df as f64 / n as f64;
                    let pmi = (p_cond / p_bg).ln();
                    let min_pmi = if n >= 40 { 2.15 } else { 0.80 };
                    if pmi < min_pmi {
                        return None;
                    }
                    let score = pmi * (seed_df as f64).ln_1p();
                    Some((term, score, meta.first, meta.list))
                })
                .collect();
            pmi_terms.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            pmi_terms.truncate(5);

            if !pmi_terms.is_empty() {
                let mut pmi_acc: hashbrown::HashMap<usize, (f64, Vec<String>, f64, &str)> =
                    hashbrown::HashMap::new();
                for (term, weight, seed_key, list) in pmi_terms {
                    let tag = format!("pmi:{term}");
                    for p in list {
                        let s = p.slot as usize;
                        if seed_slot_set.contains(&s) || cross_emitted_slots.contains(&s) {
                            continue;
                        }
                        let slot = &self.slots[s];
                        if slot.profile.is_question || slot.profile.assertiveness < 0.45 {
                            continue;
                        }
                        let spk_mult = match &speaker_ctx {
                            Some(ctx) => match self.slot_speaker_alignment(s, ctx) {
                                Some(true) => 1.25,
                                Some(false) => 0.30,
                                None if ctx.anyone => 0.70,
                                None => 1.0,
                            },
                            None => 1.0,
                        };
                        let contrib = weight
                            * spk_mult
                            * bm25(
                                p.count as usize,
                                f64::from(self.slot_words[s]) / msg_word_mean,
                            );
                        let entry = pmi_acc
                            .entry(s)
                            .or_insert_with(|| (0.0, Vec::new(), 0.0, seed_key));
                        entry.0 += contrib;
                        if !entry.1.contains(&tag) {
                            entry.1.push(tag.clone());
                        }
                        if contrib > entry.2 {
                            entry.2 = contrib;
                            entry.3 = seed_key;
                        }
                    }
                }
                if !pmi_acc.is_empty() {
                    let max_idf = idf(n as f64, 1).max(0.5);
                    let scale = (max_idf * 2.1).max(0.5);
                    let min_conf = if n >= 40 { 0.22 } else { 0.08 };
                    let mut pmi_ranked: Vec<(usize, f64, Vec<String>, &str)> = pmi_acc
                        .into_iter()
                        .filter_map(|(s, (sc, terms, _, seed))| {
                            let multi_mult = if terms.len() >= 2 { 1.22 } else { 1.0 };
                            let eff = sc * multi_mult;
                            let conf = (eff / (eff + scale)).clamp(0.0, 1.0);
                            (conf >= min_conf).then_some((s, conf, terms, seed))
                        })
                        .collect();
                    pmi_ranked.sort_unstable_by(|a, b| {
                        b.1.total_cmp(&a.1)
                            .then_with(|| self.cmp_slot_order(a.0, b.0))
                    });
                    pmi_ranked.truncate(max_cross_results.min(12));
                    for (s, score, terms, seed_key) in pmi_ranked {
                        out.push(AcrBridgeHit {
                            key: self.slots[s].key.to_string(),
                            score,
                            bridge_terms: terms,
                            seed_key: seed_key.to_owned(),
                            via_key: None,
                            kind: AcrBridgeKind::DistributionalPmi,
                        });
                    }
                }
            }
        }

        // Collect mid-range same-episode neighbors (3..=max_episode_gap) of top 2 seeds.
        if max_episode_gap >= 3 {
            let mut ep_seen: HashSet<usize> = HashSet::new();
            for &(seed_idx, _) in &seed_slots {
                ep_seen.insert(seed_idx);
            }
            for &(seed_idx, seed_key) in seed_slots.iter().take(2) {
                let c = self.slot_conv[seed_idx] as usize;
                let conv = &self.convs[c];
                if conv.id.is_none() || (self.isolate_notes && conv.labeled_count == 0) {
                    continue;
                }
                let pos = self.slots[seed_idx].pos;
                let left = pos.saturating_sub(max_episode_gap);
                let right = pos
                    .saturating_add(max_episode_gap)
                    .min(conv.slots.len() - 1);
                let lo = (left + 1..=pos)
                    .rev()
                    .find(|&i| !self.slot_follows[conv.slots[i] as usize])
                    .unwrap_or(left);
                let hi = (pos + 1..=right)
                    .find(|&i| !self.slot_follows[conv.slots[i] as usize])
                    .map_or(right, |i| i - 1);
                for gap in 3..=(pos - lo).max(hi - pos) {
                    for cand_pos in [pos.checked_sub(gap), pos.checked_add(gap)]
                        .into_iter()
                        .flatten()
                        .filter(|p| (lo..=hi).contains(p))
                    {
                        let cs = conv.slots[cand_pos] as usize;
                        if ep_seen.insert(cs) {
                            out.push(AcrBridgeHit {
                                key: self.slots[cs].key.to_string(),
                                score: 2.0 / (gap as f64),
                                bridge_terms: Vec::new(),
                                seed_key: seed_key.to_owned(),
                                via_key: None,
                                kind: AcrBridgeKind::EpisodeMidRange { turn_gap: gap },
                            });
                        }
                    }
                }
            }
        }

        Ok(out)
    }

    fn rank(
        &self,
        prepared: &ConversationQuery<'_>,
        speakers: bool,
        dates: bool,
        event_dates: bool,
        dots: Option<Vec<f64>>,
    ) -> anyhow::Result<Option<Ranked>> {
        let n = self.slots.len();
        let c = self.convs.len();
        if n == 0 {
            return Ok(None);
        }
        let msg_word_mean = (self.total_words as f64).max(1.0) / n as f64;
        let msg_gram_mean = (self.total_grams as f64).max(1.0) / n as f64;
        let conv_word_mean = (self.total_words as f64).max(1.0) / self.active_convs.max(1) as f64;
        let conv_gram_mean = (self.total_grams as f64).max(1.0) / self.active_convs.max(1) as f64;

        let query = prepared.text;
        let tokens = prepared.tokens()?;
        let word_lists: Vec<_> = tokens
            .terms
            .iter()
            .filter_map(|(term, count)| {
                self.words
                    .get(term.as_str())
                    .map(|l| (l.as_slice(), *count))
            })
            .collect();
        let mut asked = BTreeMap::new();
        grams(&tokens.content, |g| *asked.entry(g).or_default() += 1);
        let gram_lists: Vec<_> = asked
            .into_iter()
            .filter_map(|(g, count)| self.grams.get(&g).map(|l| (l.as_slice(), count)))
            .collect();
        if self.embedder.is_none() && word_lists.is_empty() && gram_lists.is_empty() {
            return Ok(None);
        }

        // A non-lexical vector match can start anywhere. Without vectors, only
        // direct postings and their immediate neighborhood can contribute to
        // a local score. Conversation support alone never creates a match.
        let lists = word_lists.iter().chain(&gram_lists);
        let count: usize = lists.clone().map(|(list, _)| list.len()).sum();
        let (active, groups) = if self.embedder.is_none() && n >= 256 && count <= n / 16 {
            let mut slots = Vec::with_capacity(count);
            let mut groups = Vec::with_capacity(count);
            for &(list, _) in lists {
                for posting in list {
                    let s = posting.slot as usize;
                    let group = self.slot_conv[s] as usize;
                    let conv = &self.convs[group];
                    groups.push(group);
                    if prepared.direct_only
                        || conv.id.is_none()
                        || (self.isolate_notes && conv.labeled_count == 0)
                    {
                        slots.push(s);
                    } else {
                        let pos = self.slots[s].pos;
                        let lo = pos.saturating_sub(NEARBY.len());
                        let hi = (pos + 1 + NEARBY.len()).min(conv.slots.len());
                        slots.extend(conv.slots[lo..hi].iter().map(|&i| i as usize));
                    }
                }
            }
            slots.sort_unstable();
            slots.dedup();
            groups.sort_unstable();
            groups.dedup();
            (ScoringRows::Selected(slots), ScoringRows::Selected(groups))
        } else {
            (ScoringRows::All(n), ScoringRows::All(c))
        };
        let mut disputed = Vec::new();
        if let Some(keys) = prepared.disputed {
            for &slot in keys.iter().filter_map(|k| self.key_to_slot.get(k.as_str())) {
                if disputed.is_empty() {
                    disputed.resize(n, false);
                }
                disputed[slot] = true;
            }
        }
        let mut words = Scores::new(n, c);
        let mut fragments = Scores::new(n, c);
        let visits = |lists: &[(&[Posting], usize)]| lists.iter().map(|(l, _)| l.len()).sum();
        let word_impacts = Impacts::new(&self.slot_words, msg_word_mean, visits(&word_lists));
        let gram_impacts = Impacts::new(&self.slot_grams, msg_gram_mean, visits(&gram_lists));
        for (list, times) in word_lists {
            words.add(
                &self.slot_words,
                &self.slot_conv,
                &self.conv_words,
                self.active_convs,
                list,
                &word_impacts,
                conv_word_mean,
                times,
                &disputed,
            );
        }
        for (list, times) in gram_lists {
            fragments.add(
                &self.slot_grams,
                &self.slot_conv,
                &self.conv_grams,
                self.active_convs,
                list,
                &gram_impacts,
                conv_gram_mean,
                times,
                &disputed,
            );
        }
        words.normalize(&active, &groups);
        fragments.normalize(&active, &groups);

        let mut own = words.messages;
        active.add(&mut own, &fragments.messages);
        let mut conversations = words.conversations;
        groups.add(&mut conversations, &fragments.conversations);
        groups.normalize(&mut conversations);

        let has_meaning = dots.is_some();
        let mut meaning = match dots {
            Some(mut m) => {
                normalize(&mut m);
                m
            }
            None => vec![0.0; n],
        };
        let mut local: Vec<f64> = if self.embedder.is_some() {
            own.iter().zip(&meaning).map(|(a, b)| a + b).collect()
        } else if let ScoringRows::Selected(ids) = &active {
            let mut local = vec![0.0; n];
            for &s in ids {
                local[s] = own[s];
            }
            local
        } else {
            own.clone()
        };
        let query_named = (dates || event_dates)
            .then(|| prepared.named())
            .filter(|v| !v.is_empty());
        let periods = dates
            .then(|| query_named.map(|named| self.expand_date_periods(named)))
            .flatten();
        let any_date_cue = periods.is_some() || (event_dates && query_named.is_some());
        let mut date = vec![0.0; n];
        if any_date_cue {
            let qn = query_named.unwrap_or(&[]);
            active.visit(|s| {
                if local[s] > 0.0 {
                    let by_obs = periods
                        .as_deref()
                        .is_some_and(|p| self.slots[s].day.is_some_and(|d| inside_periods(d, p)));
                    let by_event = event_dates && slot_mentions_period(&self.slots[s], qn);
                    if by_obs || by_event {
                        date[s] = local[s] * DATE;
                    }
                }
            });
        }
        let mut speaker = vec![0.0; n];
        if speakers {
            let ctx = self.speaker_context(query);
            active.visit(|s| {
                let loc = local[s];
                if loc > 0.0 {
                    let raised = self.raised_for_slot(s, &ctx, msg_word_mean);
                    if raised > 0.0 {
                        speaker[s] = loc * raised;
                        local[s] = loc + speaker[s];
                    }
                }
            });
        }
        if any_date_cue {
            active.visit(|s| {
                if date[s] > 0.0 {
                    local[s] += date[s];
                }
            });
        }

        // Propagate neighbor scores sequentially within each conversation, matching
        // the exact original forward-pass summation order.
        let mut nearby = vec![0.0; n];
        if !prepared.direct_only {
            // Only the propagation pass sees zero for disputed donors.
            // Restore their direct matches before normalization.
            let mut saved = Vec::new();
            if !disputed.is_empty() {
                active.visit(|s| {
                    if disputed[s] {
                        saved.push((s, std::mem::take(&mut local[s])));
                    }
                });
            }
            if let ScoringRows::Selected(ids) = &active {
                // A single match in a book-length episode should touch only
                // its neighborhood. Each destination sees the same contributions
                // as the sequential pass below, in exactly the same order.
                for &s in ids {
                    let slot = &self.slots[s];
                    let conv = &self.convs[slot.conv];
                    if conv.id.is_none() || (self.isolate_notes && conv.labeled_count == 0) {
                        continue;
                    }
                    let j = slot.pos;
                    let slots = &conv.slots;
                    if self.slot_follows[s] {
                        let prev = slots[j - 1] as usize;
                        nearby[s] += NEARBY[0] * local[prev];
                        if self.slot_follows[prev] {
                            nearby[s] += NEARBY[1] * local[slots[j - 2] as usize];
                        }
                    }
                    if let Some(&next) =
                        slots.get(j + 1).filter(|&&p| self.slot_follows[p as usize])
                    {
                        nearby[s] += NEARBY[0] * local[next as usize];
                        if let Some(&next2) =
                            slots.get(j + 2).filter(|&&p| self.slot_follows[p as usize])
                        {
                            nearby[s] += NEARBY[1] * local[next2 as usize];
                        }
                    }
                }
            } else {
                groups.visit(|g| {
                    let conv = &self.convs[g];
                    let cslots = &conv.slots;
                    let len = cslots.len();
                    if len < 2
                        || conv.id.is_none()
                        || (self.isolate_notes && conv.labeled_count == 0)
                    {
                        return;
                    }
                    for j in 1..len {
                        let sj = cslots[j] as usize;
                        if !self.slot_follows[sj] {
                            continue;
                        }
                        let p1 = cslots[j - 1] as usize;
                        nearby[sj] += NEARBY[0] * local[p1];
                        nearby[p1] += NEARBY[0] * local[sj];
                        if j >= 2 && self.slot_follows[p1] {
                            let p2 = cslots[j - 2] as usize;
                            nearby[sj] += NEARBY[1] * local[p2];
                            nearby[p2] += NEARBY[1] * local[sj];
                        }
                    }
                });
            }
            for (slot, score) in saved {
                local[slot] = score;
            }
        }
        let alone = |bytes: u32| 1.0 + ((bytes as usize + 1) as f64 / SELF_CONTAINED).powi(2);
        let best = match &active {
            ScoringRows::All(_) => {
                for (near, &bytes) in nearby.iter_mut().zip(&self.slot_bytes) {
                    *near /= alone(bytes);
                }
                active.add(&mut local, &nearby);
                highest(&local)
            }
            ScoringRows::Selected(ids) => ids.iter().fold(0.0, |best: f64, &s| {
                nearby[s] /= alone(self.slot_bytes[s]);
                best.max(local[s] + nearby[s])
            }),
        };
        if best == 0.0 {
            return Ok(None);
        }
        active.divide(&mut own, best);
        active.divide(&mut nearby, best);
        if self.embedder.is_some() {
            active.divide(&mut meaning, best);
        }
        if speakers {
            active.divide(&mut speaker, best);
        }
        if any_date_cue {
            active.divide(&mut date, best);
        }
        // The sum of the finished parts, in this order. Dividing the sum
        // instead would round differently. An unused part is all zeros.
        match &active {
            ScoringRows::All(_) => local.copy_from_slice(&own),
            ScoringRows::Selected(ids) => ids.iter().for_each(|&s| local[s] = own[s]),
        }
        for (part, used) in [
            (&meaning, has_meaning),
            (&speaker, speakers),
            (&date, any_date_cue),
            (&nearby, true),
        ] {
            if used {
                active.add(&mut local, part);
            }
        }
        Ok(Some(Ranked {
            active,
            own,
            meaning,
            speaker,
            date,
            nearby,
            local,
            conversations,
        }))
    }

    /// Date ranges for periods the question names.
    fn expand_date_periods(
        &self,
        named: &[(u32, Option<u32>, Option<i32>)],
    ) -> Vec<(NaiveDate, NaiveDate)> {
        let mut periods = Vec::new();
        for &(month, day, year) in named {
            let years: Vec<i32> = match year {
                Some(year) => vec![year],
                None => self.years.keys().copied().collect(),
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
        periods
    }

    /// Positive cosine similarity to each message before normalization.
    /// An exchange uses only eligible rows, independently of all others.
    fn similarity(&self, query: &str) -> anyhow::Result<Option<Vec<f64>>> {
        let Some(embedder) = self.embedder.as_ref().filter(|_| !self.slots.is_empty()) else {
            return Ok(None);
        };
        let mut query = embedder.embed_query(query)?;
        unit(
            &mut query,
            self.vectors.width().expect("vectors for every slot"),
        )?;
        Ok(Some(self.vectors.positive_dots(&query)))
    }

    /// Like [`Self::similarity`], returning both the unit query vector and
    /// signed raw dot products in one embedding pass for opt-in snapshot
    /// anisotropy debiasing.
    fn similarity_raw(&self, query: &str) -> anyhow::Result<Option<(Vec<f32>, Vec<f64>)>> {
        let Some(embedder) = self.embedder.as_ref().filter(|_| !self.slots.is_empty()) else {
            return Ok(None);
        };
        let mut query = embedder.embed_query(query)?;
        unit(
            &mut query,
            self.vectors.width().expect("vectors for every slot"),
        )?;
        let raw = self.vectors.raw_dots(&query);
        Ok(Some((query, raw)))
    }

    fn speaker_context(&self, query: &str) -> SpeakerContext {
        let asked: Vec<_> = lowercase_words(query).collect();
        let addressed = addresses_reader(&asked);
        let name = |w: &String| !ROLES.contains(&&**w) && asked.contains(w);
        let named: Vec<bool> = self
            .speakers
            .iter()
            .zip(&self.speaker_counts)
            .map(|(label, &count)| count > 0 && label.iter().any(name))
            .collect();
        let anyone = named.contains(&true);
        let sides = if anyone {
            named
        } else {
            let sides = self
                .speakers
                .iter()
                .map(|label| is_user(label) != addressed);
            sides.collect()
        };
        SpeakerContext {
            addressed,
            sides,
            anyone,
        }
    }

    /// Whether `s`'s speaker matches (`Some(true)`), opposes (`Some(false)`),
    /// or is neutral (`None`) for `ctx` — handling both named speakers and
    /// `User`/`Assistant` role chats identically to `raised_for_slot`.
    #[inline]
    fn slot_speaker_alignment(&self, s: usize, ctx: &SpeakerContext) -> Option<bool> {
        let speaker = (self.slot_voices[s].speaker as usize).checked_sub(1)?;
        (ctx.anyone || self.convs[self.slot_conv[s] as usize].user_count > 0)
            .then(|| ctx.sides[speaker])
    }

    /// How much to raise one message for who said it, from 0 to 2.
    fn raised_for_slot(&self, s: usize, ctx: &SpeakerContext, msg_word_mean: f64) -> f64 {
        let first_person = || match self.slot_voices[s].first_person as usize {
            0 => 0.0,
            count => bm25(count, f64::from(self.slot_words[s]) / msg_word_mean) / BM25_LIMIT,
        };
        match self.slot_speaker_alignment(s, ctx) {
            Some(true) => 1.0 + first_person(),
            None if !ctx.addressed => first_person(),
            _ => 0.0,
        }
    }
}

/// What a turn gains from partners holding the other half of the evidence.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SplitScore {
    total: f64,
    /// The strongest pair and, below, which one it is.
    best: f64,
    anchor: usize,
    target: usize,
    partner: usize,
    gap: usize,
}

impl SplitScore {
    fn add(&mut self, score: f64, anchor: usize, target: usize, partner: usize, gap: usize) {
        self.total += score;
        if score > self.best {
            *self = Self {
                total: self.total,
                best: score,
                anchor,
                target,
                partner,
                gap,
            };
        }
    }
}

/// The set bits of `mask`, lowest first.
fn bits(mut mask: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let bit = (mask != 0).then(|| mask.trailing_zeros() as usize);
        mask &= mask.wrapping_sub(1);
        bit
    })
}

struct SpeakerContext {
    addressed: bool,
    /// Whether the question is about each speaker: the ones it names or, if
    /// it names nobody, the side of a chat it asks about.
    sides: Vec<bool>,
    anyone: bool,
}

fn inside_periods(day: NaiveDate, periods: &[(NaiveDate, NaiveDate)]) -> bool {
    periods
        .iter()
        .any(|&(start, end)| start <= day && day < end)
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
    let Some((label, _)) = split_label(text) else {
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

fn strip_leading_speaker(text: &str) -> &str {
    let Some((prefix, rest)) = split_label(text) else {
        return text;
    };
    let role = ROLES.contains(&prefix.to_ascii_lowercase().as_str());
    let named = prefix.starts_with(char::is_uppercase)
        && prefix.chars().count() <= 31
        && prefix
            .chars()
            .all(|c| c.is_alphanumeric() || " .'-_".contains(c));
    if role || named {
        rest
    } else {
        text
    }
}

/// Pre-stem all static lexicon target words once per process using the exact
/// same SQLite FTS5 Porter tokenizer as `self.words` (O(1) per query).
fn lexicon_stem_cache() -> anyhow::Result<&'static HashMap<&'static str, String>> {
    static CACHE: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
    if let Some(m) = CACHE.get() {
        return Ok(m);
    }
    let words = all_target_terms();
    let stems = stem_batch(words.iter().copied())?;
    let mut map = HashMap::with_capacity(words.len());
    for (w, opt) in words.into_iter().zip(stems) {
        if let Some(s) = opt {
            map.insert(w, s);
        }
    }
    let _ = CACHE.set(map);
    Ok(CACHE.get().expect("initialized"))
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Fast O(|a| + |b|) sorted-slot intersection of two ascending posting lists.
fn intersect_posting_slots(a: &[Posting], b: &[Posting]) -> Vec<usize> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        let sa = a[i].slot;
        let sb = b[j].slot;
        match sa.cmp(&sb) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(sa as usize);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

fn extract_mid_sentence_proper_lowercase(body: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut sentence_start = true;
    for raw in body.split_whitespace() {
        let trimmed = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
        if !trimmed.is_empty()
            && !sentence_start
            && trimmed.len() >= 3
            && trimmed != "I"
            && !trimmed.starts_with("I'")
            && trimmed.chars().next().is_some_and(char::is_uppercase)
        {
            out.insert(trimmed.to_lowercase());
        }
        sentence_start = raw.ends_with(['.', '!', '?']);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RelativeTimeCue {
    /// Lookback window covering `[now - w, now]` (e.g., `"in the past two weeks"`).
    LookbackDays(f64),
    /// Point-in-time target centered at `now - t` (e.g., `"two weeks ago"`).
    PointAgoDays(f64),
    /// Qualitative recency (`"recently"`, `"lately"`, `"most recent"`).
    QualitativeRecent,
}

fn parse_small_num(tok: &str) -> Option<f64> {
    if let Ok(v) = tok.parse::<u32>() {
        if (1..=24).contains(&v) {
            return Some(v as f64);
        }
    }
    match tok {
        "a" | "an" | "one" => Some(1.0),
        "two" | "couple" => Some(2.0),
        "three" | "few" => Some(3.0),
        "four" => Some(4.0),
        "five" => Some(5.0),
        "six" => Some(6.0),
        "seven" => Some(7.0),
        "eight" => Some(8.0),
        "nine" => Some(9.0),
        "ten" => Some(10.0),
        "twelve" => Some(12.0),
        _ => None,
    }
}

fn unit_days(unit: &str) -> f64 {
    if unit.starts_with("day") {
        1.0
    } else if unit.starts_with("week") {
        7.0
    } else {
        31.0
    }
}

fn parse_relative_time_cue(query: &str) -> Option<RelativeTimeCue> {
    static LOOKBACK: OnceLock<regex::Regex> = OnceLock::new();
    static AGO: OnceLock<regex::Regex> = OnceLock::new();
    let lower = query.to_ascii_lowercase();

    let lookback = LOOKBACK.get_or_init(|| {
        regex::Regex::new(
            r"\b(?:past|last)\s+(?:(?:(a|an|one|two|three|four|five|six|seven|eight|nine|ten|twelve|couple|few|[0-9]{1,2})\s+(?:of\s+)?))?(days?|weeks?|months?)\b",
        )
        .expect("valid lookback regex")
    });
    if let Some(caps) = lookback.captures(&lower) {
        let count = caps
            .get(1)
            .and_then(|m| parse_small_num(m.as_str()))
            .unwrap_or(1.0);
        let unit = caps.get(2).map_or("day", |m| m.as_str());
        let days = count * unit_days(unit);
        if (1.0..=366.0).contains(&days) {
            return Some(RelativeTimeCue::LookbackDays(days));
        }
    }

    let ago = AGO.get_or_init(|| {
        regex::Regex::new(
            r"\b(a|an|one|two|three|four|five|six|seven|eight|nine|ten|twelve|couple|few|[0-9]{1,2})\s+(?:of\s+)?(days?|weeks?|months?)\s+ago\b",
        )
        .expect("valid ago regex")
    });
    if let Some(caps) = ago.captures(&lower) {
        if let Some(count) = caps.get(1).and_then(|m| parse_small_num(m.as_str())) {
            let unit = caps.get(2).map_or("day", |m| m.as_str());
            let days = count * unit_days(unit);
            if (1.0..=366.0).contains(&days) {
                return Some(RelativeTimeCue::PointAgoDays(days));
            }
        }
    }

    if lower.contains("yesterday") {
        return Some(RelativeTimeCue::PointAgoDays(1.0));
    }
    if lower.contains("recently")
        || lower.contains("lately")
        || lower.contains("most recent")
        || lower.contains("last time")
    {
        return Some(RelativeTimeCue::QualitativeRecent);
    }
    None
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

/// Whether [extract_event_dates] may find anything in a text with these words.
fn may_name_date(words: &str) -> bool {
    let relative = ["yesterday", "tomorrow", "month"];
    words.split(|c: char| !c.is_alphanumeric()).any(|word| {
        let mut names = relative.iter().chain(&MONTHS);
        names.any(|name| word.eq_ignore_ascii_case(name))
    })
}

/// Fast single-pass scan of message text for explicit mentioned date periods
/// and relative day/month references ("yesterday", "tomorrow", "last month",
/// "next month"). Avoids regex work on messages that mention no month name.
#[allow(clippy::type_complexity)]
fn extract_event_dates(text: &str) -> (Vec<(u32, Option<u32>, Option<i32>)>, u8) {
    let mut has_month = false;
    let mut rel_flags: u8 = 0;
    let mut prev_last = false;
    let mut prev_next = false;
    for w in text.split(|c: char| !c.is_alphanumeric()) {
        if w.is_empty() {
            continue;
        }
        if w.is_ascii() {
            let len = w.len();
            if len == 9 && w.eq_ignore_ascii_case("yesterday") {
                rel_flags |= REL_YESTERDAY;
            } else if len == 8 && w.eq_ignore_ascii_case("tomorrow") {
                rel_flags |= REL_TOMORROW;
            } else if len == 5 && w.eq_ignore_ascii_case("month") {
                if prev_last {
                    rel_flags |= REL_LAST_MONTH;
                } else if prev_next {
                    rel_flags |= REL_NEXT_MONTH;
                }
            } else if !has_month
                && (3..=9).contains(&len)
                && MONTHS.iter().any(|m| w.eq_ignore_ascii_case(m))
            {
                has_month = true;
            }
            prev_last = len == 4 && w.eq_ignore_ascii_case("last");
            prev_next = len == 4 && w.eq_ignore_ascii_case("next");
        } else {
            prev_last = false;
            prev_next = false;
        }
    }
    let mentioned = if has_month {
        named_periods(text)
    } else {
        Vec::new()
    };
    (mentioned, rel_flags)
}

fn period_matches(
    (m, d, y): (u32, Option<u32>, Option<i32>),
    (qm, qd, qy): (u32, Option<u32>, Option<i32>),
    obs_day: Option<NaiveDate>,
) -> bool {
    if m != qm {
        return false;
    }
    if let Some(qday) = qd {
        if d != Some(qday) {
            return false;
        }
    }
    if let Some(qyear) = qy {
        match y {
            Some(myear) => {
                if myear != qyear {
                    return false;
                }
            }
            None => {
                if let Some(obs) = obs_day {
                    if (obs.year() - qyear).abs() > 1 {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn slot_mentions_period(slot: &Slot, query_named: &[(u32, Option<u32>, Option<i32>)]) -> bool {
    if slot.mentioned_periods.is_empty() && slot.relative_dates == 0 {
        return false;
    }
    for &qp in query_named {
        if slot
            .mentioned_periods
            .iter()
            .any(|&mp| period_matches(mp, qp, slot.day))
        {
            return true;
        }
        if slot.relative_dates != 0 {
            if let Some(obs) = slot.day {
                if (slot.relative_dates & REL_YESTERDAY) != 0 {
                    if let Some(d) = obs.pred_opt() {
                        if period_matches((d.month(), Some(d.day()), Some(d.year())), qp, slot.day)
                        {
                            return true;
                        }
                    }
                }
                if (slot.relative_dates & REL_TOMORROW) != 0 {
                    if let Some(d) = obs.succ_opt() {
                        if period_matches((d.month(), Some(d.day()), Some(d.year())), qp, slot.day)
                        {
                            return true;
                        }
                    }
                }
                if (slot.relative_dates & REL_LAST_MONTH) != 0 {
                    let (ym, yy) = if obs.month() == 1 {
                        (12, obs.year() - 1)
                    } else {
                        (obs.month() - 1, obs.year())
                    };
                    if period_matches((ym, None, Some(yy)), qp, slot.day) {
                        return true;
                    }
                }
                if (slot.relative_dates & REL_NEXT_MONTH) != 0 {
                    let (ym, yy) = if obs.month() == 12 {
                        (1, obs.year() + 1)
                    } else {
                        (obs.month() + 1, obs.year())
                    };
                    if period_matches((ym, None, Some(yy)), qp, slot.day) {
                        return true;
                    }
                }
            }
        }
    }
    false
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
#[cfg(test)]
fn pick(
    order: Vec<(f64, usize)>,
    cost: impl Fn(usize) -> usize,
    max_messages: usize,
    max_bytes: usize,
) -> Vec<usize> {
    pick_by(
        order,
        |a, b| a.cmp(&b),
        cost,
        max_messages,
        max_bytes,
        0,
        |_| true,
    )
}

fn pick_by(
    order: Vec<(f64, usize)>,
    tie: impl Fn(usize, usize) -> std::cmp::Ordering,
    cost: impl Fn(usize) -> usize,
    max_messages: usize,
    max_bytes: usize,
    depth: usize,
    eligible: impl FnMut(usize) -> bool,
) -> Vec<usize> {
    pick_ranked(
        order,
        tie,
        cost,
        (max_messages, max_bytes),
        depth,
        eligible,
        None::<fn(usize, f64) -> f64>,
    )
}

/// An order entry can be an exact score or an upper bound. If a
/// refinement callback is supplied, call it only on competitive blocks.
/// It must return the exact score, including for an entry refined before.
/// Never test eligibility (which can itself claim a duplicate) until all
/// unexamined upper bounds fall behind the entry, including the tie rule.
fn pick_ranked(
    mut order: Vec<(f64, usize)>,
    tie: impl Fn(usize, usize) -> std::cmp::Ordering,
    cost: impl Fn(usize) -> usize,
    (max_messages, max_bytes): (usize, usize),
    depth: usize,
    mut eligible: impl FnMut(usize) -> bool,
    mut refine: Option<impl FnMut(usize, f64) -> f64>,
) -> Vec<usize> {
    let before =
        |a: &(f64, usize), b: &(f64, usize)| b.0.total_cmp(&a.0).then_with(|| tie(a.1, b.1));
    let mut room = max_bytes;
    let mut picked = Vec::new();
    let mut placed = 0;
    // No two candidates share a place, so the order is total: sorting the
    // best few, then the next few as needed, gives what one sort would.
    let mut rest = &mut order[..];
    let mut size = max_messages.max(depth).saturating_mul(4).max(64);
    while !rest.is_empty() && (picked.len() < depth || (placed < max_messages && room > 0)) {
        let n = size.min(rest.len());
        // For bounded scores, the first unexamined item is the
        // strongest possible competitor to any item in the block.
        let next = if n < rest.len() {
            if refine.is_some() {
                Some(*rest.select_nth_unstable_by(n, before).1)
            } else {
                rest.select_nth_unstable_by(n - 1, before);
                None
            }
        } else {
            None
        };
        let block = &mut rest[..n];
        if let Some(exact) = &mut refine {
            for (score, i) in block.iter_mut() {
                let value = exact(*i, *score);
                debug_assert!(value <= *score);
                *score = value;
            }
        }
        block.sort_unstable_by(before);
        // The unresolved suffix rejoins the next, larger block. If no
        // entry was settled, geometric growth still guarantees progress.
        let take = next.map_or(n, |bound| {
            block.partition_point(|row| before(row, &bound).is_lt())
        });
        let (best, after) = std::mem::take(&mut rest).split_at_mut(take);
        for &(_, i) in &*best {
            if !eligible(i) {
                continue;
            }
            let cost = cost(i);
            let fits = placed < max_messages && cost <= room;
            if fits {
                room -= cost;
                placed += 1;
            }
            if picked.len() < depth || fits {
                picked.push(i);
            }
            if picked.len() >= depth && (placed == max_messages || room == 0) {
                break;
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

    #[test]
    fn messages_are_read_alike_by_any_number_of_threads() {
        let texts: Vec<_> = (0..400)
            .map(|i| match i % 5 {
                0 => format!("Ana: can you confirm row {i} for May {}?", 1 + i % 28),
                1 => format!("Ben: Yes, I booked {i} yesterday."),
                2 => format!("user: what did my note {i} say?"),
                3 => String::new(),
                _ => format!("TODO: {} pears", "very ripe ".repeat(i)),
            })
            .collect();
        let messages: Vec<_> = texts.iter().map(|text| (&text[..], &text[..])).collect();
        let (alone, _) = read_messages_on(1, &messages).unwrap();
        assert_eq!(alone.len(), texts.len());
        for (slot, text) in alone.iter().zip(&texts) {
            assert_eq!((&*slot.key, slot.bytes), (&text[..], text.len()));
            assert_eq!(slot.digest, blake3::hash(text.as_bytes()));
            assert_eq!(slot.first_person, first_person(text));
            let dates = (slot.mentioned_periods.clone(), slot.relative_dates);
            assert_eq!(dates, extract_event_dates(text));
        }
        assert!(alone.iter().any(|slot| !slot.mentioned_periods.is_empty()));
        for threads in [2, 3, 8] {
            assert!(read_messages_on(threads, &messages).unwrap().0 == alone);
        }
        assert!(read_messages(&[]).unwrap().0.is_empty());
    }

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
    fn fusion_reads_the_same_slot_after_edits_and_episode_changes() -> anyhow::Result<()> {
        use EvidenceSelection::{All, Distinct, ToolResults, UserMessages};
        let mut index = build(vec![]);
        for rows in [
            vec![
                row("a", "first", 1, "User: Montréal?"),
                row("b", "first", 2, "Tool: I found the order."),
                row("c", "second", 3, "unlabeled log"),
            ],
            vec![
                row("b", "", 9, "User: The order changed."),
                row("c", "first", 2, "Tool: No results."),
            ],
        ] {
            index.update(rows)?;
            for isolate in [true, false] {
                index.set_isolate_notes(isolate);
                for key in ["a", "b", "c", "missing"] {
                    let Some(source) = index.indexed_message(key) else {
                        assert!(index.indexed_key(key).is_none());
                        continue;
                    };
                    assert_eq!(source.key(), key);
                    assert_eq!(Some(source.cost), index.byte_cost(key));
                    assert_eq!(Some(*source.profile()), index.slot_profile(key));
                    assert_eq!(source.observed_at(), index.slot_observed_at(key));
                    assert_eq!(source.speaker(), index.slot_speaker_id(key));
                    assert_eq!(source.episode, index.slot_episode_group(key));
                    for selection in [All, Distinct, ToolResults, UserMessages] {
                        assert_eq!(
                            source.evidence_digest(selection),
                            index.evidence_digest(key, selection)
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn acr_counts_each_seed_once_and_keeps_the_late_pmi_pool_separate() -> anyhow::Result<()> {
        let filler: Vec<_> = (0..124).map(|i| format!("f{i}")).collect();
        let early = "User: I saved quartz.";
        let seed = "User: I saved zircon zircon zircon.";
        let mut rows: Vec<_> = filler
            .iter()
            // Comparable lengths keep the target above the independent
            // BM25 length floor. One-word filler suppresses it in both builds.
            .map(|key| {
                row(
                    key,
                    "noise",
                    0,
                    "Routine background chatter about a different project and schedule.",
                )
            })
            .collect();
        for key in ["a", "b", "c", "d", "e"] {
            rows.push(row(key, "first", 1, early));
        }
        rows.extend([
            row("f", "first", 2, seed),
            row("g", "second", 3, seed),
            row("target", "third", 4, "User: I stored zircon here."),
        ]);
        let index = build(rows);
        let mut seeds = vec![
            ("a", early),
            ("b", early),
            ("c", early),
            ("d", early),
            ("e", early),
            ("f", seed),
        ];
        let probe = |seeds: &[(&str, &str)]| index.acr_bridge_probe("saved", seeds, 5, 16, 0);
        assert!(probe(&seeds)?.is_empty());
        seeds.push(("g", seed));
        let hits = probe(&seeds)?;
        let target = hits.iter().find(|h| h.key == "target").unwrap();
        assert_eq!(target.kind, AcrBridgeKind::DistributionalPmi);
        assert_eq!(target.seed_key, "f");
        assert_eq!(target.bridge_terms, ["pmi:zircon"]);
        // Reusing one episode can never satisfy the two-episode PMI rule.
        seeds[6] = ("f", seed);
        assert!(probe(&seeds)?.is_empty());
        Ok(())
    }

    #[test]
    fn repeated_query_words_and_morphology_cannot_duplicate_a_landmark_pair() -> anyhow::Result<()>
    {
        let index = build(vec![
            row("a", "story", 1, "User: I buy medicine."),
            row("b", "story", 2, "User: I travel to Quito."),
        ]);
        let expected = index.constellation_probe("buy Quito", 1, 10)?;
        assert_eq!(expected.len(), 2);
        for query in ["buy buy quito Quito", "bought buy bought Quito"] {
            assert_eq!(index.constellation_probe(query, 1, 10)?, expected);
        }
        Ok(())
    }

    #[test]
    fn cached_bridge_terms_track_text_and_recompute_after_speaker_changes() -> anyhow::Result<()> {
        let seed = "User: We saved the logs under Ledger.";
        let target = "Tool: Ledger returned three rows.";
        let q = ConversationQuery::new("saved logs");
        let keys = ["k1", "k2"];
        let direct = |idx: &ConversationIndex| {
            idx.acr_bridge_probe_prepared(&q, &[("k1", seed), ("k2", seed)], 4, 10, 8)
        };
        let rows = || {
            vec![
                row("k1", "a", 1, seed),
                row("k2", "b", 2, seed),
                row("other", "c", 3, target),
            ]
        };
        let mut index = build(rows());
        let err = index.acr_from_index(&q, &keys, 4, 10, 8, |_| Ok(vec!["changed".into()]));
        assert!(err.is_err());
        let first = index.acr_from_index(&q, &keys, 4, 10, 8, |wanted| {
            assert_eq!(wanted, ["k1"]);
            Ok(vec![seed.into()])
        })?;
        assert_eq!(first, direct(&index)?);
        assert!(first.iter().any(|x| x.key == "other"));
        let warm = |idx: &ConversationIndex| {
            idx.acr_from_index(&q, &keys, 4, 10, 8, |_| panic!("unexpected source read"))
        };
        assert_eq!(warm(&index)?, first);
        let mut more = rows();
        more.push(row("new", "b", 4, "Ledger: I came back."));
        index.update(more)?;
        let updated = warm(&index)?;
        assert_eq!(updated, direct(&index)?);
        assert_ne!(updated, first);
        index.update(vec![
            row("k1", "a", 1, "edited"),
            row("other", "c", 3, target),
        ])?;
        assert!(index.seed_cache.0.lock().unwrap().by_digest.is_empty());
        assert!(index
            .acr_from_index(&q, &keys, 4, 10, 8, |_| panic!("missing seed"))
            .is_err());
        index.acr_from_index(&q, &["k1"], 4, 10, 8, |wanted| {
            assert_eq!(wanted, ["k1"]);
            Ok(vec!["edited".into()])
        })?;
        Ok(())
    }

    #[test]
    fn bridge_cache_bounds_history_and_evicts_in_read_order() -> anyhow::Result<()> {
        let mut cache = SeedEntries::default();
        let parsed = prepare_bridge_seeds(["User: entry"].into_iter())?.remove(0);
        let digest = |i: u32| *blake3::hash(&i.to_le_bytes()).as_bytes();
        for i in 0..514 {
            cache.insert(digest(i), Arc::clone(&parsed));
            cache.insert(digest(i), Arc::clone(&parsed));
        }
        assert_eq!(cache.by_digest.len(), 512);
        assert_eq!(cache.fifo.len(), 512);
        assert!(!cache.by_digest.contains_key(&digest(1)));
        assert!(cache.by_digest.contains_key(&digest(2)));
        Ok(())
    }

    #[test]
    fn temporal_layers_do_not_bridge_unknown_order_and_accept_unlimited_gaps() -> anyhow::Result<()>
    {
        for tied in [true, false] {
            let idx = build(vec![
                row("a", "ep", 0, "Ana: cobalt"),
                row("b", "ep", 1, "Ben: waiting"),
                row("c", "ep", if tied { 1 } else { 2 }, "Ana: loading"),
                row("d", "ep", 3, "Ben: quartz"),
            ]);
            let saved = idx.extract_landmark_constellations(usize::MAX, usize::MAX);
            assert_eq!(saved.len(), if tied { 0 } else { 6 });
            let live = idx.constellation_probe("quartz cobalt", usize::MAX, 12)?;
            assert_eq!(live.len(), if tied { 0 } else { 2 });
            let acr = idx.acr_bridge_probe("cobalt", &[("a", "Ana: cobalt")], 2, 2, usize::MAX)?;
            assert_eq!(acr.iter().any(|hit| hit.key == "d"), !tied);
        }
        Ok(())
    }

    #[test]
    fn bounded_landmark_generation_matches_the_full_sort_and_is_reproducible() {
        let keys: Vec<_> = (0..100).map(|i| format!("key{i}")).collect();
        let texts: Vec<_> = (0..100)
            .map(|i| format!("Ana: word{i} unique{i} extra{i}"))
            .collect();
        let make = || {
            build(
                (0..100)
                    .map(|i| row(&keys[i], "ep", i as i64, &texts[i]))
                    .collect(),
            )
        };
        let pairs = make().extract_landmark_constellations(30, usize::MAX);
        assert!(pairs.len() > 2000);
        for limit in [1, 7, 66, 125, 256, 1000] {
            assert_eq!(
                make().extract_landmark_constellations(30, limit),
                pairs[..limit]
            );
        }
    }

    #[test]
    fn graph_provenance_tracks_copies_across_appends_compaction_and_full_refresh() {
        let mut idx = build(vec![
            row("a", "one", 1, "same"),
            row("b", "two", 2, "other"),
        ]);
        let same = *blake3::hash(b"same").as_bytes();
        let other = *blake3::hash(b"other").as_bytes();
        assert!(idx.digest_slots.get().is_none());
        assert!(idx.keys_for_digests(&[]).is_empty());
        assert!(idx.digest_slots.get().is_none());
        assert_eq!(idx.keys_for_digests(&[other, same, same]), ["a", "b"]);
        let previous = idx.clone();
        let new = KnownRow {
            key: "c",
            conversation: Some("one"),
            at: at(3),
            body: Body::Text("same"),
            vector: None,
        };
        idx.apply_changes(&HashMap::new(), vec![new]).unwrap();
        assert_eq!(idx.keys_for_digests(&[same, same]), ["a", "c"]);
        let remove = idx.held(&HashSet::from(["a"]));
        idx.apply_changes(&remove, vec![]).unwrap();
        let fresh = build(vec![
            row("b", "two", 2, "other"),
            row("c", "one", 3, "same"),
        ]);
        let copies = idx.keys_for_digests(&[same, other]);
        assert_eq!(copies, ["c", "b"]);
        assert_eq!(copies, fresh.keys_for_digests(&[same, other]));
        assert_eq!(idx.keys_for_digests(&[same]), ["c"]);
        idx.update(vec![row("c", "two", 5, "other")]).unwrap();
        assert!(idx.keys_for_digests(&[same]).is_empty());
        assert_eq!(idx.keys_for_digests(&[other]), ["c"]);
        assert_eq!(previous.keys_for_digests(&[other, same]), ["a", "b"]);
    }

    #[test]
    fn joined_rows_share_one_conversation_and_unnamed_notes_stay_separate() {
        let mut idx = build(vec![
            row("a", "chat", 1, "Cobalt ferry"),
            row("b", "chat", 2, "Harbor"),
            row("c", "other", 3, "Cobalt island"),
            row("d", "", 4, "Schedule"),
            row("e", "", 5, "Tickets"),
        ]);
        assert_eq!(idx.active_convs, 4);
        assert_eq!(idx.slot_episode_group("a"), idx.slot_episode_group("b"));
        assert_ne!(idx.slot_episode_group("a"), idx.slot_episode_group("c"));
        assert_eq!(idx.slot_episode_group("d"), None);
        idx.update(vec![
            row("c", "chat", 3, "Cobalt island"),
            row("a", "chat", 1, "Cobalt ferry"),
            row("b", "chat", 2, "Harbor"),
        ])
        .unwrap();
        assert_eq!(idx.active_convs, 1);
        assert_eq!(idx.slot_episode_group("a"), idx.slot_episode_group("c"));
        idx.update(vec![]).unwrap();
        assert_eq!(idx.active_convs, 0);
    }

    #[test]
    fn prepared_probes_share_only_the_question() -> anyhow::Result<()> {
        let idx = build(vec![
            row(
                "a",
                "chat",
                1,
                "Ana: I picked lemon and lime for the picnic.",
            ),
            row("b", "chat", 2, "Ben: I packed a blanket."),
            row("c", "other", 3, "Ben: I left a picnic basket by the river."),
        ]);
        let query = "What citrus did Ana pick for the picnic picnic? café 東京";
        let prepared = ConversationQuery::new(query);
        let seeds = [("a", "Ana: I picked lemon and lime for the picnic.")];
        assert!(idx.search_prepared(&prepared, 0, 500)?.is_empty());
        assert!(idx
            .acr_bridge_probe_prepared(&prepared, &[], 5, 8, 6)?
            .is_empty());
        assert!(prepared.tokens.get().is_none());
        assert_eq!(
            idx.search_prepared(&prepared, 3, 500)?,
            idx.search(query, 3, 500)?
        );
        let tokens = prepared.tokens.get().unwrap();
        assert_eq!(tokens.terms, query_terms(&content_words(query))?);
        assert!(tokens.terms.iter().all(|(t, _)| tokens.contains(t)));
        assert!(tokens.terms.iter().any(|(_, count)| *count == 2));
        assert!(!tokens.contains("elephant"));
        assert_eq!(
            idx.constellation_probe_prepared(&prepared, 12, 8)?,
            idx.constellation_probe(query, 12, 8)?
        );
        assert_eq!(
            idx.acr_bridge_probe_prepared(&prepared, &seeds, 5, 8, 6)?,
            idx.acr_bridge_probe(query, &seeds, 5, 8, 6)?
        );
        assert_eq!(
            idx.concept_bridge_probe_prepared(&prepared, 8)?,
            idx.concept_bridge_probe(query, 8)?
        );
        assert_eq!(
            idx.query_landmark_hashes_prepared(&prepared)?,
            idx.query_landmark_hashes(query)?
        );
        assert_eq!(
            idx.query_facet_coverage_prepared(&prepared, &["a", "c"], &[])?,
            idx.query_facet_coverage(query, &["a", "c"], &[])?
        );
        let other = build(vec![row("d", "fresh", 1, "Picnic near the river.")]);
        let found = other.search_prepared(&prepared, 3, 500)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "d");
        Ok(())
    }

    #[test]
    fn equal_concept_contributions_have_a_stable_witness() -> anyhow::Result<()> {
        let idx = build(vec![
            row("fruit", "a", 1, "I bought lemon and lime for my lunch."),
            row("other", "b", 2, "I enjoyed walking along the river."),
        ]);
        let first = idx.concept_bridge_probe("citrus", 5)?;
        assert_eq!(first[0].key, "fruit");
        assert_eq!(first[0].matched_term, "lemon");
        for _ in 0..16 {
            assert_eq!(idx.concept_bridge_probe("citrus", 5)?, first);
        }
        Ok(())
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
    fn budgeted_seeds_are_the_union_of_the_prefix_and_a_full_greedy_pack() {
        let mut state = 1093_u64;
        let mut next = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize % n
        };
        for round in 0..250 {
            let n = next(2000);
            let lengths: Vec<_> = (0..n).map(|_| 1 + next(120)).collect();
            let mut order: Vec<_> = (0..n).map(|i| (next(30) as f64, i)).collect();
            let group_size = 1 + next(10);
            let group = |i: usize| i / group_size;
            let max = 1 + next(30);
            let depth = if round % 2 == 0 { 0 } else { next(80) };
            let bytes = 1 + next(1200);
            let mut seen = HashSet::new();
            let actual = pick_by(
                order.clone(),
                |i, j| j.cmp(&i),
                |i| lengths[group(i)],
                max,
                bytes,
                depth,
                |i| seen.insert(group(i)),
            );
            order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
            seen.clear();
            let mut expected = Vec::new();
            let mut used = 0;
            let mut count = 0;
            for (rank, (_, i)) in order
                .into_iter()
                .filter(|&(_, i)| seen.insert(group(i)))
                .enumerate()
            {
                let fits = count < max && used + lengths[group(i)] <= bytes;
                if fits {
                    used += lengths[group(i)];
                    count += 1;
                }
                if rank < depth || fits {
                    expected.push(i);
                }
            }
            assert_eq!(actual, expected, "round {round}");
        }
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
            let key = |p: &Posting| index.slots[p.slot as usize].key.to_string();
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
            let before = index.len();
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
    fn sparse_neighbors_match_full_pass_in_a_long_edited_episode() {
        let keys: Vec<_> = (0..1205).map(|i| format!("memo-{i}")).collect();
        let mut texts = vec!["daily notes".to_string(); keys.len()];
        for &i in &[0, 1, 119, 120, 121, 122, 477, 478, 805, 809, 1202, 1204] {
            texts[i] = format!("User: xyzz {i}");
        }
        let mut sparse = ConversationIndex::empty(Visibility::Private, None);
        // A zero-vector embedder forces the full visit, adding no evidence.
        let mut full = ConversationIndex::empty(
            Visibility::Private,
            Some(Arc::new(|texts: &[&str]| Ok(vec![vec![0.0]; texts.len()]))),
        );
        for pass in 0..3 {
            if pass == 1 {
                texts[120] = "edited".into();
                texts[446] = "xyzz".into();
            }
            let rows = || {
                keys.iter()
                    .enumerate()
                    .map(|(i, key)| {
                        let mut t = i as i64;
                        if pass > 0 && [121, 479].contains(&i) {
                            t -= 1;
                        }
                        let mut rec = row(key, "one long episode", t, &texts[i]);
                        if pass > 0 && i == 1204 {
                            rec.at = None;
                        }
                        if pass == 2 && i % 4 == 2 {
                            rec.conversation = Some("split");
                        }
                        rec
                    })
                    .collect()
            };
            sparse.update(rows()).unwrap();
            full.update(rows()).unwrap();
            let prepared = ConversationQuery::new("xyzz");
            let scored = sparse
                .rank(&prepared, true, false, false, None)
                .unwrap()
                .unwrap();
            assert!(matches!(scored.active, ScoringRows::Selected(_)));
            for isolated in [false, true] {
                sparse.set_isolate_notes(isolated);
                full.set_isolate_notes(isolated);
                for limit in [3, 128, usize::MAX] {
                    assert_eq!(
                        sparse.search("xyzz", limit, usize::MAX).unwrap(),
                        full.search("xyzz", limit, usize::MAX).unwrap(),
                    );
                }
            }
        }
    }

    /// Own, speaker, nearby and conversation scores by their definition: one
    /// message at a time, nothing looked up, nothing skipped.
    fn plain_scores(index: &ConversationIndex, query: &str) -> Option<[Vec<f64>; 4]> {
        let (n, c) = (index.slots.len(), index.convs.len());
        let prepared = ConversationQuery::new(query);
        let tokens = prepared.tokens().unwrap();
        let mut asked = BTreeMap::new();
        grams(&tokens.content, |g| *asked.entry(g).or_default() += 1);
        let words: Vec<(&Vec<Posting>, usize)> = tokens
            .terms
            .iter()
            .filter_map(|(t, k)| Some((index.words.get(t.as_str())?, *k)))
            .collect();
        let fragments: Vec<(&Vec<Posting>, usize)> = asked
            .iter()
            .filter_map(|(g, k)| Some((index.grams.get(g)?, *k)))
            .collect();
        let over = |scores: &mut Vec<f64>, by: f64| scores.iter_mut().for_each(|s| *s /= by);
        let top = |scores: &[f64]| scores.iter().copied().fold(0.0, f64::max);
        let level = |scores: &mut Vec<f64>| {
            let best = top(scores);
            if best > 0.0 {
                over(scores, best);
            }
        };
        let share = |total: u64, of: usize| (total as f64).max(1.0) / of as f64;
        let word_mean = share(index.total_words, n);
        let (mut own, mut whole) = (vec![0.0; n], vec![0.0; c]);
        for (lists, total, is_word) in [
            (words, index.total_words, true),
            (fragments, index.total_grams, false),
        ] {
            let length = |slot: &Slot| if is_word { slot.words } else { slot.grams } as f64;
            let conv_length = |c: &Conv| if is_word { c.words } else { c.grams } as f64;
            let (mut messages, mut convs) = (vec![0.0; n], vec![0.0; c]);
            for (list, times) in lists {
                let mut totals = BTreeMap::new();
                let weight = bm25(times, 1.0) * idf(n as f64, list.len());
                for p in list {
                    let slot = &index.slots[p.slot as usize];
                    let relative = length(slot) / share(total, n);
                    messages[p.slot as usize] += weight * bm25(p.count as usize, relative);
                    *totals.entry(slot.conv).or_insert(0) += p.count as usize;
                }
                let weight = bm25(times, 1.0) * idf(index.active_convs as f64, totals.len());
                for (conv, count) in totals {
                    let relative =
                        conv_length(&index.convs[conv]) / share(total, index.active_convs);
                    convs[conv] += weight * bm25(count, relative);
                }
            }
            level(&mut messages);
            level(&mut convs);
            own.iter_mut().zip(messages).for_each(|(a, b)| *a += b);
            whole.iter_mut().zip(convs).for_each(|(a, b)| *a += b);
        }
        level(&mut whole);

        let spoken: Vec<_> = lowercase_words(query).collect();
        let named = |label: &[String]| {
            let name = |w: &String| !ROLES.contains(&&**w) && spoken.contains(w);
            label.iter().any(name)
        };
        let anyone = index.slots.iter().any(|slot| named(&slot.speaker_words));
        let addressed = addresses_reader(&spoken);
        let (mut speaker, mut local) = (vec![0.0; n], own.clone());
        for (s, slot) in index.slots.iter().enumerate() {
            let label = &slot.speaker_words;
            let chat = &index.convs[slot.conv].slots;
            let is_chat = |&i: &u32| is_user(&index.slots[i as usize].speaker_words);
            let about = match label.is_empty() {
                true => None,
                false if anyone => Some(named(label)),
                false => (chat.iter().any(is_chat)).then(|| is_user(label) != addressed),
            };
            let mine = bm25(slot.first_person, slot.words as f64 / word_mean) / BM25_LIMIT;
            let raised = match about {
                Some(true) => 1.0 + mine,
                None if !addressed => mine,
                _ => 0.0,
            };
            speaker[s] = own[s] * raised;
            local[s] = own[s] + speaker[s];
        }
        let mut nearby = vec![0.0; n];
        for conv in &index.convs {
            if conv.id.is_none() {
                continue;
            }
            let at = |j: usize| conv.slots[j] as usize;
            for j in 1..conv.slots.len() {
                if !index.slots[at(j)].follows {
                    continue;
                }
                nearby[at(j)] += NEARBY[0] * local[at(j - 1)];
                nearby[at(j - 1)] += NEARBY[0] * local[at(j)];
                if index.slots[at(j - 1)].follows {
                    nearby[at(j)] += NEARBY[1] * local[at(j - 2)];
                    nearby[at(j - 2)] += NEARBY[1] * local[at(j)];
                }
            }
        }
        for (near, slot) in nearby.iter_mut().zip(&index.slots) {
            *near /= 1.0 + ((slot.bytes + 1) as f64 / SELF_CONTAINED).powi(2);
        }
        let totals: Vec<_> = local.iter().zip(&nearby).map(|(a, b)| a + b).collect();
        let best = top(&totals);
        (best > 0.0).then(|| {
            for scores in [&mut own, &mut speaker, &mut nearby] {
                over(scores, best);
            }
            [own, speaker, nearby, whole]
        })
    }

    #[test]
    fn every_score_equals_its_plain_definition_to_the_last_bit() {
        let mut seed = 20_261_222_u64;
        let mut pick = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        const LABELS: [&str; 6] = [
            "",
            "User: ",
            "Assistant: ",
            "Ana Reis: ",
            "human: ",
            "Ben: ",
        ];
        const COMMON: [&str; 8] = [
            "ledger", "harbor", "my", "ferry", "I", "review", "cobalt", "moved",
        ];
        // A made-up word whose fragments few others share.
        let tag = |i: usize, step: usize| {
            let mut x = (i * 8 + step + 1) as u64;
            let letters = (0..9).map(|_| {
                x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23);
                char::from(b'a' + (x % 26) as u8)
            });
            letters.collect::<String>()
        };
        // Common words for full passes, one-off words for sparse ones. Last,
        // texts longer than the lookup table covers, which also make it too
        // large to be worth filling.
        let mut text = |i: usize, step: usize| {
            let long = step == 5 && i % 211 == 7;
            let words = if long { 2300 } else { 1 + pick(24) };
            let mut out = LABELS[pick(6)].to_owned();
            for w in 0..words {
                out += if long { "slate" } else { COMMON[pick(8)] };
                out += [" ", " ", ", "][w % 3];
            }
            out + &tag(i % 350, step)
        };
        let keys: Vec<_> = (0..700).map(|i| format!("m{i:03}")).collect();
        let mut texts: Vec<_> = (0..700).map(|i| text(i, 0)).collect();
        let mut index = ConversationIndex::empty(Visibility::Private, None);
        let (mut full, mut sparse, mut looked_up, mut raised) = (0, 0, 0, 0);
        for step in 0..6 {
            let live = [700, 640, 700, 300, 40, 700][step];
            for i in (step..700).step_by(9 + step) {
                texts[i] = text(i, step);
            }
            let rows = (0..live).map(|i| ConversationRow {
                key: &keys[i],
                conversation: [Some("dock"), Some("quay"), None, Some("yard")][i / 13 % 4],
                at: (i % 31 != 5)
                    .then(|| at((i / 2 * 2 + i % 7) as i64))
                    .flatten(),
                text: &texts[i],
            });
            index.update(rows.collect()).unwrap();
            for query in [
                "Who moved the ledger to the harbor?",
                "What did you review in the cobalt ferry ledger?",
                "Has Ana reviewed my ferry, harbor and cobalt ledger?",
                "ledger ledger harbor",
                &tag(5, 0),
                &tag(23, 0),
                &tag(140, 0),
                &tag(300, 0),
                &format!("{} {}", tag(11, 3), tag(12, 3)),
                "slate",
                "kayak",
            ] {
                let prepared = ConversationQuery::new(query);
                let found = index.rank(&prepared, true, false, false, None).unwrap();
                let plain = plain_scores(&index, query);
                assert_eq!(found.is_some(), plain.is_some(), "{query}");
                let Some((found, plain)) = found.zip(plain) else {
                    continue;
                };
                let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                let [own, speaker, nearby, _] = &plain;
                let sums = (0..index.len()).map(|s| own[s] + speaker[s] + nearby[s]);
                assert_eq!(
                    bits(&found.local),
                    bits(&sums.collect::<Vec<_>>()),
                    "{query}"
                );
                let parts = [
                    &found.own,
                    &found.speaker,
                    &found.nearby,
                    &found.conversations,
                ];
                for (i, (part, plain)) in parts.into_iter().zip(&plain).enumerate() {
                    assert_eq!(bits(part), bits(plain), "{query}, step {step}, part {i}");
                }
                match found.active {
                    ScoringRows::All(_) => full += 1,
                    ScoringRows::Selected(_) => sparse += 1,
                }
                raised += usize::from(found.speaker.iter().any(|&s| s > 0.0));
                let lists = prepared.tokens().unwrap().terms.iter();
                let lists = lists.filter_map(|(term, _)| index.words.get(term.as_str()));
                let visits = lists.map(Vec::len).sum();
                let known = Impacts::new(&index.slot_words, 1.0, visits);
                looked_up += usize::from(!known.table.is_empty());
            }
        }
        let seen = (full, sparse, raised, looked_up);
        assert!(
            full > 10 && sparse > 5 && raised > 20 && looked_up > 5,
            "{seen:?}"
        );
    }

    /// [ConversationIndex::split_evidence] as it was before it used masks: one
    /// entry per posting, hash tables, every pair of entries looked at.
    fn plain_split_evidence(
        index: &ConversationIndex,
        terms: &[(String, f64, &[Posting])],
        max_turn_gap: usize,
    ) -> Vec<(usize, SplitScore)> {
        // Collect hits per eligible conversation and record which query terms each
        // slot carries so we only reward genuine split-evidence pairs.
        let mut slot_mask: HashMap<usize, u64> = HashMap::new();
        let mut per_conv: HashMap<usize, Vec<(usize, usize, usize, f64)>> = HashMap::new();
        for (ti, (_, w, list)) in terms.iter().enumerate() {
            let bit = 1u64 << ti;
            for p in *list {
                let s = p.slot as usize;
                let c = index.slot_conv[s] as usize;
                *slot_mask.entry(s).or_insert(0) |= bit;
                let conv = &index.convs[c];
                if conv.id.is_none()
                    || conv.slots.len() < 2
                    || (index.isolate_notes && conv.labeled_count == 0)
                    || index.slots[s].at.is_none()
                {
                    continue;
                }
                per_conv
                    .entry(c)
                    .or_default()
                    .push((index.slots[s].pos, s, ti, *w));
            }
        }

        // Record which query landmark pairs ALREADY co-occur on at least one single
        // turn anywhere in the scoped index. When (ta, tb) already co-occurs on one
        // turn, a split-turn pair is not missing single-turn evidence and must not
        // invert single-hop rankings.
        let mut cooccur_mask = vec![0u64; terms.len()];
        for &mask in slot_mask.values() {
            if mask.count_ones() >= 2 {
                let mut m = mask;
                while m != 0 {
                    let ti = m.trailing_zeros() as usize;
                    cooccur_mask[ti] |= mask;
                    m &= m - 1;
                }
            }
        }

        // slot -> (total_score, best_pair_score, anchor_ti, target_ti, partner_slot, best_gap)
        let mut acc: HashMap<usize, (f64, f64, usize, usize, usize, usize)> = HashMap::new();
        for (group, mut hits) in per_conv {
            if hits.len() < 2 {
                continue;
            }
            hits.sort_unstable_by_key(|&(pos, s, ti, _)| (pos, s, ti));
            for i in 0..hits.len() {
                let (pos_a, sa, ta, wa) = hits[i];
                let mask_a = slot_mask[&sa];
                let mut through = pos_a;
                for &(pos_b, sb, tb, wb) in &hits[i + 1..] {
                    let gap = pos_b - pos_a;
                    if gap == 0 {
                        continue;
                    }
                    if gap > max_turn_gap {
                        break;
                    }
                    // A tie or missing time anywhere on this span rules
                    // out all longer pairs with this anchor.
                    if !index.ordered_span(group, through, pos_b) {
                        break;
                    }
                    through = pos_b;
                    if sa == sb || ta == tb {
                        continue;
                    }
                    let mask_b = slot_mask[&sb];
                    // Genuine split evidence: neither turn holds both, AND no single
                    // turn in the corpus already unifies this exact landmark pair.
                    if (mask_a & (1u64 << tb)) != 0
                        || (mask_b & (1u64 << ta)) != 0
                        || (cooccur_mask[ta] & (1u64 << tb)) != 0
                    {
                        continue;
                    }
                    // Complementary to ±2 `nearby`: give full weight to mid-range gaps >= 3
                    // and gentle weight to gaps 1..=2 already covered by `nearby`.
                    let gap_mult = if gap >= 3 { 1.0 } else { 0.30 };
                    let pair_score = gap_mult * (wa * wb) / (1.0 + (gap as f64).log2());
                    for (me, other, my_t, other_t) in [(sa, sb, ta, tb), (sb, sa, tb, ta)] {
                        let entry = acc
                            .entry(me)
                            .or_insert((0.0, 0.0, my_t, other_t, other, gap));
                        entry.0 += pair_score;
                        if pair_score > entry.1 {
                            entry.1 = pair_score;
                            entry.2 = my_t;
                            entry.3 = other_t;
                            entry.4 = other;
                            entry.5 = gap;
                        }
                    }
                }
            }
        }

        let entry = |(s, (total, best, anchor, target, partner, gap))| {
            let score = SplitScore {
                total,
                best,
                anchor,
                target,
                partner,
                gap,
            };
            (s, score)
        };
        acc.into_iter().map(entry).collect()
    }

    #[test]
    fn split_evidence_equals_its_plain_form_to_the_last_bit() {
        let mut seed = 77_u64;
        let mut pick = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        const WORDS: [&str; 10] = [
            "cobalt", "ferry", "ledger", "harbor", "lantern", "copper", "orchard", "granite",
            "velvet", "saddle",
        ];
        let (mut pairs, mut turns, mut several) = (0, 0, 0);
        for round in 0..120 {
            let n = [30, 200, 500][round % 3];
            let texts: Vec<_> = (0..n)
                .map(|_| {
                    (0..pick(4))
                        .map(|_| WORDS[pick(10)])
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            let keys: Vec<_> = (0..n).map(|i| format!("k{i:03}")).collect();
            let rows = (0..n).map(|i| ConversationRow {
                key: &keys[i],
                conversation: [Some("dock"), Some("quay"), None, Some("yard")][i / 17 % 4],
                // Ties and missing times cut some spans short.
                at: (pick(23) > 0)
                    .then(|| at((i - usize::from(pick(29) == 0).min(i)) as i64))
                    .flatten(),
                text: &texts[i],
            });
            let mut index = build(rows.collect());
            index.set_isolate_notes(round % 5 == 4);
            let terms: Vec<_> = WORDS[..2 + pick(9)]
                .iter()
                .enumerate()
                .filter_map(|(i, w)| {
                    Some((
                        w.to_string(),
                        2.2 + i as f64 / 7.0,
                        &index.words.get(*w)?[..],
                    ))
                })
                .collect();
            for reach in [1, 2, 5, 40] {
                let sorted = |mut found: Vec<(usize, SplitScore)>| {
                    found.sort_unstable_by_key(|x| x.0);
                    let exact = |(s, x): (usize, SplitScore)| {
                        let scores = (x.total.to_bits(), x.best.to_bits());
                        (s, scores, x.anchor, x.target, x.partner, x.gap)
                    };
                    found.into_iter().map(exact).collect::<Vec<_>>()
                };
                let found = index.split_evidence(&terms, reach);
                several += found.iter().filter(|(_, x)| x.total > x.best).count();
                turns += found.len();
                pairs += usize::from(!found.is_empty());
                let plain = plain_split_evidence(&index, &terms, reach);
                assert_eq!(sorted(found), sorted(plain), "round {round}, reach {reach}");
            }
        }
        assert!(
            pairs > 40 && turns > 1000 && several > 300,
            "{pairs} {turns} {several}"
        );
    }

    #[test]
    fn looked_up_impacts_and_lanes_agree_with_the_plain_functions() {
        let lengths: Vec<u32> = (0..3000).map(|i| i * 7 % 2600).collect();
        for (mean, visits) in [(0.7, 0), (31.4, 65_536), (512.3, usize::MAX / 2)] {
            let impacts = Impacts::new(&lengths, mean, visits);
            assert_eq!(impacts.table.is_empty(), visits < 65_536);
            for count in 0..7_u32 {
                for &length in &lengths {
                    let plain = bm25(count as usize, f64::from(length) / mean);
                    assert_eq!(impacts.get(count, length).to_bits(), plain.to_bits());
                }
            }
        }
        for n in 0..40_usize {
            let scores: Vec<f64> = (0..n).map(|i| ((i * 17 + n) % 23) as f64 / 7.0).collect();
            let plain = scores.iter().copied().fold(0.0, f64::max);
            assert_eq!(highest(&scores).to_bits(), plain.to_bits());
        }
    }

    #[test]
    fn mixed_vector_batches_keep_exact_rankings_after_edits_and_removals() {
        fn model(texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
            Ok(texts
                .iter()
                .map(|text| {
                    let digest = blake3::hash(text.as_bytes());
                    digest
                        .as_bytes()
                        .iter()
                        .map(|&b| f32::from(b) - 96.0)
                        .collect()
                })
                .collect())
        }
        let mut index = ConversationIndex::empty(Visibility::Private, Some(Arc::new(model)));
        let names: Vec<_> = (0..30).map(|i| format!("key-{i}")).collect();
        let mut values: Vec<_> = (0..30).map(|i| format!("report {i}")).collect();
        for (round, n) in [7, 8, 9, 16, 24, 19, 17, 10, 3, 25].into_iter().enumerate() {
            values[1] = format!("revision {round}");
            values[2] = values[1].clone(); // one explicit tie
            let batch = || {
                (0..n)
                    .map(|i| row(&names[i], "", i as i64, &values[i]))
                    .collect()
            };
            index.update(batch()).unwrap();
            let mut fresh = ConversationIndex::empty(Visibility::Private, Some(Arc::new(model)));
            fresh.update(batch()).unwrap();
            let mut query = model(&["report"]).unwrap().pop().unwrap();
            unit(&mut query, 32).unwrap();
            let mut scalar: Vec<_> = index
                .slots
                .iter()
                .map(|slot| {
                    let id = slot
                        .key
                        .strip_prefix("key-")
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    let mut row = model(&[&values[id]]).unwrap().pop().unwrap();
                    unit(&mut row, 32).unwrap();
                    let score: f32 = row.iter().zip(&query).map(|(x, y)| x * y).sum();
                    f64::from(score).max(0.0)
                })
                .collect();
            let raw = index.similarity("report").unwrap().unwrap();
            assert_eq!(raw, scalar);
            // With words and neighboring cues absent, the final meaning
            // component must still match the scalar normalization exactly.
            let signal = normalize(&mut scalar);
            let blank = ConversationQuery::new("").direct_only();
            let ranked = index.rank(&blank, false, false, false, Some(raw)).unwrap();
            assert_eq!(ranked.map(|r| r.meaning), (signal > 0.0).then_some(scalar));
            for q in ["report", "revision", "unseen"] {
                assert_eq!(
                    index.search(q, n, usize::MAX).unwrap(),
                    fresh.search(q, n, usize::MAX).unwrap()
                );
            }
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
    fn freeing_the_tail_trims_conversations_and_speakers() -> anyhow::Result<()> {
        let first = || row("a", "a", 1, "Ana: ferry");
        let third = || row("c", "c", 3, "Cora: seats");
        let mut idx = build(vec![
            first(),
            row("b", "b", 2, "Ben: pier"),
            third(),
            row("d", "d", 4, "Dan: tickets"),
            row("e", "e", 5, "Eva: boat"),
            row("f", "f", 6, "Fred: harbor"),
        ]);
        assert_eq!((idx.convs.len(), idx.speakers.len()), (6, 6));
        // The hole at b must survive when d and e become trailing holes.
        for key in ["d", "b", "e", "f"] {
            let gone = idx.held(&HashSet::from([key]));
            idx.apply_changes(&gone, vec![])?;
        }
        assert_eq!((idx.convs.len(), idx.speakers.len()), (3, 3));
        assert_eq!(
            (
                idx.conv_words.len(),
                idx.conv_grams.len(),
                idx.speaker_counts.len()
            ),
            (3, 3, 3)
        );
        assert_eq!(idx.free_convs, [1]);
        assert_eq!(idx.free_speakers, [1]);
        let added = KnownRow {
            key: "g",
            conversation: Some("g"),
            at: at(7),
            body: Body::Text("Gina: ferry"),
            vector: None,
        };
        idx.apply_changes(&HashMap::new(), vec![added])?;
        assert_eq!((idx.convs.len(), idx.speakers.len()), (3, 3));
        assert_fresh(
            &idx,
            vec![first(), third(), row("g", "g", 7, "Gina: ferry")],
        );
        Ok(())
    }

    #[test]
    fn undoing_appends_leaves_only_the_original_messages() -> anyhow::Result<()> {
        let first = "Ana Reis: cobalt ferry";
        let rows = || {
            vec![
                row("a", "trip", 1, first),
                row("b", "trip", 2, "User: Lisbon"),
            ]
        };
        let mut index = ConversationIndex::empty(Visibility::Private, Some(Arc::new(letters)));
        index.update(rows())?;
        let original = index.clone();
        let shared = *blake3::hash(first.as_bytes()).as_bytes();
        assert_eq!(index.keys_for_digests(&[shared]), ["a"]);
        let extra = "Ben Reis: vermilion ferry, vermilion";
        let added = |key, conversation, at, text| KnownRow {
            key,
            conversation: Some(conversation),
            at,
            body: Body::Text(text),
            vector: None,
        };
        let later = day("2025-05-01");
        let more = vec![
            added("c", "trip", at(2), first),
            added("d", "other", later, extra),
            added("e", "other", later, "Ben Reis: vermilion pier"),
        ];
        let mut all = rows();
        all.extend(more.iter().map(|r| ConversationRow {
            key: r.key,
            conversation: r.conversation,
            at: r.at,
            text: r.body.text().unwrap(),
        }));
        let fresh = build(all);
        index.apply_changes(&HashMap::new(), more)?;
        let removed = *blake3::hash(extra.as_bytes()).as_bytes();
        let copies = index.keys_for_digests(&[shared, removed]);
        assert_eq!(copies, ["d", "a", "c"]);
        assert_eq!(copies, fresh.keys_for_digests(&[shared, removed]));
        let query = ConversationQuery::new("ferry");
        index.acr_from_index(&query, &["d"], 4, 10, 8, |_| Ok(vec![extra.into()]))?;
        index.exchange_pool(&query, 10, 1000, 10, &HashSet::new())?;
        assert!(index.exchange_layout.get().is_some());
        assert!(!index.seed_cache.0.lock().unwrap().by_digest.is_empty());

        let gone = index.held(&HashSet::from(["e", "c", "d"]));
        let changes = index.apply_changes(&gone, Vec::new())?;
        assert_eq!((changes.removed, changes.kept), (3, 2));
        assert_fresh(&index, rows());
        assert_eq!(index.describe(), original.describe());
        assert!(!index.words.keys().any(|word| word.contains("vermil")));
        assert!(!index.grams.contains_key(&['v', 'e', 'r', 'm']));
        assert_eq!(index.speakers, original.speakers);
        assert_eq!(index.speaker_ids, original.speaker_ids);
        assert_eq!(index.speaker_terms, original.speaker_terms);
        assert_eq!(index.speaker_counts, original.speaker_counts);
        assert_eq!(index.named_convs, original.named_convs);
        assert_eq!(index.years, original.years);
        assert_eq!(index.obs_days, original.obs_days);
        assert_eq!(index.key_to_slot, original.key_to_slot);
        assert!(index.exchange_layout.get().is_none());
        assert!(index.seed_cache.0.lock().unwrap().by_digest.is_empty());
        assert!(index.digest_slots.get().is_some());
        assert_eq!(index.keys_for_digests(&[shared, removed]), ["a"]);
        Ok(())
    }

    #[test]
    fn an_update_reads_only_what_changed_and_a_failed_one_changes_nothing() {
        let first = || row("a", "x", 0, "cobalt shipment ");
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
