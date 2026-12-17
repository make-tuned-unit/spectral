//! Compare an observed sentence with a particular earlier source.
//!
//! A high lexical familiarity can survive swapping the participants in a
//! statement. This optional, separately trained review inspects their order.
//! It never changes a recognition verdict, confirms identity, or reinforces a trace.

use crate::{extract_landmarks, RecognitionConfig};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

mod consensus;
mod fit;
pub use consensus::{Consensus, ReviewWindow};
pub use fit::{OrderExample, OrderModel};

/// Ablations use the same estimator and training judgments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderCues {
    /// Exchangeable lowercase token counts only.
    Bag,
    /// Also inspect the order of all unambiguous literal matches.
    Literal,
    /// Also inspect the order and local context of Spectral landmarks.
    Landmarks,
}

/// Positions in the earlier and observed normalized token streams.
/// Repeated keys are ambiguous and cannot witness a reversal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Alignment {
    pub prior: usize,
    pub observed: usize,
}

/// Two keys that occur in opposite orders. This can also happen in
/// a harmless rephrasing. Positions are zero-based.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Reversal {
    pub first: Alignment,
    pub second: Alignment,
}

/// Separate evidence about a candidate, never a probability of identity.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OrderReview {
    /// Positive scores favor agreement under the fitted model.
    pub margin: f64,
    pub shared_landmarks: usize,
    pub reversals: usize,
    /// The most widely separated reversal, with ties broken by source order.
    pub witness: Option<Reversal>,
}

/// Independent, read-only review of retrieved sources. A shared
/// topic is not proof of identity. Keep the original recognition verdict.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TraceReviews {
    /// Only traces with at least 60% literal word-set overlap qualify.
    /// Separate memories with identical bytes count separately.
    pub sources: Vec<(String, OrderReview)>,
}

impl TraceReviews {
    /// Mean logistic score across eligible sources. Abstain if none qualify.
    /// This is a ranking signal, not a calibrated probability.
    pub fn agreement(&self) -> Option<f64> {
        if self.sources.is_empty() {
            return None;
        }
        let total: f64 = self
            .sources
            .iter()
            .map(|(_, r)| 1.0 / (1.0 + (-r.margin).exp()))
            .sum();
        Some(total / self.sources.len() as f64)
    }
}

fn word_set(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

impl OrderModel {
    /// Review the first five traces. The resolver must supply the original
    /// bytes from the same authorized snapshot. A missing source invalidates
    /// the entire comparison.
    pub fn review_traces<'a>(
        &self,
        observed: &str,
        result: &crate::RecognitionResult,
        resolve: impl FnMut(&str) -> Option<&'a str>,
    ) -> Option<TraceReviews> {
        self.review_sources(observed, result.traces.iter().take(5), resolve)
    }

    fn review_sources<'a, 'b>(
        &self,
        observed: &str,
        traces: impl Iterator<Item = &'b crate::TraceMatch>,
        mut resolve: impl FnMut(&str) -> Option<&'a str>,
    ) -> Option<TraceReviews> {
        let mut sources = Vec::new();
        let Some(probe) = Probe::new(observed, self.cues) else {
            return Some(TraceReviews { sources });
        };
        let compare = probe.comparator();
        let words = word_set(observed);
        // Resolve every ID, but compute once per distinct source text in
        // this one snapshot. Duplicate memories retain their own votes.
        let mut by_text = HashMap::new();
        for trace in traces {
            let prior = resolve(&trace.memory_id)?;
            if prior.len() > 16384 {
                continue;
            }
            let review = by_text.entry(prior).or_insert_with(|| {
                let keys = word_set(prior);
                let shared = keys.intersection(&words).count();
                if shared == 0 || shared * 5 < 3 * (keys.len() + words.len() - shared) {
                    return None;
                }
                compare(prior).map(|c| self.score_comparison(c))
            });
            if let Some(vote) = review {
                sources.push((trace.memory_id.clone(), vote.clone()));
            }
        }
        Some(TraceReviews { sources })
    }
}

const LIMIT: usize = 128;
type Index<'a> = HashMap<&'a str, (usize, usize)>;

fn positions<'a>(keys: impl Iterator<Item = (usize, &'a str)>) -> Index<'a> {
    let mut index = Index::new();
    for (i, key) in keys {
        index.entry(key).or_insert((i, 0)).1 += 1;
    }
    index
}

fn align(a: &Index<'_>, b: &Index<'_>) -> Vec<Alignment> {
    let mut links = Vec::new();
    for (&k, &(prior, count)) in a {
        if let Some(&(observed, 1)) = b.get(k) {
            if count == 1 {
                links.push(Alignment { prior, observed });
            }
        }
    }
    links.sort_unstable_by_key(|p| p.prior);
    links
}

// Keep token boundaries aligned with normalized_tokens. Case is evidence
// about names, but no term, name or source ID is a feature of the model.
struct Sentence<'a> {
    raw: Vec<&'a str>,
    words: Vec<String>,
}

impl<'a> Sentence<'a> {
    fn new(s: &'a str) -> Option<Self> {
        if s.len() > 16384 {
            return None;
        }
        let raw: Vec<_> = s
            .split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | '_')))
            .map(|t| t.trim_matches(['.', '-', '_']))
            .filter(|s| !s.is_empty())
            .take(LIMIT + 1)
            .collect();
        if raw.is_empty() || raw.len() > LIMIT {
            return None;
        }
        let words = raw.iter().map(|t| t.to_lowercase()).collect();
        Some(Self { raw, words })
    }
    fn index(&self) -> Index<'_> {
        positions(self.words.iter().map(String::as_str).enumerate())
    }
    fn name(&self, i: usize) -> bool {
        self.raw[i].chars().next().is_some_and(char::is_uppercase)
    }
    fn number(&self, i: usize) -> bool {
        self.raw[i].chars().any(char::is_numeric)
    }
}

fn count(n: usize) -> u8 {
    n.min(255) as u8
}
fn fraction(a: usize, b: usize) -> u8 {
    count((a * 128) / b.max(1))
}

fn bag(a: &Index<'_>, b: &Index<'_>, n: usize, m: usize, out: &mut Vec<u8>) {
    let shared = a
        .iter()
        .map(|(k, (_, x))| b.get(k).map_or(0, |(_, y)| *x.min(y)))
        .sum::<usize>();
    let distinct = a.keys().filter(|k| b.contains_key(**k)).count();
    out.extend([
        count(n.min(m)),
        count(n.max(m)),
        count(n.abs_diff(m)),
        count(shared),
        count(n.min(m) - shared),
        count(n.max(m) - shared),
        fraction(2 * shared, n + m),
        count(distinct),
        fraction(2 * distinct, a.len() + b.len()),
        count(n + m - a.len() - b.len()),
    ]);
}

fn landmarks(s: &str) -> Vec<crate::Landmark> {
    extract_landmarks(s, &RecognitionConfig::default())
}

// Landmark extraction selects the first occurrence of a repeated key.
// Exclude such links using the complete normalized stream.
fn unique_peaks<'a>(peaks: &'a [crate::Landmark], text: &str) -> Index<'a> {
    let tokens = crate::normalized_tokens(text);
    let all = positions(tokens.iter().map(String::as_str).enumerate());
    peaks
        .iter()
        .filter_map(|p| {
            let &(pos, n) = all.get(p.key.as_str())?;
            (n == 1).then_some((p.key.as_str(), (pos, n)))
        })
        .collect()
}

#[derive(Default)]
struct Crossings {
    total: usize,
    span: usize,
    witness: Option<Reversal>,
}

// Count the matching words on each side of two positions. If the
// surroundings match better after exchanging two links, the participants
// may have traded places even though the rest of the sentence agrees.
fn neighborhood(a: &Sentence<'_>, b: &Sentence<'_>, u: usize, v: usize) -> usize {
    let mut score = 0;
    for step in [-1isize, 1] {
        for d in 1..=3 {
            let get = |i: usize| i.checked_add_signed(step * d);
            let x = get(u).and_then(|i| a.words.get(i));
            let y = get(v).and_then(|i| b.words.get(i));
            if x != y {
                break;
            }
            score += 1;
            if x.is_none() {
                break;
            }
        }
    }
    score
}

// A moved phrase retains internal neighbors. Swapping two isolated
// participants often destroys both neighborhoods and reverses their links
// to the words in between. Count only uniquely attributable positions.
fn ordered(
    a: &Sentence<'_>,
    b: &Sentence<'_>,
    links: &[Alignment],
    out: &mut Vec<u8>,
) -> Crossings {
    let mut rev = Crossings::default();
    let mut degree = vec![0usize; links.len()];
    let mut touched = [0usize; 7];
    let mut pair = [0usize; 8];
    let mut max_gap = 0;
    let mut runs = 0;
    let mut longest = 0;
    let mut run = 0;
    let mut lis = Vec::new();
    let mut isolated = vec![false; links.len()];
    let mut retained = Vec::with_capacity(links.len());
    let mut exchanged = [0usize; 10];
    for (i, &p) in links.iter().enumerate() {
        let (u, v) = (p.prior, p.observed);
        retained.push(neighborhood(a, b, u, v));
        let left = u > 0 && v > 0 && a.words[u - 1] == b.words[v - 1];
        let right =
            u + 1 < a.words.len() && v + 1 < b.words.len() && a.words[u + 1] == b.words[v + 1];
        isolated[i] = !left && !right;
        touched[0] += usize::from(isolated[i]);
        touched[1] += usize::from(left && right);
        if i == 0 || links[i - 1].prior + 1 != u || links[i - 1].observed + 1 != v {
            run = 0;
            runs += 1;
        }
        run += 1;
        longest = longest.max(run);
        let k = lis.partition_point(|&x| x < v);
        if k == lis.len() {
            lis.push(v)
        } else {
            lis[k] = v
        }
    }
    for (i, &p) in links.iter().enumerate() {
        for (j, &q) in links.iter().enumerate().skip(i + 1) {
            let x = q.prior - p.prior;
            let y = q.observed.abs_diff(p.observed);
            if p.observed < q.observed {
                pair[0] += usize::from(x == y);
                pair[1] += usize::from(x <= 3 && y <= 3);
                continue;
            }
            degree[i] += 1;
            degree[j] += 1;
            rev.total += 1;
            if x + y > rev.span {
                rev.span = x + y;
                rev.witness = Some(Reversal {
                    first: p,
                    second: q,
                });
            }
            let both = isolated[i] && isolated[j];
            let first = neighborhood(a, b, p.prior, q.observed);
            let second = neighborhood(a, b, q.prior, p.observed);
            let gain = (first + second).saturating_sub(retained[i] + retained[j]);
            let double = first > retained[i] && second > retained[j];
            exchanged[0] += usize::from(gain > 0);
            exchanged[1] += usize::from(double);
            exchanged[2] += usize::from(double && x.min(y) > 2);
            exchanged[3] += usize::from(double && both);
            exchanged[4] = exchanged[4].max(gain);
            exchanged[5] = exchanged[5].max(first + second);
            exchanged[6] = exchanged[6].max(first.min(second));
            exchanged[7] = exchanged[7].max(x.min(y) * usize::from(double));
            exchanged[8] += usize::from(retained[i] > 1 && retained[j] > 1);
            exchanged[9] += usize::from(retained[i] == 0 && retained[j] == 0);
            pair[2] += usize::from(both);
            pair[3] += usize::from(x == y);
            pair[4] += usize::from(a.name(p.prior) && a.name(q.prior));
            pair[5] += usize::from(a.number(p.prior) && a.number(q.prior));
            pair[6] += usize::from(x.min(y) > 2);
            pair[7] += usize::from(x == 1 && y == 1);
            max_gap = max_gap.max(x.abs_diff(y));
        }
    }
    let mut worst = 0;
    let mut second = 0;
    for (i, &n) in degree.iter().enumerate() {
        if n == 0 {
            continue;
        }
        if n > worst {
            second = worst;
            worst = n;
        } else {
            second = second.max(n);
        }
        touched[2] += 1;
        touched[3] += usize::from(isolated[i]);
        touched[4] += usize::from(isolated[i] && n >= 2);
        touched[5] += usize::from(a.name(links[i].prior) && isolated[i]);
        touched[6] += usize::from(a.number(links[i].prior));
    }
    let l = links.len();
    let displaced = l - lis.len();
    let possible = l * l.saturating_sub(1) / 2;
    out.extend([
        count(l),
        count(runs),
        count(longest),
        fraction(longest, l),
        count(displaced),
        fraction(displaced, l),
        count(rev.total),
        fraction(rev.total, possible),
        count(rev.span),
        count(max_gap),
        count(worst),
        count(second),
        count(worst - second),
        fraction(worst + second, rev.total.max(1)),
        fraction(rev.total, displaced * l),
        fraction(touched[3], touched[2]),
        fraction(touched[0], l),
    ]);
    out.extend(touched.map(count));
    out.extend(pair.map(count));
    out.extend(exchanged.map(count));
    rev
}

struct Comparison {
    row: Vec<u8>,
    peaks: usize,
    reversed: Crossings,
}

fn compare(prior: &str, observed: &str, cues: OrderCues) -> Option<Comparison> {
    Probe::new(observed, cues)?.comparator()(prior)
}

struct Probe<'a> {
    text: &'a str,
    sentence: Sentence<'a>,
    peaks: Option<Vec<crate::Landmark>>,
    cues: OrderCues,
}

impl<'a> Probe<'a> {
    fn new(text: &'a str, cues: OrderCues) -> Option<Self> {
        Some(Self {
            text,
            sentence: Sentence::new(text)?,
            peaks: (cues == OrderCues::Landmarks).then(|| landmarks(text)),
            cues,
        })
    }

    // Build the two borrowed indices once for the full candidate window.
    fn comparator(&self) -> impl Fn(&str) -> Option<Comparison> + '_ {
        let b = &self.sentence;
        let y = b.index();
        let observed = self.peaks.as_ref().map(|p| unique_peaks(p, self.text));
        move |prior| {
            let a = Sentence::new(prior)?;
            let x = a.index();
            let mut row = Vec::with_capacity(94);
            bag(&x, &y, a.words.len(), b.words.len(), &mut row);
            if self.cues != OrderCues::Bag {
                ordered(&a, b, &align(&x, &y), &mut row);
            }
            let (mut peaks, mut reversed) = (0, Crossings::default());
            if let Some(pb) = &observed {
                let p = landmarks(prior);
                let links = align(&unique_peaks(&p, prior), pb);
                peaks = links.len();
                reversed = ordered(&a, b, &links, &mut row);
            }
            Some(Comparison {
                row,
                peaks,
                reversed,
            })
        }
    }
}
