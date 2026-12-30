//! Replay recorded replies, and record them from a live model.

use super::{bound_reply, JsonRequest, Model, ModelError, MAX_MODEL_REPLY_BYTES};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn key(req: &JsonRequest) -> String {
    let mut h = Sha256::new();
    h.update(req.system.as_bytes());
    h.update([0u8]);
    h.update(req.user.as_bytes());
    hex::encode(h.finalize())
}

fn read_recording(dir: &Path, req: &JsonRequest) -> Result<Value, ModelError> {
    let k = key(req);
    let path = dir.join(format!("{k}.json"));
    let meta = std::fs::metadata(&path)
        .map_err(|_| ModelError::Unavailable(format!("no recording {k}")))?;
    if meta.len() > MAX_MODEL_REPLY_BYTES as u64 {
        return Err(ModelError::BadOutput(format!(
            "recording {k} exceeds {MAX_MODEL_REPLY_BYTES} bytes"
        )));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|_| ModelError::Unavailable(format!("no recording {k}")))?;
    bound_reply(&text)?;
    serde_json::from_str(&text).map_err(|e| ModelError::BadOutput(format!("recording {k}: {e}")))
}

pub struct Replay {
    dir: PathBuf,
}

impl Replay {
    pub fn from_dir(dir: &Path) -> Replay {
        Replay {
            dir: dir.to_path_buf(),
        }
    }
}

impl Model for Replay {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        read_recording(&self.dir, req)
    }

    fn label(&self) -> String {
        "replay".into()
    }

    fn enforces_deadline(&self) -> bool {
        true
    }

    fn complete_json_until(
        &self,
        req: &JsonRequest,
        remaining: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ModelError> {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(ModelError::Cancelled);
        }
        if remaining.is_zero() {
            return Err(ModelError::Timeout);
        }
        self.complete_json(req)
    }
}

pub struct Recorder<M: Model> {
    inner: M,
    dir: PathBuf,
}

impl<M: Model> Recorder<M> {
    pub fn new(inner: M, dir: &Path) -> Recorder<M> {
        Recorder {
            inner,
            dir: dir.to_path_buf(),
        }
    }
}

impl<M: Model> Model for Recorder<M> {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        let v = self.inner.complete_json(req)?;
        let write = std::fs::create_dir_all(&self.dir).and_then(|_| {
            std::fs::write(
                self.dir.join(format!("{}.json", key(req))),
                serde_json::to_string_pretty(&v).unwrap_or_default(),
            )
        });
        write.map_err(|e| ModelError::Unavailable(format!("cannot write recording: {e}")))?;
        Ok(v)
    }

    fn label(&self) -> String {
        format!("recorder({})", self.inner.label())
    }

    fn enforces_deadline(&self) -> bool {
        self.inner.enforces_deadline()
    }

    fn complete_json_until(
        &self,
        req: &JsonRequest,
        remaining: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ModelError> {
        let v = self.inner.complete_json_until(req, remaining, cancel)?;
        let write = std::fs::create_dir_all(&self.dir).and_then(|_| {
            std::fs::write(
                self.dir.join(format!("{}.json", key(req))),
                serde_json::to_string_pretty(&v).unwrap_or_default(),
            )
        });
        write.map_err(|e| ModelError::Unavailable(format!("cannot write recording: {e}")))?;
        Ok(v)
    }
}
