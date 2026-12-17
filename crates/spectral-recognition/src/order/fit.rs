use super::{compare, OrderCues, OrderReview};
use serde::{Deserialize, Serialize};

// Each tree has seven binary tests and eight quantized leaf increments.
const SCALE: f64 = 4096.0;
const MAX_TREES: usize = 192;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tree {
    splits: [(u8, u8); 7],
    leaves: [i16; 8],
}

impl Tree {
    fn score(&self, row: &[u8]) -> i32 {
        let mut node = 0;
        for _ in 0..3 {
            let (feature, limit) = self.splits[node];
            node = 2 * node + 1 + usize::from(row[feature as usize] > limit);
        }
        i32::from(self.leaves[node - 7])
    }
}

/// Only counts and one judgment survive conversion. The original text
/// and its keys are never stored in a fitted model.
pub struct OrderExample {
    row: Vec<u8>,
    agrees: bool,
    cues: OrderCues,
}

impl OrderExample {
    pub fn new(prior: &str, observed: &str, agrees: bool, cues: OrderCues) -> Option<Self> {
        Some(Self {
            row: compare(prior, observed, cues)?.row,
            agrees,
            cues,
        })
    }
}

/// A bounded ensemble trained from labeled pairs. Applying this model
/// requires the two actual source texts, never just a fingerprint score.
#[derive(Clone, Debug, Serialize)]
pub struct OrderModel {
    version: u8,
    pub(super) cues: OrderCues,
    trees: Vec<Tree>,
}

#[derive(Clone, Copy, Default)]
struct Stats {
    gradient: f64,
    curvature: f64,
    n: usize,
}

impl Stats {
    fn add(&mut self, b: Self) {
        self.gradient += b.gradient;
        self.curvature += b.curvature;
        self.n += b.n;
    }
    fn gain(self) -> f64 {
        self.gradient.powi(2) / (self.curvature + 2.0)
    }
}

fn grow(
    node: usize,
    tree: &mut Tree,
    examples: &[OrderExample],
    stats: &[Stats],
    ids: &mut [usize],
) {
    let mut total = Stats::default();
    for &i in ids.iter() {
        total.add(stats[i]);
    }
    let leaf =
        ((total.gradient / (total.curvature + 2.0)).clamp(-3., 3.) * 0.12 * SCALE).round() as i16;
    if node >= 7 {
        tree.leaves[node - 7] = leaf;
        return;
    }
    let mut best = total.gain();
    let mut split = None;
    if ids.len() >= 32 {
        for f in 0..examples[0].row.len() {
            let mut bins = [Stats::default(); 256];
            for &i in ids.iter() {
                bins[examples[i].row[f] as usize].add(stats[i]);
            }
            let mut left = Stats::default();
            for (cut, &bin) in bins.iter().enumerate() {
                if bin.n == 0 {
                    continue;
                }
                left.add(bin);
                if left.n < 16 || total.n - left.n < 16 {
                    continue;
                }
                let right = Stats {
                    gradient: total.gradient - left.gradient,
                    curvature: total.curvature - left.curvature,
                    n: total.n - left.n,
                };
                let gain = left.gain() + right.gain();
                if gain > best {
                    best = gain;
                    split = Some((f, cut as u8));
                }
            }
        }
    }
    if let Some((f, cut)) = split {
        tree.splits[node] = (f as u8, cut);
        let mut l = 0;
        for j in 0..ids.len() {
            if examples[ids[j]].row[f] <= cut {
                ids.swap(l, j);
                l += 1;
            }
        }
        let (left, right) = ids.split_at_mut(l);
        grow(2 * node + 1, tree, examples, stats, left);
        grow(2 * node + 2, tree, examples, stats, right);
    } else {
        // An unsplit branch is constant, including on unseen inputs.
        let mut first = node;
        let mut last = node;
        while first < 7 {
            first = 2 * first + 1;
            last = 2 * last + 2;
        }
        tree.leaves[first - 7..=last - 7].fill(leaf);
    }
}

impl OrderModel {
    /// Fit depth-three trees to logistic residuals. One vote per pair.
    pub fn fit(examples: &[OrderExample], rounds: usize) -> Option<Self> {
        let cues = examples.first()?.cues;
        if !(1..=MAX_TREES).contains(&rounds)
            || examples.iter().any(|e| e.cues != cues)
            || !examples.iter().any(|e| e.agrees != examples[0].agrees)
        {
            return None;
        }
        let mut trees = Vec::with_capacity(rounds);
        let mut scores = vec![0i32; examples.len()];
        for _ in 0..rounds {
            let stats: Vec<_> = scores
                .iter()
                .zip(examples)
                .map(|(&s, e)| {
                    let p = 1.0 / (1.0 + (-f64::from(s) / SCALE).exp());
                    Stats {
                        gradient: f64::from(u8::from(e.agrees)) - p,
                        curvature: p * (1.0 - p),
                        n: 1,
                    }
                })
                .collect();
            let mut tree = Tree::default();
            let mut ids: Vec<_> = (0..examples.len()).collect();
            grow(0, &mut tree, examples, &stats, &mut ids);
            for (s, e) in scores.iter_mut().zip(examples) {
                *s += tree.score(&e.row);
            }
            trees.push(tree);
        }
        Some(Self {
            version: 1,
            cues,
            trees,
        })
    }
    /// At most 128 tokens and 16 KiB per sentence. Empty or oversized
    /// inputs are declined as a whole, without dropping a trailing clause.
    pub fn review(&self, prior: &str, observed: &str) -> Option<OrderReview> {
        let c = compare(prior, observed, self.cues)?;
        Some(self.score_comparison(c))
    }

    pub(super) fn score_comparison(&self, c: super::Comparison) -> OrderReview {
        let score: i32 = self.trees.iter().map(|t| t.score(&c.row)).sum();
        OrderReview {
            margin: f64::from(score) / SCALE,
            shared_landmarks: c.peaks,
            reversals: c.reversed.total,
            witness: c.reversed.witness,
        }
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("integer weights")
    }
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            version: u8,
            cues: OrderCues,
            trees: Vec<Tree>,
        }
        if bytes.len() > 65536 {
            return None;
        }
        let Wire {
            version,
            cues,
            trees,
        } = serde_json::from_slice(bytes).ok()?;
        let width = compare("word", "word", cues)?.row.len();
        if version != 1
            || !(1..=MAX_TREES).contains(&trees.len())
            || trees
                .iter()
                .any(|t| t.splits.iter().any(|&(i, _)| i as usize >= width))
        {
            return None;
        }
        Some(Self {
            version,
            cues,
            trees,
        })
    }
}
