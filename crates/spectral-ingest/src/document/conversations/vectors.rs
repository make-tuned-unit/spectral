//! Unit vectors stored with adjacent rows in adjacent lanes. Each lane
//! accumulates components in the same order as a scalar Rust dot product.
//! Keeping a small physical-to-logical map makes deleting a record cheap
//! even in the middle of a large index, with no tombstones left to score.
use std::sync::Arc;

const LANES: usize = 16;
type Component = [f32; LANES];

#[derive(Default, Clone)]
pub(super) struct VectorTiles {
    // A snapshot shares untouched blocks. The first change to a shared block
    // copies only that block. An index without a model allocates neither array.
    blocks: Vec<Arc<Vec<Component>>>,
    slots: Vec<u32>,
    // Compaction can leave the newest logical slot in an earlier lane.
    positions: Vec<u32>,
}

impl VectorTiles {
    pub(super) fn width(&self) -> Option<usize> {
        self.blocks.first().map(|b| b.len())
    }

    /// Called only after all lengths and norms have been checked.
    pub(super) fn extend(&mut self, rows: Vec<Vec<f32>>) {
        let Some(first) = rows.first() else {
            return;
        };
        let width = first.len();
        debug_assert!(width != 0 && self.width().unwrap_or(width) == width);
        self.slots.reserve(rows.len());
        self.positions.reserve(rows.len());
        self.blocks.reserve(rows.len().div_ceil(LANES));
        let mut rows = rows.into_iter();
        while rows.len() > 0 {
            let start = self.slots.len() % LANES;
            if start == 0 {
                self.blocks.push(Arc::new(vec![[0.0; LANES]; width]));
            }
            let block = Arc::make_mut(self.blocks.last_mut().unwrap());
            for (lane, row) in (start..LANES).zip(&mut rows) {
                debug_assert_eq!(width, row.len());
                for (component, value) in block.iter_mut().zip(row) {
                    component[lane] = value;
                }
                self.positions.push(self.slots.len() as u32);
                self.slots.push(self.slots.len() as u32);
            }
        }
    }

    /// Replace a removed lane with the last live row, wiping a partial tail.
    /// Visit backwards so every moved row has already received its new ID.
    pub(super) fn retain(&mut self, moved: &[Option<usize>]) {
        for i in (0..self.slots.len()).rev() {
            if let Some(slot) = moved[self.slots[i] as usize] {
                self.slots[i] = slot as u32;
                continue;
            }
            self.remove(i);
        }
        self.positions.truncate(self.slots.len());
        for (i, &slot) in self.slots.iter().enumerate() {
            self.positions[slot as usize] = i as u32;
        }
    }

    pub(super) fn truncate(&mut self, kept: usize) {
        while self.slots.len() > kept {
            let i = self.positions.pop().expect("last slot") as usize;
            self.remove(i);
            if let Some(&slot) = self.slots.get(i) {
                self.positions[slot as usize] = i as u32;
            }
        }
    }

    fn remove(&mut self, i: usize) {
        self.slots.swap_remove(i);
        let last = self.slots.len();
        let (to, from) = (i / LANES, last / LANES);
        let (lane, end) = (i % LANES, last % LANES);
        if to == from {
            // If this was the sole remaining row in the last block
            // there is no reason to copy the block before dropping it.
            if end != 0 {
                for component in Arc::make_mut(&mut self.blocks[from]) {
                    component[lane] = component[end];
                    component[end] = 0.0;
                }
            }
        } else {
            let (earlier, tail) = self.blocks.split_at_mut(from);
            let target = Arc::make_mut(&mut earlier[to]);
            for (out, source) in target.iter_mut().zip(tail[0].iter()) {
                out[lane] = source[end];
            }
            if end != 0 {
                for component in Arc::make_mut(&mut tail[0]) {
                    component[end] = 0.0;
                }
            }
        }
        if end == 0 {
            self.blocks.pop();
        }
    }

    pub(super) fn positive_dots(&self, query: &[f32]) -> Vec<f64> {
        debug_assert_eq!(self.width(), Some(query.len()));
        let mut scores = vec![0.0_f64; self.slots.len()];
        for (block, slots) in self.blocks.iter().zip(self.slots.chunks(LANES)) {
            let mut sums = [-0.0_f32; LANES];
            for (row, &q) in block.iter().zip(query) {
                for lane in 0..LANES {
                    sums[lane] += row[lane] * q;
                }
            }
            for (&slot, value) in slots.iter().zip(sums) {
                scores[slot as usize] = f64::from(value).max(0.0);
            }
        }
        scores
    }

    pub(super) fn raw_dots(&self, query: &[f32]) -> Vec<f64> {
        debug_assert_eq!(self.width(), Some(query.len()));
        let mut scores = vec![0.0_f64; self.slots.len()];
        for (block, slots) in self.blocks.iter().zip(self.slots.chunks(LANES)) {
            let mut sums = [-0.0_f32; LANES];
            for (row, &q) in block.iter().zip(query) {
                for lane in 0..LANES {
                    sums[lane] += row[lane] * q;
                }
            }
            for (&slot, value) in slots.iter().zip(sums) {
                scores[slot as usize] = f64::from(value);
            }
        }
        scores
    }

    // Preserve the grouping of sums on a fresh build. Gather at most one
    // block when appends or removals have put its lanes out of order.
    fn ordered_block<'a>(
        &'a self,
        slots: &[u32],
        scratch: &'a mut Vec<Component>,
    ) -> &'a [Component] {
        let block = self.positions[slots[0] as usize] as usize / LANES;
        if self.slots.chunks(LANES).nth(block) == Some(slots) {
            return &self.blocks[block];
        }
        scratch.resize(self.blocks[0].len(), [0.0; LANES]);
        for (lane, &slot) in slots.iter().enumerate() {
            let p = self.positions[slot as usize] as usize;
            for (out, row) in scratch.iter_mut().zip(self.blocks[p / LANES].iter()) {
                out[lane] = row[p % LANES];
            }
        }
        scratch
    }

    /// Build a compact, deterministic All-but-the-Top anisotropy projection basis
    /// over eligible rows in fresh-build order.
    /// Returns an empty basis for tiny snapshots (`< 8` slots or `< 8` dims).
    pub(super) fn build_debias_basis(
        &self,
        order: &[u32],
        eligible: impl Fn(usize) -> bool,
        components: usize,
    ) -> DebiasBasis {
        let Some(width) = self.width() else {
            return DebiasBasis::empty();
        };
        let k = components.min(MAX_DEBIAS_COMPONENTS);
        if k == 0 || width < 8 || order.len() < 8 {
            return DebiasBasis::empty();
        }
        let n_slots = self.slots.len();
        let active_mask: Vec<_> = (0..n_slots).map(eligible).collect();
        let active_count = active_mask.iter().filter(|&&active| active).count();
        if active_count < 8 {
            return DebiasBasis::empty();
        }

        // Both paths must add in the same order as a fresh index.
        let use_block_fast_path = active_count > 256;
        let mut scratch = Vec::new();
        let mut active_locs = Vec::new();
        if !use_block_fast_path {
            active_locs.reserve(active_count);
            for &slot in order {
                if active_mask[slot as usize] {
                    let p = self.positions[slot as usize] as usize;
                    active_locs.push((slot as usize, p / LANES, p % LANES));
                }
            }
        }

        let mut basis: Vec<Vec<f64>> = Vec::with_capacity(k);
        if k == 1 {
            let mut mean = vec![0.0_f64; width];
            if use_block_fast_path {
                for slots in order.chunks(LANES) {
                    let block = self.ordered_block(slots, &mut scratch);
                    let mut mask = [false; LANES];
                    let mut any = false;
                    for (lane, &slot) in slots.iter().enumerate() {
                        if active_mask[slot as usize] {
                            mask[lane] = true;
                            any = true;
                        }
                    }
                    if !any {
                        continue;
                    }
                    for (m, comp) in mean.iter_mut().zip(block.iter()) {
                        let mut acc = 0.0_f64;
                        for lane in 0..LANES {
                            if mask[lane] {
                                acc += f64::from(comp[lane]);
                            }
                        }
                        *m += acc;
                    }
                }
            } else {
                for &(_, b_idx, lane) in &active_locs {
                    let blk = &self.blocks[b_idx];
                    for (m, comp) in mean.iter_mut().zip(blk.iter()) {
                        *m += f64::from(comp[lane]);
                    }
                }
            }
            if normalize_canonical(&mut mean) {
                if use_block_fast_path {
                    for x in &mut mean {
                        *x = f64::from(*x as f32);
                    }
                    normalize_canonical(&mut mean);
                }
                basis.push(mean);
            }
        } else {
            let mut nxt = vec![0.0_f64; width];
            for c in 0..k {
                let mut v: Vec<f64> = (0..width)
                    .map(|d| (((d + 1) * (c + 1)) as f64 * 1.618_033_988_75).sin())
                    .collect();
                orthogonalize(&mut v, &basis);
                if !normalize_canonical(&mut v) {
                    break;
                }
                for _ in 0..15 {
                    nxt.fill(0.0);
                    if use_block_fast_path {
                        let vf: Vec<f32> = v.iter().map(|&x| x as f32).collect();
                        for slots in order.chunks(LANES) {
                            let block = self.ordered_block(slots, &mut scratch);
                            let mut dots = [0.0_f32; LANES];
                            for (comp, &vd) in block.iter().zip(&vf) {
                                for lane in 0..LANES {
                                    dots[lane] += comp[lane] * vd;
                                }
                            }
                            let mut any = false;
                            for lane in 0..LANES {
                                if lane >= slots.len() || !active_mask[slots[lane] as usize] {
                                    dots[lane] = 0.0;
                                } else if dots[lane] != 0.0 {
                                    any = true;
                                }
                            }
                            if !any {
                                continue;
                            }
                            for (nd, comp) in nxt.iter_mut().zip(block.iter()) {
                                let mut acc = 0.0_f64;
                                for lane in 0..LANES {
                                    acc += f64::from(dots[lane]) * f64::from(comp[lane]);
                                }
                                *nd += acc;
                            }
                        }
                    } else {
                        for &(_, b_idx, lane) in &active_locs {
                            let blk = &self.blocks[b_idx];
                            let mut dot = 0.0_f64;
                            for (comp, &vd) in blk.iter().zip(&v) {
                                dot += f64::from(comp[lane]) * vd;
                            }
                            for (nd, comp) in nxt.iter_mut().zip(blk.iter()) {
                                *nd += dot * f64::from(comp[lane]);
                            }
                        }
                    }
                    orthogonalize(&mut nxt, &basis);
                    if !normalize_canonical(&mut nxt) {
                        v.clear();
                        break;
                    }
                    v.copy_from_slice(&nxt);
                }
                if !v.is_empty() {
                    if use_block_fast_path {
                        for x in &mut v {
                            *x = f64::from(*x as f32);
                        }
                        orthogonalize(&mut v, &basis);
                        normalize_canonical(&mut v);
                    }
                    basis.push(v);
                }
            }
        }
        if basis.is_empty() {
            return DebiasBasis::empty();
        }

        let mut proj = vec![[0.0_f32; MAX_DEBIAS_COMPONENTS]; n_slots];
        let mut inv_norm = vec![0.0_f32; n_slots];
        let k_len = basis.len();
        if use_block_fast_path {
            let bf: Vec<Vec<f32>> = basis
                .iter()
                .map(|u| u.iter().map(|&x| x as f32).collect())
                .collect();
            for (block, slots) in self.blocks.iter().zip(self.slots.chunks(LANES)) {
                let mut orig_sq = [0.0_f32; LANES];
                let mut p_vals = [[0.0_f32; LANES]; MAX_DEBIAS_COMPONENTS];
                for (d, comp) in block.iter().enumerate() {
                    for lane in 0..LANES {
                        let x = comp[lane];
                        orig_sq[lane] += x * x;
                    }
                    for j in 0..k_len {
                        let uj = bf[j][d];
                        for lane in 0..LANES {
                            p_vals[j][lane] += comp[lane] * uj;
                        }
                    }
                }
                for (lane, &slot) in slots.iter().enumerate() {
                    let s = slot as usize;
                    if !active_mask[s] {
                        continue;
                    }
                    let mut proj_sq = 0.0_f64;
                    for j in 0..k_len {
                        let pv = p_vals[j][lane];
                        proj[s][j] = pv;
                        proj_sq += f64::from(pv) * f64::from(pv);
                    }
                    let rem = (f64::from(orig_sq[lane]) - proj_sq).max(0.0);
                    inv_norm[s] = if rem > 1e-12 {
                        (1.0 / rem.sqrt()) as f32
                    } else {
                        0.0
                    };
                }
            }
        } else {
            for &(slot, b_idx, lane) in &active_locs {
                let blk = &self.blocks[b_idx];
                let mut orig_sq = 0.0_f64;
                let mut p_vals = [0.0_f64; MAX_DEBIAS_COMPONENTS];
                for (d, comp) in blk.iter().enumerate() {
                    let x = f64::from(comp[lane]);
                    orig_sq += x * x;
                    for (j, u) in basis.iter().enumerate() {
                        p_vals[j] += x * u[d];
                    }
                }
                let mut proj_sq = 0.0_f64;
                for j in 0..k_len {
                    proj[slot][j] = p_vals[j] as f32;
                    proj_sq += p_vals[j] * p_vals[j];
                }
                let rem = (orig_sq - proj_sq).max(0.0);
                inv_norm[slot] = if rem > 1e-12 {
                    (1.0 / rem.sqrt()) as f32
                } else {
                    0.0
                };
            }
        }
        DebiasBasis {
            basis,
            proj,
            inv_norm,
        }
    }
}

pub(super) const MAX_DEBIAS_COMPONENTS: usize = 3;

/// Compact per-snapshot orthonormal anisotropy basis and per-slot projections
/// (`16 bytes/slot`, `<= 9 KB` basis). Never duplicates document vectors.
pub(super) struct DebiasBasis {
    basis: Vec<Vec<f64>>,
    proj: Vec<[f32; MAX_DEBIAS_COMPONENTS]>,
    inv_norm: Vec<f32>,
}

impl DebiasBasis {
    pub(super) fn empty() -> Self {
        Self {
            basis: Vec::new(),
            proj: Vec::new(),
            inv_norm: Vec::new(),
        }
    }

    /// Project the query and the requested slots onto the orthogonal complement
    /// of `self.basis` and return exact renormalized positive cosines.
    pub(super) fn apply(
        &self,
        query: &[f32],
        raw_dots: &[f64],
        prompts: &[u32],
        assistants: &[u32],
    ) -> Vec<f64> {
        if self.basis.is_empty() {
            return raw_dots.iter().map(|&d| d.max(0.0)).collect();
        }
        let mut q_sq = 0.0_f64;
        let mut pq = [0.0_f64; MAX_DEBIAS_COMPONENTS];
        for (d, &qv) in query.iter().enumerate() {
            let x = f64::from(qv);
            q_sq += x * x;
            for (j, u) in self.basis.iter().enumerate() {
                pq[j] += x * u[d];
            }
        }
        let mut pq_sq = 0.0_f64;
        for x in &pq[..self.basis.len()] {
            pq_sq += x * x;
        }
        let q_rem = (q_sq - pq_sq).max(0.0);
        let mut out = vec![0.0_f64; raw_dots.len()];
        if q_rem <= 1e-12 {
            return out;
        }
        let q_inv = 1.0 / q_rem.sqrt();
        let k = self.basis.len();
        for &slot in prompts.iter().chain(assistants) {
            let s = slot as usize;
            let mut dot = raw_dots[s];
            for (j, x) in pq[..k].iter().enumerate() {
                dot -= f64::from(self.proj[s][j]) * x;
            }
            out[s] = (dot * f64::from(self.inv_norm[s]) * q_inv).max(0.0);
        }
        out
    }
}

fn orthogonalize(v: &mut [f64], basis: &[Vec<f64>]) {
    for u in basis {
        let dot: f64 = v.iter().zip(u).map(|(a, b)| a * b).sum();
        for (vi, &ui) in v.iter_mut().zip(u) {
            *vi -= dot * ui;
        }
    }
}

fn normalize_canonical(v: &mut [f64]) -> bool {
    let n2: f64 = v.iter().map(|x| x * x).sum();
    if n2 <= 1e-18 {
        return false;
    }
    let inv = 1.0 / n2.sqrt();
    let mut best_idx = 0usize;
    let mut best_abs = -1.0_f64;
    for (i, x) in v.iter_mut().enumerate() {
        *x *= inv;
        let a = x.abs();
        if a > best_abs {
            best_abs = a;
            best_idx = i;
        }
    }
    if v[best_idx] < 0.0 {
        for x in v.iter_mut() {
            *x = -*x;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_scalar(tiles: &VectorTiles, vectors: &[Vec<f32>], query: &[f32]) {
        assert_eq!(tiles.blocks.len(), vectors.len().div_ceil(LANES));
        assert_eq!(tiles.slots.len(), vectors.len());
        if vectors.is_empty() {
            assert!(tiles.width().is_none());
            return;
        }
        let dots = tiles.positive_dots(query);
        for (i, row) in vectors.iter().enumerate() {
            let scalar: f32 = row.iter().zip(query).map(|(a, b)| a * b).sum();
            assert_eq!(
                dots[i].to_bits(),
                f64::from(scalar).max(0.0).to_bits(),
                "row {i}, width {}",
                query.len()
            );
        }
        let occupied = vectors.len() % LANES;
        if occupied != 0 {
            for row in tiles.blocks.last().unwrap().iter() {
                assert!(row[occupied..].iter().all(|&v| v == 0.0));
            }
        }
    }

    #[test]
    fn interleaved_similarity_preserves_the_scalar_reduction_order() {
        let mut state = 0x3f70_01ab_u32;
        let mut value = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state as i32 as f32 / i32::MAX as f32
        };
        for dim in [1, 2, 7, 8, 31, 64, 127, 384, 511, 768, 1536] {
            let query: Vec<_> = (0..dim).map(|_| value()).collect();
            let mut rows: Vec<Vec<_>> = (0..(4 * LANES + 3))
                .map(|_| (0..dim).map(|_| value()).collect())
                .collect();
            rows[1].fill(0.0);
            rows[3] = query.clone();
            rows[7] = query.iter().map(|q| -*q).collect();
            let mut tiles = VectorTiles::default();
            for chunk in rows.chunks(5) {
                tiles.extend(chunk.to_vec());
            }
            let original = tiles.clone();
            let old_rows = rows.clone();
            assert_scalar(&tiles, &rows, &query);
            for modulus in [7, 4, 13, 2, 3, 1] {
                let mut kept = Vec::new();
                let moves: Vec<_> = rows
                    .into_iter()
                    .enumerate()
                    .map(|(i, row)| {
                        if i % modulus == 0 {
                            None
                        } else {
                            kept.push(row);
                            Some(kept.len() - 1)
                        }
                    })
                    .collect();
                tiles.retain(&moves);
                rows = kept;
                assert_scalar(&tiles, &rows, &query);
                let mut shorter = tiles.clone();
                for n in (0..rows.len()).rev() {
                    shorter.truncate(n);
                    assert_scalar(&shorter, &rows[..n], &query);
                }
                assert_scalar(&original, &old_rows, &query);
                tiles.extend(old_rows[..9].to_vec());
                rows.extend_from_slice(&old_rows[..9]);
                assert_scalar(&tiles, &rows, &query);
            }
        }
    }
}
