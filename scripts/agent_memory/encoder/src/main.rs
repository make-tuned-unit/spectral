//! Optional shared, offline embedding pass for the public memory replays.
//! The encoder sees only the text field, with no labels or task adaptation.
use anyhow::{anyhow, ensure, Context, Result};
use ort::{session::Session, value::Tensor};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokenizers::{Tokenizer, TruncationParams};

const MODEL: &str = "bbd7b466f6d58e646fdc2bd5fd67b2f5e93c0b687011bd4548c420f7bd46f0c5";
const TOKENIZER: &str = "59f410da6d9dad2025f0e53b6c45554a3b3a0a5c574927f201e99d0217c1a26b";
const DIMS: usize = 384;
const TOKENS: usize = 256;
const MAGIC: &[u8; 8] = b"SPMINI01";

fn validated(dir: &Path, name: &str, expected: &str) -> Result<PathBuf> {
    let p = dir.join(name);
    let digest = Sha256::digest(fs::read(&p).with_context(|| p.display().to_string())?);
    ensure!(format!("{digest:x}") == expected, "unexpected {name}");
    Ok(p)
}

fn mean_unit(hidden: &[f32], length: usize) -> Result<[f32; DIMS]> {
    ensure!(
        length > 0 && hidden.len() >= length * DIMS,
        "invalid token count"
    );
    let mut pooled = [0.0f32; DIMS];
    for row in hidden.chunks_exact(DIMS).take(length) {
        for (a, &v) in pooled.iter_mut().zip(row) {
            *a += v;
        }
    }
    let norm = pooled.iter().map(|x| x * x).sum::<f32>().sqrt();
    ensure!(norm.is_finite() && norm > 0.0, "invalid embedding");
    for x in &mut pooled {
        *x /= norm;
    }
    // L2 normalization cancels division by the number of valid tokens.
    Ok(pooled)
}

fn embed_batch(
    session: &mut Session,
    ids: &[Vec<u32>],
    indices: &[usize],
    output: &mut [[f32; DIMS]],
) -> Result<()> {
    let n = indices.len();
    let length = indices
        .iter()
        .map(|&i| ids[i].len())
        .max()
        .context("empty batch")?;
    let shape = [n, length];
    let mut input = vec![0_i64; n * length];
    let mut attention = vec![0_i64; n * length];
    for (b, &i) in indices.iter().enumerate() {
        for (j, &token) in ids[i].iter().enumerate() {
            input[b * length + j] = i64::from(token);
            attention[b * length + j] = 1;
        }
    }
    let result = session.run(ort::inputs![
        "input_ids" => Tensor::from_array((shape, input))?,
        "attention_mask" => Tensor::from_array((shape, attention))?,
        "token_type_ids" => Tensor::from_array((shape, vec![0_i64; n * length]))?
    ])?;
    let (actual, hidden) = result[0].try_extract_tensor::<f32>()?;
    ensure!(
        actual[..] == [n as i64, length as i64, DIMS as i64],
        "unexpected output {actual:?}"
    );
    for (&idx, row) in indices.iter().zip(hidden.chunks_exact(length * DIMS)) {
        output[idx] = mean_unit(row, ids[idx].len())?;
    }
    Ok(())
}

fn encode(tokenizer: &Tokenizer, session: &mut Session, file: &Path) -> Result<()> {
    let started = Instant::now();
    ensure!(
        file.extension().is_some_and(|x| x == "jsonl"),
        "expected JSON lines"
    );
    let mut unique = HashMap::<String, usize>::new();
    let mut sequence = Vec::new();
    let mut digest = blake3::Hasher::new();
    for line in BufReader::new(File::open(file)?).split(b'\n') {
        let line = line?;
        digest.update(&line);
        digest.update(b"\n");
        let row: serde_json::Value = serde_json::from_slice(&line)?;
        let text = row["text"].as_str().context("missing text")?;
        let n = unique.len();
        sequence.push(*unique.entry(text.to_owned()).or_insert(n));
    }
    ensure!(!sequence.is_empty(), "empty corpus");
    let mut texts = vec![String::new(); unique.len()];
    for (text, idx) in unique {
        texts[idx] = text;
    }
    let mut ids = Vec::with_capacity(texts.len());
    for chunk in texts.chunks(1024) {
        let enc = tokenizer
            .encode_batch(chunk.iter().map(String::as_str).collect(), true)
            .map_err(|e| anyhow!(e.to_string()))?;
        ids.extend(enc.into_iter().map(|x| x.get_ids().to_vec()));
    }
    drop(texts);
    let tokens: usize = ids.iter().map(Vec::len).sum();
    let mut order: Vec<_> = (0..ids.len()).collect();
    order.sort_unstable_by_key(|&i| (ids[i].len(), i));
    let mut output = vec![[0.0f32; DIMS]; order.len()];
    let mut at = 0;
    let mut last = 0;
    while at < order.len() {
        let mut end = (at + 64).min(order.len());
        while end > at + 1 && (end - at) * ids[order[end - 1]].len() > 4096 {
            end -= 1;
        }
        embed_batch(session, &ids, &order[at..end], &mut output)?;
        at = end;
        if at - last >= 4096 {
            eprintln!(
                "{} {at}/{} unique texts, {:.1}s",
                file.display(),
                order.len(),
                started.elapsed().as_secs_f64()
            );
            last = at;
        }
    }
    let dest = file.with_extension("vectors");
    let partial = file.with_extension("vectors.pending");
    let mut writer = BufWriter::new(File::create(&partial)?);
    writer.write_all(MAGIC)?;
    writer.write_all(&(DIMS as u32).to_le_bytes())?;
    writer.write_all(&(sequence.len() as u64).to_le_bytes())?;
    writer.write_all(digest.finalize().as_bytes())?;
    for &i in &sequence {
        for x in &output[i] {
            writer.write_all(&x.to_le_bytes())?;
        }
    }
    writer.flush()?;
    drop(writer);
    fs::rename(partial, dest)?;
    println!(
        "{}",
        serde_json::json!({"file":file.file_name().unwrap().to_string_lossy(),"rows":sequence.len(),"unique":order.len(),"tokens":tokens,"seconds":started.elapsed().as_secs_f64(),"text_file_blake3":digest.finalize().to_hex().to_string()})
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let dir = args
        .next()
        .context("usage: spectral-study-encoder MODEL_DIR INPUT.jsonl [...]")?;
    let paths: Vec<_> = args.collect();
    ensure!(!paths.is_empty(), "missing input");
    let model = validated(&dir, "minilm-model.onnx", MODEL)?;
    let tok = validated(&dir, "minilm-tokenizer.json", TOKENIZER)?;
    let mut tokenizer = Tokenizer::from_file(tok).map_err(|e| anyhow!(e.to_string()))?;
    tokenizer.with_padding(None);
    tokenizer
        .with_truncation(Some(TruncationParams {
            max_length: TOKENS,
            ..Default::default()
        }))
        .map_err(|e| anyhow!(e.to_string()))?;
    let lib = std::env::var_os("ORT_DYLIB_PATH")
        .context("set ORT_DYLIB_PATH to your ONNX Runtime library")?;
    ort::init_from(lib)?.commit();
    let mut session = Session::builder()?
        .with_intra_threads(3)
        .map_err(|e| anyhow!(e.to_string()))?
        .with_inter_threads(1)
        .map_err(|e| anyhow!(e.to_string()))?
        .commit_from_file(model)?;
    for path in paths {
        encode(&tokenizer, &mut session, &path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_is_ignored_and_vector_is_unit_length() -> Result<()> {
        let mut row = vec![0.; 3 * DIMS];
        row[0] = 3.;
        row[DIMS + 1] = 4.;
        row[2 * DIMS + 2] = 100.;
        let v = mean_unit(&row, 2)?;
        assert_eq!(&v[..3], &[0.6, 0.8, 0.]);
        assert!(mean_unit(&row, 0).is_err());
        assert!(mean_unit(&row, 4).is_err());
        Ok(())
    }
}
