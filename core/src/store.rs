//! Append-only fact store. A batch is complete only once its end marker is
//! written (last); `load` ignores everything from batches without one.

use crate::entities::EntityRecord;
use crate::ids::{BatchId, NoteId};
use crate::kb::Kb;
use crate::records::{FiledLine, Outcome, Record};
use anyhow::{Context, Result};
use chrono::{DateTime, FixedOffset};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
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
    /// Complete-batch end times from `FiledEntry::BatchEnd` (earliest per batch).
    pub batch_ends: BTreeMap<BatchId, DateTime<FixedOffset>>,
    /// Lines skipped while loading (path:line: reason).
    pub warnings: Vec<String>,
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
    crate::knowledge_format::check(&kb.root)?;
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

/// Parse a JSONL file byte by byte. A line that does not parse (a torn write,
/// a broken multi-byte character, NUL padding) is skipped with a warning, so
/// one bad line never hides the complete batches around it.
fn read_jsonl<T: DeserializeOwned>(path: &Path, warnings: &mut Vec<String>) -> Result<Vec<T>> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out = Vec::new();
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<T>(line) {
            Ok(v) => out.push(v),
            Err(e) => warnings.push(format!("{}:{}: skipped a line that does not parse: {e}", path.display(), i + 1)),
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
    let mut warnings = Vec::new();

    let root = kb.facts_root();
    if root.is_dir() {
        for dev in sorted_dir(&root)?.into_iter().filter(|p| p.is_dir()) {
            for path in sorted_dir(&dev)? {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == ENTITIES {
                    entities.extend(read_jsonl::<EntityRecord>(&path, &mut warnings)?);
                } else if name == FILED {
                    for e in read_jsonl::<FiledEntry>(&path, &mut warnings)? {
                        match e {
                            FiledEntry::FiledLine(l) => lines.push(l),
                            FiledEntry::BatchEnd { batch, at } => {
                                ends.entry(batch).and_modify(|x| *x = (*x).min(at)).or_insert(at);
                            }
                        }
                    }
                } else if is_month_file(&path) {
                    records.extend(read_jsonl::<Record>(&path, &mut warnings)?);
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
    let batch_ends: BTreeMap<BatchId, DateTime<FixedOffset>> = ends.into_iter().collect();
    Ok(Knowledge { records, entities, filed: lines, batch_ends, warnings })
}
