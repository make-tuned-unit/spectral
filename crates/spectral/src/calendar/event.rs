//! Link a proposed date to the event in one cited utterance.
use super::{CitedContext, DatedSource};
use crate::{Certainty, ResolvedDate};
use chrono::NaiveDate;
use regex::Regex;
use serde::Serialize;
use spectral_recognition::content_keys;
use std::{collections::BTreeSet, sync::OnceLock};

pub(super) struct EventEvidence {
    pub span: std::ops::Range<usize>,
    pub matched: Vec<(String, String)>,
    pub missing: Vec<String>,
    pub support: Result<(), EventMismatch>,
}

/// Which timing evidence prompted review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DateBasis {
    /// Same candidate as [DatedSource::period_for_answer].
    CopiedPeriod,
    /// The proposed day differs from the observation day.
    OtherPeriod,
    /// An unambiguous day offset conflicts with the proposed day.
    RelativeDay,
}

/// Why the time phrase was withheld.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventMismatch {
    Denied,
    Subject,
    InsufficientEvidence,
}

/// Inspect the matching recognition keys before acting on a suggestion.
/// Lexical overlap alone cannot establish who did what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventDateReview {
    pub basis: DateBasis,
    pub phrase: String,
    pub recorded_on: NaiveDate,
    /// Distinct question keys paired with their source forms.
    pub matched: Vec<(String, String)>,
    pub missing: Vec<String>,
    /// Only a supported candidate exposes an alternative date.
    pub decision: Result<String, EventMismatch>,
}

impl CitedContext {
    /// Review exactly one numbered citation on its own clock. No retrieval
    /// or feedback occurs. Zero and out-of-range citations return None.
    pub fn review_event_date(
        &self,
        question: &str,
        number: usize,
        proposed: NaiveDate,
    ) -> Option<EventDateReview> {
        self.dated_source(number)?
            .review_event_date(question, proposed)
    }
}

impl DatedSource<'_> {
    /// Inspect a precise day in an English “when” answer. Supply the actual
    /// utterance day, never the import time. None means no applicable check.
    /// This is advisory, including when the decision contains a suggestion.
    pub fn review_event_date(self, question: &str, proposed: NaiveDate) -> Option<EventDateReview> {
        let recorded_on = self.date?;
        let hit = self.single_cue(question)?;
        let (basis, phrase, suggestion) = if let Some(p) = self.period_reading(&hit) {
            let basis = if proposed == recorded_on {
                DateBasis::CopiedPeriod
            } else {
                DateBasis::OtherPeriod
            };
            (basis, p.phrase, p.suggestion)
        } else {
            // A weekday "before" needs a reference event. Month and year
            // offsets may clamp at a boundary and do not specify a day.
            if hit.certainty != Certainty::Exact
                || hit.resolved == proposed
                || hit.phrase.ends_with("before")
            {
                return None;
            }
            (
                DateBasis::RelativeDay,
                hit.phrase.split_whitespace().collect::<Vec<_>>().join(" "),
                hit.resolved.format("%-d %B %Y").to_string(),
            )
        };
        let evidence = self.event_evidence(question, &hit)?;
        Some(EventDateReview {
            basis,
            phrase,
            recorded_on,
            matched: evidence.matched,
            missing: evidence.missing,
            decision: evidence.support.map(|()| suggestion),
        })
    }

    pub(super) fn event_evidence(
        self,
        question: &str,
        hit: &ResolvedDate,
    ) -> Option<EventEvidence> {
        let (speaker, sentence, span) = local_event(self.text, hit)?;
        let (subject, keys) = event_keys(question);
        let evidence = content_keys(&sentence);
        let mut matched = Vec::new();
        let mut missing = Vec::new();
        for key in keys {
            if let Some(source) = evidence.iter().find(|s| verb(s) == verb(&key)) {
                matched.push((key, source.clone()));
            } else {
                missing.push(key);
            }
        }
        let support = if disavowed(self.text) {
            Err(EventMismatch::Denied)
        } else if subject.is_some_and(|name| !participant(speaker, &sentence, name)) {
            Err(EventMismatch::Subject)
        } else if matched.is_empty()
            || matched.len() < missing.len()
            || (!missing.is_empty()
                && matched.iter().all(|(key, _)| {
                    matches!(
                        verb(key),
                        "attend" | "join" | "take" | "visit" | "make" | "start" | "buy"
                    )
                }))
        {
            Err(EventMismatch::InsufficientEvidence)
        } else {
            Ok(())
        };
        Some(EventEvidence {
            span,
            matched,
            missing,
            support,
        })
    }
}

fn participant(speaker: &str, sentence: &str, name: &str) -> bool {
    // A speaker may be reporting someone else's activity.
    let speaking = speaker
        .split_whitespace()
        .any(|s| s.eq_ignore_ascii_case(name));
    sentence.split(|c: char| !c.is_alphabetic()).any(|word| {
        word.eq_ignore_ascii_case(name)
            || (speaking
                && matches!(
                    word.to_ascii_lowercase().as_str(),
                    "i" | "my" | "me" | "we" | "our" | "us"
                ))
    })
}

// Keep original case for identifier keys. Only the resolver's offsets
// belong to lowercase text, which can expand characters such as İ.
fn local_event<'a>(
    text: &'a str,
    hit: &ResolvedDate,
) -> Option<(&'a str, String, std::ops::Range<usize>)> {
    let mut offset = 0;
    let start = text.char_indices().find_map(|(i, c)| {
        let here = offset == hit.offset;
        offset += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        here.then_some(i)
    })?;
    // All words in supported time phrases are ASCII. Whitespace is unchanged.
    let after = text.get(start + hit.phrase.len()..)?;
    let before = &text[..start];
    let (speaker, body) = before
        .split_once(':')
        .filter(|(s, _)| {
            s.split_whitespace().count() <= 3
                && s.chars().all(|c| c.is_alphabetic() || " -'’".contains(c))
        })
        .unwrap_or(("", before));
    let boundary = ['.', '!', '?', '？', ';', '\n'];
    let left = body.rsplit(boundary).next()?;
    let right = after.split(boundary).next()?;
    Some((
        speaker,
        format!("{left} {right}"),
        start..start + hit.phrase.len(),
    ))
}

fn event_keys(question: &str) -> (Option<&str>, BTreeSet<String>) {
    let mut words = question.split_whitespace().skip(1).peekable();
    if words.peek().is_some_and(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "did" | "does" | "do" | "is" | "was" | "were" | "has" | "had" | "will"
        )
    }) {
        words.next();
    }
    let subject = words.next_if(|w| {
        w.chars().next().is_some_and(char::is_uppercase)
            && w.chars().all(char::is_alphabetic)
            && !matches!(*w, "I" | "The" | "A" | "An")
    });
    // Companions and temporal qualifiers often recur across unrelated events.
    let core = words
        .take_while(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "with" | "during" | "before" | "after" | "while"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let keys = content_keys(&core)
        .into_iter()
        .filter(|k| k.chars().count() > 1 && !matches!(k.as_str(), "go" | "went" | "get" | "got"))
        .collect();
    (subject, keys)
}

// Regular inflections already share recognition keys. Keep both sides of
// an irregular match visible in the review.
fn verb(key: &str) -> &str {
    match key {
        "met" => "meet",
        "left" => "leave",
        "won" => "win",
        "bought" => "buy",
        "ran" => "run",
        "gave" => "give",
        "sent" => "send",
        "took" => "take",
        "made" => "make",
        "saw" => "see",
        "drew" => "draw",
        "flew" => "fly",
        _ => key,
    }
}

fn disavowed(text: &str) -> bool {
    static DENIAL: OnceLock<Regex> = OnceLock::new();
    DENIAL
        .get_or_init(|| {
            Regex::new(concat!(
                r"(?i)\b(?:(?:i|we)\s+(?:(?:really|sadly|unfortunately|had to)\s+)?",
                r"(?:missed|skipped|stayed home|(?:was|were)n['’]t there|",
                r"(?:didn['’]t|couldn['’]t|did not|could not)\s+(?:go|attend|make it|join))",
                r"|(?:was|were|got)\s+cancel(?:l)?ed)\b"
            ))
            .expect("nonattendance pattern")
        })
        .is_match(text)
}
