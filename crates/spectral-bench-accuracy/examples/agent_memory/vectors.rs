//! Validate the exact input bytes and all row norms before comparing a vector.
//! All methods reuse these same unquantized, precomputed local embeddings.
use super::{Args, Memory, Query};
use anyhow::{ensure, Context, Result};
use spectral::Embedder;
use std::collections::HashMap;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::Arc;

const WIDTH: usize = 384;
const HEADER: usize = 52;

type Matrix = Vec<Vec<f32>>;

pub(super) fn load(path: &Path, n: usize) -> Result<Matrix> {
    let file = std::fs::File::open(path.with_extension("vectors"))
        .with_context(|| format!("encode {} first", path.display()))?;
    ensure!(
        file.metadata()?.len() == (HEADER + n * WIDTH * 4) as u64,
        "wrong vector file length"
    );
    let mut input = BufReader::new(file);
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    ensure!(
        &header[..8] == b"SPMINI01"
            && header[8..12] == (WIDTH as u32).to_le_bytes()
            && header[12..20] == (n as u64).to_le_bytes(),
        "wrong vector format"
    );
    let mut digest = blake3::Hasher::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut digest)?;
    ensure!(
        &header[20..] == digest.finalize().as_bytes(),
        "vector source changed"
    );
    let mut data = Vec::with_capacity(n);
    let mut bytes = [0; WIDTH * 4];
    for _ in 0..n {
        input.read_exact(&mut bytes)?;
        let row: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let length = row.iter().map(|v| v * v).sum::<f32>();
        ensure!((length - 1.0).abs() < 1e-4, "invalid vector");
        data.push(row);
    }
    Ok(data)
}

pub(super) struct Vectors {
    docs: Matrix,
    queries: Matrix,
}

impl Vectors {
    pub(super) fn read(
        args: &Args,
        name: &str,
        docs: usize,
        queries: usize,
    ) -> Result<Option<Arc<Self>>> {
        if args.no_vectors {
            return Ok(None);
        }
        Ok(Some(Arc::new(Self {
            docs: load(&args.inputs.join(name), docs)?,
            queries: load(&args.inputs.join("queries.jsonl"), queries)?,
        })))
    }

    /// Move each vector exactly once. The isolated sub-problems must cover the
    /// whole input in query order, with no extra, missing or shared rows.
    pub(super) fn partition(self: Arc<Self>, sizes: &[usize]) -> Result<Vec<Arc<Self>>> {
        let data = Arc::try_unwrap(self).map_err(|_| anyhow::anyhow!("shared vector bank"))?;
        ensure!(data.queries.len() == sizes.len(), "wrong partition count");
        let mut docs = data.docs.into_iter();
        let mut groups = Vec::with_capacity(sizes.len());
        for (query, &size) in data.queries.into_iter().zip(sizes) {
            ensure!(size > 0 && size <= docs.len(), "invalid partition size");
            groups.push(Arc::new(Self {
                docs: docs.by_ref().take(size).collect(),
                queries: vec![query],
            }));
        }
        ensure!(docs.len() == 0, "unassigned vectors");
        Ok(groups)
    }

    pub(super) fn embedder(
        self: &Arc<Self>,
        memory: &[Memory],
        queries: &[Query],
    ) -> Arc<dyn Embedder> {
        let map = |rows: Vec<&str>| {
            rows.into_iter()
                .enumerate()
                .map(|(i, s)| (blake3::hash(s.as_bytes()), i))
                .collect::<HashMap<_, _>>()
        };
        Arc::new(Bank {
            data: Arc::clone(self),
            docs: map(memory.iter().map(|m| m.text.as_str()).collect()),
            queries: map(queries.iter().map(|m| m.text.as_str()).collect()),
        })
    }

    /// Recompute a single engine witness independently of the tiled index.
    pub(super) fn positive_dot(&self, query: usize, doc: usize) -> f64 {
        let q = &self.queries[query];
        let d = &self.docs[doc];
        let length = |row: &[f32]| row.iter().map(|x| x * x).sum::<f32>().sqrt();
        let nq = length(q);
        let nd = length(d);
        let dot = q
            .iter()
            .zip(d)
            .map(|(a, b)| (a / nq) * (b / nd))
            .sum::<f32>();
        f64::from(dot).max(0.0)
    }

    /// Independently compute an All-but-the-Top orthonormal basis over `active_docs`
    /// directly from the source `.vectors` matrix, without touching `VectorTiles`
    /// or duplicating the vector matrix.
    pub(super) fn debias_basis(&self, active_docs: &[usize], components: usize) -> Vec<Vec<f64>> {
        let k = components.min(3);
        if k == 0 || active_docs.len() < 8 {
            return Vec::new();
        }
        let inv_norm = |row: &[f32]| -> f64 {
            let n = row
                .iter()
                .map(|&x| f64::from(x) * f64::from(x))
                .sum::<f64>()
                .sqrt();
            if n > 0.0 {
                1.0 / n
            } else {
                0.0
            }
        };
        let mut basis: Vec<Vec<f64>> = Vec::with_capacity(k);
        if k == 1 {
            let mut mean = vec![0.0_f64; WIDTH];
            for &idx in active_docs {
                let row = &self.docs[idx];
                let inv = inv_norm(row);
                for (m, &x) in mean.iter_mut().zip(row) {
                    *m += f64::from(x) * inv;
                }
            }
            let n = mean.iter().map(|x| x * x).sum::<f64>().sqrt();
            if n > 1e-9 {
                for x in &mut mean {
                    *x /= n;
                }
                basis.push(mean);
            }
            return basis;
        }
        for c in 0..k {
            let mut v: Vec<f64> = (0..WIDTH)
                .map(|d| (((d + 1) * (c + 1)) as f64 * 1.618_033_988_75).sin())
                .collect();
            for u in &basis {
                let dot: f64 = v.iter().zip(u).map(|(a, b)| a * b).sum();
                for (vi, &ui) in v.iter_mut().zip(u) {
                    *vi -= dot * ui;
                }
            }
            let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
            if n <= 1e-9 {
                break;
            }
            for x in &mut v {
                *x /= n;
            }
            let mut nxt = vec![0.0_f64; WIDTH];
            for _ in 0..15 {
                nxt.fill(0.0);
                for &idx in active_docs {
                    let row = &self.docs[idx];
                    let inv = inv_norm(row);
                    let dot: f64 = row
                        .iter()
                        .zip(&v)
                        .map(|(&a, &b)| f64::from(a) * b)
                        .sum::<f64>()
                        * inv;
                    let scale = dot * inv;
                    for (nd, &x) in nxt.iter_mut().zip(row) {
                        *nd += scale * f64::from(x);
                    }
                }
                for u in &basis {
                    let dot: f64 = nxt.iter().zip(u).map(|(a, b)| a * b).sum();
                    for (ni, &ui) in nxt.iter_mut().zip(u) {
                        *ni -= dot * ui;
                    }
                }
                let nn = nxt.iter().map(|x| x * x).sum::<f64>().sqrt();
                if nn <= 1e-9 {
                    v.clear();
                    break;
                }
                for (vi, &ni) in v.iter_mut().zip(&nxt) {
                    *vi = ni / nn;
                }
            }
            if !v.is_empty() {
                basis.push(v);
            }
        }
        basis
    }

    pub(super) fn debiased_dot(&self, query: usize, doc: usize, basis: &[Vec<f64>]) -> f64 {
        if basis.is_empty() {
            return self.positive_dot(query, doc);
        }
        let norm = |row: &[f32]| -> Vec<f64> {
            let n = row
                .iter()
                .map(|&x| f64::from(x) * f64::from(x))
                .sum::<f64>()
                .sqrt();
            row.iter().map(|&x| f64::from(x) / n).collect()
        };
        let mut q = norm(&self.queries[query]);
        let mut d = norm(&self.docs[doc]);
        for u in basis {
            let pq: f64 = q.iter().zip(u).map(|(a, b)| a * b).sum();
            let pd: f64 = d.iter().zip(u).map(|(a, b)| a * b).sum();
            for i in 0..WIDTH {
                q[i] -= pq * u[i];
                d[i] -= pd * u[i];
            }
        }
        let nq = q.iter().map(|x| x * x).sum::<f64>().sqrt();
        let nd = d.iter().map(|x| x * x).sum::<f64>().sqrt();
        if nq <= 1e-6 || nd <= 1e-6 {
            return 0.0;
        }
        let dot: f64 = q.iter().zip(&d).map(|(a, b)| (a / nq) * (b / nd)).sum();
        dot.max(0.0)
    }

    /// Exact exhaustive search in f64 over the original unit vectors.
    pub(super) fn similarities(&self, query: usize) -> Vec<f64> {
        let q = &self.queries[query];
        self.docs
            .iter()
            .map(|row| {
                let mut sums = [0.0_f64; 8];
                for (a, b) in row.chunks_exact(8).zip(q.chunks_exact(8)) {
                    for i in 0..8 {
                        sums[i] += f64::from(a[i]) * f64::from(b[i]);
                    }
                }
                sums.iter().sum()
            })
            .collect()
    }
}

struct Bank {
    data: Arc<Vectors>,
    docs: HashMap<blake3::Hash, usize>,
    queries: HashMap<blake3::Hash, usize>,
}

impl Embedder for Bank {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        texts
            .iter()
            .map(|s| {
                let i = self
                    .docs
                    .get(&blake3::hash(s.as_bytes()))
                    .context("unknown document")?;
                Ok(self.data.docs[*i].clone())
            })
            .collect()
    }
    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let i = self
            .queries
            .get(&blake3::hash(text.as_bytes()))
            .context("unknown live query")?;
        Ok(self.data.queries[*i].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_count_input_digest_and_norm_are_checked() -> Result<()> {
        let root = tempfile::tempdir()?;
        let p = root.path().join("data.jsonl");
        let content = b"{\"text\":\"a\"}\n";
        std::fs::write(&p, content)?;
        let mut buf = Vec::from(*b"SPMINI01");
        buf.extend((WIDTH as u32).to_le_bytes());
        buf.extend(1_u64.to_le_bytes());
        buf.extend(blake3::hash(content).as_bytes());
        buf.resize(HEADER + WIDTH * 4, 0);
        let target = p.with_extension("vectors");
        std::fs::write(&target, &buf)?;
        assert!(load(&p, 1).is_err());
        buf[HEADER..HEADER + 4].copy_from_slice(&1_f32.to_le_bytes());
        std::fs::write(&target, &buf)?;
        assert_eq!(load(&p, 1)?[0][0], 1.0);
        assert!(load(&p, 2).is_err());
        std::fs::write(&p, b"{\"text\":\"b\"}\n")?;
        assert!(load(&p, 1).is_err());
        Ok(())
    }
}

#[test]
fn vector_partitions_must_be_complete_and_aligned() -> Result<()> {
    let bank = || {
        Arc::new(Vectors {
            docs: vec![vec![2.0], vec![3.0], vec![4.0]],
            queries: vec![vec![5.0], vec![6.0]],
        })
    };
    for sizes in [&[1, 1][..], &[3], &[3, 0], &[2, 2], &[1, 1, 1]] {
        assert!(bank().partition(sizes).is_err());
    }
    let parts = bank().partition(&[1, 2])?;
    assert_eq!(parts[0].docs, [vec![2.0]]);
    assert_eq!(parts[1].docs, [vec![3.0], vec![4.0]]);
    assert_eq!(parts[1].queries, [vec![6.0]]);
    Ok(())
}
