//! Local query expansion from shared recognition cues. Only the visible
//! shortlist contributes. No fitted profile, stored questions or feedback.

use super::associations::{self, AssociationRank, POOL};
use super::title_reviews::vetoed;
use crate::{SituationOutcome, SituationVerdict, SourceRank};
use spectral_ingest::MemoryHit;
use spectral_recognition::for_each_content_key;
use std::collections::{HashMap, HashSet};

const SEEDS: usize = 8;
const TERMS: usize = 16;
pub(super) const PROTECTED: usize = 2;

/// An authorized title and body in the original direct order.
pub struct CueSource<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// A prior rejection or dispute prevents a vote. The direct hit remains.
    pub blocked: bool,
}

/// Immutable recognition keys for repeated searches over the same texts.
/// Borrow exact title/body pairs at the sources' clearance. This stores no
/// query, source identity, eligibility, rank, vote or feedback. A missing or
/// changed pair simply goes through the live tokenizer.
pub struct CueIndex<'a> {
    rows: HashMap<(&'a str, &'a str), Encoded>,
    keys: Vec<Box<str>>,
}

struct Encoded {
    words: Box<[usize]>,
    title_end: usize,
}

impl<'a> CueIndex<'a> {
    /// Build once from any subset of the collection. For a memory with no
    /// title separator use an empty title and the entire content as its body.
    pub fn new(texts: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut rows = HashMap::new();
        let mut dictionary = HashMap::<Box<str>, usize>::new();
        for (title, body) in texts {
            rows.entry((title, body)).or_insert_with(|| {
                let mut words = Vec::new();
                let mut append = |part: &str, words: &mut Vec<usize>| {
                    CueRule::Recognition.visit(part, |key| {
                        let id = dictionary.get(key).copied().unwrap_or_else(|| {
                            let next = dictionary.len();
                            dictionary.insert(key.into(), next);
                            next
                        });
                        words.push(id);
                    });
                };
                append(title, &mut words);
                let title_end = words.len();
                append(body, &mut words);
                Encoded {
                    words: words.into_boxed_slice(),
                    title_end,
                }
            });
        }
        let mut keys = vec![Box::<str>::default(); dictionary.len()];
        for (key, id) in dictionary {
            keys[id] = key;
        }
        Self { rows, keys }
    }

    /// Same cues as [CueRule::Recognition] plus the number of exact matches
    /// in the participating prefix. Supply the current order and vetoes.
    pub fn suggest(&self, query: &str, sources: &[CueSource<'_>]) -> (Vec<RecurringCue>, usize) {
        CueRule::Recognition.suggest_inner(query, sources, Some(self))
    }
}

/// Only Recognition is used for live delivery. The other rules isolate
/// feature contributions in read-only comparisons.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CueRule {
    Recognition,
    Literal,
    SingleSource,
    BodyOnly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CueVote {
    /// One-based position in the first list, after any explicit reviews.
    pub direct_rank: usize,
    pub in_title: bool,
    pub body_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecurringCue {
    pub key: String,
    pub votes: Vec<CueVote>,
    pub frequency: usize,
    pub weight: f64,
}

/// Protect these inferred terms like the original sources. The first
/// two direct positions are protected even if another score is higher.
#[derive(Debug, Clone, PartialEq)]
pub struct RecurringTrace {
    pub cues: Vec<RecurringCue>,
    pub ranks: Vec<AssociationRank>,
}

#[derive(Default)]
struct Evidence {
    last: usize,
    frequency: usize,
    votes: Vec<CueVote>,
    word: Option<usize>,
}

// The tail contributes at most one count per source. Bound temporary
// storage independently of the size of the caller's vocabulary.
const MAX_FREQUENCY_BYTES: usize = 1024 * 1024;
const _: () = assert!(POOL <= u8::MAX as usize);

#[derive(Clone, Copy, Default)]
struct Frequency {
    last: u8,
    count: u8,
}

impl CueRule {
    fn visit(self, text: &str, mut emit: impl FnMut(&str)) {
        let mut accept = |key: &str| {
            if (3..=128).contains(&key.len()) {
                if key.bytes().all(|c| c.is_ascii() && !c.is_ascii_uppercase()) {
                    emit(key);
                } else {
                    let folded = key.to_lowercase();
                    if folded.len() <= 128 {
                        emit(&folded);
                    }
                }
            }
        };
        if self == Self::Literal {
            for token in text.split(|c: char| !c.is_alphanumeric()) {
                accept(token);
            }
        } else {
            for_each_content_key(text, accept);
        }
    }

    /// Extract up to 16 cues. Only the first eight sources vote. The
    /// remainder of the first 100 supply document frequencies only.
    pub fn suggest(self, query: &str, sources: &[CueSource<'_>]) -> Vec<RecurringCue> {
        self.suggest_inner(query, sources, None).0
    }

    fn suggest_inner(
        self,
        query: &str,
        sources: &[CueSource<'_>],
        index: Option<&CueIndex<'_>>,
    ) -> (Vec<RecurringCue>, usize) {
        let sources = &sources[..sources.len().min(POOL)];
        let mut indexed = 0;
        let mut query_terms = HashSet::new();
        self.visit(query, |key| {
            query_terms.insert(key.to_owned());
        });
        if query.trim().is_empty() {
            return (Vec::new(), 0);
        }
        let mut seen = HashSet::new();
        let mut table = HashMap::<String, Evidence>::new();
        let mut tail = Vec::<Frequency>::new();
        for (i, row) in sources.iter().enumerate() {
            let rank = i + 1;
            let encoded = index.and_then(|idx| idx.rows.get(&(row.title, row.body)));
            // Every seed term must have an ID for the compact counts to be
            // complete. A partial seed prefix uses exact string lookup.
            if i == SEEDS && indexed == SEEDS {
                if let Some(idx) = index {
                    let size = idx
                        .keys
                        .len()
                        .min(MAX_FREQUENCY_BYTES / std::mem::size_of::<Frequency>());
                    tail.resize(size, Frequency::default());
                }
            }
            let vote =
                i < SEEDS && !row.blocked && seen.insert((row.title.trim(), row.body.trim()));
            let mut record = |key: &str, title: bool, word: Option<usize>| {
                // Retain all keys from the seed prefix so that even a
                // blocked or duplicate row counts toward local frequency.
                if i < SEEDS && !table.contains_key(key) && !query_terms.contains(key) {
                    table.insert(
                        key.to_owned(),
                        Evidence {
                            word,
                            ..Evidence::default()
                        },
                    );
                }
                let Some(state) = table.get_mut(key) else {
                    return;
                };
                if state.last != rank {
                    state.frequency += 1;
                    state.last = rank;
                    if vote {
                        state.votes.push(CueVote {
                            direct_rank: rank,
                            in_title: false,
                            body_count: 0,
                        });
                    }
                }
                if vote {
                    let v = state
                        .votes
                        .last_mut()
                        .expect("one vote per direct position");
                    v.in_title |= title;
                    v.body_count += usize::from(!title);
                }
            };
            if let (Some(index), Some(text)) = (index, encoded) {
                for (j, &id) in text.words.iter().enumerate() {
                    if let Some(counter) = tail.get_mut(id) {
                        if counter.last != rank as u8 {
                            counter.last = rank as u8;
                            counter.count += 1;
                        }
                    } else {
                        record(&index.keys[id], j < text.title_end, Some(id));
                    }
                }
                indexed += 1;
                continue;
            }
            if self != Self::BodyOnly {
                self.visit(row.title, |k| record(k, true, None));
            }
            self.visit(row.body, |k| record(k, false, None));
        }
        let minimum = if self == Self::SingleSource { 1 } else { 2 };
        let mut cues: Vec<_> = table
            .into_iter()
            .filter_map(|(key, state)| {
                let n = state.votes.len();
                if n < minimum {
                    return None;
                }
                let frequency = state.frequency
                    + state
                        .word
                        .and_then(|id| tail.get(id))
                        .map_or(0, |f| usize::from(f.count));
                if frequency == sources.len() {
                    return None;
                }
                let sum: f64 = state
                    .votes
                    .iter()
                    .map(|v| {
                        let title = if v.in_title { 2.0 } else { 0.0 };
                        4.0 / (3 + v.direct_rank) as f64 * (title + (v.body_count as f64).ln_1p())
                    })
                    .sum();
                let idf = ((1 + sources.len()) as f64 / (1 + frequency) as f64).ln();
                Some(RecurringCue {
                    key,
                    weight: sum * (n as f64).sqrt() * idf.sqrt(),
                    votes: state.votes,
                    frequency,
                })
            })
            .collect();
        cues.sort_unstable_by(|a, b| {
            b.weight
                .total_cmp(&a.weight)
                .then_with(|| a.key.cmp(&b.key))
        });
        cues.truncate(TERMS);
        (cues, indexed)
    }
}

/// Join terms only for the second retrieval. Never add them to the turn's
/// original query, observation stream, recognition history or receipts.
pub fn lookup(cues: &[RecurringCue]) -> String {
    cues.iter()
        .map(|cue| cue.key.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Combine unique source keys, keeping the first two direct matches.
pub fn merge(direct: &[&str], related: &[&str], limit: usize) -> Vec<AssociationRank> {
    associations::merge_ranks(direct, related, limit, 0.5, PROTECTED)
}

pub(super) enum Secondary<'a> {
    // The first read validated this snapshot at the turn's clock and scope.
    Keys(Vec<&'a str>),
    // On a stale snapshot the scoped search has already fetched current rows.
    Fresh(Vec<MemoryHit>),
}

pub(super) struct CueRead<'a> {
    pub prior: &'a [SituationOutcome],
    pub reviewed: Option<&'a [SourceRank]>,
    pub limit: usize,
    pub index: Option<&'a CueIndex<'a>>,
}

impl CueRead<'_> {
    pub(super) fn select<'a>(
        self,
        query: &str,
        direct: &mut Vec<MemoryHit>,
        search: impl FnOnce(&str) -> Result<Secondary<'a>, crate::Error>,
        fetch: impl FnOnce(&[&str]) -> Result<Vec<MemoryHit>, crate::Error>,
    ) -> Result<(Option<RecurringTrace>, usize), crate::Error> {
        let Self {
            prior,
            reviewed,
            limit,
            index,
        } = self;
        let blocked: HashSet<_> = prior
            .iter()
            .filter(|p| {
                matches!(
                    p.verdict(),
                    SituationVerdict::Rejected | SituationVerdict::Contested
                )
            })
            .map(|p| p.memory.key.as_str())
            .collect();
        // The original question determines review eligibility, including
        // sources below the displayed prefix. The expanded terms cannot
        // change that question or bring in an unexamined source.
        let allowed = reviewed.map(|rows| {
            rows.iter()
                .filter(|r| !vetoed(r))
                .map(|r| r.key.as_str())
                .collect::<HashSet<_>>()
        });
        let excluded = |key: &str| {
            blocked.contains(key) || allowed.as_ref().is_some_and(|keys| !keys.contains(key))
        };
        let sources: Vec<_> = direct
            .iter()
            .take(POOL)
            .map(|hit| {
                let (title, body) = hit.content.split_once('\n').unwrap_or(("", &hit.content));
                CueSource {
                    title,
                    body,
                    blocked: excluded(&hit.key),
                }
            })
            .collect();
        let (cues, indexed) = CueRule::Recognition.suggest_inner(query, &sources, index);
        if cues.is_empty() {
            direct.truncate(limit);
            return Ok((None, indexed));
        }
        let primary = direct.iter().map(|h| h.key.as_str()).collect::<Vec<_>>();
        let ranks = match search(&lookup(&cues))? {
            Secondary::Fresh(mut related) => {
                related.retain(|h| !excluded(&h.key));
                let ranks = merge(
                    &primary,
                    &related.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
                    limit,
                );
                *direct = associations::materialize(&ranks, std::mem::take(direct), related);
                ranks
            }
            Secondary::Keys(mut related) => {
                related.retain(|key| !excluded(key));
                let ranks = merge(&primary, &related, limit);
                *direct = fetch_promotions(&ranks, std::mem::take(direct), &related, fetch)?;
                ranks
            }
        };
        Ok((Some(RecurringTrace { cues, ranks }), indexed))
    }
}

/// The receipt order determines exactly which source rows are missing.
/// Keep the original secondary positions in the trace even after filtering.
fn fetch_promotions(
    ranks: &[AssociationRank],
    direct: Vec<MemoryHit>,
    related: &[&str],
    fetch: impl FnOnce(&[&str]) -> Result<Vec<MemoryHit>, crate::Error>,
) -> Result<Vec<MemoryHit>, crate::Error> {
    let missing: Vec<_> = ranks
        .iter()
        .filter(|r| r.direct.is_none())
        .map(|r| related[r.related.expect("secondary match") - 1])
        .collect();
    let fetched = if missing.is_empty() {
        Vec::new()
    } else {
        fetch(&missing)?
    };
    if !fetched.iter().map(|hit| hit.key.as_str()).eq(missing) {
        return Err(crate::Error::Schema("inconsistent cue source".into()));
    }
    let mut extra = fetched.into_iter();
    let mut left = direct.into_iter().map(Some).collect::<Vec<_>>();
    Ok(ranks
        .iter()
        .map(|r| match r.direct {
            Some(i) => left[i - 1].take().expect("unique direct position"),
            None => extra.next().expect("checked secondary position"),
        })
        .collect())
}

/// Keep both original prefixes plus the proof for each new receipt
/// member. Discard unused deep matches before returning any evidence.
pub(super) fn retain_reviews(ranks: &mut Vec<SourceRank>, hits: &[MemoryHit], limit: usize) {
    let delivered: HashSet<_> = hits.iter().map(|h| h.key.as_str()).collect();
    let depth = limit.max(POOL);
    ranks.retain(|r| {
        r.rank <= depth || r.passage_rank <= depth || delivered.contains(r.key.as_str())
    });
}
