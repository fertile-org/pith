//! Local multilingual-e5-small encoder and deterministic preprocessing.

use anyhow::{bail, Result};
use sha2::{Digest, Sha256};

pub const DIMENSIONS: usize = 384;
pub const MAX_TOKENS: usize = 512;
pub const QUERY_PREFIX: &str = "query: ";
pub const PASSAGE_PREFIX: &str = "passage: ";

#[cfg(feature = "semantic")]
const MANIFEST_JSON: &str = include_str!("../../models/e5-small.json");

/// Encode a batch of already-prefixed strings into L2-normalized vectors.
pub trait Encoder {
    fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

/// Deterministic offline encoder used by tests and by builds without local models.
#[derive(Debug, Default, Clone, Copy)]
pub struct FakeEncoder;

impl Encoder for FakeEncoder {
    fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        texts.iter().map(|text| fake_vector(text)).collect()
    }
}

/// One sentence-bounded slice of the original note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

pub fn encode_queries(encoder: &dyn Encoder, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    encoder.encode(&prefix_all(QUERY_PREFIX, texts))
}

pub fn encode_passages(encoder: &dyn Encoder, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    encoder.encode(&prefix_all(PASSAGE_PREFIX, texts))
}

pub fn chunk_query(note: &str) -> Vec<TextChunk> {
    chunk_note(note, QUERY_PREFIX)
}

pub fn chunk_passage(note: &str) -> Vec<TextChunk> {
    chunk_note(note, PASSAGE_PREFIX)
}

pub fn count_prefixed_tokens(prefixed: &str) -> usize {
    token_count(prefixed)
}

pub fn validate_embedding(values: &[f32]) -> Result<()> {
    if values.len() != DIMENSIONS {
        bail!(
            "embedding has {} dimensions, expected {DIMENSIONS}",
            values.len()
        );
    }
    if values.iter().any(|x| !x.is_finite()) {
        bail!("embedding contains a non-finite value");
    }
    Ok(())
}

pub fn cosine(a: &[f32], b: &[f32]) -> Result<f32> {
    validate_embedding(a)?;
    validate_embedding(b)?;
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !dot.is_finite() || na == 0. || nb == 0. {
        bail!("cosine is undefined for the given vectors");
    }
    Ok(dot / (na * nb))
}

fn prefix_all(prefix: &str, texts: &[String]) -> Vec<String> {
    texts.iter().map(|text| format!("{prefix}{text}")).collect()
}

fn fake_vector(text: &str) -> Result<Vec<f32>> {
    let digest = Sha256::digest(text.as_bytes());
    let mut values = vec![0f32; DIMENSIONS];
    for (i, slot) in values.iter_mut().enumerate() {
        let b = digest[i % digest.len()] as f32;
        *slot = (b - 127.5) / 127.5 + (i as f32) * 1e-4;
    }
    let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm == 0. {
        bail!("fake encoder produced a degenerate vector");
    }
    for x in &mut values {
        *x /= norm;
    }
    validate_embedding(&values)?;
    Ok(values)
}

fn chunk_note(note: &str, prefix: &str) -> Vec<TextChunk> {
    if note.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    for (start, end) in sentence_spans(note) {
        let candidate_start = open.map(|(s, _)| s).unwrap_or(start);
        let candidate = &note[candidate_start..end];
        if token_count(&format!("{prefix}{candidate}")) <= MAX_TOKENS {
            open = Some((candidate_start, end));
            continue;
        }
        if let Some((s, e)) = open.take() {
            chunks.push(slice_chunk(note, s, e));
        }
        let sentence = &note[start..end];
        if token_count(&format!("{prefix}{sentence}")) <= MAX_TOKENS {
            open = Some((start, end));
        } else {
            chunks.extend(split_oversized(note, start, end, prefix));
        }
    }
    if let Some((s, e)) = open {
        chunks.push(slice_chunk(note, s, e));
    }
    chunks
}

fn slice_chunk(note: &str, start: usize, end: usize) -> TextChunk {
    TextChunk {
        start,
        end,
        text: note[start..end].to_string(),
    }
}

fn sentence_spans(note: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0;
    let mut iter = note.char_indices().peekable();
    while let Some((i, ch)) = iter.next() {
        let boundary = matches!(ch, '.' | '!' | '?' | '\n' | '。' | '！' | '？');
        if !boundary {
            continue;
        }
        let mut end = i + ch.len_utf8();
        while let Some(&(j, next)) = iter.peek() {
            if next.is_whitespace() {
                end = j + next.len_utf8();
                iter.next();
            } else {
                break;
            }
        }
        if end > start {
            spans.push((start, end));
        }
        start = end;
    }
    if start < note.len() {
        spans.push((start, note.len()));
    }
    spans
}

fn split_oversized(note: &str, start: usize, end: usize, prefix: &str) -> Vec<TextChunk> {
    let mut chunks = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let rest = &note[cursor..end];
        let mut take = longest_fit(prefix, rest);
        if take == 0 || take > rest.len() || !rest.is_char_boundary(take) {
            take = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(0);
        }
        if take == 0 {
            break;
        }
        let next = cursor + take;
        debug_assert!(note.is_char_boundary(next));
        chunks.push(slice_chunk(note, cursor, next));
        cursor = next;
    }
    chunks
}

fn longest_fit(prefix: &str, text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    if token_count(&format!("{prefix}{text}")) <= MAX_TOKENS {
        return text.len();
    }
    let bounds: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut best = 0;
    let mut lo = 1;
    let mut hi = bounds.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let end = bounds[mid];
        if token_count(&format!("{prefix}{}", &text[..end])) <= MAX_TOKENS {
            best = end;
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    best
}

fn token_count(prefixed: &str) -> usize {
    #[cfg(feature = "semantic")]
    {
        if let Some(n) = hf_token_count(prefixed) {
            return n;
        }
    }
    fallback_token_count(prefixed)
}

fn fallback_token_count(prefixed: &str) -> usize {
    2 + prefixed.split_whitespace().count()
}

#[cfg_attr(not(feature = "semantic"), allow(dead_code))]
fn pool(rows: &[Vec<f32>], mask: &[u8], dim: usize) -> Option<Vec<f32>> {
    if rows.len() != mask.len() || dim == 0 {
        return None;
    }
    let mut sum = vec![0f32; dim];
    let mut n = 0;
    for (row, &m) in rows.iter().zip(mask) {
        if row.len() != dim || m > 1 {
            return None;
        }
        if m == 0 {
            continue;
        }
        for (s, x) in sum.iter_mut().zip(row) {
            *s += x;
        }
        n += 1;
    }
    if n == 0 {
        return None;
    }
    for x in &mut sum {
        *x /= n as f32;
    }
    let norm = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm == 0. {
        return None;
    }
    Some(sum.into_iter().map(|x| x / norm).collect())
}

#[test]
fn masked_pooling() {
    let out = pool(&[vec![3., 4.], vec![9., 0.]], &[1, 0], 2).unwrap();
    assert!((out[0] - 0.6).abs() < 1e-6);
    assert!(pool(&[vec![0.]], &[1], 1).is_none());
}

#[cfg(feature = "semantic")]
pub use onnx::{asset_dir, OnnxEncoder};

#[cfg(feature = "semantic")]
fn hf_token_count(prefixed: &str) -> Option<usize> {
    onnx::hf_token_count(prefixed)
}

#[cfg(feature = "semantic")]
mod onnx {
    use super::*;
    use anyhow::{anyhow, Context};
    use ort::session::Session;
    use ort::value::Tensor;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};
    use tokenizers::Tokenizer;

    #[derive(Debug, Clone, serde::Deserialize)]
    struct Manifest {
        dimensions: usize,
        max_tokens: usize,
        prefixes: Prefixes,
        tokenizer: HashedFile,
        artifacts: Artifacts,
        graph: Graph,
    }

    #[derive(Debug, Clone, serde::Deserialize)]
    struct Prefixes {
        query: String,
        passage: String,
    }

    #[derive(Debug, Clone, serde::Deserialize)]
    struct HashedFile {
        sha256: String,
    }

    #[derive(Debug, Clone, serde::Deserialize)]
    struct Artifacts {
        int8: Artifact,
        fp32: Artifact,
    }

    #[derive(Debug, Clone, serde::Deserialize)]
    struct Artifact {
        file: String,
        sha256: String,
    }

    #[derive(Debug, Clone, serde::Deserialize)]
    struct Graph {
        inputs: Vec<String>,
        output: String,
    }

    #[derive(Clone, Copy)]
    enum Weights {
        Int8,
        Fp32,
    }

    pub struct OnnxEncoder {
        tokenizer: Tokenizer,
        session: Mutex<Session>,
        output_name: String,
    }

    impl OnnxEncoder {
        pub fn open() -> Result<Self> {
            Self::load(&asset_dir(), Weights::Int8)
        }

        pub fn open_fp32() -> Result<Self> {
            Self::load(&asset_dir(), Weights::Fp32)
        }

        pub fn open_from(dir: &Path) -> Result<Self> {
            Self::load(dir, Weights::Int8)
        }

        fn load(dir: &Path, weights: Weights) -> Result<Self> {
            let manifest = load_manifest()?;
            if manifest.dimensions != DIMENSIONS || manifest.max_tokens != MAX_TOKENS {
                bail!("e5-small manifest dimensions or max tokens do not match the encoder");
            }
            if manifest.prefixes.query != QUERY_PREFIX
                || manifest.prefixes.passage != PASSAGE_PREFIX
            {
                bail!("e5-small manifest prefixes do not match the encoder");
            }
            let tokenizer_path = find_file(dir, "tokenizer.json")
                .ok_or_else(|| anyhow!("missing tokenizer.json under {}", dir.display()))?;
            verify_hash(&tokenizer_path, &manifest.tokenizer.sha256)?;
            let artifact = match weights {
                Weights::Int8 => &manifest.artifacts.int8,
                Weights::Fp32 => &manifest.artifacts.fp32,
            };
            let model_path = find_file(dir, &artifact.file).ok_or_else(|| {
                anyhow!(
                    "missing verified model {} under {}",
                    artifact.file,
                    dir.display()
                )
            })?;
            verify_hash(&model_path, &artifact.sha256)?;
            let tokenizer = Tokenizer::from_file(&tokenizer_path)
                .map_err(|e| anyhow!("tokenizer load failed: {e}"))?;
            let env = runtime_env()?;
            let mut session = Session::builder(env)
                .map_err(|e| anyhow!("{e}"))?
                .commit_from_file(&model_path)
                .map_err(|e| anyhow!("onnx load failed: {e}"))?;
            verify_graph(&session, &manifest.graph)?;
            let _ = &mut session;
            Ok(Self {
                tokenizer,
                session: Mutex::new(session),
                output_name: manifest.graph.output,
            })
        }

        fn encode_one(&self, text: &str) -> Result<Vec<f32>> {
            let encoding = self
                .tokenizer
                .encode(text, true)
                .map_err(|e| anyhow!("tokenize failed: {e}"))?;
            let mut ids: Vec<i64> = encoding.get_ids().iter().map(|&id| id as i64).collect();
            let mut mask: Vec<i64> = encoding
                .get_attention_mask()
                .iter()
                .map(|&m| m as i64)
                .collect();
            if ids.len() != mask.len() {
                bail!("tokenizer produced mismatched ids and attention mask");
            }
            if ids.len() > MAX_TOKENS {
                ids.truncate(MAX_TOKENS - 1);
                mask.truncate(MAX_TOKENS - 1);
                ids.push(2);
                mask.push(1);
            }
            if ids.is_empty() {
                bail!("tokenizer produced an empty sequence");
            }
            let seq = ids.len();
            let types = vec![0i64; seq];
            let input_ids = Tensor::from_array(([1usize, seq], ids)).map_err(|e| anyhow!("{e}"))?;
            let attention =
                Tensor::from_array(([1usize, seq], mask.clone())).map_err(|e| anyhow!("{e}"))?;
            let token_types =
                Tensor::from_array(([1usize, seq], types)).map_err(|e| anyhow!("{e}"))?;
            let mut session = self
                .session
                .lock()
                .map_err(|_| anyhow!("onnx session lock poisoned"))?;
            let outputs = session
                .run(ort::inputs! {
                    "input_ids" => input_ids,
                    "attention_mask" => attention,
                    "token_type_ids" => token_types,
                })
                .map_err(|e| anyhow!("onnx inference failed: {e}"))?;
            let (shape, data) = outputs[self.output_name.as_str()]
                .try_extract_tensor::<f32>()
                .map_err(|e| anyhow!("{e}"))?;
            if shape.len() != 3 || shape[0] != 1 || shape[1] as usize != seq {
                bail!("unexpected last_hidden_state shape {shape:?}");
            }
            let dim = shape[2] as usize;
            if dim != DIMENSIONS {
                bail!("model hidden size {dim} != {DIMENSIONS}");
            }
            if data.iter().any(|x| !x.is_finite()) {
                bail!("model produced a non-finite hidden state");
            }
            let mut rows = Vec::with_capacity(seq);
            for t in 0..seq {
                let begin = t * dim;
                rows.push(data[begin..begin + dim].to_vec());
            }
            let mask_u8: Vec<u8> = mask.iter().map(|&m| if m == 0 { 0 } else { 1 }).collect();
            let pooled = pool(&rows, &mask_u8, DIMENSIONS)
                .ok_or_else(|| anyhow!("masked pooling rejected the hidden states"))?;
            validate_embedding(&pooled)?;
            Ok(pooled)
        }
    }

    impl Encoder for OnnxEncoder {
        fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            texts.iter().map(|text| self.encode_one(text)).collect()
        }
    }

    pub fn asset_dir() -> PathBuf {
        if let Ok(path) = std::env::var("PITH_E5_ASSETS") {
            return PathBuf::from(path);
        }
        dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("pith")
            .join("models")
            .join("e5-small")
    }

    pub fn hf_token_count(prefixed: &str) -> Option<usize> {
        static TOKENIZER: OnceLock<Option<Tokenizer>> = OnceLock::new();
        let tokenizer = TOKENIZER.get_or_init(|| load_verified_tokenizer().ok());
        let tokenizer = tokenizer.as_ref()?;
        let encoding = tokenizer.encode(prefixed, true).ok()?;
        Some(encoding.get_ids().len())
    }

    fn load_verified_tokenizer() -> Result<Tokenizer> {
        let manifest = load_manifest()?;
        let path = find_file(&asset_dir(), "tokenizer.json")
            .ok_or_else(|| anyhow!("missing tokenizer.json"))?;
        verify_hash(&path, &manifest.tokenizer.sha256)?;
        Tokenizer::from_file(&path).map_err(|e| anyhow!("tokenizer load failed: {e}"))
    }

    fn load_manifest() -> Result<Manifest> {
        serde_json::from_str(MANIFEST_JSON).context("parse e5-small.json")
    }

    fn runtime_env() -> Result<&'static ort::environment::Environment> {
        static ENV: OnceLock<ort::environment::Environment> = OnceLock::new();
        static LOCK: Mutex<()> = Mutex::new(());
        if let Some(env) = ENV.get() {
            return Ok(env);
        }
        let _guard = LOCK
            .lock()
            .map_err(|_| anyhow!("onnx environment lock poisoned"))?;
        if let Some(env) = ENV.get() {
            return Ok(env);
        }
        let env = ort::init()
            .build()
            .map_err(|e| anyhow!("onnx runtime init failed: {e}"))?;
        ENV.set(env)
            .map_err(|_| anyhow!("onnx runtime environment already set"))?;
        ENV.get()
            .ok_or_else(|| anyhow!("onnx runtime environment missing"))
    }

    fn verify_graph(session: &Session, graph: &Graph) -> Result<()> {
        let inputs: Vec<&str> = session.inputs().iter().map(|o| o.name()).collect();
        if inputs != graph.inputs.iter().map(String::as_str).collect::<Vec<_>>() {
            bail!("onnx graph inputs {inputs:?} do not match the manifest");
        }
        let outputs: Vec<&str> = session.outputs().iter().map(|o| o.name()).collect();
        if outputs.as_slice() != [graph.output.as_str()] {
            bail!("onnx graph outputs {outputs:?} do not match the manifest");
        }
        Ok(())
    }

    fn verify_hash(path: &Path, expected: &str) -> Result<()> {
        let actual = sha256_file(path)?;
        if actual != expected {
            bail!(
                "hash mismatch for {}: got {actual}, expected {expected}",
                path.display()
            );
        }
        Ok(())
    }

    fn sha256_file(path: &Path) -> Result<String> {
        let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    fn find_file(root: &Path, relative: &str) -> Option<PathBuf> {
        let direct = root.join(relative);
        if direct.is_file() {
            return Some(direct);
        }
        let name = Path::new(relative)
            .file_name()
            .map(|n| root.join(n))
            .filter(|p| p.is_file());
        if name.is_some() {
            return name;
        }
        for prefix in ["xenova", "intfloat"] {
            let nested = root.join(prefix).join(relative);
            if nested.is_file() {
                return Some(nested);
            }
            if let Some(file_name) = Path::new(relative).file_name() {
                let flat = root.join(prefix).join(file_name);
                if flat.is_file() {
                    return Some(flat);
                }
            }
        }
        None
    }
}
