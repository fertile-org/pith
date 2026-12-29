//! Local model assets: status, opt-in download, digest check. Never downloads on launch.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MANIFEST_JSON: &str = include_str!("../../models/e5-small.json");
const TOKENIZER_BYTES: u64 = 17_082_730;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AssetStatus {
    pub opted_in: bool,
    pub paused: bool,
    pub deferred: bool,
    pub disabled: bool,
    pub downloaded: bool,
    pub download_bytes: u64,
    pub license: String,
    pub storage_bytes: u64,
    pub provider: String,
    pub progress_bytes: u64,
    pub progress_total: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Manifest {
    license: License,
    runtime: Runtime,
    tokenizer: HashedFile,
    artifacts: Artifacts,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct License {
    spdx: String,
    redistribution: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Runtime {
    provider: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct HashedFile {
    file: String,
    sha256: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Artifacts {
    int8: Artifact,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Artifact {
    repo: String,
    revision: String,
    file: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct InstallState {
    opted_in: bool,
    paused: bool,
    deferred: bool,
    disabled: bool,
    progress_bytes: u64,
    error: Option<String>,
}

pub fn cache_dir() -> PathBuf {
    if let Ok(path) = std::env::var("PITH_E5_ASSETS") {
        return PathBuf::from(path);
    }
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pith")
        .join("models")
        .join("e5-small")
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join("install.json")
}

fn load_manifest() -> Result<Manifest> {
    serde_json::from_str(MANIFEST_JSON).context("parse e5-small.json")
}

fn load_state(dir: &Path) -> InstallState {
    fs::read_to_string(state_path(dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, state: &InstallState) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(state_path(dir), serde_json::to_vec_pretty(state)?)?;
    Ok(())
}

fn file_ok(path: &Path, sha256: &str) -> bool {
    sha256_file(path).ok().as_deref() == Some(sha256)
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

fn find_cached(dir: &Path, relative: &str) -> Option<PathBuf> {
    let direct = dir.join(relative);
    if direct.is_file() {
        return Some(direct);
    }
    let name = Path::new(relative).file_name()?;
    let flat = dir.join(name);
    if flat.is_file() {
        return Some(flat);
    }
    for prefix in ["xenova", "intfloat"] {
        let nested = dir.join(prefix).join(relative);
        if nested.is_file() {
            return Some(nested);
        }
        let nested_flat = dir.join(prefix).join(name);
        if nested_flat.is_file() {
            return Some(nested_flat);
        }
    }
    None
}

pub fn assets_ready_in(dir: &Path) -> bool {
    let Ok(manifest) = load_manifest() else {
        return false;
    };
    let tokenizer = find_cached(dir, &manifest.tokenizer.file);
    let model = find_cached(dir, &manifest.artifacts.int8.file);
    tokenizer
        .as_ref()
        .is_some_and(|p| file_ok(p, &manifest.tokenizer.sha256))
        && model
            .as_ref()
            .is_some_and(|p| file_ok(p, &manifest.artifacts.int8.sha256))
}

pub fn status() -> Result<AssetStatus> {
    status_in(&cache_dir())
}

pub fn status_in(dir: &Path) -> Result<AssetStatus> {
    let manifest = load_manifest()?;
    let state = load_state(dir);
    let download_bytes = manifest.artifacts.int8.size + TOKENIZER_BYTES;
    let mut storage_bytes = 0;
    if dir.exists() {
        storage_bytes = dir_size(dir).unwrap_or(0);
    }
    Ok(AssetStatus {
        opted_in: state.opted_in,
        paused: state.paused,
        deferred: state.deferred,
        disabled: state.disabled,
        downloaded: assets_ready_in(dir),
        download_bytes,
        license: format!(
            "{} ({})",
            manifest.license.spdx, manifest.license.redistribution
        ),
        storage_bytes: storage_bytes.max(download_bytes),
        provider: format!("Local {} · no cloud embedding", manifest.runtime.provider),
        progress_bytes: state.progress_bytes,
        progress_total: download_bytes,
        error: state.error,
    })
}

fn dir_size(path: &Path) -> Result<u64> {
    let mut total = 0;
    if path.is_file() {
        return Ok(path.metadata()?.len());
    }
    if !path.is_dir() {
        return Ok(0);
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        total += dir_size(&entry.path())?;
    }
    Ok(total)
}

pub fn defer() -> Result<AssetStatus> {
    defer_in(&cache_dir())
}

pub fn defer_in(dir: &Path) -> Result<AssetStatus> {
    let mut state = load_state(dir);
    state.deferred = true;
    state.opted_in = false;
    save_state(dir, &state)?;
    status_in(dir)
}

pub fn disable() -> Result<AssetStatus> {
    disable_in(&cache_dir())
}

pub fn disable_in(dir: &Path) -> Result<AssetStatus> {
    let mut state = load_state(dir);
    state.disabled = true;
    save_state(dir, &state)?;
    status_in(dir)
}

pub fn enable() -> Result<AssetStatus> {
    let dir = cache_dir();
    let mut state = load_state(&dir);
    state.disabled = false;
    save_state(&dir, &state)?;
    status_in(&dir)
}

pub fn pause() -> Result<AssetStatus> {
    pause_in(&cache_dir())
}

pub fn pause_in(dir: &Path) -> Result<AssetStatus> {
    let mut state = load_state(dir);
    state.paused = true;
    save_state(dir, &state)?;
    status_in(dir)
}

pub fn remove() -> Result<AssetStatus> {
    remove_in(&cache_dir())
}

pub fn remove_in(dir: &Path) -> Result<AssetStatus> {
    if dir.exists() {
        for name in [
            "tokenizer.json",
            "model_quantized.onnx",
            "onnx/model_quantized.onnx",
            "xenova/tokenizer.json",
            "xenova/model_quantized.onnx",
            "xenova/onnx/model_quantized.onnx",
        ] {
            let path = dir.join(name);
            if path.is_file() {
                fs::remove_file(path)?;
            }
        }
    }
    let mut state = load_state(dir);
    state.opted_in = false;
    state.progress_bytes = 0;
    state.error = None;
    save_state(dir, &state)?;
    status_in(dir)
}

/// Stream one artifact to a temporary file, enforce a size limit, verify SHA-256, then rename.
pub fn install_from_reader(
    reader: &mut dyn Read,
    dest: &Path,
    expected_sha: &str,
    size_limit: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_file_name(format!(
        "{}.tmp",
        dest.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download")
    ));
    let result = (|| -> Result<()> {
        let mut file = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("download cancelled");
            }
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > size_limit {
                bail!("download exceeded size limit of {size_limit} bytes");
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            progress(written);
        }
        file.sync_all()?;
        drop(file);
        let actual = hex::encode(hasher.finalize());
        if actual != expected_sha {
            bail!(
                "hash mismatch for {}: got {actual}, expected {expected_sha}",
                dest.display()
            );
        }
        fs::rename(&tmp, dest).with_context(|| format!("renaming {}", dest.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub trait ArtifactSource {
    fn open(&self, url: &str) -> Result<Box<dyn Read>>;
}

pub struct MapSource {
    pub files: Vec<(String, PathBuf)>,
}

impl ArtifactSource for MapSource {
    fn open(&self, url: &str) -> Result<Box<dyn Read>> {
        let path = self
            .files
            .iter()
            .find(|(key, _)| key == url)
            .map(|(_, path)| path)
            .with_context(|| format!("missing test artifact {url}"))?;
        Ok(Box::new(File::open(path)?))
    }
}

pub fn artifact_urls() -> Result<Vec<(String, String, String, u64)>> {
    let manifest = load_manifest()?;
    let tok = format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        manifest.artifacts.int8.repo, manifest.artifacts.int8.revision, manifest.tokenizer.file
    );
    let model = format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        manifest.artifacts.int8.repo,
        manifest.artifacts.int8.revision,
        manifest.artifacts.int8.file
    );
    Ok(vec![
        (
            tok,
            manifest.tokenizer.file,
            manifest.tokenizer.sha256,
            TOKENIZER_BYTES,
        ),
        (
            model,
            manifest.artifacts.int8.file,
            manifest.artifacts.int8.sha256,
            manifest.artifacts.int8.size,
        ),
    ])
}

/// Download after explicit opt-in. Launch never calls this.
pub fn download_with(
    dir: &Path,
    source: &dyn ArtifactSource,
    cancel: &AtomicBool,
) -> Result<AssetStatus> {
    let mut state = load_state(dir);
    if !state.opted_in {
        bail!("model download requires explicit opt-in");
    }
    if state.deferred {
        bail!("model download was deferred");
    }
    if state.disabled {
        bail!("local embeddings are disabled");
    }
    state.paused = false;
    state.error = None;
    save_state(dir, &state)?;
    fs::create_dir_all(dir)?;
    let mut progress_bytes = 0u64;
    for (url, relative, sha, size) in artifact_urls()? {
        if cancel.load(Ordering::Relaxed) || load_state(dir).paused {
            let mut state = load_state(dir);
            state.paused = true;
            state.progress_bytes = progress_bytes;
            save_state(dir, &state)?;
            bail!("download cancelled");
        }
        let dest = dir.join(&relative);
        if dest.is_file() && file_ok(&dest, &sha) {
            progress_bytes += size;
            continue;
        }
        let mut reader = PauseReader {
            inner: source.open(&url)?,
            dir,
            cancel,
        };
        let start = progress_bytes;
        install_from_reader(
            &mut reader,
            &dest,
            &sha,
            size.saturating_add(1024),
            cancel,
            &mut |n| {
                let mut state = load_state(dir);
                if state.paused {
                    return;
                }
                state.progress_bytes = start + n;
                let _ = save_state(dir, &state);
            },
        )?;
        progress_bytes += size;
    }
    let mut state = load_state(dir);
    state.progress_bytes = progress_bytes;
    state.error = None;
    save_state(dir, &state)?;
    status_in(dir)
}

pub fn opt_in() -> Result<AssetStatus> {
    opt_in_in(&cache_dir())
}

pub fn opt_in_in(dir: &Path) -> Result<AssetStatus> {
    let mut state = load_state(dir);
    state.opted_in = true;
    state.deferred = false;
    state.paused = false;
    save_state(dir, &state)?;
    status_in(dir)
}

pub fn retry_with(
    dir: &Path,
    source: &dyn ArtifactSource,
    cancel: &AtomicBool,
) -> Result<AssetStatus> {
    let mut state = load_state(dir);
    if !state.opted_in {
        bail!("model download requires explicit opt-in");
    }
    state.paused = false;
    state.error = None;
    save_state(dir, &state)?;
    download_with(dir, source, cancel)
}

/// Production download. Tests use [`download_with`] and local doubles.
pub fn download_opt_in(cancel: &AtomicBool) -> Result<AssetStatus> {
    download_opt_in_in(&cache_dir(), cancel)
}

pub fn download_opt_in_in(dir: &Path, cancel: &AtomicBool) -> Result<AssetStatus> {
    opt_in_in(dir)?;
    download_with(dir, &HttpSource, cancel)
}

struct PauseReader<'a> {
    inner: Box<dyn Read>,
    dir: &'a Path,
    cancel: &'a AtomicBool,
}

impl Read for PauseReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("download cancelled"));
        }
        if load_state(self.dir).paused {
            return Err(std::io::Error::other("download paused"));
        }
        self.inner.read(buf)
    }
}

struct HttpSource;

impl ArtifactSource for HttpSource {
    fn open(&self, url: &str) -> Result<Box<dyn Read>> {
        http_get(url)
    }
}

fn http_get(url: &str) -> Result<Box<dyn Read>> {
    let response = ureq::get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    Ok(Box::new(response.into_body().into_reader()))
}

pub fn embeddings_disabled() -> bool {
    load_state(&cache_dir()).disabled
}

static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn request_cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

pub fn clear_cancel() {
    CANCEL.store(false, Ordering::Relaxed);
}

pub fn cancel_flag() -> &'static AtomicBool {
    &CANCEL
}
