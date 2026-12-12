//! Replay recorded replies, and record them from a live model.

use super::{JsonRequest, Model, ModelError};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn key(req: &JsonRequest) -> String {
    let mut h = Sha256::new();
    h.update(req.system.as_bytes());
    h.update([0u8]);
    h.update(req.user.as_bytes());
    hex::encode(h.finalize())
}

pub struct Replay {
    dir: PathBuf,
}

impl Replay {
    pub fn from_dir(dir: &Path) -> Replay {
        Replay { dir: dir.to_path_buf() }
    }
}

impl Model for Replay {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        let k = key(req);
        let text = std::fs::read_to_string(self.dir.join(format!("{k}.json")))
            .map_err(|_| ModelError::Unavailable(format!("no recording {k}")))?;
        serde_json::from_str(&text).map_err(|e| ModelError::BadOutput(format!("recording {k}: {e}")))
    }

    fn label(&self) -> String {
        "replay".into()
    }
}

pub struct Recorder<M: Model> {
    inner: M,
    dir: PathBuf,
}

impl<M: Model> Recorder<M> {
    pub fn new(inner: M, dir: &Path) -> Recorder<M> {
        Recorder { inner, dir: dir.to_path_buf() }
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
}
