//! Reviewed membership of turns in relevant passages, grouped by query.
use super::{logit, PassageCues, PassageModel, Pool, Row, SCALE, WIDTH};
use crate::DialogueTurn;
use std::collections::HashSet;

/// A delivery candidate set reduced to numerical cues and judgments.
pub struct PassageExample {
    cues: PassageCues,
    rows: Vec<(Row, bool)>,
}

impl PassageExample {
    /// The accepted IDs are the reviewed members of relevant passages.
    /// IDs outside the candidate windows have no training effect.
    pub fn new(
        query: &str,
        groups: &[Vec<DialogueTurn>],
        accepted: &HashSet<String>,
        cues: PassageCues,
    ) -> Option<Self> {
        if query.trim().is_empty() {
            return None;
        }
        let pool = Pool::new(query, groups, cues);
        if pool.entries.is_empty() {
            return None;
        }
        let rows = pool
            .entries
            .iter()
            .enumerate()
            .map(|(i, v)| (pool.features(i, cues), accepted.contains(&v.turn.memory.id)))
            .collect();
        Some(Self { cues, rows })
    }
}

impl PassageModel {
    /// Fit independent relevance scores by logistic loss. Average each
    /// query's gradient before the AdaGrad update so a large meeting
    /// does not count as hundreds of separate questions.
    pub fn fit(examples: &[PassageExample], passes: usize) -> Option<Self> {
        let cues = examples.first()?.cues;
        if passes == 0 || examples.iter().any(|e| e.cues != cues) {
            return None;
        }
        let mut weights = [0.0; WIDTH];
        let mut squared = [1.0; WIDTH];
        for _ in 0..passes {
            for example in examples {
                let mut gradient = [0.0; WIDTH];
                for (row, accepted) in &example.rows {
                    let p = 1.0 / (1.0 + (-logit(row, &weights)).exp());
                    let error = p - f64::from(u8::from(*accepted));
                    for (g, x) in gradient.iter_mut().zip(row) {
                        *g += x * error;
                    }
                }
                for (i, delta) in gradient.into_iter().enumerate() {
                    let g = delta / example.rows.len() as f64;
                    squared[i] += g * g;
                    weights[i] -= 0.15 * g / squared[i].sqrt();
                }
            }
        }
        for v in &mut weights {
            *v = f64::from((*v * SCALE).round() as i16) / SCALE;
        }
        Some(Self { cues, weights })
    }
}
