//! Recover the initiating user record when the topic occurs in its reply.
//! Only explicitly labeled, chronologically adjacent observations can pair.
//! Corpus counts are descriptive. A repeated term does not certify a fact.

use super::{
    pick_ranked, ConversationIndex, ConversationMatch, ConversationQuery, DebiasBasis,
    EvidenceSelection, Posting, MAX_DEBIAS_COMPONENTS,
};
use spectral_core::text::split_label;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

mod clarifications;
mod details;
mod followups;
mod words;
pub(crate) use clarifications::dialogue_flags;
pub use clarifications::ClarificationWitness;
pub use details::ExchangeDetail;
pub use followups::FollowUpWitness;
pub(crate) use words::Words;

/// Names from an operation that the caller has independently selected.
/// Supply only the operation and required input names, never guessed
/// values or the output of a historical action. This is a retrieval
/// hint and is never recorded as a live observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationCue {
    words: Arc<str>,
    fields: Arc<str>,
}

impl OperationCue {
    /// Split identifiers on punctuation, case changes and acronym endings.
    /// Return None if the operation name itself has no letters or digits.
    pub fn new(name: &str, required: &[&str]) -> Option<Self> {
        let mut words = String::new();
        append_identifier(&mut words, name);
        if words.is_empty() {
            return None;
        }
        let mut fields = String::new();
        for field in required {
            append_identifier(&mut words, field);
            append_identifier(&mut fields, field);
        }
        Some(Self {
            words: words.into(),
            fields: fields.into(),
        })
    }

    /// The text used for lexical matching, before stemming and deduplication.
    pub fn words(&self) -> &str {
        &self.words
    }

    /// Required input names only, split on identifier boundaries.
    pub fn field_words(&self) -> &str {
        &self.fields
    }
}

fn append_identifier(out: &mut String, text: &str) {
    let mut previous = None::<char>;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_alphanumeric() {
            previous = None;
            continue;
        }
        let split = previous.is_none_or(|p| {
            c.is_uppercase()
                && (p.is_lowercase()
                    || p.is_numeric()
                    || (p.is_uppercase() && chars.peek().is_some_and(|v| v.is_lowercase())))
        });
        if split && !out.is_empty() {
            out.push(' ');
        }
        out.push(c);
        previous = Some(c);
    }
}

/// One stem that contributed to the score of an exchange.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeCue {
    pub stem: String,
    /// This stem came only from the caller's selected operation. It
    /// counts once at half the weight of a direct question term.
    pub from_operation: bool,
    /// Eligible prompts in this snapshot which include the stem.
    pub prompts: usize,
    /// How many of those prompts have at least one reply with that stem.
    pub repeated: usize,
    /// Contribution of the initiating turn.
    pub direct: f64,
    /// Contribution of the strongest matching reply, counted at most once.
    pub reply: f64,
    /// The reply is inspect-only. It cannot stand in for a user statement.
    pub reply_key: Option<String>,
}

/// Blend share for the opt-in fielded exchange BM25F channel relative to
/// the recurrence channel (symmetric `0.50 * recurrence_norm + 0.50 * bm25f_norm`).
const BM25_SHARE: f64 = 0.50;

/// One stem's contribution to the opt-in fielded exchange BM25F score.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeBm25Cue {
    pub stem: String,
    /// This stem came only from the caller's selected operation (half weight).
    pub from_operation: bool,
    /// Eligible exchanges in this snapshot containing the stem in prompt or reply.
    pub exchanges: usize,
    /// Total non-prompt reply postings for this stem across eligible exchanges.
    pub reply_postings: usize,
    /// Term frequency in the initiating user prompt.
    pub prompt_tf: u32,
    /// Sum of term frequencies across all visible replies in this exchange.
    pub reply_tf: u32,
    /// Chronologically ordered inspect-only keys of all replies in this exchange
    /// that contained the stem. Never delivered or credited as sources.
    pub reply_keys: Vec<String>,
    /// Additive BM25F contribution before peak normalization.
    pub score: f64,
}

/// Reproducible breakdown of the opt-in fielded exchange BM25F channel.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeBm25 {
    /// Unnormalized fielded BM25F score for this exchange.
    pub score: f64,
    /// Greatest recurrence word score across eligible exchanges (0 when none).
    pub word_peak: f64,
    /// Greatest fielded BM25F score across eligible exchanges.
    pub bm25_peak: f64,
    /// Blend weight of the BM25F channel (`0.50`).
    pub share: f64,
    /// Prompt word count divided by snapshot mean prompt words.
    pub prompt_length_ratio: f64,
    /// Exchange reply word count divided by snapshot mean reply words.
    pub reply_length_ratio: f64,
    /// Per-term BM25F contributions with every contributing reply key.
    pub cues: Vec<ExchangeBm25Cue>,
}

/// Positive cosines in the caller's vector space. Only the best assistant
/// reply counts, independent of the number of turns or intervening tools.
/// Both peaks are computed before packing, over eligible prompts only.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeSimilarity {
    pub prompt: f64,
    pub reply: f64,
    pub reply_key: Option<String>,
    /// Greatest word score, or zero when no prompt matched a word.
    pub word_peak: f64,
    /// Greatest sum of user and assistant cosines among all exchanges.
    pub pair_peak: f64,
}

/// The original user record and a reproducible breakdown of its score.
/// With no usable vector evidence the base is the sum of the word cues, or
/// with opt-in fielded BM25F
/// `(1 - share) * words/word_peak + share * bm25/bm25_peak`.
/// Otherwise divide that base by the similarity word peak, treating 0/0 as zero,
/// and add the square of (prompt + reply) / max(1, pair_peak).
/// Add any opt-in clarification contribution, then multiply by
/// [Self::detail_multiplier] to get the final score.
#[derive(Debug, Clone, PartialEq)]
pub struct ExchangeHit {
    pub key: String,
    pub score: f64,
    pub cues: Vec<ExchangeCue>,
    /// Opt-in fielded exchange BM25F breakdown when enabled and active.
    pub bm25: Option<ExchangeBm25>,
    /// Additional non-query terms in both prompt and reply, when enabled.
    pub details: Vec<ExchangeDetail>,
    pub similarity: Option<ExchangeSimilarity>,
    /// Opt-in clarification link (`u0 -> a1 -> u2`) when enabled and verified.
    pub clarification: Option<ClarificationWitness>,
    /// Opt-in backward post-tool follow-up link (`u_prev -> [Tool] -> u_follow`)
    /// when enabled and verified.
    pub followup: Option<FollowUpWitness>,
}

impl ExchangeHit {
    /// One plus a quarter of mass / (1 + mass), where mass is the sum
    /// of the detail weights. Exactly one when none qualify.
    pub fn detail_multiplier(&self) -> f64 {
        details::multiplier(self.details.iter().map(|d| d.weight).sum())
    }

    /// All supporting records other than the initiating user record.
    /// A reply or clarification dependency may support more than one cue.
    pub fn reply_keys(&self) -> impl Iterator<Item = &str> {
        self.cues
            .iter()
            .filter_map(|c| c.reply_key.as_deref())
            .chain(self.bm25.iter().flat_map(|b| {
                b.cues
                    .iter()
                    .flat_map(|c| c.reply_keys.iter().map(String::as_str))
            }))
            .chain(
                self.similarity
                    .as_ref()
                    .and_then(|s| s.reply_key.as_deref()),
            )
            .chain(self.details.iter().map(|d| d.reply_key.as_str()))
            .chain(self.clarification.iter().flat_map(|c| {
                [
                    Some(c.question_key.as_str()),
                    Some(c.clarification_key.as_str()),
                    c.confirmation_key.as_deref(),
                ]
                .into_iter()
                .flatten()
            }))
            .chain(
                self.followup
                    .iter()
                    .flat_map(|f| [f.followup_key.as_str(), f.tool_key.as_str()]),
            )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reply {
    Assistant,
    Tool,
}

impl Reply {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let (label, _) = split_label(text)?;
        if label.eq_ignore_ascii_case("assistant") || label.eq_ignore_ascii_case("agent") {
            Some(Self::Assistant)
        } else if label.eq_ignore_ascii_case("tool") || label.eq_ignore_ascii_case("tool call") {
            Some(Self::Tool)
        } else {
            None
        }
    }
}

const NONE: u32 = u32::MAX;

/// For each message, the initiating slot it belongs to. Only the clean
/// layout is cached. Feedback never gets carried across turns or scopes.
pub(super) struct Layout {
    source: Vec<u32>,
    prompts: Vec<u32>,
    assistants: Vec<u32>,
    replies: usize,
    mean_words: f64,
    reply_words: Vec<u32>,
    mean_reply_words: f64,
    details: OnceLock<details::Table>,
    clarifications: OnceLock<clarifications::Table>,
    followups: OnceLock<followups::Table>,
    debias: [OnceLock<DebiasBasis>; MAX_DEBIAS_COMPONENTS],
}

impl Layout {
    fn build(idx: &ConversationIndex) -> Self {
        let mut source = vec![NONE; idx.slots.len()];
        let mut reply_words = vec![0u32; idx.slots.len()];
        let mut prompts = Vec::new();
        let mut assistants = Vec::new();
        let mut replies = 0;
        let mut total_words = 0u64;
        let mut total_reply_words = 0u64;
        for conv in &idx.convs {
            let mut origin = NONE;
            for &slot in &conv.slots {
                let s = slot as usize;
                let row = &idx.slots[s];
                if row.role == Some(EvidenceSelection::UserMessages) {
                    origin = slot;
                    prompts.push(slot);
                    total_words += row.words;
                } else if origin != NONE && row.follows && row.reply_label.is_some() {
                    if row.reply_label == Some(Reply::Assistant) {
                        assistants.push(slot);
                    }
                    replies += 1;
                    let rw = idx.slot_words[s];
                    reply_words[origin as usize] = reply_words[origin as usize].saturating_add(rw);
                    total_reply_words += u64::from(rw);
                } else {
                    origin = NONE;
                }
                source[s] = origin;
            }
        }
        Self {
            source,
            details: OnceLock::new(),
            clarifications: OnceLock::new(),
            followups: OnceLock::new(),
            debias: std::array::from_fn(|_| OnceLock::new()),
            mean_words: (total_words as f64 / prompts.len().max(1) as f64).max(1.0),
            mean_reply_words: (total_reply_words as f64 / prompts.len().max(1) as f64).max(1.0),
            reply_words,
            prompts,
            assistants,
            replies,
        }
    }

    /// A rejection can only truncate an exchange. It never creates a
    /// new link. Copy the compact assignment vector at the first affected
    /// key, then visit each discarded position at most once. Disputes
    /// outside this snapshot need no work and cannot change the score.
    fn restrict(&self, idx: &ConversationIndex, rejected: &HashSet<String>) -> Option<Self> {
        let mut source = None;
        let mut reply_words = None;
        let mut replies = self.replies;
        for key in rejected {
            let Some(&slot) = idx.key_to_slot.get(key.as_str()) else {
                continue;
            };
            let origin = self.source[slot];
            if origin == NONE {
                continue;
            }
            let live = source.get_or_insert_with(|| self.source.clone());
            let rwords = reply_words.get_or_insert_with(|| self.reply_words.clone());
            let row = &idx.slots[slot];
            for &next in &idx.convs[row.conv].slots[row.pos..] {
                if live[next as usize] != origin {
                    break;
                }
                live[next as usize] = NONE;
                if next != origin {
                    replies -= 1;
                    rwords[origin as usize] =
                        rwords[origin as usize].saturating_sub(idx.slot_words[next as usize]);
                }
            }
        }
        let source = source?;
        let reply_words = reply_words.expect("reply_words initialized alongside source");
        let kept = |&&slot: &&u32| source[slot as usize] != NONE;
        let prompts: Vec<_> = self.prompts.iter().filter(kept).copied().collect();
        let assistants = self.assistants.iter().filter(kept).copied().collect();
        let mean_words = if prompts.len() == self.prompts.len() {
            self.mean_words
        } else {
            let total: u64 = prompts.iter().map(|&i| idx.slots[i as usize].words).sum();
            (total as f64 / prompts.len().max(1) as f64).max(1.0)
        };
        let total_reply: u64 = prompts
            .iter()
            .map(|&i| u64::from(reply_words[i as usize]))
            .sum();
        let mean_reply_words = (total_reply as f64 / prompts.len().max(1) as f64).max(1.0);
        Some(Self {
            source,
            prompts,
            assistants,
            replies,
            mean_words,
            reply_words,
            mean_reply_words,
            details: OnceLock::new(),
            clarifications: OnceLock::new(),
            followups: OnceLock::new(),
            debias: std::array::from_fn(|_| OnceLock::new()),
        })
    }

    fn debias_basis(&self, idx: &ConversationIndex, components: usize) -> &DebiasBasis {
        let k = components.clamp(1, MAX_DEBIAS_COMPONENTS);
        self.debias[k - 1].get_or_init(|| {
            let mut active_slots = Vec::with_capacity(self.prompts.len() + self.replies);
            for conv in &idx.convs {
                for &slot in &conv.slots {
                    if self.source[slot as usize] != NONE {
                        active_slots.push(slot);
                    }
                }
            }
            idx.vectors.build_debias_basis(&active_slots, k)
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Match {
    own: u32,
    reply: u32,
    reply_sum: u32,
    via: u32,
}

impl Match {
    fn score(&self, length_ratio: f64, weight: f64) -> (f64, f64) {
        let own = f64::from(self.own);
        let reply = f64::from(self.reply);
        // Mild length normalization for quoted or compound user turns.
        // Even an arbitrarily long series of replies earns at most half
        // of the maximum credit available for a direct occurrence.
        (
            weight * (2.0 * own / (own + 0.65 + 0.35 * length_ratio)),
            weight * (reply / (reply + 1.0)),
        )
    }

    fn bm25_score(&self, prompt_lr: f64, reply_lr: f64, weight: f64) -> f64 {
        let own = f64::from(self.own);
        let reply_sum = f64::from(self.reply_sum);
        let ptf = 2.0 * own / (0.65 + 0.35 * prompt_lr) + reply_sum / (0.40 + 0.60 * reply_lr);
        weight * (2.2 * ptf / (ptf + 1.2))
    }
}

struct Term<'a> {
    stem: &'a str,
    from_operation: bool,
    postings: &'a [Posting],
    prompts: usize,
    repeated: usize,
    weight: f64,
    exchanges: usize,
    reply_postings: usize,
    bm25_weight: f64,
}

/// Only assistant replies mapped by the authorized, ordered layout take
/// part in vector comparisons. Retain compact pointers until packing.
struct Fusion<'a> {
    dots: &'a [f64],
    via: Vec<u32>,
    word_peak: f64,
    pair_peak: f64,
}

impl Fusion<'_> {
    fn reply(&self, i: usize) -> f64 {
        let s = self.via[i];
        if s == NONE {
            0.0
        } else {
            self.dots[s as usize]
        }
    }

    fn score(&self, i: usize, words: f64) -> f64 {
        let lexical = if self.word_peak > 0.0 {
            words / self.word_peak
        } else {
            0.0
        };
        // A perfect match on one side counts as one unit. Never divide a
        // weak match by an arbitrarily small best match. Squaring keeps
        // incidental shared vocabulary from overwhelming direct support.
        let signal = (self.dots[i] + self.reply(i)) / self.pair_peak.max(1.0);
        lexical + signal * signal
    }

    fn proof(&self, idx: &ConversationIndex, i: usize) -> ExchangeSimilarity {
        ExchangeSimilarity {
            prompt: self.dots[i],
            reply: self.reply(i),
            reply_key: (self.via[i] != NONE)
                .then(|| idx.slots[self.via[i] as usize].key.to_string()),
            word_peak: self.word_peak,
            pair_peak: self.pair_peak,
        }
    }
}

impl Layout {
    fn fuse<'a>(
        &self,
        dots: &'a [f64],
        scores: &mut [f64],
        active: &mut Vec<usize>,
        pre_normalized: bool,
    ) -> Option<Fusion<'a>> {
        if self.assistants.is_empty() {
            return None;
        }
        let mut via = vec![NONE; dots.len()];
        let mut best = 0.0_f64;
        let mut least = f64::INFINITY;
        // The layout is chronological within each exchange. A later tie
        // cannot displace an earlier witness, even after a slot moves.
        for &s in &self.assistants {
            let i = self.source[s as usize] as usize;
            let dot = dots[s as usize];
            if dot > 0.0 && (via[i] == NONE || dot > dots[via[i] as usize]) {
                via[i] = s;
            }
            best = best.max(dot);
            least = least.min(dot);
        }
        let mut f = Fusion {
            dots,
            via,
            word_peak: if pre_normalized { 1.0 } else { 0.0 },
            pair_peak: 0.0,
        };
        for &slot in &self.prompts {
            let i = slot as usize;
            best = best.max(dots[i]);
            least = least.min(dots[i]);
            if !pre_normalized {
                f.word_peak = f.word_peak.max(scores[i]);
            }
            f.pair_peak = f.pair_peak.max(dots[i] + f.reply(i));
        }
        // A constant embedding gives no reason to prefer a prompt that
        // received a reply. Preserve the original lexical scale and order.
        if best <= least {
            return None;
        }
        active.clear();
        for &slot in &self.prompts {
            let i = slot as usize;
            scores[i] = f.score(i, scores[i]);
            if scores[i] > 0.0 {
                active.push(i);
            }
        }
        Some(f)
    }
}

impl ConversationIndex {
    /// Search visible user statements together with their recorded replies.
    /// The exclusions apply before term frequencies, pairing, and ranking.
    /// As with the other index probes, direct users of this snapshot own
    /// freshness. Harmony checks the live store and supplies the veto set.
    pub fn exchange_pool(
        &self,
        query: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        rejected: &HashSet<String>,
    ) -> anyhow::Result<Vec<ExchangeHit>> {
        if max_messages == 0 || max_bytes == 0 {
            return Ok(Vec::new());
        }
        if query.vector_debias_components > 0 {
            let raw = self.similarity_raw(query.text)?;
            let (q_vec, raw_dots) = match &raw {
                Some((q, d)) => (Some(q.as_slice()), Some(d.as_slice())),
                None => (None, None),
            };
            self.score_exchanges(
                query,
                max_messages,
                max_bytes,
                depth,
                rejected,
                raw_dots,
                q_vec,
            )
        } else {
            let dots = self.similarity(query.text)?;
            self.score_exchanges(
                query,
                max_messages,
                max_bytes,
                depth,
                rejected,
                dots.as_deref(),
                None,
            )
        }
    }

    /// Rank direct user matches and their exchanges from the same vector
    /// pass. Use a direct-only query so unverified neighbors cannot supply
    /// reply evidence through the direct channel. Exclusions apply to the
    /// exchange pool. Direct results remain visible for the caller's audit.
    pub fn exchange_candidates(
        &self,
        query: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        rejected: &HashSet<String>,
    ) -> anyhow::Result<(Vec<ConversationMatch>, Vec<ExchangeHit>)> {
        if max_messages == 0 || max_bytes == 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        anyhow::ensure!(
            query.direct_only,
            "exchange candidates require a direct-only query"
        );
        let (exchanges, direct_dots) = if query.vector_debias_components > 0 {
            let raw = self.similarity_raw(query.text)?;
            let (q_vec, raw_dots) = match &raw {
                Some((q, d)) => (Some(q.as_slice()), Some(d.as_slice())),
                None => (None, None),
            };
            let exchanges = self.score_exchanges(
                query,
                max_messages,
                max_bytes,
                depth,
                rejected,
                raw_dots,
                q_vec,
            )?;
            let pos = raw.map(|(_, d)| d.into_iter().map(|v| v.max(0.0)).collect());
            (exchanges, pos)
        } else {
            let dots = self.similarity(query.text)?;
            let exchanges = self.score_exchanges(
                query,
                max_messages,
                max_bytes,
                depth,
                rejected,
                dots.as_deref(),
                None,
            )?;
            (exchanges, dots)
        };
        let direct = self.candidate_pool_scored(
            query,
            max_messages,
            max_bytes,
            depth,
            EvidenceSelection::UserMessages,
            direct_dots,
        )?;
        Ok((direct, exchanges))
    }

    /// Like [`Self::exchange_candidates`], and also returns exact direct match
    /// records for exchange contenders that ranked below the top-`depth` direct
    /// cutoff so callers can fuse exchange and direct signals without a cutoff
    /// cliff. Uses the same single ranking pass.
    #[allow(clippy::type_complexity)]
    pub fn exchange_candidates_with_direct(
        &self,
        query: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        rejected: &HashSet<String>,
    ) -> anyhow::Result<(
        Vec<ConversationMatch>,
        Vec<ExchangeHit>,
        HashMap<String, ConversationMatch>,
    )> {
        if max_messages == 0 || max_bytes == 0 {
            return Ok((Vec::new(), Vec::new(), HashMap::new()));
        }
        anyhow::ensure!(
            query.direct_only,
            "exchange candidates require a direct-only query"
        );
        let (exchanges, direct_dots) = if query.vector_debias_components > 0 {
            let raw = self.similarity_raw(query.text)?;
            let (q_vec, raw_dots) = match &raw {
                Some((q, d)) => (Some(q.as_slice()), Some(d.as_slice())),
                None => (None, None),
            };
            let exchanges = self.score_exchanges(
                query,
                max_messages,
                max_bytes,
                depth,
                rejected,
                raw_dots,
                q_vec,
            )?;
            let pos = raw.map(|(_, d)| d.into_iter().map(|v| v.max(0.0)).collect());
            (exchanges, pos)
        } else {
            let dots = self.similarity(query.text)?;
            let exchanges = self.score_exchanges(
                query,
                max_messages,
                max_bytes,
                depth,
                rejected,
                dots.as_deref(),
                None,
            )?;
            (exchanges, dots)
        };
        let extra_keys: Vec<&str> = exchanges.iter().map(|h| h.key.as_str()).collect();
        let (direct, extra_direct) = self.candidate_pool_scored_with_extras(
            query,
            max_messages,
            max_bytes,
            depth,
            EvidenceSelection::UserMessages,
            direct_dots,
            &extra_keys,
        )?;
        Ok((direct, exchanges, extra_direct))
    }

    #[allow(clippy::too_many_arguments)]
    fn score_exchanges(
        &self,
        query: &ConversationQuery<'_>,
        max_messages: usize,
        max_bytes: usize,
        depth: usize,
        rejected: &HashSet<String>,
        dots: Option<&[f64]>,
        query_unit: Option<&[f32]>,
    ) -> anyhow::Result<Vec<ExchangeHit>> {
        let clean = self
            .exchange_layout
            .get_or_init(|| Arc::new(Layout::build(self)));
        let restricted = clean.restrict(self, rejected);
        let layout = restricted.as_ref().unwrap_or(clean);
        if layout.replies == 0 {
            return Ok(Vec::new());
        }

        let n = self.slots.len();
        let ratio = |i: usize| f64::from(self.slot_words[i]) / layout.mean_words;
        let reply_ratio = |i: usize| f64::from(layout.reply_words[i]) / layout.mean_reply_words;
        let mut hits = vec![Match::default(); n];
        let mut scores = vec![0.0_f64; n];
        let mut bm25_scores = if query.prefer_exchange_bm25 {
            vec![0.0_f64; n]
        } else {
            Vec::new()
        };
        let mut active = Vec::new();
        let mut touched = Vec::new();
        let mut terms = Vec::new();
        let question = query.tokens()?;
        let operation = match query.operation {
            Some(cue) if !query.text.trim().is_empty() => {
                super::query_terms(&super::content_words(cue.words()))?
            }
            _ => Vec::new(),
        };
        let primary = question
            .terms
            .iter()
            .map(|(t, n)| (t, 1.0 + (*n as f64).ln(), false));
        let hints = operation
            .iter()
            .filter(|(t, _)| !question.contains(t))
            .map(|(t, _)| (t, 0.5, true));
        for (stem, frequency, from_operation) in primary.chain(hints) {
            let Some(list) = self.words.get(stem) else {
                continue;
            };
            let mut replies = 0;
            for &p in list {
                let origin = layout.source[p.slot as usize];
                if origin == NONE {
                    continue;
                }
                let m = &mut hits[origin as usize];
                if m.own == 0 && m.reply == 0 {
                    touched.push(origin as usize);
                }
                if p.slot != origin {
                    replies += 1;
                }
                self.add_exchange_match(m, origin, p);
            }
            // Counts use this visibility and clock only. Laplace smoothing
            // keeps a rare term measurable. Subtract its background rate in
            // replies so a universal speaker tag cannot convey a topic.
            let exchanges = touched.len();
            let (mut prompts, mut repeated) = (0, 0);
            for &i in &touched {
                prompts += usize::from(hits[i].own > 0);
                repeated += usize::from(hits[i].own > 0 && hits[i].reply > 0);
            }
            let recurrence = (repeated + 1) as f64 / (prompts + 2) as f64;
            let background = replies as f64 / (layout.replies as f64 + 2.0);
            let idf = ((layout.prompts.len() + 1) as f64 / (prompts as f64 + 0.5)).ln();
            let weight = idf * (recurrence - background).max(0.0) * frequency;
            let bm25_weight = if query.prefer_exchange_bm25 && exchanges > 0 {
                let idf_ex = (1.0
                    + (layout.prompts.len() as f64 - exchanges as f64 + 0.5)
                        / (exchanges as f64 + 0.5))
                    .ln();
                idf_ex * (1.0 - background).max(0.0) * frequency
            } else {
                0.0
            };
            for i in touched.drain(..) {
                let m = std::mem::take(&mut hits[i]);
                if weight > 0.0 {
                    if scores[i] == 0.0 {
                        active.push(i);
                    }
                    let (direct, reply) = m.score(ratio(i), weight);
                    scores[i] += direct + reply;
                }
                if bm25_weight > 0.0 {
                    bm25_scores[i] += m.bm25_score(ratio(i), reply_ratio(i), bm25_weight);
                }
            }
            if weight > 0.0 || bm25_weight > 0.0 {
                terms.push(Term {
                    stem,
                    from_operation,
                    postings: list,
                    prompts,
                    repeated,
                    weight,
                    exchanges,
                    reply_postings: replies,
                    bm25_weight,
                });
            }
        }

        let bm25_peaks = if query.prefer_exchange_bm25 {
            let mut word_peak = 0.0_f64;
            let mut bm25_peak = 0.0_f64;
            for &slot in &layout.prompts {
                let i = slot as usize;
                word_peak = word_peak.max(scores[i]);
                bm25_peak = bm25_peak.max(bm25_scores[i]);
            }
            if bm25_peak > 0.0 {
                active.clear();
                for &slot in &layout.prompts {
                    let i = slot as usize;
                    let w_norm = if word_peak > 0.0 {
                        scores[i] / word_peak
                    } else {
                        0.0
                    };
                    let b_norm = bm25_scores[i] / bm25_peak;
                    let blended = (1.0 - BM25_SHARE) * w_norm + BM25_SHARE * b_norm;
                    scores[i] = blended;
                    if blended > 0.0 {
                        active.push(i);
                    }
                }
                Some((word_peak, bm25_peak))
            } else {
                None
            }
        } else {
            None
        };

        let debiased_buf = match (dots, query_unit) {
            (Some(raw_dots), Some(q_unit)) if query.vector_debias_components > 0 => Some(
                layout
                    .debias_basis(self, query.vector_debias_components)
                    .apply(q_unit, raw_dots, &layout.prompts, &layout.assistants),
            ),
            _ => None,
        };
        let eff_dots = debiased_buf.as_deref().or(dots);
        let pre_normalized = bm25_peaks.is_some_and(|(word_peak, _)| word_peak > 0.0);
        let fusion =
            eff_dots.and_then(|d| layout.fuse(d, &mut scores, &mut active, pre_normalized));
        let (clar_table, clar_lifts) = if query.prefer_clarifications && !active.is_empty() {
            let table = clarifications::Table::get(self, clean)?;
            let required_fields = match query.operation {
                Some(cue) if !query.text.trim().is_empty() && !cue.field_words().is_empty() => {
                    super::query_terms(&super::content_words(cue.field_words()))?
                }
                _ => Vec::new(),
            };
            let lifts = table.apply(
                self,
                clean,
                restricted.as_ref(),
                question,
                &operation,
                &required_fields,
                &mut scores,
                &mut active,
            );
            (Some(table), lifts)
        } else {
            (None, Vec::new())
        };
        let details = if query.prefer_details && !active.is_empty() {
            let table = details::Table::get(self, clean)?;
            Some(table.view(self, clean, restricted.as_ref(), question, &operation))
        } else {
            None
        };
        let (followup_table, followup_lifts) = if query.prefer_tool_followups && !active.is_empty()
        {
            let table = followups::Table::get(self, clean);
            let lifts = table.apply(
                clean,
                restricted.as_ref(),
                details.as_ref(),
                &mut scores,
                &mut active,
            );
            (Some(table), lifts)
        } else {
            (None, Vec::new())
        };
        let upper = if details.is_some() {
            details::UPPER
        } else {
            1.0
        };
        let order = active.into_iter().map(|i| (upper * scores[i], i)).collect();
        let mut seen = HashSet::new();
        let chosen = pick_ranked(
            order,
            |a, b| self.cmp_slot_order(a, b),
            |i| self.slot_bytes[i] as usize + 1,
            (max_messages, max_bytes),
            depth,
            |i| seen.insert(self.slots[i].digest),
            details.as_ref().map(|view| view.refine(&mut scores)),
        );
        // Materialize proof only for contenders. The second walk is over
        // postings for query terms, without any text loads or per-pair cache.
        let mut selected = vec![NONE; n];
        let mut out = Vec::with_capacity(chosen.len());
        for (pos, &i) in chosen.iter().enumerate() {
            selected[i] = pos as u32;
            out.push(ExchangeHit {
                key: self.slots[i].key.to_string(),
                score: scores[i],
                cues: Vec::new(),
                bm25: bm25_peaks
                    .filter(|_| bm25_scores[i] > 0.0)
                    .map(|(word_peak, bm25_peak)| ExchangeBm25 {
                        score: bm25_scores[i],
                        word_peak,
                        bm25_peak,
                        share: BM25_SHARE,
                        prompt_length_ratio: ratio(i),
                        reply_length_ratio: reply_ratio(i),
                        cues: Vec::new(),
                    }),
                details: details
                    .as_ref()
                    .map(|d| d.proof(self, i))
                    .unwrap_or_default(),
                similarity: fusion.as_ref().map(|f| f.proof(self, i)),
                clarification: clar_table.and_then(|table| {
                    clar_lifts
                        .get(i)
                        .and_then(|lift| lift.as_ref().map(|l| table.witness(self, l)))
                }),
                followup: followup_table.and_then(|table| {
                    followup_lifts
                        .get(i)
                        .and_then(|lift| lift.as_ref().map(|l| table.witness(self, l)))
                }),
            });
        }
        let mut bm25_reply_slots = if bm25_peaks.is_some() {
            vec![Vec::<u32>::new(); chosen.len()]
        } else {
            Vec::new()
        };
        for term in terms {
            for &p in term.postings {
                let origin = layout.source[p.slot as usize];
                if origin == NONE {
                    continue;
                }
                let pos = selected[origin as usize];
                if pos == NONE {
                    continue;
                }
                self.add_exchange_match(&mut hits[origin as usize], origin, p);
                if term.bm25_weight > 0.0 && p.slot != origin {
                    bm25_reply_slots[pos as usize].push(p.slot);
                }
            }
            for (pos, (&i, hit)) in chosen.iter().zip(&mut out).enumerate() {
                let m = std::mem::take(&mut hits[i]);
                let reply_slots = if term.bm25_weight > 0.0 {
                    let slots = &mut bm25_reply_slots[pos];
                    slots.sort_unstable_by_key(|&s| self.slots[s as usize].pos);
                    std::mem::take(slots)
                } else {
                    Vec::new()
                };
                if m.own == 0 && m.reply == 0 {
                    continue;
                }
                if term.weight > 0.0 {
                    let (direct, reply) = m.score(ratio(i), term.weight);
                    hit.cues.push(ExchangeCue {
                        stem: term.stem.to_owned(),
                        from_operation: term.from_operation,
                        prompts: term.prompts,
                        repeated: term.repeated,
                        direct,
                        reply,
                        reply_key: (m.reply > 0)
                            .then(|| self.slots[m.via as usize].key.to_string()),
                    });
                }
                if term.bm25_weight > 0.0 {
                    if let Some(bm25) = &mut hit.bm25 {
                        let score = m.bm25_score(ratio(i), reply_ratio(i), term.bm25_weight);
                        bm25.cues.push(ExchangeBm25Cue {
                            stem: term.stem.to_owned(),
                            from_operation: term.from_operation,
                            exchanges: term.exchanges,
                            reply_postings: term.reply_postings,
                            prompt_tf: m.own,
                            reply_tf: m.reply_sum,
                            reply_keys: reply_slots
                                .into_iter()
                                .map(|s| self.slots[s as usize].key.to_string())
                                .collect(),
                            score,
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    fn add_exchange_match(&self, m: &mut Match, origin: u32, p: Posting) {
        if p.slot == origin {
            m.own = p.count;
        } else {
            m.reply_sum = m.reply_sum.saturating_add(p.count);
            if p.count > m.reply
                || (p.count == m.reply
                    && self.slots[p.slot as usize].pos < self.slots[m.via as usize].pos)
            {
                m.reply = p.count;
                m.via = p.slot;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::ConversationRow;
    use chrono::DateTime;
    use spectral_core::visibility::Visibility;

    fn row<'a>(key: &'a str, sec: i64, text: &'a str) -> ConversationRow<'a> {
        ConversationRow {
            key,
            text,
            conversation: Some("observations"),
            at: DateTime::from_timestamp(sec, 0),
        }
    }

    fn ask(index: &ConversationIndex, query: &str, exclude: &[&str]) -> Vec<ExchangeHit> {
        let blocked = exclude.iter().map(|k| k.to_string()).collect();
        index
            .exchange_pool(&ConversationQuery::new(query), 10, 5000, 0, &blocked)
            .unwrap()
    }

    #[test]
    fn a_reply_can_supply_a_missing_term_only_in_an_ordered_exchange() {
        let rows = vec![
            row("start", 1, "User: show me that item"),
            row("first", 2, "Assistant: fetching the chart"),
            row("via", 3, "Tool: zircon zircon"),
            row("later", 4, "Assistant: zircon zircon"),
            row("new", 5, "Human: unrelated note"),
            row("other", 6, "Ana: zircon"),
            row("stray", 7, "Assistant: zircon"),
        ];
        let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
        let got = ask(&idx, "zircon", &[]);
        assert_eq!(got.len(), 1);
        let h = &got[0];
        assert_eq!(h.key, "start");
        assert_eq!(h.cues.len(), 1);
        assert_eq!(h.cues[0].reply_key.as_deref(), Some("via"));
        assert_eq!(h.cues[0].direct, 0.);
        assert_eq!(h.cues[0].reply, h.score);
        for key in ["start", "first", "via"] {
            assert!(ask(&idx, "zircon", &[key]).is_empty());
            assert_eq!(ask(&idx, "zircon", &[]), got);
        }
    }

    #[test]
    fn exchange_layout_matches_rebuild_after_moving_editing_and_forgetting() {
        let make = |at: Option<i64>, text, ep| {
            let mut b = row("b", 2, text);
            b.at = at.and_then(|t| DateTime::from_timestamp(t, 0));
            b.conversation = ep;
            vec![
                row("a", 1, "User: bring the sample"),
                b,
                row("d", 4, "User: another sample"),
                row("e", 5, "Assistant: noted"),
            ]
        };
        let open = || make(Some(2), "Assistant: amber", Some("observations"));
        let mut idx = ConversationIndex::build_scoped(open(), Visibility::Public).unwrap();
        let first = ask(&idx, "amber", &[]);
        assert_eq!(first[0].key, "a");
        let unchanged = idx.clone();
        for (t, reply, episode, target) in [
            (Some(6), "Assistant: amber", Some("observations"), Some("d")),
            (Some(4), "Assistant: amber", Some("observations"), None),
            (None, "Assistant: amber", Some("observations"), None),
            (Some(2), "Assistant: amber", None, None),
            (Some(2), "Assistant: amber", Some("outside"), None),
            (Some(2), "Assistant: green", Some("observations"), None),
            (Some(2), "Assistant: amber", Some("observations"), Some("a")),
        ] {
            let mut input = make(t, reply, episode);
            input.reverse();
            idx.update(input).unwrap();
            let fresh =
                ConversationIndex::build_scoped(make(t, reply, episode), Visibility::Public)
                    .unwrap();
            let got = ask(&idx, "amber", &[]);
            assert_eq!(got, ask(&fresh, "amber", &[]));
            assert_eq!(got.first().map(|h| h.key.as_str()), target);
        }
        let mut rows = open();
        rows.remove(1);
        idx.update(rows).unwrap();
        assert!(ask(&idx, "amber", &[]).is_empty());
        assert_eq!(ask(&unchanged, "amber", &[]), first);
    }

    #[test]
    fn repeated_clues_count_once_and_message_bytes_are_enforced() {
        let rows = vec![
            row("a", 1, "User: left amber"),
            row("b", 2, "Assistant: amber"),
            row("c", 3, "Tool: amber"),
            row("d", 4, "User: right"),
            row("e", 5, "Assistant: noted"),
        ];
        let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
        let q = ConversationQuery::new("left amber");
        let got = ask(&idx, "left amber", &[]);
        assert_eq!(got.len(), 1);
        let hit = &got[0];
        let amber = hit.cues.iter().find(|c| c.stem == "amber").unwrap();
        assert_eq!((amber.prompts, amber.repeated), (1, 1));
        assert_eq!(amber.reply_key.as_deref(), Some("b"));
        assert_eq!(
            hit.score,
            hit.cues.iter().map(|c| c.direct + c.reply).sum::<f64>()
        );
        let bytes = "User: left amber".len();
        assert!(idx
            .exchange_pool(&q, 1, bytes, 0, &HashSet::new())
            .unwrap()
            .is_empty());
        assert_eq!(
            idx.exchange_pool(&q, 1, bytes + 1, 0, &HashSet::new())
                .unwrap(),
            got
        );
    }

    #[test]
    fn equal_matches_get_equal_credit_with_the_earliest_matching_assistant() {
        let model = |texts: &[&str]| {
            Ok(texts
                .iter()
                .map(|&text| {
                    if text == "amber" || text.ends_with("high") {
                        vec![1.0, 0.0]
                    } else if text.ends_with("medium") {
                        vec![3.0, 4.0]
                    } else {
                        vec![0.0, 1.0]
                    }
                })
                .collect())
        };
        let mut idx = ConversationIndex::empty(Visibility::Public, Some(Arc::new(model)));
        // Tool vectors are deliberately stronger than the two assistants.
        let mut rows = vec![
            row("a", 1, "User: amber box"),
            row("b", 2, "Tool call: high"),
            row("z", 3, "Agent: medium"),
            row("e", 4, "assistant: medium"),
            row("x", 5, "Human: amber bag"),
            row("y", 6, "ASSISTANT: medium"),
            row("p", 7, "User: high"),
            row("t", 8, "Tool: high"),
            row("d", 9, "User: irrelevant"),
            row("u", 10, "Stranger: unrelated"),
            row("v", 11, "Assistant: high"),
        ];
        rows.reverse();
        idx.update(rows).unwrap();
        let hits = ask(&idx, "amber", &[]);
        assert_eq!(hits.len(), 3);
        for (user, via) in [("a", "z"), ("x", "y")] {
            let h = hits.iter().find(|h| h.key == user).unwrap();
            let proof = h.similarity.as_ref().unwrap();
            assert_eq!(proof.word_peak, h.cues[0].direct);
            assert_eq!(proof.pair_peak, 1.0);
            assert_eq!(proof.reply_key.as_deref(), Some(via));
            assert!((h.score - 1.36).abs() < 1e-6);
        }
        let only_vector = hits.last().unwrap();
        assert_eq!(only_vector.key, "p");
        assert!(only_vector.cues.is_empty());
        assert_eq!(only_vector.score, 1.0);
        assert_eq!(only_vector.reply_keys().count(), 0);
        for rejection in ["b", "z"] {
            let filtered = ask(&idx, "amber", &[rejection]);
            let a = filtered.iter().find(|h| h.key == "a").unwrap();
            assert_eq!(a.reply_keys().count(), 0);
            assert_eq!(a.similarity.as_ref().unwrap().reply, 0.0);
            assert_eq!(a.score, 1.0);
        }
        assert_eq!(ask(&idx, "amber", &[]), hits);
    }

    #[test]
    fn uninformative_vectors_preserve_word_scores_and_zero_budgets_skip_embedding() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        let rows = || {
            vec![
                row("a", 1, "User: amber"),
                row("b", 2, "Assistant: held"),
                row("c", 3, "User: blue"),
            ]
        };
        let words = ConversationIndex::build_scoped(rows(), Visibility::Public).unwrap();
        for value in [0.0_f32, 1.0] {
            let n = Arc::new(AtomicUsize::new(0));
            let observed = n.clone();
            let model = move |texts: &[&str]| {
                observed.fetch_add(1, Relaxed);
                Ok(vec![vec![value]; texts.len()])
            };
            let mut idx = ConversationIndex::empty(Visibility::Public, Some(Arc::new(model)));
            idx.update(rows()).unwrap();
            assert_eq!(n.load(Relaxed), 1);
            let q = ConversationQuery::new("amber").direct_only();
            for (messages, bytes) in [(0, 100), (3, 0)] {
                let (direct, exchange) = idx
                    .exchange_candidates(&q, messages, bytes, 30, &HashSet::new())
                    .unwrap();
                assert!(direct.is_empty() && exchange.is_empty());
            }
            assert!(idx
                .exchange_candidates(&ConversationQuery::new("amber"), 3, 100, 0, &HashSet::new())
                .is_err());
            assert_eq!(n.load(Relaxed), 1);
            let (direct, exchange) = idx
                .exchange_candidates(&q, 3, 100, 0, &HashSet::new())
                .unwrap();
            assert_eq!(n.load(Relaxed), 2);
            assert_eq!(
                direct,
                idx.candidate_pool(&q, 3, 100, 0, EvidenceSelection::UserMessages)
                    .unwrap()
            );
            assert_eq!(exchange, ask(&words, "amber", &[]));
            assert!(exchange[0].similarity.is_none());
        }
    }

    #[test]
    fn fielded_bm25_recovers_rare_reply_only_terms_tracks_all_replies_and_stays_opt_in() {
        let make = || {
            vec![
                row("u1", 1, "User: check parcel status alpha"),
                row("t1", 2, "Tool: zpid99102"),
                row("a1", 3, "Assistant: confirmed zpid99102"),
                row("u2", 4, "User: check parcel status beta"),
                row(
                    "a2",
                    5,
                    "Assistant: zpid99102 appears inside a very long noisy log dump with many unrelated filler words alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega",
                ),
                row("u3", 6, "User: unrelated chat"),
                row("a3", 7, "Assistant: noted"),
            ]
        };
        let fresh = ConversationIndex::build_scoped(make(), Visibility::Public).unwrap();
        let mut rev = make();
        rev.reverse();
        let mut updated = ConversationIndex::empty(Visibility::Public, None);
        updated.update(rev).unwrap();

        let plain_q = ConversationQuery::new("zpid99102");
        let plain = fresh
            .exchange_pool(&plain_q, 10, 5000, 0, &HashSet::new())
            .unwrap();
        assert!(plain.iter().all(|h| h.bm25.is_none()));

        let bm25_q = ConversationQuery::new("zpid99102").with_exchange_bm25();
        let got_fresh = fresh
            .exchange_pool(&bm25_q, 10, 5000, 0, &HashSet::new())
            .unwrap();
        let got_updated = updated
            .exchange_pool(&bm25_q, 10, 5000, 0, &HashSet::new())
            .unwrap();
        assert_eq!(got_fresh, got_updated);
        assert_eq!(got_fresh.len(), 2);
        // Compact multi-reply exchange u1 beats verbose single-reply u2 via length-normalized reply_sum.
        assert_eq!(got_fresh[0].key, "u1");
        let proof = got_fresh[0].bm25.as_ref().expect("bm25 witness");
        assert_eq!(proof.cues.len(), 1);
        assert_eq!(proof.cues[0].prompt_tf, 0);
        assert_eq!(proof.cues[0].reply_tf, 2);
        assert_eq!(proof.cues[0].reply_keys, vec!["t1", "a1"]);
        let reply_keys: HashSet<&str> = got_fresh[0].reply_keys().collect();
        assert!(reply_keys.contains("t1"));
        assert!(reply_keys.contains("a1"));

        // Vetoing the later reply a1 removes it from reply_keys and reduces reply_tf to 1.
        let blocked: HashSet<String> = ["a1".to_string()].into_iter().collect();
        let after_veto = fresh.exchange_pool(&bm25_q, 10, 5000, 0, &blocked).unwrap();
        let u1_after = after_veto.iter().find(|h| h.key == "u1").unwrap();
        let p_after = u1_after.bm25.as_ref().unwrap();
        assert_eq!(p_after.cues[0].reply_tf, 1);
        assert_eq!(p_after.cues[0].reply_keys, vec!["t1"]);
    }

    #[test]
    fn fielded_bm25_redaction_every_subset_matches_independent_rebuild() {
        let model = |texts: &[&str]| {
            Ok(texts
                .iter()
                .map(|&t| {
                    if t.contains("amber") || t.contains("zircon") {
                        vec![1.0, 0.2]
                    } else {
                        vec![0.1, 1.0]
                    }
                })
                .collect())
        };
        let specs = [
            ("u0", 1, "User: check amber parcel"),
            ("t1", 2, "Tool: zircon amber"),
            ("a2", 3, "Assistant: parcel zircon"),
            ("u3", 4, "User: show amber invoice"),
            ("a4", 5, "Assistant: invoice ready"),
            ("a5", 6, "Assistant: zircon noted"),
        ];
        // Preserve position and ties: a redaction explicitly breaks an exchange
        // chain rather than deleting the row and joining its neighbors.
        let build_rows = |mask: u8| {
            specs
                .iter()
                .enumerate()
                .map(|(bit, &(k, sec, text))| {
                    let body = if (mask & (1 << bit)) == 0 {
                        text
                    } else {
                        "[redacted]"
                    };
                    row(k, sec, body)
                })
                .collect::<Vec<_>>()
        };
        let full_lex = ConversationIndex::build_scoped(build_rows(0), Visibility::Public).unwrap();
        let mut full_vec = ConversationIndex::empty(Visibility::Public, Some(Arc::new(model)));
        full_vec.update(build_rows(0)).unwrap();

        let q = ConversationQuery::new("amber zircon")
            .with_exchange_bm25()
            .with_echoed_details();

        for mask in 0u8..(1 << specs.len()) {
            let blocked: HashSet<String> = specs
                .iter()
                .enumerate()
                .filter(|(bit, _)| (mask & (1 << bit)) != 0)
                .map(|(_, &(k, _, _))| k.to_string())
                .collect();
            let rebuilt_lex =
                ConversationIndex::build_scoped(build_rows(mask), Visibility::Public).unwrap();
            assert_eq!(
                full_lex.exchange_pool(&q, 10, 5000, 0, &blocked).unwrap(),
                rebuilt_lex
                    .exchange_pool(&q, 10, 5000, 0, &HashSet::new())
                    .unwrap(),
                "lexical BM25F mismatch for redaction mask {mask:#08b}"
            );

            let mut rebuilt_vec =
                ConversationIndex::empty(Visibility::Public, Some(Arc::new(model)));
            rebuilt_vec.update(build_rows(mask)).unwrap();
            assert_eq!(
                full_vec.exchange_pool(&q, 10, 5000, 0, &blocked).unwrap(),
                rebuilt_vec
                    .exchange_pool(&q, 10, 5000, 0, &HashSet::new())
                    .unwrap(),
                "vector BM25F mismatch for redaction mask {mask:#08b}"
            );
        }
    }

    #[test]
    fn exchange_candidates_with_direct_backfills_below_depth_cutoff() {
        let mut rows = Vec::new();
        for i in 0..8 {
            rows.push(row(
                Box::leak(format!("d{i}").into_boxed_str()),
                (i * 2 + 1) as i64,
                Box::leak(
                    format!("User: forecast forecast weather weather district{i}").into_boxed_str(),
                ),
            ));
            rows.push(row(
                Box::leak(format!("r{i}").into_boxed_str()),
                (i * 2 + 2) as i64,
                "Assistant: generic note",
            ));
        }
        // Weak direct match (falls below direct depth=3) but strong exchange match via rare reply term.
        rows.push(row("target", 20, "User: weather"));
        rows.push(row("tr1", 21, "Tool: zpid99102 zpid99102"));
        rows.push(row("tr2", 22, "Assistant: zpid99102"));

        let idx = ConversationIndex::build_scoped(rows, Visibility::Public).unwrap();
        let q = ConversationQuery::new("forecast weather zpid99102").direct_only();
        let (direct_plain, ex_plain) = idx
            .exchange_candidates(&q, 2, 5000, 3, &HashSet::new())
            .unwrap();
        let (direct_aligned, ex_aligned, extra) = idx
            .exchange_candidates_with_direct(&q, 2, 5000, 3, &HashSet::new())
            .unwrap();
        assert_eq!(direct_plain, direct_aligned);
        assert_eq!(ex_plain, ex_aligned);
        assert!(!direct_aligned.iter().any(|m| m.key == "target"));
        assert!(ex_aligned.iter().any(|h| h.key == "target"));
        let backfilled = extra.get("target").expect("backfilled direct match");
        let deep = idx
            .candidate_pool(&q, 20, 5000, 20, EvidenceSelection::UserMessages)
            .unwrap();
        let expected = deep.iter().find(|m| m.key == "target").unwrap();
        assert_eq!(backfilled, expected);
    }

    #[test]
    fn vector_debias_removes_shared_anisotropy_cone_and_matches_redacted_rebuild() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        // 16-dim embeddings with a strong shared anisotropy cone on axis 0.
        // Distractor sits deep inside the cone (hub), while target aligns with
        // the query on orthogonal topic axis 5.
        let embed_calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = embed_calls.clone();
        let model = move |texts: &[&str]| {
            calls_ref.fetch_add(1, Relaxed);
            Ok(texts
                .iter()
                .map(|&t| {
                    let mut v = vec![0.0_f32; 16];
                    if t == "semantic probe" {
                        v[0] = 0.95;
                        v[5] = 0.31;
                    } else if t.contains("hub_distractor") {
                        v[0] = 0.995;
                        v[1] = 0.10;
                    } else if t.contains("target_topic") {
                        v[0] = 0.70;
                        v[5] = 0.50;
                        v[6] = 0.51;
                    } else {
                        // Background exchanges span 3 shared global directions (axes 0, 1, 2)
                        // so top-3 PCs are strictly orthogonal to rare topic axis 5.
                        let h = t
                            .bytes()
                            .fold(0usize, |a, b| a.wrapping_add(usize::from(b)));
                        v[0] = 0.80;
                        v[1] = if h % 2 == 0 { 0.45 } else { -0.45 };
                        v[2] = if (h / 2) % 2 == 0 { 0.35 } else { -0.35 };
                        v[7 + (h % 9)] = 0.12;
                    }
                    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                    for x in &mut v {
                        *x /= norm;
                    }
                    v
                })
                .collect())
        };
        let specs = [
            ("u0", 1, "User: hub_distractor item zero"),
            ("a0", 2, "Assistant: hub_distractor reply zero"),
            ("u1", 3, "User: target_topic item one"),
            ("a1", 4, "Assistant: target_topic reply one"),
            ("u2", 5, "User: filler alpha"),
            ("a2", 6, "Assistant: filler alpha reply"),
            ("u3", 7, "User: filler beta"),
            ("a3", 8, "Assistant: filler beta reply"),
            ("u4", 9, "User: filler gamma"),
            ("a4", 10, "Assistant: filler gamma reply"),
            ("u5", 11, "User: filler delta"),
            ("a5", 12, "Assistant: filler delta reply"),
            ("u6", 13, "User: filler epsilon"),
            ("a6", 14, "Assistant: filler epsilon reply"),
            ("u7", 15, "User: filler zeta"),
            ("a7", 16, "Assistant: filler zeta reply"),
        ];
        let make = |redacted: Option<&str>| {
            specs
                .iter()
                .map(|&(k, sec, txt)| {
                    let body = if redacted == Some(k) {
                        "[redacted]"
                    } else {
                        txt
                    };
                    row(k, sec, body)
                })
                .collect::<Vec<_>>()
        };

        let mut fresh = ConversationIndex::empty(Visibility::Public, Some(Arc::new(model.clone())));
        fresh.update(make(None)).unwrap();
        let mut rev_rows = make(None);
        rev_rows.reverse();
        let mut updated =
            ConversationIndex::empty(Visibility::Public, Some(Arc::new(model.clone())));
        updated.update(rev_rows).unwrap();

        let q_raw = ConversationQuery::new("semantic probe").direct_only();
        let (_, raw_hits) = fresh
            .exchange_candidates(&q_raw, 4, 5000, 10, &HashSet::new())
            .unwrap();
        // Without debiasing, hub_distractor beats target_topic via shared cone axis 0.
        assert_eq!(raw_hits[0].key, "u0");

        for k in [1usize, 3] {
            let q_deb = ConversationQuery::new("semantic probe")
                .direct_only()
                .with_vector_debias(k);
            let before = embed_calls.load(Relaxed);
            let (_, deb_fresh, _) = fresh
                .exchange_candidates_with_direct(&q_deb, 4, 5000, 10, &HashSet::new())
                .unwrap();
            assert_eq!(embed_calls.load(Relaxed), before + 1);
            let (_, deb_upd, _) = updated
                .exchange_candidates_with_direct(&q_deb, 4, 5000, 10, &HashSet::new())
                .unwrap();
            assert_eq!(deb_fresh, deb_upd, "update parity failed for k={k}");
            // Debiasing removes cone axis 0 so target_topic wins rank 1.
            assert_eq!(deb_fresh[0].key, "u1", "debias k={k} did not promote u1");

            // Redacting a reply matches an independently redacted rebuild bit-for-bit.
            let blocked: HashSet<String> = ["a2".to_string()].into_iter().collect();
            let got_red = fresh.exchange_pool(&q_deb, 4, 5000, 10, &blocked).unwrap();
            let mut rebuilt =
                ConversationIndex::empty(Visibility::Public, Some(Arc::new(model.clone())));
            rebuilt.update(make(Some("a2"))).unwrap();
            let exp_red = rebuilt
                .exchange_pool(&q_deb, 4, 5000, 10, &HashSet::new())
                .unwrap();
            assert_eq!(got_red, exp_red, "redaction parity failed for k={k}");
        }
    }
}
