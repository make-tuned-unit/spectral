//! Independent supervised baseline. Multinomial logistic regression on
//! conditional action history and three TF-IDF fields. Fit exclusively on
//! historical decisions, using a fixed training schedule and shuffles.
use super::{elapsed, sparse, Prediction, Samples};
use anyhow::{ensure, Result};
use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

// The published training inventory fits in 32 lanes. Higher lanes stay zero.
pub(super) const WIDTH: usize = 32;
type Row = Vec<(u32, f32)>;
type Weights = [f32; WIDTH];
const EPOCHS: usize = 24;
const C: f32 = 4.0;

fn text_fields(
    tokens: &[Vec<u32>],
    rows: &mut [Row],
    n: usize,
    offset: &mut u32,
    scale: f64,
) -> Result<()> {
    let mut df = HashMap::<u64, usize>::new();
    for words in &tokens[..n] {
        let mut keys: Vec<_> = sparse::features(words).collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            *df.entry(key).or_default() += 1;
        }
    }
    let mut kept: Vec<_> = df.into_iter().filter(|&(_, count)| count >= 2).collect();
    kept.sort_unstable();
    let mut vocab = HashMap::with_capacity(kept.len());
    for (key, count) in kept {
        let idf = 1.0 + ((n as f64 + 1.0) / (count as f64 + 1.0)).ln();
        vocab.insert(key, (*offset, idf));
        *offset = offset
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("too many features"))?;
    }
    let mut ids = Vec::new();
    for (words, row) in tokens.iter().zip(rows) {
        ids.clear();
        ids.extend(sparse::features(words).filter_map(|k| vocab.get(&k).copied()));
        ids.sort_unstable_by_key(|&(id, _)| id);
        let start = row.len();
        let mut i = 0;
        let mut norm = 0.0;
        while i < ids.len() {
            let (id, idf) = ids[i];
            let mut j = i + 1;
            while j < ids.len() && ids[j].0 == id {
                j += 1;
            }
            let weight = (1.0 + ((j - i) as f64).ln()) * idf;
            norm += weight * weight;
            row.push((id, weight as f32));
            i = j;
        }
        if norm > 0.0 {
            let factor = (scale / norm.sqrt()) as f32;
            for (_, value) in &mut row[start..] {
                *value *= factor;
            }
        }
    }
    Ok(())
}

fn features(samples: &Samples, tokens: &[Vec<u32>]) -> Result<(Vec<Row>, usize)> {
    let n = samples.labels.len();
    let mut rows = vec![Vec::new(); samples.fields.len()];
    let mut offset = 0;
    text_fields(tokens, &mut rows, n, &mut offset, 1.0)?;
    let recent: Vec<_> = samples.fields.iter().map(|c| c.recent.join("\n")).collect();
    text_fields(
        &sparse::tokenize(recent.iter().map(String::as_str))?,
        &mut rows,
        n,
        &mut offset,
        1.0,
    )?;
    text_fields(
        &sparse::tokenize(samples.fields.iter().map(|c| c.last.as_str()))?,
        &mut rows,
        n,
        &mut offset,
        0.75,
    )?;
    let mut ids = HashMap::new();
    for (i, (row, item)) in rows.iter_mut().zip(&samples.fields).enumerate() {
        for (key, scale) in [
            ((0, &[][..], 0), 0.35),
            ((1, item.prefix.as_slice(), 0), 1.0),
            (
                (2, &item.prefix[item.prefix.len().saturating_sub(1)..], 0),
                0.75,
            ),
            ((3, &[][..], item.prefix.len()), 0.35),
            ((4, &[][..], usize::from(item.immediate)), 0.5),
        ] {
            if i < n && !ids.contains_key(&key) {
                ids.insert(key, offset);
                offset += 1;
            }
            if let Some(&id) = ids.get(&key) {
                row.push((id, scale));
            }
        }
    }
    Ok((rows, offset as usize))
}

pub(super) fn probabilities(w: &[Weights], scale: f32, row: &Row, classes: usize) -> Weights {
    let mut logits = [0.0f32; WIDTH];
    for &(j, x) in row {
        let weights = &w[j as usize];
        for i in 0..WIDTH {
            logits[i] += weights[i] * x;
        }
    }
    let max = logits[..classes]
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    for v in &mut logits[..classes] {
        *v = ((*v - max) * scale).exp();
        sum += *v;
    }
    for v in &mut logits[..classes] {
        *v /= sum;
    }
    logits
}

pub(super) fn fit(
    rows: &[Row],
    labels: &[usize],
    classes: usize,
    width: usize,
) -> Result<Vec<Weights>> {
    ensure!(!labels.is_empty() && classes > 0 && classes <= WIDTH && rows.len() == labels.len());
    let mut weights = vec![[0.0; WIDTH]; width];
    let mut average = vec![[0.0; WIDTH]; width];
    let mut indices: Vec<_> = (0..labels.len()).collect();
    let mut seed = 7907u64;
    let lambda = 1.0 / (C * indices.len() as f32);
    // Lazy L2 decay scales every coefficient, even unused ones. Fold the
    // factor into the table each epoch, then average the last four epochs.
    for epoch in 0..EPOCHS {
        for i in (1..indices.len()).rev() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            indices.swap(i, ((seed >> 32) as usize) % (i + 1));
        }
        let eta = 0.35 / (1.0 + 0.14 * epoch as f32);
        let mut scale = 1.0;
        let mut loss = 0.0;
        for &i in &indices {
            let mut gradient = probabilities(&weights, scale, &rows[i], classes);
            loss -= f64::from(gradient[labels[i]]).max(1e-35).ln();
            gradient[labels[i]] -= 1.0;
            scale *= 1.0 - eta * lambda;
            let rate = eta / scale;
            for &(j, x) in &rows[i] {
                let factor = rate * x;
                let w = &mut weights[j as usize];
                for c in 0..WIDTH {
                    w[c] -= gradient[c] * factor;
                }
            }
        }
        ensure!(loss.is_finite(), "invalid training loss");
        if epoch == 0 || epoch + 1 == EPOCHS {
            eprintln!(
                "logistic epoch {} online training loss {:.5}",
                epoch + 1,
                loss / labels.len() as f64
            );
        }
        for (w, a) in weights.iter_mut().zip(&mut average) {
            for j in 0..WIDTH {
                w[j] *= scale;
                if epoch >= EPOCHS - 4 {
                    a[j] += w[j] * 0.25;
                }
            }
        }
    }
    Ok(average)
}

pub(super) fn predict(
    samples: &Samples,
    tokens: &[Vec<u32>],
    predictions: &mut [Prediction],
) -> Result<()> {
    let start = Instant::now();
    let n = samples.labels.len();
    let classes = samples.names.len();
    let (rows, width) = features(samples, tokens)?;
    let model = fit(&rows[..n], &samples.labels, classes, width)?;
    elapsed("supervised control fit", start);
    let mut possible = HashMap::new();
    for (item, &label) in samples.fields.iter().zip(&samples.labels) {
        possible
            .entry(&item.prefix)
            .or_insert_with(BTreeSet::new)
            .insert(label);
    }
    for (i, prediction) in predictions.iter_mut().enumerate() {
        let probs = probabilities(&model, 1.0, &rows[n + i], classes);
        let mut votes: Vec<_> = probs[..classes].iter().map(|&v| f64::from(v)).collect();
        prediction.record("logistic", samples.ranked(&votes))?;
        if let Some(allowed) = possible.get(&samples.fields[n + i].prefix) {
            for (id, vote) in votes.iter_mut().enumerate() {
                if !allowed.contains(&id) {
                    *vote = 0.0;
                }
            }
        }
        prediction.record("logistic_prefix", samples.ranked(&votes))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervised_control_separates_classes_and_normalizes() -> Result<()> {
        let rows: Vec<_> = (0..120).map(|i| vec![(i % 2, 1.0), (2, 0.5)]).collect();
        let labels: Vec<_> = (0..120).map(|i| i % 2).collect();
        let w = fit(&rows, &labels, 2, 3)?;
        for i in 0..2 {
            let p = probabilities(&w, 1.0, &rows[i], 2);
            assert!(p[i] > 0.96);
            assert!((p[0] + p[1] - 1.0).abs() < 1e-6);
            assert_eq!(p[2], 0.0);
        }
        Ok(())
    }
}
