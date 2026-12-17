//! Fit structural weights from explicitly reviewed examples. Nothing here
//! reads from or writes to a brain.
use super::{
    length_bin, spans, Alignment, Features, Selection, SpanModel, BOUNDARY, FORMS, LENGTH, LENGTHS,
    SCALE, WIDTH,
};
use crate::quotation::DialogueLine;

/// One training example. Stores only categorical features and the
/// accepted positions in this statement, without retaining the text.
pub struct SpanExample {
    alignment: Alignment,
    features: Features,
    accepted: Vec<Selection>,
}

impl SpanExample {
    /// Multiple correct intervals receive equal total weight per example.
    pub fn new(question: &str, line: DialogueLine<'_>, selections: &[Selection]) -> Option<Self> {
        Self::with_alignment(question, line, selections, Alignment::Recognition)
    }

    /// All examples in a training run must use the same alignment.
    pub fn with_alignment(
        question: &str,
        line: DialogueLine<'_>,
        selections: &[Selection],
        alignment: Alignment,
    ) -> Option<Self> {
        if selections.is_empty() {
            return None;
        }
        let features = Features::new(question, line, alignment)?;
        let mut accepted = Vec::new();
        for &selection in selections {
            selection.resolve(line)?;
            if !accepted.contains(&selection) {
                accepted.push(selection);
            }
        }
        Some(Self {
            alignment,
            features,
            accepted,
        })
    }

    // The derivative for a start boundary is the sum of all interval
    // residuals starting there. Accumulate once before visiting its cues.
    fn gradient(&self, weights: &[f64], grad: &mut [f64]) {
        let x = &self.features;
        let (mut speaker, start, end, length) = x.scores(weights);
        let n = start.len() - 1;
        let mut max = speaker;
        for (i, j) in spans(n) {
            max = max.max(start[i] + end[j] + length[length_bin(j - i)]);
        }
        let mut left = vec![0.0; n + 1];
        let mut right = vec![0.0; n + 1];
        let mut bins = [0.0; LENGTHS];
        speaker = (speaker - max).exp();
        let mut total = speaker;
        for (i, j) in spans(n) {
            let bin = length_bin(j - i);
            let weight = (start[i] + end[j] + length[bin] - max).exp();
            total += weight;
            left[i] += weight;
            right[j] += weight;
            bins[bin] += weight;
        }
        speaker /= total;
        for v in left.iter_mut().chain(&mut right).chain(&mut bins) {
            *v /= total;
        }
        let share = 1.0 / self.accepted.len() as f64;
        for &answer in &self.accepted {
            match answer {
                Selection::Speaker => speaker -= share,
                Selection::Words { first, last } => {
                    left[first - 1] -= share;
                    right[last] -= share;
                    bins[length_bin(last - first + 1)] -= share;
                }
            }
        }
        grad.fill(0.0);
        for &k in &x.speaker {
            grad[k] = speaker;
        }
        for (i, edge) in x.edges.iter().enumerate() {
            for &k in edge {
                grad[k] += left[i];
                grad[BOUNDARY + k] += right[i];
            }
        }
        grad[LENGTH..LENGTH + LENGTHS].copy_from_slice(&bins);
    }
}

impl SpanModel {
    /// Fit a conditional distribution over the speaker and possible spans
    /// using AdaGrad. Pass only reviewed statements that contain an answer.
    /// Training order is fixed and no initial weights are reused.
    pub fn fit(examples: &[SpanExample], epochs: usize) -> Option<Self> {
        let alignment = examples.first()?.alignment;
        if epochs == 0 || examples.iter().any(|v| v.alignment != alignment) {
            return None;
        }
        let mut weights = vec![0.0; FORMS * WIDTH];
        let mut squared = vec![1.0; weights.len()];
        let mut grad = vec![0.0; WIDTH];
        for _ in 0..epochs {
            for x in examples {
                x.gradient(&weights, &mut grad);
                for (i, &g) in grad.iter().enumerate() {
                    if g == 0.0 {
                        continue;
                    }
                    for j in [i, x.features.row * WIDTH + i] {
                        squared[j] += g * g;
                        weights[j] -= 0.1 * g / squared[j].sqrt();
                    }
                }
            }
        }
        for v in &mut weights {
            *v = f64::from((*v * SCALE).round() as i16) / SCALE;
        }
        Some(Self { alignment, weights })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_matches_average_loss_for_multiple_accepted_answers() {
        let line = DialogueLine::parse("Kai: Kai met Leo .").unwrap();
        let sample = SpanExample::new(
            "Who met Leo?",
            line,
            &[Selection::Speaker, Selection::Words { first: 1, last: 1 }],
        )
        .unwrap();
        let mut w = (0..WIDTH * FORMS)
            .map(|i| (i % 13) as f64 * 0.01)
            .collect::<Vec<_>>();
        let loss = |weights: &[f64]| {
            let (speaker, left, right, len) = sample.features.scores(weights);
            let term = |i: usize, j: usize| left[i] + right[j] + len[length_bin(j - i)];
            let total = speaker.exp() + spans(4).map(|(i, j)| term(i, j).exp()).sum::<f64>();
            total.ln() - 0.5 * (speaker + term(0, 1))
        };
        let mut grad = vec![0.0; WIDTH];
        sample.gradient(&w, &mut grad);
        let h = 1e-5;
        for (i, expected) in grad.into_iter().enumerate() {
            let orig = w[i];
            w[i] = orig + h;
            let plus = loss(&w);
            w[i] = orig - h;
            let minus = loss(&w);
            w[i] = orig;
            assert!(
                ((plus - minus) / (2.0 * h) - expected).abs() < 1e-8,
                "parameter {i}"
            );
        }
    }
}
