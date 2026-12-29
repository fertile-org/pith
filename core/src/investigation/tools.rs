//! Strict scoped read operations for memory investigation.

use crate::entities::{EntityKind, Resolution};
use crate::ids::EntityId;
use crate::index::Index;
use crate::kb::Kb;
use crate::memory::retrieval::snapshot_revision;
use crate::memory::{Evidence, Intent, Memory, SearchPage, SearchRequest};
use crate::records::{Fact, FactBody, Status, When};
use crate::state::State;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

const MAX_TEXT: usize = 2_048;
const MAX_NAME: usize = 256;
const MAX_ID: usize = 256;
const MAX_CALL_ID: usize = 64;
const MAX_WINDOW_DAYS: i64 = 366;
const SEARCH_TOKENS: usize = 6_000;

fn allowed(op: &str, limit: usize) -> bool {
    (1..=20).contains(&limit)
        && matches!(
            op,
            "search_memory"
                | "resolve_entity"
                | "get_entity"
                | "get_relationships"
                | "get_history"
                | "query_facts"
                | "read_note"
                | "find_conflicts"
        )
}

/// Session grants are the only authority for one investigation snapshot.
#[derive(Debug, Clone)]
pub struct Session {
    pub kb: Kb,
    pub allowed_ids: Option<BTreeSet<String>>,
    pub projects: Option<BTreeSet<String>>,
    pub revision: String,
    returned_notes: BTreeSet<String>,
    seen_calls: BTreeSet<String>,
}

impl Session {
    pub fn new(
        kb: Kb,
        allowed_ids: Option<BTreeSet<String>>,
        projects: Option<BTreeSet<String>>,
        revision: String,
    ) -> Self {
        Self {
            kb,
            allowed_ids,
            projects,
            revision,
            returned_notes: BTreeSet::new(),
            seen_calls: BTreeSet::new(),
        }
    }

    pub fn returned_notes(&self) -> &BTreeSet<String> {
        &self.returned_notes
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolCall {
    SearchMemory {
        id: String,
        limit: usize,
        text: String,
        intent: Intent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
    ResolveEntity {
        id: String,
        limit: usize,
        name: String,
        kind: EntityKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
    GetEntity {
        id: String,
        limit: usize,
        entity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
    GetRelationships {
        id: String,
        limit: usize,
        entity: String,
        depth: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
    GetHistory {
        id: String,
        limit: usize,
        entity: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
    QueryFacts {
        id: String,
        limit: usize,
        #[serde(rename = "type")]
        fact_type: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
    ReadNote {
        id: String,
        limit: usize,
        note: String,
        start: usize,
        end: usize,
    },
    FindConflicts {
        id: String,
        limit: usize,
        entity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_ids: Option<BTreeSet<String>>,
    },
}

impl ToolCall {
    fn id(&self) -> &str {
        match self {
            Self::SearchMemory { id, .. }
            | Self::ResolveEntity { id, .. }
            | Self::GetEntity { id, .. }
            | Self::GetRelationships { id, .. }
            | Self::GetHistory { id, .. }
            | Self::QueryFacts { id, .. }
            | Self::ReadNote { id, .. }
            | Self::FindConflicts { id, .. } => id,
        }
    }

    fn op(&self) -> &'static str {
        match self {
            Self::SearchMemory { .. } => "search_memory",
            Self::ResolveEntity { .. } => "resolve_entity",
            Self::GetEntity { .. } => "get_entity",
            Self::GetRelationships { .. } => "get_relationships",
            Self::GetHistory { .. } => "get_history",
            Self::QueryFacts { .. } => "query_facts",
            Self::ReadNote { .. } => "read_note",
            Self::FindConflicts { .. } => "find_conflicts",
        }
    }

    fn limit(&self) -> usize {
        match self {
            Self::SearchMemory { limit, .. }
            | Self::ResolveEntity { limit, .. }
            | Self::GetEntity { limit, .. }
            | Self::GetRelationships { limit, .. }
            | Self::GetHistory { limit, .. }
            | Self::QueryFacts { limit, .. }
            | Self::ReadNote { limit, .. }
            | Self::FindConflicts { limit, .. } => *limit,
        }
    }

    fn project(&self) -> Option<&str> {
        match self {
            Self::SearchMemory { project, .. }
            | Self::ResolveEntity { project, .. }
            | Self::GetEntity { project, .. }
            | Self::GetRelationships { project, .. }
            | Self::GetHistory { project, .. }
            | Self::QueryFacts { project, .. }
            | Self::FindConflicts { project, .. } => project.as_deref(),
            Self::ReadNote { .. } => None,
        }
    }

    fn request_ids(&self) -> Option<&BTreeSet<String>> {
        match self {
            Self::SearchMemory { allowed_ids, .. }
            | Self::ResolveEntity { allowed_ids, .. }
            | Self::GetEntity { allowed_ids, .. }
            | Self::GetRelationships { allowed_ids, .. }
            | Self::GetHistory { allowed_ids, .. }
            | Self::QueryFacts { allowed_ids, .. }
            | Self::FindConflicts { allowed_ids, .. } => allowed_ids.as_ref(),
            Self::ReadNote { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ToolResult {
    SearchMemory {
        id: String,
        evidence: Vec<Evidence>,
        truncated: bool,
    },
    ResolveEntity {
        id: String,
        candidates: Vec<EntityCandidate>,
        ambiguous: bool,
    },
    GetEntity {
        id: String,
        entity: EntityView,
    },
    GetRelationships {
        id: String,
        links: Vec<LinkView>,
    },
    GetHistory {
        id: String,
        events: Vec<HistoryEvent>,
    },
    QueryFacts {
        id: String,
        facts: Vec<FactView>,
    },
    ReadNote {
        id: String,
        note: String,
        start: usize,
        end: usize,
        excerpt: String,
    },
    FindConflicts {
        id: String,
        conflicts: Vec<ConflictView>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntityCandidate {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntityView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub confirmed: bool,
    pub project: Option<String>,
    pub status: Option<String>,
    pub owner: Option<String>,
    pub source_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkView {
    pub assertion_id: String,
    pub kind: String,
    pub from: String,
    pub to: Option<String>,
    pub confirmed: bool,
    pub quotes: Vec<String>,
    pub source_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistoryEvent {
    pub id: String,
    pub effective: Option<String>,
    pub recorded_at: String,
    pub excerpt: String,
    pub confirmed: bool,
    pub current: bool,
    pub source_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FactView {
    pub id: String,
    pub fact_type: String,
    pub confirmed: bool,
    pub provisional: bool,
    pub excerpt: String,
    pub effective: Option<String>,
    pub recorded_at: String,
    pub source_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConflictView {
    pub id: String,
    pub explanation: String,
    pub evidence: Vec<String>,
    pub source_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    #[error("invalid request")]
    Invalid,
    #[error("not found")]
    Denied,
    #[error("stale revision")]
    Stale,
    #[error("duplicate call")]
    Duplicate,
    #[error("oversized input")]
    Oversized,
}

struct Grants {
    allowed_ids: Option<BTreeSet<String>>,
    projects: Option<BTreeSet<String>>,
    project: Option<String>,
}

/// Parse a tagged `op` request and reject unknown fields before dispatch.
pub fn parse_call(value: &Value) -> Result<ToolCall, ToolError> {
    let obj = value.as_object().ok_or(ToolError::Invalid)?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or(ToolError::Invalid)?;
    if !allowed_op_name(op) {
        return Err(ToolError::Denied);
    }
    reject_unknown_fields(op, obj)?;
    reject_oversized(obj)?;
    serde_json::from_value(value.clone()).map_err(|_| ToolError::Invalid)
}

pub fn dispatch_json(
    session: &mut Session,
    memory: &Memory,
    idx: &Index,
    value: &Value,
) -> Result<ToolResult, ToolError> {
    let call = parse_call(value)?;
    dispatch(session, memory, idx, &call)
}

/// Read-only dispatch over an immutable snapshot and a checked reader.
pub fn dispatch(
    session: &mut Session,
    memory: &Memory,
    idx: &Index,
    call: &ToolCall,
) -> Result<ToolResult, ToolError> {
    validate_call(call)?;
    bind_to_session(session, memory, idx)?;
    if snapshot_revision(memory) != session.revision {
        return Err(ToolError::Stale);
    }
    if !session.seen_calls.insert(call.id().to_string()) {
        return Err(ToolError::Duplicate);
    }
    let grants = intersect_grants(session, call)?;
    let result = match call {
        ToolCall::SearchMemory {
            id,
            limit,
            text,
            intent,
            ..
        } => search_memory(session, memory, idx, id, *limit, text, *intent, &grants)?,
        ToolCall::ResolveEntity {
            id,
            limit,
            name,
            kind,
            ..
        } => resolve_entity(memory, id, *limit, name, *kind, &grants)?,
        ToolCall::GetEntity { id, entity, .. } => get_entity(memory, id, entity, &grants)?,
        ToolCall::GetRelationships {
            id,
            limit,
            entity,
            depth,
            ..
        } => get_relationships(memory, id, *limit, entity, *depth, &grants)?,
        ToolCall::GetHistory {
            id,
            limit,
            entity,
            from,
            to,
            ..
        } => get_history(memory, id, *limit, entity, from, to, &grants)?,
        ToolCall::QueryFacts {
            id,
            limit,
            fact_type,
            from,
            to,
            ..
        } => query_facts(memory, id, *limit, fact_type, from, to, &grants)?,
        ToolCall::ReadNote {
            id,
            note,
            start,
            end,
            ..
        } => read_note(session, memory, idx, id, note, *start, *end, &grants)?,
        ToolCall::FindConflicts {
            id, limit, entity, ..
        } => find_conflicts(memory, id, *limit, entity, &grants)?,
    };
    remember_notes(session, &result);
    Ok(result)
}

/// Bind the snapshot and checked reader to the session KB before any read.
fn bind_to_session(session: &Session, memory: &Memory, idx: &Index) -> Result<(), ToolError> {
    let live = Memory::load(&session.kb).map_err(|_| ToolError::Denied)?;
    if live.notes != memory.notes || snapshot_revision(&live) != snapshot_revision(memory) {
        return Err(ToolError::Denied);
    }
    Index::checked(&session.kb, &memory.k, &memory.notes).map_err(|_| ToolError::Denied)?;
    for note in &memory.notes {
        let checked = idx
            .note_text(note.id.as_str())
            .map_err(|_| ToolError::Denied)?
            .ok_or(ToolError::Denied)?;
        if checked != note.text {
            return Err(ToolError::Denied);
        }
    }
    Ok(())
}

fn allowed_op_name(op: &str) -> bool {
    matches!(
        op,
        "search_memory"
            | "resolve_entity"
            | "get_entity"
            | "get_relationships"
            | "get_history"
            | "query_facts"
            | "read_note"
            | "find_conflicts"
    )
}

fn reject_unknown_fields(op: &str, obj: &serde_json::Map<String, Value>) -> Result<(), ToolError> {
    let allowed_keys: &[&str] = match op {
        "search_memory" => &[
            "id",
            "op",
            "limit",
            "text",
            "intent",
            "project",
            "allowed_ids",
        ],
        "resolve_entity" => &[
            "id",
            "op",
            "limit",
            "name",
            "kind",
            "project",
            "allowed_ids",
        ],
        "get_entity" | "find_conflicts" => {
            &["id", "op", "limit", "entity", "project", "allowed_ids"]
        }
        "get_relationships" => &[
            "id",
            "op",
            "limit",
            "entity",
            "depth",
            "project",
            "allowed_ids",
        ],
        "get_history" => &[
            "id",
            "op",
            "limit",
            "entity",
            "from",
            "to",
            "project",
            "allowed_ids",
        ],
        "query_facts" => &[
            "id",
            "op",
            "limit",
            "type",
            "from",
            "to",
            "project",
            "allowed_ids",
        ],
        "read_note" => &["id", "op", "limit", "note", "start", "end"],
        _ => return Err(ToolError::Denied),
    };
    if obj.keys().any(|key| !allowed_keys.contains(&key.as_str())) {
        return Err(ToolError::Invalid);
    }
    Ok(())
}

fn reject_oversized(obj: &serde_json::Map<String, Value>) -> Result<(), ToolError> {
    if let Some(id) = obj.get("id").and_then(Value::as_str) {
        if id.len() > MAX_CALL_ID {
            return Err(ToolError::Oversized);
        }
    }
    if let Some(text) = obj.get("text").and_then(Value::as_str) {
        if text.len() > MAX_TEXT {
            return Err(ToolError::Oversized);
        }
    }
    if let Some(name) = obj.get("name").and_then(Value::as_str) {
        if name.len() > MAX_NAME {
            return Err(ToolError::Oversized);
        }
    }
    for key in ["entity", "note", "project"] {
        if let Some(value) = obj.get(key).and_then(Value::as_str) {
            if value.len() > MAX_ID {
                return Err(ToolError::Oversized);
            }
        }
    }
    if let (Some(start), Some(end)) = (
        obj.get("start").and_then(Value::as_u64),
        obj.get("end").and_then(Value::as_u64),
    ) {
        if end.saturating_sub(start) > MAX_TEXT as u64 {
            return Err(ToolError::Oversized);
        }
    }
    Ok(())
}

fn validate_call(call: &ToolCall) -> Result<(), ToolError> {
    if call.id().is_empty() || call.id().len() > MAX_CALL_ID {
        return Err(if call.id().len() > MAX_CALL_ID {
            ToolError::Oversized
        } else {
            ToolError::Invalid
        });
    }
    if !allowed(call.op(), call.limit()) {
        return Err(ToolError::Invalid);
    }
    match call {
        ToolCall::SearchMemory { text, .. } => {
            if text.len() > MAX_TEXT {
                return Err(ToolError::Oversized);
            }
        }
        ToolCall::ResolveEntity { name, .. } => {
            if name.is_empty() {
                return Err(ToolError::Invalid);
            }
            if name.len() > MAX_NAME {
                return Err(ToolError::Oversized);
            }
        }
        ToolCall::GetEntity { entity, .. }
        | ToolCall::FindConflicts { entity, .. }
        | ToolCall::GetHistory { entity, .. } => check_id(entity)?,
        ToolCall::GetRelationships { entity, depth, .. } => {
            check_id(entity)?;
            if !(1..=2).contains(depth) {
                return Err(ToolError::Invalid);
            }
        }
        ToolCall::QueryFacts { fact_type, .. } => {
            if !matches!(
                fact_type.as_str(),
                "item" | "decision" | "shipped" | "metric" | "meeting" | "idea" | "note"
            ) {
                return Err(ToolError::Invalid);
            }
        }
        ToolCall::ReadNote {
            note, start, end, ..
        } => {
            check_id(note)?;
            if start > end || end.saturating_sub(*start) > MAX_TEXT {
                return Err(if end.saturating_sub(*start) > MAX_TEXT {
                    ToolError::Oversized
                } else {
                    ToolError::Invalid
                });
            }
        }
    }
    if let ToolCall::GetHistory { from, to, .. } | ToolCall::QueryFacts { from, to, .. } = call {
        parse_window(from, to)?;
    }
    Ok(())
}

fn check_id(id: &str) -> Result<(), ToolError> {
    if id.is_empty() {
        return Err(ToolError::Invalid);
    }
    if id.len() > MAX_ID {
        return Err(ToolError::Oversized);
    }
    Ok(())
}

fn parse_window(from: &str, to: &str) -> Result<(NaiveDate, NaiveDate), ToolError> {
    let start = from.parse::<NaiveDate>().map_err(|_| ToolError::Invalid)?;
    let end = to.parse::<NaiveDate>().map_err(|_| ToolError::Invalid)?;
    if end < start || (end - start).num_days() > MAX_WINDOW_DAYS {
        return Err(ToolError::Invalid);
    }
    Ok((start, end))
}

fn intersect_grants(session: &Session, call: &ToolCall) -> Result<Grants, ToolError> {
    if session
        .projects
        .as_ref()
        .is_some_and(|projects| projects.is_empty())
        || session
            .allowed_ids
            .as_ref()
            .is_some_and(|ids| ids.is_empty())
    {
        return Ok(Grants {
            allowed_ids: Some(BTreeSet::new()),
            projects: Some(BTreeSet::new()),
            project: None,
        });
    }
    let mut projects = session.projects.clone();
    if let Some(requested) = call.project() {
        check_id(requested)?;
        if let Some(granted) = &session.projects {
            if !granted.contains(requested) {
                return Err(ToolError::Denied);
            }
        }
        projects = Some(BTreeSet::from([requested.to_string()]));
    }
    let mut allowed_ids = session.allowed_ids.clone();
    if let Some(requested) = call.request_ids() {
        allowed_ids = Some(match allowed_ids {
            Some(granted) => granted.intersection(requested).cloned().collect(),
            None => requested.clone(),
        });
    }
    let project = match &projects {
        Some(set) if set.len() == 1 => set.iter().next().cloned(),
        _ => None,
    };
    Ok(Grants {
        allowed_ids,
        projects,
        project,
    })
}

fn search_memory(
    session: &Session,
    memory: &Memory,
    idx: &Index,
    id: &str,
    limit: usize,
    text: &str,
    intent: Intent,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let page = memory
        .search_checked(
            &session.kb,
            idx,
            SearchRequest {
                intent,
                text: text.to_string(),
                anchors: Vec::new(),
                allowed_ids: grants.allowed_ids.clone(),
                project: grants.project.clone(),
                effective_on: None,
                known_at: None,
                limit,
                remaining_tokens: SEARCH_TOKENS,
            },
        )
        .map_err(|_| ToolError::Denied)?;
    let truncated = page.truncated || page.rows.len() > limit;
    let evidence = filter_page(memory, page, grants, intent, limit);
    Ok(ToolResult::SearchMemory {
        id: id.to_string(),
        truncated,
        evidence,
    })
}

fn filter_page(
    memory: &Memory,
    page: SearchPage,
    grants: &Grants,
    intent: Intent,
    limit: usize,
) -> Vec<Evidence> {
    page.rows
        .into_iter()
        .filter(|row| evidence_in_scope(memory, row, grants, intent))
        .take(limit)
        .collect()
}

fn evidence_in_scope(memory: &Memory, row: &Evidence, grants: &Grants, intent: Intent) -> bool {
    if !id_allowed(grants, &row.id)
        && !id_allowed(grants, &row.canonical_id)
        && !row.source_ids.iter().any(|id| id_allowed(grants, id))
    {
        return false;
    }
    if intent == Intent::Compare {
        return project_allowed_or_unscoped(memory, row, grants);
    }
    project_allowed_or_unscoped(memory, row, grants)
}

fn project_allowed_or_unscoped(memory: &Memory, row: &Evidence, grants: &Grants) -> bool {
    let Some(projects) = &grants.projects else {
        return true;
    };
    match row_project(memory, row) {
        Some(project) => projects.contains(&project),
        None => true,
    }
}

fn row_project(memory: &Memory, row: &Evidence) -> Option<String> {
    if crate::summaries::is_summary_id(&row.id) || crate::summaries::is_summary_id(&row.canonical_id)
    {
        let id = if crate::summaries::is_summary_id(&row.id) {
            row.id.as_str()
        } else {
            row.canonical_id.as_str()
        };
        return crate::summaries::summary_scope(id)
            .and_then(|scope| crate::summaries::scope_project(memory, &scope));
    }
    if let Some(entity) = memory.reg.get(&EntityId::new(row.canonical_id.clone())) {
        return entity_project(memory, &entity.id);
    }
    if let Some(fact) =
        memory.st.facts.values().find(|fact| {
            fact.id.as_str() == row.canonical_id || format!("fact:{}", fact.id) == row.id
        })
    {
        return fact_project(memory, fact);
    }
    let note_id = row
        .id
        .strip_prefix("note:")
        .unwrap_or(row.canonical_id.as_str());
    memory
        .notes
        .iter()
        .find(|note| note.id.as_str() == note_id)
        .and_then(|note| note_project(memory, &memory.st, note))
}

fn resolve_entity(
    memory: &Memory,
    id: &str,
    limit: usize,
    name: &str,
    kind: EntityKind,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let project = grants
        .project
        .as_ref()
        .map(|project| EntityId::new(project.clone()));
    let resolution = if memory.reg.uses_scoped_identity() {
        memory
            .reg
            .resolve_scoped(kind, name, project.as_ref(), &memory.st.items)
    } else {
        memory.reg.resolve(kind, name)
    };
    let mut candidates = match resolution {
        Resolution::Known(entity) => vec![entity],
        Resolution::Ambiguous { candidates, .. } => candidates,
        Resolution::New(_) => Vec::new(),
    };
    candidates.retain(|entity| entity_visible(memory, entity, grants));
    candidates.truncate(limit);
    let ambiguous = candidates.len() > 1;
    let candidates = candidates
        .into_iter()
        .filter_map(|entity_id| {
            let entity = memory.reg.get(&entity_id)?;
            Some(EntityCandidate {
                id: entity.id.to_string(),
                name: entity.name.clone(),
                kind: kind_name(entity.kind).into(),
                confirmed: entity.confirmed,
            })
        })
        .collect();
    Ok(ToolResult::ResolveEntity {
        id: id.to_string(),
        candidates,
        ambiguous,
    })
}

fn get_entity(
    memory: &Memory,
    id: &str,
    entity: &str,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let entity_id = EntityId::new(entity);
    let Some(found) = memory.reg.get(&entity_id) else {
        return Err(ToolError::Denied);
    };
    if !entity_visible(memory, &found.id, grants) {
        return Err(ToolError::Denied);
    }
    let item = memory.st.items.get(&found.id);
    let source_ids = source_ids_for_entity(memory, &found.id, grants);
    Ok(ToolResult::GetEntity {
        id: id.to_string(),
        entity: EntityView {
            id: found.id.to_string(),
            kind: kind_name(found.kind).into(),
            name: found.name.clone(),
            aliases: found.aliases.clone(),
            confirmed: found.confirmed,
            project: item.and_then(|state| state.project.as_ref().map(ToString::to_string)),
            status: item.map(|state| item_status_name(state.status).into()),
            owner: item.and_then(|state| state.owner.as_ref().map(ToString::to_string)),
            source_ids,
        },
    })
}

fn get_relationships(
    memory: &Memory,
    id: &str,
    limit: usize,
    entity: &str,
    depth: usize,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let start = EntityId::new(entity);
    let Some(found) = memory.reg.get(&start) else {
        return Err(ToolError::Denied);
    };
    if !entity_visible(memory, &found.id, grants) {
        return Err(ToolError::Denied);
    }
    let mut frontier = HashSet::from([found.id.clone()]);
    let mut visited = HashSet::from([found.id.clone()]);
    let mut links = Vec::new();
    for _ in 0..depth {
        let mut next = HashSet::new();
        for edge in memory.st.graph.edges.values() {
            let from_hit = frontier.contains(&edge.from);
            let to_hit = edge.to.as_ref().is_some_and(|to| frontier.contains(to));
            if !from_hit && !to_hit {
                continue;
            }
            if !entity_visible(memory, &edge.from, grants) {
                continue;
            }
            if let Some(to) = &edge.to {
                if !entity_visible(memory, to, grants) {
                    continue;
                }
            }
            if let Some(project) = &edge.project {
                if grants
                    .projects
                    .as_ref()
                    .is_some_and(|granted| !granted.contains(project.as_str()))
                {
                    continue;
                }
            }
            let (quotes, source_ids) = scoped_assertion_quotes(memory, &edge.assertion_id, grants);
            if quotes.is_empty() && !source_ids.is_empty() {
                continue;
            }
            links.push(LinkView {
                assertion_id: edge.assertion_id.to_string(),
                kind: edge.kind.as_str().into(),
                from: edge.from.to_string(),
                to: edge.to.as_ref().map(ToString::to_string),
                confirmed: edge.confirmed,
                quotes,
                source_ids,
            });
            if visited.insert(edge.from.clone()) {
                next.insert(edge.from.clone());
            }
            if let Some(to) = &edge.to {
                if visited.insert(to.clone()) {
                    next.insert(to.clone());
                }
            }
        }
        frontier = next;
    }
    links.sort_by(|a, b| a.assertion_id.cmp(&b.assertion_id));
    links.dedup_by(|a, b| a.assertion_id == b.assertion_id);
    links.truncate(limit);
    Ok(ToolResult::GetRelationships {
        id: id.to_string(),
        links,
    })
}

fn get_history(
    memory: &Memory,
    id: &str,
    limit: usize,
    entity: &str,
    from: &str,
    to: &str,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let entity_id = EntityId::new(entity);
    let Some(found) = memory.reg.get(&entity_id) else {
        return Err(ToolError::Denied);
    };
    if !entity_visible(memory, &found.id, grants) {
        return Err(ToolError::Denied);
    }
    let (start, end) = parse_window(from, to)?;
    let mut events = Vec::new();
    for fact in recorded_facts(memory) {
        if !fact_involves(memory, &fact, &found.id) || !fact_visible(memory, &fact, grants) {
            continue;
        }
        let effective = fact_day(&fact);
        if !in_window(effective, start, end) {
            continue;
        }
        let current = memory.st.facts.contains_key(&fact.id);
        events.push(HistoryEvent {
            id: fact.id.to_string(),
            effective: effective.map(|day| day.to_string()),
            recorded_at: fact.at.to_rfc3339(),
            excerpt: fact.quote.clone(),
            confirmed: fact.status == Status::Confirmed,
            current,
            source_ids: vec![fact.note.to_string()],
        });
    }
    events.sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    events.truncate(limit);
    Ok(ToolResult::GetHistory {
        id: id.to_string(),
        events,
    })
}

fn query_facts(
    memory: &Memory,
    id: &str,
    limit: usize,
    fact_type: &str,
    from: &str,
    to: &str,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let (start, end) = parse_window(from, to)?;
    let mut facts: Vec<FactView> = memory
        .st
        .facts
        .values()
        .filter(|fact| fact.body.type_name() == fact_type)
        .filter(|fact| fact_visible(memory, fact, grants))
        .filter(|fact| in_window(fact_day(fact), start, end))
        .map(|fact| FactView {
            id: fact.id.to_string(),
            fact_type: fact.body.type_name().into(),
            confirmed: fact.status == Status::Confirmed,
            provisional: fact.status != Status::Confirmed,
            excerpt: fact.quote.clone(),
            effective: fact_day(fact).map(|day| day.to_string()),
            recorded_at: fact.at.to_rfc3339(),
            source_ids: vec![fact.note.to_string()],
        })
        .collect();
    facts.sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    facts.truncate(limit);
    Ok(ToolResult::QueryFacts {
        id: id.to_string(),
        facts,
    })
}

fn read_note(
    session: &Session,
    memory: &Memory,
    idx: &Index,
    id: &str,
    note: &str,
    start: usize,
    end: usize,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    if !session.returned_notes.contains(note) {
        return Err(ToolError::Denied);
    }
    let Some(found) = memory.notes.iter().find(|item| item.id.as_str() == note) else {
        return Err(ToolError::Denied);
    };
    if !note_visible(memory, found, grants) {
        return Err(ToolError::Denied);
    }
    let checked = idx
        .note_text(note)
        .map_err(|_| ToolError::Denied)?
        .ok_or(ToolError::Denied)?;
    if checked != found.text {
        return Err(ToolError::Denied);
    }
    if end > found.text.len()
        || !found.text.is_char_boundary(start)
        || !found.text.is_char_boundary(end)
    {
        return Err(ToolError::Invalid);
    }
    Ok(ToolResult::ReadNote {
        id: id.to_string(),
        note: note.to_string(),
        start,
        end,
        excerpt: found.text[start..end].to_string(),
    })
}

fn find_conflicts(
    memory: &Memory,
    id: &str,
    limit: usize,
    entity: &str,
    grants: &Grants,
) -> Result<ToolResult, ToolError> {
    let entity_id = EntityId::new(entity);
    let Some(found) = memory.reg.get(&entity_id) else {
        return Err(ToolError::Denied);
    };
    if !entity_visible(memory, &found.id, grants) {
        return Err(ToolError::Denied);
    }
    let mut conflicts = Vec::new();
    let visible_facts: Vec<&Fact> = memory
        .st
        .facts
        .values()
        .filter(|fact| fact_involves(memory, fact, &found.id) && fact_visible(memory, fact, grants))
        .collect();
    for fact in &visible_facts {
        if fact
            .doubts
            .iter()
            .any(|doubt| matches!(doubt, crate::records::Doubt::Conflict))
        {
            conflicts.push(ConflictView {
                id: fact.id.to_string(),
                explanation: "competing assertion".into(),
                evidence: vec![fact.quote.clone()],
                source_ids: vec![fact.note.to_string()],
            });
        }
    }
    for (left_index, left) in visible_facts.iter().enumerate() {
        for right in visible_facts.iter().skip(left_index + 1) {
            let unsettled = left.status != Status::Confirmed
                || right.status != Status::Confirmed
                || left
                    .doubts
                    .iter()
                    .chain(right.doubts.iter())
                    .any(|doubt| matches!(doubt, crate::records::Doubt::Conflict));
            if unsettled && competing_item_facts(left, right) {
                conflicts.push(ConflictView {
                    id: format!("{},{}", left.id, right.id),
                    explanation: "competing assertions".into(),
                    evidence: vec![left.quote.clone(), right.quote.clone()],
                    source_ids: vec![left.note.to_string(), right.note.to_string()],
                });
            }
        }
    }
    for cycle in &memory.st.graph.conflicts {
        let involved =
            cycle.assertions.iter().any(|assertion_id| {
                memory.st.graph.edges.get(assertion_id).is_some_and(|edge| {
                    edge.from == found.id || edge.to.as_ref() == Some(&found.id)
                }) || memory.k.assertions.iter().any(|assertion| {
                    assertion.id == *assertion_id && assertion_involves(assertion, &found.id)
                })
            });
        if !involved {
            continue;
        }
        let mut evidence = Vec::new();
        let mut source_ids = Vec::new();
        for assertion_id in &cycle.assertions {
            let (quotes, sources) = scoped_assertion_quotes(memory, assertion_id, grants);
            evidence.extend(quotes);
            source_ids.extend(sources);
        }
        if evidence.is_empty() && !source_ids.is_empty() {
            continue;
        }
        conflicts.push(ConflictView {
            id: cycle
                .assertions
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
            explanation: "parent cycle".into(),
            evidence,
            source_ids,
        });
    }
    for conflict in crate::conflicts::decision_conflicts(
        &memory.k,
        crate::relationships::projection_day(&memory.k),
    ) {
        let involved = conflict.assertions.iter().any(|assertion_id| {
            memory.k.assertions.iter().any(|assertion| {
                assertion.id == *assertion_id && assertion_involves(assertion, &found.id)
            })
        });
        if !involved {
            continue;
        }
        if conflict.project.as_ref().is_some_and(|project| {
            grants
                .projects
                .as_ref()
                .is_some_and(|granted| !granted.contains(project.as_str()))
        }) {
            continue;
        }
        conflicts.push(ConflictView {
            id: conflict
                .assertions
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
            explanation: conflict.explanation,
            evidence: Vec::new(),
            source_ids: Vec::new(),
        });
    }
    conflicts.truncate(limit);
    Ok(ToolResult::FindConflicts {
        id: id.to_string(),
        conflicts,
    })
}

fn remember_notes(session: &mut Session, result: &ToolResult) {
    let mut ids = Vec::new();
    match result {
        ToolResult::SearchMemory { evidence, .. } => {
            for row in evidence {
                ids.push(row.canonical_id.clone());
                ids.extend(row.source_ids.iter().cloned());
                if let Some(note) = row.id.strip_prefix("note:") {
                    ids.push(note.to_string());
                }
            }
        }
        ToolResult::GetEntity { entity, .. } => ids.extend(entity.source_ids.iter().cloned()),
        ToolResult::GetRelationships { links, .. } => {
            for link in links {
                ids.extend(link.source_ids.iter().cloned());
            }
        }
        ToolResult::GetHistory { events, .. } => {
            for event in events {
                ids.extend(event.source_ids.iter().cloned());
            }
        }
        ToolResult::QueryFacts { facts, .. } => {
            for fact in facts {
                ids.extend(fact.source_ids.iter().cloned());
            }
        }
        ToolResult::FindConflicts { conflicts, .. } => {
            for conflict in conflicts {
                ids.extend(conflict.source_ids.iter().cloned());
            }
        }
        ToolResult::ReadNote { note, .. } => ids.push(note.clone()),
        ToolResult::ResolveEntity { .. } => {}
    }
    for id in ids {
        if id.starts_with("n_") {
            session.returned_notes.insert(id);
        }
    }
}

fn entity_visible(memory: &Memory, id: &EntityId, grants: &Grants) -> bool {
    let Some(entity) = memory.reg.get(id) else {
        return false;
    };
    if !id_allowed(grants, entity.id.as_str()) && !id_allowed(grants, id.as_str()) {
        return false;
    }
    let Some(projects) = &grants.projects else {
        return true;
    };
    match entity.kind {
        EntityKind::Project => projects.contains(entity.id.as_str()),
        EntityKind::Item => entity_project(memory, &entity.id)
            .map(|project| projects.contains(&project))
            .unwrap_or(true),
        EntityKind::Person => true,
    }
}

fn fact_visible(memory: &Memory, fact: &Fact, grants: &Grants) -> bool {
    if !id_allowed(grants, fact.id.as_str()) && !id_allowed(grants, fact.note.as_str()) {
        let entities = fact.body.entities();
        if !entities
            .iter()
            .any(|entity| id_allowed(grants, entity.as_str()))
        {
            return false;
        }
    }
    if let Some(projects) = &grants.projects {
        if let Some(project) = fact_project(memory, fact) {
            if !projects.contains(&project) {
                return false;
            }
        }
    }
    note_id_visible(memory, fact.note.as_str(), grants)
}

fn note_visible(memory: &Memory, note: &crate::inbox::Note, grants: &Grants) -> bool {
    if !id_allowed(grants, note.id.as_str()) {
        return false;
    }
    note_id_visible(memory, note.id.as_str(), grants)
}

fn note_id_visible(memory: &Memory, note_id: &str, grants: &Grants) -> bool {
    let Some(projects) = &grants.projects else {
        return memory.notes.iter().any(|note| note.id.as_str() == note_id);
    };
    memory
        .notes
        .iter()
        .find(|note| note.id.as_str() == note_id)
        .map(|note| {
            note_project(memory, &memory.st, note)
                .map(|project| projects.contains(&project))
                .unwrap_or(true)
        })
        .unwrap_or(false)
}

fn id_allowed(grants: &Grants, id: &str) -> bool {
    match &grants.allowed_ids {
        None => true,
        Some(allowed) => allowed.contains(id),
    }
}

fn entity_project(memory: &Memory, id: &EntityId) -> Option<String> {
    memory
        .st
        .items
        .get(id)
        .and_then(|state| state.project.as_ref())
        .map(ToString::to_string)
        .or_else(|| {
            memory
                .reg
                .get(id)
                .filter(|entity| entity.kind == EntityKind::Project)
                .map(|entity| entity.id.to_string())
        })
}

fn fact_project(memory: &Memory, fact: &Fact) -> Option<String> {
    match &fact.body {
        FactBody::Item { item, project, .. } => project
            .as_ref()
            .map(ToString::to_string)
            .or_else(|| entity_project(memory, item)),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => {
            project.as_ref().map(ToString::to_string)
        }
        _ => None,
    }
}

fn note_project(memory: &Memory, state: &State, note: &crate::inbox::Note) -> Option<String> {
    let mut projects = BTreeSet::new();
    let mut filed = false;
    for fact in state.facts.values().filter(|fact| fact.note == note.id) {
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

fn source_ids_for_entity(memory: &Memory, entity: &EntityId, grants: &Grants) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for fact in memory.st.facts.values() {
        if fact_involves(memory, fact, entity) && fact_visible(memory, fact, grants) {
            ids.insert(fact.id.to_string());
            ids.insert(fact.note.to_string());
        }
    }
    ids.into_iter().collect()
}

fn fact_involves(memory: &Memory, fact: &Fact, entity: &EntityId) -> bool {
    let canon = memory.reg.canon(entity);
    fact.speaker
        .as_ref()
        .is_some_and(|speaker| memory.reg.canon(speaker) == canon)
        || fact
            .body
            .entities()
            .iter()
            .any(|id| memory.reg.canon(id) == canon)
}

fn recorded_facts(memory: &Memory) -> Vec<Fact> {
    memory
        .k
        .records
        .iter()
        .filter_map(|record| match record {
            crate::records::Record::Fact(fact) => Some(fact.clone()),
            _ => None,
        })
        .collect()
}

fn fact_day(fact: &Fact) -> Option<NaiveDate> {
    fact.when
        .as_ref()
        .map(|when| match when {
            When::Day(day) => *day,
            When::Range { from, .. } => *from,
        })
        .or(Some(fact.at.date_naive()))
}

fn in_window(day: Option<NaiveDate>, start: NaiveDate, end: NaiveDate) -> bool {
    day.is_some_and(|day| day >= start && day <= end)
}

fn scoped_assertion_quotes(
    memory: &Memory,
    assertion_id: &crate::ids::AssertionId,
    grants: &Grants,
) -> (Vec<String>, Vec<String>) {
    let Some(assertion) = memory
        .k
        .assertions
        .iter()
        .find(|item| &item.id == assertion_id)
    else {
        return (Vec::new(), Vec::new());
    };
    let mut quotes = Vec::new();
    let mut source_ids = Vec::new();
    for source in &assertion.sources {
        if !note_id_visible(memory, source.note.as_str(), grants) {
            continue;
        }
        if !id_allowed(grants, source.note.as_str())
            && source
                .fact
                .as_ref()
                .is_none_or(|fact| !id_allowed(grants, fact.as_str()))
        {
            continue;
        }
        quotes.push(source.quote.clone());
        source_ids.push(source.note.to_string());
    }
    (quotes, source_ids)
}

fn assertion_involves(assertion: &crate::assertions::Assertion, entity: &EntityId) -> bool {
    match &assertion.body {
        crate::assertions::AssertionBody::PartOf { from, to }
        | crate::assertions::AssertionBody::RelatedTo { from, to }
        | crate::assertions::AssertionBody::DependsOn { from, to } => {
            from == entity || to == entity
        }
        crate::assertions::AssertionBody::BlockedBy { from, to, .. } => {
            from == entity || to.as_ref() == Some(entity)
        }
        crate::assertions::AssertionBody::Alias { subject, .. }
        | crate::assertions::AssertionBody::Subtype { subject, .. }
        | crate::assertions::AssertionBody::Preference { subject, .. } => subject == entity,
        _ => false,
    }
}

fn kind_name(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::Person => "person",
        EntityKind::Project => "project",
        EntityKind::Item => "item",
    }
}

fn item_status_name(status: crate::records::ItemStatus) -> &'static str {
    match status {
        crate::records::ItemStatus::Open => "open",
        crate::records::ItemStatus::InProgress => "in_progress",
        crate::records::ItemStatus::Blocked => "blocked",
        crate::records::ItemStatus::Done => "done",
        crate::records::ItemStatus::Dropped => "dropped",
    }
}

fn competing_item_facts(left: &Fact, right: &Fact) -> bool {
    match (&left.body, &right.body) {
        (
            FactBody::Item {
                item: left_item,
                to: left_to,
                to_status: left_status,
                due: left_due,
                project: left_project,
                ..
            },
            FactBody::Item {
                item: right_item,
                to: right_to,
                to_status: right_status,
                due: right_due,
                project: right_project,
                ..
            },
        ) if left_item == right_item => {
            (left_status.is_some() && right_status.is_some() && left_status != right_status)
                || (left_to.is_some() && right_to.is_some() && left_to != right_to)
                || (left_due.is_some() && right_due.is_some() && left_due != right_due)
                || (left_project.is_some()
                    && right_project.is_some()
                    && left_project != right_project)
        }
        _ => false,
    }
}

/// Confirmed structured facts for an external grant, filtered before pagination.
pub(crate) fn granted_facts<'a>(
    memory: &'a Memory,
    fact_type: &str,
    grants: &BTreeSet<String>,
) -> Vec<&'a Fact> {
    crate::external::redact::visible_facts(memory, fact_type, grants)
}

/// Page a grant-filtered fact list. Hidden rows never affect the count.
pub(crate) fn page_granted_facts<'a>(
    facts: &'a [&'a Fact],
    offset: usize,
    limit: usize,
) -> (&'a [&'a Fact], bool) {
    if offset >= facts.len() {
        return (&[], false);
    }
    let end = offset.saturating_add(limit).min(facts.len());
    (&facts[offset..end], end < facts.len())
}

/// Resolve a confirmed in-scope entity for an external read.
pub(crate) fn granted_entity(
    memory: &Memory,
    token: &str,
    grants: &BTreeSet<String>,
    handles: &std::collections::BTreeMap<String, String>,
) -> Option<EntityId> {
    crate::external::redact::resolve_entity(memory, token, grants, handles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_tools() {
        assert!(allowed("get_history", 20));
        assert!(!allowed("search_memory", 21));
        assert!(!allowed("write_fact", 1));
    }
}
