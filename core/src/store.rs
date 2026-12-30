//! Append-only fact store. A batch is complete only once its end marker is
//! written (last); `load` ignores everything from batches without one.

use crate::assertions::{eligible, Assertion, AssertionBody, DecisionAction};
use crate::entities::{EntityOp, EntityRecord};
use crate::ids::{AssertionId, BatchId, FactId, NoteId};
use crate::inbox::{self, Note};
use crate::kb::Kb;
use crate::records::{Correction, CorrectionOp, Fact, FactBody, FiledLine, ItemOp, Outcome, Record};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, FixedOffset};
use regex::bytes::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const ENTITIES: &str = "entities.jsonl";
const FILED: &str = "filed.jsonl";
const MEMORY: &str = "memory.jsonl";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Knowledge {
    pub records: Vec<Record>,
    /// The versioned identity rules apply to filing in knowledge format 2.
    pub scoped_identity: bool,
    pub entities: Vec<EntityRecord>,
    /// Complete assertions with eligible provenance, ordered by ID.
    pub assertions: Vec<Assertion>,
    pub filed: Vec<FiledLine>,
    /// Complete-batch end times from `FiledEntry::BatchEnd` (earliest per batch).
    pub batch_ends: BTreeMap<BatchId, DateTime<FixedOffset>>,
    /// Lines skipped while loading (path:line: reason).
    pub warnings: Vec<String>,
    /// Note capture times used to replay item projects the same way State does.
    /// Not persisted; filled when knowledge is loaded or assembled with notes.
    pub captured: BTreeMap<NoteId, DateTime<FixedOffset>>,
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
    let buf = encode_lines(items)?;
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    append_encoded_lines(&mut f, buf)
}

fn encode_lines<T: Serialize>(items: &[T]) -> Result<String> {
    let mut buf = String::new();
    for item in items {
        buf.push_str(&serde_json::to_string(item)?);
        buf.push('\n');
    }
    Ok(buf)
}

fn append_encoded_lines(f: &mut File, mut buf: String) -> Result<()> {
    // A torn tail must not swallow the first new line.
    let len = f.metadata()?.len();
    if len > 0 {
        f.seek(SeekFrom::End(-1))?;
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

fn stage_memory_append(
    kb: &Kb,
    path: &Path,
    assertions: &[Assertion],
) -> Result<tempfile::NamedTempFile> {
    // .pith is outside the committed paths. A crash before publication can
    // leave a temp file behind without exposing even a prefix of a new row.
    let mut staged = tempfile::Builder::new()
        .prefix("memory-append-")
        .tempfile_in(kb.pith_dir())?;
    match File::open(path) {
        Ok(mut existing) => {
            io::copy(&mut existing, staged.as_file_mut())?;
            staged
                .as_file()
                .set_permissions(existing.metadata()?.permissions())?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("opening {}", path.display())),
    }
    append_encoded_lines(staged.as_file_mut(), encode_lines(assertions)?)?;
    Ok(staged)
}

fn append_memory(kb: &Kb, dir: &Path, assertions: &[Assertion]) -> Result<()> {
    if assertions.is_empty() {
        return Ok(());
    }
    let path = dir.join(MEMORY);
    // Persist is an atomic replacement and fails across filesystems. A copy
    // fallback would allow a short write to corrupt the authoritative log.
    stage_memory_append(kb, &path, assertions)?
        .persist(&path)
        .with_context(|| {
            format!(
                "publishing {} (the facts and .pith directories must share a filesystem)",
                path.display()
            )
        })?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn write_batch(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    assertions: &[Assertion],
    at: DateTime<FixedOffset>,
    end_marker: bool,
) -> Result<()> {
    let format = crate::knowledge_format::version(&kb.root)?;
    if format != crate::assertions::VERSION {
        ensure!(!records.iter().any(|record| match record {
            Record::Fact(Fact { body, .. }) | Record::Correction(Correction {
                op: CorrectionOp::Replace { with: body, .. }, ..
            }) => matches!(body, FactBody::Item { op: ItemOp::Plan, .. }),
            _ => false,
        }), "planned facts require knowledge format 2");
    }
    if format == crate::assertions::VERSION {
        ensure!(
            !entities.iter().any(|entity| matches!(entity.op, EntityOp::Merge { .. })),
            "entity merges require a reversible owner correction"
        );
        if end_marker {
            ensure_unused_memory_batch(kb, batch)?;
        }
    }
    if !assertions.is_empty() {
        ensure!(format == crate::assertions::VERSION, "memory assertions require knowledge format 2");
        validate_append(kb, batch, records, entities, filed, assertions)?;
    }
    if end_marker && assertions.is_empty() && format == crate::assertions::VERSION
        && records.iter().any(|record| matches!(record,
            Record::Correction(_) |
            Record::Fact(Fact { body: FactBody::Item {
                project: Some(_), op: ItemOp::Create | ItemOp::Assign | ItemOp::LinkProject, ..
            }, .. })
        ))
    {
        let notes = inbox::read_all(kb)?;
        let prior = load_with_notes(kb, &notes)?;
        if prior.assertions.iter().any(|a| matches!(a.body, AssertionBody::PartOf { .. })) {
            validate_graph_change(notes, prior, records, entities, &[])?;
        }
    }
    let dir = kb.facts_dir();
    fs::create_dir_all(&dir)?;
    append_lines(&dir.join(ENTITIES), entities)?;
    let month = dir.join(format!("{}.jsonl", at.format("%Y-%m")));
    append_lines(&month, records)?;
    append_memory(kb, &dir, assertions)?;
    let mut entries: Vec<FiledEntry> = filed.iter().cloned().map(FiledEntry::FiledLine).collect();
    if end_marker {
        entries.push(FiledEntry::BatchEnd { batch: batch.clone(), at });
    }
    append_lines(&dir.join(FILED), &entries)
}

/// Write one legacy batch, with the end marker last.
pub fn append_batch(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    at: DateTime<FixedOffset>,
) -> Result<()> {
    append_batch_with_assertions(kb, batch, records, entities, filed, &[], at)
}

/// Append memory records under the caller's writer lease, before the batch end marker.
pub fn append_batch_with_assertions(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    assertions: &[Assertion],
    at: DateTime<FixedOffset>,
) -> Result<()> {
    write_batch(kb, batch, records, entities, filed, assertions, at, true)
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
    write_batch(kb, batch, records, entities, filed, &[], at, false)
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

type AssertionHistory = BTreeMap<AssertionId, Assertion>;

/// Read every device folder and apply the completeness and dedupe rules.
pub fn load(kb: &Kb) -> Result<Knowledge> {
    load_snapshot(kb, None, None, None).map(|(knowledge, _)| knowledge)
}

pub(crate) fn load_with_notes(kb: &Kb, notes: &[Note]) -> Result<Knowledge> {
    load_snapshot(kb, Some(notes), None, None).map(|(knowledge, _)| knowledge)
}

pub(crate) fn load_known_at(
    kb: &Kb,
    notes: &[Note],
    known_at: DateTime<FixedOffset>,
) -> Result<Knowledge> {
    load_snapshot(kb, Some(notes), None, Some(known_at)).map(|(knowledge, _)| knowledge)
}

fn load_snapshot(
    kb: &Kb,
    notes: Option<&[Note]>,
    new_batch: Option<&BatchId>,
    known_at: Option<DateTime<FixedOffset>>,
) -> Result<(Knowledge, AssertionHistory)> {
    let format = crate::knowledge_format::version(&kb.root)?;
    let mut records = Vec::new();
    let mut entities = Vec::new();
    let mut lines = Vec::new();
    let mut ends: HashMap<BatchId, DateTime<FixedOffset>> = HashMap::new();
    let mut warnings = Vec::new();
    let mut memory_logs = Vec::new();

    let root = kb.facts_root();
    if root.is_dir() {
        for dev in sorted_dir(&root)?.into_iter().filter(|p| p.is_dir()) {
            let paths = sorted_dir(&dev)?;
            let mut memory = paths
                .iter()
                .find(|path| path.file_name().is_some_and(|name| name == MEMORY))
                .map(|path| MemoryLog {
                    path: path.clone(),
                    ends: HashSet::new(),
                    filed: HashMap::new(),
                });
            for path in paths {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == ENTITIES {
                    entities.extend(read_jsonl::<EntityRecord>(&path, &mut warnings)?);
                } else if name == FILED {
                    for e in read_jsonl::<FiledEntry>(&path, &mut warnings)? {
                        match e {
                            FiledEntry::FiledLine(l) => {
                                if let Some(log) = &mut memory {
                                    log.filed.entry(l.batch.clone()).or_default().push(l.clone());
                                }
                                lines.push(l);
                            }
                            FiledEntry::BatchEnd { batch, at } => {
                                if let Some(log) = &mut memory {
                                    log.ends.insert(batch.clone());
                                }
                                ends.entry(batch).and_modify(|x| *x = (*x).min(at)).or_insert(at);
                            }
                        }
                    }
                } else if is_month_file(&path) {
                    records.extend(read_jsonl::<Record>(&path, &mut warnings)?);
                }
            }
            memory_logs.extend(memory);
        }
    }

    // A crash can leave legacy rows for an assertion batch before any of
    // its assertion rows reach the memory log. Check before filtering them.
    if let Some(batch) = new_batch {
        ensure!(
            !ends.contains_key(batch)
                && records.iter().all(|record| record_batch(record) != batch)
                && entities.iter().all(|entity| &entity.batch != batch)
                && lines.iter().all(|line| &line.batch != batch),
            "batch {batch} already has records; retry with a fresh batch ID"
        );
    }

    // Historical winners and corrections are resolved over complete batches
    // visible at the requested recorded time.
    let all_ends = known_at.map(|cutoff| {
        let all = ends.clone();
        ends.retain(|_, at| *at <= cutoff);
        all
    });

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

    let mut history = AssertionHistory::new();
    let mut candidates = HashSet::new();
    if !memory_logs.is_empty() {

        // Decisions may share one atomic correction batch with owner Correction
        // rows (undo and grouped-answer settlements), never with filings, facts,
        // entity records or model corrections, which carry note-winner semantics.
        let incompatible_batches: HashSet<_> = lines.iter().map(|line| &line.batch)
            .chain(entities.iter().map(|entity| &entity.batch))
            .chain(records.iter().filter(|r| !decision_batch_record(r)).map(record_batch))
            .collect();
        for log in memory_logs {
            log.read(format, all_ends.as_ref().unwrap_or(&ends), known_at, &winner, &incompatible_batches, &mut history, &mut candidates)?;
        }
        let decision_batches: HashSet<_> = history.values()
            .filter(|a| matches!(a.body, AssertionBody::Decision { .. }))
            .map(|a| &a.batch)
            .collect();
        for assertion in history.values() {
            ensure!(
                !decision_batches.contains(&assertion.batch)
                    || matches!(assertion.body, AssertionBody::Decision { .. }),
                "owner decisions require a separate batch: {}", assertion.batch
            );
            validate_decision_targets(assertion, &history)?;
        }
    }

    entities.retain(|e| ends.contains_key(&e.batch));
    lines.retain(|l| ends.contains_key(&l.batch) && (is_failed(l) || keeps(&l.note, &l.batch)));
    records.retain(|r| match r {
        Record::Fact(f) => ends.contains_key(&f.batch) && keeps(&f.note, &f.batch),
        Record::Correction(c) => ends.contains_key(&c.batch),
    });
    let read_notes;
    let notes = match notes {
        Some(notes) => notes,
        None => {
            read_notes = inbox::read_all(kb)?;
            &read_notes
        }
    };
    let mut assertions = Vec::new();
    if !candidates.is_empty() {
        let evidence = Evidence::new(notes, records.iter(), &lines);
        assertions.extend(history.values().filter(|assertion| {
            candidates.contains(&assertion.id) && evidence.supports(assertion)
        }).cloned());
    }
    let batch_ends = ends.into_iter().collect();
    let captured = notes.iter().map(|note| (note.id.clone(), note.captured_at)).collect();
    Ok((Knowledge {
        scoped_identity: format == crate::assertions::VERSION,
        records, entities, assertions, filed: lines, batch_ends, warnings, captured,
    }, history))
}

fn record_batch(record: &Record) -> &BatchId {
    match record {
        Record::Fact(fact) => &fact.batch,
        Record::Correction(correction) => &correction.batch,
    }
}

fn decision_batch_record(record: &Record) -> bool {
    matches!(record, Record::Correction(c) if c.source == crate::records::CorrectionSource::Owner)
}

struct MemoryLog {
    path: PathBuf,
    ends: HashSet<BatchId>,
    filed: HashMap<BatchId, Vec<FiledLine>>,
}

impl MemoryLog {
    fn read(
        &self,
        format: u32,
        all_ends: &HashMap<BatchId, DateTime<FixedOffset>>,
        known_at: Option<DateTime<FixedOffset>>,
        winner: &HashMap<NoteId, (DateTime<FixedOffset>, BatchId)>,
        incompatible_batches: &HashSet<&BatchId>,
        history: &mut AssertionHistory,
        candidates: &mut HashSet<AssertionId>,
    ) -> Result<()> {
        let bytes =
            fs::read(&self.path).with_context(|| format!("reading {}", self.path.display()))?;
        let device = self
            .path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .context("invalid memory log device directory")?;
        // Inspect the batch before decoding a record version or assertion payload.
        // A recognized unfinished batch is never visible. Unattributable damage
        // cannot safely be skipped as it might belong to a completed batch.
        for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let context = || format!("{}:{}", self.path.display(), i + 1);
            let envelope: serde_json::Value = match serde_json::from_slice(line) {
                Ok(envelope) => envelope,
                Err(error)
                    if error.is_eof()
                        && memory_batch_prefix(line)
                            .is_some_and(|batch| !all_ends.contains_key(&batch)) =>
                {
                    continue;
                }
                Err(error) => return Err(error).with_context(context),
            };
            let batch = envelope
                .get("batch")
                .and_then(serde_json::Value::as_str)
                .map(BatchId::new)
                .with_context(context)?;
            let complete = self.ends.contains(&batch);
            ensure!(
                complete || !all_ends.contains_key(&batch),
                "{}: assertion has a foreign batch marker",
                context()
            );
            if !eligible(complete, None)
                || known_at.is_some_and(|cutoff| all_ends[&batch] > cutoff)
            {
                continue;
            }
            let result = (|| {
                ensure!(
                    format == crate::assertions::VERSION,
                    "memory assertions require knowledge format 2"
                );
                let version = &envelope["v"];
                ensure!(
                    version.as_u64() == Some(crate::assertions::VERSION.into()),
                    "unsupported memory record version {version}"
                );
                let assertion: Assertion = serde_json::from_slice(line)?;
                assertion.validate(device, &batch)?;
                let filed = self
                    .filed
                    .get(&batch)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let is_decision = matches!(assertion.body, AssertionBody::Decision { .. });
                ensure!(
                    !is_decision || !incompatible_batches.contains(&batch),
                    "owner decisions require a separate batch from filings, facts, entities, and model corrections"
                );
                let generating_note = generating_note(&assertion, filed)?;
                if eligible(
                    complete,
                    generating_note.map(|note| {
                        winner.get(note).is_some_and(|(_, b)| b == &batch)
                            && filed
                                .iter()
                                .any(|line| &line.note == note && !is_failed(line))
                    }),
                ) {
                    candidates.insert(assertion.id.clone());
                }
                insert_assertion(history, assertion)
            })();
            result.with_context(context)?;
        }
        Ok(())
    }
}

// The writer serializes this header before the rest of an assertion. A torn
// record can be quarantined only when its full batch ID is still recoverable.
fn memory_batch_prefix(line: &[u8]) -> Option<BatchId> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\{"v":[0-9]+,"id":"(?:[^"\\]|\\.)*","device":"(?:[^"\\]|\\.)*","batch":("(?:[^"\\]|\\.)*")"#)
            .expect("valid memory record header pattern")
    });
    let batch = HEADER.captures(line)?.get(1)?;
    serde_json::from_slice(batch.as_bytes()).ok()
}

// A retry must get a fresh batch ID. An end marker for the old ID would
// otherwise publish all assertion rows left behind by the interrupted write.
fn ensure_unused_memory_batch(kb: &Kb, batch: &BatchId) -> Result<()> {
    #[derive(Deserialize)]
    struct BatchHeader {
        batch: BatchId,
    }

    for dir in sorted_dir(&kb.facts_root())?
        .into_iter()
        .filter(|p| p.is_dir())
    {
        let path = dir.join(MEMORY);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let existing = match memory_batch_prefix(line) {
                Some(existing) => existing,
                None => {
                    serde_json::from_slice::<BatchHeader>(line)
                        .with_context(|| format!("{}:{}", path.display(), i + 1))?
                        .batch
                }
            };
            ensure!(
                &existing != batch,
                "memory batch {batch} already has records; retry with a fresh batch ID"
            );
        }
    }
    Ok(())
}

fn generating_note<'a>(
    assertion: &'a Assertion,
    filed: &[FiledLine],
) -> Result<Option<&'a NoteId>> {
    let note = assertion.generated_from.as_ref();
    ensure!(
        filed.is_empty() || note.is_some(),
        "assertions in a filing batch require a generating note"
    );
    if let Some(note) = note {
        ensure!(
            filed.iter().any(|line| &line.note == note),
            "assertion generating note is missing its filing"
        );
    }
    Ok(note)
}

fn insert_assertion(history: &mut AssertionHistory, assertion: Assertion) -> Result<()> {
    use std::collections::btree_map::Entry;
    match history.entry(assertion.id.clone()) {
        Entry::Occupied(entry) => ensure!(
            entry.get().same_source(&assertion),
            "conflicting memory assertion ID {}",
            assertion.id
        ),
        Entry::Vacant(entry) => {
            entry.insert(assertion);
        }
    }
    Ok(())
}

fn validate_decision_targets(assertion: &Assertion, history: &AssertionHistory) -> Result<()> {
    let AssertionBody::Decision {
        action,
        targets,
        predecessor_heads,
        ..
    } = &assertion.body
    else {
        return Ok(());
    };
    let references = targets
        .iter()
        .map(|id| (id, *action == DecisionAction::Reverse))
        .chain(predecessor_heads.iter().map(|id| (id, true)));
    for (id, needs_decision) in references {
        let target = history.get(id).with_context(|| {
            format!(
                "decision {} references missing assertion {id}",
                assertion.id
            )
        })?;
        ensure!(
            id != &assertion.id,
            "decision {} references itself",
            assertion.id
        );
        ensure!(
            target.batch != assertion.batch,
            "decision {} references assertion {id} in the same batch",
            assertion.id
        );
        ensure!(
            !needs_decision || matches!(target.body, AssertionBody::Decision { .. }),
            "decision {} requires a recorded decision at {id}",
            assertion.id
        );
    }
    Ok(())
}

struct Evidence<'a> {
    notes: HashMap<&'a NoteId, Option<&'a str>>,
    facts: HashMap<&'a FactId, Option<&'a Fact>>,
}

impl<'a> Evidence<'a> {
    fn new(
        notes: &'a [Note],
        records: impl Iterator<Item = &'a Record>,
        filed: &'a [FiledLine],
    ) -> Self {
        let mut by_note = HashMap::<_, Option<&str>>::new();
        for note in notes {
            by_note
                .entry(&note.id)
                .and_modify(|text| {
                    if *text != Some(note.text.as_str()) {
                        *text = None;
                    }
                })
                .or_insert(Some(note.text.as_str()));
        }
        let filed: HashSet<_> = filed
            .iter()
            .filter(|line| line.outcome == Outcome::Filed)
            .map(|line| (&line.note, &line.batch))
            .collect();
        let mut facts = HashMap::<_, Option<&Fact>>::new();
        for record in records {
            let Record::Fact(fact) = record else { continue };
            if !filed.contains(&(&fact.note, &fact.batch)) {
                continue;
            }
            facts
                .entry(&fact.id)
                .and_modify(|prior| {
                    if *prior != Some(fact)
                        || prior.is_some_and(|p| p.at.offset() != fact.at.offset())
                    {
                        *prior = None;
                    }
                })
                .or_insert(Some(fact));
        }
        Self {
            notes: by_note,
            facts,
        }
    }

    fn supports(&self, assertion: &Assertion) -> bool {
        assertion.sources.iter().all(|source| {
            self.notes
                .get(&source.note)
                .copied()
                .flatten()
                .is_some_and(|text| {
                    text.contains(&source.quote)
                        && source.fact.as_ref().is_none_or(|id| {
                            self.facts.get(id).copied().flatten().is_some_and(|fact| {
                                fact.note == source.note && crate::text::quote_in(text, &fact.quote)
                            })
                        })
                })
        }) && match &assertion.body {
            AssertionBody::Event { fact, .. } => assertion
                .sources
                .iter()
                .any(|s| s.fact.as_ref() == Some(fact)),
            _ => true,
        }
    }
}

fn validate_append(
    kb: &Kb,
    batch: &BatchId,
    records: &[Record],
    entities: &[EntityRecord],
    filed: &[FiledLine],
    assertions: &[Assertion],
) -> Result<()> {
    let notes = inbox::read_all(kb)?;
    let (prior, mut history) = load_snapshot(kb, Some(&notes), Some(batch), None)?;
    ensure!(
        records.iter().all(|record| record_batch(record) == batch)
            && entities.iter().all(|entity| &entity.batch == batch)
            && filed.iter().all(|line| &line.batch == batch),
        "records do not belong to memory batch {batch}"
    );
    if assertions
        .iter()
        .any(|a| matches!(a.body, AssertionBody::Decision { .. }))
    {
        ensure!(
            entities.is_empty()
                && filed.is_empty()
                && records.iter().all(decision_batch_record)
                && assertions
                    .iter()
                    .all(|a| matches!(a.body, AssertionBody::Decision { .. })),
            "owner decisions require a separate batch from filings, facts, entities, and non-decision assertions"
        );
    }
    let eligible_filed: Vec<_> = prior.filed.iter().chain(filed).cloned().collect();
    let evidence = Evidence::new(&notes, prior.records.iter().chain(records), &eligible_filed);
    for assertion in assertions {
        assertion.validate(&kb.device, batch)?;
        validate_decision_targets(assertion, &history)?;
        if let Some(note) = generating_note(assertion, filed)? {
            ensure!(
                filed
                    .iter()
                    .any(|line| &line.note == note && !is_failed(line)),
                "assertion generating note did not file successfully"
            );
        }
        ensure!(
            evidence.supports(assertion),
            "unverified support for assertion {}",
            assertion.id
        );
    }
    for assertion in assertions {
        insert_assertion(&mut history, assertion.clone())?;
    }
    if prior.assertions.iter().chain(assertions).any(|a| matches!(a.body, AssertionBody::PartOf { .. })) {
        validate_graph_change(notes, prior, records, entities, assertions)?;
    }
    Ok(())
}

fn validate_graph_change(
    notes: Vec<Note>,
    prior: Knowledge,
    records: &[Record],
    entities: &[EntityRecord],
    assertions: &[Assertion],
) -> Result<()> {
    use crate::memory::Memory;
    let mut next = prior.clone();
    next.records.extend_from_slice(records);
    next.entities.extend_from_slice(entities);
    next.assertions.extend_from_slice(assertions);
    let before = Memory::from_parts(notes.clone(), prior);
    let after = Memory::from_parts(notes, next);
    crate::relationships::validate_change(&before, &after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assertions::AssertionOrigin;
    use crate::ids::{new_assertion_id, new_batch_id, EntityId};
    use crate::records::Status;

    fn owner_alias(kb: &Kb, value: &str) -> Assertion {
        Assertion {
            v: crate::assertions::VERSION,
            id: new_assertion_id(),
            device: kb.device.clone(),
            batch: new_batch_id(),
            at: DateTime::parse_from_rfc3339("2026-12-22T10:00:00+07:00").unwrap(),
            origin: AssertionOrigin::Owner,
            status: Status::Confirmed,
            project: None,
            generated_from: None,
            body: AssertionBody::Alias {
                subject: EntityId::new("item/ui"),
                value: value.into(),
            },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        }
    }

    fn append_alias(kb: &Kb, assertion: &Assertion) {
        append_batch_with_assertions(
            kb,
            &assertion.batch,
            &[],
            &[],
            &[],
            std::slice::from_ref(assertion),
            assertion.at,
        )
        .unwrap();
    }

    #[test]
    fn interrupted_memory_publication_preserves_authoritative_log() {
        let dir = tempfile::tempdir().unwrap();
        let kb = Kb::init(dir.path(), "Minh", &[]).unwrap();
        fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
        let first = owner_alias(&kb, "Voucher UI");
        append_alias(&kb, &first);
        let path = kb.facts_dir().join(MEMORY);
        let original = fs::read(&path).unwrap();

        let next = owner_alias(&kb, "Payment UI");
        let staged = stage_memory_append(&kb, &path, std::slice::from_ref(&next)).unwrap();
        assert!(fs::read(staged.path()).unwrap().starts_with(&original));
        assert_eq!(fs::read(&path).unwrap(), original);

        // Model a crash before replace, with a short write too early to recover
        // a batch ID. The orphaned temp file is not part of the history.
        fs::write(staged.path(), b"{\"").unwrap();
        let (_, orphan) = staged.keep().unwrap();
        let git_ignores_orphan = std::process::Command::new("git")
            .args(["check-ignore", "-q", "--"])
            .arg(orphan.strip_prefix(&kb.root).unwrap())
            .current_dir(&kb.root)
            .status()
            .unwrap();
        assert!(git_ignores_orphan.success());
        assert_eq!(load(&kb).unwrap().assertions, [first]);
        assert_eq!(fs::read(&path).unwrap(), original);

        append_alias(&kb, &next);
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.starts_with(&original));
        assert_ne!(bytes, original);
        assert_eq!(load(&kb).unwrap().assertions.len(), 2);

        // Damage to the authoritative log remains a hard error.
        fs::write(&path, &bytes[..original.len() + 2]).unwrap();
        assert!(load(&kb).is_err());
    }

    #[test]
    fn mixed_owner_correction_and_decision_batch_is_atomic_across_end_marker() {
        use crate::assertions::{AssertionSource, DecisionAction};
        use crate::entities::Registry;
        use crate::records::{Correction, CorrectionOp, CorrectionSource, Fact, FactBody, ItemOp, Outcome, Record, When};

        let dir = tempfile::tempdir().unwrap();
        let kb = Kb::init(dir.path(), "Minh", &[]).unwrap();
        fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
        let now = DateTime::parse_from_rfc3339("2026-12-22T10:00:00+07:00").unwrap();

        let note = inbox::append(&kb, "Invoice due tomorrow", now).unwrap();
        let seed_b = new_batch_id();
        let f = Fact {
            id: crate::ids::new_fact_id(),
            note: note.id.clone(),
            batch: seed_b.clone(),
            body: FactBody::Item {
                op: ItemOp::Due,
                item: EntityId::new("item/invoice"),
                to: None,
                to_status: None,
                due: Some(When::Day("2026-12-23".parse().unwrap())),
                project: None,
                text: None,
            },
            when: None,
            when_text: None,
            quote: note.text.clone(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "test".into(),
            at: now,
        };
        append_batch(
            &kb,
            &seed_b,
            &[Record::Fact(f.clone())],
            &[],
            &[FiledLine { note: note.id.clone(), batch: seed_b.clone(), outcome: Outcome::Filed, at: now }],
            now,
        )
        .unwrap();

        let mut target = owner_alias(&kb, "Invoice alias");
        target.sources = vec![AssertionSource { note: note.id.clone(), fact: Some(f.id.clone()), quote: note.text.clone() }];
        append_alias(&kb, &target);

        let make_mixed = |batch: &BatchId| {
            let c = Correction {
                id: crate::ids::new_fact_id(),
                batch: batch.clone(),
                op: CorrectionOp::Retract { fact: f.id.clone() },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at: now,
            };
            let mut d = owner_alias(&kb, "unused");
            d.batch = batch.clone();
            d.body = AssertionBody::Decision {
                action: DecisionAction::Confirm,
                targets: vec![target.id.clone()],
                predecessor_heads: vec![],
                exclusion: None,
            };
            (c, d)
        };

        // Simulate a crash after records and memory rows are written but before the end marker.
        let mixed_b = new_batch_id();
        let (c, d) = make_mixed(&mixed_b);
        write_batch(&kb, &mixed_b, &[Record::Correction(c.clone())], &[], &[], std::slice::from_ref(&d), now, false)
            .unwrap();
        let loaded = load(&kb).unwrap();
        assert!(!loaded.records.iter().any(|r| record_batch(r) == &mixed_b), "no legacy rows visible without end marker");
        assert!(!loaded.assertions.iter().any(|a| a.id == d.id), "no decision rows visible without end marker");
        let notes = inbox::read_all(&kb).unwrap();
        let st = crate::state::compute(&loaded, &notes, &Registry::from_knowledge(&loaded));
        assert!(st.facts.contains_key(&f.id), "retraction correction in unfinished batch did not apply");

        // Retrying with the crashed batch ID must fail closed and publish nothing left behind.
        assert!(append_batch_with_assertions(
            &kb, &mixed_b, &[Record::Correction(c.clone())], &[], &[], std::slice::from_ref(&d), now,
        )
        .is_err());
        let after_retry = load(&kb).unwrap();
        assert!(!after_retry.assertions.iter().any(|a| a.id == d.id));
        assert!(!after_retry.records.iter().any(|r| record_batch(r) == &mixed_b));

        // A fresh batch ID publishes both halves together under one end marker.
        let fresh_b = new_batch_id();
        let (c2, d2) = make_mixed(&fresh_b);
        append_batch_with_assertions(&kb, &fresh_b, &[Record::Correction(c2.clone())], &[], &[], std::slice::from_ref(&d2), now)
            .unwrap();
        let done = load(&kb).unwrap();
        assert!(done.batch_ends.contains_key(&fresh_b));
        assert!(done.assertions.iter().any(|a| a.id == d2.id));
        assert!(done.records.iter().any(|r| matches!(r, Record::Correction(cr) if cr.id == c2.id)));
        let st_done = crate::state::compute(&done, &notes, &Registry::from_knowledge(&done));
        assert!(!st_done.facts.contains_key(&f.id), "correction half applied");
        assert!(crate::relationships::active_assertions(&done.assertions, now.date_naive())
            .iter().any(|(a, confirmed)| a.id == target.id && *confirmed), "decision half applied");

        // Decision batches still refuse Fact rows, entities, filed lines, and non-decision assertions.
        for kind in ["fact", "entity", "filed", "assertion"] {
            let fb = new_batch_id();
            let (_, dec) = make_mixed(&fb);
            let mut records = Vec::new();
            let mut entities = Vec::new();
            let mut filed = Vec::new();
            let mut assertions = vec![dec.clone()];
            match kind {
                "fact" => { let mut f_bad = f.clone(); f_bad.batch = fb.clone(); records.push(Record::Fact(f_bad)); },
                "entity" => entities.push(EntityRecord {
                    batch: fb.clone(),
                    op: EntityOp::Create { id: EntityId::new("item/z"), kind: crate::entities::EntityKind::Item, name: "z".into() },
                    status: Status::Confirmed,
                    at: now,
                }),
                "filed" => filed.push(FiledLine { note: note.id.clone(), batch: fb.clone(), outcome: Outcome::NoFacts, at: now }),
                "assertion" => {
                    let extra = owner_alias(&kb, "non-decision");
                    assertions.push(extra);
                }
                _ => unreachable!(),
            }
            assert!(
                append_batch_with_assertions(&kb, &fb, &records, &entities, &filed, &assertions, now).is_err(),
                "decision batch must refuse companion {kind}"
            );
            assert!(load(&kb).unwrap().assertions.iter().all(|a| a.batch != fb));
        }
    }
}
