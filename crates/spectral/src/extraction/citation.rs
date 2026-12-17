//! Evidence for comparing statements in a single delivery. No corpus
//! statistics or memory outside this set enter these features.
use super::{form, tag, Alignment, DialogueLine, Selection, SpanModel, SpanPrediction, Tag};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use spectral_recognition::normalized_tokens;

mod fit;
pub use fit::CitationExample;

/// Bound comparisons between sources in one snapshot.
pub const MAX_CANDIDATES: usize = 40;

/// The available evidence for one source in delivery order. The timestamp
/// is used for relative ordering only. Supply None when it is unknown.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub content: &'a str,
    pub at: Option<DateTime<Utc>>,
}

/// Controls for fitting a source selector. They apply to source choice,
/// leaving the underlying word-boundary model unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cues {
    /// Consider each message separately, using recognition and retrieval rank.
    Single,
    /// Also compare other visible messages and their speakers.
    Dialogue,
    /// Also use the proposed quotations and their conditional scores.
    Joint,
    /// As in Joint without time ordering or cross-speaker transitions.
    Unordered,
    /// Same as Joint with literal token alignment for choosing a source.
    Literal,
}

/// The source and the exact quotation from it. Both masses are model
/// outputs, not calibrated confidence in a statement's truth.
#[derive(Clone, Debug)]
pub struct CitedSpan<'a> {
    /// Original one-based citation, including skipped unlabelled records.
    pub number: usize,
    /// Share of source weight including a no-answer alternative.
    pub source_mass: f64,
    pub prediction: SpanPrediction<'a>,
}

impl CitedSpan<'_> {
    /// Parts per million after rounding, for a reproducible caller cutoff.
    pub fn source_ppm(&self) -> u32 {
        (self.source_mass * 1_000_000.0).round() as u32
    }
}

/// Fit separately from the span model using reviewed citations.
#[derive(Clone, Debug)]
pub struct CitationModel {
    cues: Cues,
    weights: Vec<f64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: u32,
    cues: Cues,
    weights: Vec<i16>,
}

struct Line<'a> {
    number: usize,
    at: Option<DateTime<Utc>>,
    question: bool,
    name: Vec<String>,
    body: Vec<String>,
    tokens: Vec<String>,
    text: &'a str,
    answer: SpanPrediction<'a>,
}

impl Line<'_> {
    fn contains(&self, key: &String) -> bool {
        self.name.contains(key) || self.body.contains(key)
    }
}

struct Evidence<'a> {
    form: usize,
    keys: Vec<String>,
    tokens: Vec<String>,
    lines: Vec<Line<'a>>,
    alignment: Alignment,
}

fn tokens(alignment: Alignment, text: &str) -> Vec<String> {
    match alignment {
        Alignment::Recognition => normalized_tokens(text),
        Alignment::Literal => alignment.keys(text),
    }
}

fn count(keys: &[String], includes: impl Fn(&String) -> bool) -> usize {
    keys.iter().filter(|v| includes(v)).count()
}

fn flag(b: bool) -> f64 {
    f64::from(u8::from(b))
}

fn share(n: usize, d: usize) -> f64 {
    n as f64 / d.max(1) as f64
}

fn size(n: usize) -> f64 {
    (n as f64).ln_1p()
}

fn runs(q: &[String], statement: &[String], n: usize) -> usize {
    q.windows(n)
        .filter(|part| statement.windows(n).any(|s| s == *part))
        .count()
}

impl<'a> Evidence<'a> {
    fn collect(
        question: &str,
        candidates: &[Candidate<'a>],
        spans: &SpanModel,
        cues: Cues,
    ) -> Option<Self> {
        if candidates.is_empty() || candidates.len() > MAX_CANDIDATES {
            return None;
        }
        let alignment = match cues {
            Cues::Literal => Alignment::Literal,
            _ => Alignment::Recognition,
        };
        let words = Alignment::Literal.keys(question);
        if words.is_empty() {
            return None;
        }
        let form = form(&words.iter().map(String::as_str).collect::<Vec<_>>());
        let mut keys = alignment.keys(question);
        let mut seen = std::collections::HashSet::new();
        keys.retain(|w| seen.insert(w.clone()));
        let lines = candidates
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let line = DialogueLine::parse(c.content)?;
                let answer = spans.predict(question, line)?;
                let text = line.statement();
                Some(Line {
                    number: i + 1,
                    at: c.at,
                    text,
                    question: text.trim_end().ends_with(['?', '？']),
                    name: alignment.keys(line.speaker().text),
                    body: alignment.keys(text),
                    tokens: tokens(alignment, text),
                    answer,
                })
            })
            .collect::<Vec<_>>();
        if lines.is_empty() {
            return None;
        }
        Some(Self {
            form,
            keys,
            tokens: tokens(alignment, question),
            lines,
            alignment,
        })
    }

    // Only compare unambiguous timestamps on the visible sources. A
    // nearest source need not be consecutive in the original episode.
    fn neighbor(&self, line: &Line<'_>, before: bool) -> Option<&Line<'a>> {
        let at = line.at?;
        if self
            .lines
            .iter()
            .any(|v| v.number != line.number && v.at == Some(at))
        {
            return None;
        }
        let time = self
            .lines
            .iter()
            .filter_map(|l| l.at)
            .filter(|v| if before { *v < at } else { *v > at })
            .min_by_key(|v| (*v - at).abs())?;
        let mut matches = self.lines.iter().filter(|l| l.at == Some(time));
        let found = matches.next()?;
        matches.next().is_none().then_some(found)
    }

    fn local(&self, l: &Line<'_>) -> [f64; 32] {
        let q = &self.keys;
        let name = count(q, |k| l.name.contains(k));
        let body = count(q, |k| l.body.contains(k));
        let all = count(q, |k| l.contains(k));
        let positional = count(&self.tokens, |k| l.tokens.contains(k));
        let mut present = [false; super::TAGS];
        for word in l.text.split_whitespace() {
            present[tag(word, &word.to_lowercase()) as usize] = true;
        }
        let has = |t: Tag| present[t as usize];
        let first = has(Tag::FirstPerson);
        let second = has(Tag::SecondPerson);
        let last = q.last().is_some_and(|k| l.body.contains(k));
        let bigrams = runs(&self.tokens, &l.tokens, 2);
        let pairs = runs(q, &l.body, 2);
        [
            1.0,
            flag(l.number == 1),
            flag(l.number == 2),
            size(l.number),
            size(l.tokens.len()),
            flag(l.question),
            size(q.len()),
            flag(name > 0),
            flag(first),
            flag(second),
            flag(first && name > 0),
            flag(second && name > 0),
            flag(has(Tag::Number)),
            flag(has(Tag::Time)),
            flag(has(Tag::Cause)),
            flag(has(Tag::Place)),
            flag(has(Tag::Capital)),
            flag(body > 0),
            flag(body > 1),
            flag(body > 2),
            share(body, q.len()),
            share(body, l.body.len()),
            size(body),
            share(all, q.len()),
            flag(all == q.len() && all > 0),
            flag(last),
            flag(q.first().is_some_and(|k| l.body.contains(k))),
            share(positional, self.tokens.len()),
            size(bigrams),
            size(pairs),
            size(runs(&self.tokens, &l.tokens, 3)),
            flag(self.tokens.get(1).is_some_and(|k| l.tokens.contains(k))),
        ]
    }

    fn context(&self, l: &Line<'_>, ordered: bool) -> [f64; CONTEXT] {
        let q = &self.keys;
        let others = || self.lines.iter().filter(|v| v.number != l.number);
        let support = |k: &String| self.lines.iter().filter(|v| v.contains(k)).count();
        let rare = |k: &String| 1.0 / support(k).max(1) as f64;
        let all = count(q, |k| l.contains(k));
        let peak = others()
            .map(|o| count(q, |k| o.contains(k)))
            .max()
            .unwrap_or(0);
        let named = others().any(|o| o.name != l.name && o.name.iter().any(|k| q.contains(k)));
        let mut fields = [0.0; CONTEXT];
        fields[..10].copy_from_slice(&[
            size(count(q, |k| l.body.contains(k) && support(k) == 1)),
            q.iter()
                .filter(|k| l.body.contains(k))
                .map(rare)
                .sum::<f64>()
                .ln_1p(),
            q.iter()
                .filter(|k| l.name.contains(k))
                .map(rare)
                .sum::<f64>()
                .ln_1p(),
            flag(all > peak),
            flag(all == peak),
            flag(named),
            flag(!named && l.name.iter().any(|k| q.contains(k))),
            size(others().filter(|o| o.name == l.name).count()),
            size(count(q, |k| {
                l.body.contains(k) && others().any(|o| o.name.contains(k))
            })),
            size(count(q, |k| support(k) > 0)),
        ]);
        if !ordered {
            return fields;
        }
        for (i, before) in [(10, true), (10 + TRANSITION, false)] {
            if let Some(o) = self.neighbor(l, before) {
                let extra = count(q, |k| !l.contains(k) && o.contains(k));
                let shared = count(q, |k| l.contains(k) && o.contains(k));
                let addressed = o.body.iter().any(|k| l.name.contains(k));
                let other_named = o.name.iter().any(|k| q.contains(k));
                let here_named = l.name.iter().any(|k| q.contains(k));
                let different = l.name != o.name;
                let other_first = o.tokens.iter().any(|w| w == "i" || w == "my");
                let other_second = o.tokens.iter().any(|w| w == "you" || w == "your");
                fields[i..i + TRANSITION].copy_from_slice(&[
                    1.0,
                    flag(!different),
                    flag(o.question),
                    size(extra),
                    size(shared),
                    flag(o.question && different && extra > 0),
                    share(all + extra, q.len()),
                    flag(addressed),
                    flag(addressed && here_named),
                    flag(other_named),
                    flag(other_named && different && o.question),
                    flag(other_second && here_named),
                    flag(other_first && other_named),
                    flag(o.number == 1),
                    flag(o.question && o.number == 1),
                    flag(o.question && all == 0 && extra > 0),
                ]);
            }
        }
        fields
    }

    fn proposal(&self, l: &Line<'_>) -> [f64; 12] {
        let a = &l.answer;
        let keys = self.alignment.keys(a.quote.text);
        let echoed = count(&keys, |k| self.keys.contains(k));
        let others = || self.lines.iter().filter(|v| v.number != l.number);
        let speaker = a.selection == Selection::Speaker;
        [
            a.mass,
            a.mass.max(1e-6).ln(),
            flag(a.mass > 0.5),
            flag(speaker),
            size(a.quote.text.split_whitespace().count()),
            share(echoed, keys.len()),
            flag(echoed > 0),
            flag(keys.is_empty()),
            flag(others().any(|v| v.name == keys)),
            size(
                others()
                    .filter(|v| v.answer.quote.text.eq_ignore_ascii_case(a.quote.text))
                    .count(),
            ),
            size(count(&keys, |k| others().any(|v| v.body.contains(k)))),
            flag(others().all(|v| v.answer.mass < a.mass)),
        ]
    }

    fn features(&self, cues: Cues) -> Vec<Row> {
        self.lines
            .iter()
            .map(|l| {
                let mut row = [0.0; WIDTH];
                row[..32].copy_from_slice(&self.local(l));
                if cues != Cues::Single {
                    row[32..32 + CONTEXT]
                        .copy_from_slice(&self.context(l, cues != Cues::Unordered));
                }
                if matches!(cues, Cues::Joint | Cues::Literal | Cues::Unordered) {
                    row[32 + CONTEXT..].copy_from_slice(&self.proposal(l));
                }
                row
            })
            .collect()
    }
}

// Feature order and dimensions define the version 1 coefficient layout.
const TRANSITION: usize = 16;
const CONTEXT: usize = 10 + 2 * TRANSITION;
const WIDTH: usize = 32 + CONTEXT + 12;
const SCALE: f64 = 4096.0;
type Row = [f64; WIDTH];

// The none alternative has fixed logit zero. Examples with no accepted
// message put their full target mass there.
fn distribution(weights: &[f64], form: usize, rows: &[Row]) -> Vec<f64> {
    let at = form * WIDTH;
    let mut scores = rows
        .iter()
        .map(|r| {
            r.iter()
                .enumerate()
                .map(|(j, x)| x * (weights[j] + weights[at + j]))
                .sum::<f64>()
        })
        .collect::<Vec<_>>();
    let top = scores.iter().copied().fold(0.0, f64::max);
    let mut total = (-top).exp();
    for s in &mut scores {
        *s = (*s - top).exp();
        total += *s;
    }
    for s in &mut scores {
        *s /= total;
    }
    scores
}

impl CitationModel {
    /// Load a selector without any source text or question identifiers.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let w: Wire = serde_json::from_slice(bytes).ok()?;
        if w.version != 1 || w.weights.len() != WIDTH * super::FORMS {
            return None;
        }
        Some(Self {
            cues: w.cues,
            weights: w
                .weights
                .into_iter()
                .map(|v| f64::from(v) / SCALE)
                .collect(),
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&Wire {
            version: 1,
            cues: self.cues,
            weights: self
                .weights
                .iter()
                .map(|&v| (v * SCALE).round() as i16)
                .collect(),
        })
        .expect("integer coefficients")
    }

    /// Return the best available candidate even when the no-answer
    /// alternative is stronger. Callers can abstain using source_mass.
    /// Ignore unlabelled, empty and overlong lines, preserving numbering.
    /// Deliveries larger than [MAX_CANDIDATES] yield no prediction.
    pub fn choose<'a>(
        &self,
        question: &str,
        candidates: &[Candidate<'a>],
        spans: &SpanModel,
    ) -> Option<CitedSpan<'a>> {
        let e = Evidence::collect(question, candidates, spans, self.cues)?;
        let scores = distribution(&self.weights, e.form, &e.features(self.cues));
        let mut best = 0;
        for i in 1..scores.len() {
            if scores[i] > scores[best] {
                best = i;
            }
        }
        let line = e.lines.into_iter().nth(best)?;
        Some(CitedSpan {
            number: line.number,
            source_mass: scores[best],
            prediction: line.answer,
        })
    }
}

impl crate::CitedContext {
    /// Select a quotation from this delivery only. Preserve the returned
    /// citation for review. No feedback is recorded or transferred.
    pub fn choose_span(
        &self,
        question: &str,
        selector: &CitationModel,
        spans: &SpanModel,
    ) -> Option<CitedSpan<'_>> {
        let sources = (1..=MAX_CANDIDATES + 1)
            .map_while(|n| self.source(n))
            .map(|s| Candidate {
                content: &s.content,
                at: s
                    .created_at
                    .as_deref()
                    .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                    .map(|t| t.with_timezone(&Utc)),
            })
            .collect::<Vec<_>>();
        selector.choose(question, &sources, spans)
    }
}
