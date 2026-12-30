//! Extraction request: gather the context a batch needs, build the model
//! request, and define the shape the model must answer in.

use crate::assertions::{EventBasis, EventRole};
use crate::config::Config;
use crate::entities::{entity_id, EntityKind, Registry, Resolution};
use crate::ids::{EntityId, FactId, NoteId};
use crate::inbox::Note;
use crate::llm::JsonRequest;
use crate::prep::{prepare, Prepared};
use crate::records::{DecisionOp, Fact, IdeaOp, IdeaStatus, ItemOp, ItemStatus, Outcome, When};
use crate::state::{ItemState, State};
use crate::store::Knowledge;
use crate::evidence;
use crate::text::fold;
use chrono::{FixedOffset, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const RECENT_NOTES: usize = 20;
const EXTRA_ITEMS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntitySummary {
    pub id: EntityId,
    pub kind: EntityKind,
    pub name: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BatchContext {
    pub notes: Vec<Prepared>,
    pub temporal: bool,
    pub entities: Vec<EntitySummary>,
    pub open_items: Vec<(EntityId, ItemState)>,
    pub recent: Vec<(Note, Vec<Fact>)>,
    pub today: NaiveDate,
    pub tz: FixedOffset,
}

/// Model-facing mirror of `FactBody`: entities are names, not ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RawBody {
    Item {
        op: ItemOp,
        item: String,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        to_status: Option<ItemStatus>,
        #[serde(default)]
        due: Option<When>,
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        text: Option<String>,
    },
    Decision {
        op: DecisionOp,
        #[serde(default)]
        project: Option<String>,
        text: String,
        #[serde(default)]
        target: Option<FactId>,
    },
    Shipped {
        what: String,
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        impact: Option<String>,
    },
    Metric {
        name: String,
        value: f64,
        #[serde(default)]
        unit: Option<String>,
    },
    Meeting {
        #[serde(default)]
        meeting_kind: Option<String>,
        #[serde(default)]
        attendees: Vec<String>,
    },
    Idea {
        op: IdeaOp,
        text: String,
        #[serde(default)]
        to_status: Option<IdeaStatus>,
    },
    Note {
        #[serde(default)]
        tags: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawFact {
    #[serde(flatten)]
    pub body: RawBody,
    #[serde(default)]
    pub when: Option<When>,
    #[serde(default)]
    pub when_text: Option<String>,
    pub quote: String,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub unsure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<RawEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawEvent {
    pub role: EventRole,
    pub basis: EventBasis,
    pub when: Option<When>,
    pub date_text: Option<String>,
    pub condition: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawCorrection {
    /// `retract` or `replace`.
    pub op: String,
    pub fact: FactId,
    #[serde(default)]
    pub with: Option<RawFact>,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteExtract {
    pub note: NoteId,
    #[serde(default)]
    pub no_facts: bool,
    #[serde(default)]
    pub facts: Vec<RawFact>,
    #[serde(default)]
    pub corrections: Vec<RawCorrection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractOutput {
    pub notes: Vec<NoteExtract>,
}

/// True when `needle` occurs in `hay` (both folded) as whole words.
pub(crate) fn appears(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let (s, e) = (from + i, from + i + needle.len());
        let before = hay[..s].chars().next_back().map_or(true, |c| !c.is_alphanumeric());
        let after = hay[e..].chars().next().map_or(true, |c| !c.is_alphanumeric());
        if before && after {
            return true;
        }
        from = s + hay[s..].chars().next().map_or(1, |c| c.len_utf8());
    }
    false
}

fn scoped_alias_hit(reg: &Registry, entity: &crate::entities::Entity, text: &str, projects: &[EntityId]) -> bool {
    let mut aliases: Vec<&str> = reg.scoped_aliases(None, &entity.id).collect();
    for project in projects {
        aliases.extend(reg.scoped_aliases(Some(project), &entity.id));
    }
    aliases.into_iter().any(|alias| appears(text, &fold(alias)) && alias_usable(reg, entity, alias, projects))
}

fn alias_usable(reg: &Registry, entity: &crate::entities::Entity, alias: &str, projects: &[EntityId]) -> bool {
    if entity.kind == EntityKind::Project
        && reg.alias_excluded_in_scope(&entity.id, alias, Some(&entity.id))
    {
        return false;
    }
    projects.is_empty()
        || projects.iter().all(|project| !reg.alias_excluded_in_scope(&entity.id, alias, Some(project)))
}

fn mention_allowed(reg: &Registry, id: &EntityId, name: &str, projects: &[EntityId]) -> bool {
    let Some(e) = reg.get(id) else { return false };
    if fold(&e.name) == fold(name) {
        return true;
    }
    if projects.is_empty() {
        return e.aliases.iter().any(|alias| fold(alias) == fold(name))
            || reg.scoped_aliases(None, id).any(|alias| fold(alias) == fold(name));
    }
    if projects.iter().any(|project| reg.alias_excluded_in_scope(id, name, Some(project))) {
        return false;
    }
    projects.iter().any(|project| {
        usable_aliases(reg, e, std::slice::from_ref(project)).iter().any(|alias| fold(alias) == fold(name))
            || reg.scoped_aliases(Some(project), id).any(|alias| fold(alias) == fold(name))
    })
}

fn resolve_mention(
    reg: &Registry,
    name: &str,
    projects: &[EntityId],
    items: &BTreeMap<EntityId, ItemState>,
) -> Resolution {
    let resolution = if projects.len() == 1 && reg.uses_scoped_identity() {
        reg.resolve_scoped(EntityKind::Person, name, Some(&projects[0]), items)
    } else {
        reg.resolve(EntityKind::Person, name)
    };
    match resolution {
        Resolution::Known(id) if mention_allowed(reg, &id, name, projects) => Resolution::Known(id),
        Resolution::Known(_) => Resolution::New(entity_id(EntityKind::Person, name)),
        Resolution::Ambiguous { candidates, best } => {
            let kept: Vec<_> = candidates.into_iter()
                .filter(|id| mention_allowed(reg, id, name, projects))
                .collect();
            match kept.as_slice() {
                [] => Resolution::New(entity_id(EntityKind::Person, name)),
                [id] => Resolution::Known(id.clone()),
                _ => Resolution::Ambiguous {
                    best: if kept.contains(&best) { best } else { kept[0].clone() },
                    candidates: kept,
                },
            }
        }
        other => other,
    }
}

fn usable_aliases<'a>(
    reg: &'a Registry,
    entity: &'a crate::entities::Entity,
    projects: &[EntityId],
) -> Vec<&'a String> {
    entity.aliases.iter().filter(|alias| alias_usable(reg, entity, alias, projects)).collect()
}

fn summary(e: &crate::entities::Entity, reg: &Registry, projects: &[EntityId]) -> EntitySummary {
    EntitySummary {
        id: e.id.clone(),
        kind: e.kind,
        name: e.name.clone(),
        aliases: usable_aliases(reg, e, projects).into_iter().cloned().collect(),
    }
}

fn remember(
    matched: &mut BTreeMap<EntityId, EntitySummary>,
    e: &crate::entities::Entity,
    reg: &Registry,
    projects: &[EntityId],
) {
    let next = summary(e, reg, projects);
    matched
        .entry(e.id.clone())
        .and_modify(|entry| {
            for alias in &next.aliases {
                if !entry.aliases.iter().any(|existing| existing == alias) {
                    entry.aliases.push(alias.clone());
                }
            }
        })
        .or_insert(next);
}

/// One hop through confirmed, non-excluded links, starting only from `starts`.
/// The first pass starts from the current match set. The second pass starts
/// only from entities that topic expansion added, so a name-matched child can
/// pull its parent without that parent then pulling every sibling. Already
/// matched ids are skipped before the shared `EXTRA_ITEMS` budget is applied.
fn expand_confirmed_neighbors(
    k: &Knowledge,
    reg: &Registry,
    state: &State,
    matched: &mut BTreeMap<EntityId, EntitySummary>,
    batch_projects: &[EntityId],
    starts: &BTreeSet<EntityId>,
    remaining: &mut usize,
) {
    if *remaining == 0 {
        return;
    }
    let exclusions = crate::relationships::active_exclusions(
        &k.assertions,
        crate::relationships::projection_day(k),
    );
    let mut neighbors: Vec<EntityId> = Vec::new();
    for edge in state.graph.edges.values().filter(|e| e.confirmed) {
        if crate::relationships::is_excluded(
            &exclusions, reg, edge.project.as_ref(), edge.kind, &edge.from, edge.to.as_ref(),
        ) {
            continue;
        }
        let from_hit = starts.contains(&edge.from);
        let to_hit = edge.to.as_ref().is_some_and(|t| starts.contains(t));
        if from_hit {
            if let Some(to) = &edge.to {
                neighbors.push(to.clone());
            }
        }
        if to_hit {
            neighbors.push(edge.from.clone());
        }
    }
    neighbors.sort();
    neighbors.dedup();
    let extra: Vec<_> = neighbors.into_iter().filter(|id| !matched.contains_key(id)).take(*remaining).collect();
    for id in extra {
        if let Some(e) = reg.get(&id) {
            remember(matched, e, reg, batch_projects);
            *remaining -= 1;
        }
    }
}

/// Discovery only. Both the project and a separate topic must occur in one note.
/// Endpoint exclusions scope relationships (`project, kind, from, to`) and are
/// applied to relationship traversal, never to standalone entity retrieval.
fn expand_topic_candidates(
    notes: &[Prepared],
    reg: &Registry,
    state: &State,
    matched: &mut BTreeMap<EntityId, EntitySummary>,
) {
    let mut remaining = EXTRA_ITEMS;
    for p in notes {
        if remaining == 0 {
            break;
        }
        for clause in evidence::clauses_or_whole(&p.note.text) {
            if remaining == 0 {
                break;
            }
            let projects: BTreeMap<_, _> = matched.values()
                .filter(|e| e.kind == EntityKind::Project)
                .filter_map(|e| {
                    let names: Vec<_> = std::iter::once(&e.name).chain(&e.aliases)
                        .map(|name| fold(name)).collect();
                    names.iter().any(|name| appears(&clause, name)).then_some((e.id.clone(), names))
                })
                .collect();
            if projects.is_empty() {
                continue;
            }
            let candidates = crate::memory::ranked_by(reg, remaining, |e| {
                if e.kind != EntityKind::Item || matched.contains_key(&e.id) {
                    return None;
                }
                let project = state.items.get(&e.id)?.project.as_ref()?;
                let names = projects.get(project)?;
                let shared = |word: &str| {
                    word.chars().count() >= 3 && appears(&clause, word)
                        && !names.iter().any(|name| appears(name, word))
                };
                let title = fold(&e.name);
                let topics = title.split(|c: char| !c.is_alphanumeric())
                    .filter(|word| shared(word) || word.strip_suffix('s').is_some_and(shared))
                    .collect::<BTreeSet<_>>();
                (!topics.is_empty()).then_some(topics.len())
            });
            remaining -= candidates.len();
            for e in candidates {
                remember(matched, e, reg, &evidence::named_projects(reg, &clause));
            }
        }
    }
}

pub fn gather(
    k: &Knowledge,
    all_notes: &[Note],
    batch: &[Note],
    reg: &Registry,
    state: &State,
    cfg: &Config,
) -> BatchContext {
    let notes: Vec<Prepared> = batch.iter().map(|n| prepare(n, cfg.day_first)).collect();
    let batch_projects: Vec<EntityId> = notes.iter()
        .flat_map(|p| evidence::named_projects(reg, &fold(&p.note.text)))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut matched: BTreeMap<EntityId, EntitySummary> = BTreeMap::new();
    for p in &notes {
        for clause in evidence::clauses_or_whole(&p.note.text) {
            let projects = evidence::named_projects(reg, &clause);
            for e in reg.all() {
                let hit = appears(&clause, &fold(&e.name))
                    || usable_aliases(reg, e, &projects).iter().any(|alias| appears(&clause, &fold(alias)))
                    || scoped_alias_hit(reg, e, &clause, &projects);
                if hit {
                    remember(&mut matched, e, reg, &projects);
                }
            }
            if k.scoped_identity {
                for e in reg.all() {
                    let aliases: BTreeSet<_> = projects.iter().map(Some).chain(std::iter::once(None))
                        .flat_map(|project| reg.scoped_aliases(project, &e.id))
                        .filter(|alias| appears(&clause, &fold(alias)))
                        .filter(|alias| alias_usable(reg, e, alias, &projects))
                        .collect();
                    if !aliases.is_empty() {
                        remember(&mut matched, e, reg, &projects);
                        let entry = matched.get_mut(&e.id).expect("remembered");
                        for alias in aliases {
                            if !entry.aliases.iter().any(|existing| existing == alias) {
                                entry.aliases.push(alias.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut key_items: BTreeSet<EntityId> = BTreeSet::new();
    for p in &notes {
        for m in &p.mentions {
            for clause in evidence::clauses_containing(&p.note.text, m) {
                let projects = evidence::named_projects(reg, &clause);
                match resolve_mention(reg, m, &projects, &state.items) {
                    Resolution::Known(id) => {
                        if let Some(e) = reg.get(&id) {
                            remember(&mut matched, e, reg, &projects);
                        }
                    }
                    Resolution::Ambiguous { candidates, .. } => {
                        for id in candidates {
                            if let Some(e) = reg.get(&id) {
                                remember(&mut matched, e, reg, &projects);
                            }
                        }
                    }
                    Resolution::New(_) => {}
                }
            }
        }
        for key in &p.ticket_keys {
            let id = entity_id(EntityKind::Item, key);
            if let Some(e) = reg.get(&id) {
                for clause in evidence::clauses_containing(&p.note.text, key) {
                    remember(&mut matched, e, reg, &evidence::named_projects(reg, &clause));
                }
                key_items.insert(e.id.clone());
            }
        }
    }

    // Reuse confirmed links from prior work even beyond the recent-note window.
    // Full (project, kind, canonical from, to) exclusions are applied to edges
    // before expanding through links; they never suppress unrelated retrieval of
    // an entity for which only one link to one parent was excluded.
    if k.scoped_identity {
        let mut remaining = EXTRA_ITEMS;
        let starts: BTreeSet<_> = matched.keys().cloned().collect();
        expand_confirmed_neighbors(k, reg, state, &mut matched, &batch_projects, &starts, &mut remaining);
        if k.filed.len() > RECENT_NOTES {
            let before: BTreeSet<_> = matched.keys().cloned().collect();
            expand_topic_candidates(&notes, reg, state, &mut matched);
            let added: BTreeSet<_> = matched.keys().filter(|id| !before.contains(*id)).cloned().collect();
            expand_confirmed_neighbors(k, reg, state, &mut matched, &batch_projects, &added, &mut remaining);
        }
    } else if k.filed.len() > RECENT_NOTES {
        expand_topic_candidates(&notes, reg, state, &mut matched);
    }

    let people: BTreeSet<&EntityId> =
        matched.values().filter(|e| e.kind == EntityKind::Person).map(|e| &e.id).collect();
    let open_items: Vec<(EntityId, ItemState)> = state
        .items
        .iter()
        .filter(|(id, st)| {
            let named = key_items.contains(*id);
            let open = !matches!(st.status, ItemStatus::Done | ItemStatus::Dropped);
            let owned = st
                .owner
                .as_ref()
                .and_then(|o| reg.get(o))
                .map_or(false, |o| people.contains(&o.id));
            named || (open && owned)
        })
        .map(|(id, st)| (id.clone(), st.clone()))
        .collect();

    let mut filed: Vec<&crate::records::FiledLine> =
        k.filed.iter().filter(|l| !matches!(l.outcome, Outcome::Failed { .. })).collect();
    filed.sort_by_key(|l| l.at);
    let mut seen = BTreeSet::new();
    let mut recent: Vec<(Note, Vec<Fact>)> = Vec::new();
    for line in filed.iter().rev() {
        if recent.len() == RECENT_NOTES {
            break;
        }
        if !seen.insert(line.note.clone()) {
            continue;
        }
        let Some(note) = all_notes.iter().find(|n| n.id == line.note) else { continue };
        let facts: Vec<Fact> = state.facts.values().filter(|f| f.note == note.id).cloned().collect();
        recent.push((note.clone(), facts));
    }
    recent.reverse();

    // A mixed multi-note request must not export an alias that any named project
    // excludes, even if another note in the same batch still allows that alias.
    // A single mixed note keeps clause-local aliases so Meadow evidence can still
    // export a name that only Harbor excludes.
    if notes.len() > 1 {
        for entry in matched.values_mut() {
            if let Some(e) = reg.get(&entry.id) {
                entry.aliases.retain(|alias| alias_usable(reg, e, alias, &batch_projects));
            }
        }
    }

    let (today, tz) = match batch.iter().map(|n| n.captured_at).max() {
        Some(t) => (t.date_naive(), *t.offset()),
        None => (Utc::now().date_naive(), FixedOffset::east_opt(0).expect("utc")),
    };
    BatchContext { notes, temporal: k.scoped_identity, entities: matched.into_values().collect(), open_items, recent, today, tz }
}

/// Keep gather evidence and add fused search notes so they reach the extraction
/// request. Search hits are source evidence, not identity.
pub fn with_search_evidence(
    mut ctx: BatchContext,
    page: &crate::memory::SearchPage,
    all_notes: &[Note],
    facts: &BTreeMap<FactId, Fact>,
    batch: &[Note],
    project: Option<&str>,
    reg: &Registry,
    state: &State,
) -> BatchContext {
    let batch_ids: BTreeSet<_> = batch.iter().map(|note| note.id.clone()).collect();
    let mut seen: BTreeSet<_> = ctx.recent.iter().map(|(note, _)| note.id.clone()).collect();
    for row in &page.rows {
        let Some(note_id) = search_note_id(row, facts) else {
            continue;
        };
        if batch_ids.contains(&note_id) || !seen.insert(note_id.clone()) {
            continue;
        }
        let Some(note) = all_notes.iter().find(|note| note.id == note_id) else {
            continue;
        };
        if project.is_some_and(|wanted| {
            note_belongs_only_elsewhere(note, facts, state, reg, wanted)
        }) {
            continue;
        }
        let note_facts: Vec<Fact> = facts
            .values()
            .filter(|fact| fact.note == note.id)
            .cloned()
            .collect();
        ctx.recent.push((note.clone(), note_facts));
    }
    ctx
}

fn search_note_id(row: &crate::memory::Evidence, facts: &BTreeMap<FactId, Fact>) -> Option<NoteId> {
    if let Some(id) = row.id.strip_prefix("note:") {
        return Some(NoteId::new(id));
    }
    if row.id.starts_with("n_") {
        return Some(NoteId::new(&row.id));
    }
    if let Some(fact_id) = row.id.strip_prefix("fact:") {
        return facts
            .get(&FactId::new(fact_id))
            .map(|fact| fact.note.clone());
    }
    if row.id.starts_with("f_") {
        return facts
            .get(&FactId::new(&row.id))
            .map(|fact| fact.note.clone());
    }
    None
}

fn note_belongs_only_elsewhere(
    note: &Note,
    facts: &BTreeMap<FactId, Fact>,
    state: &State,
    reg: &Registry,
    wanted: &str,
) -> bool {
    let mut projects = BTreeSet::new();
    let mut filed = false;
    for fact in facts.values().filter(|fact| fact.note == note.id) {
        filed = true;
        if let Some(project) = fact_project(fact, state, reg) {
            projects.insert(project);
        }
    }
    filed && projects.len() == 1 && projects.iter().next().is_some_and(|found| found != wanted)
}

fn fact_project(fact: &Fact, state: &State, reg: &Registry) -> Option<String> {
    match &fact.body {
        crate::records::FactBody::Item { item, project, .. } => project
            .as_ref()
            .map(|id| reg.canon(id).to_string())
            .or_else(|| crate::state::item_project(state, item, reg).map(|id| id.to_string())),
        crate::records::FactBody::Decision { project, .. }
        | crate::records::FactBody::Shipped { project, .. } => {
            project.as_ref().map(|id| reg.canon(id).to_string())
        }
        _ => None,
    }
}

pub(crate) fn output_schema(temporal: bool) -> Value {
    schema(temporal)
}

fn schema(temporal: bool) -> Value {
    let mut fact = json!({
        "type": "object",
        "required": ["type", "quote"],
        "properties": {
            "type": {"enum": ["item", "decision", "shipped", "metric", "meeting", "idea", "note"]},
            "op": {"type": "string"},
            "item": {"type": "string"},
            "to": {"type": "string"},
            "to_status": {"type": "string"},
            "due": {},
            "project": {"type": "string"},
            "text": {"type": "string"},
            "target": {"type": "string"},
            "what": {"type": "string"},
            "impact": {"type": "string"},
            "name": {"type": "string"},
            "value": {"type": "number"},
            "unit": {"type": "string"},
            "meeting_kind": {"type": "string"},
            "attendees": {"type": "array", "items": {"type": "string"}},
            "tags": {"type": "array", "items": {"type": "string"}},
            "when": {},
            "when_text": {"type": "string"},
            "quote": {"type": "string"},
            "speaker": {"type": "string"},
            "unsure": {"type": "boolean"}
        }
    });
    if temporal {
        fact["properties"]["event"] = json!({
            "type": "object",
            "required": ["role", "basis"],
            "properties": {
                "role": {"enum": ["observed", "planned", "due"]},
                "basis": {"enum": ["explicit", "relative", "capture_inferred", "unknown"]},
                "when": {
                    "oneOf": [
                        {"type": "string", "format": "date"},
                        {"type": "object", "required": ["from", "to"], "properties": {
                            "from": {"type": "string", "format": "date"},
                            "to": {"type": "string", "format": "date"}
                        }},
                        {"type": "null"}
                    ]
                },
                "date_text": {"type": ["string", "null"]},
                "condition": {"type": ["string", "null"]},
                "reason": {"type": ["string", "null"]}
            },
            "additionalProperties": false
        });
    }
    json!({
        "type": "object",
        "required": ["notes"],
        "properties": {
            "notes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["note", "no_facts", "facts", "corrections"],
                    "properties": {
                        "note": {"type": "string"},
                        "no_facts": {"type": "boolean"},
                        "facts": {"type": "array", "items": fact},
                        "corrections": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["op", "fact", "quote"],
                                "properties": {
                                    "op": {"enum": ["retract", "replace"]},
                                    "fact": {"type": "string"},
                                    "with": fact,
                                    "quote": {"type": "string"}
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

pub fn request(ctx: &BatchContext) -> JsonRequest {
    let notes: Vec<Value> = ctx
        .notes
        .iter()
        .map(|p| {
            json!({
                "id": p.note.id,
                "captured_at": p.note.captured_at.to_rfc3339(),
                "text": p.note.text,
                "ticket_keys": p.ticket_keys,
                "mentions": p.mentions,
            })
        })
        .collect();
    let open_items: Vec<Value> = ctx
        .open_items
        .iter()
        .map(|(id, st)| {
            json!({
                "item": id,
                "owner": st.owner,
                "status": st.status,
                "since": st.since,
                "due": st.due,
                "project": st.project,
            })
        })
        .collect();
    let recent: Vec<Value> = ctx
        .recent
        .iter()
        .map(|(n, facts)| json!({"id": n.id, "text": n.text, "facts": facts}))
        .collect();
    let user = json!({
        "today": ctx.today,
        "tz": ctx.tz.to_string(),
        "notes": notes,
        "entities": ctx.entities,
        "open_items": open_items,
        "recent": recent,
    });
    let mut system = include_str!("../prompts/extract.md").to_string();
    if ctx.temporal {
        system.push_str(include_str!("../prompts/extract-temporal.md"));
    }
    JsonRequest {
        system,
        user: user.to_string(),
        schema: schema(ctx.temporal),
    }
}
