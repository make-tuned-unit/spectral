//! Query expansion from explicitly judged title examples. The profile
//! contains title terms and hashed question keys, never memory IDs. Treat
//! it as sensitive as its training data. Hashes do not anonymize text.

use crate::Visibility;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Search this many direct and related candidates for small deliveries.
pub const POOL: usize = 100;
const TITLE_TERMS: usize = 48;
const NEIGHBORS: usize = 8;
const HINTS: usize = 16;

/// Literal terms provide a matched control for the recognition vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssociationKeys {
    Literal,
    Recognition,
}

impl AssociationKeys {
    pub(super) fn words(self, text: &str) -> BTreeMap<String, usize> {
        let mut terms = BTreeMap::new();
        let mut add = |key: &str| {
            if key.len() <= 128 {
                *terms.entry(key.to_owned()).or_default() += 1;
            }
        };
        match self {
            Self::Literal => {
                for word in text
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|t| !t.is_empty())
                {
                    add(&word.to_lowercase());
                }
            }
            Self::Recognition => spectral_recognition::for_each_content_key(text, &mut add),
        }
        terms
    }

    fn question(self, query: &str) -> Counts {
        self.words(query)
            .into_iter()
            .map(|(t, n)| (spectral_ingest::hash_query(&t), n))
            .collect()
    }
}

type Counts = BTreeMap<String, usize>;
type Vector = BTreeMap<String, f64>;

/// Offsets refer to the title list supplied at fit time only.
pub struct AssociationExample<'a> {
    pub question: &'a str,
    pub relevant: &'a [usize],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    question: Counts,
    concepts: BTreeMap<String, u16>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u8,
    keys: AssociationKeys,
    visibility: Visibility,
    rows: Vec<Example>,
}

/// A caller-owned vocabulary. Build on authorized examples only. Retire
/// the profile if the permissions or intended use of those examples change.
pub struct AssociationModel {
    profile: Profile,
    frequency: Counts,
    postings: BTreeMap<String, Vec<(usize, f64)>>,
}

/// These terms drive a second lookup. They are never observations, answers,
/// instructions, or an assessment of the returned sources.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub terms: Vec<String>,
    pub similarity: f64,
    pub neighbors: usize,
}

/// Positions are one-based and relative to the original two searches.
#[derive(Debug, Clone, PartialEq)]
pub struct AssociationRank {
    pub direct: Option<usize>,
    pub related: Option<usize>,
    pub score: f64,
}

/// Evidence for an expanded search, in delivered order.
#[derive(Debug, Clone, PartialEq)]
pub struct AssociationTrace {
    pub suggestion: Suggestion,
    pub ranks: Vec<AssociationRank>,
}

fn frequencies<'a>(rows: impl Iterator<Item = &'a Counts>) -> Counts {
    let mut result = Counts::new();
    for row in rows {
        for key in row.keys() {
            *result.entry(key.clone()).or_default() += 1;
        }
    }
    result
}

fn normalize(mut terms: Vector) -> Vector {
    let norm = terms.values().map(|v| v * v).sum::<f64>().sqrt();
    if norm > 0.0 {
        for w in terms.values_mut() {
            *w /= norm;
        }
    }
    terms
}

fn vector(row: &Counts, df: &Counts, size: usize) -> Vector {
    normalize(
        row.iter()
            .map(|(key, &n)| {
                let count = df.get(key).copied().unwrap_or(0);
                let idf = 1.0 + ((size as f64 + 1.0) / (count as f64 + 1.0)).ln();
                (key.clone(), (1.0 + (n as f64).ln()) * idf)
            })
            .collect(),
    )
}

fn strongest(terms: Vector, limit: usize) -> Vec<(String, f64)> {
    let mut top: Vec<_> = terms.into_iter().collect();
    top.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(limit);
    top
}

impl AssociationModel {
    /// Give every question one normalized distribution over words in its
    /// relevant titles, regardless of the number of judgments it has.
    pub fn fit(
        titles: &[&str],
        examples: &[AssociationExample<'_>],
        keys: AssociationKeys,
        visibility: Visibility,
    ) -> Result<Self> {
        let words: Vec<_> = titles.iter().map(|s| keys.words(s)).collect();
        let df = frequencies(words.iter());
        let docs: Vec<_> = words
            .iter()
            .map(|row| vector(row, &df, words.len()))
            .collect();
        let mut rows = Vec::new();
        for example in examples {
            let mut summary = Vector::new();
            let unique: BTreeSet<_> = example.relevant.iter().copied().collect();
            ensure!(!unique.is_empty(), "missing judgments");
            for i in unique {
                ensure!(i < docs.len(), "invalid title offset");
                for (key, weight) in &docs[i] {
                    *summary.entry(key.clone()).or_default() += weight;
                }
            }
            let concepts = strongest(normalize(summary), TITLE_TERMS)
                .into_iter()
                .map(|(key, w)| (key, (w * f64::from(u16::MAX)).round().max(1.0) as u16))
                .collect();
            rows.push(Example {
                question: keys.question(example.question),
                concepts,
            });
        }
        Self::build(Profile {
            version: 1,
            keys,
            visibility,
            rows,
        })
    }

    fn build(profile: Profile) -> Result<Self> {
        ensure!(
            profile.version == 1 && !profile.rows.is_empty(),
            "invalid association profile"
        );
        for row in &profile.rows {
            ensure!(
                row.question.iter().all(|(k, &v)| v > 0
                    && k.len() == 64
                    && k.bytes().all(|c| c.is_ascii_hexdigit())),
                "invalid question key"
            );
            ensure!(
                row.concepts.len() <= TITLE_TERMS
                    && row.concepts.iter().all(|(k, &w)| w > 0
                        && !k.is_empty()
                        && k.len() <= 128
                        && k.chars().any(char::is_alphanumeric)
                        && k.chars().all(
                            |c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_' | '\u{307}')
                        )),
                "invalid title key"
            );
        }
        let frequency = frequencies(profile.rows.iter().map(|r| &r.question));
        let mut postings = BTreeMap::<_, Vec<_>>::new();
        for (i, row) in profile.rows.iter().enumerate() {
            for (key, weight) in vector(&row.question, &frequency, profile.rows.len()) {
                postings.entry(key).or_default().push((i, weight));
            }
        }
        Ok(Self {
            profile,
            frequency,
            postings,
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&self.profile)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::build(serde_json::from_slice(bytes)?)
    }

    /// Find the closest question patterns and return up to 16 associated
    /// title terms. Unknown query keys count against cosine similarity.
    pub fn suggest(&self, query: &str, visibility: Visibility) -> Result<Option<Suggestion>> {
        Ok(self
            .weighted(query, visibility)?
            .map(|(suggestion, _)| suggestion))
    }

    pub(super) fn vocabulary(&self) -> AssociationKeys {
        self.profile.keys
    }

    pub(super) fn weighted(
        &self,
        query: &str,
        visibility: Visibility,
    ) -> Result<Option<(Suggestion, Vec<f64>)>> {
        ensure!(
            self.profile.visibility.allows(visibility),
            "association profile outside query clearance"
        );
        let keys = self.profile.keys.words(query);
        let question = keys
            .iter()
            .map(|(k, &n)| (spectral_ingest::hash_query(k), n))
            .collect();
        let mut matches = BTreeMap::<usize, f64>::new();
        for (key, w) in vector(&question, &self.frequency, self.profile.rows.len()) {
            if let Some(postings) = self.postings.get(&key) {
                for &(i, v) in postings {
                    *matches.entry(i).or_default() += w * v;
                }
            }
        }
        let mut best: Vec<_> = matches.into_iter().collect();
        best.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        best.truncate(NEIGHBORS);
        let mut scores = Vector::new();
        for &(row, sim) in &best {
            for (key, weight) in &self.profile.rows[row].concepts {
                if !keys.contains_key(key) {
                    *scores.entry(key.clone()).or_default() += sim.powi(3) * f64::from(*weight);
                }
            }
        }
        if scores.is_empty() {
            return Ok(None);
        }
        let (terms, weights) = strongest(scores, HINTS).into_iter().unzip();
        Ok(Some((
            Suggestion {
                terms,
                similarity: best[0].1.min(1.0),
                neighbors: best.len(),
            },
            weights,
        )))
    }
}

impl Suggestion {
    /// Combine two ranked lists of unique keys. Earlier direct positions
    /// win score ties. A key present in both lists is counted only once.
    pub fn merge(&self, direct: &[&str], related: &[&str], limit: usize) -> Vec<AssociationRank> {
        merge_ranks(direct, related, limit, self.similarity, 0)
    }
}

pub(super) fn merge_ranks(
    direct: &[&str],
    related: &[&str],
    limit: usize,
    weight: f64,
    protected: usize,
) -> Vec<AssociationRank> {
    let mut rows = BTreeMap::new();
    for (i, &key) in direct.iter().enumerate() {
        rows.insert(
            key,
            AssociationRank {
                direct: Some(i + 1),
                related: None,
                score: 6.0 / (6 + i) as f64,
            },
        );
    }
    for (i, &key) in related.iter().enumerate() {
        let entry = rows.entry(key).or_insert(AssociationRank {
            direct: None,
            related: None,
            score: 0.0,
        });
        entry.related = Some(i + 1);
        entry.score += weight * 6.0 / (6 + i) as f64;
    }
    let mut ranked: Vec<_> = rows.into_values().collect();
    let order = |r: &AssociationRank| (r.direct.unwrap_or(usize::MAX), r.related);
    let prefix = |r: &AssociationRank| r.direct.filter(|&i| i <= protected).unwrap_or(usize::MAX);
    ranked.sort_unstable_by(|a, b| {
        prefix(a)
            .cmp(&prefix(b))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| order(a).cmp(&order(b)))
    });
    ranked.truncate(limit);
    ranked
}

pub(super) fn select(
    suggestion: Suggestion,
    direct: Vec<spectral_ingest::MemoryHit>,
    related: Vec<spectral_ingest::MemoryHit>,
    limit: usize,
) -> (Vec<spectral_ingest::MemoryHit>, AssociationTrace) {
    let ranks = suggestion.merge(
        &direct.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
        &related.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
        limit,
    );
    let hits = materialize(&ranks, direct, related);
    (hits, AssociationTrace { suggestion, ranks })
}

pub(super) fn materialize(
    ranks: &[AssociationRank],
    direct: Vec<spectral_ingest::MemoryHit>,
    related: Vec<spectral_ingest::MemoryHit>,
) -> Vec<spectral_ingest::MemoryHit> {
    // Each source has exactly one position in the merged ranking. Move
    // only the chosen version, even if both searches retrieved that key.
    let mut left: Vec<_> = direct.into_iter().map(Some).collect();
    let mut right: Vec<_> = related.into_iter().map(Some).collect();
    ranks
        .iter()
        .map(|r| {
            r.direct
                .and_then(|i| left[i - 1].take())
                .or_else(|| r.related.and_then(|i| right[i - 1].take()))
                .expect("rank drawn from unique search results")
        })
        .collect()
}
