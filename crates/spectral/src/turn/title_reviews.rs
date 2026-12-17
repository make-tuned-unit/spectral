//! Compare learned title terms with already authorized reviewed sources.
//! A term contributes once per title. A disputed or rejected source retains
//! its direct evidence, with no extra weight from either channel.

use super::associations::{AssociationKeys, AssociationModel, Suggestion, POOL};
use crate::{
    DocumentIndex, Error, ReviewedDocuments, SituationOutcome, SituationVerdict, SourceRank,
    SourceReview, Visibility,
};
use spectral_ingest::sqlite_store::encounter::RankedSources;
use spectral_ingest::MemoryHit;

const MIN_SIMILARITY: f64 = 0.375;

#[derive(Clone, Copy)]
pub(super) enum ReviewMode<'a> {
    Ordinary,
    Scaled(&'a TitleReview),
    // Keep the original query's eligibility and vetoes until fusion.
    Recurring,
}

/// An immutable pair of document and review indexes for repeated queries.
/// Keep at the same clearance as the sources. Live delivery validates the
/// document snapshot before consulting the prepared questions. It never
/// reuses a receipt, memory contents or a prior situation verdict.
pub struct PreparedReviews<'a> {
    pub(super) index: &'a DocumentIndex,
    pub(super) reviews: &'a [SourceReview],
    prepared: ReviewedDocuments<'a>,
}

impl<'a> PreparedReviews<'a> {
    pub fn new(index: &'a DocumentIndex, reviews: &'a [SourceReview]) -> anyhow::Result<Self> {
        Ok(Self {
            index,
            reviews,
            prepared: index.with_reviews(reviews)?,
        })
    }

    // Called only for the identical document index, after the live Passage
    // reader has validated scope, time and revision. Reuse the first direct
    // hit if it survives. Fetch the rest in one scoped read, including
    // arbitrarily distant promotions.
    pub(super) fn apply(
        &self,
        query: &str,
        limit: usize,
        prior: &[SituationOutcome],
        mode: ReviewMode<'_>,
        mut direct: RankedSources,
        fetch: impl FnOnce(&[&str]) -> Result<Vec<MemoryHit>, Error>,
    ) -> Result<Option<RankedSources>, Error> {
        if !direct.reused_index || direct.routed_ranking != Some(crate::DocumentRanking::Passage) {
            return Ok(None);
        }
        let (depth, weight) = match mode {
            ReviewMode::Ordinary => (limit, 0.0),
            ReviewMode::Scaled(hint) => (limit, 2.0 * hint.suggestion.similarity),
            ReviewMode::Recurring => (usize::MAX, 0.0),
        };
        let ranks = self
            .prepared
            .compare_with_support(query, depth, prior, weight)
            .map_err(|e| Error::Schema(e.to_string()))?;
        let mut positions = Vec::with_capacity(limit.min(ranks.len()));
        let mut promoted = Vec::new();
        for row in ranks.iter().take(limit) {
            if row.passage_rank <= direct.hits.len() {
                positions.push(row.passage_rank - 1);
            } else {
                positions.push(direct.hits.len() + promoted.len());
                promoted.push(row.key.as_str());
            }
        }
        if !promoted.is_empty() {
            direct.hits.extend(fetch(&promoted)?);
        }
        let mut pool: Vec<_> = direct.hits.into_iter().map(Some).collect();
        direct.hits = positions
            .into_iter()
            .zip(&ranks)
            .map(|(i, row)| {
                pool.get_mut(i)
                    .and_then(Option::take)
                    .filter(|hit| hit.key == row.key)
                    .ok_or_else(|| Error::Schema("inconsistent reviewed source".into()))
            })
            .collect::<Result<_, _>>()?;
        direct.ranks = ranks;
        Ok(Some(direct))
    }
}

/// One source in reviewed order. The live reader derives these fields
/// from the same revision and clearance as the delivered hits.
pub struct TitleCandidate<'a> {
    pub title: &'a str,
    pub passage_score: f64,
    pub reviewed_score: f64,
    pub vetoed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TitleRank {
    /// One-based position before the title adjustment.
    pub reviewed_rank: usize,
    /// Zero-based positions in the suggestion, including vetoed matches.
    pub matched: Vec<usize>,
    pub vetoed: bool,
    /// Extra weight applied after shortlisting. In v2 all review weight
    /// is already included in the corresponding SourceRank score.
    pub review_bonus: f64,
    pub title_bonus: f64,
    pub score: f64,
}

/// Evidence in delivery order. Protect the suggestion like its training data.
#[derive(Debug, Clone, PartialEq)]
pub struct TitleReviewTrace {
    pub suggestion: Suggestion,
    /// Fractional votes, one for each term in the suggestion.
    pub weights: Vec<f64>,
    pub ranks: Vec<TitleRank>,
}

/// A suggestion strong enough to inspect titles. No second lookup is needed.
pub struct TitleReview {
    keys: AssociationKeys,
    suggestion: Suggestion,
    weights: Vec<f64>,
}

impl AssociationModel {
    pub fn title_review(
        &self,
        query: &str,
        scope: Visibility,
    ) -> anyhow::Result<Option<TitleReview>> {
        let Some((suggestion, mut weights)) = self.weighted(query, scope)? else {
            return Ok(None);
        };
        if suggestion.similarity < MIN_SIMILARITY {
            return Ok(None);
        }
        let total: f64 = weights.iter().sum();
        for w in &mut weights {
            *w /= total;
        }
        Ok(Some(TitleReview {
            keys: self.vocabulary(),
            suggestion,
            weights,
        }))
    }
}

impl TitleReview {
    pub(super) fn select_fresh(
        &self,
        fresh: &mut RankedSources,
        limit: usize,
    ) -> Result<(), Error> {
        self.scale_support(&mut fresh.ranks, limit);
        let mut by_key: std::collections::HashMap<_, _> = fresh
            .hits
            .drain(..)
            .map(|hit| (hit.key.clone(), hit))
            .collect();
        for row in fresh.ranks.iter().take(limit) {
            fresh.hits.push(
                by_key
                    .remove(&row.key)
                    .ok_or_else(|| Error::Schema("missing current review source".into()))?,
            );
        }
        Ok(())
    }

    /// Score every positive Passage match before choosing which titles to
    /// read. Supply the full result of ReviewedDocuments::compare_for_turn
    /// with usize::MAX. The result contains the union of the direct and
    /// adjusted prefixes, with absolute one-based positions in each order.
    pub fn scale_support(&self, ranks: &mut Vec<SourceRank>, limit: usize) {
        let scale = 2.0 * self.suggestion.similarity * strongest_passage(ranks);
        for row in ranks.iter_mut() {
            if vetoed(row) {
                row.score = row.passage_score;
            } else {
                let support: f64 = row.support.iter().map(|w| w.similarity.powi(2)).sum();
                row.score = row.passage_score * (1.0 + support) + scale * support;
            }
        }
        ranks.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
        for (i, row) in ranks.iter_mut().enumerate() {
            row.rank = i + 1;
        }
        ranks.retain(|r| r.rank <= limit || r.passage_rank <= limit);
    }

    /// Complete v2 using the titles in the adjusted prefix. The direct
    /// winner may have left that prefix, so recover the scale from the union.
    pub fn rank_scaled(
        self,
        candidates: &[TitleCandidate<'_>],
        ranks: &[SourceRank],
    ) -> TitleReviewTrace {
        self.rank_inner(candidates, Some(strongest_passage(ranks)))
    }

    /// Inspect at most the first 100 titles, retaining reviewed order in ties.
    pub fn rank(self, candidates: &[TitleCandidate<'_>]) -> TitleReviewTrace {
        self.rank_inner(candidates, None)
    }

    fn rank_inner(
        self,
        candidates: &[TitleCandidate<'_>],
        scaled: Option<f64>,
    ) -> TitleReviewTrace {
        let candidates = &candidates[..candidates.len().min(POOL)];
        let scale = scaled.unwrap_or_else(|| {
            candidates
                .iter()
                .map(|c| c.passage_score)
                .fold(0.0, f64::max)
        });
        let s = self.suggestion.similarity;
        let mut ranks = Vec::with_capacity(candidates.len());
        for (i, candidate) in candidates.iter().enumerate() {
            let keys = self.keys.words(candidate.title);
            let matched: Vec<_> = self
                .suggestion
                .terms
                .iter()
                .enumerate()
                .filter_map(|(j, term)| keys.contains_key(term).then_some(j))
                .collect();
            let mass: f64 = matched.iter().map(|&j| self.weights[j]).sum();
            let p = candidate.passage_score;
            let (base, review_bonus, title_bonus) = if candidate.vetoed {
                (p, 0.0, 0.0)
            } else {
                let r = candidate.reviewed_score;
                let extra = if scaled.is_some() {
                    0.0
                } else {
                    2.0 * s * (r - p)
                };
                (r, extra, 0.5 * s * scale * mass)
            };
            ranks.push(TitleRank {
                reviewed_rank: i + 1,
                matched,
                vetoed: candidate.vetoed,
                review_bonus,
                title_bonus,
                score: base + review_bonus + title_bonus,
            });
        }
        ranks.sort_by(|a, b| b.score.total_cmp(&a.score));
        TitleReviewTrace {
            suggestion: self.suggestion,
            weights: self.weights,
            ranks,
        }
    }

    pub(super) fn select(
        self,
        hits: &mut Vec<MemoryHit>,
        ranks: &[SourceRank],
        limit: usize,
        scaled: bool,
    ) -> anyhow::Result<TitleReviewTrace> {
        let mut candidates = Vec::new();
        for (i, hit) in hits.iter().take(POOL).enumerate() {
            let rank = ranks
                .get(i)
                .ok_or_else(|| anyhow::anyhow!("missing reviewed rank"))?;
            anyhow::ensure!(
                rank.rank == i + 1 && rank.key == hit.key,
                "reviewed source mismatch"
            );
            candidates.push(TitleCandidate {
                title: hit.content.split_once('\n').map_or("", |(title, _)| title),
                passage_score: rank.passage_score,
                reviewed_score: rank.score,
                vetoed: vetoed(rank),
            });
        }
        let mut trace = if scaled {
            self.rank_scaled(&candidates, ranks)
        } else {
            self.rank(&candidates)
        };
        trace.ranks.truncate(limit);
        let mut prefix: Vec<_> = hits.drain(..hits.len().min(POOL)).map(Some).collect();
        let ordered = trace.ranks.iter().map(|r| {
            prefix[r.reviewed_rank - 1]
                .take()
                .expect("unique reviewed position")
        });
        hits.splice(..0, ordered);
        hits.truncate(limit);
        Ok(trace)
    }
}

fn strongest_passage(ranks: &[SourceRank]) -> f64 {
    ranks.iter().map(|r| r.passage_score).fold(0.0, f64::max)
}

pub(super) fn vetoed(rank: &SourceRank) -> bool {
    rank.rejection.is_some()
        || matches!(
            rank.situation,
            Some(SituationVerdict::Rejected | SituationVerdict::Contested)
        )
}
