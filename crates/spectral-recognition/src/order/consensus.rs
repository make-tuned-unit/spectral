//! A second, bounded window for reviewing evidence. The recognition
//! result itself keeps its ordinary ID tie break and configured length.

use super::{OrderModel, OrderReview};
use crate::{
    RecognitionEngine, RecognitionResult, RecognitionScope, RecognitionStore,
    SqliteRecognitionStore, TraceMatch,
};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashSet;

const DEPTH: usize = 12;
const LIMIT: usize = 32;

/// Candidate IDs in recognition order, including complete score groups only.
/// Resolve them under the same authorization and snapshot as recognition.
#[derive(Debug)]
pub struct ReviewWindow {
    traces: Vec<TraceMatch>,
    omitted_boundary: bool,
}

/// Read-only agreement across earlier sources. Each eligible memory has
/// one vote. Neither agreement nor abstention establishes identity.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Consensus {
    /// Evidence in recognition order, including separate duplicate memories.
    pub sources: Vec<(String, OrderReview)>,
    /// Number of candidates before the word-set and sentence checks.
    pub candidates: usize,
    /// The tie at position 12 would have required over 32 sources in total.
    /// Only strictly stronger candidates participated.
    pub omitted_boundary: bool,
}

impl Consensus {
    /// Mean logistic vote, or no evidence. Accumulate in numerical order
    /// so even the low bits are independent of the ID order within ties.
    pub fn agreement(&self) -> Option<f64> {
        if self.sources.is_empty() {
            return None;
        }
        let mut votes: Vec<_> = self
            .sources
            .iter()
            .map(|(_, r)| 1.0 / (1.0 + (-r.margin).exp()))
            .collect();
        votes.sort_unstable_by(f64::total_cmp);
        Some(votes.iter().sum::<f64>() / votes.len() as f64)
    }
}

impl ReviewWindow {
    // Always given at least LIMIT+1 places unless the index was exhausted.
    fn select(ranked: &[TraceMatch]) -> Self {
        let (end, omitted_boundary) = match ranked.get(DEPTH - 1) {
            None => (ranked.len(), false),
            Some(cut) if ranked.get(LIMIT).is_some_and(|t| t.score == cut.score) => {
                (ranked.partition_point(|t| t.score > cut.score), true)
            }
            Some(cut) => (ranked.partition_point(|t| t.score >= cut.score), false),
        };
        Self {
            traces: ranked[..end].to_vec(),
            omitted_boundary,
        }
    }

    /// Up to 32 authorized candidate traces, strongest first.
    pub fn traces(&self) -> &[TraceMatch] {
        &self.traces
    }

    /// Pass the original stimulus and resolve from the same snapshot.
    /// A missing source invalidates the review. A valid review can abstain.
    pub fn review<'a>(
        &self,
        observed: &str,
        model: &OrderModel,
        resolve: impl FnMut(&str) -> Option<&'a str>,
    ) -> Option<Consensus> {
        let votes = model.review_sources(observed, self.traces.iter(), resolve)?;
        Some(Consensus {
            sources: votes.sources,
            candidates: self.traces.len(),
            omitted_boundary: self.omitted_boundary,
        })
    }
}

impl<S: RecognitionStore> RecognitionEngine<S> {
    /// Score once. The ordinary result is unchanged. The separate review
    /// window can contain candidates beyond the configured output limit.
    pub fn recognize_for_review(
        &mut self,
        stimulus: &str,
    ) -> Result<(RecognitionResult, ReviewWindow)> {
        self.with_review_window(|engine| engine.recognize(stimulus))
    }

    fn with_review_window(
        &mut self,
        score: impl FnOnce(&Self) -> Result<RecognitionResult>,
    ) -> Result<(RecognitionResult, ReviewWindow)> {
        // Both scorers use this limit for selection, including the prepared
        // store's collision representatives. Keep the override exclusive and
        // restore it on errors and unwinding as well as on success.
        struct Limit<'a, S: RecognitionStore>(&'a mut RecognitionEngine<S>, usize);
        impl<S: RecognitionStore> Drop for Limit<'_, S> {
            fn drop(&mut self) {
                self.0.config.score.max_traces = self.1;
            }
        }
        let ordinary = self.config.score.max_traces;
        let mut result = {
            let guard = Limit(self, ordinary);
            guard.0.config.score.max_traces = ordinary.max(LIMIT + 1);
            score(guard.0)?
        };
        let window = ReviewWindow::select(&result.traces);
        result.traces.truncate(ordinary);
        Ok((result, window))
    }
}

impl RecognitionEngine<SqliteRecognitionStore> {
    /// Apply visibility, time and session exclusions before scoring both
    /// windows in the same read transaction.
    pub fn recognize_prepared_for_review(
        &mut self,
        stimulus: &str,
        scope: &RecognitionScope,
        excluded: &HashSet<String>,
    ) -> Result<(RecognitionResult, ReviewWindow)> {
        self.with_review_window(|engine| {
            engine.recognize_prepared_excluding(stimulus, scope, excluded)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InMemoryRecognitionStore, RecognitionConfig};

    #[test]
    fn include_only_complete_groups() {
        for (high, equal, low, expected, omitted) in [
            (0, 0, 0, 0, false),
            (2, 4, 0, 6, false),
            (1, 11, 21, 12, false),
            (3, 29, 1, 32, false),
            (3, 30, 0, 3, true),
            (0, 33, 0, 0, true),
            (12, 40, 0, 12, false),
        ] {
            let ranked: Vec<_> = (0..high + equal + low)
                .map(|i| TraceMatch {
                    memory_id: i.to_string(),
                    score: if i < high {
                        3.
                    } else if i < high + equal {
                        2.
                    } else {
                        1.
                    },
                    pair_hits: 0,
                    gram_hits: 0,
                    coverage: 0.,
                })
                .collect();
            let window = ReviewWindow::select(&ranked);
            assert_eq!(window.traces().len(), expected);
            assert_eq!(window.omitted_boundary, omitted);
        }
    }

    #[test]
    fn failed_scores_always_restore_the_configured_limit() {
        let mut engine = RecognitionEngine::new(
            InMemoryRecognitionStore::default(),
            RecognitionConfig::default(),
        );
        engine.config.score.max_traces = 1;
        let failed = engine.with_review_window(|_| anyhow::bail!("read failed"));
        assert!(failed.is_err());
        assert_eq!(engine.config.score.max_traces, 1);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = engine.with_review_window(|_| panic!("interrupted"));
        }));
        assert!(unwind.is_err());
        assert_eq!(engine.config.score.max_traces, 1);
    }
}
