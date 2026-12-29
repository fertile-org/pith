//! Scoped hybrid retrieval shared by filing, Ask, and discovery.

use super::Memory;
use crate::entities::{Entity, EntityKind, Registry};
use crate::ids::EntityId;
use crate::inbox::Note;
use crate::index::Index;
use crate::kb::Kb;
use crate::records::{Fact, FactBody, Status, When};
use crate::semantic;
use crate::state::State;
use crate::text::fold;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const DEFAULT_TOKENS: usize = 6_000;
const ENTITY_BUDGET: usize = 500;
const STATE_BUDGET: usize = 1_000;
const EDGE_BUDGET: usize = 500;
const HISTORY_BUDGET: usize = 1_500;
const EXCERPT_BUDGET: usize = 1_500;
const SUMMARY_BUDGET: usize = 1_000;
const MAX_HOPS: usize = 2;
const MAX_VISITED: usize = 32;
const EXCERPT_CHARS: usize = 1_200;
const LIST_LIMIT: usize = 64;

fn rrf(lexical: Option<usize>, semantic: Option<usize>) -> f64 {
    [lexical, semantic]
        .into_iter()
        .flatten()
        .filter(|r| *r > 0)
        .map(|r| 1.0 / (60.0 + r as f64))
        .sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Filing,
    Current,
    History,
    Compare,
    Discovery,
}

#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub intent: Intent,
    pub text: String,
    pub anchors: Vec<String>,
    pub allowed_ids: Option<BTreeSet<String>>,
    pub project: Option<String>,
    pub effective_on: Option<String>,
    pub known_at: Option<String>,
    pub limit: usize,
    pub remaining_tokens: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Evidence {
    pub id: String,
    pub canonical_id: String,
    pub source_ids: Vec<String>,
    pub revision: String,
    pub excerpt: String,
    pub effective: Option<String>,
    pub recorded_at: String,
    pub confirmed: bool,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SearchPage {
    pub rows: Vec<Evidence>,
    pub source_revision: String,
    pub tokens: usize,
    pub truncated: bool,
    pub partial_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Bucket {
    Entity,
    State,
    Edge,
    History,
    Excerpt,
    Summary,
}

#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    canonical_id: String,
    source_ids: Vec<String>,
    excerpt: String,
    effective: Option<String>,
    recorded_at: String,
    confirmed: bool,
    reasons: BTreeSet<String>,
    project: Option<String>,
    bucket: Bucket,
    pinned: bool,
    scope_match: bool,
    confirmed_rel: bool,
    independent_support: usize,
    date_key: String,
}

impl Memory {
    /// Shared scoped search. `None` allowed IDs is unrestricted only for this
    /// internal authorized path. `Some(empty)` returns no evidence.
    pub fn search(&self, kb: &Kb, request: SearchRequest) -> Result<SearchPage> {
        let idx = Index::open(kb).ok();
        search(self, Some(kb), idx.as_ref(), &request)
    }

    /// Same scoped search, using a checked reader pinned to this snapshot.
    pub fn search_checked(&self, kb: &Kb, idx: &Index, request: SearchRequest) -> Result<SearchPage> {
        search(self, Some(kb), Some(idx), &request)
    }
}

/// Hex digest of the knowledge and notes that make up this snapshot.
pub fn snapshot_revision(memory: &Memory) -> String {
    source_revision(memory)
}

pub(crate) fn filing_request(
    batch: &[Note],
    project: Option<String>,
    remaining_tokens: usize,
) -> SearchRequest {
    let text = batch
        .iter()
        .map(|note| note.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    SearchRequest {
        intent: Intent::Filing,
        text,
        anchors: batch.iter().map(|note| note.id.to_string()).collect(),
        allowed_ids: None,
        project,
        effective_on: None,
        known_at: None,
        limit: 32,
        remaining_tokens,
    }
}

pub(crate) fn ask_request(
    intent: Intent,
    text: String,
    anchors: Vec<String>,
    project: Option<String>,
    effective_on: Option<String>,
    known_at: Option<String>,
    remaining_tokens: usize,
) -> SearchRequest {
    SearchRequest {
        intent,
        text,
        anchors,
        allowed_ids: None,
        project,
        effective_on,
        known_at,
        limit: 32,
        remaining_tokens,
    }
}

pub(crate) fn discovery_request(text: String, limit: usize) -> SearchRequest {
    discovery_request_in(text, None, limit)
}

/// Discovery search stays inside one owner-selected project when given.
pub(crate) fn discovery_request_in(
    text: String,
    project: Option<String>,
    limit: usize,
) -> SearchRequest {
    SearchRequest {
        intent: Intent::Discovery,
        text,
        anchors: Vec::new(),
        allowed_ids: None,
        project,
        effective_on: None,
        known_at: None,
        limit,
        remaining_tokens: DEFAULT_TOKENS,
    }
}

/// Original evidence IDs only. Summaries never qualify as discovery support.
pub(crate) fn original_support_ids(row: &Evidence) -> Vec<String> {
    let mut ids: Vec<String> = row
        .source_ids
        .iter()
        .filter(|id| !crate::summaries::is_summary_id(id))
        .cloned()
        .collect();
    if !crate::summaries::is_summary_id(&row.id) && !ids.iter().any(|id| id == &row.id) {
        ids.push(row.id.clone());
    }
    ids.sort();
    ids.dedup();
    ids
}

pub(crate) fn search(
    memory: &Memory,
    kb: Option<&Kb>,
    idx: Option<&Index>,
    request: &SearchRequest,
) -> Result<SearchPage> {
    let source_revision = source_revision(memory);
    if request
        .allowed_ids
        .as_ref()
        .is_some_and(|ids| ids.is_empty())
        || request.limit == 0
        || request.remaining_tokens == 0
    {
        return Ok(SearchPage {
            rows: Vec::new(),
            source_revision,
            tokens: 0,
            truncated: false,
            partial_reason: None,
        });
    }

    let snapshot;
    let state = if let Some(day) = parse_day(request.effective_on.as_deref()) {
        snapshot = crate::state::compute_on(&memory.k, &memory.notes, &memory.reg, day);
        &snapshot
    } else {
        &memory.st
    };

    let mut candidates: BTreeMap<String, Candidate> = BTreeMap::new();
    let query = fold(&request.text);
    let project = request.project.as_deref();
    let compare = request.intent == Intent::Compare;

    resolve_anchors(memory, state, request, &mut candidates);
    search_aliases_and_state(memory, state, request, &query, &mut candidates);
    let lexical = lexical_list(memory, state, idx, request, &query);
    let semantic = semantic_list(kb, request);
    apply_ranked_list(memory, state, &lexical, "lexical", true, &mut candidates);
    apply_ranked_list(memory, state, &semantic, "semantic", false, &mut candidates);
    expand_graph(memory, state, request, &mut candidates);
    preserve_contradictions(memory, state, &mut candidates);
    let summaries_on = kb.is_some_and(crate::summaries::enabled)
        && request.intent != Intent::Discovery;
    // Summaries may hint Ask, but they never qualify as discovery support.
    if summaries_on {
        add_summary_hints(kb, memory, request, &query, &mut candidates);
    }

    let mut ranked: Vec<Candidate> = candidates
        .into_values()
        .filter(|candidate| in_scope(candidate, request, compare, project))
        .filter(|candidate| allowed(candidate, request))
        .filter(|candidate| timely(candidate, request))
        .filter(|candidate| revalidate(memory, state, candidate))
        .filter(|candidate| {
            if request.intent == Intent::Discovery
                && (crate::summaries::is_summary_id(&candidate.id)
                    || candidate
                        .source_ids
                        .iter()
                        .any(|id| crate::summaries::is_summary_id(id)))
            {
                return false;
            }
            if crate::summaries::is_summary_id(&candidate.id) {
                return summaries_on
                    && candidate
                        .source_ids
                        .iter()
                        .all(|id| !crate::summaries::is_summary_id(id));
            }
            candidate
                .source_ids
                .iter()
                .all(|id| !crate::summaries::is_summary_id(id))
        })
        .collect();

    ranked.sort_by(|a, b| {
        let score = |c: &Candidate| {
            let lexical_rank = c
                .reasons
                .iter()
                .find_map(|reason| reason.strip_prefix("lexical:"))
                .and_then(|rank| rank.parse().ok());
            let semantic_rank = c
                .reasons
                .iter()
                .find_map(|reason| reason.strip_prefix("semantic:"))
                .and_then(|rank| rank.parse().ok());
            rrf(lexical_rank, semantic_rank)
        };
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                score(b)
                    .partial_cmp(&score(a))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.scope_match.cmp(&a.scope_match))
            .then_with(|| b.confirmed_rel.cmp(&a.confirmed_rel))
            .then_with(|| b.independent_support.cmp(&a.independent_support))
            .then_with(|| b.date_key.cmp(&a.date_key))
            .then_with(|| a.id.cmp(&b.id))
    });

    let support = independent_support(memory, state);
    for candidate in &mut ranked {
        candidate.independent_support = support
            .get(&candidate.canonical_id)
            .copied()
            .unwrap_or(candidate.independent_support);
        candidate.scope_match = project
            .map(|wanted| {
                candidate.project.as_deref() == Some(wanted) || candidate.project.is_none()
            })
            .unwrap_or(true);
    }
    ranked.sort_by(|a, b| {
        let score = |c: &Candidate| {
            let lexical_rank = rank_of(c, "lexical:");
            let semantic_rank = rank_of(c, "semantic:");
            rrf(lexical_rank, semantic_rank)
        };
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                score(b)
                    .partial_cmp(&score(a))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.scope_match.cmp(&a.scope_match))
            .then_with(|| b.confirmed_rel.cmp(&a.confirmed_rel))
            .then_with(|| b.independent_support.cmp(&a.independent_support))
            .then_with(|| b.date_key.cmp(&a.date_key))
            .then_with(|| a.id.cmp(&b.id))
    });

    pack(
        ranked,
        request,
        source_revision,
        kb.is_some() && semantic.is_empty(),
        summaries_on,
    )
}

fn add_summary_hints(
    kb: Option<&Kb>,
    memory: &Memory,
    request: &SearchRequest,
    query: &str,
    out: &mut BTreeMap<String, Candidate>,
) {
    let Some(kb) = kb else { return };
    let Ok(hints) = crate::summaries::current_hints(kb, request.project.as_deref()) else {
        return;
    };
    for (index, hint) in hints.into_iter().enumerate() {
        if hint
            .cites
            .iter()
            .any(|id| crate::summaries::is_summary_id(id))
        {
            continue;
        }
        let project = hint
            .project
            .clone()
            .or_else(|| crate::summaries::scope_project(memory, &hint.scope));
        if let Some(wanted) = request.project.as_deref() {
            if project.as_deref() != Some(wanted) {
                continue;
            }
        }
        let hay = fold(&hint.text);
        let cite_hit = hint
            .cites
            .iter()
            .any(|cite| request.anchors.iter().any(|anchor| anchor == cite))
            || hint
                .notes
                .iter()
                .any(|note| request.anchors.iter().any(|anchor| anchor == note));
        if !query.is_empty() && !hay.contains(query) && overlap_score(query, &hay) == 0 && !cite_hit
        {
            let terms: Vec<&str> = query
                .split_whitespace()
                .filter(|term| term.len() > 2)
                .collect();
            if !terms.iter().any(|term| hay.contains(term)) {
                continue;
            }
        }
        let source_ids = if hint.notes.is_empty() {
            hint.cites.clone()
        } else {
            hint.notes.clone()
        };
        let candidate = Candidate {
            id: hint.id.clone(),
            canonical_id: hint.id.clone(),
            source_ids,
            excerpt: hint.text,
            effective: None,
            recorded_at: String::new(),
            confirmed: false,
            reasons: BTreeSet::from([
                format!("summary:{}", index + 1),
                format!("deps:{}", hint.cites.join(",")),
                format!("rev:{}", hint.revision),
            ]),
            project,
            bucket: Bucket::Summary,
            pinned: false,
            scope_match: true,
            confirmed_rel: false,
            independent_support: hint.cites.len(),
            date_key: String::new(),
        };
        merge(out, candidate, "summary", index + 1, true);
    }
}

fn rank_of(candidate: &Candidate, prefix: &str) -> Option<usize> {
    candidate
        .reasons
        .iter()
        .find_map(|reason| reason.strip_prefix(prefix))
        .and_then(|rank| rank.parse().ok())
}

fn source_revision(memory: &Memory) -> String {
    crate::index::source_id(&memory.k, &memory.notes)
        .map(hex::encode)
        .unwrap_or_default()
}

fn parse_day(value: Option<&str>) -> Option<chrono::NaiveDate> {
    value.and_then(|text| text.parse().ok())
}

fn resolve_anchors(
    memory: &Memory,
    state: &State,
    request: &SearchRequest,
    out: &mut BTreeMap<String, Candidate>,
) {
    let mut anchors = request.anchors.clone();
    for token in request.text.split_whitespace() {
        if looks_like_id(token) {
            anchors.push(
                token
                    .trim_matches(|c: char| {
                        !c.is_ascii_alphanumeric() && c != '/' && c != '_' && c != '-'
                    })
                    .to_string(),
            );
        }
    }
    for anchor in anchors {
        if anchor.is_empty() {
            continue;
        }
        if let Some(entity) = memory.reg.get(&EntityId::new(anchor.clone())) {
            pin_entity(memory, state, entity, "anchor", out);
            continue;
        }
        if let Some(fact) = state.facts.values().find(|fact| fact.id.as_str() == anchor) {
            pin_fact(memory, state, fact, "anchor", out);
            continue;
        }
        if let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == anchor) {
            pin_note(memory, state, note, "anchor", out);
            continue;
        }
        if let Some(entity) = unambiguous_name(&memory.reg, &anchor, request.project.as_deref()) {
            pin_entity(memory, state, entity, "anchor", out);
        }
    }
}

fn looks_like_id(token: &str) -> bool {
    token.contains('/')
        || token.starts_with("n_")
        || token.starts_with("f_")
        || token.starts_with("a_")
}

fn unambiguous_name<'a>(
    reg: &'a Registry,
    name: &str,
    project: Option<&str>,
) -> Option<&'a Entity> {
    let folded = fold(name);
    if folded.is_empty() {
        return None;
    }
    let project_id = project.map(EntityId::new);
    let mut hits = Vec::new();
    for entity in reg.all() {
        if !entity.confirmed {
            continue;
        }
        let mut names = vec![fold(&entity.name)];
        names.extend(
            reg.aliases_in_scope(entity, project_id.as_ref())
                .map(|alias| fold(alias)),
        );
        if let Some(project_id) = &project_id {
            names.extend(reg.scoped_aliases(Some(project_id), &entity.id).map(fold));
        }
        names.extend(reg.scoped_aliases(None, &entity.id).map(fold));
        if names.iter().any(|candidate| candidate == &folded) {
            hits.push(entity);
        }
    }
    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

fn search_aliases_and_state(
    memory: &Memory,
    state: &State,
    request: &SearchRequest,
    query: &str,
    out: &mut BTreeMap<String, Candidate>,
) {
    if query.is_empty() {
        return;
    }
    let project_id = request.project.as_ref().map(EntityId::new);
    for entity in memory.reg.all() {
        if name_hits(&memory.reg, entity, query, project_id.as_ref()) {
            remember_entity(
                memory,
                state,
                entity,
                "alias",
                request.project.as_deref(),
                out,
            );
        }
    }
    for (id, item) in &state.items {
        let Some(entity) = memory.reg.get(id) else {
            continue;
        };
        let hay = fold(&format!(
            "{} {} {}",
            entity.name,
            format!("{:?}", item.status),
            item.owner
                .as_ref()
                .and_then(|owner| memory.reg.get(owner))
                .map(|owner| owner.name.as_str())
                .unwrap_or("")
        ));
        if query_overlap(query, &hay) {
            remember_state(memory, entity, item, out);
        }
    }
}

fn name_hits(reg: &Registry, entity: &Entity, query: &str, project: Option<&EntityId>) -> bool {
    let mut names = vec![fold(&entity.name)];
    names.extend(
        reg.aliases_in_scope(entity, project)
            .map(|alias| fold(alias)),
    );
    names.extend(reg.scoped_aliases(project, &entity.id).map(fold));
    names.extend(reg.scoped_aliases(None, &entity.id).map(fold));
    names.iter().any(|name| {
        !name.is_empty()
            && (query.contains(name)
                || name.contains(query)
                || crate::extract::appears(query, name))
    })
}

fn lexical_list(
    memory: &Memory,
    state: &State,
    idx: Option<&Index>,
    request: &SearchRequest,
    query: &str,
) -> Vec<String> {
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    if let Some(idx) = idx {
        if let Ok(hits) = idx.search(&request.text, LIST_LIMIT) {
            for hit in hits {
                let source = collapse_source(&hit.id, &hit.kind, state);
                if seen.insert(source.clone()) {
                    ordered.push(source);
                }
            }
        }
    }
    if ordered.is_empty() {
        let mut scored: Vec<(usize, String)> = Vec::new();
        for note in &memory.notes {
            let overlap = overlap_score(query, &fold(&note.text));
            if overlap > 0 {
                scored.push((overlap, format!("note:{}", note.id.as_str())));
            }
        }
        for fact in state.facts.values() {
            let overlap = overlap_score(query, &fold(&fact_text(fact)));
            if overlap > 0 {
                scored.push((overlap, format!("fact:{}", fact.id.as_str())));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, source) in scored {
            if seen.insert(source.clone()) {
                ordered.push(source);
            }
        }
    }
    ordered
}

fn semantic_list(kb: Option<&Kb>, request: &SearchRequest) -> Vec<String> {
    let Some(kb) = kb else { return Vec::new() };
    if request.text.trim().is_empty() {
        return Vec::new();
    }
    let project = if request.intent == Intent::Compare {
        None
    } else {
        request.project.as_deref()
    };
    let hits =
        semantic::nearest_checked(kb, &request.text, project, LIST_LIMIT, None).unwrap_or_default();
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for (passage, _) in hits {
        let object = passage.split('#').next().unwrap_or(&passage).to_string();
        if seen.insert(object.clone()) {
            ordered.push(object);
        }
    }
    ordered
}

fn apply_ranked_list(
    memory: &Memory,
    state: &State,
    list: &[String],
    label: &str,
    lexical: bool,
    out: &mut BTreeMap<String, Candidate>,
) {
    for (index, source) in list.iter().enumerate() {
        let rank = index + 1;
        if let Some(note_id) = source.strip_prefix("note:") {
            if let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == note_id) {
                let candidate = note_candidate(memory, state, note, label);
                merge(out, candidate, label, rank, lexical);
            }
        } else if let Some(fact_id) = source.strip_prefix("fact:") {
            if let Some(fact) = state
                .facts
                .values()
                .find(|fact| fact.id.as_str() == fact_id)
            {
                let candidate = fact_candidate(memory, state, fact, label);
                merge(out, candidate, label, rank, lexical);
            }
        } else if let Some(entity_id) = source.strip_prefix("entity:") {
            if let Some(entity) = memory.reg.get(&EntityId::new(entity_id)) {
                let mut candidate = entity_candidate(memory, state, entity, label);
                candidate.reasons.insert(format!("{label}:{rank}"));
                merge(out, candidate, label, rank, lexical);
            }
        } else if let Some(rest) = source.strip_prefix("alias:") {
            let entity_id = rest.split("::").next().unwrap_or(rest);
            let entity_id = entity_id.split(':').next().unwrap_or(entity_id);
            if let Some(entity) = memory.reg.get(&EntityId::new(entity_id)) {
                let candidate = entity_candidate(memory, state, entity, "alias");
                merge(out, candidate, label, rank, lexical);
            }
        } else if let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == source) {
            merge(
                out,
                note_candidate(memory, state, note, label),
                label,
                rank,
                lexical,
            );
        } else if let Some(fact) = state.facts.values().find(|fact| fact.id.as_str() == source) {
            merge(
                out,
                fact_candidate(memory, state, fact, label),
                label,
                rank,
                lexical,
            );
        }
    }
}

fn merge(
    out: &mut BTreeMap<String, Candidate>,
    mut candidate: Candidate,
    label: &str,
    rank: usize,
    _lexical: bool,
) {
    candidate.reasons.insert(format!("{label}:{rank}"));
    out.entry(candidate.id.clone())
        .and_modify(|existing| {
            existing.reasons.extend(candidate.reasons.iter().cloned());
            existing.pinned |= candidate.pinned;
            existing.confirmed_rel |= candidate.confirmed_rel;
        })
        .or_insert(candidate);
}

fn expand_graph(
    memory: &Memory,
    state: &State,
    request: &SearchRequest,
    out: &mut BTreeMap<String, Candidate>,
) {
    let mut starts: BTreeSet<String> = out
        .values()
        .filter(|candidate| candidate.bucket == Bucket::Entity || candidate.pinned)
        .map(|candidate| candidate.canonical_id.clone())
        .collect();
    if starts.is_empty() {
        starts.extend(
            out.values()
                .map(|candidate| candidate.canonical_id.clone())
                .filter(|id| memory.reg.get(&EntityId::new(id.clone())).is_some()),
        );
    }
    let mut visited: HashSet<String> = HashSet::new();
    let mut frontier: Vec<(String, usize)> = starts.into_iter().map(|id| (id, 0)).collect();
    let exclusions = crate::relationships::active_exclusions(
        &memory.k.assertions,
        crate::relationships::projection_day(&memory.k),
    );
    while let Some((id, depth)) = frontier.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        if visited.len() > MAX_VISITED {
            break;
        }
        if depth >= MAX_HOPS {
            continue;
        }
        let entity_id = EntityId::new(id.clone());
        for edge in state.graph.edges.values() {
            if crate::relationships::is_excluded(
                &exclusions,
                &memory.reg,
                edge.project.as_ref(),
                edge.kind,
                &edge.from,
                edge.to.as_ref(),
            ) {
                continue;
            }
            if request.intent != Intent::Compare {
                if let (Some(wanted), Some(edge_project)) =
                    (request.project.as_ref(), edge.project.as_ref())
                {
                    if wanted != edge_project.as_str() {
                        continue;
                    }
                }
            }
            let neighbor = if edge.from == entity_id {
                edge.to.clone()
            } else if edge.to.as_ref() == Some(&entity_id) {
                Some(edge.from.clone())
            } else {
                None
            };
            let Some(neighbor) = neighbor else { continue };
            let neighbor_id = memory.reg.canon_id(&neighbor);
            if visited.contains(neighbor_id.as_str()) {
                continue;
            }
            if let Some(entity) = memory.reg.get(&neighbor) {
                let mut candidate = entity_candidate(memory, state, entity, "graph");
                candidate.confirmed_rel = edge.confirmed;
                candidate.reasons.insert(format!("hop:{}", depth + 1));
                out.entry(candidate.id.clone()).or_insert(candidate);
                remember_edge(edge, out);
            }
            frontier.push((neighbor_id.to_string(), depth + 1));
        }
    }
}

fn preserve_contradictions(memory: &Memory, state: &State, out: &mut BTreeMap<String, Candidate>) {
    let entities: BTreeSet<String> = out
        .values()
        .map(|candidate| candidate.canonical_id.clone())
        .collect();
    for fact in state.facts.values() {
        let ids: Vec<String> = fact
            .body
            .entities()
            .iter()
            .map(|id| {
                memory
                    .reg
                    .get(id)
                    .map(|e| e.id.to_string())
                    .unwrap_or_else(|| id.to_string())
            })
            .collect();
        if ids.iter().any(|id| entities.contains(id)) {
            let mut candidate = fact_candidate(memory, state, fact, "history");
            if is_negative(&fact_text(fact)) {
                candidate.reasons.insert("negative".into());
            }
            if contradicts(state, fact) {
                candidate.reasons.insert("contradiction".into());
            }
            out.entry(candidate.id.clone()).or_insert(candidate);
        }
    }
}

fn is_negative(text: &str) -> bool {
    let folded = fold(text);
    [" not ", " no ", " never ", "không", "chua", "chưa"]
        .iter()
        .any(|needle| folded.contains(needle.trim()) || format!(" {folded} ").contains(needle))
}

fn contradicts(state: &State, fact: &Fact) -> bool {
    let FactBody::Item {
        item,
        to_status: Some(status),
        ..
    } = &fact.body
    else {
        return false;
    };
    state
        .items
        .get(item)
        .is_some_and(|current| current.status != *status)
}

fn in_scope(
    candidate: &Candidate,
    _request: &SearchRequest,
    compare: bool,
    project: Option<&str>,
) -> bool {
    if compare {
        return true;
    }
    let Some(wanted) = project else { return true };
    match candidate.project.as_deref() {
        Some(found) => found == wanted,
        None => true,
    }
}

fn allowed(candidate: &Candidate, request: &SearchRequest) -> bool {
    let Some(allowed) = &request.allowed_ids else {
        return true;
    };
    allowed.contains(&candidate.id)
        || allowed.contains(&candidate.canonical_id)
        || candidate.source_ids.iter().any(|id| allowed.contains(id))
}

fn timely(candidate: &Candidate, request: &SearchRequest) -> bool {
    if let Some(known_at) = &request.known_at {
        if candidate.recorded_at.as_str() > known_at.as_str() && !candidate.recorded_at.is_empty() {
            return false;
        }
    }
    if let (Some(day), Some(effective)) = (&request.effective_on, &candidate.effective) {
        if effective.as_str() > day.as_str() {
            return false;
        }
    }
    true
}

fn revalidate(memory: &Memory, state: &State, candidate: &Candidate) -> bool {
    if let Some(fact_id) = candidate.id.strip_prefix("fact:").or_else(|| {
        candidate
            .id
            .starts_with("f_")
            .then_some(candidate.id.as_str())
    }) {
        let live = state.facts.values().any(|fact| {
            fact.id.as_str() == fact_id || format!("fact:{}", fact.id.as_str()) == candidate.id
        });
        if !live {
            return false;
        }
    }
    if candidate.id.starts_with("n_") || candidate.id.starts_with("note:") {
        let note_id = candidate.id.strip_prefix("note:").unwrap_or(&candidate.id);
        if !memory.notes.iter().any(|note| note.id.as_str() == note_id) {
            return false;
        }
    }
    if candidate.canonical_id.contains('/') {
        if memory
            .reg
            .get(&EntityId::new(candidate.canonical_id.clone()))
            .is_none()
            && candidate.bucket == Bucket::Entity
        {
            return false;
        }
    }
    true
}

fn pack(
    ranked: Vec<Candidate>,
    request: &SearchRequest,
    source_revision: String,
    lexical_fallback: bool,
    summaries_on: bool,
) -> Result<SearchPage> {
    let total = request.remaining_tokens.min(DEFAULT_TOKENS);
    let mut remaining = if summaries_on {
        BTreeMap::from([
            (Bucket::Entity, ENTITY_BUDGET.min(total)),
            (Bucket::State, STATE_BUDGET.min(total)),
            (Bucket::Edge, EDGE_BUDGET.min(total)),
            (Bucket::History, HISTORY_BUDGET.min(total)),
            (Bucket::Excerpt, EXCERPT_BUDGET.min(total)),
            (Bucket::Summary, SUMMARY_BUDGET.min(total)),
        ])
    } else {
        BTreeMap::from([
            (Bucket::Entity, ENTITY_BUDGET.min(total)),
            (Bucket::State, STATE_BUDGET.min(total)),
            (Bucket::Edge, EDGE_BUDGET.min(total)),
            (Bucket::History, HISTORY_BUDGET.min(total)),
            (
                Bucket::Excerpt,
                EXCERPT_BUDGET.min(total) + SUMMARY_BUDGET.min(total),
            ),
        ])
    };
    let allocated: usize = remaining.values().sum();
    if allocated > total {
        let scale = |value: usize| value.saturating_mul(total) / allocated.max(1);
        for value in remaining.values_mut() {
            *value = scale(*value).max(1);
        }
    }
    let mut unused = total.saturating_sub(remaining.values().sum());
    let mut rows = Vec::new();
    let mut tokens = 0usize;
    let mut truncated = ranked.len() > request.limit;
    for candidate in ranked {
        if rows.len() >= request.limit {
            truncated = true;
            break;
        }
        let mut evidence = Evidence {
            id: candidate.id,
            canonical_id: candidate.canonical_id,
            source_ids: candidate.source_ids,
            revision: semantic::content_revision(&candidate.excerpt),
            excerpt: cap_excerpt(&candidate.excerpt),
            effective: candidate.effective,
            recorded_at: candidate.recorded_at,
            confirmed: candidate.confirmed,
            reasons: candidate
                .reasons
                .into_iter()
                .filter(|reason| !reason.contains(':') || reason.starts_with("hop:"))
                .chain(std::iter::once(
                    format!("{:?}", candidate.bucket).to_lowercase(),
                ))
                .collect(),
        };
        evidence.reasons.sort();
        evidence.reasons.dedup();
        let cost = evidence_tokens(&evidence);
        let bucket = candidate.bucket;
        let slot = remaining.entry(bucket).or_insert(0);
        if cost > *slot {
            if cost > *slot + unused {
                truncated = true;
                continue;
            }
            unused -= cost - *slot;
            *slot = 0;
        } else {
            *slot -= cost;
        }
        if tokens + cost > total {
            truncated = true;
            break;
        }
        tokens += cost;
        rows.push(evidence);
    }
    unused += remaining.values().sum::<usize>();
    let _ = unused;
    Ok(SearchPage {
        rows,
        source_revision,
        tokens,
        truncated,
        partial_reason: if lexical_fallback {
            Some("lexical fallback".into())
        } else {
            None
        },
    })
}

fn evidence_tokens(evidence: &Evidence) -> usize {
    let serialized = format!(
        "{} {} {} {} {} {}",
        evidence.id,
        evidence.canonical_id,
        evidence.source_ids.join(" "),
        evidence.revision,
        evidence.excerpt,
        evidence.reasons.join(" ")
    );
    serialized
        .len()
        .max(semantic::count_prefixed_tokens(&serialized))
}

fn cap_excerpt(text: &str) -> String {
    if text.chars().count() <= EXCERPT_CHARS {
        return text.to_string();
    }
    text.chars().take(EXCERPT_CHARS).collect()
}

fn collapse_source(id: &str, kind: &str, state: &State) -> String {
    if kind == "fact" {
        if let Some(fact) = state.facts.values().find(|fact| fact.id.as_str() == id) {
            return format!("note:{}", fact.note.as_str());
        }
        return format!("fact:{id}");
    }
    if id.starts_with("n_") {
        format!("note:{id}")
    } else {
        id.to_string()
    }
}

fn overlap_score(query: &str, hay: &str) -> usize {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2 && hay.contains(word))
        .count()
}

fn query_overlap(query: &str, hay: &str) -> bool {
    overlap_score(query, hay) > 0 || (!query.is_empty() && hay.contains(query))
}

fn fact_text(fact: &Fact) -> String {
    let mut text = fact.quote.clone();
    match &fact.body {
        FactBody::Item {
            text: Some(body), ..
        } => {
            text.push(' ');
            text.push_str(body);
        }
        FactBody::Decision { text: body, .. } => {
            text.push(' ');
            text.push_str(body);
        }
        FactBody::Shipped { what, impact, .. } => {
            text.push(' ');
            text.push_str(what);
            if let Some(impact) = impact {
                text.push(' ');
                text.push_str(impact);
            }
        }
        FactBody::Metric { name, value, unit } => {
            text.push(' ');
            text.push_str(name);
            text.push(' ');
            text.push_str(&value.to_string());
            if let Some(unit) = unit {
                text.push(' ');
                text.push_str(unit);
            }
        }
        FactBody::Idea { text: body, .. } => {
            text.push(' ');
            text.push_str(body);
        }
        _ => {}
    }
    text
}

fn fact_project(memory: &Memory, fact: &Fact) -> Option<String> {
    match &fact.body {
        FactBody::Item { item, project, .. } => {
            project.as_ref().map(|id| id.to_string()).or_else(|| {
                memory
                    .st
                    .items
                    .get(item)
                    .and_then(|state| state.project.as_ref())
                    .map(|id| id.to_string())
            })
        }
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => {
            project.as_ref().map(|id| id.to_string())
        }
        _ => None,
    }
}

fn fact_canonical(memory: &Memory, fact: &Fact) -> String {
    match &fact.body {
        FactBody::Item { item, .. } => memory
            .reg
            .get(item)
            .map(|entity| entity.id.to_string())
            .unwrap_or_else(|| item.to_string()),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => project
            .as_ref()
            .and_then(|id| memory.reg.get(id))
            .map(|entity| entity.id.to_string())
            .or_else(|| project.as_ref().map(|id| id.to_string()))
            .unwrap_or_else(|| fact.id.to_string()),
        _ => fact
            .body
            .entities()
            .first()
            .and_then(|id| memory.reg.get(id))
            .map(|entity| entity.id.to_string())
            .unwrap_or_else(|| fact.id.to_string()),
    }
}

fn when_text(when: &When) -> String {
    match when {
        When::Day(day) => day.to_string(),
        When::Range { from, .. } => from.to_string(),
    }
}

fn pin_entity(
    memory: &Memory,
    state: &State,
    entity: &Entity,
    reason: &str,
    out: &mut BTreeMap<String, Candidate>,
) {
    let mut candidate = entity_candidate(memory, state, entity, reason);
    candidate.pinned = true;
    out.insert(candidate.id.clone(), candidate);
}

fn pin_fact(
    memory: &Memory,
    state: &State,
    fact: &Fact,
    reason: &str,
    out: &mut BTreeMap<String, Candidate>,
) {
    let mut candidate = fact_candidate(memory, state, fact, reason);
    candidate.pinned = true;
    out.insert(candidate.id.clone(), candidate);
}

fn pin_note(
    memory: &Memory,
    state: &State,
    note: &Note,
    reason: &str,
    out: &mut BTreeMap<String, Candidate>,
) {
    let mut candidate = note_candidate(memory, state, note, reason);
    candidate.pinned = true;
    out.insert(candidate.id.clone(), candidate);
}

fn remember_entity(
    memory: &Memory,
    state: &State,
    entity: &Entity,
    reason: &str,
    project: Option<&str>,
    out: &mut BTreeMap<String, Candidate>,
) {
    let mut candidate = entity_candidate(memory, state, entity, reason);
    candidate.scope_match = project
        .map(|wanted| {
            candidate.project.as_deref() == Some(wanted) || entity.kind == EntityKind::Person
        })
        .unwrap_or(true);
    out.entry(candidate.id.clone()).or_insert(candidate);
}

fn remember_state(
    memory: &Memory,
    entity: &Entity,
    item: &crate::state::ItemState,
    out: &mut BTreeMap<String, Candidate>,
) {
    let excerpt = format!(
        "{} {:?}{}",
        entity.name,
        item.status,
        item.project
            .as_ref()
            .map(|project| format!(" {project}"))
            .unwrap_or_default()
    );
    let candidate = Candidate {
        id: format!("state:{}", entity.id.as_str()),
        canonical_id: entity.id.to_string(),
        source_ids: item.facts.iter().map(|id| id.to_string()).collect(),
        excerpt,
        effective: item.since.map(|day| day.to_string()),
        recorded_at: String::new(),
        confirmed: item.confirmed,
        reasons: BTreeSet::from(["state".into()]),
        project: item.project.as_ref().map(|id| id.to_string()),
        bucket: Bucket::State,
        pinned: false,
        scope_match: true,
        confirmed_rel: item.confirmed,
        independent_support: item.facts.len(),
        date_key: item.since.map(|day| day.to_string()).unwrap_or_default(),
    };
    let _ = memory;
    out.entry(candidate.id.clone()).or_insert(candidate);
}

fn remember_edge(edge: &crate::relationships::Relationship, out: &mut BTreeMap<String, Candidate>) {
    let candidate = Candidate {
        id: format!("edge:{}", edge.assertion_id.as_str()),
        canonical_id: edge.from.to_string(),
        source_ids: vec![edge.assertion_id.to_string()],
        excerpt: format!(
            "{} {:?} {}",
            edge.from,
            edge.kind,
            edge.to.as_ref().map(|id| id.as_str()).unwrap_or("")
        ),
        effective: edge.valid_from.map(|day| day.to_string()),
        recorded_at: String::new(),
        confirmed: edge.confirmed,
        reasons: BTreeSet::from(["edge".into()]),
        project: edge.project.as_ref().map(|id| id.to_string()),
        bucket: Bucket::Edge,
        pinned: false,
        scope_match: true,
        confirmed_rel: edge.confirmed,
        independent_support: 1,
        date_key: edge
            .valid_from
            .map(|day| day.to_string())
            .unwrap_or_default(),
    };
    out.entry(candidate.id.clone()).or_insert(candidate);
}

fn entity_candidate(memory: &Memory, state: &State, entity: &Entity, reason: &str) -> Candidate {
    let project = match entity.kind {
        EntityKind::Project => Some(entity.id.to_string()),
        EntityKind::Item => state
            .items
            .get(&entity.id)
            .and_then(|item| item.project.as_ref())
            .map(|id| id.to_string()),
        EntityKind::Person => None,
    };
    let sources: Vec<String> = state
        .facts
        .values()
        .filter(|fact| {
            fact.body
                .entities()
                .iter()
                .any(|id| memory.reg.get(id).is_some_and(|e| e.id == entity.id))
        })
        .map(|fact| fact.note.to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Candidate {
        id: format!("entity:{}", entity.id.as_str()),
        canonical_id: entity.id.to_string(),
        source_ids: sources.clone(),
        excerpt: entity.name.clone(),
        effective: None,
        recorded_at: String::new(),
        confirmed: entity.confirmed,
        reasons: BTreeSet::from([reason.into()]),
        project,
        bucket: Bucket::Entity,
        pinned: false,
        scope_match: true,
        confirmed_rel: false,
        independent_support: sources.len(),
        date_key: String::new(),
    }
}

fn fact_candidate(memory: &Memory, state: &State, fact: &Fact, reason: &str) -> Candidate {
    let excerpt = original_excerpt(memory, fact);
    Candidate {
        id: format!("fact:{}", fact.id.as_str()),
        canonical_id: fact_canonical(memory, fact),
        source_ids: vec![fact.note.to_string(), fact.id.to_string()],
        excerpt,
        effective: fact.when.as_ref().map(when_text),
        recorded_at: fact.at.to_rfc3339(),
        confirmed: fact.status == Status::Confirmed,
        reasons: BTreeSet::from([reason.into()]),
        project: fact_project(memory, fact),
        bucket: Bucket::History,
        pinned: false,
        scope_match: true,
        confirmed_rel: fact.status == Status::Confirmed,
        independent_support: 1,
        date_key: fact
            .when
            .as_ref()
            .map(when_text)
            .unwrap_or_else(|| fact.at.date_naive().to_string()),
    }
    .tap_state(state)
}

trait TapState {
    fn tap_state(self, state: &State) -> Self;
}

impl TapState for Candidate {
    fn tap_state(mut self, state: &State) -> Self {
        if let Some(fact_id) = self.id.strip_prefix("fact:") {
            if !state.facts.values().any(|fact| fact.id.as_str() == fact_id) {
                self.reasons.insert("stale".into());
            }
        }
        self
    }
}

pub(crate) fn evidence_in_project(memory: &Memory, row: &Evidence, project: &str) -> bool {
    if let Some(fact_id) = row
        .id
        .strip_prefix("fact:")
        .or_else(|| row.id.starts_with("f_").then_some(row.id.as_str()))
    {
        return memory
            .st
            .facts
            .values()
            .find(|fact| fact.id.as_str() == fact_id)
            .and_then(|fact| fact_project(memory, fact))
            .is_none_or(|found| found == project);
    }
    let note_id = row
        .id
        .strip_prefix("note:")
        .or_else(|| row.id.starts_with("n_").then_some(row.id.as_str()));
    let Some(note_id) = note_id else {
        return true;
    };
    memory
        .notes
        .iter()
        .find(|note| note.id.as_str() == note_id)
        .and_then(|note| note_project(memory, &memory.st, note))
        .is_none_or(|found| found == project)
}

fn note_project(memory: &Memory, state: &State, note: &Note) -> Option<String> {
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

fn note_candidate(memory: &Memory, state: &State, note: &Note, reason: &str) -> Candidate {
    Candidate {
        id: format!("note:{}", note.id.as_str()),
        canonical_id: note.id.to_string(),
        source_ids: vec![note.id.to_string()],
        excerpt: note.text.clone(),
        effective: Some(note.captured_at.date_naive().to_string()),
        recorded_at: note.captured_at.to_rfc3339(),
        confirmed: false,
        reasons: BTreeSet::from([reason.into()]),
        project: note_project(memory, state, note),
        bucket: Bucket::Excerpt,
        pinned: false,
        scope_match: true,
        confirmed_rel: false,
        independent_support: 1,
        date_key: note.captured_at.date_naive().to_string(),
    }
}

fn original_excerpt(memory: &Memory, fact: &Fact) -> String {
    if let Some(note) = memory.notes.iter().find(|note| note.id == fact.note) {
        if !fact.quote.is_empty() && note.text.contains(&fact.quote) {
            return fact.quote.clone();
        }
        return note.text.clone();
    }
    fact.quote.clone()
}

fn independent_support(memory: &Memory, state: &State) -> HashMap<String, usize> {
    let mut notes: HashMap<String, BTreeSet<String>> = HashMap::new();
    for fact in state.facts.values() {
        let canonical = fact_canonical(memory, fact);
        notes
            .entry(canonical)
            .or_default()
            .insert(fact.note.to_string());
    }
    notes
        .into_iter()
        .map(|(id, sources)| (id, sources.len()))
        .collect()
}

/// Projects that support a note. Mixed or unscoped notes yield every source,
/// including an empty marker when a filed fact has no project.
pub(crate) fn note_source_projects(memory: &Memory, note_id: &str) -> Vec<String> {
    let mut projects = BTreeSet::new();
    let mut filed = false;
    let mut unscoped = false;
    for fact in memory
        .st
        .facts
        .values()
        .filter(|fact| fact.note.as_str() == note_id)
    {
        filed = true;
        match fact_project(memory, fact) {
            Some(project) => {
                projects.insert(project);
            }
            None => unscoped = true,
        }
    }
    if !filed {
        return Vec::new();
    }
    if unscoped {
        projects.insert(String::new());
    }
    projects.into_iter().collect()
}

/// Every project that supports a fact, including the other projects on its note.
pub(crate) fn fact_source_projects(memory: &Memory, fact: &Fact) -> Vec<String> {
    let mut projects: BTreeSet<String> = note_source_projects(memory, fact.note.as_str())
        .into_iter()
        .collect();
    if let Some(project) = fact_project(memory, fact) {
        projects.insert(project);
    } else {
        projects.insert(String::new());
    }
    if projects.iter().any(|project| project.is_empty()) {
        return Vec::new();
    }
    projects.into_iter().collect()
}

/// Every project that supports an entity through current state and facts.
pub(crate) fn entity_source_projects(memory: &Memory, id: &EntityId) -> Vec<String> {
    let Some(entity) = memory.reg.get(id) else {
        return Vec::new();
    };
    if entity.kind == EntityKind::Project {
        return vec![entity.id.to_string()];
    }
    let mut projects = BTreeSet::new();
    if let Some(project) = memory
        .st
        .items
        .get(&entity.id)
        .and_then(|state| state.project.as_ref())
    {
        projects.insert(project.to_string());
    }
    let mut saw_fact = false;
    for fact in memory.st.facts.values() {
        if !fact_involves_entity(memory, fact, &entity.id) {
            continue;
        }
        saw_fact = true;
        let sources = fact_source_projects(memory, fact);
        if sources.is_empty() {
            return Vec::new();
        }
        projects.extend(sources);
    }
    if projects.is_empty() || (!saw_fact && entity.kind != EntityKind::Project) {
        return Vec::new();
    }
    projects.into_iter().collect()
}

/// Source projects for a retrieval candidate, used before ranking.
pub(crate) fn candidate_source_projects(
    memory: &Memory,
    candidate_id: &str,
    canonical_id: &str,
    source_ids: &[String],
    project: Option<&str>,
) -> Vec<String> {
    let mut projects = BTreeSet::new();
    if let Some(project) = project {
        projects.insert(project.to_string());
    }
    if let Some(note_id) = candidate_id
        .strip_prefix("note:")
        .or_else(|| canonical_id.starts_with("n_").then_some(canonical_id))
    {
        let sources = note_source_projects(memory, note_id);
        if sources.is_empty() {
            return Vec::new();
        }
        projects.extend(sources);
    }
    if canonical_id.starts_with("item/")
        || canonical_id.starts_with("project/")
        || canonical_id.starts_with("person/")
    {
        let sources = entity_source_projects(memory, &EntityId::new(canonical_id));
        if !sources.is_empty() {
            projects.extend(sources);
        }
    }
    for source in source_ids {
        if source.starts_with("n_") {
            let sources = note_source_projects(memory, source);
            if sources.is_empty() {
                return Vec::new();
            }
            projects.extend(sources);
        } else if let Some(fact) = memory
            .st
            .facts
            .values()
            .find(|fact| fact.id.as_str() == source)
        {
            let sources = fact_source_projects(memory, fact);
            if sources.is_empty() {
                return Vec::new();
            }
            projects.extend(sources);
        }
    }
    if projects.iter().any(|project| project.is_empty()) {
        return Vec::new();
    }
    projects.into_iter().collect()
}

/// Drop mixed, unscoped, unconfirmed, and summary candidates before ranking.
fn retain_granted_before_ranking(
    memory: &Memory,
    candidates: &mut Vec<Candidate>,
    permitted: impl Fn(&[String]) -> bool,
) {
    candidates.retain(|candidate| {
        if !candidate.confirmed {
            return false;
        }
        if crate::summaries::is_summary_id(&candidate.id)
            || candidate
                .source_ids
                .iter()
                .any(|id| crate::summaries::is_summary_id(id))
        {
            return false;
        }
        let sources = candidate_source_projects(
            memory,
            &candidate.id,
            &candidate.canonical_id,
            &candidate.source_ids,
            candidate.project.as_deref(),
        );
        permitted(&sources)
    });
}

/// Rank only after grant filtering. Used by the external evidence boundary.
fn rank_granted_candidates(
    memory: &Memory,
    mut candidates: Vec<Candidate>,
    permitted: impl Fn(&[String]) -> bool,
) -> Vec<Candidate> {
    retain_granted_before_ranking(memory, &mut candidates, permitted);
    candidates.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    candidates
}

/// Confirmed in-scope entity IDs, filtered before ranking.
pub(crate) fn granted_entity_ids(
    memory: &Memory,
    permitted: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let mut candidates = Vec::new();
    for entity in memory.reg.all() {
        if !matches!(entity.kind, EntityKind::Item | EntityKind::Project) {
            continue;
        }
        let sources = entity_source_projects(memory, &entity.id);
        candidates.push(Candidate {
            id: entity.id.to_string(),
            canonical_id: entity.id.to_string(),
            source_ids: sources.clone(),
            excerpt: String::new(),
            effective: None,
            recorded_at: String::new(),
            confirmed: entity.confirmed,
            reasons: BTreeSet::new(),
            project: sources.first().cloned(),
            bucket: Bucket::Excerpt,
            pinned: false,
            scope_match: true,
            confirmed_rel: false,
            independent_support: 1,
            date_key: String::new(),
        });
    }
    rank_granted_candidates(memory, candidates, permitted)
        .into_iter()
        .map(|candidate| candidate.canonical_id)
        .collect()
}

fn fact_involves_entity(memory: &Memory, fact: &Fact, entity: &EntityId) -> bool {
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

trait CanonId {
    fn canon_id(&self, id: &EntityId) -> EntityId;
}

impl CanonId for Registry {
    fn canon_id(&self, id: &EntityId) -> EntityId {
        self.get(id)
            .map(|entity| entity.id.clone())
            .unwrap_or_else(|| id.clone())
    }
}

#[cfg(test)]
#[test]
fn fusion_ranks_corroboration() {
    assert!(rrf(Some(2), Some(2)) > rrf(Some(1), None));
    assert_eq!(rrf(None, None), 0.);
}
