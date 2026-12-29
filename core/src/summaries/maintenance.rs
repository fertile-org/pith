//! Bounded summary maintenance. Filing and state stay ahead of this work.

use super::store::{
    clear_sidecar, drop_saved, list_saved, scope_from_summary_id, sidecar_bytes, sidecar_path,
    support_ids,
};
use super::{
    current_scope_revision, is_summary_id, publish, read, render, summarize, summary_id, validate,
    Draft, Generation, Role, Scope,
};
use crate::ask::{fact_item, Bundle, BundleItem};
use crate::entities::EntityKind;
use crate::ids::{EntityId, FactId};
use crate::jobs::{self, Job, Jobs, KIND_FILING, KIND_STATE, KIND_SUMMARY};
use crate::kb::Kb;
use crate::llm::Model;
use crate::memory::Memory;
use crate::records::FactBody;
use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Shared retrieval budget. Summaries may use at most [`SUMMARY_TOKENS`].
pub const SHARED_TOKENS: usize = 6_000;
/// Summary sentences reserve at most this many of the shared tokens.
pub const SUMMARY_TOKENS: usize = 1_000;
const MAX_ATTEMPTS: i64 = 8;
const MAX_SIDECAR_BYTES: u64 = 4 * 1024 * 1024;
const PRUNE_BATCH: usize = 4;
const CONTROL_FILE: &str = "summaries-control.json";

/// Summaries run only when enabled and no filing or state work is waiting.
fn ready(enabled: bool, pending_filing: usize, pending_state: usize) -> bool {
    enabled && pending_filing == 0 && pending_state == 0
}

#[cfg(test)]
#[test]
fn work_yields_to_filing() {
    assert!(!ready(true, 1, 0));
    assert!(!ready(true, 0, 1));
    assert!(ready(true, 0, 0));
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Control {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    generation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlStatus {
    pub enabled: bool,
    pub paused: bool,
    pub generation: bool,
    pub pending: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectSentence {
    pub role: String,
    pub text: String,
    pub cites: Vec<String>,
    pub notes: Vec<String>,
    pub uncertain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectSummary {
    pub id: String,
    pub scope: String,
    pub project: Option<String>,
    pub window: [String; 2],
    pub updated_at: String,
    pub uncertainty: bool,
    pub sentences: Vec<InspectSentence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskHint {
    pub id: String,
    pub scope: String,
    pub project: Option<String>,
    pub text: String,
    pub cites: Vec<String>,
    pub notes: Vec<String>,
    pub revision: String,
}

fn control_path(kb: &Kb) -> PathBuf {
    kb.pith_dir().join(CONTROL_FILE)
}

fn load_control(kb: &Kb) -> Control {
    let path = control_path(kb);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_control(kb: &Kb, control: &Control) -> Result<()> {
    std::fs::create_dir_all(kb.pith_dir())?;
    let path = control_path(kb);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(control)?)?;
    std::fs::rename(&tmp, &path).with_context(|| format!("saving {}", path.display()))?;
    Ok(())
}

pub fn enabled(kb: &Kb) -> bool {
    load_control(kb).enabled
}

pub fn paused(kb: &Kb) -> bool {
    load_control(kb).paused
}

pub fn generation_enabled(kb: &Kb) -> bool {
    load_control(kb).generation
}

fn generation_settings(kb: &Kb) -> Generation {
    Generation {
        enabled: generation_enabled(kb),
    }
}

fn scheduling_enabled(kb: &Kb) -> bool {
    let control = load_control(kb);
    control.enabled && !control.paused
}

pub fn status(kb: &Kb) -> Result<ControlStatus> {
    let control = load_control(kb);
    let pending = Jobs::open(kb)
        .and_then(|jobs| jobs.pending_count(KIND_SUMMARY))
        .unwrap_or(0);
    Ok(ControlStatus {
        enabled: control.enabled,
        paused: control.paused,
        generation: control.generation,
        pending,
    })
}

pub fn enable(kb: &Kb) -> Result<ControlStatus> {
    let mut control = load_control(kb);
    control.enabled = true;
    control.paused = false;
    save_control(kb, &control)?;
    enqueue_changed(kb, jobs::now_secs())?;
    status(kb)
}

pub fn disable(kb: &Kb) -> Result<ControlStatus> {
    let mut control = load_control(kb);
    control.enabled = false;
    control.paused = false;
    save_control(kb, &control)?;
    super::drop_cached_views();
    status(kb)
}

pub fn pause(kb: &Kb) -> Result<ControlStatus> {
    let mut control = load_control(kb);
    control.paused = true;
    save_control(kb, &control)?;
    status(kb)
}

pub fn resume(kb: &Kb) -> Result<ControlStatus> {
    let mut control = load_control(kb);
    control.paused = false;
    save_control(kb, &control)?;
    status(kb)
}

pub fn set_generation(kb: &Kb, enabled: bool) -> Result<ControlStatus> {
    let mut control = load_control(kb);
    control.generation = enabled;
    save_control(kb, &control)?;
    status(kb)
}

/// Drop the disposable sidecar and recreate an empty one. Sources stay put.
pub fn rebuild_local(kb: &Kb) -> Result<ControlStatus> {
    super::rebuild(kb)?;
    if enabled(kb) {
        enqueue_changed(kb, jobs::now_secs())?;
    }
    status(kb)
}

/// Delete local summary cache files. Never deletes a source note or fact.
pub fn clear_local_cache(kb: &Kb) -> Result<ControlStatus> {
    clear_sidecar(kb)?;
    if let Ok(jobs) = Jobs::open(kb) {
        if let Ok(generation) = jobs.active_generation() {
            if let Ok(published) = jobs.published_ids(&generation) {
                for (object_id, _) in published {
                    if is_summary_id(&object_id) {
                        let _ = jobs.unpublish(&object_id, &generation);
                    }
                }
            }
        }
    }
    status(kb)
}

pub fn regenerate(kb: &Kb, scope: &Scope) -> Result<Option<Draft>> {
    if !enabled(kb) {
        return Ok(None);
    }
    publish_scope(kb, scope, None)?;
    read(kb, scope)
}

pub fn inspect(kb: &Kb) -> Result<Vec<InspectSummary>> {
    if !enabled(kb) {
        return Ok(Vec::new());
    }
    let memory = Memory::shared(kb)?;
    let mut out = Vec::new();
    for (id, scope_key, _, updated_at) in list_saved(kb)? {
        let Some(scope) = super::store::parse_scope_key(&scope_key) else {
            continue;
        };
        let Some(draft) = read(kb, &scope)? else {
            continue;
        };
        let mut sentences = Vec::new();
        let mut uncertainty = false;
        for sentence in &draft.sentences {
            let notes = sentence_notes(&memory, &sentence.cites);
            let uncertain = matches!(sentence.role, Role::Inferred | Role::Disputed);
            uncertainty |= uncertain;
            sentences.push(InspectSentence {
                role: role_name(sentence.role).into(),
                text: sentence.text.clone(),
                cites: sentence.cites.clone(),
                notes,
                uncertain,
            });
        }
        out.push(InspectSummary {
            id,
            scope: draft.scope.clone(),
            project: scope_project(&memory, &draft.scope),
            window: draft.window,
            updated_at,
            uncertainty,
            sentences,
        });
    }
    Ok(out)
}

/// Current summaries that may be indexed as discovery objects.
pub fn current_objects(kb: &Kb) -> Result<Vec<(String, String, String, Option<String>)>> {
    if !enabled(kb) {
        return Ok(Vec::new());
    }
    let memory = Memory::shared(kb)?;
    let mut out = Vec::new();
    for (id, scope_key, revision, _) in list_saved(kb)? {
        let Some(scope) = super::store::parse_scope_key(&scope_key) else {
            continue;
        };
        let Some(draft) = read(kb, &scope)? else {
            continue;
        };
        let text = draft
            .sentences
            .iter()
            .map(|sentence| sentence.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let project = scope_project(&memory, &scope.id);
        out.push((id, revision, text, project));
    }
    Ok(out)
}

/// Current summary sentences that may be used as discovery hints.
pub fn current_hints(kb: &Kb, project: Option<&str>) -> Result<Vec<AskHint>> {
    if !enabled(kb) {
        return Ok(Vec::new());
    }
    let memory = Memory::shared(kb)?;
    let mut hints = Vec::new();
    for (id, scope_key, revision, _) in list_saved(kb)? {
        let Some(scope) = super::store::parse_scope_key(&scope_key) else {
            continue;
        };
        let resolved = scope_project(&memory, &scope.id);
        if let Some(wanted) = project {
            if resolved.as_deref() != Some(wanted) {
                continue;
            }
        }
        let Some(draft) = read(kb, &scope)? else {
            continue;
        };
        if validate(&memory, &draft).is_err() {
            continue;
        }
        for (index, sentence) in draft.sentences.iter().enumerate() {
            if sentence.cites.iter().any(|cite| is_summary_id(cite)) {
                continue;
            }
            hints.push(AskHint {
                id: format!("{id}:{index}"),
                scope: scope.id.clone(),
                project: resolved.clone(),
                text: sentence.text.clone(),
                cites: sentence.cites.clone(),
                notes: sentence_notes(&memory, &sentence.cites),
                revision: revision.clone(),
            });
        }
    }
    Ok(hints)
}

/// Add summary sentences to an Ask bundle without dropping original evidence.
/// Citations stay original IDs. Disabled summaries leave the bundle unchanged.
pub fn attach_ask_bundle(
    kb: &Kb,
    memory: &Memory,
    mut bundle: Bundle,
    budget_tokens: usize,
    project: Option<&str>,
) -> Bundle {
    if !enabled(kb) {
        return bundle;
    }
    let Ok(hints) = current_hints(kb, project) else {
        return bundle;
    };
    let budget_chars = budget_tokens.saturating_mul(3);
    let summary_cap = SUMMARY_TOKENS.min(SHARED_TOKENS).saturating_mul(3);
    let mut summary_chars = 0usize;
    for hint in hints {
        if hint
            .cites
            .iter()
            .any(|id| is_summary_id(id) || id.is_empty())
        {
            continue;
        }
        let mut missing = Vec::new();
        let mut resolved = Vec::new();
        let mut unresolved = false;
        for cite in &hint.cites {
            if !original_in_project(memory, cite, project) {
                unresolved = true;
                break;
            }
            let Some(item) = original_item(memory, cite) else {
                unresolved = true;
                break;
            };
            if !original_in_project(memory, &item.id, project) {
                unresolved = true;
                break;
            }
            resolved.push(item.id.clone());
            if bundle.items.iter().any(|existing| existing.id == item.id)
                || missing
                    .iter()
                    .any(|existing: &BundleItem| existing.id == item.id)
            {
                continue;
            }
            missing.push(item);
        }
        if unresolved
            || resolved.iter().any(|id| {
                !bundle.items.iter().any(|item| item.id == *id)
                    && !missing.iter().any(|item| item.id == *id)
            })
        {
            continue;
        }
        let hint_item = BundleItem {
            id: hint.id.clone(),
            kind: "summary".into(),
            text: hint.text.clone(),
            quote: None,
            date: None,
            confirmed: false,
            facts: hint
                .cites
                .iter()
                .filter(|id| id.starts_with("f_"))
                .map(|id| FactId::new(id.clone()))
                .collect(),
            fields: None,
        };
        let extra_chars = bundle_chars_delta(&missing) + item_chars(&hint_item);
        if summary_chars + item_chars(&hint_item) > summary_cap {
            continue;
        }
        if bundle_chars(&bundle) + extra_chars > budget_chars {
            continue;
        }
        if would_displace_support(&bundle, &hint, budget_chars, extra_chars) {
            continue;
        }
        for item in missing {
            bundle.items.push(item);
        }
        summary_chars += item_chars(&hint_item);
        bundle.items.push(hint_item);
    }
    bundle
}

fn would_displace_support(
    bundle: &Bundle,
    hint: &AskHint,
    budget_chars: usize,
    extra_chars: usize,
) -> bool {
    if bundle_chars(bundle) + extra_chars <= budget_chars {
        let cites_present = hint
            .cites
            .iter()
            .all(|cite| bundle.items.iter().any(|item| item.id == *cite));
        let contradictions_kept = bundle.items.iter().any(|item| {
            item.kind == "fact"
                && hint.cites.iter().any(|cite| cite == &item.id)
                && item.text.to_lowercase().contains("conflict")
        }) || !hint_needs_contradiction(bundle, hint);
        return !cites_present
            && extra_chars > 0
            && bundle_chars(bundle) + extra_chars > budget_chars
            || !contradictions_kept;
    }
    true
}

fn hint_needs_contradiction(bundle: &Bundle, hint: &AskHint) -> bool {
    let disputed = hint.text.to_lowercase().contains("competing")
        || hint.text.to_lowercase().contains("unresolved");
    if !disputed {
        return false;
    }
    hint.cites.iter().any(|cite| {
        !bundle.items.iter().any(|item| item.id == *cite)
            && bundle.items.iter().any(|item| item.id.starts_with("f_"))
    })
}

/// Project that owns a summary scope, including entity scopes whose item belongs to a project.
pub fn scope_project(memory: &Memory, scope_id: &str) -> Option<String> {
    if scope_id.starts_with("project/") {
        return Some(
            memory
                .reg
                .canon(&EntityId::new(scope_id.to_string()))
                .to_string(),
        );
    }
    let id = EntityId::new(scope_id.to_string());
    if let Some(project) = crate::state::item_project(&memory.st, &id, &memory.reg) {
        return Some(project.to_string());
    }
    let canon = memory.reg.canon(&id);
    if let Some(project) = crate::state::item_project(&memory.st, &canon, &memory.reg) {
        return Some(project.to_string());
    }
    memory.reg.get(&canon).and_then(|entity| {
        (entity.kind == EntityKind::Project).then(|| memory.reg.canon(&entity.id).to_string())
    })
}

/// Scope id for a summary object or sentence hint.
pub fn summary_scope(id: &str) -> Option<String> {
    if let Some(scope) = scope_from_summary_id(id) {
        return Some(scope.id);
    }
    let rest = id.strip_prefix("summary:")?;
    let (base, index) = rest.rsplit_once(':')?;
    index.parse::<usize>().ok()?;
    scope_from_summary_id(&format!("summary:{base}")).map(|scope| scope.id)
}

fn original_in_project(memory: &Memory, id: &str, project: Option<&str>) -> bool {
    let Some(wanted) = project else {
        return true;
    };
    match original_project(memory, id) {
        Some(found) => found == wanted,
        None => true,
    }
}

fn original_project(memory: &Memory, id: &str) -> Option<String> {
    if is_summary_id(id) {
        return summary_scope(id).and_then(|scope| scope_project(memory, &scope));
    }
    if let Some(fact) = memory.st.facts.values().find(|fact| fact.id.as_str() == id) {
        return fact_project(memory, fact);
    }
    if memory.notes.iter().any(|note| note.id.as_str() == id) {
        return note_project(memory, id);
    }
    if let Some(assertion) = memory
        .k
        .assertions
        .iter()
        .find(|assertion| assertion.id.as_str() == id)
    {
        if let Some(project) = &assertion.project {
            return Some(memory.reg.canon(project).to_string());
        }
        if let crate::assertions::AssertionBody::Event { fact, .. } = &assertion.body {
            return memory
                .st
                .facts
                .get(fact)
                .and_then(|stored| fact_project(memory, stored));
        }
        return assertion
            .sources
            .first()
            .and_then(|source| note_project(memory, source.note.as_str()));
    }
    None
}

fn fact_project(memory: &Memory, fact: &crate::records::Fact) -> Option<String> {
    let raw = match &fact.body {
        FactBody::Item { project, item, .. } => project
            .clone()
            .or_else(|| crate::state::item_project(&memory.st, item, &memory.reg)),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => project.clone(),
        _ => None,
    }?;
    Some(memory.reg.canon(&raw).to_string())
}

fn note_project(memory: &Memory, note_id: &str) -> Option<String> {
    let mut projects = BTreeSet::new();
    let mut filed = false;
    for fact in memory
        .st
        .facts
        .values()
        .filter(|fact| fact.note.as_str() == note_id)
    {
        filed = true;
        if let Some(project) = fact_project(memory, fact) {
            projects.insert(project);
        }
    }
    if !filed || projects.len() != 1 {
        return None;
    }
    projects.into_iter().next()
}

fn original_item(memory: &Memory, id: &str) -> Option<BundleItem> {
    if is_summary_id(id) {
        return None;
    }
    if let Some(fact) = memory.st.facts.get(&FactId::new(id.to_string())) {
        return Some(fact_item(fact, &memory.reg));
    }
    if let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == id) {
        return Some(BundleItem {
            id: note.id.to_string(),
            kind: "note".into(),
            text: note.text.clone(),
            quote: None,
            date: Some(note.captured_at.date_naive()),
            confirmed: false,
            facts: vec![],
            fields: None,
        });
    }
    if let Some(assertion) = memory
        .k
        .assertions
        .iter()
        .find(|assertion| assertion.id.as_str() == id)
    {
        let fact_id = assertion
            .sources
            .iter()
            .find_map(|source| source.fact.clone());
        if let Some(fact_id) = fact_id {
            if let Some(fact) = memory.st.facts.get(&fact_id) {
                return Some(fact_item(fact, &memory.reg));
            }
        }
        let note_id = assertion
            .sources
            .first()
            .map(|source| source.note.clone())?;
        let note = memory.notes.iter().find(|note| note.id == note_id)?;
        return Some(BundleItem {
            id: note.id.to_string(),
            kind: "note".into(),
            text: note.text.clone(),
            quote: assertion.sources.first().map(|source| source.quote.clone()),
            date: Some(note.captured_at.date_naive()),
            confirmed: false,
            facts: vec![],
            fields: None,
        });
    }
    None
}

fn sentence_notes(memory: &Memory, cites: &[String]) -> Vec<String> {
    let mut notes = BTreeSet::new();
    for cite in cites {
        if is_summary_id(cite) {
            continue;
        }
        if memory.notes.iter().any(|note| note.id.as_str() == cite) {
            notes.insert(cite.clone());
            continue;
        }
        if let Some(fact) = memory
            .st
            .facts
            .values()
            .find(|fact| fact.id.as_str() == cite)
        {
            notes.insert(fact.note.to_string());
            continue;
        }
        if let Some(assertion) = memory
            .k
            .assertions
            .iter()
            .find(|assertion| assertion.id.as_str() == cite)
        {
            for source in &assertion.sources {
                notes.insert(source.note.to_string());
            }
        }
    }
    notes.into_iter().collect()
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Observed => "observed",
        Role::Planned => "planned",
        Role::Inferred => "inferred",
        Role::Disputed => "disputed",
        Role::Conditional => "conditional",
    }
}

fn bundle_chars(bundle: &Bundle) -> usize {
    serde_json::to_string(bundle).map_or(0, |text| text.chars().count())
}

fn item_chars(item: &BundleItem) -> usize {
    serde_json::to_string(item).map_or(0, |text| text.chars().count())
}

fn bundle_chars_delta(items: &[BundleItem]) -> usize {
    items.iter().map(item_chars).sum()
}

pub fn maintain(kb: &Kb) -> Result<usize> {
    maintain_at(kb, jobs::now_secs(), None)
}

/// Run at most one summary scope. `now` is injectable for recovery tests.
pub fn maintain_at(kb: &Kb, now: i64, model: Option<&dyn Model>) -> Result<usize> {
    if Jobs::open(kb)?.closed()? {
        return Ok(0);
    }
    prune_unreachable(kb)?;
    enqueue_changed_at(kb, now)?;
    drain_at(kb, 1, now, model)
}

pub fn drain(kb: &Kb, limit: usize) -> Result<usize> {
    drain_at(kb, limit, jobs::now_secs(), None)
}

pub fn drain_at(kb: &Kb, limit: usize, now: i64, model: Option<&dyn Model>) -> Result<usize> {
    let mut jobs = Jobs::open(kb)?;
    if jobs.closed()? {
        return Ok(0);
    }
    let pending_filing = jobs.pending_count(KIND_FILING)? as usize;
    let pending_state = jobs.pending_count(KIND_STATE)? as usize;
    if !ready(scheduling_enabled(kb), pending_filing, pending_state) {
        return Ok(0);
    }
    coalesce_revisions(kb, &jobs)?;
    let mut ran = 0;
    let cap = usize::from(limit > 0);
    for _ in 0..cap {
        if Jobs::open(kb)?.closed()? {
            break;
        }
        let Some(job) = jobs.claim_kinds(now, &[KIND_SUMMARY])? else {
            break;
        };
        if job.attempts > MAX_ATTEMPTS {
            jobs.retry_later(&job, now + jobs::backoff_secs(MAX_ATTEMPTS))?;
            ran += 1;
            continue;
        }
        match run_summary_job(kb, &job, model) {
            Ok(true) => jobs.mark_done(&job)?,
            Ok(false) => jobs.retry_later(&job, now)?,
            Err(_) => jobs.retry_later(&job, now)?,
        }
        ran += 1;
    }
    prune_unreachable(kb)?;
    Ok(ran)
}

fn run_summary_job(kb: &Kb, job: &Job, model: Option<&dyn Model>) -> Result<bool> {
    if job.kind != KIND_SUMMARY {
        return Ok(false);
    }
    let Some(scope) = scope_from_summary_id(&job.object_id) else {
        return Ok(false);
    };
    let memory = Memory::shared(kb)?;
    let generation = generation_settings(kb);
    let current = current_scope_revision(&memory, &scope, generation);
    let jobs = Jobs::open(kb)?;
    let active = jobs.active_generation()?;
    if jobs.published_revision(&job.object_id, &active)?.as_deref() == Some(current.as_str())
        && read(kb, &scope)?.is_some()
    {
        return Ok(true);
    }
    if !jobs::publishable(
        (&job.revision, &job.generation),
        Some((current.as_str(), active.as_str())),
    ) && job.revision != current
    {
        return Ok(false);
    }
    publish_scope(kb, &scope, model)?;
    Ok(read(kb, &scope)?.is_some())
}

fn publish_scope(kb: &Kb, scope: &Scope, model: Option<&dyn Model>) -> Result<Draft> {
    let memory = Memory::shared(kb)?;
    let generation = generation_settings(kb);
    let draft = if generation.enabled {
        match summarize(&memory, scope, model, generation) {
            Ok(draft) => draft,
            Err(_) => render(&memory, scope),
        }
    } else {
        render(&memory, scope)
    };
    validate(&memory, &draft).map_err(|reject| anyhow::anyhow!("summary rejected: {reject}"))?;
    if draft.sentences.is_empty() {
        let _ = drop_saved(kb, &summary_id(scope));
        return Ok(draft);
    }
    publish(kb, scope)?;
    read(kb, scope)?.ok_or_else(|| anyhow::anyhow!("summary was not readable after publish"))
}

pub(crate) fn enqueue_changed(kb: &Kb, now: i64) -> Result<()> {
    enqueue_changed_at(kb, now)
}

fn enqueue_changed_at(kb: &Kb, now: i64) -> Result<()> {
    if !enabled(kb) {
        return Ok(());
    }
    if !kb.root.join("facts").is_dir() {
        return Ok(());
    }
    let memory = Memory::shared(kb)?;
    let jobs = Jobs::open(kb)?;
    if jobs.closed()? {
        return Ok(());
    }
    let generation = jobs.active_generation()?;
    let settings = generation_settings(kb);
    for scope in known_scopes(kb, &memory)? {
        let current = current_scope_revision(&memory, &scope, settings);
        let id = summary_id(&scope);
        let published = jobs.published_revision(&id, &generation)?;
        if published.as_deref() == Some(current.as_str()) && read(kb, &scope)?.is_some() {
            continue;
        }
        jobs.enqueue(KIND_SUMMARY, &id, &current, &generation, now)?;
    }
    Ok(())
}

fn known_scopes(kb: &Kb, memory: &Memory) -> Result<Vec<Scope>> {
    let mut scopes = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, scope_key, _, _) in list_saved(kb)? {
        if let Some(scope) = super::store::parse_scope_key(&scope_key) {
            if seen.insert(summary_id(&scope)) {
                scopes.push(scope);
            }
        }
    }
    for entity in memory.reg.all() {
        if entity.kind != EntityKind::Project {
            continue;
        }
        if let Some(scope) = project_scope(memory, entity.id.as_str()) {
            if seen.insert(summary_id(&scope)) {
                scopes.push(scope);
            }
        }
    }
    Ok(scopes)
}

fn project_scope(memory: &Memory, project: &str) -> Option<Scope> {
    let mut from: Option<NaiveDate> = None;
    let mut to: Option<NaiveDate> = None;
    for fact in memory.st.facts.values() {
        let recorded = memory
            .notes
            .iter()
            .find(|note| note.id == fact.note)
            .map(|note| note.captured_at.date_naive())
            .unwrap_or_else(|| fact.at.date_naive());
        from = Some(from.map_or(recorded, |day| day.min(recorded)));
        to = Some(to.map_or(recorded, |day| day.max(recorded)));
    }
    for note in &memory.notes {
        let recorded = note.captured_at.date_naive();
        from = Some(from.map_or(recorded, |day| day.min(recorded)));
        to = Some(to.map_or(recorded, |day| day.max(recorded)));
    }
    let from = from?;
    let to = to?;
    Some(Scope::new(project, from, to))
}

fn coalesce_revisions(kb: &Kb, jobs: &Jobs) -> Result<()> {
    let memory = Memory::shared(kb)?;
    let generation = jobs.active_generation()?;
    let settings = generation_settings(kb);
    for job in jobs.pending_jobs(KIND_SUMMARY)? {
        let Some(scope) = scope_from_summary_id(&job.object_id) else {
            jobs.mark_done(&job)?;
            continue;
        };
        let current = current_scope_revision(&memory, &scope, settings);
        if job.revision != current || job.generation != generation {
            jobs.mark_done(&job)?;
            jobs.enqueue(
                KIND_SUMMARY,
                &job.object_id,
                &current,
                &generation,
                jobs::now_secs(),
            )?;
        }
    }
    Ok(())
}

fn prune_unreachable(kb: &Kb) -> Result<()> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(());
    }
    let mut dropped = 0usize;
    for (id, scope_key, _, _) in list_saved(kb)? {
        if dropped >= PRUNE_BATCH {
            break;
        }
        let Some(scope) = super::store::parse_scope_key(&scope_key) else {
            drop_saved(kb, &id)?;
            dropped += 1;
            continue;
        };
        if read(kb, &scope)?.is_none() {
            drop_saved(kb, &id)?;
            if let Ok(jobs) = Jobs::open(kb) {
                if let Ok(generation) = jobs.active_generation() {
                    let _ = jobs.unpublish(&id, &generation);
                }
            }
            dropped += 1;
        } else {
            let _ = support_ids(kb, &id)?;
        }
    }
    if sidecar_bytes(kb) > MAX_SIDECAR_BYTES {
        if let Some((id, _, _, _)) = list_saved(kb)?.into_iter().next() {
            drop_saved(kb, &id)?;
        }
    }
    Ok(())
}
