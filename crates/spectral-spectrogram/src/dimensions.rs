//! Cognitive dimension classifiers. Each function takes memory content
//! and returns a normalized score. Deterministic, no LLM required.

use crate::types::ActionType;

/// Capitalized words and abbreviations per square root of UTF-8 byte length.
pub fn entity_density(content: &str) -> f64 {
    density(entities(content).count(), content.len())
}

fn density(count: usize, bytes: usize) -> f64 {
    (count as f64 / (bytes.max(1) as f64).sqrt()).min(1.0)
}

pub(crate) fn entities(content: &str) -> impl Iterator<Item = &str> {
    content.split_whitespace().filter(|w| {
        let abbrev = w.len() >= 2 && w.bytes().all(|b| b.is_ascii_uppercase() || b == b'-');
        let capitalized =
            w.len() > 1 && !w.ends_with('.') && w.chars().next().is_some_and(char::is_uppercase);
        abbrev || capitalized
    })
}

// A keyword must occupy a whole word, including at phrase boundaries.
// "membership" is not a shipping task and "now" is not a refusal.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(phrase).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(word)
            && !text[i + phrase.len()..].chars().next().is_some_and(word)
    })
}

// Priority is part of the persisted representation. Return the actual
// matched vocabulary so audits never infer the reason by substring.
const ACTIONS: &[(ActionType, &[&str])] = &[
    (
        ActionType::Decision,
        &["decided", "chose", "going with", "locked in", "picked"],
    ),
    (
        ActionType::Discovery,
        &[
            "found that",
            "noticed",
            "realized",
            "discovered",
            "learned that",
        ],
    ),
    (
        ActionType::Advice,
        &["should", "recommend", "suggest", "advise"],
    ),
    (
        ActionType::Reflection,
        &["thinking about", "considering", "reflecting", "wondering"],
    ),
    (
        ActionType::Task,
        &["build", "implement", "fix", "deploy", "ship"],
    ),
];

fn classify(lower: &str) -> (ActionType, &'static [&'static str]) {
    ACTIONS
        .iter()
        .copied()
        .find(|(_, words)| words.iter().any(|w| has_phrase(lower, w)))
        .unwrap_or((ActionType::Observation, &[]))
}

/// Classify the first matching action group using whole phrases.
pub fn action_type(content: &str) -> ActionType {
    classify(&content.to_lowercase()).0
}

#[derive(Default)]
pub(crate) struct Polarity {
    pub veto: Option<&'static str>,
    pub positive: usize,
    pub negative: usize,
}

impl Polarity {
    fn detect(lower: &str, at: ActionType) -> Self {
        if at != ActionType::Decision {
            return Self::default();
        }
        // Explicit negation takes precedence over the affirmative verb.
        let veto = [
            "not to proceed",
            "not approved",
            "not going with",
            "not to approve",
        ]
        .into_iter()
        .find(|word| has_phrase(lower, word));
        let count = |words: &[&str]| words.iter().filter(|w| has_phrase(lower, w)).count();
        let positive = count(&[
            "yes",
            "proceed",
            "approved",
            "going with",
            "chose",
            "picked",
        ]);
        let negative = count(&[
            "no",
            "not",
            "cancel",
            "rejected",
            "against",
            "not going",
            "decided against",
        ]);
        Self {
            veto,
            positive,
            negative,
        }
    }

    pub fn value(&self) -> f64 {
        if self.veto.is_some() {
            -1.0
        } else {
            balance(self.positive, self.negative)
        }
    }
}

fn balance(positive: usize, negative: usize) -> f64 {
    (positive as f64 - negative as f64) / (positive + negative).max(1) as f64
}

/// For decisions, score the balance of affirmative and negative phrases.
pub fn decision_polarity(content: &str, at: ActionType) -> f64 {
    if at != ActionType::Decision {
        return 0.0;
    }
    Polarity::detect(&content.to_lowercase(), at).value()
}

// Stored profiles historically count distinct causal and temporal
// markers, but all non-overlapping occurrences of each sentiment word.
// Scan these vocabularies together without changing those conventions.
#[derive(Default)]
struct Markers {
    cause: usize,
    time: usize,
    positive: usize,
    negative: usize,
}

impl Markers {
    fn scan(lower: &str) -> Self {
        const CAUSE: &[&str] = &[
            "because",
            "therefore",
            "so that",
            "as a result",
            "leads to",
            "caused by",
            "due to",
            "since",
            "consequently",
            "this means",
            "in order to",
            "which means",
            "resulting in",
            "hence",
            "thus",
            "that's why",
            "for this reason",
            "if ",
            "when ",
            "given ",
            "assuming ",
            "unless ",
            "provided that",
            "in case",
            "otherwise",
            "first,",
            "then ",
            "next,",
            "finally,",
            "step ",
            "after that",
            "following",
            "subsequently",
        ];
        const TIME: &[&str] = &[
            "yesterday",
            "today",
            "tomorrow",
            "last week",
            "this week",
            "next week",
            "last month",
            "this month",
            "next month",
            "last year",
            "this year",
            "next year",
            "recently",
            "soon",
            "later",
            "earlier",
            "ago",
            "in 2 ",
            "in 3 ",
            "in a few",
            "morning",
            "afternoon",
            "evening",
            "tonight",
            "midnight",
            "deadline",
            "by the end of",
            "before the",
            "after the",
            "at noon",
            "scheduled",
            "meeting",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
            "january",
            "february",
            "march",
            "april",
            "may ",
            "june",
            "july",
            "august",
            "september",
            "october",
            "november",
            "december",
            "for hours",
            "for days",
            "for weeks",
            "for months",
            "since last",
            "since the",
            "over the past",
            "during the",
            "throughout",
            "in the past",
        ];
        const POSITIVE: &[&str] = &[
            "great",
            "excited",
            "working",
            "success",
            "happy",
            "love",
            "perfect",
            "wonderful",
            "progress",
            "solved",
            "achieved",
        ];
        const NEGATIVE: &[&str] = &[
            "broken",
            "fail",
            "blocked",
            "frustrated",
            "hate",
            "terrible",
            "awful",
            "stuck",
            "problem",
            "error",
            "crash",
        ];
        const TIME_START: usize = CAUSE.len();
        const POS_START: usize = TIME_START + TIME.len();
        const NEG_START: usize = POS_START + POSITIVE.len();
        static MATCHER: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
        let matcher = MATCHER.get_or_init(|| {
            aho_corasick::AhoCorasick::new([CAUSE, TIME, POSITIVE, NEGATIVE].into_iter().flatten())
                .expect("static dimension markers")
        });
        let mut ends = [0usize; NEG_START + NEGATIVE.len()];
        let mut counts = Self::default();
        for m in matcher.find_overlapping_iter(lower) {
            let i = m.pattern().as_usize();
            if m.start() < ends[i] {
                continue;
            }
            ends[i] = if i < POS_START { usize::MAX } else { m.end() };
            if i < TIME_START {
                counts.cause += 1;
            } else if i < POS_START {
                counts.time += 1;
            } else if i < NEG_START {
                counts.positive += 1;
            } else {
                counts.negative += 1;
            }
        }
        counts
    }
}

fn sentences(content: &str) -> usize {
    content
        .split(['.', '!', '?'])
        .filter(|s| !s.trim().is_empty())
        .count()
        .max(1)
}

fn per_sentence(total: usize, sentences: usize) -> f64 {
    let frequency = total as f64 / sentences as f64;
    frequency / (frequency + 0.5)
}

/// Distinct causal, conditional and sequential markers normalized by sentence count.
pub fn causal_depth(content: &str) -> f64 {
    per_sentence(
        Markers::scan(&content.to_lowercase()).cause,
        sentences(content),
    )
}

/// Positive minus negative sentiment markers, normalized.
pub fn emotional_valence(content: &str) -> f64 {
    let m = Markers::scan(&content.to_lowercase());
    balance(m.positive, m.negative)
}

/// Detect explicit time anchors including dates and times of day.
pub fn temporal_specificity(content: &str) -> f64 {
    let time = Markers::scan(&content.to_lowercase()).time;
    per_sentence(time + numeric_dates(content), sentences(content))
}

fn numeric_dates(content: &str) -> usize {
    if content.is_ascii() && !content.bytes().any(|b| b.is_ascii_digit()) {
        return 0;
    }
    // Date-like patterns: "2026-04-28", "04/28", "April 13", "May 5 2026"
    // Static patterns: compiled once, not once per memory. This runs on every
    // memory at ingest when spectrograms are enabled.
    static DATE_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let date_regex_count = DATE_RE
        .get_or_init(|| {
            regex::Regex::new(
                r"\d{4}-\d{2}-\d{2}|\d{1,2}/\d{1,2}(?:/\d{2,4})?|\d{1,2}(?:st|nd|rd|th)?\s+\d{4}",
            )
            .unwrap()
        })
        .find_iter(content)
        .count();

    // Clock time patterns: "3pm", "at 14:30", "10:00 AM"
    static CLOCK_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let clock_count = CLOCK_RE
        .get_or_init(|| regex::Regex::new(r"\d{1,2}:\d{2}|\d{1,2}\s*(?:am|pm|AM|PM)").unwrap())
        .find_iter(content)
        .count();

    date_regex_count + clock_count
}

#[derive(Default)]
pub(crate) struct Novelty {
    pub new: usize,
    pub eligible: usize,
}

impl Novelty {
    fn count(content: &str, corpus: &str) -> Self {
        let mut tally = Self::default();
        let mut existing = None;
        for word in content.split_whitespace().filter(|w| w.len() > 3) {
            tally.eligible += 1;
            if corpus.is_empty()
                || !existing
                    .get_or_insert_with(|| corpus.to_lowercase())
                    .contains(&word.to_lowercase())
            {
                tally.new += 1;
            }
        }
        tally
    }

    pub fn value(&self) -> f64 {
        if self.eligible == 0 {
            0.5
        } else {
            self.new as f64 / self.eligible as f64
        }
    }
}

/// Share of whitespace terms longer than three bytes absent as lowercase
/// substrings from this wing's corpus. No eligible terms gives 0.5.
pub fn novelty(content: &str, existing_corpus: &str) -> f64 {
    Novelty::count(content, existing_corpus).value()
}

pub(crate) struct Measurements {
    pub action: ActionType,
    pub keywords: Vec<&'static str>,
    pub entity_count: usize,
    pub entity_density: f64,
    pub polarity: Polarity,
    pub sentences: usize,
    pub causal: usize,
    pub positive: usize,
    pub negative: usize,
    pub temporal: usize,
    pub novelty: Novelty,
}

impl Measurements {
    pub fn measure(content: &str, corpus: &str, explain: bool) -> Self {
        let lower = content.to_lowercase();
        let (action, group) = classify(&lower);
        let keywords = if explain {
            group
                .iter()
                .copied()
                .filter(|w| has_phrase(&lower, w))
                .collect()
        } else {
            Vec::new()
        };
        let m = Markers::scan(&lower);
        let entity_count = entities(content).count();
        Self {
            action,
            keywords,
            entity_count,
            entity_density: density(entity_count, content.len()),
            polarity: Polarity::detect(&lower, action),
            sentences: sentences(content),
            causal: m.cause,
            positive: m.positive,
            negative: m.negative,
            temporal: m.time + numeric_dates(content),
            novelty: Novelty::count(content, corpus),
        }
    }

    pub fn causal_depth(&self) -> f64 {
        per_sentence(self.causal, self.sentences)
    }
    pub fn emotional_valence(&self) -> f64 {
        balance(self.positive, self.negative)
    }
    pub fn temporal_specificity(&self) -> f64 {
        per_sentence(self.temporal, self.sentences)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_type_decision() {
        assert_eq!(
            action_type("Decided to use Clerk for auth"),
            ActionType::Decision
        );
        assert_eq!(
            action_type("We chose PostgreSQL over MySQL"),
            ActionType::Decision
        );
    }

    #[test]
    fn action_type_discovery() {
        assert_eq!(
            action_type("Found that the cache was stale"),
            ActionType::Discovery
        );
        assert_eq!(
            action_type("Realized the API was deprecated"),
            ActionType::Discovery
        );
    }

    #[test]
    fn action_type_task() {
        assert_eq!(
            action_type("Need to build the auth module"),
            ActionType::Task
        );
    }

    #[test]
    fn action_type_observation_default() {
        assert_eq!(action_type("The sky is blue"), ActionType::Observation);
    }

    #[test]
    fn positive_valence() {
        let v = emotional_valence("Great progress on the project, we achieved our goal");
        assert!(v > 0.0, "expected positive valence, got {v}");
    }

    #[test]
    fn negative_valence() {
        let v = emotional_valence("The build is broken and we are stuck on this terrible problem");
        assert!(v < 0.0, "expected negative valence, got {v}");
    }

    #[test]
    fn entity_density_high_vs_low() {
        let high = entity_density("Alice and Bob worked at NASA on the DARPA project with IBM");
        let low = entity_density("the quick brown fox jumped over the lazy dog");
        assert!(
            high > low,
            "expected high density > low density: {high} vs {low}"
        );
    }

    #[test]
    fn causal_depth_detected() {
        let d = causal_depth("We changed it because the old approach leads to crashes. Therefore we picked the new design.");
        assert!(d > 0.0, "expected causal depth > 0, got {d}");
    }

    #[test]
    fn temporal_specificity_detected() {
        let t = temporal_specificity("Yesterday we deployed the fix. The deadline is 2026-04-30.");
        assert!(t > 0.0, "expected temporal specificity > 0, got {t}");
    }

    #[test]
    fn novelty_all_new() {
        let n = novelty(
            "quantum entanglement topological manifold",
            "the cat sat on the mat",
        );
        assert!(n > 0.5, "all-new terms should have high novelty, got {n}");
    }
}

#[test]
fn action_and_polarity_respect_word_boundaries() {
    assert_eq!(
        action_type("The membership expires"),
        ActionType::Observation
    );
    assert_eq!(action_type("Ship the parcel"), ActionType::Task);
    assert_eq!(
        decision_polarity("We decided now", ActionType::Decision),
        0.0
    );
    assert_eq!(
        decision_polarity("We decided not to proceed", ActionType::Decision),
        -1.0
    );
}
