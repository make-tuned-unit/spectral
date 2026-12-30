//! Context retrieval within one exact action prefix. Compact, sorted
//! postings keep the cost of rare features independent of the vocabulary.
use super::{Feature, Field, Observations, Prefix, WorkflowCue, WorkflowRanking};
use anyhow::{Context, Result};

#[derive(Default)]
pub(super) struct Builder(Vec<Entry>);

struct Entry {
    key: Feature,
    case: u32,
    tf: f64,
}

struct Column {
    key: Feature,
    // The previous column gives the beginning (or zero for the first).
    end: u32,
    idf: f64,
}

// Offsets increase with feature order. Keep counts only when at least 32
// postings amortize each counter. A cue can have many possible continuations.
const MIN_FREQUENT: usize = 64;
struct Following {
    end: u32,
    counts: Box<[u32]>,
}

pub(super) struct Features {
    frequent: Box<[Following]>,
    columns: Vec<Column>,
    cases: Vec<u32>,
    weights: Vec<f64>,
    case_count: usize,
}

impl Builder {
    pub(super) fn add(&mut self, observed: &Observations, case: usize) {
        // At most one case per episode per prefix. Episode count is checked
        // before indexing. The entries are sorted after all runs are read.
        observed.visit(|key, tf| {
            self.0.push(Entry {
                key,
                tf,
                case: case as u32,
            })
        });
    }

    pub(super) fn finish(
        mut self,
        prefix: &Prefix,
        order: &[u32],
        ranking: WorkflowRanking,
    ) -> Result<Features> {
        let case_count = prefix.cases.len();
        let mut contrast = (ranking != WorkflowRanking::Overlap).then(|| Contrast::new(prefix));
        let n = self.0.len();
        u32::try_from(n).context("too many workflow postings at one prefix")?;
        // Vocabulary insertion order includes later steps. Reduce only in
        // canonical text order, so changing a later observation cannot change
        // even a floating-point tie in an earlier comparison.
        for entry in &mut self.0 {
            let Feature(field, a, b) = entry.key;
            entry.key = Feature(field, order[a as usize], order[b as usize]);
        }
        self.0.sort_unstable_by_key(|e| (e.key, e.case));
        let mut columns = Vec::new();
        let mut frequent = Vec::new();
        let mut cases = Vec::with_capacity(n);
        let mut weights = Vec::with_capacity(n);
        let mut norm = vec![0.0_f64; case_count];
        let mut start = 0;
        while start < n {
            let key = self.0[start].key;
            let mut end = start + 1;
            while end < n && self.0[end].key == key {
                end += 1;
            }
            let mut idf = 1.0 + ((1 + case_count) as f64 / (1 + end - start) as f64).ln();
            if let Some(ref mut contrast) = contrast {
                let factor = contrast.factor(prefix, &self.0[start..end]);
                // An immediately following action is a single structural
                // observation, compared alongside many word features.
                let boundary = if key.0 == Field::Immediate { 5.0 } else { 1.0 };
                idf *= (factor * boundary).sqrt();
            }
            let groups = prefix.groups.len();
            let len = end - start;
            if len >= MIN_FREQUENT && groups > 0 && groups <= len / 32 {
                let mut counts = vec![0u32; groups];
                for entry in &self.0[start..end] {
                    if let Some(branch) = prefix.cases[entry.case as usize].branch {
                        counts[branch] += 1;
                    }
                }
                frequent.push(Following {
                    end: end as u32,
                    counts: counts.into_boxed_slice(),
                });
            }
            columns.push(Column {
                key,
                end: end as u32,
                idf,
            });
            for e in &self.0[start..end] {
                let value = e.tf * idf;
                norm[e.case as usize] += value * value;
                cases.push(e.case);
                weights.push(value);
            }
            start = end;
        }
        for v in &mut norm {
            *v = v.sqrt();
        }
        for (&case, v) in cases.iter().zip(&mut weights) {
            *v /= norm[case as usize];
        }
        columns.shrink_to_fit();
        Ok(Features {
            frequent: frequent.into_boxed_slice(),
            columns,
            cases,
            weights,
            case_count,
        })
    }
}

// For each observed feature, compare the distribution q of what
// followed it with the distribution p across ALL eligible episodes,
// including those with no recorded next step. Triangular discrimination
// sum((p-q)^2/(p+q)) == 2 - 4*sum(p*q/(p+q)) costs only the nonzero
// groups. Discount sparse clues with ten observations of prior weight.
// The floor preserves ordinary overlap when the feature separates nothing.
struct Contrast {
    base: Vec<usize>,
    observed: Vec<usize>,
    touched: Vec<usize>,
}

impl Contrast {
    fn new(prefix: &Prefix) -> Self {
        let mut base: Vec<_> = prefix.groups.iter().map(|g| g.1).collect();
        base.push(prefix.cases.len() - base.iter().sum::<usize>());
        Self {
            observed: vec![0; base.len()],
            touched: Vec::new(),
            base,
        }
    }

    fn factor(&mut self, prefix: &Prefix, rows: &[Entry]) -> f64 {
        for row in rows {
            let group = prefix.cases[row.case as usize]
                .branch
                .unwrap_or(prefix.groups.len());
            if self.observed[group] == 0 {
                self.touched.push(group);
            }
            self.observed[group] += 1;
        }
        let n = prefix.cases.len() as f64;
        let d = rows.len() as f64;
        let mut common = 0.0;
        // Cases within each feature are in canonical episode order.
        for i in self.touched.drain(..) {
            let p = self.base[i] as f64 / n;
            let q = std::mem::take(&mut self.observed[i]) as f64 / d;
            common += p * q / (p + q);
        }
        0.01 + (2.0 - 4.0 * common).max(0.0) * d / (d + 10.0)
    }
}

impl Features {
    pub(super) fn postings(&self) -> impl Iterator<Item = (&[u32], &[f64])> {
        let mut start = 0;
        self.columns.iter().map(move |c| {
            let end = c.end as usize;
            let slice = (&self.cases[start..end], &self.weights[start..end]);
            start = end;
            slice
        })
    }

    fn visit_query(
        &self,
        observed: &Observations,
        mut visit: impl FnMut(Feature, std::ops::Range<usize>, f64),
    ) {
        let mut query = Vec::new();
        observed.visit(|key, tf| {
            if let Ok(pos) = self.columns.binary_search_by_key(&key, |c| c.key) {
                query.push((pos, self.columns[pos].idf * tf));
            }
        });
        query.sort_unstable_by_key(|&(pos, _)| pos);
        let norm = query.iter().map(|(_, v)| v * v).sum::<f64>().sqrt();
        for (pos, weight) in query {
            let start = if pos == 0 {
                0
            } else {
                self.columns[pos - 1].end as usize
            };
            let column = &self.columns[pos];
            visit(column.key, start..column.end as usize, weight / norm);
        }
    }

    pub(super) fn similarities(&self, observed: &Observations) -> Vec<f64> {
        let mut scores = vec![0.0_f64; self.case_count];
        self.visit_query(observed, |_, range, q| {
            for (&id, &value) in self.cases[range.clone()].iter().zip(&self.weights[range]) {
                scores[id as usize] += q * value;
            }
        });
        scores
    }

    fn following(&self, prefix: &Prefix, end: usize, cases: &[u32], group: Option<usize>) -> usize {
        if cases.len() >= MIN_FREQUENT {
            if let Some(branch) = group {
                if let Ok(i) = self
                    .frequent
                    .binary_search_by_key(&(end as u32), |row| row.end)
                {
                    return self.frequent[i].counts[branch] as usize;
                }
            }
        }
        cases
            .iter()
            .filter(|&&id| prefix.cases[id as usize].branch == group)
            .count()
    }

    pub(super) fn explain(
        &self,
        observed: &Observations,
        prefix: &Prefix,
        case: usize,
        words: &[std::sync::Arc<str>],
    ) -> Vec<WorkflowCue> {
        let mut cues = Vec::new();
        let group = prefix.cases[case].branch;
        self.visit_query(observed, |Feature(field, a, b), range, q| {
            let cases = &self.cases[range.clone()];
            let Ok(slot) = cases.binary_search(&(case as u32)) else {
                return;
            };
            let following = self.following(prefix, range.end, cases, group);
            let terms = [a, b]
                .into_iter()
                .filter(|&id| id != 0)
                .map(|id| words[id as usize - 1].to_string())
                .collect();
            cues.push(WorkflowCue {
                field,
                terms,
                episodes: cases.len(),
                following,
                contribution: q * self.weights[range.start + slot],
            });
        });
        cues.sort_by(|a, b| b.contribution.total_cmp(&a.contribution));
        cues
    }
}
