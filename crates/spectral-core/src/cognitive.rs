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

        let lower = body.to_lowercase();
        let sentences = body
            .split(['.', '!', '?'])
            .filter(|s| !s.trim().is_empty())
            .count()
            .max(1) as f32;

        let cues = ProfileCues::scan(&lower);
        let action_type = classify_action(&cues);
        let entity_density = score_entity_density(body);
        let decision_polarity = score_decision_polarity(&cues, action_type, sentences);
        let causal_depth = score_causal_depth(&cues, sentences);
        let emotional_valence = score_emotional_valence(&cues, sentences);
        let temporal_specificity = score_temporal_specificity(body, &lower, &cues, sentences);
        let change_signal = score_change_signal(&cues, sentences);
        let preference_signal = score_preference_signal(&cues, sentences);
        let quantity_signal = score_quantity_signal(body, &cues, sentences);
        let (assertiveness, is_question) = score_assertiveness(body, &cues);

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
    let Some((prefix, rest)) = text.split_once(": ") else {
        return text;
    };
    let is_role = matches!(
        prefix.to_ascii_lowercase().as_str(),
        "user" | "human" | "assistant" | "ai" | "system"
    );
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

// Scan the lowercase body once for every profile dimension. Each entry in
// the original lists counts once, even when two groups share a phrase or
// different phrases overlap. Nothing about the input survives the call.
macro_rules! profile_cues {
    ($($field:ident: [$($phrase:literal),+ $(,)?]),+ $(,)?) => {
        #[derive(Debug, PartialEq, Eq)]
        struct ProfileCues {
            $($field: usize,)+
        }

        impl ProfileCues {
            const PATTERNS: &'static [&'static str] = &[$($($phrase,)+)+];

            fn scan(text: &str) -> Self {
                static MATCHER: std::sync::OnceLock<aho_corasick::AhoCorasick> =
                    std::sync::OnceLock::new();
                let matcher = MATCHER.get_or_init(|| {
                    aho_corasick::AhoCorasick::new(Self::PATTERNS)
                        .expect("valid static profile cues")
                });
                let mut ends = [0usize; Self::PATTERNS.len()];
                for m in matcher.find_overlapping_iter(text) {
                    let end = &mut ends[m.pattern().as_usize()];
                    // Match str::match_indices for each individual phrase,
                    // including a rejected match overlapping the next one.
                    if m.start() < *end {
                        continue;
                    }
                    let word = |c: char| c.is_alphanumeric() || c == '_';
                    *end = if !text[..m.start()].chars().next_back().is_some_and(word)
                        && !text[m.end()..].chars().next().is_some_and(word)
                    {
                        usize::MAX
                    } else {
                        m.end()
                    };
                }
                let mut flags = ends.iter();
                Self {
                    $($field: flags.by_ref().take([$($phrase),+].len())
                        .filter(|&&end| end == usize::MAX).count(),)+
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

fn score_entity_density(body: &str) -> f32 {
    let mut entities = 0usize;
    let mut total_words = 0usize;
    let mut sentence_start = true;

    for raw in body.split_whitespace() {
        let trimmed = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'');
        if !trimmed.is_empty() {
            total_words += 1;
            let is_pronoun_i = trimmed == "I" || trimmed.starts_with("I'");
            let is_abbrev = trimmed.len() >= 2
                && trimmed.chars().all(|c| c.is_ascii_uppercase() || c == '-')
                && trimmed.chars().any(|c| c.is_ascii_uppercase());
            let is_proper = !sentence_start
                && !is_pronoun_i
                && trimmed.len() >= 2
                && trimmed.chars().next().is_some_and(char::is_uppercase);
            let has_digit = trimmed.chars().any(|c| c.is_ascii_digit());
            if is_abbrev || is_proper || has_digit {
                entities += 1;
            }
        }
        sentence_start = raw.ends_with(['.', '!', '?']);
    }

    if total_words == 0 {
        return 0.0;
    }
    let raw = entities as f32 / (total_words as f32).sqrt();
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

fn score_temporal_specificity(body: &str, lower: &str, cues: &ProfileCues, sentences: f32) -> f32 {
    let mut total = cues.temporal;
    // Count general duration phrases ("3 years", "two months", "few weeks", "six days").
    let mut prev: Option<&str> = None;
    for raw in lower.split_whitespace() {
        let w = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '/');
        if w.is_empty() {
            continue;
        }
        if let Some(p) = prev {
            let is_unit = matches!(
                w,
                "year"
                    | "years"
                    | "month"
                    | "months"
                    | "week"
                    | "weeks"
                    | "day"
                    | "days"
                    | "hour"
                    | "hours"
                    | "minute"
                    | "minutes"
                    | "decade"
                    | "decades"
            );
            if is_unit {
                let is_qty = p.bytes().any(|b| b.is_ascii_digit())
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
                    );
                if is_qty {
                    total += 1;
                }
            }
        }
        prev = Some(w);
    }
    // Fast digit scan for years (19xx/20xx), dates (YYYY-MM-DD, MM/DD), and clocks (HH:MM, 3pm).
    if body.bytes().any(|b| b.is_ascii_digit()) {
        for raw in body.split_whitespace() {
            let tok = raw
                .trim_matches(|c: char| !c.is_alphanumeric() && c != ':' && c != '-' && c != '/');
            if tok.len() == 4
                && tok.bytes().all(|b| b.is_ascii_digit())
                && (tok.starts_with("19") || tok.starts_with("20"))
            {
                total += 1;
            } else if tok.contains(':') && tok.bytes().any(|b| b.is_ascii_digit()) {
                total += 1;
            } else if (tok.contains('-') || tok.contains('/'))
                && tok.bytes().filter(|b| b.is_ascii_digit()).count() >= 3
            {
                total += 1;
            } else {
                let tl = tok.to_ascii_lowercase();
                if (tl.ends_with("am") || tl.ends_with("pm"))
                    && tl.len() >= 3
                    && tl[..tl.len() - 2].bytes().all(|b| b.is_ascii_digit())
                {
                    total += 1;
                }
            }
        }
    }
    if total == 0 {
        return 0.0;
    }
    let density = total as f32 / sentences;
    (density / (density + 0.5)).min(1.0)
}

fn score_quantity_signal(body: &str, cues: &ProfileCues, sentences: f32) -> f32 {
    let mut weight = 0.0_f32;
    let mut numeric_tokens = 0u32;
    for tok in body.split_whitespace() {
        let trimmed = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '$' && c != '%');
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.bytes().any(|b| b.is_ascii_digit()) {
            numeric_tokens += 1;
        }
    }
    if numeric_tokens > 0 {
        weight += (numeric_tokens.min(4) as f32) * 0.9;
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

fn score_assertiveness(body: &str, cues: &ProfileCues) -> (f32, bool) {
    let words = body.split_whitespace().count();
    let trimmed = body.trim_end();
    let q_count = body.bytes().filter(|&b| b == b'?').count();
    let decl_count = body
        .split(['.', '!'])
        .filter(|s| {
            let s = s.trim();
            !s.is_empty() && !s.ends_with('?') && s.split_whitespace().count() >= 4
        })
        .count();
    if q_count > 0 && decl_count == 0 {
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
    if trimmed.ends_with('?') {
        if decl_count <= 1 {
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

    #[test]
    fn profile_scan_matches_individual_boundary_searches() {
        let check = |text: &str| {
            assert_eq!(
                ProfileCues::scan(text),
                ProfileCues::reference(text),
                "{text:?}"
            );
        };
        check("");
        check("ok okay ok! i'm going with this because i prefer a day a day.");
        check("éyes _yes yes9 東京yes yes東京 i decided? i decided! my  ");
        check(&ProfileCues::PATTERNS.join(" | "));
        for phrase in ProfileCues::PATTERNS {
            check(&format!("é{phrase} {phrase}_ 2{phrase} {phrase}漢"));
            check(&format!("_{phrase} ({phrase}) {phrase}"));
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
