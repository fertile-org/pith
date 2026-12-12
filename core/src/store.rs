//! Append-only fact store. A batch is complete only once its end marker is
//! written (last); `load` ignores everything from batches without one.

use crate::entities::EntityRecord;
use crate::ids::{BatchId, NoteId};
use crate::kb::Kb;
use crate::records::{FiledLine, Outcome, Record};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const ENTITIES: &str = "entities.jsonl";
const FILED: &str = "filed.jsonl";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Knowledge {
    pub records: Vec<Record>,
    pub entities: Vec<EntityRecord>,
    pub filed: Vec<FiledLine>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum FiledEntry {
    FiledLine(FiledLine),
    BatchEnd { batch: BatchId, at: DateTime<FixedOffset> },
}

fn append_lines<T: Serialize>(path: &Path, items: &[T]) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let mut buf = String::new();
    for i in items {
        buf.push_str(&serde_json::to_string(i)?);
        buf.push('\n');
    }
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    // A torn tail must not swallow the first new line.
    let len = f.metadata()?.len();
    if len > 0 {
        f.seek(SeekFrom::Start(len - 1))?;
        let mut last = [0u8; 1];
        f.read_exact(&mut last)?;
        if last[0] != b'\n' {
            buf.insert(0, '\n');
        }
    }
    f.write_all(buf.as_bytes())?;
    f.sync_all()?;
    Ok(())
}

fn write_batch(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    at: DateTime<FixedOffset>,
    end_marker: bool,
) -> Result<()> {
    let dir = kb.facts_dir();
    fs::create_dir_all(&dir)?;
    append_lines(&dir.join(ENTITIES), entities)?;
    let month = dir.join(format!("{}.jsonl", at.format("%Y-%m")));
    append_lines(&month, records)?;
    let mut entries: Vec<FiledEntry> = filed.iter().cloned().map(FiledEntry::FiledLine).collect();
    if end_marker {
        entries.push(FiledEntry::BatchEnd { batch: batch.clone(), at });
    }
    append_lines(&dir.join(FILED), &entries)
}

/// Write one batch: entities, records, filed lines, then the end marker last.
pub fn append_batch(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    at: DateTime<FixedOffset>,
) -> Result<()> {
    write_batch(kb, batch, records, entities, filed, at, true)
}

/// Test-only: simulates a crash before the end marker was written.
#[doc(hidden)]
pub fn append_batch_without_end_marker(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    at: DateTime<FixedOffset>,
) -> Result<()> {
    write_batch(kb, batch, records, entities, filed, at, false)
}

/// Parse a JSONL file. A final line without a newline that fails to parse is
/// a torn write and skipped; any other bad line is an error.
fn read_jsonl<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let complete = text.ends_with('\n');
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<T>(line) {
            Ok(v) => out.push(v),
            // A torn write (EOF mid-value) is skipped: at the tail, or anywhere
            // once a later append repaired the tail with a newline.
            Err(e) if e.is_eof() || (i == lines.len() - 1 && !complete) => {}
            Err(e) => bail!("{}:{}: {}", path.display(), i + 1, e),
        }
    }
    Ok(out)
}

fn is_month_file(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else { return false };
    let b = name.as_bytes();
    name.len() == "YYYY-MM.jsonl".len()
        && name.ends_with(".jsonl")
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
}

fn sorted_dir(path: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(path)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    v.sort();
    Ok(v)
}

fn is_failed(l: &FiledLine) -> bool {
    matches!(l.outcome, Outcome::Failed { .. })
}

/// Read every device folder and apply the completeness and dedupe rules.
pub fn load(kb: &Kb) -> Result<Knowledge> {
    let mut records = Vec::new();
    let mut entities = Vec::new();
    let mut lines = Vec::new();
    let mut ends: HashMap<BatchId, DateTime<FixedOffset>> = HashMap::new();

    let root = kb.facts_root();
    if root.is_dir() {
        for dev in sorted_dir(&root)?.into_iter().filter(|p| p.is_dir()) {
            for path in sorted_dir(&dev)? {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == ENTITIES {
                    entities.extend(read_jsonl::<EntityRecord>(&path)?);
                } else if name == FILED {
                    for e in read_jsonl::<FiledEntry>(&path)? {
                        match e {
                            FiledEntry::FiledLine(l) => lines.push(l),
                            FiledEntry::BatchEnd { batch, at } => {
                                ends.entry(batch).and_modify(|x| *x = (*x).min(at)).or_insert(at);
                            }
                        }
                    }
                } else if is_month_file(&path) {
                    records.extend(read_jsonl::<Record>(&path)?);
                }
            }
        }
    }

    // Per note, the complete batch with the earliest end marker wins; failed
    // lines never take part.
    let mut winner: HashMap<NoteId, (DateTime<FixedOffset>, BatchId)> = HashMap::new();
    for l in lines.iter().filter(|l| ends.contains_key(&l.batch) && !is_failed(l)) {
        let key = (ends[&l.batch], l.batch.clone());
        winner
            .entry(l.note.clone())
            .and_modify(|w| {
                if key < *w {
                    *w = key.clone();
                }
            })
            .or_insert(key);
    }
    let keeps = |note: &NoteId, batch: &BatchId| winner.get(note).map_or(true, |w| &w.1 == batch);

    entities.retain(|e| ends.contains_key(&e.batch));
    lines.retain(|l| ends.contains_key(&l.batch) && (is_failed(l) || keeps(&l.note, &l.batch)));
    records.retain(|r| match r {
        Record::Fact(f) => ends.contains_key(&f.batch) && keeps(&f.note, &f.batch),
        Record::Correction(c) => ends.contains_key(&c.batch),
    });
    Ok(Knowledge { records, entities, filed: lines })
}
