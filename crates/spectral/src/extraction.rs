//! Optional extractive reader over one delivered dialogue line.
//!
//! A model ranks the speaker and every nonempty contiguous word interval.
//! Candidates never cross a message boundary. A score is conditional on
//! the line containing an answer. It cannot establish that it does.
use crate::{
    quotation::{DialogueLine, Quotation},
    CitedContext,
};
use serde::{Deserialize, Serialize};
use spectral_recognition::content_keys;
use std::collections::HashSet;

pub mod citation;
mod training;
pub use training::SpanExample;

/// The upper bound on quadratic span enumeration. Longer lines abstain.
pub const MAX_WORDS: usize = 256;

/// A label or a one-based inclusive word interval in one statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Speaker,
    Words { first: usize, last: usize },
}

impl Selection {
    pub fn resolve(self, line: DialogueLine<'_>) -> Option<Quotation<'_>> {
        match self {
            Self::Speaker => Some(line.speaker()),
            Self::Words { first, last } => line.words(first, last),
        }
    }
}

/// Choice and original source bytes. The mass is the model's softmax
/// share for this choice, not a calibrated probability of correctness.
#[derive(Debug, Clone)]
pub struct SpanPrediction<'a> {
    pub selection: Selection,
    pub quote: Quotation<'a>,
    pub mass: f64,
}

impl SpanPrediction<'_> {
    /// Rounded parts per million, for reproducible comparisons at a threshold.
    pub fn mass_ppm(&self) -> u32 {
        (self.mass * 1_000_000.0).round() as u32
    }
}

/// How the question, speaker and statement are aligned during training
/// and inference. The exported model retains this choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Alignment {
    /// Use Spectral recognition keys, including its handling of word forms.
    Recognition,
    /// Match lowercase alphanumeric tokens exactly, for comparison.
    Literal,
}
impl Alignment {
    fn keys(self, text: &str) -> Vec<String> {
        match self {
            Self::Recognition => content_keys(text),
            Self::Literal => text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase)
                .collect(),
        }
    }
}

/// No default weights are active. Train from reviewed spans or explicitly
/// import a versioned model. The weights do not contain a vocabulary.
#[derive(Clone, Debug)]
pub struct SpanModel {
    alignment: Alignment,
    weights: Vec<f64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    alignment: Alignment,
    version: u32,
    weights: Vec<i16>,
}

const SCALE: f64 = 1024.0;

// The order of these categories and the feature layout define format 1.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Edge,
    Stop,
    Comma,
    Quote,
    Possessive,
    Punct,
    Number,
    FirstPerson,
    SecondPerson,
    Pronoun,
    Determiner,
    Place,
    Time,
    Cause,
    Connective,
    Auxiliary,
    Question,
    Filler,
    Capital,
    Adverb,
    Verb,
    Word,
}

fn tag(raw: &str, lower: &str) -> Tag {
    use Tag::*;
    match lower {
        "." | "?" | "!" | "..." => Stop,
        "," | ";" | ":" => Comma,
        "\"" | "'" | "“" | "”" => Quote,
        "'s" | "’s" => Possessive,
        _ if lower.chars().any(|c| c.is_numeric()) => Number,
        _ if !lower.chars().any(char::is_alphanumeric) => Punct,
        "i" | "my" | "me" | "we" | "our" | "us" | "myself" => FirstPerson,
        "you" | "your" | "yours" | "yourself" => SecondPerson,
        "they" | "he" | "she" | "it" | "her" | "his" | "him" | "them" | "their" => Pronoun,
        "this" | "that" | "these" | "those" | "a" | "the" | "an" | "some" => Determiner,
        "at" | "in" | "on" | "to" | "from" | "by" | "into" | "near" | "under" | "over"
        | "around" => Place,
        "before" | "after" | "during" | "until" | "later" | "last" | "next" | "today"
        | "tomorrow" | "yesterday" | "ago" | "now" => Time,
        "because" | "since" | "so" | "therefore" => Cause,
        "of" | "and" | "but" | "or" | "with" | "for" | "if" | "as" | "about" | "like" => Connective,
        "did" | "do" | "does" | "has" | "have" | "had" | "would" | "can" | "could" | "is"
        | "am" | "was" | "are" | "were" | "be" | "will" | "'m" | "'re" | "'ve" | "'ll" => Auxiliary,
        "when" | "where" | "how" | "why" | "what" | "who" | "which" => Question,
        "oh" | "uh" | "um" | "well" | "yeah" | "okay" | "ok" | "hey" | "yes" | "no" => Filler,
        _ if raw.starts_with(char::is_uppercase) => Capital,
        _ if lower.ends_with("ly") => Adverb,
        _ if lower.ends_with("ed") || lower.ends_with("ing") => Verb,
        _ => Word,
    }
}

// One shared row and one residual row for the question form.
const FORMS: usize = 9;
const TAGS: usize = Tag::Word as usize + 1;
const WORD: usize = TAGS + 3; // tag, question word, recognized content key, speaker key
const WINDOW: usize = 4 * WORD;
const DISTANCE: usize = WINDOW + TAGS * TAGS + 4;
const BOUNDARY: usize = DISTANCE + 14;
const LENGTHS: usize = 18;
const LENGTH: usize = BOUNDARY * 2;
const LABEL: usize = LENGTH + LENGTHS;
const WIDTH: usize = LABEL + 8;

fn form(words: &[&str]) -> usize {
    match words {
        ["who" | "whose" | "whom", ..] => 1,
        ["where", ..] => 2,
        ["when", ..] => 3,
        ["why", ..] => 4,
        ["how", "many" | "much" | "long" | "old", ..] => 5,
        ["how", ..] => 6,
        ["what" | "which", ..] => 7,
        _ => 8,
    }
}

#[derive(Clone, Copy)]
struct Token {
    tag: Tag,
    repeated: bool,
    key: bool,
    label: bool,
}

// Count up to four intervening tokens to a question key. Encode a
// sentence boundary (5) separately from reaching the message edge (6).
fn distance(t: Token, previous: usize) -> usize {
    if t.key {
        0
    } else if t.tag == Tag::Stop {
        5
    } else if previous < 4 {
        previous + 1
    } else {
        previous
    }
}

struct Features {
    row: usize,
    // A boundary between tokens can end one answer or start the next.
    edges: Vec<Vec<usize>>,
    speaker: Vec<usize>,
}

impl Features {
    fn new(question: &str, line: DialogueLine<'_>, alignment: Alignment) -> Option<Self> {
        let text = line.statement();
        let words: Vec<_> = text.split_whitespace().take(MAX_WORDS + 1).collect();
        if words.is_empty() || words.len() > MAX_WORDS || question.trim().is_empty() {
            return None;
        }
        let lower = question.to_lowercase();
        let parts: Vec<_> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        let row = form(&parts);
        let literals: HashSet<_> = parts.iter().copied().collect();
        let keys: HashSet<_> = alignment.keys(question).into_iter().collect();
        let speaker_keys = alignment.keys(line.speaker().text);
        let tokens: Vec<_> = words
            .iter()
            .map(|s| {
                let norm = s.to_lowercase();
                let features = alignment.keys(s);
                Token {
                    tag: tag(s, &norm),
                    repeated: literals.contains(norm.as_str()),
                    key: features.iter().any(|k| keys.contains(k)),
                    label: features.iter().any(|k| speaker_keys.contains(k)),
                }
            })
            .collect();
        let mut speaker = vec![LABEL];
        let count = tokens.iter().filter(|t| t.key).count();
        for (index, present) in [
            speaker_keys.iter().any(|k| keys.contains(k)),
            tokens.iter().any(|t| t.tag == Tag::FirstPerson),
            tokens.iter().any(|t| t.tag == Tag::Capital && !t.key),
            tokens.last().is_some_and(|t| t.tag == Tag::Stop),
            count > 0,
            count > 1,
            parts.get(1).is_some_and(|w| tag(w, w) == Tag::Auxiliary),
        ]
        .into_iter()
        .enumerate()
        {
            if present {
                speaker.push(LABEL + 1 + index);
            }
        }
        let n = tokens.len();
        let token = |i: usize| {
            tokens.get(i).copied().unwrap_or(Token {
                tag: Tag::Edge,
                repeated: false,
                key: false,
                label: false,
            })
        };
        let mut next_key = vec![6; n + 1];
        for i in (0..n).rev() {
            next_key[i] = distance(tokens[i], next_key[i + 1]);
        }
        let mut prev_key = 6;
        let mut edges = Vec::with_capacity(n + 1);
        for (i, next) in next_key.into_iter().enumerate() {
            let mut edge = Vec::with_capacity(12);
            for j in 0..4 {
                let t = token((i + j).wrapping_sub(2));
                let base = j * WORD;
                edge.push(base + t.tag as usize);
                if t.repeated {
                    edge.push(base + TAGS);
                }
                if t.key {
                    edge.push(base + TAGS + 1);
                }
                if t.label {
                    edge.push(base + TAGS + 2);
                }
            }
            let left = token(i.wrapping_sub(1));
            let right = token(i);
            edge.push(WINDOW + left.tag as usize * TAGS + right.tag as usize);
            edge.push(WINDOW + TAGS * TAGS + 2 * usize::from(left.key) + usize::from(right.key));
            edge.push(DISTANCE + prev_key);
            edge.push(DISTANCE + 7 + next);
            prev_key = distance(right, prev_key);
            edges.push(edge);
        }
        Some(Self {
            row,
            edges,
            speaker,
        })
    }
}

fn length_bin(n: usize) -> usize {
    match n {
        1..=14 => n - 1,
        15..=20 => 14,
        21..=32 => 15,
        33..=64 => 16,
        _ => 17,
    }
}

// Zero-based half-open intervals internally. No gaps or invalid start/end
// combinations enter the normalization denominator.
fn spans(n: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..n).flat_map(move |i| (i + 1..=n).map(move |j| (i, j)))
}

impl Features {
    fn scores(&self, weights: &[f64]) -> (f64, Vec<f64>, Vec<f64>, [f64; LENGTHS]) {
        let at = |index| weights[index] + weights[self.row * WIDTH + index];
        let sum =
            |fields: &[usize], offset: usize| fields.iter().map(|i| at(i + offset)).sum::<f64>();
        let edge = |base| self.edges.iter().map(|e| sum(e, base)).collect();
        (
            sum(&self.speaker, 0),
            edge(0),
            edge(BOUNDARY),
            std::array::from_fn(|i| at(LENGTH + i)),
        )
    }
}

impl SpanModel {
    /// Import versioned fixed-point coefficients. No text or external
    /// references are needed for inference.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let wire: Wire = serde_json::from_slice(bytes).ok()?;
        if wire.version != 1 || wire.weights.len() != FORMS * WIDTH {
            return None;
        }
        Some(Self {
            alignment: wire.alignment,
            weights: wire
                .weights
                .into_iter()
                .map(|v| f64::from(v) / SCALE)
                .collect(),
        })
    }

    /// Export the same coefficients used in inference.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&Wire {
            version: 1,
            alignment: self.alignment,
            weights: self
                .weights
                .iter()
                .map(|v| (v * SCALE).round() as i16)
                .collect(),
        })
        .expect("integer model")
    }

    /// Propose one passage or the speaker. Inspect the original statement
    /// before acting on the result. No second retrieval or credit occurs.
    pub fn predict<'a>(
        &self,
        question: &str,
        line: DialogueLine<'a>,
    ) -> Option<SpanPrediction<'a>> {
        let example = Features::new(question, line, self.alignment)?;
        let (speaker, start, end, length) = example.scores(&self.weights);
        let mut selection = Selection::Speaker;
        let mut best = speaker;
        let mut total = 1.0;
        for (i, j) in spans(start.len() - 1) {
            let score = start[i] + end[j] + length[length_bin(j - i)];
            if score > best {
                selection = Selection::Words {
                    first: i + 1,
                    last: j,
                };
                total = 1.0 + total * (best - score).exp();
                best = score;
            } else {
                total += (score - best).exp();
            }
        }
        Some(SpanPrediction {
            selection,
            quote: selection.resolve(line)?,
            mass: 1.0 / total,
        })
    }
}

impl CitedContext {
    /// Resolve one specific citation against the same delivered snapshot.
    pub fn predict_span(
        &self,
        question: &str,
        number: usize,
        model: &SpanModel,
    ) -> Option<SpanPrediction<'_>> {
        model.predict(question, self.dialogue_line(number)?)
    }
}
