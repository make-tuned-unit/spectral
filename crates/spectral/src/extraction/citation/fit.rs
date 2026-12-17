use super::{distribution, Candidate, CitationModel, Cues, Evidence, Row, SpanModel, SCALE, WIDTH};

/// A reviewed delivery, reduced to features and target shares. Train on
/// predictions from an extractor that did not train on this delivery.
pub struct CitationExample {
    form: usize,
    rows: Vec<Row>,
    target: Vec<f64>,
    cues: Cues,
}

impl CitationExample {
    /// List all accepted one-based citation numbers, or none for an
    /// unanswerable delivery. At least one readable candidate is required.
    pub fn new(
        question: &str,
        candidates: &[Candidate<'_>],
        spans: &SpanModel,
        cues: Cues,
        accepted: &[usize],
    ) -> Option<Self> {
        let e = Evidence::collect(question, candidates, spans, cues)?;
        let mut target = vec![0.0; e.lines.len()];
        for &n in accepted {
            let i = e.lines.iter().position(|l| l.number == n)?;
            target[i] = 1.0;
        }
        let sum = target.iter().sum::<f64>().max(1.0);
        for t in &mut target {
            *t /= sum;
        }
        Some(Self {
            form: e.form,
            rows: e.features(cues),
            target,
            cues,
        })
    }
}

impl CitationModel {
    /// Fit one listwise distribution per delivery using AdaGrad. One
    /// shared row and a smaller update per question form allow the data
    /// to distinguish quotations about people, places, time and reasons.
    pub fn fit(examples: &[CitationExample], epochs: usize) -> Option<Self> {
        let cues = examples.first()?.cues;
        if epochs == 0 || examples.iter().any(|x| x.cues != cues) {
            return None;
        }
        let mut weights = vec![0.0; WIDTH * super::super::FORMS];
        let mut squared = vec![1.0; weights.len()];
        for _ in 0..epochs {
            for ex in examples {
                let p = distribution(&weights, ex.form, &ex.rows);
                let mut grad = [0.0; WIDTH];
                for ((row, prob), target) in ex.rows.iter().zip(p).zip(&ex.target) {
                    for (g, v) in grad.iter_mut().zip(row) {
                        *g += (prob - target) * v;
                    }
                }
                for (k, g) in grad.into_iter().enumerate() {
                    for (i, rate) in [(k, 0.08), (ex.form * WIDTH + k, 0.04)] {
                        squared[i] += g * g;
                        weights[i] -= rate * g / squared[i].sqrt();
                    }
                }
            }
        }
        for w in &mut weights {
            *w = f64::from((*w * SCALE).round() as i16) / SCALE;
        }
        Some(Self { cues, weights })
    }
}
