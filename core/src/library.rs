//! Read-only library surface: inbox ledger, entity list, state pages, search.

use crate::entities::{EntityKind, Registry};
use crate::ids::{EntityId, FactId, NoteId};
use crate::inbox::Note;
use crate::index::Hit;
use crate::kb::Kb;
use crate::questions;
use crate::records::{Fact, Outcome};
use crate::state::State;
use crate::store::Knowledge;
use crate::views;
use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteStatus {
    Queued,
    Failed { reason: Option<String> },
    NeedsYesNo,
    Filed { fact_count: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FactLine {
    pub id: FactId,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LedgerNote {
    pub id: NoteId,
    pub device: String,
    pub captured_at: String,
    pub text: String,
    pub status: NoteStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LedgerDay {
    pub date: String,
    pub label: String,
    pub notes: Vec<LedgerNote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntityRow {
    pub id: EntityId,
    pub kind: EntityKind,
    pub name: String,
    pub confirmed: bool,
    /// Relative path under the KB root when a generated page exists in principle.
    pub state_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntityLists {
    pub people: Vec<EntityRow>,
    pub projects: Vec<EntityRow>,
    pub items: Vec<EntityRow>,
}

fn is_failed(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Failed { .. })
}

fn has_success(k: &Knowledge, note: &NoteId) -> bool {
    k.filed.iter().any(|l| &l.note == note && !is_failed(&l.outcome))
}

fn latest_failure_reason(k: &Knowledge, note: &NoteId) -> Option<String> {
    let last = k.filed.iter().filter(|l| &l.note == note).max_by_key(|l| l.at)?;
    match &last.outcome {
        Outcome::Failed { reason, .. } => Some(reason.clone()),
        _ => None,
    }
}

fn fact_count_for(state: &State, note: &NoteId) -> usize {
    state.facts.values().filter(|f| &f.note == note).count()
}

fn notes_needing_yes_no(k: &Knowledge, reg: &Registry, state: &State) -> HashSet<NoteId> {
    questions::derive(k, reg, state)
        .into_iter()
        .flat_map(|q| q.facts)
        .filter_map(|fid| state.facts.get(&fid).map(|f| f.note.clone()))
        .collect()
}

/// Status for one note. Precedence: failed > queued > needs_yes_no > filed.
pub fn note_status(
    k: &Knowledge,
    note: &NoteId,
    state: &State,
    needs_yes_no: &HashSet<NoteId>,
) -> NoteStatus {
    if !has_success(k, note) {
        if let Some(reason) = latest_failure_reason(k, note) {
            return NoteStatus::Failed { reason: Some(reason) };
        }
        return NoteStatus::Queued;
    }
    if needs_yes_no.contains(note) {
        return NoteStatus::NeedsYesNo;
    }
    NoteStatus::Filed {
        fact_count: fact_count_for(state, note),
    }
}

fn day_label(date: NaiveDate) -> String {
    date.format("%A %-d %B").to_string()
}

/// All notes, newest calendar day first; within a day newest-first. Across every device.
pub fn list_ledger(k: &Knowledge, notes: &[Note], reg: &Registry, state: &State) -> Vec<LedgerDay> {
    let needs = notes_needing_yes_no(k, reg, state);
    let mut by_day: BTreeMap<NaiveDate, Vec<&Note>> = BTreeMap::new();
    for n in notes {
        by_day.entry(n.captured_at.date_naive()).or_default().push(n);
    }
    let days: Vec<LedgerDay> = by_day
        .into_iter()
        .rev()
        .map(|(date, mut day_notes)| {
            day_notes.sort_by(|a, b| {
                b.captured_at
                    .cmp(&a.captured_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            LedgerDay {
                date: date.to_string(),
                label: day_label(date),
                notes: day_notes
                    .into_iter()
                    .map(|n| LedgerNote {
                        id: n.id.clone(),
                        device: n.device.clone(),
                        captured_at: n.captured_at.to_rfc3339(),
                        text: n.text.clone(),
                        status: note_status(k, &n.id, state, &needs),
                    })
                    .collect(),
            }
        })
        .collect();
    days
}

/// Effective-state facts for a note, described for the ledger expand view.
pub fn facts_for_note(note_id: &NoteId, reg: &Registry, state: &State) -> Vec<FactLine> {
    let mut facts: Vec<&Fact> = state.facts.values().filter(|f| &f.note == note_id).collect();
    facts.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    facts
        .into_iter()
        .map(|f| FactLine {
            id: f.id.clone(),
            text: questions::describe(f, reg),
        })
        .collect()
}

pub fn list_entities(reg: &Registry, state: &State) -> EntityLists {
    let mut people = Vec::new();
    let mut projects = Vec::new();
    let mut items = Vec::new();
    for e in reg.all() {
        let row = EntityRow {
            id: e.id.clone(),
            kind: e.kind,
            name: e.name.clone(),
            confirmed: e.confirmed,
            state_path: views::entity_state_path(&e.id, e.kind, state, reg),
        };
        match e.kind {
            EntityKind::Person => people.push(row),
            EntityKind::Project => projects.push(row),
            EntityKind::Item => items.push(row),
        }
    }
    let by_name = |a: &EntityRow, b: &EntityRow| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id));
    people.sort_by(by_name);
    projects.sort_by(by_name);
    items.sort_by(by_name);
    EntityLists { people, projects, items }
}

fn validate_kb_rel(rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        bail!("empty path");
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        bail!("absolute paths are not allowed");
    }
    for c in path.components() {
        match c {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => bail!("path must stay inside the knowledge base"),
        }
    }
    let allowed = trimmed == "index.md"
        || trimmed.starts_with("state/")
        || trimmed.starts_with("inbox/");
    if !allowed {
        bail!("only state/, inbox/, and index.md may be read");
    }
    Ok(PathBuf::from(trimmed))
}

/// Read a generated Markdown file under the KB root. 404-style error if missing.
pub fn state_page(kb: &Kb, rel_path: &str) -> Result<String> {
    let rel = validate_kb_rel(rel_path)?;
    let full = kb.root.join(&rel);
    let canon_root = kb
        .root
        .canonicalize()
        .with_context(|| format!("resolving {}", kb.root.display()))?;
    let canon = full
        .canonicalize()
        .with_context(|| format!("not found: {}", rel.display()))?;
    if !canon.starts_with(&canon_root) {
        bail!("path must stay inside the knowledge base");
    }
    std::fs::read_to_string(&canon).with_context(|| format!("reading {}", rel.display()))
}

/// Discovery search through the shared memory path. Empty query → empty hits.
pub fn search_notes(kb: &Kb, query: &str, limit: usize) -> Result<Vec<Hit>> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let (memory, idx) = crate::memory::consistent(kb)?;
    let page = memory.search(
        kb,
        crate::memory::retrieval::discovery_request(query.to_string(), limit),
    )?;
    let mut hits = Vec::new();
    let mut seen = HashSet::new();
    for row in page.rows {
        let (kind, id) = if let Some(fact) = row.id.strip_prefix("fact:") {
            ("fact", fact.to_string())
        } else if let Some(note) = row.id.strip_prefix("note:") {
            ("note", note.to_string())
        } else if row.id.starts_with("n_") {
            ("note", row.id.clone())
        } else if row.id.starts_with("f_") {
            ("fact", row.id.clone())
        } else if let Some(note) = row.source_ids.iter().find(|id| id.starts_with("n_")) {
            ("note", note.clone())
        } else {
            continue;
        };
        if seen.insert((kind.to_string(), id.clone())) {
            hits.push(Hit {
                kind: kind.into(),
                id,
                snippet: row.excerpt,
            });
        }
        if hits.len() >= limit {
            break;
        }
    }
    if hits.is_empty() {
        return idx.search(query, limit);
    }
    Ok(hits)
}

fn fact_note(state: &State, k: &Knowledge, fact_id: &FactId) -> Result<NoteId> {
    if let Some(f) = state.facts.get(fact_id) {
        return Ok(f.note.clone());
    }
    for r in &k.records {
        if let crate::records::Record::Fact(f) = r {
            if &f.id == fact_id {
                return Ok(f.note.clone());
            }
        }
    }
    bail!("fact {fact_id} not found");
}

fn first_fact_note(state: &State, k: &Knowledge, facts: &[FactId]) -> Result<NoteId> {
    let Some(first) = facts.first() else {
        bail!("no linked facts for that citation");
    };
    fact_note(state, k, first)
}

/// Resolve a citation / Bundle id to a source note.
///
/// - `n_…` → that note
/// - `f_…` → fact's note
/// - `row:…` → first linked fact on the matching state row (or `linked_facts` when provided)
pub fn note_id_for_cite(
    cite_id: &str,
    state: &State,
    k: &Knowledge,
    linked_facts: &[FactId],
) -> Result<NoteId> {
    if cite_id.starts_with("n_") {
        return Ok(NoteId::new(cite_id.to_string()));
    }
    if cite_id.starts_with("f_") {
        return fact_note(state, k, &FactId::new(cite_id.to_string()));
    }
    if !linked_facts.is_empty() {
        return first_fact_note(state, k, linked_facts);
    }
    let Some(rest) = cite_id.strip_prefix("row:") else {
        bail!("unknown citation id: {cite_id}");
    };
    if let Some(fid) = rest.strip_prefix("decision:") {
        return fact_note(state, k, &FactId::new(fid.to_string()));
    }
    if let Some(key) = rest.strip_prefix("metric:") {
        let m = state
            .metrics
            .get(key)
            .with_context(|| format!("metric row not found: {key}"))?;
        return first_fact_note(state, k, &m.facts);
    }
    let eid = EntityId::new(rest.to_string());
    if let Some(it) = state.items.get(&eid) {
        return first_fact_note(state, k, &it.facts);
    }
    for row in &state.ideas {
        // ideas don't have stable row ids in ask today; leave for linked_facts
        let _ = row;
    }
    bail!("could not resolve citation {cite_id} to a note");
}

/// Facts naming an entity (for project / missing-page fallback).
pub fn facts_for_entity(entity: &EntityId, reg: &Registry, state: &State) -> Vec<FactLine> {
    let mut facts: Vec<&Fact> = state
        .facts
        .values()
        .filter(|f| {
            f.speaker.as_ref().is_some_and(|s| reg.get(s).map(|e| &e.id) == Some(entity) || s == entity)
                || f.body.entities().iter().any(|e| reg.get(e).map(|x| &x.id) == Some(entity) || e == entity)
        })
        .collect();
    facts.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    facts
        .into_iter()
        .map(|f| FactLine {
            id: f.id.clone(),
            text: questions::describe(f, reg),
        })
        .collect()
}

/// Shared load used by the app bridge.
pub fn load_world(kb: &Kb) -> Result<(Vec<Note>, Knowledge, Registry, State)> {
    let crate::memory::Memory { notes, k, reg, st } = crate::memory::Memory::load(kb)?;
    Ok((notes, k, reg, st))
}
