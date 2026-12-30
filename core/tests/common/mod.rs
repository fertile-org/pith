#![allow(dead_code)]
//! Shared helpers: a throwaway KB, notes, and recorded model replies built
//! through the same request path the filer uses.

pub mod personal;

use chrono::{DateTime, Duration, FixedOffset};
use pith_core::config::Config;
use pith_core::extract::{self, BatchContext};
use pith_core::filer::{self, BatchReport};
use pith_core::inbox::{self, Note};
use pith_core::kb::Kb;
use pith_core::llm::replay::{Recorder, Replay};
use pith_core::llm::{JsonRequest, Model, ModelError};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

pub fn t0() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap()
}

pub fn secs(s: i64) -> Duration {
    Duration::seconds(s)
}

fn disable_git_auto_maintenance(kb: &Kb) {
    for (key, value) in [("gc.auto", "0"), ("maintenance.auto", "false")] {
        let status = Command::new("git")
            .args(["config", "--local", key, value])
            .current_dir(&kb.root)
            .status()
            .unwrap();
        assert!(status.success(), "git config --local {key} {value} failed");
    }
}

pub fn setup() -> (TempDir, Kb) {
    let dir = TempDir::new().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    disable_git_auto_maintenance(&kb);
    (dir, kb)
}

/// Pin a disposable knowledge base to format 1. New stores start on format 2.
pub fn format_one(kb: &Kb) {
    std::fs::write(kb.facts_root().join("FORMAT"), "1\n").unwrap();
}

pub fn add(kb: &Kb, text: &str, at: DateTime<FixedOffset>) -> Note {
    inbox::append(kb, text, at).unwrap()
}

/// The extraction context the filer will build for `batch` right now.
pub fn ctx(kb: &Kb, batch: &[Note]) -> BatchContext {
    pith_core::memory::Memory::load(kb)
        .unwrap()
        .filing_search(kb, batch, &Config::default())
        .unwrap()
        .0
}

struct Canned(Value);

impl Model for Canned {
    fn complete_json(&self, _: &JsonRequest) -> Result<Value, ModelError> {
        Ok(self.0.clone())
    }
    fn label(&self) -> String {
        "canned".into()
    }
}

/// Write the recording that answers `req` with `reply` into `dir`.
pub fn record(dir: &Path, req: &JsonRequest, reply: Value) {
    Recorder::new(Canned(reply), dir).complete_json(req).unwrap();
}

/// Record `reply` for the filer's first request on `batch`.
pub fn record_batch(dir: &Path, kb: &Kb, batch: &[Note], reply: Value) {
    record(dir, &extract::request(&ctx(kb, batch)), reply);
}

/// Record and run one batch; returns the report.
pub fn file(kb: &Kb, rec_dir: &Path, batch: &[Note], reply: Value, now: DateTime<FixedOffset>) -> BatchReport {
    record_batch(rec_dir, kb, batch, reply);
    filer::file_batch(kb, &Replay::from_dir(rec_dir), &Config::default(), batch, now).unwrap()
}
