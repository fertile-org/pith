//! Evidence and field filtering at the external grant boundary.
//!
//! Confirmed structured `get_entity` and `query_facts` reads only. Every
//! underlying source must be in the grant. Raw notes, quotes, unscoped rows,
//! inferred identities, and summaries stay out.

use crate::entities::EntityKind;
use crate::ids::EntityId;
use crate::memory::retrieval::{
    candidate_source_projects, entity_source_projects, fact_source_projects, granted_entity_ids,
};
use crate::memory::Memory;
use crate::records::{Fact, FactBody, ItemStatus, Status};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

const MAX_LIMIT: usize = 20;
const MAX_ID: usize = 256;

/// Every underlying source must be in the grant. Empty sources stay private.
pub(crate) fn permitted(grants: &[&str], sources: &[&str]) -> bool {
    !sources.is_empty() && sources.iter().all(|s| grants.contains(s))
}

pub(crate) fn permitted_owned(grants: &BTreeSet<String>, sources: &[String]) -> bool {
    let grant_refs: Vec<&str> = grants.iter().map(String::as_str).collect();
    let source_refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    permitted(&grant_refs, &source_refs)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    pub error: &'static str,
}

impl ReadError {
    pub fn denied() -> Self {
        Self { error: "denied" }
    }

    pub fn invalid() -> Self {
        Self { error: "invalid" }
    }

    pub fn body(&self) -> Value {
        json!({ "error": self.error })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadCall {
    GetEntity {
        entity: String,
    },
    QueryFacts {
        fact_type: String,
        limit: usize,
        cursor: Option<String>,
    },
}

impl ReadCall {
    pub(crate) fn op(&self) -> &'static str {
        match self {
            Self::GetEntity { .. } => "get_entity",
            Self::QueryFacts { .. } => "query_facts",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct QueryCursor {
    pub epoch: u64,
    pub revision: String,
    pub fact_type: String,
    pub offset: usize,
    pub projects: BTreeSet<String>,
}

pub(crate) fn parse_read(value: &Value) -> Result<ReadCall, ReadError> {
    let obj = value.as_object().ok_or_else(ReadError::invalid)?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(ReadError::invalid)?;
    match op {
        "get_entity" => {
            reject_unknown(obj, &["op", "entity", "limit"])?;
            if let Some(limit) = obj.get("limit") {
                parse_limit(limit)?;
            }
            let entity = required_text(obj, "entity")?;
            Ok(ReadCall::GetEntity { entity })
        }
        "query_facts" => {
            reject_unknown(obj, &["op", "type", "limit", "cursor"])?;
            let fact_type = required_text(obj, "type")?;
            if !matches!(
                fact_type.as_str(),
                "item" | "decision" | "shipped" | "metric" | "meeting" | "idea" | "note"
            ) {
                return Err(ReadError::invalid());
            }
            let limit = match obj.get("limit") {
                Some(limit) => parse_limit(limit)?,
                None => MAX_LIMIT,
            };
            let cursor = match obj.get("cursor") {
                None | Some(Value::Null) => None,
                Some(Value::String(cursor)) if !cursor.is_empty() && cursor.len() <= MAX_ID => {
                    Some(cursor.clone())
                }
                _ => return Err(ReadError::invalid()),
            };
            Ok(ReadCall::QueryFacts {
                fact_type,
                limit,
                cursor,
            })
        }
        _ => Err(ReadError::denied()),
    }
}

pub(crate) fn entity_visible(
    memory: &Memory,
    entity_id: &EntityId,
    grants: &BTreeSet<String>,
) -> bool {
    let Some(entity) = memory.reg.get(entity_id) else {
        return false;
    };
    if !entity.confirmed {
        return false;
    }
    if !matches!(entity.kind, EntityKind::Item | EntityKind::Project) {
        return false;
    }
    let sources = entity_source_projects(memory, &entity.id);
    candidate_allowed(
        memory,
        entity.id.as_str(),
        entity.id.as_str(),
        &sources,
        sources.first().map(String::as_str),
        entity.confirmed,
        grants,
    )
}

pub(crate) fn fact_visible(memory: &Memory, fact: &Fact, grants: &BTreeSet<String>) -> bool {
    if fact.status != Status::Confirmed {
        return false;
    }
    if matches!(
        fact.body,
        FactBody::Note { .. } | FactBody::Meeting { .. } | FactBody::Metric { .. }
    ) {
        return false;
    }
    permitted_owned(grants, &fact_source_projects(memory, fact))
}

pub(crate) fn resolve_entity(
    memory: &Memory,
    token: &str,
    grants: &BTreeSet<String>,
    handles: &std::collections::BTreeMap<String, String>,
) -> Option<EntityId> {
    let allowed = granted_entity_ids(memory, |sources| permitted_owned(grants, sources));
    if let Some(real) = handles.get(token) {
        let id = EntityId::new(real.clone());
        return (allowed.iter().any(|item| item == real) && entity_visible(memory, &id, grants))
            .then_some(id);
    }
    if looks_like_raw_id(token) {
        return None;
    }
    let mut matches = Vec::new();
    for entity in memory.reg.all() {
        if entity.name == token
            && allowed.iter().any(|item| item == entity.id.as_str())
            && entity_visible(memory, &entity.id, grants)
        {
            matches.push(entity.id.clone());
        }
    }
    if matches.len() == 1 {
        matches.pop()
    } else {
        None
    }
}

pub(crate) fn entity_payload(
    memory: &Memory,
    entity_id: &EntityId,
    fields: &BTreeSet<String>,
    handle: &str,
) -> Value {
    let entity = memory.reg.get(entity_id);
    let item = memory.st.items.get(entity_id);
    let mut raw = Map::new();
    raw.insert("id".into(), json!(handle));
    if let Some(entity) = entity {
        raw.insert("name".into(), json!(entity.name));
        raw.insert("kind".into(), json!(kind_name(entity.kind)));
        raw.insert("confirmed".into(), json!(entity.confirmed));
    }
    if let Some(item) = item {
        raw.insert("status".into(), json!(item_status_name(item.status)));
        if let Some(project) = &item.project {
            raw.insert("project".into(), json!(project.to_string()));
        }
    }
    json!({
        "op": "get_entity",
        "entity": redact_fields(fields, raw),
    })
}

pub(crate) fn fact_payload(
    memory: &Memory,
    fact: &Fact,
    fields: &BTreeSet<String>,
    handle: &str,
) -> Value {
    let mut raw = Map::new();
    raw.insert("id".into(), json!(handle));
    raw.insert("type".into(), json!(fact.body.type_name()));
    raw.insert("confirmed".into(), json!(fact.status == Status::Confirmed));
    if let Some(day) = fact_day(fact) {
        raw.insert("effective".into(), json!(day));
    }
    raw.insert("recorded_at".into(), json!(fact.at.to_rfc3339()));
    match &fact.body {
        FactBody::Item {
            item, to_status, ..
        } => {
            if let Some(entity) = memory.reg.get(item) {
                raw.insert("name".into(), json!(entity.name));
            }
            if let Some(status) = to_status {
                raw.insert("status".into(), json!(item_status_name(*status)));
            } else if let Some(state) = memory.st.items.get(item) {
                raw.insert("status".into(), json!(item_status_name(state.status)));
            }
        }
        FactBody::Decision { text, .. } => {
            raw.insert("name".into(), json!(text));
        }
        FactBody::Shipped {
            what, to_status, ..
        } => {
            raw.insert("name".into(), json!(what));
            if let Some(status) = to_status {
                raw.insert("status".into(), json!(item_status_name(*status)));
            }
        }
        FactBody::Idea { text, .. } => {
            raw.insert("name".into(), json!(text));
        }
        _ => {}
    }
    Value::Object(redact_fields(fields, raw))
}

pub(crate) fn visible_facts<'a>(
    memory: &'a Memory,
    fact_type: &str,
    grants: &BTreeSet<String>,
) -> Vec<&'a Fact> {
    let mut facts: Vec<&Fact> = memory
        .st
        .facts
        .values()
        .filter(|fact| fact.body.type_name() == fact_type)
        .filter(|fact| fact_visible(memory, fact, grants))
        .collect();
    facts.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    facts
}

pub(crate) fn candidate_allowed(
    memory: &Memory,
    candidate_id: &str,
    canonical_id: &str,
    source_ids: &[String],
    project: Option<&str>,
    confirmed: bool,
    grants: &BTreeSet<String>,
) -> bool {
    if !confirmed {
        return false;
    }
    if crate::summaries::is_summary_id(candidate_id)
        || source_ids
            .iter()
            .any(|id| crate::summaries::is_summary_id(id))
    {
        return false;
    }
    permitted_owned(
        grants,
        &candidate_source_projects(memory, candidate_id, canonical_id, source_ids, project),
    )
}

fn redact_fields(fields: &BTreeSet<String>, raw: Map<String, Value>) -> Map<String, Value> {
    raw.into_iter()
        .filter(|(key, _)| fields.contains(key))
        .collect()
}

fn reject_unknown(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), ReadError> {
    if obj.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(ReadError::invalid());
    }
    Ok(())
}

fn required_text(obj: &Map<String, Value>, key: &str) -> Result<String, ReadError> {
    let value = obj
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(ReadError::invalid)?;
    if value.is_empty() || value.len() > MAX_ID {
        return Err(ReadError::invalid());
    }
    Ok(value.to_string())
}

fn parse_limit(value: &Value) -> Result<usize, ReadError> {
    let limit = value.as_u64().ok_or_else(ReadError::invalid)? as usize;
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ReadError::invalid());
    }
    Ok(limit)
}

fn looks_like_raw_id(token: &str) -> bool {
    token.starts_with("item/")
        || token.starts_with("project/")
        || token.starts_with("person/")
        || token.starts_with("f_")
        || token.starts_with("n_")
        || token.starts_with("summary:")
        || token.starts_with("summary/")
}

fn kind_name(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::Person => "person",
        EntityKind::Project => "project",
        EntityKind::Item => "item",
    }
}

fn item_status_name(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Open => "open",
        ItemStatus::InProgress => "in_progress",
        ItemStatus::Blocked => "blocked",
        ItemStatus::Done => "done",
        ItemStatus::Dropped => "dropped",
    }
}

fn fact_day(fact: &Fact) -> Option<String> {
    fact.when.as_ref().map(|when| match when {
        crate::records::When::Day(day) => day.to_string(),
        crate::records::When::Range { from, .. } => from.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_scope_is_private() {
        assert!(!permitted(&["harbor"], &["harbor", "meadow"]));
        assert!(!permitted(&["harbor"], &[]));
        assert!(permitted(&["harbor"], &["harbor"]));
    }
}
