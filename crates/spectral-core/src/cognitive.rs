//! Compact cognitive spectrography primitives shared across Spectral crates.
//!
//! Storing [`CognitiveProfile`] directly on in-memory index slots avoids
//! per-query text fetches and recomputation while giving every retrieval layer
//! O(1) access to a memory's cognitive and illocutionary shape:
//! - [`ActionType`]: semantic action class (`Decision`, `Discovery`, `Task`,
//!   `Advice`, `Reflection`, `Observation`).
//! - [`CognitiveProfile`]: compact stack-allocated 8-dimensional signature +
//!   interrogative flag (`is_question`) computed once per message.
//! - [`QuerySpectralTarget`]: deterministic asymmetric projection from a recall
//!   query's epistemic intent to the cognitive dimensions expected in its answer.

use crate::text::{eight, low_bytes, not_lowercase, split_label, LOWERCASE};
use serde::{Deserialize, Serialize};

/// The action type of a memory, classified by word-boundary keyword patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionType {
    Decision,
    Discovery,
    Task,
    Observation,
    Advice,
    Reflection,
}

impl ActionType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Discovery => "discovery",
            Self::Task => "task",
            Self::Observation => "observation",
            Self::Advice => "advice",
            Self::Reflection => "reflection",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "decision" => Self::Decision,
            "discovery" => Self::Discovery,
            "task" => Self::Task,
            "advice" => Self::Advice,
            "reflection" => Self::Reflection,
            _ => Self::Observation,
        }
    }
}

impl std::fmt::Display for ActionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compact, stack-allocated cognitive signature of a memory (computed once at
/// ingest / index refresh time).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CognitiveProfile {
    pub action_type: ActionType,
    /// Proper-noun, acronym, and concrete-entity richness (speaker label stripped).
    pub entity_density: f32,
    /// Signed decision commitment in `[-1.0, 1.0]` (sentence-density weighted).
    pub decision_polarity: f32,
    /// Causal, conditional, and rationale richness in `[0.0, 1.0]`.
    pub causal_depth: f32,
    /// Signed sentiment / preference intensity in `[-1.0, 1.0]` (sentence-density weighted).
    pub emotional_valence: f32,
    /// Explicit dates, months, weekdays, durations, relative times, and clocks in `[0.0, 1.0]`.
    pub temporal_specificity: f32,
    /// Explicit state transition, update, or supersession richness in `[0.0, 1.0]`.
    pub change_signal: f32,
    /// Standing user instructions, rules, constraints, or explicit preferences
    /// ("always include", "never use", "I prefer", "I'm allergic to") in `[0.0, 1.0]`.
    pub preference_signal: f32,
    /// Quantitative counts, durations, prices, clock times, and concrete
    /// first-person completed/owned activity markers in `[0.0, 1.0]`.
    pub quantity_signal: f32,
    /// Declarative answer-bearingness in `[0.0, 1.0]`; damps pure questions and
    /// short phatic filler ("Oh nice!", "Sure!").
    pub assertiveness: f32,
    /// True when the message body is a pure interrogative with no substantive
    /// declarative clause (used for Cognitive Q->A Resonance Transfer).
    pub is_question: bool,
}

impl Default for CognitiveProfile {
    fn default() -> Self {
        Self {
            action_type: ActionType::Observation,
            entity_density: 0.0,
            decision_polarity: 0.0,
            causal_depth: 0.0,
            emotional_valence: 0.0,
            temporal_specificity: 0.0,
            change_signal: 0.0,
            preference_signal: 0.0,
            quantity_signal: 0.0,
            assertiveness: 0.0,
            is_question: false,
        }
    }
}

impl CognitiveProfile {
    /// Compute the cognitive profile directly from raw text. Deterministic,
    /// local, and fast enough to precompute on every slot during index build.
    pub fn from_text(raw: &str) -> Self {
        let body = strip_speaker_prefix(raw).trim();
        if body.is_empty() {
            return Self::default();
        }

        let (counts, cues) = read_words(body);
        let sentences = counts.sentences.max(1) as f32;
        let action_type = classify_action(&cues);
        let entity_density = score_entity_density(&counts);
        let decision_polarity = score_decision_polarity(&cues, action_type, sentences);
        let causal_depth = score_causal_depth(&cues, sentences);
        let emotional_valence = score_emotional_valence(&cues, sentences);
        let temporal_specificity = score_temporal_specificity(&counts, &cues, sentences);
        let change_signal = score_change_signal(&cues, sentences);
        let preference_signal = score_preference_signal(&cues, sentences);
        let quantity_signal = score_quantity_signal(&counts, &cues, sentences);
        let (assertiveness, is_question) = score_assertiveness(body, &counts, &cues);

        Self {
            action_type,
            entity_density,
            decision_polarity,
            causal_depth,
            emotional_valence,
            temporal_specificity,
            change_signal,
            preference_signal,
            quantity_signal,
            assertiveness,
            is_question,
        }
    }

    /// Symmetric structural similarity between two memories/experiences (used
    /// for cross-wing / cross-episode structural analogy on live observations,
    /// NOT for question-to-memory recall).
    pub fn structural_similarity(&self, other: &Self) -> f64 {
        let action_match = if self.action_type == other.action_type {
            1.0_f64
        } else {
            0.0_f64
        };
        let mut sim = 0.0_f64;
        sim += 1.0 - f64::from((self.entity_density - other.entity_density).abs());
        sim += 1.0 - f64::from((self.decision_polarity - other.decision_polarity).abs()) * 0.5;
        sim += 1.0 - f64::from((self.causal_depth - other.causal_depth).abs());
        sim += 1.0 - f64::from((self.emotional_valence - other.emotional_valence).abs()) * 0.5;
        sim += 1.0 - f64::from((self.temporal_specificity - other.temporal_specificity).abs());
        sim += 1.0 - f64::from((self.change_signal - other.change_signal).abs());
        sim += 1.0 - f64::from((self.preference_signal - other.preference_signal).abs());
        sim += 1.0 - f64::from((self.quantity_signal - other.quantity_signal).abs());
        let numeric = (sim / 8.0).clamp(0.0, 1.0);
        0.35 * action_match + 0.65 * numeric
    }
}

/// Asymmetric target cognitive profile projected from a recall query.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct QuerySpectralTarget {
    pub want_decision: f32,
    pub want_discovery: f32,
    pub want_advice: f32,
    pub want_task: f32,
    pub want_reflection: f32,
    pub temporal: f32,
    pub causal: f32,
    pub emotional: f32,
    pub entity: f32,
    pub decision: f32,
    pub change: f32,
    pub want_preference: f32,
    pub want_quantity: f32,
    /// True iff the query carries at least one explicit epistemic cue.
    pub active: bool,
    /// True when the query explicitly asks about a question someone asked
    /// ("What did X ask?"), disabling interrogative Q->A damping.
    pub wants_question: bool,
    /// True when the query asks for a multi-item / multi-episode list or count
    /// ("What activities...", "What books...", "Where has...", "How many times..."),
    /// signaling Harmony to spread top slots across distinct episodes.
    pub wants_enumeration: bool,
}

/// Auditable alignment result for one candidate memory against a
/// [`QuerySpectralTarget`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpectralAlignment {
    /// Alignment score in `[0.0, 1.0]`. Zero when the target is inactive.
    pub score: f64,
    /// Which cognitive dimensions positively aligned.
    pub matched_dimensions: Vec<&'static str>,
}

impl QuerySpectralTarget {
    /// Infer the expected cognitive profile of an answer from the query alone.
    /// Deterministic, zero-LLM, abstains cleanly on neutral queries.
    pub fn from_query(query: &str) -> Self {
        let lower = query.to_lowercase();
        let mut t = Self::default();

        if has_any_phrase(
            &lower,
            &[
                "ask",
                "asked",
                "asking",
                "question",
                "questions",
                "wondered",
            ],
        ) {
            t.wants_question = true;
        }

        if has_any_phrase(
            &lower,
            &[
                "what activities",
                "what hobbies",
                "what books",
                "what events",
                "what places",
                "what sports",
                "what pets",
                "what kinds",
                "what types",
                "what ways",
                "in what ways",
                "what causes",
                "what instruments",
                "what artists",
                "what bands",
                "what foods",
                "what dishes",
                "what movies",
                "what shows",
                "what countries",
                "what cities",
                "what challenges",
                "what goals",
                "what projects",
                "how many times",
                "where has",
                "where have",
                "list all",
                "all the",
                "besides",
                "other than",
            ],
        ) {
            t.wants_enumeration = true;
        }

        // 0b. Quantitative / counting / duration / clock-time intent
        if has_any_phrase(
            &lower,
            &[
                "how many",
                "how much",
                "how long",
                "in total",
                "total",
                "average",
                "what time",
                "how old",
                "how often",
                "order of",
                "earliest to latest",
                "chronological",
            ],
        ) {
            t.want_quantity = 0.85;
            t.active = true;
        }

        // 1. Temporal intent ("when did/was/is/will", "what date", "how long", ...)
        // Avoid matching conditional "when <gerund>" clauses like "when building an app".
        let has_interrogative_when = has_any_phrase(
            &lower,
            &[
                "when did",
                "when was",
                "when were",
                "when is",
                "when are",
                "when will",
                "when does",
                "when do",
                "when has",
                "when have",
                "when had",
                "when can",
                "when could",
                "when would",
                "since when",
                "until when",
                "by when",
            ],
        );
        if has_interrogative_when
            || has_any_phrase(
                &lower,
                &[
                    "what date",
                    "what day",
                    "what year",
                    "what month",
                    "what time",
                    "which year",
                    "which month",
                    "which day",
                    "how long",
                    "how many years",
                    "how many months",
                    "how many days",
                    "how many weeks",
                    "how often",
                    "how recently",
                    "how soon",
                    "deadline",
                    "schedule",
                    "scheduled",
                    "birthday",
                    "anniversary",
                ],
            )
        {
            t.temporal = 1.0;
            t.active = true;
        }

        // 2. Causal / rationale intent ("why", "what caused", "reason", ...)
        if has_any_phrase(
            &lower,
            &[
                "why",
                "what caused",
                "how come",
                "reason",
                "reasons",
                "motivation",
                "motivated",
                "led to",
                "what made",
                "because",
            ],
        ) {
            t.causal = 1.0;
            t.want_decision = t.want_decision.max(0.5);
            t.want_discovery = t.want_discovery.max(0.5);
            t.active = true;
        }

        // 3. Decision / choice / commitment / change intent (high-precision cues)
        if has_any_phrase(
            &lower,
            &[
                "decide",
                "decided",
                "decision",
                "choose",
                "chose",
                "choice",
                "switch",
                "switched",
                "quit",
                "sign up",
                "signed up",
                "enroll",
                "enrolled",
            ],
        ) {
            t.decision = 0.9;
            t.want_decision = 1.0;
            t.want_task = t.want_task.max(0.4);
            t.active = true;
        }

        // 3b. Future plans / goals / active tasks
        if has_any_phrase(
            &lower,
            &[
                "plan",
                "plans",
                "planning",
                "goal",
                "goals",
                "working on",
                "prepare",
                "preparing",
            ],
        ) {
            t.want_task = 1.0;
            t.want_decision = t.want_decision.max(0.4);
            t.active = true;
        }

        // 3c. State-change / current-status / update intent
        if has_any_phrase(
            &lower,
            &[
                "currently",
                "still",
                "anymore",
                "changed",
                "change",
                "switched",
                "updated",
                "latest",
                "instead",
                "used to",
                "no longer",
            ],
        ) {
            t.change = 1.0;
            t.want_decision = t.want_decision.max(0.45);
            t.active = true;
        }

        // 4. Emotional / feeling / opinion intent (high selectivity)
        if has_any_phrase(
            &lower,
            &[
                "feel",
                "felt",
                "feeling",
                "feelings",
                "hate",
                "hated",
                "prefer",
                "preferred",
                "opinion",
                "think about",
                "react",
                "reaction",
                "excited",
                "worried",
                "proud",
                "passion",
                "passionate",
                "disappointed",
                "frustrated",
            ],
        ) {
            t.emotional = 1.0;
            t.want_reflection = t.want_reflection.max(0.8);
            t.want_decision = t.want_decision.max(0.35);
            t.active = true;
        }

        // 5. Advice / recommendation / preference / standing-instruction intent
        if has_any_phrase(
            &lower,
            &[
                "advice",
                "recommend",
                "recommended",
                "recommendation",
                "suggest",
                "suggested",
                "suggestion",
                "tip",
                "tips",
                "how to",
                "workaround",
            ],
        ) {
            t.want_advice = 1.0;
            t.want_task = t.want_task.max(0.75);
            t.want_preference = t.want_preference.max(0.85);
            t.causal = t.causal.max(0.45);
            t.active = true;
        }

        // 5b. Explicit preference / standing-instruction / personalized-option intent
        if has_any_phrase(
            &lower,
            &[
                "prefer",
                "preference",
                "preferences",
                "favorite",
                "favourite",
                "what should i",
                "how should i",
                "how would you",
                "might i like",
                "complement my",
                "what to look for",
                "any ideas",
                "can you show me",
                "what typical",
                "good options",
                "options i might",
            ],
        ) {
            t.want_preference = 1.0;
            t.active = true;
        }

        // 6. Discovery / learning intent
        if has_any_phrase(
            &lower,
            &[
                "discover",
                "discovered",
                "found out",
                "find out",
                "realize",
                "realized",
                "learned that",
                "notice",
                "noticed",
                "turns out",
            ],
        ) {
            t.want_discovery = 1.0;
            t.causal = t.causal.max(0.4);
            t.active = true;
        }

        t
    }

    /// Fast scalar alignment score in `[0.0, 1.0]` for hot ranking loops.
    #[inline]
    pub fn resonance_score(&self, profile: &CognitiveProfile) -> f64 {
        self.align(profile, |_| {})
    }

    // The scalar path compiles out the callback. The audit path records
    // precisely the dimensions that added to the numerator, in score order.
    #[inline]
    fn align(&self, profile: &CognitiveProfile, mut matched: impl FnMut(&'static str)) -> f64 {
        if !self.active || profile.assertiveness <= 0.05 {
            return 0.0;
        }
        let mut num = 0.0_f32;
        let mut den = 0.0_f32;
        let mut add = |name, weight: f32, value: f32| {
            if weight > 0.0 {
                let credit = weight * value;
                num += credit;
                den += weight;
                if credit > 0.0 {
                    matched(name);
                }
            }
        };
        add(
            "temporal_specificity",
            self.temporal,
            profile.temporal_specificity,
        );
        add("causal_depth", self.causal, profile.causal_depth);
        add(
            "emotional_valence",
            self.emotional,
            profile.emotional_valence.abs(),
        );
        add("entity_density", self.entity, profile.entity_density);
        add("change_signal", self.change, profile.change_signal);
        add(
            "preference",
            self.want_preference,
            profile.preference_signal,
        );
        add("quantity", self.want_quantity, profile.quantity_signal);
        if self.decision > 0.0 {
            let signal = if profile.action_type == ActionType::Decision {
                0.6 + 0.4 * profile.decision_polarity.abs()
            } else {
                0.35 * profile.decision_polarity.abs()
            };
            add("decision_polarity", self.decision, signal);
        }

        let action_weight = self
            .want_decision
            .max(self.want_discovery)
            .max(self.want_advice)
            .max(self.want_task)
            .max(self.want_reflection);
        if action_weight > 0.0 {
            let strength = match profile.action_type {
                ActionType::Decision => self.want_decision,
                ActionType::Discovery => self.want_discovery,
                ActionType::Advice => self.want_advice,
                ActionType::Task => self.want_task,
                ActionType::Reflection => self.want_reflection,
                ActionType::Observation => 0.0,
            };
            let credit = 0.65 * strength;
            num += credit;
            den += 0.65 * action_weight;
            if credit > 0.0 {
                matched(profile.action_type.as_str());
            }
        }

        if den <= 0.0 || num <= 0.0 {
            return 0.0;
        }
        let raw = (num / den).clamp(0.0, 1.0);
        f64::from(raw * (0.25 + 0.75 * profile.assertiveness))
    }

    /// Full auditable alignment naming every matched cognitive dimension.
    pub fn resonance(&self, profile: &CognitiveProfile) -> SpectralAlignment {
        let mut dims = Vec::new();
        let score = self.align(profile, |name| dims.push(name));
        if score == 0.0 {
            dims.clear();
        }
        SpectralAlignment {
            score,
            matched_dimensions: dims,
        }
    }

    /// Active target dimension labels for query-level instrumentation.
    pub fn active_dimensions(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.temporal > 0.0 {
            out.push("temporal_specificity");
        }
        if self.causal > 0.0 {
            out.push("causal_depth");
        }
        if self.decision > 0.0 || self.want_decision > 0.0 {
            out.push("decision");
        }
        if self.want_task > 0.0 {
            out.push("task");
        }
        if self.want_reflection > 0.0 {
            out.push("reflection");
        }
        if self.change > 0.0 {
            out.push("change_signal");
        }
        if self.want_preference > 0.0 {
            out.push("preference");
        }
        if self.want_quantity > 0.0 {
            out.push("quantity");
        }
        if self.emotional > 0.0 {
            out.push("emotional_valence");
        }
        if self.want_advice > 0.0 {
            out.push("advice");
        }
        if self.want_discovery > 0.0 {
            out.push("discovery");
        }
        if self.entity > 0.0 {
            out.push("entity_density");
        }
        out
    }
}

fn strip_speaker_prefix(text: &str) -> &str {
    let Some((prefix, rest)) = split_label(text) else {
        return text;
    };
    let is_role = ["user", "human", "assistant", "ai", "system"]
        .iter()
        .any(|role| prefix.eq_ignore_ascii_case(role));
    let is_name = prefix.starts_with(char::is_uppercase)
        && prefix.chars().count() <= 31
        && prefix
            .chars()
            .all(|c| c.is_alphanumeric() || " .'-_".contains(c));
    if is_role || is_name {
        rest
    } else {
        text
    }
}

fn has_phrase(text: &str, phrase: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(phrase).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(word)
            && !text[i + phrase.len()..].chars().next().is_some_and(word)
    })
}

fn has_any_phrase(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| has_phrase(text, p))
}

/// What a byte says about the word it stands in.
const SPACE: u8 = 1 << 0;
const LOWER: u8 = 1 << 1;
const UPPER: u8 = 1 << 2;
const DIGIT: u8 = 1 << 3;
/// A hyphen or an apostrophe.
const JOINT: u8 = 1 << 4;
/// A period, an exclamation mark or a question mark.
const MARK: u8 = 1 << 5;
const OTHER: u8 = 1 << 6;
/// Part of a character beyond ASCII.
const WIDE: u8 = 1 << 7;

static CLASS: [u8; 256] = {
    let mut class = [OTHER; 256];
    let mut b = 0;
    while b < 256 {
        class[b] = match b as u8 {
            b'\t'..=b'\r' | b' ' => SPACE,
            b'a'..=b'z' => LOWER,
            b'A'..=b'Z' => UPPER,
            b'0'..=b'9' => DIGIT,
            b'-' | b'\'' => JOINT,
            b'.' | b'!' | b'?' => MARK,
            0x80.. => WIDE,
            _ => OTHER,
        };
        b += 1;
    }
    class
};

/// Visit each word that `str::split_whitespace` would yield: where it starts,
/// where it ends, and the classes of its bytes.
#[inline(always)]
fn each_word(text: &str, mut visit: impl FnMut(usize, usize, u8)) {
    let bytes = text.as_bytes();
    let (mut start, mut seen) = (0, 0u8);
    // Most text is lowercase letters. Stop only at the other bytes. The ones
    // from `next` on have not been looked at.
    let (mut at, mut next) = (0, 0);
    while at < bytes.len() {
        let mut others = not_lowercase(eight(bytes, at));
        while others != 0 {
            let i = at + others.trailing_zeros() as usize / 8;
            others &= others - 1;
            let Some(&b) = bytes.get(i) else { break };
            if i < next {
                continue; // The rest of a wide character.
            }
            if i > next {
                seen |= LOWER;
            }
            next = i + 1;
            let class = CLASS[usize::from(b)];
            let space = if class == WIDE {
                let c = text[i..].chars().next().unwrap_or(' ');
                next = i + c.len_utf8();
                c.is_whitespace()
            } else {
                class == SPACE
            };
            if !space {
                seen |= class;
                continue;
            }
            if seen != 0 {
                visit(start, i, seen);
            }
            (start, seen) = (next, 0);
        }
        at += 8;
    }
    if next < bytes.len() {
        seen |= LOWER;
    }
    if seen != 0 {
        visit(start, bytes.len(), seen);
    }
}

/// Count what the scores need, reading the words of a message body once.
/// Nothing about the text survives the call.
fn read_words(body: &str) -> (Counts, ProfileCues) {
    let (mut tally, mut found) = (Tally::new(body), FoundCues::default());
    if body.is_ascii() {
        each_word(body, |start, end, seen| {
            tally.add(start, end, seen);
            found.look(body, start, end, seen);
        });
    } else {
        // A few characters beyond ASCII have an ASCII letter as lowercase.
        let lower = body.to_lowercase();
        each_word(body, |start, end, seen| tally.add(start, end, seen));
        each_word(&lower, |start, end, seen| {
            found.look(&lower, start, end, seen)
        });
    }
    (tally.finish(), found.counts())
}

/// What the words of a message body amount to.
#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    words: usize,
    /// Stretches between periods, exclamation marks and question marks.
    sentences: usize,
    /// Stretches of four or more words between periods and exclamation marks
    /// that do not end in a question mark.
    statements: usize,
    asks: bool,
    /// Words with a letter, a digit, a hyphen or an apostrophe.
    spelled: usize,
    /// Names, abbreviations and anything with a digit.
    entities: usize,
    /// Durations such as "3 years" and "few weeks".
    durations: usize,
    /// Years, dates and times of day in digits.
    dates: usize,
    /// Words with a digit.
    numbers: usize,
}

struct Tally<'a> {
    text: &'a str,
    counts: Counts,
    /// Where the last word stands that is more than punctuation.
    previous: std::ops::Range<usize>,
    starts_sentence: bool,
    sentence_has_text: bool,
    statement_words: usize,
    statement_asks: bool,
}

impl<'a> Tally<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            counts: Counts::default(),
            previous: 0..0,
            starts_sentence: true,
            sentence_has_text: false,
            statement_words: 0,
            statement_asks: false,
        }
    }

    #[inline(always)]
    fn add(&mut self, start: usize, end: usize, seen: u8) {
        self.counts.words += 1;
        if seen == LOWER {
            // Most words. No name, digit, mark or anything to trim.
            self.counts.spelled += 1;
            self.add_duration(&self.text.as_bytes()[start..end]);
            self.previous = start..end;
            self.starts_sentence = false;
            self.sentence_has_text = true;
            self.statement_words += 1;
            self.statement_asks = false;
        } else {
            self.add_mixed(start, end, seen);
        }
    }

    /// Count a unit of time after a number, both without their punctuation.
    #[inline(always)]
    fn add_duration(&mut self, trimmed: &[u8]) {
        if is_unit(trimmed) && is_quantity(&self.text[self.previous.clone()]) {
            self.counts.durations += 1;
        }
    }

    fn add_mixed(&mut self, start: usize, end: usize, seen: u8) {
        let word = &self.text[start..end];
        if seen & WIDE != 0 {
            let trimmed =
                word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'');
            self.counts.spelled += usize::from(!trimmed.is_empty());
            self.counts.entities += usize::from(is_entity(trimmed, self.starts_sentence));
            let lower = word.to_lowercase();
            let trimmed = trim_duration(&lower);
            if !trimmed.is_empty() {
                self.add_duration(trimmed.as_bytes());
                self.previous = start..end;
            }
        } else {
            let spelled = |b: u8| CLASS[usize::from(b)] & (LOWER | UPPER | DIGIT | JOINT) != 0;
            self.counts.spelled += usize::from(word.bytes().any(spelled));
            if seen & (UPPER | DIGIT) != 0 {
                let entity = is_entity(trim_ascii(word, spelled), self.starts_sentence);
                self.counts.entities += usize::from(entity);
            }
            let trimmed = trim_ascii(word, |b| {
                b.is_ascii_alphanumeric() || b == b'-' || b == b'/'
            });
            if !trimmed.is_empty() {
                self.add_duration(trimmed.as_bytes());
                self.previous = start..end;
            }
        }
        if seen & DIGIT != 0 {
            self.counts.numbers += 1;
            self.counts.dates += usize::from(is_date(word));
        }

        self.starts_sentence = word.ends_with(['.', '!', '?']);
        if seen & MARK == 0 {
            self.sentence_has_text = true;
            self.statement_words += 1;
            self.statement_asks = false;
            return;
        }
        // Marks may stand anywhere in a word, as in "v2.3" and "well...no".
        let mut counted = false;
        for b in word.bytes() {
            if let b'.' | b'!' = b {
                self.end_statement();
                counted = false;
            } else {
                self.statement_words += usize::from(!counted);
                self.statement_asks = b == b'?';
                counted = true;
            }
            if let b'.' | b'!' | b'?' = b {
                self.end_sentence();
            } else {
                self.sentence_has_text = true;
            }
        }
        self.counts.asks |= word.contains('?');
    }

    fn end_sentence(&mut self) {
        self.counts.sentences += usize::from(self.sentence_has_text);
        self.sentence_has_text = false;
    }

    fn end_statement(&mut self) {
        self.counts.statements += usize::from(self.statement_words >= 4 && !self.statement_asks);
        self.statement_words = 0;
        self.statement_asks = false;
    }

    fn finish(mut self) -> Counts {
        self.end_sentence();
        self.end_statement();
        self.counts
    }
}

/// Whether a word without its surrounding punctuation reads as a name, an
/// abbreviation or a number.
fn is_entity(trimmed: &str, starts_sentence: bool) -> bool {
    let is_pronoun_i = trimmed == "I" || trimmed.starts_with("I'");
    let is_abbrev = trimmed.len() >= 2
        && trimmed.bytes().all(|b| b.is_ascii_uppercase() || b == b'-')
        && trimmed.bytes().any(|b| b.is_ascii_uppercase());
    let is_proper = !starts_sentence
        && !is_pronoun_i
        && trimmed.len() >= 2
        && trimmed.starts_with(char::is_uppercase);
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    is_abbrev || is_proper || has_digit
}

fn trim_duration(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '/')
}

/// An ASCII word from its first to its last byte that `keep` accepts.
#[inline(always)]
fn trim_ascii(word: &str, keep: impl Fn(u8) -> bool) -> &str {
    let from = word.bytes().position(&keep).unwrap_or(word.len());
    let to = word.bytes().rposition(keep).map_or(from, |last| last + 1);
    &word[from..to]
}

/// A unit of time from minutes to decades, in any case.
#[inline(always)]
fn is_unit(word: &[u8]) -> bool {
    let first = word.first().map_or(0, |b| b | 0x20);
    matches!(first, b'y' | b'm' | b'w' | b'd' | b'h')
        && (3..=7).contains(&word.len())
        && is_unit_name(word)
}

fn is_unit_name(word: &[u8]) -> bool {
    const UNITS: [&str; 7] = ["year", "month", "week", "day", "hour", "minute", "decade"];
    let one = match word {
        [one @ .., b's' | b'S'] => one,
        _ => word,
    };
    UNITS.iter().any(|u| one.eq_ignore_ascii_case(u.as_bytes()))
}

/// Whether a word tells how many: a digit or a small number in letters.
fn is_quantity(word: &str) -> bool {
    let lower = word.to_lowercase();
    let p = trim_duration(&lower);
    p.bytes().any(|b| b.is_ascii_digit())
        || matches!(
            p,
            "one"
                | "two"
                | "three"
                | "four"
                | "five"
                | "six"
                | "seven"
                | "eight"
                | "nine"
                | "ten"
                | "dozen"
                | "couple"
                | "few"
                | "several"
                | "half"
        )
}

/// Whether a word is a year (19xx/20xx), a date (YYYY-MM-DD, MM/DD) or a time
/// of day (HH:MM, 3pm). Without a digit it is none of them.
fn is_date(word: &str) -> bool {
    let tok = word.trim_matches(|c: char| !c.is_alphanumeric() && c != ':' && c != '-' && c != '/');
    let year = tok.len() == 4
        && tok.bytes().all(|b| b.is_ascii_digit())
        && (tok.starts_with("19") || tok.starts_with("20"));
    let clock = tok.contains(':') && tok.bytes().any(|b| b.is_ascii_digit());
    let date = (tok.contains('-') || tok.contains('/'))
        && tok.bytes().filter(|b| b.is_ascii_digit()).count() >= 3;
    if year || clock || date {
        return true;
    }
    let tl = tok.to_ascii_lowercase();
    (tl.ends_with("am") || tl.ends_with("pm"))
        && tl.len() >= 3
        && tl[..tl.len() - 2].bytes().all(|b| b.is_ascii_digit())
}

/// One phrase to look for. `head` and `mask` hold its first eight bytes.
#[derive(Clone, Copy)]
struct Cue {
    phrase: &'static str,
    head: u64,
    mask: u64,
    group: u8,
}

const CUE_BUCKETS: usize = 1024;

/// The phrases by a hash of their first word, so a word of the text is
/// compared only with the few phrases it might begin.
struct CueTable<const N: usize> {
    /// Bucket `b` holds `cues[starts[b]..starts[b + 1]]`.
    starts: [u16; CUE_BUCKETS + 1],
    cues: [Cue; N],
}

/// The bucket of phrases whose first word has this many letters, given eight
/// bytes from its start. So many phrases begin with "i" and "a" that a
/// one-letter word counts together with the two characters after it.
#[inline(always)]
const fn cue_bucket(head: u64, letters: usize) -> usize {
    let word = head & low_bytes(if letters == 1 { 3 } else { letters });
    (word.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - CUE_BUCKETS.ilog2())) as usize
}

impl<const N: usize> CueTable<N> {
    /// `sizes` gives how many of the phrases, in order, belong to each group.
    const fn new(phrases: &[&'static str], sizes: &[usize]) -> Self {
        let blank = Cue {
            phrase: "",
            head: 0,
            mask: 0,
            group: 0,
        };
        let (mut listed, mut buckets) = ([blank; N], [0; N]);
        let mut starts = [0u16; CUE_BUCKETS + 1];
        let (mut i, mut group, mut before) = (0, 0, 0);
        while i < N {
            while i == before + sizes[group] {
                before += sizes[group];
                group += 1;
            }
            let bytes = phrases[i].as_bytes();
            let (mut head, mut letters, mut k) = (0u64, 0, 0);
            while k < bytes.len() {
                assert!(bytes[k] & 0x20 != 0 && bytes[k] < 0x80);
                if letters == k && bytes[k].is_ascii_lowercase() {
                    letters += 1;
                }
                if k < 8 {
                    head |= (bytes[k] as u64) << (8 * k);
                }
                k += 1;
            }
            assert!(letters > 1 || letters == 1 && bytes.len() >= 3);
            buckets[i] = cue_bucket(head, letters);
            starts[buckets[i] + 1] += 1;
            listed[i] = Cue {
                phrase: phrases[i],
                head,
                mask: low_bytes(bytes.len()),
                group: group as u8,
            };
            i += 1;
        }
        let mut b = 0;
        while b < CUE_BUCKETS {
            starts[b + 1] += starts[b];
            b += 1;
        }
        let (mut cues, mut next, mut i) = ([blank; N], starts, 0);
        while i < N {
            cues[next[buckets[i]] as usize] = listed[i];
            next[buckets[i]] += 1;
            i += 1;
        }
        Self { starts, cues }
    }
}

// Each entry of the lists below counts once, even when two groups share a
// phrase or different phrases overlap.
macro_rules! profile_cues {
    ($($field:ident: [$($phrase:literal),+ $(,)?]),+ $(,)?) => {
        #[derive(Debug, PartialEq, Eq)]
        struct ProfileCues {
            $($field: usize,)+
        }

        impl ProfileCues {
            const PATTERNS: &'static [&'static str] = &[$($($phrase,)+)+];
            const GROUPS: &'static [usize] = &[$([$($phrase),+].len(),)+];

            fn from_groups(groups: [u8; Self::GROUPS.len()]) -> Self {
                let [$($field),+] = groups;
                Self {
                    $($field: usize::from($field),)+
                }
            }

            #[cfg(test)]
            fn reference(text: &str) -> Self {
                Self {
                    $($field: [$($phrase),+].iter().filter(|p| has_phrase(text, p)).count(),)+
                }
            }
        }
    };
}

static CUES: CueTable<{ ProfileCues::PATTERNS.len() }> =
    CueTable::new(ProfileCues::PATTERNS, ProfileCues::GROUPS);

/// The phrases found so far in a text, which must be lowercase where it goes
/// beyond ASCII.
struct FoundCues {
    groups: [u8; ProfileCues::GROUPS.len()],
    phrases: [u64; ProfileCues::PATTERNS.len().div_ceil(64)],
}

impl Default for FoundCues {
    fn default() -> Self {
        Self {
            groups: [0; ProfileCues::GROUPS.len()],
            phrases: [0; ProfileCues::PATTERNS.len().div_ceil(64)],
        }
    }
}

impl FoundCues {
    /// Look for phrases that begin in the word at `start..end`. Letters,
    /// digits and underscores may touch neither end of a phrase.
    #[inline(always)]
    fn look(&mut self, text: &str, start: usize, end: usize, seen: u8) {
        if seen & !(LOWER | UPPER) == 0 {
            let head = eight(text.as_bytes(), start) | LOWERCASE;
            self.look_at(text, start, head, end - start);
        } else {
            self.look_inside(text, start, end);
        }
    }

    fn look_inside(&mut self, text: &str, start: usize, end: usize) {
        let bytes = text.as_bytes();
        let (mut at, mut free) = (start, true);
        while at < end {
            // No word runs past its end, where a space or nothing follows.
            let head = eight(bytes, at) | LOWERCASE;
            let letters = not_lowercase(head).trailing_zeros() as usize / 8;
            if letters > 0 {
                if free {
                    self.look_at(text, at, head, letters);
                }
                (at, free) = (at + letters, false);
            } else if bytes[at] >= 0x80 {
                let c = text[at..].chars().next().unwrap_or(' ');
                (at, free) = (at + c.len_utf8(), !c.is_alphanumeric());
            } else {
                free = !bytes[at].is_ascii_digit() && bytes[at] != b'_';
                at += 1;
            }
        }
    }

    /// Look for the phrases that begin with the `letters` letters at `at`,
    /// where `head` holds eight bytes in lowercase.
    #[inline(always)]
    fn look_at(&mut self, text: &str, at: usize, head: u64, letters: usize) {
        let bucket = cue_bucket(head, letters);
        let (from, to) = (CUES.starts[bucket], CUES.starts[bucket + 1]);
        if from != to {
            self.compare(text, at, head, from, to);
        }
    }

    #[inline(never)]
    fn compare(&mut self, text: &str, at: usize, head: u64, from: u16, to: u16) {
        for i in usize::from(from)..usize::from(to) {
            let cue = &CUES.cues[i];
            if head & cue.mask != cue.head {
                continue;
            }
            let after = at + cue.phrase.len();
            let same = (text.as_bytes().get(at..after))
                .is_some_and(|b| b.eq_ignore_ascii_case(cue.phrase.as_bytes()));
            let new = self.phrases[i / 64] & (1 << (i % 64)) == 0;
            if same && new && !starts_with_word_character(&text[after..]) {
                self.phrases[i / 64] |= 1 << (i % 64);
                self.groups[usize::from(cue.group)] += 1;
            }
        }
    }

    fn counts(self) -> ProfileCues {
        ProfileCues::from_groups(self.groups)
    }
}

fn starts_with_word_character(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

profile_cues! {
    decision: [
        "decided", "chose", "going with", "locked in", "picked", "switched to", "opted for",
        "signed up", "committed to", "moved to", "quit", "enrolled", "adopted",
    ],
    discovery: [
        "found that", "found out", "noticed", "realized", "discovered", "learned that",
        "turns out", "figured out",
    ],
    advice: [
        "should", "recommend", "suggest", "advise", "worth trying", "make sure", "try to",
        "good idea",
    ],
    reflection: [
        "thinking about", "considering", "reflecting", "wondering", "hope to", "wish",
        "dream of", "grateful", "proud",
    ],
    task: [
        "build", "implement", "fix", "deploy", "ship", "schedule", "plan to", "planning to",
        "working on", "preparing for", "keen on", "aiming to", "my goal", "hoping to",
        "focused on",
    ],
    decision_veto: [
        "not to proceed", "not approved", "not going with", "decided against", "abandoned",
        "stopped using", "quit", "rejected", "gave up",
    ],
    decision_pos: [
        "yes", "proceed", "approved", "going with", "chose", "picked", "switched to",
        "signed up", "adopted", "enrolled", "committed",
    ],
    decision_neg: [
        "no", "not", "cancel", "canceled", "cancelled", "rejected", "against", "avoid",
        "never", "stopped",
    ],
    causal: [
        "because", "therefore", "so that", "as a result", "leads to", "led to", "caused by",
        "due to", "since", "consequently", "this means", "in order to", "which means",
        "resulting in", "hence", "thus", "that's why", "for this reason", "helps me",
        "helped me", "reason", "if", "unless", "otherwise", "provided that", "after that",
        "finally",
    ],
    change: [
        "used to", "no longer", "anymore", "switched", "changed my mind", "changed to",
        "moved to", "moved from", "instead of", "now i", "stopped", "just got", "just started",
        "recently started", "ended up", "updated", "replaced", "actually", "finally",
        "gave up", "quit",
    ],
    rules: [
        "always include", "always use", "always provide", "always keep", "always add",
        "never include", "never use", "when i ask", "remember to", "make sure to",
        "please ensure", "skip the basics", "going forward", "from now on",
    ],
    prefs: [
        "i prefer", "prefer a", "prefer to", "my favorite", "my favourite", "my go-to",
        "allergic to", "i avoid", "i don't eat", "i don't like", "i'm vegan", "i'm vegetarian",
        "i love using", "i really enjoy", "i'm looking to upgrade", "i'm considering",
        "i've been experimenting", "feels right for me", "works best for me",
        "i think i'll go with",
    ],
    emotion_pos: [
        "excited", "happy", "love", "loved", "enjoy", "enjoyed", "proud", "grateful",
        "thrilled", "passionate", "inspired", "humbled", "awestruck", "comforting", "relieved",
        "hopeful", "rewarding", "fulfilling", "delighted", "joy", "achieved", "solved",
    ],
    emotion_neg: [
        "broken", "fail", "failed", "blocked", "frustrated", "hate", "hated", "dislike",
        "terrible", "awful", "stuck", "problem", "error", "crash", "worried", "nervous",
        "stressed", "disappointed", "sad", "angry", "exhausted", "overwhelmed", "anxious",
        "heartbreaking", "grieving",
    ],
    temporal: [
        "yesterday", "today", "tomorrow", "last week", "this week", "next week", "last month",
        "this month", "next month", "last year", "this year", "next year", "last summer",
        "last winter", "last spring", "last fall", "ago", "recently", "morning", "afternoon",
        "evening", "tonight", "midnight", "deadline", "scheduled", "monday", "tuesday",
        "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february",
        "march", "april", "may", "june", "july", "august", "september", "october", "november",
        "december", "for hours", "for days", "for weeks", "for months", "for years", "a year",
        "a month", "a week", "a day", "every week", "every day", "every month", "every year",
        "weekend", "first time", "last time",
    ],
    quantity_units: [
        "hours", "hour", "minutes", "minute", "times", "twice", "once", "dollars", "bucks",
        "percent", "miles", "years old", "am", "pm", "per week", "per day", "a day", "a week",
        "multipack", "scale",
    ],
    quantity_actions: [
        "i recently", "i just finished", "i just started", "i attended", "i volunteered",
        "i bought", "i own", "i use", "i tried", "took me", "spent", "got to bed", "went to",
    ],
    first_person: [
        "i'm", "i am", "i have", "i've", "i was", "i had", "i work", "i live", "i moved",
        "i started", "i decided", "i bought", "i went", "i prefer", "i like", "i love",
        "i need", "i want", "i graduated", "i scored", "i completed", "my ",
    ],
    phatic: [
        "thanks", "thank you", "sounds good", "sounds great", "oh nice", "that's awesome",
        "got it", "sure", "haha", "lol", "okay", "ok", "yep", "yeah", "cool", "nice",
    ],
}

fn classify_action(cues: &ProfileCues) -> ActionType {
    if cues.decision > 0 {
        return ActionType::Decision;
    }
    if cues.discovery > 0 {
        return ActionType::Discovery;
    }
    if cues.advice > 0 {
        return ActionType::Advice;
    }
    if cues.reflection > 0 {
        return ActionType::Reflection;
    }
    if cues.task > 0 {
        return ActionType::Task;
    }
    ActionType::Observation
}

fn score_entity_density(counts: &Counts) -> f32 {
    if counts.spelled == 0 {
        return 0.0;
    }
    let raw = counts.entities as f32 / (counts.spelled as f32).sqrt();
    (raw / (raw + 0.75)).min(1.0)
}

fn score_decision_polarity(cues: &ProfileCues, at: ActionType, sentences: f32) -> f32 {
    if cues.decision_veto > 0 {
        return -1.0;
    }
    let pos = cues.decision_pos;
    let neg = cues.decision_neg;
    if at != ActionType::Decision && pos == 0 && neg == 0 {
        return 0.0;
    }
    if pos == 0 && neg == 0 {
        return 0.0;
    }
    let total = (pos + neg) as f32;
    let polarity = (pos as f32 - neg as f32) / total;
    let density = total / sentences;
    let scale = (density / (density + 0.35)).min(1.0);
    (polarity * scale).clamp(-1.0, 1.0)
}

fn score_causal_depth(cues: &ProfileCues, sentences: f32) -> f32 {
    let total = cues.causal as f32;
    if total == 0.0 {
        return 0.0;
    }
    let density = total / sentences;
    (density / (density + 0.5)).min(1.0)
}

fn score_change_signal(cues: &ProfileCues, sentences: f32) -> f32 {
    let total = cues.change as f32;
    if total == 0.0 {
        return 0.0;
    }
    let density = total / sentences;
    (density / (density + 0.45)).min(1.0)
}

fn score_preference_signal(cues: &ProfileCues, sentences: f32) -> f32 {
    let r = cues.rules as f32;
    let p = cues.prefs as f32;
    let weighted = 2.0 * r + p;
    if weighted <= 0.0 {
        return 0.0;
    }
    let density = weighted / sentences;
    (density / (density + 0.45)).min(1.0)
}

fn score_emotional_valence(cues: &ProfileCues, sentences: f32) -> f32 {
    let pos = cues.emotion_pos;
    let neg = cues.emotion_neg;
    if pos == 0 && neg == 0 {
        return 0.0;
    }
    let total = (pos + neg) as f32;
    let polarity = (pos as f32 - neg as f32) / total;
    let density = total / sentences;
    let intensity = (density / (density + 0.65)).min(1.0);
    (polarity * intensity).clamp(-1.0, 1.0)
}

fn score_temporal_specificity(counts: &Counts, cues: &ProfileCues, sentences: f32) -> f32 {
    let total = cues.temporal + counts.durations + counts.dates;
    if total == 0 {
        return 0.0;
    }
    let density = total as f32 / sentences;
    (density / (density + 0.5)).min(1.0)
}

fn score_quantity_signal(counts: &Counts, cues: &ProfileCues, sentences: f32) -> f32 {
    let mut weight = 0.0_f32;
    if counts.numbers > 0 {
        weight += (counts.numbers.min(4) as f32) * 0.9;
    }
    let unit_hits = cues.quantity_units;
    weight += (unit_hits.min(4) as f32) * 0.7;
    let action_hits = cues.quantity_actions;
    weight += (action_hits.min(3) as f32) * 0.8;
    if weight <= 0.0 {
        return 0.0;
    }
    let density = weight / sentences;
    (density / (density + 0.9)).min(1.0)
}

fn score_assertiveness(body: &str, counts: &Counts, cues: &ProfileCues) -> (f32, bool) {
    let words = counts.words;
    if counts.asks && counts.statements == 0 {
        // A long user prompt or a sentence carrying first-person self-disclosure
        // ("I'm working on X, can you help?", "My deadline is April 5, how should I...")
        // is a fact-bearing hybrid turn, NOT a bare non-factual question.
        let has_first_person_fact = cues.first_person > 0;
        if words <= 15 && !has_first_person_fact {
            return (0.15, true);
        }
        return (0.78, false);
    }
    let phatic = words <= 5 && cues.phatic > 0;
    if phatic {
        return (0.15, false);
    }
    if words <= 2 {
        // Short non-question, non-phatic reply (e.g. "Paris!", "Max!", "CS:GO")
        // can be a concise entity answer — keep moderate assertiveness.
        let has_entity = body.chars().any(|c| c.is_ascii_digit() || c.is_uppercase());
        return (if has_entity { 0.70 } else { 0.35 }, false);
    }
    let base = if words == 3 { 0.72 } else { 1.0 };
    if body.ends_with('?') {
        if counts.statements <= 1 {
            (base * 0.42, false)
        } else {
            (base * 0.75, false)
        }
    } else {
        (base, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every count worked out on its own, straight from its definition.
    fn reference(body: &str) -> Counts {
        let mut counts = Counts {
            words: body.split_whitespace().count(),
            sentences: body
                .split(['.', '!', '?'])
                .filter(|s| !s.trim().is_empty())
                .count(),
            statements: body
                .split(['.', '!'])
                .filter(|s| {
                    let s = s.trim();
                    !s.is_empty() && !s.ends_with('?') && s.split_whitespace().count() >= 4
                })
                .count(),
            asks: body.contains('?'),
            numbers: body
                .split_whitespace()
                .filter(|w| w.bytes().any(|b| b.is_ascii_digit()))
                .count(),
            dates: body.split_whitespace().filter(|w| is_date(w)).count(),
            ..Counts::default()
        };
        let mut starts_sentence = true;
        for raw in body.split_whitespace() {
            let trimmed = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'');
            counts.spelled += usize::from(!trimmed.is_empty());
            counts.entities += usize::from(is_entity(trimmed, starts_sentence));
            starts_sentence = raw.ends_with(['.', '!', '?']);
        }
        let units = "year years month months week weeks day days hour hours \
                     minute minutes decade decades";
        let lower = body.to_lowercase();
        let mut previous = None;
        for w in lower.split_whitespace().map(trim_duration) {
            if !w.is_empty() {
                let unit = units.split_whitespace().any(|u| u == w);
                counts.durations += usize::from(unit && previous.is_some_and(is_quantity));
                previous = Some(w);
            }
        }
        counts
    }

    fn check(text: &str) {
        let body = text.trim();
        let (counts, cues) = read_words(body);
        assert_eq!(counts, reference(body), "{body:?}");
        let lower = body.to_lowercase();
        assert_eq!(cues, ProfileCues::reference(&lower), "{body:?}");
    }

    #[test]
    fn profile_scan_matches_individual_boundary_searches() {
        check("");
        check("ok okay ok! i'm going with this because i prefer a day a day.");
        check("éyes _yes yes9 東京yes yes東京 i decided? i decided! my  ");
        check("I'M HAPPY i\u{7}m happy \u{212a}een on it. wee\u{212a}s: 3 wee\u{212a}s, my (old) boat");
        check(&ProfileCues::PATTERNS.join(" | "));
        for phrase in ProfileCues::PATTERNS {
            check(&format!("é{phrase} {phrase}_ 2{phrase} {phrase}漢"));
            check(&format!("_{phrase} ({phrase}) {phrase}"));
            check(&phrase.to_uppercase());
        }
    }

    /// `str::match_indices` skips a match that overlaps the one before. That
    /// never hides a phrase as long as none can begin again, as a whole word,
    /// inside itself.
    #[test]
    fn no_cue_overlaps_itself_at_a_word_boundary() {
        for phrase in ProfileCues::PATTERNS {
            for (i, _) in phrase.match_indices([' ', '\'', '-']) {
                assert!(!phrase.starts_with(&phrase[i + 1..]) || i + 1 == phrase.len());
            }
        }
    }

    #[test]
    fn one_pass_counts_what_separate_passes_count() {
        // A small, seeded generator, so every failure can be replayed.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let words = "the harbor A Ana Reis NASA GPT-4 I I'm I'd U.S. A-B CS:GO v2.3 iPhone \
            3 12 2.5 1,000 007 three Dozen few half couple several one ½ ² Ⅷ 1999 2024 1987 20x4 \
            1900s 12:30 3pm 11AM am pm 05/08 2023-05-08 5/8/23 1-2 3/4 $5 50% year YEARS month \
            Months week days Day hour hours minute Minutes decade decades days' day-to-day days/week \
            é É café Σ ΟΔΟΣ ǅ İstanbul K weeK ſ 漢字 don’t “yes” … — 👍 e\u{301} \u{301} ﬁx _yes_ my_";
        let words: Vec<&str> = words.split_whitespace().collect();
        let marks: Vec<char> = "-'/:$%.,!?;()[]\"_*’”".chars().collect();
        let gaps = [
            "  ", "\t", "\n", "\u{b}", "\u{c}", "\u{1c}", "\u{1f}", "\0", "\u{85}", "\u{a0}",
            "\u{2003}", "\u{200b}", "",
        ];
        for _ in 0..4_000 {
            let mut text = String::new();
            for _ in 0..below(24) {
                if below(5) == 0 {
                    text.push(marks[below(marks.len())]);
                }
                let word = match below(3) {
                    0 => ProfileCues::PATTERNS[below(ProfileCues::PATTERNS.len())],
                    _ => words[below(words.len())],
                };
                match below(12) {
                    0 => text += &word.to_uppercase(),
                    _ => text += word,
                }
                for _ in 0..below(5).saturating_sub(2) {
                    text.push(marks[below(marks.len())]);
                }
                text += if below(6) == 0 {
                    gaps[below(gaps.len())]
                } else {
                    " "
                };
            }
            check(&text);
        }
    }

    #[test]
    fn pure_question_sets_is_question_and_damps_assertiveness() {
        let q = CognitiveProfile::from_text("Gina: When are you opening the studio?");
        assert!(q.is_question);
        assert!(q.assertiveness <= 0.20);

        let a = CognitiveProfile::from_text(
            "Jon: The official opening night is tomorrow and we're ready!",
        );
        assert!(!a.is_question);
        assert!(a.assertiveness >= 0.9);
        assert!(a.temporal_specificity > 0.4);
    }

    #[test]
    fn change_query_targets_state_transition_answer() {
        let target = QuerySpectralTarget::from_query("What database are we currently using now?");
        assert!(target.active && target.change > 0.5);
        let updated = CognitiveProfile::from_text(
            "Ana: We switched from Postgres and now I run everything on SQLite instead of Citus.",
        );
        let stale = CognitiveProfile::from_text("Ben: Postgres has good documentation.");
        assert!(target.resonance_score(&updated) > target.resonance_score(&stale) + 0.35);
    }

    #[test]
    fn enumeration_query_sets_wants_enumeration() {
        let e = QuerySpectralTarget::from_query("Where has Melanie camped?");
        assert!(e.wants_enumeration);
        let e2 = QuerySpectralTarget::from_query("What activities does Melanie partake in?");
        assert!(e2.wants_enumeration);
        let s = QuerySpectralTarget::from_query("When did Melanie sign up for a pottery class?");
        assert!(!s.wants_enumeration);
    }

    #[test]
    fn fact_bearing_user_prompt_ending_in_question_mark_is_not_damped() {
        let prompt = CognitiveProfile::from_text(
            "User: I'm working on a project with a deadline of April 5, 2024, can you help me create a schedule?",
        );
        assert!(!prompt.is_question);
        assert!(prompt.assertiveness >= 0.70);
        assert!(prompt.temporal_specificity > 0.0);
    }

    #[test]
    fn standing_instruction_and_preference_resonate_with_suggestion_queries() {
        let target = QuerySpectralTarget::from_query(
            "Can you suggest some good audiobooks for me to listen to?",
        );
        assert!(target.active && target.want_preference >= 0.8);
        let rule = CognitiveProfile::from_text(
            "User: Always include audiobook narrator details when I ask about audiobook recommendations.",
        );
        let chatter = CognitiveProfile::from_text(
            "User: I started listening to a podcast last Tuesday on my commute.",
        );
        assert!(rule.preference_signal >= 0.75);
        assert!(target.resonance_score(&rule) > target.resonance_score(&chatter) + 0.25);
    }

    #[test]
    fn quantity_query_resonates_with_numeric_and_activity_turns() {
        let target =
            QuerySpectralTarget::from_query("How many hours have I spent playing games in total?");
        assert!(target.active && target.want_quantity >= 0.8);
        let numeric = CognitiveProfile::from_text(
            "User: I just finished Hyper Light Drifter and it took me 5 hours.",
        );
        let vague = CognitiveProfile::from_text("User: Indie games have cool soundtracks.");
        assert!(numeric.quantity_signal > 0.5);
        assert!(target.resonance_score(&numeric) > target.resonance_score(&vague) + 0.25);
    }
}

#[cfg(test)]
mod alignment_tests {
    use super::*;

    #[test]
    fn name_every_positive_alignment_and_query_action() {
        let target = QuerySpectralTarget {
            active: true,
            want_task: 0.2,
            want_decision: 0.5,
            want_reflection: 0.8,
            entity: 1.0,
            ..Default::default()
        };
        let mut profile = CognitiveProfile {
            action_type: ActionType::Task,
            assertiveness: 0.9,
            entity_density: 0.03,
            ..Default::default()
        };
        let explained = target.resonance(&profile);
        assert_eq!(explained.score, target.resonance_score(&profile));
        assert_eq!(explained.matched_dimensions, ["entity_density", "task"]);
        let wanted = target.active_dimensions();
        for label in ["entity_density", "decision", "task", "reflection"] {
            assert!(wanted.contains(&label), "{label}");
        }
        profile.assertiveness = 0.05;
        assert_eq!(target.resonance(&profile).score, 0.0);
        assert!(target.resonance(&profile).matched_dimensions.is_empty());
    }
}
