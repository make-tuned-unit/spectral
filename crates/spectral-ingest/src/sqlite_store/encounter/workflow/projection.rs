//! Compare an observed prefix to a combination of earlier prefixes.
//!
//! Rows of X are cases at ONE decision point. Find the signed weights u
//! minimizing ||X' u - x||² + ||u||² for the current observations x. A
//! recorded branch's projection is the sum of u over its actual cases.
//! This is ridge regression on historical next-step indicators. Include
//! unfinished cases as a separate indicator. No future observation enters X.
//!
//! With A = I + XX', k = Xx and indicator matrix Y, symmetry gives
//! Y' (A^-1 k) = (A^-1 Y)' k. For a small action inventory we can precompute
//! the latter once. A detailed explanation always solves the former.
//! Multiplication uses sparse postings. Never build a cases x cases matrix.

use super::{features::Features, Endings, Prefix};
use std::collections::HashMap;

const PRIOR: f64 = 0.04;
const PATH: f64 = 0.25;
const IMMEDIATE: f64 = 0.25;
// Bounded extra storage per case even when every action is unique.
// Wider inventories use the same equation with a single right-hand side.
const CACHE_WIDTH: usize = 32;
const BATCH: usize = 4;

pub(super) fn overlap(text: f64, alignment: f64, immediate: bool) -> f64 {
    PRIOR + text + PATH * (alignment - 1.0) + if immediate { IMMEDIATE } else { 0.0 }
}

struct Shared {
    ids: Vec<u32>,
    scale: f64,
}

pub(super) struct Projection {
    extra: Vec<Shared>,
    cached: Option<Vec<f64>>,
}

impl Projection {
    pub(super) fn build(
        features: &Features,
        prefix: &Prefix,
        book: Option<&Endings>,
    ) -> Option<Self> {
        let n = prefix.cases.len();
        let finished = prefix.groups.iter().map(|g| g.1).sum::<usize>();
        let width = prefix.groups.len() + usize::from(finished < n);
        if width < 2 {
            return None;
        }
        let extra = extra_columns(prefix, book);
        let cached = if width <= CACHE_WIDTH {
            let op = Operator::new(features, &extra, n);
            Some(op.cache(prefix, width))
        } else {
            None
        };
        Some(Self { extra, cached })
    }

    pub(super) fn coefficients(&self, features: &Features, query: &[f64]) -> Vec<f64> {
        let op = Operator::new(features, &self.extra, query.len());
        op.solve(query.iter().map(|&x| [x]).collect())
            .into_iter()
            .map(|[x]| x)
            .collect()
    }

    /// The final slot is for unfinished episodes, including when empty.
    pub(super) fn sums(&self, features: &Features, prefix: &Prefix, query: &[f64]) -> Vec<f64> {
        let groups = prefix.groups.len();
        let mut totals = vec![0.0; groups + 1];
        if let Some(table) = &self.cached {
            let width = table.len() / query.len();
            for (&x, weights) in query.iter().zip(table.chunks_exact(width)) {
                for (s, &w) in totals.iter_mut().zip(weights) {
                    *s += x * w;
                }
            }
        } else {
            for (case, value) in prefix.cases.iter().zip(self.coefficients(features, query)) {
                totals[case.branch.unwrap_or(groups)] += value;
            }
        }
        totals
    }
}

/// A common ending of length d has additional similarity 1 - 1/d.
/// Factor this as shared suffixes with increments 1/(j(j+1)), plus
/// one common-start marker for a match all the way back to the start.
/// A reversed trie avoids copying the suffix at every prefix length.
fn extra_columns(prefix: &Prefix, book: Option<&Endings>) -> Vec<Shared> {
    let mut output = vec![Shared {
        ids: Vec::new(),
        scale: IMMEDIATE,
    }];
    let mut children = HashMap::new();
    for (i, case) in prefix.cases.iter().enumerate() {
        if case.immediate {
            output[0].ids.push(i as u32);
        }
        let Some(book) = book else { continue };
        let path = &book.paths[case.episode][..case.depth];
        if path.is_empty() {
            continue;
        }
        // The latest action already matches. None stands for the start.
        let mut parent = 0;
        for (j, edge) in path
            .iter()
            .rev()
            .skip(1)
            .copied()
            .map(Some)
            .chain(std::iter::once(None))
            .enumerate()
        {
            parent = *children.entry((parent, edge)).or_insert_with(|| {
                let d = (j + 1) as f64;
                output.push(Shared {
                    ids: Vec::new(),
                    scale: PATH / (d * (d + 1.0)),
                });
                output.len() - 1
            });
            output[parent].ids.push(i as u32);
        }
    }
    output
}

struct Operator<'a> {
    diagonal: Vec<f64>,
    columns: Vec<(&'a [u32], &'a [f64])>,
    extra: &'a [Shared],
}

impl<'a> Operator<'a> {
    fn new(features: &'a Features, extra: &'a [Shared], n: usize) -> Self {
        let mut diagonal = vec![1.0; n];
        let mut columns = Vec::new();
        for (ids, weights) in features.postings() {
            // A clue in only one case contributes exactly one diagonal
            // term. Retain its full effect without revisiting it per step.
            if let [id] = ids {
                diagonal[*id as usize] += weights[0] * weights[0];
            } else {
                columns.push((ids, weights));
            }
        }
        Self {
            diagonal,
            columns,
            extra,
        }
    }

    // Right-hand sides are independent. Keep each reduction in canonical
    // order and parallelize only the larger, repeated walks over postings.
    // One build at a time may borrow two extra threads. A concurrent brain,
    // a small machine or a failed spawn still gets the identical solution.
    fn cache(&self, prefix: &Prefix, width: usize) -> Vec<f64> {
        static PARALLEL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        if prefix.cases.len() >= 256 && width > BATCH {
            if let Ok(_lease) = PARALLEL.try_lock() {
                let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(3));
                return self.fit_columns(prefix, width, workers);
            }
        }
        self.fit_columns(prefix, width, 1)
    }

    fn fit_columns(&self, prefix: &Prefix, width: usize, workers: usize) -> Vec<f64> {
        let n = prefix.cases.len();
        let fit = |start: usize| {
            let mut rhs = vec![[0.0; BATCH]; n];
            for (row, case) in rhs.iter_mut().zip(&prefix.cases) {
                let id = case.branch.unwrap_or(width - 1);
                if (start..start + BATCH).contains(&id) {
                    row[id - start] = 1.0;
                }
            }
            self.solve(rhs)
        };
        let mut table = vec![0.0; n * width];
        let mut write = |start: usize, solution: Vec<[f64; BATCH]>| {
            let used = BATCH.min(width - start);
            for (row, values) in table.chunks_exact_mut(width).zip(solution) {
                row[start..start + used].copy_from_slice(&values[..used]);
            }
        };

        // Join before starting another group to bound both threads and
        // solver scratch. The calling thread always computes the first batch.
        let stride = BATCH * workers;
        for start in (0..width).step_by(stride) {
            let end = width.min(start + stride);
            if start + BATCH >= end {
                write(start, fit(start));
                continue;
            }
            std::thread::scope(|scope| {
                let jobs = (start + BATCH..end)
                    .step_by(BATCH)
                    .map(|col| {
                        let compute = &fit;
                        let job =
                            std::thread::Builder::new().spawn_scoped(scope, move || compute(col));
                        (col, job)
                    })
                    .collect::<Vec<_>>();
                write(start, fit(start));
                for (col, job) in jobs {
                    let result = match job {
                        Ok(handle) => handle.join().expect("workflow projection worker"),
                        Err(_) => fit(col),
                    };
                    write(col, result);
                }
            });
        }
        table
    }

    fn apply<const W: usize>(&self, x: &[[f64; W]], out: &mut [[f64; W]]) {
        let mut base = [0.0; W];
        for row in x {
            add(&mut base, row, PRIOR);
        }
        for ((dst, src), &scale) in out.iter_mut().zip(x).zip(&self.diagonal) {
            *dst = base;
            add(dst, src, scale);
        }
        for &(ids, weights) in &self.columns {
            let mut total = [0.0; W];
            for (&id, &weight) in ids.iter().zip(weights) {
                add(&mut total, &x[id as usize], weight);
            }
            for (&id, &weight) in ids.iter().zip(weights) {
                add(&mut out[id as usize], &total, weight);
            }
        }
        for feature in self.extra {
            let mut total = [0.0; W];
            for &id in &feature.ids {
                add(&mut total, &x[id as usize], 1.0);
            }
            for &id in &feature.ids {
                add(&mut out[id as usize], &total, feature.scale);
            }
        }
    }

    /// Independent conjugate gradient solves share one walk over the
    /// postings. I + XX' is positive definite with smallest eigenvalue
    /// at least one. The residual norm also bounds the solution error.
    fn solve<const W: usize>(&self, mut residual: Vec<[f64; W]>) -> Vec<[f64; W]> {
        let n = residual.len();
        let mut solution = vec![[0.0; W]; n];
        let mut direction = residual.clone();
        let mut product = vec![[0.0; W]; n];
        let mut norm = dots(&residual, &residual);
        let bound = norm.map(|v| v * 1e-24);
        // The trace bounds the largest eigenvalue of XX'. Use a generous
        // finite iteration limit in addition to the convergence check.
        let limit = (32.0 * (1.0 + 1.54 * n as f64).sqrt()).ceil() as usize;
        for _ in 0..limit {
            if (0..W).all(|j| norm[j] <= bound[j]) {
                break;
            }
            self.apply(&direction, &mut product);
            let denom = dots(&direction, &product);
            let step: [f64; W] = std::array::from_fn(|j| {
                if norm[j] > bound[j] {
                    norm[j] / denom[j]
                } else {
                    0.0
                }
            });
            let mut next = [0.0; W];
            for i in 0..n {
                for j in 0..W {
                    solution[i][j] += step[j] * direction[i][j];
                    residual[i][j] -= step[j] * product[i][j];
                    next[j] += residual[i][j] * residual[i][j];
                }
            }
            let change: [f64; W] = std::array::from_fn(|j| {
                if next[j] > bound[j] {
                    next[j] / norm[j]
                } else {
                    0.0
                }
            });
            for (p, r) in direction.iter_mut().zip(&residual) {
                for j in 0..W {
                    p[j] = r[j] + change[j] * p[j];
                }
            }
            norm = next;
        }
        solution
    }
}

#[inline]
fn add<const W: usize>(dst: &mut [f64; W], row: &[f64; W], scale: f64) {
    for j in 0..W {
        dst[j] += row[j] * scale;
    }
}

fn dots<const W: usize>(a: &[[f64; W]], b: &[[f64; W]]) -> [f64; W] {
    let mut out = [0.0; W];
    for (a, b) in a.iter().zip(b) {
        for j in 0..W {
            out[j] += a[j] * b[j];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{features::Builder, Case, Observations, WorkflowRanking};
    use super::*;

    // Independent dense elimination, for tiny strictly positive definite
    // matrices. The deployed index never needs a quadratic allocation.
    #[allow(clippy::needless_range_loop)] // Row and column numbers are the algorithm.
    fn eliminate(mut matrix: Vec<Vec<f64>>, mut values: Vec<f64>) -> Vec<f64> {
        let n = matrix.len();
        for i in 0..n {
            assert!(matrix[i][i] >= 1.0 - 1e-12);
            for j in i + 1..n {
                let factor = matrix[j][i] / matrix[i][i];
                for k in i..n {
                    matrix[j][k] -= factor * matrix[i][k];
                }
                values[j] -= factor * values[i];
            }
        }
        for i in (0..n).rev() {
            for j in i + 1..n {
                values[i] -= matrix[i][j] * values[j];
            }
            values[i] /= matrix[i][i];
        }
        values
    }

    fn row(i: usize) -> Observations {
        let mut obs = Observations::default();
        // Mix shared, repeated, and one-off features.
        let j = i as u32;
        obs.observe([2, j % 3 + 1, 4, j + 8].into_iter());
        obs.advance();
        if i % 3 != 1 {
            obs.observe([j % 6 + 1, 3, 3].into_iter());
        }
        obs.path = (0..i % 7).map(|p| (p + i) % 3).chain([8]).collect();
        obs
    }

    fn gram(features: &Features, cases: &[Observations], query: &Observations) -> Vec<f64> {
        let mut dot = features.similarities(query);
        for (x, r) in dot.iter_mut().zip(cases) {
            let shared = r
                .path
                .iter()
                .rev()
                .zip(query.path.iter().rev())
                .take_while(|(a, b)| a == b)
                .count()
                + usize::from(r.path == query.path);
            *x += 0.04 + 0.25 * (1.0 - 1.0 / shared as f64);
            if r.after_action && query.after_action {
                *x += 0.25;
            }
        }
        dot
    }

    #[test]
    fn independent_batches_and_concurrent_builds_keep_every_weight_bit() {
        let n = 311;
        let width = 19;
        let mut builder = Builder::default();
        let mut prefix = Prefix {
            groups: vec![(0, 0); width - 1],
            ..Default::default()
        };
        for i in 0..n {
            let obs = row(i);
            let branch = (i % width != width - 1).then_some(i % width);
            if let Some(g) = branch {
                prefix.groups[g].1 += 1;
            }
            prefix.cases.push(Case {
                episode: i,
                offset: 0,
                branch,
                depth: 0,
                immediate: obs.after_action,
            });
            builder.add(&obs, i);
        }
        let features = builder
            .finish(
                &prefix,
                &(0..512).collect::<Vec<_>>(),
                WorkflowRanking::Projected,
            )
            .unwrap();
        let extra = extra_columns(&prefix, None);
        let op = Operator::new(&features, &extra, n);
        let bits = |v: Vec<f64>| v.into_iter().map(f64::to_bits).collect::<Vec<_>>();
        let serial = bits(op.fit_columns(&prefix, width, 1));
        for workers in [2, 3] {
            assert_eq!(bits(op.fit_columns(&prefix, width, workers)), serial);
        }
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let fit = Projection::build(&features, &prefix, None).unwrap();
                    assert_eq!(bits(fit.cached.unwrap()), serial);
                });
            }
        });
    }

    #[test]
    fn cached_and_single_projections_match_dense_reconstruction() {
        let n = 89;
        let cases: Vec<_> = (0..n).map(row).collect();
        for width in [2, 3, 5, 17, 31, 32, 33, 79] {
            let mut book = Endings::default();
            let mut prefix = Prefix {
                groups: vec![(0, 0); width - 1],
                ..Prefix::default()
            };
            let mut builder = Builder::default();
            for (i, obs) in cases.iter().enumerate() {
                let branch = (i % width + 1 < width).then_some(i % width);
                if let Some(g) = branch {
                    prefix.groups[g].1 += 1;
                }
                prefix.cases.push(Case {
                    episode: i,
                    offset: 0,
                    branch,
                    depth: obs.path.len(),
                    immediate: obs.after_action,
                });
                // Later actions exist but cannot contribute to this offset.
                let mut path = obs.path.clone();
                path.extend([i, i + 1]);
                book.paths.push(path);
                builder.add(obs, i);
            }
            let order: Vec<u32> = (0..128).collect();
            let f = builder
                .finish(&prefix, &order, WorkflowRanking::Projected)
                .unwrap();
            let projection = Projection::build(&f, &prefix, Some(&book)).unwrap();
            assert_eq!(projection.cached.is_some(), width <= CACHE_WIDTH);
            let matrix: Vec<_> = cases
                .iter()
                .enumerate()
                .map(|(i, obs)| {
                    let mut v = gram(&f, &cases, obs);
                    v[i] += 1.0;
                    v
                })
                .collect();
            for q in [0, 1, 24, 67, 99] {
                let k = gram(&f, &cases, &row(q));
                let exact = eliminate(matrix.clone(), k.clone());
                let mut group = vec![0.; width];
                let signed = projection.coefficients(&f, &k);
                for (i, &v) in exact.iter().enumerate() {
                    assert!((v - signed[i]).abs() < 1e-9, "case {i} of {width}");
                    group[i % width] += v;
                }
                let actual = projection.sums(&f, &prefix, &k);
                assert_eq!(actual.len(), width);
                for (&x, y) in actual.iter().zip(group) {
                    assert!((x - y).abs() < 1e-9, "groups {width}, {x} vs {y}");
                }
            }
        }
    }
}
