//! The accuracy gate: every fact the model proposes is checked by code
//! (quote, entities, speaker, dates, conflicts) before anything is stored.

use crate::assertions::{Assertion, EventRole};
use crate::conflicts;
use crate::dates::{chat_timestamp_prefix, explicit_dates, resolve_relative};
use crate::entities::{entity_id, EntityKind, EntityOp, EntityRecord, Registry, Resolution};
use crate::extract::{appears, BatchContext, ExtractOutput, RawBody, RawFact};
use crate::ids::{new_fact_id, BatchId, EntityId, FactId, NoteId};
use crate::prep::Prepared;
use crate::records::*;
use crate::state::State;
use crate::temporal::Event;
use crate::text::{fold, quote_in};
use chrono::{DateTime, Datelike, FixedOffset};
use regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct Validated {
    pub records: Vec<Record>,
    pub entities: Vec<EntityRecord>,
    pub assertions: Vec<Assertion>,
    pub rejected: Vec<(NoteId, String)>,
    pub no_facts: Vec<NoteId>,
    /// Why each conflicting fact conflicts; later turned into questions.
    pub conflicts: Vec<(FactId, String)>,
}

/// Entities a single fact would create, committed only if the fact is kept.
#[derive(Default)]
struct Pending {
    doubts: Vec<Doubt>,
    creates: Vec<(EntityId, EntityKind, String, Status)>,
}

impl Pending {
    fn doubt(&mut self, d: Doubt) {
        if !self.doubts.contains(&d) {
            self.doubts.push(d);
        }
    }
}

fn ticket_keys(name: &str) -> Vec<&str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\b[A-Z][A-Z0-9]{1,9}-\d+\b").unwrap());
    re.find_iter(name).map(|m| m.as_str()).collect()
}

/// What the note itself proves: its ticket keys and the targets code knows.
struct Checks<'a> {
    prepared: &'a Prepared,
    note_facts: &'a [RawFact],
    state: &'a State,
    /// The folded note text.
    note: &'a str,
    /// The folded quote for the fact or correction being checked.
    quote: &'a str,
    /// Folded names the owner @mentioned in their own text.
    owner_mentions: &'a [String],
    known_fact: &'a dyn Fn(&FactId) -> bool,
    /// Folded item title used to isolate a clause when the quote spans the line.
    focus: Option<&'a str>,
}

/// True when the note names this entity: the written name, or any name or
/// alias the registry holds for it, appears (whole words) in the folded note.
/// A scoped alias exclusion keeps that alias from counting as evidence in the
/// same project.
pub fn supported(
    reg: &Registry,
    note_text: &str,
    written: &str,
    resolved: &EntityId,
    project: Option<&EntityId>,
) -> bool {
    if resolved.as_str() == "person/me" {
        return true;
    }
    if appears(note_text, &fold(written)) {
        let blocked = reg.get(resolved).is_some_and(|e| {
            fold(&e.name) != fold(written) && reg.alias_excluded_in_scope(resolved, written, project)
        });
        if !blocked {
            let scoped_elsewhere = project.is_some_and(|scope| {
                reg.scoped_alias_names(resolved).any(|alias| fold(alias) == fold(written))
                    && !reg.scoped_aliases(Some(scope), resolved).any(|alias| fold(alias) == fold(written))
                    && !reg.scoped_aliases(None, resolved).any(|alias| fold(alias) == fold(written))
                    && reg.get(resolved).is_some_and(|e| fold(&e.name) != fold(written)
                        && !reg.aliases_in_scope(e, project).any(|alias| fold(alias) == fold(written)))
            });
            if !scoped_elsewhere {
                return true;
            }
        }
    }
    reg.get(resolved).is_some_and(|e| {
        appears(note_text, &fold(&e.name))
            || reg.aliases_in_scope(e, project).any(|n| appears(note_text, &fold(n)))
            || reg.scoped_aliases(project, resolved).any(|n| appears(note_text, &fold(n)))
    })
}

fn excluded_fallback_id(
    reg: &Registry,
    kind: EntityKind,
    name: &str,
    known: &EntityId,
    note: &crate::ids::NoteId,
    project: Option<&EntityId>,
) -> EntityId {
    if reg.uses_scoped_identity() {
        return Registry::captured_entity_id(kind, name, note, project);
    }
    let fallback = entity_id(kind, name);
    if fallback == *known || reg.canon(&fallback) == reg.canon(known) {
        Registry::captured_entity_id(kind, name, note, project)
    } else {
        fallback
    }
}

fn scoped_item_alias_matches(reg: &Registry, id: &EntityId, name: &str, project: Option<&EntityId>, state: &State) -> bool {
    let q = fold(name);
    if let Some(scope) = project {
        return reg.scoped_aliases(Some(scope), id).any(|alias| fold(alias) == q)
            || reg.scoped_aliases(None, id).any(|alias| fold(alias) == q);
    }
    if reg.scoped_aliases(None, id).any(|alias| fold(alias) == q) {
        return true;
    }
    let inferred = crate::state::item_project(state, id, reg);
    inferred.as_ref().is_some_and(|scope| {
        reg.scoped_aliases(Some(scope), id).any(|alias| fold(alias) == q)
    })
}

fn excluded_alias_match(reg: &Registry, id: &EntityId, name: &str, project: Option<&EntityId>) -> bool {
    reg.get(id).is_some_and(|e| {
        if fold(&e.name) == fold(name) {
            return false;
        }
        if reg.alias_excluded_in_scope(id, name, project) {
            return true;
        }
        e.kind == EntityKind::Project
            && project.is_none()
            && reg.alias_excluded_in_scope(id, name, Some(id))
    })
}

/// Names in the note that actually support resolving `written` to `resolved`.
fn supporting_names(
    reg: &Registry,
    note: &str,
    written: &str,
    resolved: &EntityId,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut push = |name: &str| {
        if appears(note, &fold(name)) && !names.iter().any(|existing| fold(existing) == fold(name)) {
            names.push(name.to_string());
        }
    };
    push(written);
    if let Some(e) = reg.get(resolved) {
        push(&e.name);
        for alias in &e.aliases {
            push(alias);
        }
        for alias in reg.scoped_alias_names(resolved) {
            push(alias);
        }
        for alias in reg.historical_scoped_alias_names(resolved) {
            push(alias);
        }
        for alias in reg.excluded_alias_names(resolved) {
            push(alias);
        }
    }
    names
}

fn project_supported_by_allowed_evidence(reg: &Registry, note: &str, written: &str, resolved: &EntityId) -> bool {
    let Some(entity) = reg.get(resolved) else { return false };
    if entity.kind != EntityKind::Project {
        return true;
    }
    if appears(note, &fold(&entity.name)) || appears(note, &fold(written)) && fold(written) == fold(&entity.name) {
        return true;
    }
    if appears(note, &fold(resolved.as_str())) {
        return true;
    }
    let allowed = reg.aliases_in_scope(entity, Some(resolved))
        .any(|alias| appears(note, &fold(alias)))
        || reg.scoped_aliases(Some(resolved), resolved).any(|alias| appears(note, &fold(alias)))
        || reg.scoped_aliases(None, resolved).any(|alias| {
            appears(note, &fold(alias)) && !reg.alias_excluded_in_scope(resolved, alias, Some(resolved))
        });
    if allowed {
        return true;
    }
    let named = crate::extract::named_projects(reg, note);
    if !named.is_empty() && !named.iter().any(|id| reg.canon(id) == reg.canon(resolved)) {
        return false;
    }
    false
}

fn stored_project_from_clause(
    reg: &Registry,
    name: Option<&String>,
    ck: &Checks,
    p: &mut Pending,
) -> Option<EntityId> {
    let name = name?;
    let evidence = local_project_evidence(ck);
    let scoped = reg.uses_scoped_identity();
    let resolution = if scoped {
        reg.resolve_scoped(EntityKind::Project, name, None, &ck.state.items)
    } else {
        reg.resolve(EntityKind::Project, name)
    };
    match resolution {
        Resolution::Known(id) if project_supported_by_allowed_evidence(reg, &evidence, name, &id) => Some(id),
        Resolution::New(_) | Resolution::Ambiguous { .. }
            if appears(&evidence, &fold(name))
                || crate::extract::named_projects(reg, &evidence).iter().any(|id| {
                    reg.get(id).is_some_and(|e| fold(&e.name) == fold(name))
                }) =>
        {
            Some(resolve(reg, EntityKind::Project, name, None, ck, p))
        }
        _ => {
            p.doubt(Doubt::AmbiguousEntity);
            None
        }
    }
}

fn project_named_in_evidence(reg: &Registry, evidence: &str, name: &str) -> bool {
    appears(evidence, &fold(name))
        || crate::extract::named_projects(reg, evidence).iter().any(|id| {
            reg.canon(id).as_str() == name
                || reg.get(id).is_some_and(|e| fold(&e.name) == fold(name) || e.id.as_str() == name)
        })
}

fn evidence_excluded_in_scopes(
    reg: &Registry,
    note: &str,
    written: &str,
    resolved: &EntityId,
    scopes: &[EntityId],
) -> bool {
    let Some(entity) = reg.get(resolved) else { return false };
    if appears(note, &fold(&entity.name)) {
        return false;
    }
    let evidence = supporting_names(reg, note, written, resolved);
    evidence.iter().any(|name| {
        scopes.iter().any(|scope| excluded_alias_match(reg, resolved, name, Some(scope)))
    })
}

fn known_item_in_inferred_scope(
    reg: &Registry,
    name: &str,
    project: Option<&EntityId>,
    ck: &Checks,
) -> Option<EntityId> {
    let q = fold(name);
    let matches: Vec<_> = reg.all()
        .filter(|e| e.kind == EntityKind::Item)
        .filter(|e| fold(&e.name) == q || e.aliases.iter().any(|alias| fold(alias) == q)
            || scoped_item_alias_matches(reg, &e.id, name, project, ck.state))
        .map(|e| e.id.clone())
        .filter(|id| {
            project.is_none_or(|scope| crate::state::item_project(ck.state, id, reg).as_ref() == Some(scope))
        })
        .collect();
    (matches.len() == 1).then(|| matches.into_iter().next().expect("one item"))
}

fn existing_item_project(reg: &Registry, name: &str, ck: &Checks) -> Option<EntityId> {
    existing_item_in_scope(reg, name, None, ck)
        .and_then(|id| crate::state::item_project(ck.state, &id, reg))
}

fn existing_item_in_scope(
    reg: &Registry,
    name: &str,
    project: Option<&EntityId>,
    ck: &Checks,
) -> Option<EntityId> {
    let id = if let Some(&key) = ticket_keys(name).first() {
        entity_id(EntityKind::Item, key)
    } else if reg.get(&EntityId::new(name)).is_some() {
        EntityId::new(name)
    } else if let Some(id) = known_item_in_inferred_scope(reg, name, project, ck) {
        id
    } else {
        match if reg.uses_scoped_identity() {
            reg.resolve_scoped(EntityKind::Item, name, project, &ck.state.items)
        } else {
            reg.resolve(EntityKind::Item, name)
        } {
            Resolution::Known(id) => id,
            _ => {
                let q = fold(name);
                let matches: Vec<_> = reg.all()
                    .filter(|e| e.kind == EntityKind::Item)
                    .filter(|e| fold(&e.name) == q || e.aliases.iter().any(|alias| fold(alias) == q)
                        || scoped_item_alias_matches(reg, &e.id, name, project, ck.state))
                    .map(|e| e.id.clone())
                    .filter(|id| {
                        project.is_none_or(|scope| crate::state::item_project(ck.state, id, reg).as_ref() == Some(scope))
                    })
                    .collect();
                if matches.len() != 1 {
                    return None;
                }
                matches.into_iter().next()?
            }
        }
    };
    Some(reg.canon(&id))
}

fn fact_project(reg: &Registry, body: &FactBody, state: &State) -> Option<EntityId> {
    match body {
        FactBody::Item { project, item, .. } => project.clone().or_else(|| {
            crate::state::item_project(state, &reg.canon(item), reg)
        }),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => project.clone(),
        _ => None,
    }
}

fn same_note_item_project(reg: &Registry, raw: &RawFact, ck: &Checks, p: &mut Pending) -> Option<EntityId> {
    let RawBody::Item { item, .. } = &raw.body else { return None };
    let title = fold(item);
    ck.note_facts.iter().find_map(|fact| {
        let RawBody::Item { op: crate::records::ItemOp::Create, item: created, project: Some(scope), .. } = &fact.body else {
            return None;
        };
        if fold(created) != title || !quote_in(&ck.prepared.note.text, &fact.quote) {
            return None;
        }
        Some(resolve(reg, EntityKind::Project, scope, None, ck, p))
    })
}

fn clause_quote_matches(part: &str, quote: &str) -> bool {
    if quote_in(part, quote) {
        return true;
    }
    let stripped = fold(quote);
    let stripped = stripped.trim_end_matches(|c: char| matches!(c, '.' | ';' | '!' | '?' | ','));
    !stripped.is_empty() && fold(part).contains(stripped)
}

fn abbreviation_period(before: &str) -> bool {
    let word = before.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    matches!(word, "dr" | "mr" | "mrs" | "ms" | "prof" | "st" | "jr" | "sr" | "vs" | "etc" | "mt" | "ft")
        || word.chars().count() == 1
}

fn split_clauses(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (i, (idx, ch)) in chars.iter().enumerate() {
        let boundary = match ch {
            ';' | '!' | '?' | '\n' => true,
            '.' => {
                if abbreviation_period(&line[start..*idx]) {
                    false
                } else {
                    chars.get(i + 1).map(|(_, next)| next.is_whitespace()).unwrap_or(true)
                }
            }
            _ => false,
        };
        if boundary {
            let part = line[start..*idx].trim();
            if !part.is_empty() {
                parts.push(part.to_string());
            }
            start = idx + ch.len_utf8();
        }
    }
    let tail = line[start..].trim();
    if !tail.is_empty() {
        parts.push(tail.to_string());
    }
    parts
}

fn folded_clauses(text: &str) -> Vec<String> {
    text.lines()
        .flat_map(|line| split_clauses(&fold(line)))
        .filter(|part| !part.is_empty())
        .collect()
}

fn clause_text_for_quote(line: &str, quote: &str, focus: Option<&str>) -> String {
    let parts = folded_clauses(line);
    let matches: Vec<_> = parts.iter().filter(|part| clause_quote_matches(part, quote)).cloned().collect();
    if matches.len() == 1 {
        return matches.into_iter().next().expect("one clause");
    }
    if let Some(focus) = focus.filter(|focus| !focus.is_empty()) {
        let focused: Vec<_> = parts.iter()
            .filter(|part| appears(part, focus) || fold(part).contains(focus))
            .cloned()
            .collect();
        if focused.len() == 1 {
            return focused.into_iter().next().expect("one focused clause");
        }
        let focused_matches: Vec<_> = matches.iter()
            .filter(|part| appears(part, focus) || fold(part).contains(focus))
            .cloned()
            .collect();
        if focused_matches.len() == 1 {
            return focused_matches.into_iter().next().expect("one focused match");
        }
    }
    if parts.len() > 1 {
        return String::new();
    }
    parts.into_iter().next().unwrap_or_else(|| fold(line))
}

fn located_line(ck: &Checks, quote: &str) -> String {
    locate(ck.prepared, quote)
        .map(|i| ck.prepared.lines[i].text.clone())
        .unwrap_or_else(|| ck.prepared.note.text.clone())
}

fn clause_projects_for(reg: &Registry, ck: &Checks, quote: &str) -> Vec<EntityId> {
    let quote_clauses = folded_clauses(quote);
    if quote_clauses.len() == 1 {
        let from_quote = crate::extract::named_projects(reg, quote);
        if !from_quote.is_empty() {
            return from_quote;
        }
    }
    let line = located_line(ck, quote);
    let clause = clause_text_for_quote(&line, quote, ck.focus);
    let from_clause = crate::extract::named_projects(reg, &clause);
    if !from_clause.is_empty() {
        return from_clause;
    }
    if folded_clauses(&line).len() == 1 {
        let from_line = crate::extract::named_projects(reg, &fold(&line));
        if from_line.len() == 1 {
            return from_line;
        }
    }
    Vec::new()
}

fn clause_projects(reg: &Registry, ck: &Checks) -> Vec<EntityId> {
    clause_projects_for(reg, ck, ck.quote)
}

fn local_project_evidence(ck: &Checks) -> String {
    let line = located_line(ck, ck.quote);
    let clause = clause_text_for_quote(&line, ck.quote, ck.focus);
    if !clause.is_empty() {
        return clause;
    }
    if folded_clauses(ck.quote).len() == 1 {
        ck.quote.to_string()
    } else {
        String::new()
    }
}

fn speaker_scopes(
    reg: &Registry,
    body: &FactBody,
    raw: &RawFact,
    state: &State,
    ck: &Checks,
    evidence: &str,
) -> Vec<EntityId> {
    let clause = clause_projects_for(reg, ck, ck.quote);
    let clause = if clause.is_empty() {
        clause_projects_for(reg, ck, evidence)
    } else {
        clause
    };
    if !clause.is_empty() {
        return clause;
    }
    let mut scopes = Vec::new();
    if let Some(project) = fact_project(reg, body, state) {
        push_scope(reg, &mut scopes, project);
    }
    if let FactBody::Item { item, .. } = body {
        if let Some(project) = crate::state::item_project(state, &reg.canon(item), reg) {
            push_scope(reg, &mut scopes, project);
        }
    }
    if let RawBody::Item { item, .. } = &raw.body {
        let lookup = clause_projects(reg, ck);
        if let Some(project) = existing_item_in_scope(reg, item, lookup.first(), ck)
            .and_then(|id| crate::state::item_project(ck.state, &id, reg))
            .or_else(|| lookup.is_empty().then(|| existing_item_project(reg, item, ck)).flatten())
        {
            push_scope(reg, &mut scopes, project);
        }
    }
    if let Some(project) = same_note_item_project(reg, raw, ck, &mut Pending::default()) {
        push_scope(reg, &mut scopes, project);
    }
    for project in crate::extract::named_projects(reg, evidence) {
        push_scope(reg, &mut scopes, project);
    }
    scopes
}

fn push_scope(reg: &Registry, scopes: &mut Vec<EntityId>, project: EntityId) {
    let project = reg.canon(&project);
    if !scopes.contains(&project) {
        scopes.push(project);
    }
}

fn item_person_scopes(
    reg: &Registry,
    raw: &RawFact,
    item: &str,
    stored_project: Option<&EntityId>,
    ck: &Checks,
) -> Vec<EntityId> {
    let mut scopes = Vec::new();
    let clause = clause_projects(reg, ck);
    for project in &clause {
        push_scope(reg, &mut scopes, project.clone());
    }
    if clause.is_empty() {
        if let Some(project) = stored_project {
            push_scope(reg, &mut scopes, project.clone());
        }
    }
    if let Some(project) = existing_item_in_scope(reg, item, clause.first().or(stored_project), ck)
        .and_then(|id| crate::state::item_project(ck.state, &id, reg))
        .or_else(|| clause.is_empty().then(|| existing_item_project(reg, item, ck)).flatten())
    {
        if clause.is_empty() || clause.iter().any(|scope| scope == &project) {
            push_scope(reg, &mut scopes, project);
        }
    }
    if let Some(project) = same_note_item_project(reg, raw, ck, &mut Pending::default()) {
        if clause.is_empty() || clause.iter().any(|scope| scope == &project) {
            push_scope(reg, &mut scopes, project);
        }
    }
    scopes
}

fn resolve_person(
    reg: &Registry,
    name: &str,
    scopes: &[EntityId],
    ck: &Checks,
    p: &mut Pending,
) -> EntityId {
    let project = scopes.first();
    let resolved = resolve(reg, EntityKind::Person, name, project, ck, p);
    if evidence_excluded_in_scopes(reg, ck.quote, name, &resolved, scopes) {
        p.doubt(Doubt::AmbiguousEntity);
        let id = excluded_fallback_id(
            reg, EntityKind::Person, name, &resolved, &ck.prepared.note.id, project,
        );
        if reg.get(&id).is_none() {
            p.creates.push((id.clone(), EntityKind::Person, name.trim().to_string(), Status::Unconfirmed));
        }
        id
    } else {
        resolved
    }
}

fn resolve(
    reg: &Registry, kind: EntityKind, name: &str, project: Option<&EntityId>,
    ck: &Checks, p: &mut Pending,
) -> EntityId {
    let keys = &ck.prepared.ticket_keys;
    if kind == EntityKind::Person && matches!(fold(name).as_str(), "i" | "me" | "myself" | "tôi" | "mình" | "tớ") {
        return EntityId::new("person/me");
    }
    if kind == EntityKind::Item {
        let found = ticket_keys(name);
        if let Some(&key) = found.first() {
            let id = entity_id(EntityKind::Item, key);
            if found.len() > 1 {
                p.doubt(Doubt::AmbiguousEntity);
            }
            let in_note = keys.iter().any(|k| k == key);
            match (reg.get(&id).is_some(), in_note) {
                (true, true) => {}
                (true, false) => p.doubt(Doubt::AmbiguousEntity),
                (false, true) => p.creates.push((id.clone(), kind, key.to_string(), Status::Confirmed)),
                (false, false) => {
                    p.doubt(Doubt::NewEntity);
                    p.creates.push((id.clone(), kind, key.to_string(), Status::Unconfirmed));
                }
            }
            return id;
        }
    }
    let scoped = reg.uses_scoped_identity();
    let resolution = if kind == EntityKind::Item {
        if let Some(id) = known_item_in_inferred_scope(reg, name, project, ck) {
            Resolution::Known(id)
        } else if scoped {
            reg.resolve_scoped(kind, name, project, &ck.state.items)
        } else {
            reg.resolve(kind, name)
        }
    } else if scoped {
        reg.resolve_scoped(kind, name, project, &ck.state.items)
    } else {
        reg.resolve(kind, name)
    };
    let local_id = || Registry::captured_entity_id(kind, name, &ck.prepared.note.id, project);
    match resolution {
        Resolution::Known(id) if excluded_alias_match(reg, &id, name, project)
            || (kind == EntityKind::Project && !project_supported_by_allowed_evidence(reg, &local_project_evidence(ck), name, &id)) =>
        {
            let id = excluded_fallback_id(reg, kind, name, &id, &ck.prepared.note.id, project);
            p.doubt(Doubt::AmbiguousEntity);
            if reg.get(&id).is_none() {
                p.creates.push((id.clone(), kind, name.trim().to_string(), Status::Unconfirmed));
            }
            id
        }
        Resolution::Known(id) => {
            // Person evidence comes from the fact quote. Project and item names
            // can still be supported by the rest of the note.
            let evidence = if kind == EntityKind::Person { ck.quote } else { ck.note };
            if !supported(reg, evidence, name, &id, project)
                && !reg.scoped_aliases(project, &id).any(|a| appears(evidence, &fold(a)))
            {
                p.doubt(Doubt::AmbiguousEntity);
            }
            id
        }
        Resolution::New(id) => {
            let mut id = if scoped { local_id() } else { id };
            // A merged-away ID still resolves through the redirect. After the
            // surviving alias is excluded, do not bind the kept identity.
            if !scoped && reg.canon(&id) != id {
                p.doubt(Doubt::AmbiguousEntity);
                id = Registry::captured_entity_id(kind, name, &ck.prepared.note.id, project);
            }
            // Ruling 24: a name the owner @mentioned themselves is a person they meant.
            if kind == EntityKind::Person && ck.owner_mentions.contains(&fold(name)) {
                p.creates.push((id.clone(), kind, name.trim().to_string(), Status::Confirmed));
            } else {
                if reg.canon(&id) == id {
                    p.doubt(Doubt::NewEntity);
                }
                if reg.get(&id).is_none() {
                    p.creates.push((id.clone(), kind, name.trim().to_string(), Status::Unconfirmed));
                }
            }
            id
        }
        Resolution::Ambiguous { best, .. } => {
            p.doubt(Doubt::AmbiguousEntity);
            if !scoped {
                return best;
            }
            let id = local_id();
            if reg.get(&id).is_none() {
                p.creates.push((id.clone(), kind, name.trim().to_string(), Status::Unconfirmed));
            }
            id
        }
    }
}

/// Resolve lexical references to a new item declared in this note, including
/// when the model returns its follow-up facts before the create fact.
fn resolve_item(
    reg: &Registry,
    op: ItemOp,
    name: &str,
    project: Option<&EntityId>,
    ck: &Checks,
    p: &mut Pending,
) -> EntityId {
    let kind = EntityKind::Item;
    if !reg.uses_scoped_identity()
        || ck.note_facts.is_empty()
        || reg.get(&EntityId::new(name)).is_some()
        || !ticket_keys(name).is_empty()
    {
        return resolve(reg, kind, name, project, ck, p);
    }
    let scope = if op == ItemOp::Create {
        project.cloned()
    } else {
        let title = fold(name);
        let scopes: BTreeSet<_> = ck.note_facts.iter().filter_map(|raw| {
            let RawBody::Item { op: ItemOp::Create, item, project: scope, .. } = &raw.body else {
                return None;
            };
            if fold(item) != title || !quote_in(&ck.prepared.note.text, &raw.quote) {
                return None;
            }
            let scope = scope.as_ref().and_then(|name| {
                let evidence = fold(&raw.quote);
                if !project_named_in_evidence(reg, &evidence, name) {
                    return None;
                }
                match if reg.uses_scoped_identity() {
                    reg.resolve_scoped(EntityKind::Project, name, None, &ck.state.items)
                } else {
                    reg.resolve(EntityKind::Project, name)
                } {
                    Resolution::Known(id) => Some(id),
                    _ => None,
                }
            });
            (project.is_none() || scope.as_ref() == project).then_some(scope)
        }).collect();
        if scopes.len() != 1 {
            return resolve(reg, kind, name, project, ck, p);
        }
        scopes.into_iter().next().expect("one new item scope")
    };
    let id = Registry::captured_entity_id(kind, name, &ck.prepared.note.id, scope.as_ref());
    p.doubt(Doubt::NewEntity);
    if reg.get(&id).is_none() {
        p.creates.push((id.clone(), kind, name.trim().to_string(), Status::Unconfirmed));
    }
    id
}

fn convert(reg: &Registry, raw: &RawFact, ck: &Checks, p: &mut Pending) -> FactBody {
    match &raw.body {
        RawBody::Item { op, item, to, to_status, due, project, text } => {
            let stored_project = stored_project_from_clause(reg, project.as_ref(), ck, p);
            let clause = clause_projects(reg, ck);
            let mut scopes = item_person_scopes(reg, raw, item, stored_project.as_ref(), ck);
            let scope = scopes.first().cloned()
                .or_else(|| stored_project.clone().filter(|_| clause.is_empty()))
                .or_else(|| clause.is_empty().then(|| existing_item_project(reg, item, ck)).flatten());
            let item = resolve_item(reg, *op, item, scope.as_ref(), ck, p);
            if let Some(project) = crate::state::item_project(ck.state, &reg.canon(&item), reg) {
                if clause.is_empty() || clause.iter().any(|scope| scope == &project) {
                    push_scope(reg, &mut scopes, project);
                }
            }
            let to = to.as_ref().map(|n| resolve_person(reg, n, &scopes, ck, p));
            FactBody::Item { op: *op, item, to, to_status: *to_status, due: due.clone(), project: stored_project, text: text.clone() }
        }
        RawBody::Decision { op, project, text, target } => {
            let project = stored_project_from_clause(reg, project.as_ref(), ck, p);
            let target = match target {
                Some(t) if (ck.known_fact)(t) => Some(t.clone()),
                Some(_) => {
                    p.doubt(Doubt::ModelUnsure);
                    None
                }
                None => None,
            };
            FactBody::Decision { op: *op, project, text: text.clone(), target }
        }
        RawBody::Shipped { what, project, impact } => FactBody::Shipped {
            to_status: None,
            what: what.clone(),
            project: stored_project_from_clause(reg, project.as_ref(), ck, p),
            impact: impact.clone(),
        },
        RawBody::Metric { name, value, unit } => {
            FactBody::Metric { name: name.clone(), value: *value, unit: unit.clone() }
        }
        RawBody::Meeting { meeting_kind, attendees } => {
            let scopes = clause_projects(reg, ck);
            FactBody::Meeting {
                meeting_kind: meeting_kind.clone(),
                attendees: attendees.iter().map(|n| resolve_person(reg, n, &scopes, ck, p)).collect(),
            }
        }
        RawBody::Idea { op, text, to_status } => {
            FactBody::Idea { op: *op, text: text.clone(), to_status: *to_status }
        }
        RawBody::Note { tags } => FactBody::Note { tags: tags.clone() },
    }
}

/// True when some numeric token in `text` equals `value` (`.`/`,` as decimal
/// or as thousands separators).
fn number_in(text: &str, value: f64) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\d+(?:[.,]\d+)*").unwrap());
    re.find_iter(text).any(|m| {
        let t = m.as_str();
        let decimal = t.replace(',', ".").parse::<f64>().ok();
        let grouped = t.replace(['.', ','], "").parse::<f64>().ok();
        [decimal, grouped].into_iter().flatten().any(|v| (v - value).abs() < 1e-9)
    })
}

/// A due date is supported by a relative phrase code resolves to the same
/// date, or by an explicit date written in the note.
fn due_supported(due: &When, raw: &RawFact, note_text: &str, captured: chrono::NaiveDateTime) -> bool {
    let phrase = raw.when_text.as_deref().unwrap_or(&raw.quote);
    if resolve_relative(phrase, captured).as_ref() == Some(due) {
        return true;
    }
    match due {
        When::Day(d) => explicit_dates(note_text, captured.year()).contains(d),
        _ => false,
    }
}

/// A deadline explicitly quoted for this item is distinct from the date of its update.
fn is_item_deadline(raw: &RawFact, facts: &[RawFact], prep: &Prepared, date: &chrono::NaiveDate) -> bool {
    let RawBody::Item { item, op: ItemOp::Status | ItemOp::Due, .. } = &raw.body else {
        return false;
    };
    facts.iter().any(|other| {
        matches!(&other.body, RawBody::Item { item: name, op: ItemOp::Due, due: Some(When::Day(d)), .. }
            if name == item && d == date)
            && quote_in(&prep.note.text, &other.quote)
            && explicit_dates(&other.quote, prep.note.captured_at.year()).contains(date)
    })
}

/// Index of the chat line the quote starts in: whole quote inside a line, else
/// a leading timestamp that names a line, else the quote's first line inside a line.
fn locate(prep: &Prepared, quote: &str) -> Option<usize> {
    if let Some(i) = prep.lines.iter().position(|l| quote_in(&l.text, quote)) {
        return Some(i);
    }
    let first = quote.lines().map(str::trim).find(|l| !l.is_empty())?;
    if let Some((at, n)) = chat_timestamp_prefix(first, true).or_else(|| chat_timestamp_prefix(first, false)) {
        let rest = fold(&crate::text::nfc(first)[n..]);
        if let Some(i) = prep.lines.iter().position(|l| {
            l.at == Some(at) && l.speaker.as_ref().map_or(true, |s| rest.starts_with(&fold(s)))
        }) {
            return Some(i);
        }
    }
    prep.lines.iter().position(|l| quote_in(&l.text, first))
}

/// `reg` starts as the stored registry and grows with every entity this call creates.
struct Run<'a> {
    reg: Registry,
    now: DateTime<FixedOffset>,
    batch: &'a BatchId,
    out: Validated,
    created: HashSet<EntityId>,
}

impl Run<'_> {
    fn commit(&mut self, p: Pending) {
        for (id, kind, name, status) in p.creates {
            if self.created.insert(id.clone()) {
                self.reg.add_created(&id, kind, &name, status == Status::Confirmed, self.now);
                self.out.entities.push(EntityRecord {
                    batch: self.batch.clone(),
                    op: EntityOp::Create { id, kind, name },
                    status,
                    at: self.now,
                });
            }
        }
    }

    fn reject(&mut self, note: &NoteId, why: &str) {
        self.out.rejected.push((note.clone(), why.to_string()));
    }
}

#[allow(clippy::too_many_arguments)]
fn build_fact(
    run: &Run,
    raw: &RawFact,
    note_facts: &[RawFact],
    prep: &Prepared,
    state: &State,
    by: &str,
    same_batch: &[Fact],
    known_fact: &dyn Fn(&FactId) -> bool,
    p: &mut Pending,
    event: Option<&Event>,
) -> (Fact, Vec<String>) {
    let note_folded = fold(&prep.note.text);
    let owner_mentions: Vec<String> = prep.owner_mentions.iter().map(|m| fold(m)).collect();
    let quote_folded = fold(&raw.quote);
    let item_focus = match &raw.body {
        RawBody::Item { item, .. } => Some(fold(item)),
        _ => None,
    };
    let ck = Checks {
        prepared: prep,
        note_facts,
        state,
        note: &note_folded,
        quote: &quote_folded,
        owner_mentions: &owner_mentions,
        known_fact,
        focus: item_focus.as_deref(),
    };
    let mut body = convert(&run.reg, raw, &ck, p);
    if let Some(event) = event {
        event.apply_to(&mut body);
        if event.date_doubt {
            p.doubt(Doubt::RelativeDate);
        }
        if event.evidence_doubt {
            p.doubt(Doubt::ModelUnsure);
        }
    }
    let line = locate(prep, &raw.quote).map(|i| &prep.lines[i]);

    // Speaker: the chat line decides; the model's name only fills the gap.
    let chat_speaker = line.and_then(|l| l.speaker.clone());
    if chat_speaker.is_none() {
        if let Some(n) = &raw.speaker {
            if !fold(&prep.note.text).contains(&fold(n)) {
                p.doubt(Doubt::AmbiguousEntity);
            }
        }
    }
    let speaker_name = chat_speaker.clone().or_else(|| raw.speaker.clone());
    let chat_evidence = chat_speaker.as_ref().zip(line).map(|(who, line)| fold(&format!("{who}: {}", line.text)));
    let speaker_scopes = speaker_scopes(&run.reg, &body, raw, state, &ck, ck.quote);
    let speaker_project = speaker_scopes.first().cloned();
    let speaker_ck = Checks {
        prepared: ck.prepared,
        note_facts: ck.note_facts,
        state: ck.state,
        note: ck.note,
        quote: chat_evidence.as_deref().unwrap_or(ck.quote),
        owner_mentions: ck.owner_mentions,
        known_fact: ck.known_fact,
        focus: ck.focus,
    };
    let speaker = speaker_name.as_ref().map(|n| {
        let resolved = resolve(&run.reg, EntityKind::Person, n, speaker_project.as_ref(), &speaker_ck, p);
        if evidence_excluded_in_scopes(&run.reg, speaker_ck.quote, n, &resolved, &speaker_scopes) {
            p.doubt(Doubt::AmbiguousEntity);
            let id = excluded_fallback_id(
                &run.reg, EntityKind::Person, n, &resolved, &ck.prepared.note.id, speaker_project.as_ref(),
            );
            if run.reg.get(&id).is_none() {
                p.creates.push((id.clone(), EntityKind::Person, n.trim().to_string(), Status::Unconfirmed));
            }
            id
        } else {
            resolved
        }
    });

    // Dates: chat timestamp, then code-resolved relative date, then the model.
    let captured = prep.note.captured_at.naive_local();
    let when = if let Some(event) = event {
        if event.role == EventRole::Due {
            // The due date lives in the body. The update was observed at capture.
            Some(When::Day(line.and_then(|l| l.at).map_or(captured.date(), |at| at.date())))
        } else {
            event.when.clone()
        }
    } else if let Some(at) = line.and_then(|l| l.at) {
        Some(When::Day(at.date()))
    } else {
        let text = raw.when_text.as_deref().unwrap_or(&raw.quote);
        match resolve_relative(text, captured) {
            Some(w) => {
                // A date found only by scanning the quote, with nothing from the model to agree with.
                let scanned_only = raw.when.is_none() && raw.when_text.is_none();
                if scanned_only || raw.when.as_ref().map_or(false, |m| *m != w) {
                    p.doubt(Doubt::RelativeDate);
                }
                Some(w)
            }
            None if raw.when_text.is_some() => {
                p.doubt(Doubt::RelativeDate);
                raw.when.clone()
            }
            // No relative phrase: keep the model's absolute date; it is trusted
            // only when the note writes that same date.
            None => {
                if let Some(m) = &raw.when {
                    // The capture date is the default every note gets; only other dates need the note to say them.
                    let named = explicit_dates(&prep.note.text, captured.year());
                    let written = matches!(m, When::Day(d) if named.contains(d)
                        || (*d == captured.date() && named.iter().all(|date| {
                            *date > captured.date() && is_item_deadline(raw, note_facts, prep, date)
                        })));
                    if !written {
                        p.doubt(Doubt::RelativeDate);
                    }
                }
                raw.when.clone()
            }
        }
    };
    if raw.unsure {
        p.doubt(Doubt::ModelUnsure);
    }
    match &raw.body {
        RawBody::Metric { value, .. } if !number_in(&raw.quote, *value) => p.doubt(Doubt::ModelUnsure),
        RawBody::Item { due: Some(due), .. } if event.is_none() && !due_supported(due, raw, &prep.note.text, captured) => {
            p.doubt(Doubt::RelativeDate)
        }
        _ => {}
    }

    let mut fact = Fact {
        id: new_fact_id(),
        note: prep.note.id.clone(),
        batch: run.batch.clone(),
        body,
        when,
        when_text: event.map_or_else(|| raw.when_text.clone(), |event| event.date_text.clone()),
        quote: raw.quote.clone(),
        speaker,
        status: Status::Confirmed,
        doubts: vec![],
        by: by.to_string(),
        at: run.now,
    };
    let reasons = if event.is_some_and(|event| event.role == EventRole::Planned) {
        Vec::new()
    } else {
        conflicts::check(&fact, &prep.note, state, same_batch)
    };
    if !reasons.is_empty() {
        p.doubt(Doubt::Conflict);
    }
    fact.doubts = p.doubts.clone();
    if !fact.doubts.is_empty() {
        fact.status = Status::Unconfirmed;
    }
    (fact, reasons)
}

pub fn validate(
    out: ExtractOutput,
    ctx: &BatchContext,
    reg: &Registry,
    state: &State,
    by: &str,
    batch: &BatchId,
    now: DateTime<FixedOffset>,
) -> Validated {
    validate_for_device(out, ctx, reg, state, by, batch, now, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_for_device(
    out: ExtractOutput,
    ctx: &BatchContext,
    reg: &Registry,
    state: &State,
    by: &str,
    batch: &BatchId,
    now: DateTime<FixedOffset>,
    device: Option<&str>,
) -> Validated {
    let interpret = |raw: &RawFact, prep: &Prepared| {
        ctx.temporal.then(|| Event::interpret(
            raw, prep.note.captured_at.naive_local(),
            locate(prep, &raw.quote).and_then(|i| prep.lines[i].at).map(|at| at.date()),
        ))
    };
    let mut run = Run { reg: reg.clone(), now, batch, out: Validated::default(), created: HashSet::new() };
    let mut accepted: Vec<Fact> = Vec::new();
    let known_target = |id: &FactId| {
        state.facts.contains_key(id) || ctx.recent.iter().any(|(_, fs)| fs.iter().any(|f| f.id == *id))
    };

    for ne in out.notes {
        let Some(prep) = ctx.notes.iter().find(|p| p.note.id == ne.note) else {
            run.reject(&ne.note, "note not in batch");
            continue;
        };
        if ne.no_facts && ne.facts.is_empty() && ne.corrections.is_empty() {
            run.out.no_facts.push(ne.note.clone());
        }
        for raw in &ne.facts {
            if !quote_in(&prep.note.text, &raw.quote)
                || (ctx.temporal && !prep.note.text.contains(&raw.quote))
            {
                run.reject(&ne.note, "quote not in note");
                continue;
            }
            if ctx.temporal && !crate::temporal::is_event_clause(&raw.quote) {
                run.reject(&ne.note, "quote spans more than one event clause");
                continue;
            }
            if !ctx.temporal && matches!(raw.body, RawBody::Item { op: ItemOp::Plan, .. }) {
                run.reject(&ne.note, "planned facts require knowledge format 2");
                continue;
            }
            let mut p = Pending::default();
            let mut event = interpret(raw, prep);
            if let Some(event) = &mut event {
                event.suppress_borrowed_date(raw, &ne.facts, prep.note.captured_at.naive_local());
            }
            let (fact, reasons) = build_fact(
                &run, raw, &ne.facts, prep, state, by, &accepted, &known_target, &mut p, event.as_ref(),
            );
            if let Some((event, device)) = event.as_ref().zip(device) {
                run.out.assertions.push(event.assertion(&fact, device));
            }
            run.commit(p);
            run.out.conflicts.extend(reasons.into_iter().map(|r| (fact.id.clone(), r)));
            accepted.push(fact.clone());
            run.out.records.push(Record::Fact(fact));
        }
        for c in &ne.corrections {
            if !quote_in(&prep.note.text, &c.quote) {
                run.reject(&ne.note, "quote not in note");
                continue;
            }
            if !known_target(&c.fact) {
                run.reject(&ne.note, "correction target not found");
                continue;
            }
            let mut p = Pending::default();
            let op = match (c.op.as_str(), &c.with) {
                ("retract", _) => CorrectionOp::Retract { fact: c.fact.clone() },
                ("replace", Some(w)) => {
                    let note_folded = fold(&prep.note.text);
                    let quote_folded = fold(&c.quote);
                    let item_focus = match &w.body {
                        RawBody::Item { item, .. } => Some(fold(item)),
                        _ => None,
                    };
                    let checks = Checks {
                        prepared: prep,
                        note_facts: &[],
                        state,
                        note: &note_folded,
                        quote: &quote_folded,
                        owner_mentions: &prep.owner_mentions.iter().map(|m| fold(m)).collect::<Vec<_>>(),
                        known_fact: &known_target,
                        focus: item_focus.as_deref(),
                    };
                    let mut body = convert(&run.reg, w, &checks, &mut p);
                    let mut when = w.when.clone();
                    if ctx.temporal {
                        if !c.quote.contains(&w.quote) || w.quote.trim().is_empty()
                            || !crate::temporal::is_event_clause(&w.quote)
                        {
                            run.reject(&ne.note, "replacement clause is outside its source quote");
                            continue;
                        }
                        if let Some(event) = interpret(w, prep) {
                            if event.role == EventRole::Planned {
                                run.reject(&ne.note, "a plan cannot replace an observation");
                                continue;
                            }
                            event.apply_to(&mut body);
                            when = match (event.role, event.basis) {
                                (EventRole::Observed, crate::assertions::EventBasis::Explicit | crate::assertions::EventBasis::Relative)
                                    if !event.date_doubt => event.when,
                                _ => None,
                            };
                        }
                    } else if matches!(w.body, RawBody::Item { op: ItemOp::Plan, .. }) {
                        run.reject(&ne.note, "planned facts require knowledge format 2");
                        continue;
                    }
                    CorrectionOp::Replace { fact: c.fact.clone(), with: body, when }
                }
                ("replace", None) => {
                    run.reject(&ne.note, "replace without a replacement fact");
                    continue;
                }
                _ => {
                    run.reject(&ne.note, "unknown correction op");
                    continue;
                }
            };
            run.commit(p);
            run.out.records.push(Record::Correction(Correction {
                id: new_fact_id(),
                batch: batch.clone(),
                op,
                source: CorrectionSource::Model { note: ne.note.clone(), quote: c.quote.clone() },
                status: Status::Unconfirmed,
                resolves: None,
                at: now,
            }));
        }
    }
    run.out
}
