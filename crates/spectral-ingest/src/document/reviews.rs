//! Local, opt-in reuse of explicit source judgments. This index never writes
//! a turn, reports a use or credits text returned by a previous search.
use super::{DocumentIndex, DocumentRanking, Visibility};
use anyhow::{ensure, Result};
use std::collections::{BTreeMap, HashMap};

/// An assessment of relevance to one question. An unjudged source has no row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewJudgment {
    Relevant,
    Rejected,
}

/// Created by [DocumentIndex::review] at review time. Each judgment is bound
/// to the source key and the exact title and body that the reviewer saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceReview {
    pub(crate) id: String,
    question: String,
    pub(crate) visibility: Visibility,
    // Only reviews created from a delivery must still have a live ledger
    // link. A portable document review has no delivery to validate.
    pub(crate) receipt_bound: bool,
    pub(crate) sources: BTreeMap<String, (blake3::Hash, ReviewJudgment)>,
}

/// One explicit judgment the caller can look up by ID.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReviewWitness<'a> {
    pub review_id: &'a str,
    pub question: &'a str,
    pub similarity: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewedHit<'a> {
    pub key: &'a str,
    pub score: f64,
    /// One-based position after applying reviews, even beyond the cutoff.
    pub rank: usize,
    pub passage_score: f64,
    /// One-based position before applying the reviews.
    pub passage_rank: usize,
    /// At most two distinct earlier questions, closest first.
    pub support: Vec<ReviewWitness<'a>>,
    /// Strongest qualifying rejection. Any such report blocks the bonus.
    pub rejection: Option<ReviewWitness<'a>>,
}

/// Read-only snapshot. Rebuild when documents, clearance or judgments change.
pub struct ReviewedDocuments<'a> {
    documents: &'a DocumentIndex,
    questions: DocumentIndex,
    reports: BTreeMap<String, Vec<&'a SourceReview>>,
}

fn normalized(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

impl DocumentIndex {
    /// Record an explicit assessment in caller-owned memory. Supply a stable
    /// review ID, the actual question and only the sources that were judged.
    /// No review can be more public than its original document snapshot.
    pub fn review<'a>(
        &self,
        id: &str,
        question: &str,
        visibility: Visibility,
        judgments: impl IntoIterator<Item = (&'a str, ReviewJudgment)>,
    ) -> Result<SourceReview> {
        ensure!(!id.trim().is_empty(), "missing review ID");
        ensure!(!normalized(question).is_empty(), "missing review question");
        let mut sources = BTreeMap::new();
        for (key, judgment) in judgments {
            let revision = self
                .revision_of(key)
                .ok_or_else(|| anyhow::anyhow!("unknown source in review"))?;
            ensure!(
                sources
                    .insert(key.to_owned(), (*revision, judgment))
                    .is_none(),
                "duplicate source in review"
            );
        }
        ensure!(!sources.is_empty(), "no judgments in review");
        Ok(SourceReview {
            id: id.to_owned(),
            question: question.to_owned(),
            visibility: visibility.min(self.visibility),
            receipt_bound: false,
            sources,
        })
    }

    /// Filter inaccessible and obsolete reviews before estimating vocabulary
    /// statistics. Duplicate delivery of the same review is idempotent.
    pub fn with_reviews<'a>(
        &'a self,
        reviews: impl IntoIterator<Item = &'a SourceReview>,
    ) -> Result<ReviewedDocuments<'a>> {
        let mut distinct = BTreeMap::new();
        for review in reviews {
            if !review.visibility.allows(self.visibility)
                || !review
                    .sources
                    .iter()
                    .any(|(k, (h, _))| self.revision_of(k) == Some(h))
            {
                continue;
            }
            if let Some(old) = distinct.insert(&review.id, review) {
                ensure!(old == review, "conflicting reviews with the same ID");
            }
        }
        let mut reports = BTreeMap::<String, Vec<_>>::new();
        for review in distinct.into_values() {
            reports
                .entry(normalized(&review.question))
                .or_default()
                .push(review);
        }
        let questions = Self::build_scoped(
            reports.keys().map(|q| (q.as_str(), q.as_str(), "")),
            self.visibility,
        )?;
        Ok(ReviewedDocuments {
            documents: self,
            questions,
            reports,
        })
    }
}

#[derive(Default)]
struct Evidence<'a> {
    support: Vec<ReviewWitness<'a>>,
    last_question: Option<usize>,
    rejection: Option<ReviewWitness<'a>>,
}

impl<'a> ReviewedDocuments<'a> {
    /// Return the union of both top-k lists in reviewed order. Inspect
    /// `rank > k` for sources that would otherwise disappear from view.
    /// Sorting by `passage_rank` recovers the direct shortlist. No second
    /// retrieval or writes are needed.
    pub fn compare(&self, query: &str, k: usize) -> Result<Vec<ReviewedHit<'a>>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        let mut hits = self.search(query, usize::MAX)?;
        hits.retain(|hit| hit.rank <= k || hit.passage_rank <= k);
        Ok(hits)
    }

    /// Search the original corpus. Only a positive Passage match can enter
    /// the list. Up to two squared cosine similarities add relative weight.
    /// A rejection preserves the original score even in a large majority.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<ReviewedHit<'a>>> {
        self.search_with_guard(query, k, |_| false)
    }

    /// Keep adverse experience separate from explicit relevance judgments.
    /// Suppress the bonus before sorting so the next candidate can move up.
    pub(crate) fn search_with_guard(
        &self,
        query: &str,
        k: usize,
        blocked: impl Fn(&str) -> bool,
    ) -> Result<Vec<ReviewedHit<'a>>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        let direct = self
            .documents
            .search(query, usize::MAX, DocumentRanking::Passage)?;
        if direct.is_empty() {
            return Ok(Vec::new());
        }
        let mut evidence = HashMap::<&str, Evidence<'_>>::new();
        let similar = self.questions.search_inner(
            &normalized(query),
            usize::MAX,
            DocumentRanking::TfIdf,
            true,
        )?;
        for (position, hit) in similar
            .into_iter()
            .take_while(|h| h.score >= 0.25)
            .enumerate()
        {
            for &review in &self.reports[hit.key] {
                let witness = ReviewWitness {
                    review_id: &review.id,
                    question: &review.question,
                    similarity: hit.score.min(1.0),
                };
                for (key, (revision, judgment)) in &review.sources {
                    if self.documents.revision_of(key) != Some(revision) {
                        continue;
                    }
                    let e = evidence.entry(key).or_default();
                    match judgment {
                        ReviewJudgment::Rejected => {
                            e.rejection.get_or_insert(witness);
                        }
                        ReviewJudgment::Relevant => {
                            if e.support.len() < 2 && e.last_question != Some(position) {
                                e.support.push(witness);
                                e.last_question = Some(position);
                            }
                        }
                    }
                }
            }
        }

        let mut hits = Vec::with_capacity(direct.len());
        for (rank, hit) in direct.into_iter().enumerate() {
            let e = evidence.remove(hit.key).unwrap_or_default();
            let bonus = if e.rejection.is_some() || blocked(hit.key) {
                0.0
            } else {
                e.support.iter().map(|w| w.similarity.powi(2)).sum()
            };
            hits.push(ReviewedHit {
                key: hit.key,
                score: hit.score * (1.0 + bonus),
                rank: 0,
                passage_score: hit.score,
                passage_rank: rank + 1,
                support: e.support,
                rejection: e.rejection,
            });
        }
        let order = |a: &ReviewedHit<'_>, b: &ReviewedHit<'_>| {
            b.score.total_cmp(&a.score).then_with(|| a.key.cmp(b.key))
        };
        if hits.len() > k {
            hits.select_nth_unstable_by(k, order);
            hits.truncate(k);
        }
        hits.sort_unstable_by(order);
        for (i, hit) in hits.iter_mut().enumerate() {
            hit.rank = i + 1;
        }
        Ok(hits)
    }
}
