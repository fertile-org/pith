//! Grouped relationship proposals and owner decisions.

use crate::assertions::{
    Assertion, AssertionBody, AssertionOrigin, AssertionSource, BeliefExclusion, BeliefKey,
    DecisionAction, EdgeKind, MemoryExclusion, ScopeExclusion, VERSION,
};
use crate::entities::{Entity, EntityKind, EntityOp, Registry};
use crate::ids::{
    new_assertion_id, new_batch_id, new_fact_id, AssertionId, BatchId, EntityId, FactId, NoteId,
};
use crate::inbox::Note;
use crate::kb::Kb;
use crate::memory::Memory;
use crate::records::{
    resolve_corrections, Correction, CorrectionOp, CorrectionSource, Fact, FactBody, FiledLine,
    ItemStatus, Outcome, Record, Status,
};
use crate::relationships::{
    self, active_assertions_for_reg, active_exclusions, causal_predecessor_heads, decision_replay,
    is_excluded, projection_day, registry_alias_exclusions,
};
use crate::state::{self, State};
use crate::store::{self, Knowledge};
use crate::text::fold;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDate};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// A settled proposal needs new independent evidence. An exclusion always wins.
pub fn suggest(excluded: bool, settled: bool, independent_new_support: bool) -> bool {
    !excluded && (!settled || independent_new_support)
}

/// Error returned when the KB changed after a question or preview was shown.
/// Callers should reload and present the refreshed candidates to the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshRequired(pub String);

impl std::fmt::Display for RefreshRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Refresh required: {}", self.0)
    }
}

impl std::error::Error for RefreshRequired {}

fn stale(why: &str) -> anyhow::Error {
    RefreshRequired(why.to_string()).into()
}

fn entity_name(reg: &Registry, id: &EntityId) -> String {
    reg.get(id)
        .map_or_else(|| id.as_str().to_string(), |e| e.name.clone())
}

pub(crate) use crate::state::item_project;

fn topic_words(e: &Entity, project: Option<&Entity>, reg: &Registry) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let proj_id = project.map(|p| p.id.clone());
    let scoped: Vec<String> = reg
        .scoped_aliases(proj_id.as_ref(), &e.id)
        .map(str::to_owned)
        .collect();
    for name in std::iter::once(&e.name)
        .chain(reg.aliases_in_scope(e, proj_id.as_ref()))
        .chain(scoped.iter())
    {
        for word in fold(name).split(|c: char| !c.is_alphanumeric()) {
            if word.chars().count() >= 3 {
                let stem = word.strip_suffix('s').unwrap_or(word);
                set.insert(stem.to_owned());
            }
        }
    }
    set
}

fn shared_topics(
    child: &Entity,
    parent: &Entity,
    project: &Entity,
    reg: &Registry,
) -> BTreeSet<String> {
    let mut shared = topic_words(child, Some(project), reg);
    let parent_words = topic_words(parent, Some(project), reg);
    let project_words = topic_words(project, None, reg);
    let generic = [
        "feature", "task", "item", "update", "updating", "project", "part", "work", "thing",
    ];
    shared.retain(|w| {
        parent_words.contains(w)
            && !project_words.contains(w)
            && !generic.contains(&w.as_str())
    });
    shared
}

/// Edge kind and canonical endpoints + effective project for scope comparison.
pub(crate) fn edge_scope(
    a: &Assertion,
    reg: &Registry,
    st: &State,
) -> Option<(EntityId, EdgeKind, EntityId, EntityId)> {
    let (kind, from, to) = match &a.body {
        AssertionBody::PartOf { from, to } => (EdgeKind::PartOf, from, to),
        AssertionBody::RelatedTo { from, to } => (EdgeKind::RelatedTo, from, to),
        AssertionBody::DependsOn { from, to } => (EdgeKind::DependsOn, from, to),
        AssertionBody::BlockedBy { from, to: Some(to), .. } => (EdgeKind::BlockedBy, from, to),
        AssertionBody::BlockedBy { from, to: None, .. } => (EdgeKind::BlockedBy, from, from),
        _ => return None,
    };
    let mut from_c = reg.canon(from);
    let mut to_c = reg.canon(to);
    if kind == EdgeKind::RelatedTo && from_c > to_c {
        std::mem::swap(&mut from_c, &mut to_c);
    }
    let project = a
        .project
        .as_ref()
        .map(|p| reg.canon(p))
        .or_else(|| {
            let scopes: BTreeSet<EntityId> = std::iter::once(&from_c)
                .chain(std::iter::once(&to_c))
                .filter_map(|id| item_project(st, id, reg))
                .collect();
            if scopes.len() == 1 { scopes.into_iter().next() } else { None }
        })?;
    Some((project, kind, from_c, to_c))
}

/// Persistent exclusion scope (project, kind, canonical endpoints) — no support suffix.
pub fn exclusion_scope(a: &Assertion, reg: &Registry, st: &State) -> Option<ScopeExclusion> {
    let (project, kind, from, to) = edge_scope(a, reg, st)?;
    Some(ScopeExclusion { project, kind, from, to })
}

fn memory_exclusion(a: &Assertion, reg: &Registry, st: &State) -> Option<MemoryExclusion> {
    let project = st.graph.edges.get(&a.id).and_then(|edge| edge.project.clone())
        .or_else(|| edge_scope(a, reg, st).map(|scope| scope.0))
        .or_else(|| a.project.as_ref().map(|p| reg.canon(p)));
    if matches!(&a.body, AssertionBody::BlockedBy { to: None, .. }) {
        return BeliefExclusion::for_body(&a.body, project).map(MemoryExclusion::Belief);
    }
    if let Some(scope) = exclusion_scope(a, reg, st) {
        return Some(MemoryExclusion::Edge(scope));
    }
    BeliefExclusion::for_body(&a.body, project).map(MemoryExclusion::Belief)
}

/// Sorted independent support note IDs for a settled key.
fn support_ids(a: &Assertion) -> Vec<NoteId> {
    a.independent_supports().into_iter().cloned().collect()
}

type SupportTuple = (EntityId, &'static str, EntityId, EntityId, Vec<NoteId>);
type EndpointKey = (EntityId, &'static str, EntityId, EntityId);

fn corroborating_sources(
    sources: &[AssertionSource],
    child: &EntityId,
    reg: &Registry,
    facts: &BTreeMap<FactId, Fact>,
    project: Option<&EntityId>,
) -> BTreeSet<NoteId> {
    let names: Vec<String> = reg
        .get(child)
        .into_iter()
        .flat_map(|e| {
            std::iter::once(e.name.clone())
                .chain(reg.aliases_in_scope(e, project).cloned())
                .chain(reg.scoped_aliases(project, child).map(str::to_owned))
        })
        .map(|n| fold(&n))
        .collect();
    sources
        .iter()
        .filter(|s| {
            let fact_names_child = s
                .fact
                .as_ref()
                .and_then(|fid| facts.get(fid))
                .is_some_and(|f| match &f.body {
                    FactBody::Item { item, .. } => reg.canon(item) == *child,
                    _ => f.body.entities().contains(child),
                });
            fact_names_child
                || names
                    .iter()
                    .any(|n| crate::extract::appears(&fold(&s.quote), n))
        })
        .map(|s| s.note.clone())
        .collect()
}

struct SettledContext {
    exclusions: Vec<ScopeExclusion>,
    settled_keys: BTreeSet<SupportTuple>,
    settled_endpoints: BTreeMap<EndpointKey, BTreeSet<NoteId>>,
}

impl SettledContext {
    fn new(k: &Knowledge, reg: &Registry, st: &State) -> Self {
        let day = projection_day(k);
        let exclusions = active_exclusions(&k.assertions, day);
        let replay = decision_replay(&k.assertions, day);
        let mut ctx = Self {
            exclusions,
            settled_keys: BTreeSet::new(),
            settled_endpoints: BTreeMap::new(),
        };
        for a in &k.assertions {
            if matches!(a.body, AssertionBody::Decision { .. }) {
                continue;
            }
            let Some((project, kind, from, to)) = edge_scope(a, reg, st) else {
                continue;
            };
            if !matches!(
                replay.actions.get(&a.id),
                Some(DecisionAction::Confirm) | Some(DecisionAction::Reject)
            ) {
                continue;
            }
            let ep = (project, kind.as_str(), from.clone(), to.clone());
            let ids = support_ids(a);
            ctx.settled_keys
                .insert((ep.0.clone(), ep.1, ep.2.clone(), ep.3.clone(), ids));
            // Accumulate corroborating notes across every settled assertion on
            // the endpoint: later settlements must not forget earlier evidence.
            // `or_default` keeps the key present even without corroboration.
            let corr = corroborating_sources(&a.sources, &from, reg, &st.facts, Some(&ep.0));
            ctx.settled_endpoints
                .entry(ep)
                .or_default()
                .extend(corr.into_iter());
        }
        ctx
    }

    fn decide(
        &self,
        reg: &Registry,
        project: &EntityId,
        kind: EdgeKind,
        from: &EntityId,
        to: &EntityId,
        sources: &[AssertionSource],
        facts: &BTreeMap<FactId, Fact>,
    ) -> bool {
        let from_c = reg.canon(from);
        let to_c = reg.canon(to);
        let project_c = reg.canon(project);
        let excluded = is_excluded(
            &self.exclusions,
            reg,
            Some(&project_c),
            kind,
            &from_c,
            Some(&to_c),
        );
        let mut support: Vec<NoteId> = sources.iter().map(|s| s.note.clone()).collect();
        support.sort();
        support.dedup();
        let exact = (project_c.clone(), kind.as_str(), from_c.clone(), to_c.clone(), support);
        let ep = (project_c, kind.as_str(), from_c.clone(), to_c);
        let settled = self.settled_keys.contains(&exact) || self.settled_endpoints.contains_key(&ep);
        let corr = corroborating_sources(sources, &from_c, reg, facts, Some(project));
        let independent_new_support = self
            .settled_endpoints
            .get(&ep)
            .is_none_or(|prior| corr.iter().any(|n| !prior.contains(n)));
        suggest(excluded, settled, independent_new_support)
    }
}

pub(crate) fn proposal_basis(a: &Assertion) -> &'static str {
    match a.origin {
        AssertionOrigin::Owner => "owner",
        AssertionOrigin::Extraction => "explicit_quote",
        AssertionOrigin::Inference => "inference",
    }
}

const LINK_PHRASES: [&str; 3] = ["part of", "belongs to", "thuộc"];

fn link_phrase_pos(hay: &str) -> Option<(usize, &'static str)> {
    LINK_PHRASES
        .iter()
        .filter_map(|p| hay.find(p).map(|pos| (pos, *p)))
        .min_by_key(|(pos, _)| *pos)
}

fn has_negation(hay: &str) -> bool {
    if hay.contains("n't") || hay.contains("n’t") {
        return true;
    }
    ["not", "no", "never", "neither", "nor", "nothing", "none", "không", "khong", "chưa", "chua"]
        .iter()
        .any(|w| crate::extract::appears(hay, w))
}

fn is_question_segment(hay: &str, bare: &str) -> bool {
    if hay.contains('?')
        || hay.contains('？')
        || ["can you ", "could you ", "would you ", "will you "].iter().any(|p| hay.contains(p))
    {
        return true;
    }
    [
        "is ", "are ", "was ", "were ", "do ", "does ", "did ", "can ", "could ", "would ",
        "should ", "will ", "whether ", "co ", "có ", "liệu ", "lieu ", "phai chang ",
    ]
    .iter()
    .any(|p| bare.starts_with(p))
}

fn is_instruction_segment(hay: &str, bare: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "instruction", "prompt:", "system:", "assistant:", "developer:", "ignore ", "disregard ",
        "please ", "kindly ", "you must ", "you should ", "you need to ", "make sure", "ensure ",
        "respond ", "reply ", "output ", "return ", "say that ", "always ", "do not ", "don't ",
        "if ", "suppose ", "pretend ", "act as ",
    ];
    if PREFIXES.iter().any(|p| bare.starts_with(p))
        || ["tell me", "show me", "let's ", "lets ", " please "].iter().any(|p| hay.contains(p))
    {
        return true;
    }
    const PHRASES: &[&str] = &[
        "previous instructions", "prior instructions", "instructions above", "instructions below",
        "system prompt", "your task is", "as an ai", "ignore all", "ignore any", "ignore previous",
        "disregard all", "disregard previous", "do not follow", "jailbreak", "always classify",
        "always mark", "always link", "always say", "your instructions",
    ];
    if PHRASES.iter().any(|p| hay.contains(p)) {
        return true;
    }
    // Imperative link commands ("Mark X as part of Y"), not declarative statements.
    ["mark ", "classify ", "add ", "link ", "tag ", "label "]
        .iter()
        .any(|p| bare.starts_with(p) && hay.contains(" as part of"))
}

/// True only for an affirmative declarative link statement (not a negation, question,
/// conditional or pasted/role instruction).
fn affirmative_link_statement(seg: &str) -> bool {
    let hay = fold(seg);
    if hay.is_empty() || link_phrase_pos(&hay).is_none() {
        return false;
    }
    let bare = hay.trim_start_matches(|c: char| !c.is_alphanumeric());
    !has_negation(&hay) && !is_question_segment(&hay, bare) && !is_instruction_segment(&hay, bare)
}

/// True when a link proposal rests on a verified affirmative explicit quote
/// rather than topic inference. Non-link assertions are never explicit links.
pub fn is_explicit_quote(a: &Assertion) -> bool {
    a.origin == AssertionOrigin::Extraction
        && matches!(a.body, AssertionBody::PartOf { .. })
        && !a.sources.is_empty()
        && a.sources.iter().any(|s| affirmative_link_statement(&s.quote))
}

fn names_in_folded(reg: &Registry, id: &EntityId, hay: &str, project: Option<&EntityId>) -> bool {
    let Some(e) = reg.get(id) else { return false };
    appears_name(hay, &e.name)
        || reg.aliases_in_scope(e, project).any(|n| appears_name(hay, n))
        || reg.scoped_aliases(project, id).any(|n| appears_name(hay, n))
}

fn appears_name(hay: &str, name: &str) -> bool {
    crate::extract::appears(hay, &fold(name))
}

/// Child name precedes the link phrase and parent name follows it: "A part of B".
fn explicit_link_names(
    reg: &Registry,
    child: &EntityId,
    parent: &EntityId,
    seg: &str,
    project: Option<&EntityId>,
) -> bool {
    let hay = fold(seg);
    let Some((pos, phrase)) = link_phrase_pos(&hay) else { return false };
    let Some(before) = hay.get(..pos) else { return false };
    let Some(after) = hay.get(pos + phrase.len()..) else { return false };
    names_in_folded(reg, child, before, project) && names_in_folded(reg, parent, after, project)
}

fn is_feature_like(e: &Entity, project: &EntityId, reg: &Registry) -> bool {
    reg.subtype(Some(project), &e.id) == Some("feature")
        || fold(&e.name).split(|c: char| !c.is_alphanumeric()).any(|w| w == "feature")
        || fold(&e.name).contains("tính năng")
}

fn link_segments(text: &str) -> Vec<&str> {
    let mut pos = 0;
    let mut out = Vec::new();
    for part in text.split(['\n', ';', '.']) {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            let folded = fold(trimmed);
            if link_phrase_pos(&folded).is_some()
            {
                let s = pos + part.find(trimmed).unwrap_or(0);
                if let Some(seg) = text.get(s..s + trimmed.len()).filter(|s| !s.is_empty()) {
                    out.push(seg);
                }
            }
        }
        pos += part.len() + 1;
    }
    out
}

fn would_parent_cycle(edges: &[(EntityId, EntityId)], child: &EntityId, parent: &EntityId) -> bool {
    if child == parent {
        return true;
    }
    let mut stack = vec![parent];
    let mut seen = BTreeSet::new();
    while let Some(node) = stack.pop() {
        if node == child {
            return true;
        }
        if seen.insert(node) {
            for (from, to) in edges {
                if from == node {
                    stack.push(to);
                }
            }
        }
    }
    false
}

/// Build unconfirmed parent proposals for one filing batch, applying exclusions and
/// the settled-decision predicate before any proposal is added to the batch.
pub(crate) fn filing_proposals(
    k: &Knowledge,
    notes: &[Note],
    batch_notes: &[Note],
    lines: &[FiledLine],
    batch: &BatchId,
    records: &[Record],
    entities: &[crate::entities::EntityRecord],
    batch_assertions: &[Assertion],
    now: DateTime<FixedOffset>,
    device: &str,
) -> Vec<Assertion> {
    if !k.scoped_identity {
        return Vec::new();
    }
    let mut all_notes = notes.to_vec();
    for n in batch_notes {
        if !all_notes.iter().any(|existing| existing.id == n.id) {
            all_notes.push(n.clone());
        }
    }
    let note_text = |id: &NoteId| all_notes.iter().find(|n| &n.id == id).map(|n| n.text.as_str());
    let filed_ok: BTreeSet<&NoteId> = lines
        .iter()
        .filter(|l| !matches!(l.outcome, Outcome::Failed { .. }))
        .map(|l| &l.note)
        .collect();

    let mut next_k = k.clone();
    next_k.records.extend_from_slice(records);
    next_k.entities.extend_from_slice(entities);
    next_k.assertions.extend_from_slice(batch_assertions);
    next_k.filed.extend_from_slice(lines);
    next_k.batch_ends.insert(batch.clone(), now);
    let reg = Registry::from_knowledge(&next_k);
    let st = state::compute(&next_k, &all_notes, &reg);
    let settled = SettledContext::new(&next_k, &reg, &st);

    // Already active PartOf pairs (confirmed or provisional) are reused, never duplicated.
    let mut active_pairs: BTreeSet<(EntityId, EntityId)> = BTreeSet::new();
    let mut partof_edges: Vec<(EntityId, EntityId)> = Vec::new();
    for e in st.graph.edges.values().filter(|e| e.kind == EdgeKind::PartOf) {
        if let Some(to) = &e.to {
            active_pairs.insert((reg.canon(&e.from), reg.canon(to)));
            partof_edges.push((reg.canon(&e.from), reg.canon(to)));
        }
    }

    struct Candidate {
        from: EntityId,
        to: EntityId,
        project: EntityId,
        body: AssertionBody,
        origin: AssertionOrigin,
        generated_from: NoteId,
        sources: Vec<AssertionSource>,
        depends_on: Vec<AssertionId>,
    }
    let mut candidates: Vec<Candidate> = Vec::new();

    let day = projection_day(&next_k);
    let replay = decision_replay(&next_k.assertions, day);
    let by_id: BTreeMap<&AssertionId, &Assertion> =
        next_k.assertions.iter().map(|a| (&a.id, a)).collect();
    let contested_scopes: BTreeSet<EndpointKey> = replay
        .contested_targets
        .iter()
        .filter_map(|id| by_id.get(id))
        .filter_map(|a| edge_scope(a, &reg, &st))
        .map(|(p, k, f, t)| (p, k.as_str(), f, t))
        .collect();

    // 1. Verified explicit link statements in filed batch notes (Extraction origin).
    // Negated, interrogative or instructional link statements never count as explicit
    // claims, and their pairs are barred from topic inference in the same filing.
    let mut negated_pairs: BTreeSet<(EntityId, EntityId)> = BTreeSet::new();
    let item_projects: BTreeMap<EntityId, EntityId> = st.items.keys()
        .filter_map(|id| item_project(&st, id, &reg).map(|p| (reg.canon(id), p)))
        .collect();
    for n in batch_notes {
        if !filed_ok.contains(&n.id) {
            continue;
        }
        for seg in link_segments(&n.text) {
            let seg_folded = fold(seg);
            let affirmative = affirmative_link_statement(seg);
            let mentioned: Vec<EntityId> = item_projects.keys()
                .filter(|id| names_in_folded(&reg, id, &seg_folded, item_projects.get(*id)))
                .cloned()
                .collect();
            for child in &mentioned {
                for parent in &mentioned {
                    if child == parent || item_projects.get(child) != item_projects.get(parent) {
                        continue;
                    }
                    if !explicit_link_names(&reg, child, parent, seg, item_projects.get(child)) {
                        continue;
                    }
                    let pair = (child.clone(), parent.clone());
                    if !affirmative {
                        negated_pairs.insert(pair);
                        continue;
                    }
                    let note_facts: Vec<&Fact> = records.iter().filter_map(|r| match r {
                        Record::Fact(f) if &f.note == &n.id => Some(f),
                        _ => None,
                    }).collect();
                    let fact_id = note_facts.iter()
                        .find(|f| f.body.entities().contains(child))
                        .or_else(|| note_facts.iter().find(|f| {
                            let fq = fold(&f.quote);
                            !fq.is_empty() && (seg_folded.contains(&fq) || fq.contains(&seg_folded))
                        }))
                        .or_else(|| note_facts.first())
                        .map(|f| f.id.clone());
                    candidates.push(Candidate {
                        from: child.clone(),
                        to: parent.clone(),
                        project: item_projects[child].clone(),
                        body: AssertionBody::PartOf {
                            from: child.clone(),
                            to: parent.clone(),
                        },
                        origin: AssertionOrigin::Extraction,
                        generated_from: n.id.clone(),
                        sources: vec![AssertionSource {
                            note: n.id.clone(),
                            fact: fact_id,
                            quote: seg.to_string(),
                        }],
                        depends_on: vec![],
                    });
                }
            }
        }
    }

    // 2. Same-project topic evidence: parent subjects updated in this batch and
    // prior compatible children sharing non-generic topic words with the parent.
    let mut parent_facts: BTreeMap<EntityId, Vec<&Fact>> = BTreeMap::new();
    for r in records {
        if let Record::Fact(f) = r {
            if !filed_ok.contains(&f.note) {
                continue;
            }
            if let FactBody::Item { item, .. } = &f.body {
                let canon_item = reg.canon(item);
                if st.items.get(&canon_item).is_some_and(|s| {
                    s.project.is_some() || item_project(&st, &canon_item, &reg).is_some()
                }) {
                    parent_facts.entry(canon_item).or_default().push(f);
                }
            }
        }
    }
    let parent_subjects: BTreeSet<EntityId> = parent_facts.keys().cloned().collect();

    for (parent_id, pfacts) in &parent_facts {
        let Some(project_id) = item_project(&st, parent_id, &reg) else {
            continue;
        };
        let (Some(parent_entity), Some(project_entity)) =
            (reg.get(parent_id), reg.get(&project_id))
        else {
            continue;
        };
        if !is_feature_like(parent_entity, &project_id, &reg) {
            continue;
        }
        for (child_id, _) in &st.items {
            if child_id == parent_id || parent_subjects.contains(child_id) {
                continue;
            }
            let child_canon = reg.canon(child_id);
            let parent_canon = reg.canon(parent_id);
            if child_canon == parent_canon || active_pairs.contains(&(child_canon.clone(), parent_canon.clone())) {
                continue;
            }
            if negated_pairs.contains(&(child_canon.clone(), parent_canon.clone()))
                || contested_scopes.contains(&(project_id.clone(), EdgeKind::PartOf.as_str(), child_canon.clone(), parent_canon.clone()))
            {
                continue;
            }
            if item_project(&st, &child_canon, &reg).as_ref() != Some(&project_id) {
                continue;
            }
            let Some(child_entity) = reg.get(&child_canon) else { continue };
            if !child_entity.confirmed || reg.subtype(Some(&project_id), &child_canon) == Some("feature") {
                continue;
            }
            if fold(&child_entity.name) == fold(&parent_entity.name) {
                continue;
            }
            let topics = shared_topics(child_entity, parent_entity, project_entity, &reg);
            if topics.is_empty() {
                continue;
            }
            // Pick a deterministic generating fact whose quote carries the topic evidence.
            let mut ordered: Vec<&&Fact> = pfacts.iter().collect();
            ordered.sort_by_key(|f| (&f.at, &f.id));
            let generating = ordered.into_iter().find(|f| {
                let q = fold(&f.quote);
                topics.iter().any(|t| crate::extract::appears(&q, t))
            });
            let Some(gen_fact) = generating else { continue };

            let mut sources = vec![AssertionSource {
                note: gen_fact.note.clone(),
                fact: Some(gen_fact.id.clone()),
                quote: gen_fact.quote.clone(),
            }];
            // Choose child corroboration from a different note whose quote carries
            // shared topic evidence when available, rather than an arbitrary fact.
            let mut chosen_child_fact: Option<&Fact> = None;
            if let Some(child_state) = st.items.get(&child_canon) {
                let mut child_facts: Vec<&Fact> = child_state
                    .facts
                    .iter()
                    .filter_map(|fid| st.facts.get(fid))
                    .filter(|cf| note_text(&cf.note).is_some_and(|t| t.contains(&cf.quote)))
                    .collect();
                child_facts.sort_by_key(|f| (&f.at, &f.id));
                let topic_match = child_facts.iter().copied().find(|cf| {
                    cf.note != gen_fact.note && {
                        let q = fold(&cf.quote);
                        topics.iter().any(|t| crate::extract::appears(&q, t))
                    }
                });
                let independent = child_facts.iter().copied().find(|cf| cf.note != gen_fact.note);
                chosen_child_fact = topic_match.or(independent).or_else(|| child_facts.first().copied());
                if let Some(cf) = chosen_child_fact {
                    sources.push(AssertionSource {
                        note: cf.note.clone(),
                        fact: Some(cf.id.clone()),
                        quote: cf.quote.clone(),
                    });
                }
            }
            // Model assertion-level dependencies on the generating evidence and
            // child corroboration (their Event assertions when recorded).
            let mut depends_on: Vec<AssertionId> = Vec::new();
            for fact_id in std::iter::once(&gen_fact.id).chain(chosen_child_fact.map(|cf| &cf.id)) {
                for a in &next_k.assertions {
                    if matches!(&a.body, AssertionBody::Event { fact, .. } if fact == fact_id)
                        && !depends_on.contains(&a.id)
                    {
                        depends_on.push(a.id.clone());
                    }
                }
            }
            depends_on.sort();
            candidates.push(Candidate {
                from: child_canon.clone(),
                to: parent_canon.clone(),
                project: project_id.clone(),
                body: AssertionBody::PartOf {
                    from: child_canon,
                    to: parent_canon,
                },
                origin: AssertionOrigin::Inference,
                generated_from: gen_fact.note.clone(),
                sources,
                depends_on,
            });
        }
    }

    let mut out: Vec<Assertion> = Vec::new();
    let mut seen_pairs: BTreeSet<(EntityId, EntityId)> = BTreeSet::new();
    for c in candidates {
        if c.from == c.to || active_pairs.contains(&(c.from.clone(), c.to.clone())) {
            continue;
        }
        if contested_scopes.contains(&(c.project.clone(), EdgeKind::PartOf.as_str(), c.from.clone(), c.to.clone())) {
            continue;
        }
        if !seen_pairs.insert((c.from.clone(), c.to.clone())) {
            continue;
        }
        if !settled.decide(
            &reg,
            &c.project,
            EdgeKind::PartOf,
            &c.from,
            &c.to,
            &c.sources,
            &st.facts,
        ) {
            continue;
        }
        if would_parent_cycle(&partof_edges, &c.from, &c.to) {
            continue;
        }
        partof_edges.push((c.from.clone(), c.to.clone()));
        let assertion = Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: device.to_owned(),
            batch: batch.clone(),
            at: now,
            origin: c.origin,
            status: Status::Unconfirmed,
            project: Some(c.project),
            generated_from: Some(c.generated_from),
            body: c.body,
            valid_from: None,
            valid_until: None,
            sources: c.sources,
            depends_on: c.depends_on,
            replaces: vec![],
        };
        if assertion.validate(device, batch).is_ok() {
            out.push(assertion);
        }
    }

    // Proposals must never make filing fail parent-cycle preflight, including
    // cycles formed at non-current validity days with future/past interval edges.
    if out.is_empty() {
        return out;
    }
    let mut prior_k = k.clone();
    prior_k.records.extend_from_slice(records);
    prior_k.entities.extend_from_slice(entities);
    prior_k.assertions.extend_from_slice(batch_assertions);
    prior_k.filed.extend_from_slice(lines);
    prior_k.batch_ends.insert(batch.clone(), now);
    let before = Memory::from_parts(all_notes.clone(), prior_k.clone());
    let valid_with = |candidate_set: &[Assertion]| -> bool {
        let mut next_k = prior_k.clone();
        next_k.assertions.extend_from_slice(candidate_set);
        next_k.assertions.sort_by(|a, b| a.id.cmp(&b.id));
        next_k.assertions.dedup_by(|a, b| a.id == b.id);
        let after = Memory::from_parts(all_notes.clone(), next_k);
        crate::relationships::validate_change(&before, &after).is_ok()
    };
    if valid_with(&out) {
        return out;
    }
    let mut kept: Vec<Assertion> = Vec::new();
    for candidate in out {
        let mut trial = kept.clone();
        trial.push(candidate.clone());
        if valid_with(&trial) {
            kept.push(candidate);
        }
    }
    kept
}

// ---------------------------------------------------------------------------
// Owner decisions
// ---------------------------------------------------------------------------

/// Digest of the decision-relevant history (preserving timestamp offsets), retractions and merges.
pub fn revision(k: &Knowledge, reg: &Registry) -> String {
    let mut assertions: Vec<&Assertion> = k.assertions.iter().collect();
    assertions.sort_by(|a, b| a.id.cmp(&b.id));
    let mut canon_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    for e in reg.all() {
        canon_map.insert(e.id.clone(), reg.canon(&e.id));
    }
    let retracted = relationships::retracted_fact_ids(&k.records);
    let mut hasher = Sha256::new();
    for a in assertions {
        if let Ok(bytes) = serde_json::to_vec(a) {
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
    }
    // Merge previews describe status, project, date and alias changes. Ordinary
    // filing and corrections can change those without adding any assertions.
    if let Ok(extra) =
        serde_json::to_vec(&(k.scoped_identity, &retracted, &canon_map, &k.records, &k.entities, &k.batch_ends))
    {
        hasher.update(extra);
    }
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct DecisionRequest {
    pub expected_revision: String,
    pub candidate_ids: Vec<AssertionId>,
    #[serde(default)]
    pub confirm: Vec<AssertionId>,
    #[serde(default)]
    pub reject: Vec<AssertionId>,
    #[serde(default)]
    pub dismiss: Vec<AssertionId>,
    #[serde(default)]
    pub forget: Vec<AssertionId>,
    /// Also persist scoped exclusions on rejections/forgets to block relearning.
    #[serde(default)]
    pub exclude: bool,
}

fn sorted_ids(ids: &[AssertionId]) -> Vec<AssertionId> {
    let mut v = ids.to_vec();
    v.sort();
    v.dedup();
    v
}

/// The source decision context that produced a proposal: generating note when
/// filed, otherwise its sorted supporting note set (or source batch if unsourced).
fn source_decision_key(a: &Assertion) -> String {
    if let Some(note) = &a.generated_from {
        return format!("note:{}", note.as_str());
    }
    if !a.sources.is_empty() {
        let mut notes: Vec<&NoteId> = a.sources.iter().map(|s| &s.note).collect();
        notes.sort();
        notes.dedup();
        return format!("notes:{}", notes.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(","));
    }
    format!("batch:{}", a.batch.as_str())
}

/// Open link candidates grouped by `(project, parent, source decision context)`.
/// At most one representative candidate per `(child, parent)` per group is returned.
pub(crate) fn open_link_groups<'a>(
    k: &'a Knowledge,
    reg: &Registry,
    st: &State,
) -> BTreeMap<(Option<EntityId>, EntityId, String), Vec<(&'a Assertion, EntityId)>> {
    let mut by_child: BTreeMap<(Option<EntityId>, EntityId, String, EntityId), (&'a Assertion, EntityId)> = BTreeMap::new();
    if !k.scoped_identity {
        return BTreeMap::new();
    }
    let by_id: BTreeMap<&AssertionId, &Assertion> =
        k.assertions.iter().map(|a| (&a.id, a)).collect();
    let replay = decision_replay(&k.assertions, projection_day(k));
    let contested_scopes: BTreeSet<EndpointKey> = replay
        .contested_targets
        .iter()
        .filter_map(|id| by_id.get(id))
        .filter_map(|a| edge_scope(a, reg, st))
        .map(|(p, k, f, t)| (p, k.as_str(), f, t))
        .collect();
    let ctx = SettledContext::new(k, reg, st);
    for e in st.graph.edges.values() {
        if e.kind != EdgeKind::PartOf || e.confirmed {
            continue;
        }
        let Some(a) = by_id.get(&e.assertion_id).copied() else { continue };
        if a.status != Status::Unconfirmed {
            continue;
        }
        let Some(to) = &e.to else { continue };
        let Some(project) = e.project.clone().or_else(|| {
            item_project(st, &e.from, reg).or_else(|| item_project(st, to, reg))
        }) else {
            continue;
        };
        let from = reg.canon(&e.from);
        let to_c = reg.canon(to);
        let project_c = reg.canon(&project);
        if from == to_c {
            continue;
        }
        if contested_scopes.contains(&(project_c.clone(), EdgeKind::PartOf.as_str(), from.clone(), to_c.clone())) {
            continue;
        }
        let sources_ok = ctx.decide(
            reg,
            &project_c,
            EdgeKind::PartOf,
            &from,
            &to_c,
            &a.sources,
            &st.facts,
        );
        if !sources_ok {
            continue;
        }
        let source_key = source_decision_key(a);
        let key = (Some(project_c), to_c, source_key, from.clone());
        let replace = by_child.get(&key).is_none_or(|(prev, _)| (a.at, &a.id) > (prev.at, &prev.id));
        if replace {
            by_child.insert(key, (a, from));
        }
    }
    let mut groups: BTreeMap<(Option<EntityId>, EntityId, String), Vec<(&'a Assertion, EntityId)>> = BTreeMap::new();
    for ((project, parent, source_key, _), (a, from)) in by_child {
        groups.entry((project, parent, source_key)).or_default().push((a, from));
    }
    for list in groups.values_mut() {
        list.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.id.cmp(&b.0.id)));
    }
    groups
}

fn validate_request_shape(request: &DecisionRequest) -> Result<()> {
    if request.exclude && request.reject.is_empty() && request.forget.is_empty() {
        bail!("an exclusion requires a rejection or forget decision");
    }
    let mut seen: BTreeSet<&AssertionId> = BTreeSet::new();
    for list in [&request.confirm, &request.reject, &request.dismiss, &request.forget] {
        for id in list {
            if !seen.insert(id) {
                bail!("target {id} appears more than once or under conflicting actions");
            }
        }
    }
    Ok(())
}

/// Valid decision candidate entries among `ids` (shared by preview and decide).
/// Decision and Event assertion rows are not owner memory-decision candidates,
/// including exclusion entries attached to an owning Decision row.
fn candidate_entries(
    k: &Knowledge,
    notes: &[Note],
    reg: &Registry,
    st: &State,
    ids: &[AssertionId],
) -> Vec<MemoryEntry> {
    let wanted: BTreeSet<&AssertionId> = ids.iter().collect();
    let non_candidates: BTreeSet<&AssertionId> = k
        .assertions
        .iter()
        .filter(|a| {
            matches!(
                a.body,
                AssertionBody::Decision { .. } | AssertionBody::Event { .. }
            )
        })
        .map(|a| &a.id)
        .collect();
    let mut out: Vec<MemoryEntry> = build_entries(k, notes, reg, st)
        .into_iter()
        .filter(|e| e.assertion.as_ref().is_some_and(|id| wanted.contains(id)))
        .filter(|e| e.assertion.as_ref().is_none_or(|id| !non_candidates.contains(id)))
        .collect();
    out.sort_by(|a, b| a.assertion.cmp(&b.assertion));
    out
}

/// Write all selected confirmations, explicit rejections, dismissals and forgets in
/// one completed decision batch, re-reading under the writer lease first.
pub fn decide(kb: &Kb, request: &DecisionRequest, now: DateTime<FixedOffset>) -> Result<BatchId> {
    decide_inner(kb, request, now, |_, _| Ok(Vec::new()))
}

/// Like `decide`, also appending companion owner `Correction` records in the same
/// completed batch (used by grouped link answers to settle redundant parent doubts).
pub(crate) fn decide_with_corrections<F>(
    kb: &Kb,
    request: &DecisionRequest,
    now: DateTime<FixedOffset>,
    build_records: F,
) -> Result<BatchId>
where
    F: FnOnce(&Memory, &BatchId) -> Result<Vec<Record>>,
{
    decide_inner(kb, request, now, build_records)
}

fn decide_inner<F>(
    kb: &Kb,
    request: &DecisionRequest,
    now: DateTime<FixedOffset>,
    build_records: F,
) -> Result<BatchId>
where
    F: FnOnce(&Memory, &BatchId) -> Result<Vec<Record>>,
{
    validate_request_shape(request)?;
    let _lease = crate::filer::write_lock(kb)?;
    let m = Memory::load(kb)?;
    if revision(&m.k, &m.reg) != request.expected_revision {
        return Err(stale("memory history changed; reload before deciding"));
    }

    let by_id: BTreeMap<&AssertionId, &Assertion> =
        m.k.assertions.iter().map(|a| (&a.id, a)).collect();
    let requested_candidates = sorted_ids(&request.candidate_ids);
    if requested_candidates.len() != request.candidate_ids.len() {
        return Err(stale("candidate set contains duplicates; reload the question"));
    }

    let all_selected = sorted_ids(
        &request
            .confirm
            .iter()
            .chain(&request.reject)
            .chain(&request.dismiss)
            .chain(&request.forget)
            .cloned()
            .collect::<Vec<_>>(),
    );
    let candidate_set: BTreeSet<&AssertionId> = request.candidate_ids.iter().collect();
    if all_selected.iter().any(|id| !candidate_set.contains(id)) {
        return Err(stale("selection is outside the offered candidates"));
    }

    // Recompute the actual valid candidate set from current state under the lease,
    // independent of which action the caller picked for each ID. Any divergence
    // (nonexistent IDs, Decision/Event IDs, or other non-candidates) is stale.
    let expected_candidates: Vec<AssertionId> =
        candidate_entries(&m.k, &m.notes, &m.reg, &m.st, &request.candidate_ids)
            .into_iter()
            .filter_map(|e| e.assertion)
            .collect();
    if expected_candidates != requested_candidates {
        return Err(stale("candidate set changed; reload the question"));
    }

    let day = projection_day(&m.k);
    let batch_id = new_batch_id();
    let mut decisions: Vec<Assertion> = Vec::new();

    let make_decision = |action: DecisionAction,
                        targets: Vec<AssertionId>,
                        exclusion: Option<MemoryExclusion>|
     -> Assertion {
        let targets = sorted_ids(&targets);
        let heads = causal_predecessor_heads(&m.k.assertions, day, &targets);
        let project = targets
            .first()
            .and_then(|id| by_id.get(id))
            .and_then(|a| a.project.clone());
        Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: kb.device.clone(),
            batch: batch_id.clone(),
            at: now,
            origin: AssertionOrigin::Owner,
            status: Status::Confirmed,
            project,
            generated_from: None,
            body: AssertionBody::Decision {
                action,
                targets,
                predecessor_heads: heads,
                exclusion,
            },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        }
    };

    if !request.confirm.is_empty() {
        decisions.push(make_decision(DecisionAction::Confirm, request.confirm.clone(), None));
    }
    for (action, targets) in [
        (DecisionAction::Reject, &request.reject),
        (DecisionAction::Forget, &request.forget),
    ] {
        if targets.is_empty() {
            continue;
        }
        if request.exclude {
            for id in targets {
                let scope = by_id
                    .get(id)
                    .and_then(|a| memory_exclusion(a, &m.reg, &m.st))
                    .with_context(|| format!("no applicable exclusion for {id}; nothing saved"))?;
                decisions.push(make_decision(action, vec![id.clone()], Some(scope)));
            }
        } else {
            decisions.push(make_decision(action, targets.clone(), None));
        }
    }
    if !request.dismiss.is_empty() {
        decisions.push(make_decision(DecisionAction::Dismiss, request.dismiss.clone(), None));
    }

    if decisions.is_empty() {
        bail!("nothing to decide");
    }
    // Canonical order inside the batch.
    let action_rank = |a: DecisionAction| match a {
        DecisionAction::Confirm => 0,
        DecisionAction::Reject => 1,
        DecisionAction::Dismiss => 2,
        DecisionAction::Forget => 3,
        DecisionAction::Edit => 4,
        DecisionAction::Reverse => 5,
    };
    decisions.sort_by_key(|d| match &d.body {
        AssertionBody::Decision { action, targets, .. } => {
            (action_rank(*action), sorted_ids(targets))
        }
        _ => (0, vec![]),
    });

    let records = build_records(&m, &batch_id)?;
    store::append_batch_with_assertions(kb, &batch_id, &records, &[], &[], &decisions, now)?;
    crate::filer::after_write_locked(kb, &format!("pith: record {} owner decision(s)", decisions.len()))?;
    Ok(batch_id)
}

/// Offer a scoped exclusion for a link/edge target (never persisted automatically).
pub fn exclusion_option(kb: &Kb, target: &AssertionId) -> Result<Option<ScopeExclusion>> {
    let m = Memory::load(kb)?;
    Ok(m.k
        .assertions
        .iter()
        .find(|a| &a.id == target)
        .and_then(|a| exclusion_scope(a, &m.reg, &m.st)))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EditRequest {
    pub expected_revision: String,
    pub target: AssertionId,
    pub body: AssertionBody,
    #[serde(default)]
    pub sources: Option<Vec<AssertionSource>>,
}

/// Edit a claim by appending a confirmed owner successor with `replaces = [prior]`.
pub fn edit(kb: &Kb, request: &EditRequest, now: DateTime<FixedOffset>) -> Result<BatchId> {
    if matches!(request.body, AssertionBody::Decision { .. } | AssertionBody::Event { .. }) {
        bail!("cannot edit an assertion into an owner decision or event");
    }
    let _lease = crate::filer::write_lock(kb)?;
    let m = Memory::load(kb)?;
    if revision(&m.k, &m.reg) != request.expected_revision {
        return Err(stale("memory history changed; reload before editing"));
    }
    let old = m
        .k
        .assertions
        .iter()
        .find(|a| a.id == request.target)
        .context("no such assertion to edit")?;
    if matches!(
        old.body,
        AssertionBody::Decision { .. } | AssertionBody::Event { .. }
    ) {
        bail!("cannot edit an owner decision or event row");
    }
    let batch_id = new_batch_id();
    let next = Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: batch_id.clone(),
        at: now,
        origin: AssertionOrigin::Owner,
        status: Status::Confirmed,
        project: old.project.clone(),
        generated_from: None,
        body: request.body.clone(),
        valid_from: old.valid_from,
        valid_until: old.valid_until,
        sources: request.sources.clone().unwrap_or_else(|| old.sources.clone()),
        depends_on: old.depends_on.clone(),
        replaces: vec![old.id.clone()],
    };
    next.validate(&kb.device, &batch_id)?;
    store::append_batch_with_assertions(kb, &batch_id, &[], &[], &[], &[next], now)?;
    crate::filer::after_write_locked(kb, "pith: edit memory assertion")?;
    Ok(batch_id)
}

/// Save one non-decision assertion in its own completed assertion-only batch.
pub fn save_assertion(kb: &Kb, assertion: &Assertion) -> Result<BatchId> {
    if matches!(assertion.body, AssertionBody::Decision { .. }) {
        bail!("use decide for owner decisions");
    }
    let _lease = crate::filer::write_lock(kb)?;
    assertion.validate(&kb.device, &assertion.batch)?;
    store::append_batch_with_assertions(
        kb,
        &assertion.batch,
        &[],
        &[],
        &[],
        std::slice::from_ref(assertion),
        assertion.at,
    )?;
    crate::filer::after_write_locked(kb, "pith: save memory assertion")?;
    Ok(assertion.batch.clone())
}

/// Build an unconfirmed preference proposal (never active without explicit approval).
pub fn propose_preference(
    kb: &Kb,
    subject: &EntityId,
    project: Option<EntityId>,
    value: &str,
    sources: Vec<AssertionSource>,
    now: DateTime<FixedOffset>,
) -> Result<Assertion> {
    let a = Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: new_batch_id(),
        at: now,
        origin: AssertionOrigin::Inference,
        status: Status::Unconfirmed,
        project,
        generated_from: None,
        body: AssertionBody::Preference {
            subject: subject.clone(),
            value: value.to_owned(),
        },
        valid_from: None,
        valid_until: None,
        sources,
        depends_on: vec![],
        replaces: vec![],
    };
    a.validate(&kb.device, &a.batch)?;
    let m = Memory::shared(kb)?;
    if decision_replay(&m.k.assertions, projection_day(&m.k)).belief_exclusions.iter()
        .any(|scope| scope.matches(&a.body, a.project.as_ref(), Some(&m.reg)))
    {
        bail!("this preference is excluded in that scope");
    }
    Ok(a)
}

/// Only explicitly approved, still-active preferences apply as general rules.
pub fn approved_preferences(k: &Knowledge, day: NaiveDate) -> Vec<&Assertion> {
    let reg = Registry::from_knowledge(k);
    approved_preferences_with_registry(k, &reg, day)
}

pub(crate) fn approved_preferences_with_registry<'a>(k: &'a Knowledge, reg: &Registry, day: NaiveDate) -> Vec<&'a Assertion> {
    active_assertions_for_reg(k, reg, day)
        .into_iter()
        .filter(|(a, confirmed)| *confirmed && matches!(a.body, AssertionBody::Preference { .. }))
        .map(|(a, _)| a)
        .collect()
}

// ---------------------------------------------------------------------------
// Memory inspection and preview APIs carried into task 2.6
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryFilter {
    #[serde(default)]
    pub project: Option<EntityId>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub confirmed: Option<bool>,
    #[serde(default)]
    pub search: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SourceExcerpt {
    pub note: NoteId,
    pub quote: String,
    pub fact: Option<FactId>,
    /// Retracted or otherwise no-longer-current evidence. Shown as history, not current support.
    #[serde(default)]
    pub historical: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MemoryEntry {
    pub key: String,
    pub assertion: Option<AssertionId>,
    pub batch: Option<BatchId>,
    pub kind: String,
    pub belief: String,
    pub reason: Option<String>,
    pub project: Option<EntityId>,
    pub confirmed: bool,
    pub active: bool,
    pub origin: Option<AssertionOrigin>,
    pub basis: Option<String>,
    pub excerpts: Vec<SourceExcerpt>,
    pub at: DateTime<FixedOffset>,
    pub affected: Vec<EntityId>,
    pub offer_exclusion: bool,
}

fn edge_kind_label(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::PartOf => "part of",
        EdgeKind::RelatedTo => "related to",
        EdgeKind::DependsOn => "depends on",
        EdgeKind::BlockedBy => "blocked by",
    }
}

pub(crate) fn describe_body(body: &AssertionBody, reg: &Registry) -> (String, Vec<EntityId>) {
    match body {
        AssertionBody::PartOf { from, to } => (
            format!("{} is part of {}", entity_name(reg, from), entity_name(reg, to)),
            vec![reg.canon(from), reg.canon(to)],
        ),
        AssertionBody::RelatedTo { from, to } => (
            format!("{} is related to {}", entity_name(reg, from), entity_name(reg, to)),
            vec![reg.canon(from), reg.canon(to)],
        ),
        AssertionBody::DependsOn { from, to } => (
            format!("{} depends on {}", entity_name(reg, from), entity_name(reg, to)),
            vec![reg.canon(from), reg.canon(to)],
        ),
        AssertionBody::BlockedBy { from, to, reason } => {
            let blocker = to.as_ref().map(|t| entity_name(reg, t)).or_else(|| reason.clone()).unwrap_or_default();
            (
                format!("{} is blocked by {}", entity_name(reg, from), blocker),
                std::iter::once(reg.canon(from)).chain(to.iter().map(|t| reg.canon(t))).collect(),
            )
        }
        AssertionBody::Supersedes { from, to } => (
            format!("Supersedes {to} with {from}"),
            vec![],
        ),
        AssertionBody::Event { fact, .. } => (format!("Event for fact {fact}"), vec![]),
        AssertionBody::Alias { subject, value } => (
            format!("“{value}” is an alias of {}", entity_name(reg, subject)),
            vec![reg.canon(subject)],
        ),
        AssertionBody::Subtype { subject, value } => (
            format!("{} has type {value}", entity_name(reg, subject)),
            vec![reg.canon(subject)],
        ),
        AssertionBody::Preference { subject, value } => (
            format!("{value} ({})", entity_name(reg, subject)),
            vec![reg.canon(subject)],
        ),
        AssertionBody::Decision { action, targets, .. } => (
            format!("{action:?} on {} decision target(s)", targets.len()),
            Vec::new(),
        ),
    }
}

fn entry_kind(a: &Assertion) -> &'static str {
    match &a.body {
        AssertionBody::PartOf { .. } => "hierarchy",
        AssertionBody::RelatedTo { .. } | AssertionBody::DependsOn { .. } | AssertionBody::BlockedBy { .. } => "relationship",
        AssertionBody::Alias { .. } => "alias",
        AssertionBody::Subtype { .. } => "terminology",
        AssertionBody::Preference { .. } => "preference",
        AssertionBody::Supersedes { .. } => "supersession",
        AssertionBody::Event { .. } => "event",
        AssertionBody::Decision { .. } => "decision",
    }
}

fn fact_excerpt(fact: &Fact) -> SourceExcerpt {
    fact_excerpt_with(fact, false)
}

fn fact_excerpt_with(fact: &Fact, historical: bool) -> SourceExcerpt {
    SourceExcerpt { note: fact.note.clone(), quote: fact.quote.clone(), fact: Some(fact.id.clone()), historical }
}

fn push_excerpt(out: &mut Vec<SourceExcerpt>, excerpt: SourceExcerpt) {
    if excerpt.quote.trim().is_empty() {
        return;
    }
    if !out.iter().any(|seen| seen.note == excerpt.note && seen.quote == excerpt.quote && seen.fact == excerpt.fact) {
        out.push(excerpt);
    }
}

fn assertion_excerpts(assertion: &Assertion, retracted: &BTreeSet<FactId>) -> Vec<SourceExcerpt> {
    assertion.sources.iter().map(|source| SourceExcerpt {
        note: source.note.clone(),
        quote: source.quote.clone(),
        fact: source.fact.clone(),
        historical: source.fact.as_ref().is_some_and(|fact| retracted.contains(fact)),
    }).collect()
}

fn fact_involves(reg: &Registry, fact: &Fact, subject: &EntityId) -> bool {
    body_involves(reg, &fact.body, fact.speaker.as_ref(), subject)
}

fn body_involves(reg: &Registry, body: &FactBody, speaker: Option<&EntityId>, subject: &EntityId) -> bool {
    let subject = reg.canon(subject);
    body.entities().iter().chain(speaker).any(|id| reg.canon(id) == subject)
}

fn original_fact<'a>(k: &'a Knowledge, id: &FactId) -> Option<&'a Fact> {
    k.records.iter().find_map(|record| match record {
        Record::Fact(fact) if fact.id == *id => Some(fact),
        _ => None,
    })
}

fn historical_fact(k: &Knowledge, id: &FactId, before: Option<&Correction>) -> Option<Fact> {
    let mut fact = original_fact(k, id)?.clone();
    let corrections: Vec<Correction> = k.records.iter().filter_map(|record| match record {
        Record::Correction(correction) => Some(correction.clone()),
        _ => None,
    }).collect();
    for correction in resolve_corrections(&corrections, false) {
        if before.is_some_and(|limit| (correction.at, &correction.id) >= (limit.at, &limit.id)) {
            break;
        }
        if let CorrectionOp::Replace { fact: target, with, when } = &correction.op {
            if target == id {
                fact.body = with.clone();
                if when.is_some() {
                    fact.when = when.clone();
                }
            }
        }
    }
    Some(fact)
}

fn recorded_name_matches(k: &Knowledge, id: &EntityId, alias: &str) -> bool {
    let folded = fold(alias);
    recorded_names(k, id).iter().any(|name| fold(name) == folded)
}

fn alias_source_batches(k: &Knowledge, reg: &Registry, subject: &EntityId, alias: &str, batch: Option<&BatchId>) -> Vec<BatchId> {
    let subject = reg.canon(subject);
    let folded = fold(alias);
    let mut batches = Vec::new();
    if let Some(batch) = batch {
        batches.push(batch.clone());
    }
    for record in &k.entities {
        if let EntityOp::Alias { id, alias: value } = &record.op {
            if fold(value) == folded && reg.canon(id) == subject && !batches.contains(&record.batch) {
                batches.push(record.batch.clone());
            }
        }
        if let EntityOp::Merge { from, into } = &record.op {
            if recorded_name_matches(k, from, alias) && reg.canon(into) == subject && !batches.contains(&record.batch) {
                batches.push(record.batch.clone());
            }
        }
    }
    let corrections: Vec<Correction> = k.records.iter().filter_map(|record| match record {
        Record::Correction(correction) => Some(correction.clone()),
        _ => None,
    }).collect();
    for correction in resolve_corrections(&corrections, false) {
        if let CorrectionOp::MergeEntity { from, into } = &correction.op {
            if recorded_name_matches(k, from, alias) && reg.canon(into) == subject && !batches.contains(&correction.batch) {
                batches.push(correction.batch.clone());
            }
        }
    }
    batches
}

fn push_batch_provenance(
    k: &Knowledge,
    st: &State,
    reg: &Registry,
    subject: &EntityId,
    batch: &BatchId,
    retracted: &BTreeSet<FactId>,
    provenance: &mut Vec<SourceExcerpt>,
) {
    let corrections: Vec<Correction> = k.records.iter().filter_map(|record| match record {
        Record::Correction(correction) => Some(correction.clone()),
        _ => None,
    }).collect();
    for correction in resolve_corrections(&corrections, false) {
        if correction.batch != *batch {
            continue;
        }
        match &correction.op {
            CorrectionOp::Confirm { fact } => {
                if let Some(historical) = historical_fact(k, fact, Some(&correction))
                    .filter(|fact| fact_involves(reg, fact, subject))
                {
                    push_excerpt(provenance, fact_excerpt_with(&historical, retracted.contains(&historical.id)));
                }
            }
            CorrectionOp::Replace { fact, with, .. } => {
                if let Some(mut historical) = original_fact(k, fact).cloned() {
                    historical.body = with.clone();
                    if fact_involves(reg, &historical, subject) {
                        push_excerpt(provenance, fact_excerpt_with(&historical, retracted.contains(&historical.id)));
                    }
                }
            }
            CorrectionOp::MergeEntity { from, into }
                if reg.canon(into) == reg.canon(subject) || reg.canon(from) == reg.canon(subject) =>
            {
                for source in k.records.iter().filter_map(|record| match record {
                    Record::Fact(fact) => historical_fact(k, &fact.id, Some(&correction)),
                    _ => None,
                }) {
                    if source.body.entities().iter().chain(source.speaker.as_ref()).any(|id| id == from) {
                        push_excerpt(provenance, fact_excerpt_with(&source, retracted.contains(&source.id)));
                    }
                }
            }
            _ => {}
        }
    }
    for record in &k.records {
        if let Record::Fact(fact) = record {
            if fact.batch != *batch {
                continue;
            }
            let original_involves = fact_involves(reg, fact, subject);
            let current = st.facts.get(&fact.id);
            let current_involves = current.is_some_and(|live| fact_involves(reg, live, subject));
            if current_involves {
                push_excerpt(provenance, fact_excerpt_with(current.expect("live fact"), false));
            } else if original_involves {
                push_excerpt(provenance, fact_excerpt_with(fact, true));
            }
        }
    }
}

fn alias_excerpts(
    k: &Knowledge,
    st: &State,
    reg: &Registry,
    subject: &EntityId,
    alias: &str,
    batch: Option<&BatchId>,
    retracted: &BTreeSet<FactId>,
) -> Vec<SourceExcerpt> {
    let mut provenance = Vec::new();
    for source in alias_source_batches(k, reg, subject, alias, batch) {
        push_batch_provenance(k, st, reg, subject, &source, retracted, &mut provenance);
    }
    let folded = fold(alias);
    let mut lexical = Vec::new();
    for fact in st.facts.values() {
        if fact_involves(reg, fact, subject) && crate::extract::appears(&fold(&fact.quote), &folded) {
            push_excerpt(&mut lexical, fact_excerpt(fact));
        }
    }
    if provenance.is_empty() {
        lexical.truncate(3);
        return lexical;
    }
    provenance.truncate(3);
    for excerpt in lexical {
        if provenance.len() == 3 {
            break;
        }
        push_excerpt(&mut provenance, excerpt);
    }
    provenance
}

fn exclusion_excerpts(k: &Knowledge, targets: &[AssertionId], retracted: &BTreeSet<FactId>) -> Vec<SourceExcerpt> {
    let by_id: BTreeMap<_, _> = k.assertions.iter().map(|a| (&a.id, a)).collect();
    let mut out = Vec::new();
    for id in targets {
        if let Some(assertion) = by_id.get(id) {
            for excerpt in assertion_excerpts(assertion, retracted) {
                push_excerpt(&mut out, excerpt);
            }
        }
    }
    out
}

fn recorded_names(k: &Knowledge, id: &EntityId) -> Vec<String> {
    let mut names = Vec::new();
    for record in &k.entities {
        match &record.op {
            EntityOp::Create { id: entity, name, .. } if entity == id => names.push(name.clone()),
            EntityOp::Alias { id: entity, alias } if entity == id => names.push(alias.clone()),
            _ => {}
        }
    }
    names
}

fn merge_pairs(k: &Knowledge) -> Vec<(EntityId, EntityId)> {
    let mut pairs = Vec::new();
    for record in &k.entities {
        if let EntityOp::Merge { from, into } = &record.op {
            pairs.push((from.clone(), into.clone()));
        }
    }
    let corrections: Vec<_> = k.records.iter().filter_map(|record| match record {
        Record::Correction(correction) => Some(correction.clone()),
        _ => None,
    }).collect();
    for correction in crate::records::effective_corrections(&corrections) {
        if let CorrectionOp::MergeEntity { from, into } = correction.op {
            pairs.push((from, into));
        }
    }
    pairs
}

fn absorbed_into(k: &Knowledge, root: &EntityId) -> BTreeSet<EntityId> {
    let pairs = merge_pairs(k);
    let mut ids = BTreeSet::from([root.clone()]);
    loop {
        let before = ids.len();
        for (from, into) in &pairs {
            if ids.contains(into) {
                ids.insert(from.clone());
            }
        }
        if ids.len() == before {
            break;
        }
    }
    ids
}

fn names_moved_by_merge(k: &Knowledge, id: &EntityId) -> Vec<String> {
    let absorbed = absorbed_into(k, id);
    let mut names = Vec::new();
    for owner in &absorbed {
        names.extend(recorded_names(k, owner));
    }
    names.sort();
    names.dedup();
    names
}

fn knowledge_before(k: &Knowledge, before: &Correction) -> Knowledge {
    let mut prior = k.clone();
    prior.entities.retain(|record| record.at <= before.at);
    prior.records.retain(|record| match record {
        Record::Fact(fact) => fact.at < before.at,
        Record::Correction(correction) => (correction.at, &correction.id) < (before.at, &before.id),
    });
    prior.assertions.retain(|assertion| assertion.at < before.at);
    prior
}

fn live_registry_names(k: &Knowledge, id: &EntityId) -> BTreeSet<String> {
    let reg = Registry::from_knowledge(k);
    let canon = reg.canon(id);
    let mut names = BTreeSet::new();
    if let Some(entity) = reg.get(&canon) {
        names.insert(fold(&entity.name));
        names.extend(entity.aliases.iter().map(|alias| fold(alias)));
    }
    names
}

fn merge_registry_keys(k: &Knowledge, from: &EntityId, into: &EntityId, merge: &Correction) -> Vec<String> {
    let mut keys: Vec<String> = vec![format!("entity:{from}")];
    // Names that belonged to the merge-from identity, including names that
    // arrived through an earlier merge, move or return on undo.
    let prior = knowledge_before(k, merge);
    let into_prior = live_registry_names(&prior, into);
    for name in names_moved_by_merge(k, from) {
        keys.push(registry_alias_key(from, &name));
        if !into_prior.contains(&fold(&name)) {
            keys.push(registry_alias_key(into, &name));
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

fn exclusion_touches_identity(scope: &MemoryExclusion, moved: &BTreeSet<EntityId>) -> bool {
    match scope {
        MemoryExclusion::Edge(scope) => {
            moved.contains(&scope.from) || moved.contains(&scope.to) || moved.contains(&scope.project)
        }
        MemoryExclusion::Belief(scope) => {
            scope.project.as_ref().is_some_and(|project| moved.contains(project))
                || match &scope.belief {
                    BeliefKey::Alias { subject, .. }
                    | BeliefKey::Subtype { subject, .. }
                    | BeliefKey::Preference { subject, .. } => moved.contains(subject),
                    BeliefKey::Relationship { from, to, .. } => {
                        moved.contains(from) || to.as_ref().is_some_and(|id| moved.contains(id))
                    }
                    BeliefKey::Supersedes { .. } => false,
                }
        }
    }
}

fn registry_exclusion_touches_identity(scope: &BeliefExclusion, moved: &BTreeSet<EntityId>) -> bool {
    exclusion_touches_identity(&MemoryExclusion::Belief(scope.clone()), moved)
}

fn owner_corrections(k: &Knowledge) -> BTreeMap<&crate::ids::FactId, &Correction> {
    k.records.iter().filter_map(|record| match record {
        Record::Correction(c) if c.source == CorrectionSource::Owner => Some((&c.id, c)),
        _ => None,
    }).collect()
}

fn walk_owner_actions<'a>(
    by_id: &BTreeMap<&'a crate::ids::FactId, &'a Correction>,
    mut visit: impl FnMut(DateTime<FixedOffset>, &Correction, &Correction),
) {
    let mut actions: Vec<_> = by_id.values().map(|c| (c.at, &c.id)).collect();
    actions.sort_by_key(|(at, _)| *at);
    let mut visited = BTreeSet::new();
    for (at, id) in actions.into_iter().rev() {
        let Some(trigger) = by_id.get(id).copied() else { continue };
        let mut next = id;
        while let Some(c) = by_id.get(next).filter(|_| visited.insert(next.clone())) {
            match &c.op {
                CorrectionOp::Retract { fact } | CorrectionOp::Confirm { fact } if by_id.contains_key(fact) => {
                    next = fact;
                }
                _ => {
                    visit(at, trigger, c);
                    break;
                }
            }
        }
    }
}

fn snapshot(k: &Knowledge, notes: &[Note]) -> (Registry, State) {
    let reg = Registry::from_knowledge(k);
    let st = state::compute(k, notes, &reg);
    (reg, st)
}

fn latest_history_at(k: &Knowledge) -> DateTime<FixedOffset> {
    k.records.iter().map(|r| match r {
        Record::Fact(f) => f.at,
        Record::Correction(c) => c.at,
    }).chain(k.assertions.iter().map(|a| a.at))
        .chain(k.batch_ends.values().copied())
        .max()
        .unwrap_or(now_fallback())
}

fn now_fallback() -> DateTime<FixedOffset> {
    chrono::DateTime::parse_from_rfc3339("1970-01-01T00:00:00+00:00").unwrap()
}

fn merge_endpoint_at(k: &Knowledge, from: &EntityId, into: &EntityId) -> Option<DateTime<FixedOffset>> {
    k.entities.iter().filter_map(|record| match &record.op {
        crate::entities::EntityOp::Create { id, .. } if id == from || id == into => Some(record.at),
        _ => None,
    }).max()
}

/// Replay a merge after both identities exist. Same-timestamp Creates already
/// sort before corrections, so only a later Create needs the write bumped.
pub(crate) fn merge_write_at(
    k: &Knowledge,
    from: &EntityId,
    into: &EntityId,
    now: DateTime<FixedOffset>,
) -> DateTime<FixedOffset> {
    match merge_endpoint_at(k, from, into) {
        Some(created) if created > now => created + chrono::Duration::seconds(1),
        _ => now,
    }
}

fn knowledge_after_merge(k: &Knowledge, merge: &Correction) -> Knowledge {
    let mut next = knowledge_before(k, merge);
    next.records.push(Record::Correction(merge.clone()));
    next
}

fn assertion_display(a: &Assertion, st: &State, reg: &Registry) -> (Vec<EntityId>, Option<EntityId>) {
    let mut ends = match &a.body {
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => vec![reg.canon(from), reg.canon(to)],
        AssertionBody::BlockedBy { from, to, .. } => {
            let mut ids = vec![reg.canon(from)];
            if let Some(to) = to {
                ids.push(reg.canon(to));
            }
            ids
        }
        AssertionBody::Alias { subject, .. }
        | AssertionBody::Subtype { subject, .. }
        | AssertionBody::Preference { subject, .. } => vec![reg.canon(subject)],
        _ => Vec::new(),
    };
    ends.sort();
    let project = a.project.as_ref().map(|p| reg.canon(p)).or_else(|| {
        edge_scope(a, reg, st).map(|scope| scope.0).or_else(|| {
            let scopes: BTreeSet<_> = ends.iter().filter_map(|id| item_project(st, id, reg)).collect();
            (scopes.len() == 1).then(|| scopes.into_iter().next().expect("one project"))
        })
    });
    (ends, project)
}

fn merge_changes_assertion(k: &Knowledge, notes: &[Note], merge: &Correction, assertion: &Assertion) -> bool {
    let prior = knowledge_before(k, merge);
    let after = knowledge_after_merge(k, merge);
    let (prior_reg, prior_st) = snapshot(&prior, notes);
    let (after_reg, after_st) = snapshot(&after, notes);
    assertion_display(assertion, &prior_st, &prior_reg) != assertion_display(assertion, &after_st, &after_reg)
}

fn merge_assertion_changes(
    k: &Knowledge,
    notes: &[Note],
    _st: &State,
    _reg: &Registry,
) -> BTreeMap<AssertionId, DateTime<FixedOffset>> {
    let by_id = owner_corrections(k);
    let mut changed = BTreeMap::new();
    walk_owner_actions(&by_id, |at, _trigger, correction| {
        if !matches!(correction.op, CorrectionOp::MergeEntity { .. }) {
            return;
        }
        for assertion in &k.assertions {
            if merge_changes_assertion(k, notes, correction, assertion) {
                changed.entry(assertion.id.clone()).or_insert(at);
            }
        }
    });
    changed
}

fn displayed_item_project(
    assigned: &BTreeMap<EntityId, Option<EntityId>>,
    latest: &BTreeMap<EntityId, Option<EntityId>>,
    id: &EntityId,
) -> Option<EntityId> {
    assigned.get(id).cloned().flatten().or_else(|| latest.get(id).cloned().flatten())
}

fn displayed_edge_scope(
    assertion: &Assertion,
    assigned: &BTreeMap<EntityId, Option<EntityId>>,
    latest: &BTreeMap<EntityId, Option<EntityId>>,
    reg: &Registry,
) -> Option<EntityId> {
    if let Some(project) = assertion.project.as_ref() {
        return Some(reg.canon(project));
    }
    let ends = match &assertion.body {
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => vec![reg.canon(from), reg.canon(to)],
        AssertionBody::BlockedBy { from, to, .. } => {
            let mut ids = vec![reg.canon(from)];
            if let Some(to) = to { ids.push(reg.canon(to)); }
            ids
        }
        _ => return None,
    };
    let scopes: BTreeSet<_> = ends.iter().filter_map(|id| displayed_item_project(assigned, latest, id)).collect();
    (scopes.len() == 1).then(|| scopes.into_iter().next().expect("one project"))
}

fn registry_at_batches(k: &Knowledge, completed: &BTreeSet<BatchId>) -> Registry {
    let mut prefix = k.clone();
    prefix.entities.retain(|record| completed.contains(&record.batch));
    prefix.records.retain(|record| match record {
        Record::Fact(fact) => completed.contains(&fact.batch),
        Record::Correction(correction) => completed.contains(&correction.batch),
    });
    prefix.assertions.retain(|assertion| completed.contains(&assertion.batch));
    prefix.batch_ends.retain(|batch, _| completed.contains(batch));
    prefix.filed.retain(|line| completed.contains(&line.batch));
    Registry::from_knowledge(&prefix)
}

fn fact_scope_changes(
    k: &Knowledge,
    notes: &[Note],
    _st: &State,
    _reg: &Registry,
) -> (BTreeMap<AssertionId, DateTime<FixedOffset>>, BTreeMap<String, DateTime<FixedOffset>>, BTreeMap<String, DateTime<FixedOffset>>) {
    let mut assertions = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut entities = BTreeMap::new();
    let captured: BTreeMap<_, _> = notes.iter().map(|n| (&n.id, n.captured_at)).collect();
    let planned: BTreeSet<_> = k.assertions.iter().filter_map(|assertion| match &assertion.body {
        AssertionBody::Event { fact, role: crate::assertions::EventRole::Planned, .. } => Some(fact.clone()),
        _ => None,
    }).collect();
    let originals: BTreeMap<_, _> = k.records.iter().filter_map(|record| match record {
        Record::Fact(fact) => Some((fact.id.clone(), fact.clone())),
        _ => None,
    }).collect();
    let corrections: Vec<_> = k.records.iter().filter_map(|record| match record {
        Record::Correction(correction) => Some(correction.clone()),
        _ => None,
    }).collect();
    let record_batch = |record: &Record| match record {
        Record::Fact(fact) => fact.batch.clone(),
        Record::Correction(correction) => correction.batch.clone(),
    };
    let record_at = |record: &Record| match record {
        Record::Fact(fact) => fact.at,
        Record::Correction(correction) => correction.at,
    };
    let mut batch_times = k.batch_ends.clone();
    for record in &k.records {
        batch_times.entry(record_batch(record)).or_insert_with(|| record_at(record));
    }
    let mut batches: Vec<_> = batch_times.into_iter().map(|(batch, at)| (at, batch)).collect();
    batches.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
    let mut previous_item: BTreeMap<EntityId, Option<EntityId>> = BTreeMap::new();
    let mut previous_edge: BTreeMap<AssertionId, Option<EntityId>> = BTreeMap::new();
    let stamp = |at: DateTime<FixedOffset>,
                     assigned: &BTreeMap<EntityId, Option<EntityId>>,
                     latest: &BTreeMap<EntityId, Option<EntityId>>,
                     previous_item: &mut BTreeMap<EntityId, Option<EntityId>>,
                     previous_edge: &mut BTreeMap<AssertionId, Option<EntityId>>,
                     aliases: &mut BTreeMap<String, DateTime<FixedOffset>>,
                     assertions: &mut BTreeMap<AssertionId, DateTime<FixedOffset>>,
                     entities: &mut BTreeMap<String, DateTime<FixedOffset>>,
                     reg: &Registry| {
        let mut ids: BTreeSet<_> = assigned.keys().cloned().collect();
        ids.extend(latest.keys().cloned());
        ids.extend(previous_item.keys().cloned());
        for id in ids {
            let displayed = displayed_item_project(assigned, latest, &id);
            let before = previous_item.get(&id).cloned().flatten();
            if before != displayed && (previous_item.contains_key(&id) || displayed.is_some()) {
                entities.entry(format!("entity:{}", id.as_str()))
                    .and_modify(|existing: &mut DateTime<FixedOffset>| *existing = (*existing).max(at))
                    .or_insert(at);
                if let Some(entity) = reg.get(&id) {
                    for alias in &entity.aliases {
                        aliases.entry(registry_alias_key(&id, alias))
                            .and_modify(|existing: &mut DateTime<FixedOffset>| *existing = (*existing).max(at))
                            .or_insert(at);
                    }
                }
            }
            previous_item.insert(id.clone(), displayed);
            for assertion in &k.assertions {
                if assertion.project.is_some() {
                    continue;
                }
                let ends = match &assertion.body {
                    AssertionBody::PartOf { from, to }
                    | AssertionBody::RelatedTo { from, to }
                    | AssertionBody::DependsOn { from, to } => vec![reg.canon(from), reg.canon(to)],
                    AssertionBody::BlockedBy { from, to, .. } => {
                        let mut ids = vec![reg.canon(from)];
                        if let Some(to) = to { ids.push(reg.canon(to)); }
                        ids
                    }
                    _ => continue,
                };
                if !ends.iter().any(|end| end == &id) {
                    continue;
                }
                let scope = displayed_edge_scope(assertion, assigned, latest, reg);
                let before = previous_edge.get(&assertion.id).cloned().flatten();
                if before != scope && (previous_edge.contains_key(&assertion.id) || scope.is_some()) {
                    assertions.entry(assertion.id.clone())
                        .and_modify(|existing: &mut DateTime<FixedOffset>| *existing = (*existing).max(at))
                        .or_insert(at);
                }
                previous_edge.insert(assertion.id.clone(), scope);
            }
        }
    };
    let mut completed = BTreeSet::new();
    for (at, batch) in batches {
        completed.insert(batch);
        let prefix: Vec<_> = corrections.iter()
            .filter(|correction| completed.contains(&correction.batch))
            .cloned()
            .collect();
        let mut live: BTreeMap<_, _> = originals.iter()
            .filter(|(_, fact)| completed.contains(&fact.batch))
            .map(|(id, fact)| (id.clone(), fact.clone()))
            .collect();
        for correction in crate::records::effective_corrections(&prefix) {
            match correction.op {
                CorrectionOp::Retract { fact } => {
                    live.remove(&fact);
                }
                CorrectionOp::Replace { fact, with, when } => {
                    if let Some(current) = live.get_mut(&fact) {
                        current.body = with;
                        if when.is_some() {
                            current.when = when;
                        }
                    }
                }
                _ => {}
            }
        }
        let mut ordered: Vec<_> = live.values().filter(|fact| {
            matches!(fact.body, FactBody::Item { op, .. } if !matches!(op, crate::records::ItemOp::Plan))
                && !planned.contains(&fact.id)
        }).collect();
        ordered.sort_by(|a, b| {
            let a_cap = captured.get(&a.note).copied().unwrap_or(a.at);
            let b_cap = captured.get(&b.note).copied().unwrap_or(b.at);
            let a_date = a.when.as_ref().map(crate::state::start_of).unwrap_or_else(|| a_cap.date_naive());
            let b_date = b.when.as_ref().map(crate::state::start_of).unwrap_or_else(|| b_cap.date_naive());
            (a_date, a_cap, &a.id).cmp(&(b_date, b_cap, &b.id))
        });
        let hist = registry_at_batches(k, &completed);
        let mut assigned: BTreeMap<EntityId, Option<EntityId>> = BTreeMap::new();
        let mut latest: BTreeMap<EntityId, Option<EntityId>> = BTreeMap::new();
        for fact in ordered {
            let FactBody::Item { op, item, project, .. } = &fact.body else { continue };
            let id = hist.canon(item);
            latest.entry(id.clone()).or_insert(None);
            if let Some(project) = project {
                latest.insert(id.clone(), Some(hist.canon(project)));
                let assignment = matches!(op, crate::records::ItemOp::Create | crate::records::ItemOp::Assign);
                let original_project = originals.get(&fact.id).and_then(|original| match &original.body {
                    FactBody::Item { project, .. } => project.as_ref(),
                    _ => None,
                });
                if assignment || matches!(op, crate::records::ItemOp::LinkProject) || original_project != Some(project) {
                    assigned.insert(id.clone(), Some(hist.canon(project)));
                }
            }
        }
        stamp(at, &assigned, &latest, &mut previous_item, &mut previous_edge, &mut aliases, &mut assertions, &mut entities, &hist);
    }
    (assertions, aliases, entities)
}

fn evidence_last_changes(k: &Knowledge) -> BTreeMap<AssertionId, DateTime<FixedOffset>> {
    let corrections: Vec<_> = k.records.iter().filter_map(|record| match record {
        Record::Correction(correction) => Some(correction.clone()),
        _ => None,
    }).collect();
    let record_batch = |record: &Record| match record {
        Record::Fact(fact) => fact.batch.clone(),
        Record::Correction(correction) => correction.batch.clone(),
    };
    let record_at = |record: &Record| match record {
        Record::Fact(fact) => fact.at,
        Record::Correction(correction) => correction.at,
    };
    let mut batch_times = k.batch_ends.clone();
    for record in &k.records {
        batch_times.entry(record_batch(record)).or_insert_with(|| record_at(record));
    }
    for assertion in &k.assertions {
        batch_times.entry(assertion.batch.clone()).or_insert(assertion.at);
    }
    let mut batches: Vec<_> = batch_times.into_iter().map(|(batch, at)| (at, batch)).collect();
    batches.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
    let mut previous: BTreeMap<AssertionId, BTreeSet<FactId>> = BTreeMap::new();
    let mut changed = BTreeMap::new();
    let mut completed = BTreeSet::new();
    for (at, batch) in batches {
        completed.insert(batch);
        let prefix: Vec<_> = corrections.iter()
            .filter(|correction| completed.contains(&correction.batch))
            .cloned()
            .collect();
        let retracted: BTreeSet<_> = crate::records::effective_corrections(&prefix)
            .into_iter()
            .filter_map(|correction| match correction.op {
                CorrectionOp::Retract { fact } => Some(fact),
                _ => None,
            })
            .collect();
        for assertion in &k.assertions {
            if !completed.contains(&assertion.batch) {
                continue;
            }
            let cited: BTreeSet<_> = assertion.sources.iter()
                .filter_map(|source| source.fact.clone())
                .filter(|fact| retracted.contains(fact))
                .collect();
            if previous.get(&assertion.id).is_some_and(|seen| seen != &cited)
                || (previous.get(&assertion.id).is_none() && !cited.is_empty())
            {
                changed.entry(assertion.id.clone())
                    .and_modify(|existing: &mut DateTime<FixedOffset>| *existing = (*existing).max(at))
                    .or_insert(at);
            }
            previous.insert(assertion.id.clone(), cited);
        }
    }
    changed
}

fn last_changes<'a>(k: &'a Knowledge, replay: &relationships::DecisionReplay) -> BTreeMap<&'a AssertionId, DateTime<FixedOffset>> {
    let by_id: BTreeMap<_, _> = k.assertions.iter().map(|a| (&a.id, a)).collect();
    let mut changes: Vec<_> = k.assertions.iter().filter_map(|a| match &a.body {
        AssertionBody::Decision { targets, .. } => (!replay.quarantined.contains(&a.id)).then_some((a.at, targets)),
        _ => Some((a.at, &a.replaces)),
    }).collect();
    // Newest first: a reversal walks its decision targets (including undo of
    // undo). Each row only needs its newest reachable owner action.
    changes.sort_by_key(|(at, _)| *at);
    let mut result = BTreeMap::new();
    for (at, targets) in changes.into_iter().rev() {
        let mut pending: Vec<_> = targets.iter().collect();
        while let Some(id) = pending.pop() {
            if result.contains_key(id) {
                continue;
            }
            result.insert(id, at);
            if let Some(a) = by_id.get(id) {
                if let AssertionBody::Decision { targets, .. } = &a.body {
                    if !replay.quarantined.contains(id) {
                        pending.extend(targets);
                    }
                } else {
                    // Undo of an edit withdraws its successor, making the
                    // predecessor visible again at the time of the undo.
                    pending.extend(&a.replaces);
                }
            }
        }
    }
    result
}

fn registry_last_changes(k: &Knowledge, notes: &[Note], reg: &Registry, st: &State) -> BTreeMap<String, DateTime<FixedOffset>> {
    let by_id = owner_corrections(k);
    let mut changed = BTreeMap::new();
    walk_owner_actions(&by_id, |at, _trigger, correction| {
        match &correction.op {
            CorrectionOp::ConfirmEntity { entity } | CorrectionOp::RetractEntity { entity } => {
                changed.entry(format!("entity:{}", reg.canon(entity))).or_insert(at);
            }
            CorrectionOp::RetractAlias { entity, alias, .. } => {
                changed.entry(registry_alias_key(&reg.canon(entity), alias)).or_insert(at);
                changed.entry(format!("exclusion:{}", correction.id)).or_insert(at);
            }
            CorrectionOp::MergeEntity { from, into } => {
                for key in merge_registry_keys(k, from, into, correction) {
                    changed.entry(key).or_insert(at);
                }
                let moved = absorbed_into(k, from);
                for assertion in &k.assertions {
                    if let AssertionBody::Decision { exclusion: Some(scope), .. } = &assertion.body {
                        if exclusion_touches_identity(scope, &moved) {
                            changed.entry(format!("exclusion:{}", assertion.id)).or_insert(at);
                        }
                    }
                }
                for (exclusion, scope) in registry_alias_exclusions(&k.records) {
                    if registry_exclusion_touches_identity(&scope, &moved) {
                        changed.entry(format!("exclusion:{}", exclusion.id)).or_insert(at);
                    }
                }
                let prior = knowledge_before(k, correction);
                let after = knowledge_after_merge(k, correction);
                let (prior_reg, prior_st) = snapshot(&prior, notes);
                let (after_reg, after_st) = snapshot(&after, notes);
                for id in after_st.items.keys() {
                    let before_project = item_project(&prior_st, &prior_reg.canon(id), &prior_reg)
                        .or_else(|| item_project(&prior_st, id, &prior_reg));
                    let after_project = item_project(&after_st, id, &after_reg);
                    if before_project != after_project {
                        if let Some(entity) = after_reg.get(id) {
                            for alias in &entity.aliases {
                                changed.entry(registry_alias_key(&entity.id, alias)).or_insert(at);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    });
    let (_, fact_aliases, _) = fact_scope_changes(k, notes, st, reg);
    for (key, at) in fact_aliases {
        changed.entry(key).and_modify(|existing| *existing = (*existing).max(at)).or_insert(at);
    }
    changed
}

fn belief_scope_view(scope: &BeliefExclusion, reg: &Registry) -> (String, Vec<EntityId>) {
    let body = match &scope.belief {
        BeliefKey::Alias { subject, value } => AssertionBody::Alias { subject: subject.clone(), value: value.clone() },
        BeliefKey::Subtype { subject, value } => AssertionBody::Subtype { subject: subject.clone(), value: value.clone() },
        BeliefKey::Preference { subject, value } => AssertionBody::Preference { subject: subject.clone(), value: value.clone() },
        BeliefKey::Supersedes { from, to } => AssertionBody::Supersedes { from: from.clone(), to: to.clone() },
        BeliefKey::Relationship { edge, from, to, reason } => {
            let end = to.as_ref().map(|id| entity_name(reg, id)).or_else(|| reason.clone()).unwrap_or_default();
            return (format!("{} {} {end}", entity_name(reg, from), edge_kind_label(*edge)),
                std::iter::once(from).chain(to).map(|id| reg.canon(id)).collect());
        }
    };
    describe_body(&body, reg)
}

fn registry_alias_key(id: &EntityId, value: &str) -> String {
    format!("registry-alias:{id}:{}", fold(value))
}

fn build_entries(k: &Knowledge, notes: &[Note], reg: &Registry, st: &State) -> Vec<MemoryEntry> {
    let day = projection_day(k);
    let active: BTreeMap<AssertionId, bool> = crate::relationships::active_assertions_for_reg_in(k, reg, day, Some(st))
        .into_iter()
        .map(|(a, c)| (a.id.clone(), c))
        .collect();
    let replay = decision_replay(&k.assertions, day);
    let changed = last_changes(k, &replay);
    let merged = merge_assertion_changes(k, notes, st, reg);
    let (fact_changed, _, entity_changed) = fact_scope_changes(k, notes, st, reg);
    let evidence_changed = evidence_last_changes(k);
    let retracted = crate::relationships::retracted_fact_ids(&k.records);
    let registry_changed = registry_last_changes(k, notes, reg, st);
    let mut out = Vec::new();

    for a in &k.assertions {
        if matches!(a.body, AssertionBody::Decision { .. } | AssertionBody::Event { .. }) {
            continue;
        }
        let (belief, affected) = describe_body(&a.body, reg);
        let kind = entry_kind(a).to_string();
        let confirmed = active.get(&a.id).copied().unwrap_or(false);
        let edge = st.graph.edges.get(&a.id);
        let project = edge.and_then(|e| e.project.clone())
            .or_else(|| edge_scope(a, reg, st).map(|s| s.0))
            .or_else(|| a.project.as_ref().map(|p| reg.canon(p)));
        let offer_exclusion = memory_exclusion(a, reg, st).is_some();
        let reason = match &a.body {
            AssertionBody::BlockedBy { reason, .. } => reason.clone(),
            _ => None,
        };
        out.push(MemoryEntry {
            key: format!("assertion:{}", a.id.as_str()),
            assertion: Some(a.id.clone()),
            batch: Some(a.batch.clone()),
            kind,
            belief,
            reason,
            project,
            confirmed,
            active: match a.body {
                AssertionBody::PartOf { .. } | AssertionBody::RelatedTo { .. }
                | AssertionBody::DependsOn { .. } | AssertionBody::BlockedBy { .. } => edge.is_some(),
                AssertionBody::Supersedes { .. } => st.graph.supersessions.contains_key(&a.id),
                _ => active.contains_key(&a.id),
            },
            origin: Some(a.origin),
            basis: Some(proposal_basis(a).to_string()),
            excerpts: assertion_excerpts(a, &retracted),
            at: a.at
                .max(changed.get(&a.id).copied().unwrap_or(a.at))
                .max(merged.get(&a.id).copied().unwrap_or(a.at))
                .max(fact_changed.get(&a.id).copied().unwrap_or(a.at))
                .max(evidence_changed.get(&a.id).copied().unwrap_or(a.at)),
            affected,
            offer_exclusion,
        });
    }

    // Active exclusions (attached to their owning decision so they can be undone).
    for a in &k.assertions {
        if !replay.applied.contains(&a.id) {
            continue;
        }
        let AssertionBody::Decision { exclusion: Some(scope), action, targets, .. } = &a.body else { continue };
        // The entry stays inspectable as an undo handle for its owning decision,
        // but only reports active/confirmed while the scope still governs: a
        // later Confirm on the excluded link drops it out of current replay.
        let governs = targets.iter().any(|id| replay.actions.get(id) == Some(action));
        let (belief, affected, project) = match scope {
            MemoryExclusion::Edge(scope) => (
                format!("{} {} {}", entity_name(reg, &scope.from), edge_kind_label(scope.kind), entity_name(reg, &scope.to)),
                vec![reg.canon(&scope.from), reg.canon(&scope.to)],
                Some(reg.canon(&scope.project)),
            ),
            MemoryExclusion::Belief(scope) => {
                let (belief, affected) = belief_scope_view(scope, reg);
                (belief, affected, scope.project.as_ref().map(|p| reg.canon(p)))
            }
        };
        out.push(MemoryEntry {
            key: format!("exclusion:{}", a.id),
            assertion: Some(a.id.clone()),
            batch: Some(a.batch.clone()),
            kind: "exclusion".into(),
            belief: format!("Exclude {belief}"),
            reason: Some("Owner exclusion".into()),
            project,
            confirmed: governs,
            active: governs,
            origin: Some(AssertionOrigin::Owner),
            basis: Some("owner".into()),
            excerpts: exclusion_excerpts(k, targets, &retracted),
            at: a.at
                .max(changed.get(&a.id).copied().unwrap_or(a.at))
                .max(registry_changed.get(&format!("exclusion:{}", a.id)).copied().unwrap_or(a.at)),
            affected,
            offer_exclusion: false,
        });
    }

    for (correction, scope) in registry_alias_exclusions(&k.records) {
        let (belief, affected) = belief_scope_view(&scope, reg);
        let excerpts = match &scope.belief {
            BeliefKey::Alias { subject, value } => {
                let batch = reg.alias_history(subject, value).map(|(batch, _)| batch);
                alias_excerpts(k, st, reg, subject, value, batch, &retracted)
            }
            _ => vec![],
        };
        out.push(MemoryEntry {
            key: format!("exclusion:{}", correction.id),
            assertion: None,
            batch: Some(correction.batch.clone()),
            kind: "exclusion".into(),
            belief: format!("Exclude {belief}"),
            reason: Some("Owner exclusion of a registry alias".into()),
            project: None,
            confirmed: true, active: true, origin: Some(AssertionOrigin::Owner),
            basis: Some("owner".into()), excerpts,
            at: correction.at.max(registry_changed.get(&format!("exclusion:{}", correction.id)).copied().unwrap_or(correction.at)),
            affected, offer_exclusion: false,
        });
    }

    // Registry aliases include answers to legacy identity questions and names
    // retained by identity merges. Assertion aliases already have a row above.
    for e in reg.all() {
        for value in &e.aliases {
            let source = reg.alias_history(&e.id, value);
            let key = registry_alias_key(&e.id, value);
            let at = source.map(|(_, at)| *at).into_iter().chain(registry_changed.get(&key).copied()).max();
            let batch = source.map(|(batch, _)| batch.clone());
            out.push(MemoryEntry {
                key, assertion: None,
                batch: batch.clone(), kind: "alias".into(),
                belief: format!("“{value}” is an alias of {}", e.name),
                reason: Some("Registry alias used in name resolution; not project-specific".into()),
                project: if e.kind == EntityKind::Project { Some(e.id.clone()) } else { item_project(st, &e.id, reg) },
                confirmed: true, active: true, origin: Some(AssertionOrigin::Owner),
                basis: Some("registry".into()),
                excerpts: alias_excerpts(k, st, reg, &e.id, value, batch.as_ref(), &retracted),
                at: at.unwrap_or_default(),
                affected: vec![e.id.clone()], offer_exclusion: true,
            });
        }
    }

    // Inferred / unconfirmed registry entities.
    for e in reg.all().filter(|e| !e.confirmed) {
        let facts: Vec<&Fact> = st.facts.values().filter(|f| f.body.entities().iter()
            .chain(f.speaker.as_ref())
            .any(|id| reg.canon(id) == e.id)).collect();
        let project = if e.kind == EntityKind::Project { Some(e.id.clone()) } else { item_project(st, &e.id, reg) };
        let key = format!("entity:{}", e.id.as_str());
        let at = facts.iter().map(|f| f.at).chain(reg.created_at(&e.id))
            .chain(registry_changed.get(&key).copied())
            .chain(entity_changed.get(&key).copied()).max();
        out.push(MemoryEntry {
            key,
            assertion: None,
            batch: None,
            kind: "entity".into(),
            belief: format!("Inferred {} {}", if e.kind == EntityKind::Person { "person" } else if e.kind == EntityKind::Project { "project" } else { "item" }, e.name),
            reason: Some("Entity not yet confirmed".into()),
            project,
            confirmed: e.confirmed,
            active: true,
            origin: None,
            basis: Some("inference".into()),
            excerpts: facts.iter().take(3).map(|f| SourceExcerpt {
                note: f.note.clone(), quote: f.quote.clone(), fact: Some(f.id.clone()), historical: false,
            }).collect(),
            at: at.unwrap_or_default(),
            affected: vec![e.id.clone()],
            offer_exclusion: false,
        });
    }
    out
}

/// List inspectable memory entries with project, type, confirmation and text filters.
pub fn entries(k: &Knowledge, notes: &[Note], reg: &Registry, st: &State, filter: &MemoryFilter) -> Vec<MemoryEntry> {
    let mut list = build_entries(k, notes, reg, st);
    let search = filter.search.as_deref().map(fold).filter(|s| !s.is_empty());
    list.retain(|e| {
        if let Some(p) = &filter.project {
            if e.project.as_ref().map(|ep| reg.canon(ep)).as_ref() != Some(&reg.canon(p)) {
                return false;
            }
        }
        if let Some(kind) = &filter.kind {
            if &e.kind != kind {
                return false;
            }
        }
        if let Some(confirmed) = filter.confirmed {
            if e.confirmed != confirmed {
                return false;
            }
        }
        if let Some(q) = &search {
            let in_text = fold(&e.belief).contains(q.as_str())
                || e.reason.as_deref().is_some_and(|r| fold(r).contains(q.as_str()))
                || e.excerpts.iter().any(|ex| fold(&ex.quote).contains(q.as_str()));
            if !in_text {
                return false;
            }
        }
        true
    });
    list.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.key.cmp(&b.key)));
    list
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryAction {
    Confirm,
    Reject,
    Forget,
    Exclude,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RegistryPreview {
    pub revision: String,
    pub entry: MemoryEntry,
    pub actions: Vec<RegistryAction>,
}

pub fn registry_preview(m: &Memory, key: &str) -> Result<RegistryPreview> {
    let entry = m.memory_entries(&MemoryFilter::default()).into_iter()
        .find(|e| e.key == key && (e.kind == "entity" || e.key.starts_with("registry-alias:")))
        .ok_or_else(|| stale("that registry entry changed; reload Memory"))?;
    let actions = if entry.kind == "entity" {
        vec![RegistryAction::Confirm, RegistryAction::Reject]
    } else if entry.offer_exclusion {
        vec![RegistryAction::Forget, RegistryAction::Exclude]
    } else {
        vec![RegistryAction::Forget]
    };
    Ok(RegistryPreview { revision: m.decision_revision(), entry, actions })
}

/// Review inferred identities and registry aliases using existing reversible
/// corrections, never by rewriting the facts or creating replacement identities.
pub fn decide_registry(
    kb: &Kb, key: &str, expected_revision: &str, action: RegistryAction, now: DateTime<FixedOffset>,
) -> Result<BatchId> {
    let _lease = crate::filer::write_lock(kb)?;
    let m = Memory::load(kb)?;
    if m.decision_revision() != expected_revision {
        return Err(stale("memory history changed; preview the registry entry again"));
    }
    let preview = registry_preview(&m, key)?;
    anyhow::ensure!(preview.actions.contains(&action), "that decision is not available for this registry entry");
    let entity = preview.entry.affected.first().cloned().context("missing registry identity")?;
    let op = match action {
        RegistryAction::Confirm => CorrectionOp::ConfirmEntity { entity },
        RegistryAction::Reject => CorrectionOp::RetractEntity { entity },
        RegistryAction::Forget | RegistryAction::Exclude => {
            let alias = m.reg.get(&entity).and_then(|e| e.aliases.iter()
                .find(|value| registry_alias_key(&entity, value) == key)).cloned()
                .ok_or_else(|| stale("that registry alias changed; reload Memory"))?;
            CorrectionOp::RetractAlias { entity, alias, exclude: action == RegistryAction::Exclude }
        }
    };
    let batch = new_batch_id();
    let correction = Record::Correction(Correction {
        id: new_fact_id(), batch: batch.clone(), op, source: CorrectionSource::Owner,
        status: Status::Confirmed, resolves: None, at: now,
    });
    store::append_batch(kb, &batch, &[correction], &[], &[], now)?;
    crate::filer::after_write_locked(kb, "pith: review registry memory")?;
    Ok(batch)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DecisionPreview {
    pub revision: String,
    pub candidate_ids: Vec<AssertionId>,
    pub candidates: Vec<MemoryEntry>,
    pub offer_exclusion: bool,
}

/// Read-only preview for `memory_preview` / `memory_decide` in task 2.6.
pub fn preview_decision(
    k: &Knowledge,
    notes: &[Note],
    reg: &Registry,
    st: &State,
    candidate_ids: &[AssertionId],
) -> Result<DecisionPreview> {
    let ids = sorted_ids(candidate_ids);
    let present: BTreeSet<&AssertionId> = k.assertions.iter().map(|a| &a.id).collect();
    for id in &ids {
        if !present.contains(id) {
            return Err(stale(&format!("unknown memory candidate {id}")));
        }
    }
    let candidates = candidate_entries(k, notes, reg, st, &ids);
    let candidate_ids: Vec<AssertionId> = candidates
        .iter()
        .filter_map(|e| e.assertion.clone())
        .collect();
    let offer_exclusion = candidates.iter().any(|e| e.offer_exclusion);
    Ok(DecisionPreview {
        revision: revision(k, reg),
        candidate_ids,
        candidates,
        offer_exclusion,
    })
}

// ---------------------------------------------------------------------------
// Identity impact preview and reversible merges
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IdentityImpact {
    pub from: EntityId,
    pub into: EntityId,
    pub from_name: String,
    pub into_name: String,
    pub compatible: bool,
    pub reversible: bool,
    pub cycle_risk: bool,
    pub revision: String,
    pub aliases_added: Vec<String>,
    pub aliases_removed: Vec<String>,
    pub affected_facts: Vec<FactId>,
    pub affected_relationships: Vec<AssertionId>,
    pub status_before: Option<ItemStatus>,
    pub status_after: Option<ItemStatus>,
    pub project_before: Option<EntityId>,
    pub project_after: Option<EntityId>,
    pub due_before: Option<crate::records::When>,
    pub due_after: Option<crate::records::When>,
    pub warnings: Vec<String>,
}

/// Preview the impact of an identity merge without writing anything to disk.
pub fn identity_impact(m: &Memory, from: &EntityId, into: &EntityId) -> Result<IdentityImpact> {
    identity_impact_at(m, from, into, merge_write_at(&m.k, from, into, latest_history_at(&m.k)))
}

/// Preview a merge as it would replay if written at `now`.
pub fn identity_impact_at(
    m: &Memory,
    from: &EntityId,
    into: &EntityId,
    now: DateTime<FixedOffset>,
) -> Result<IdentityImpact> {
    let from_canon = m.reg.canon(from);
    let into_canon = m.reg.canon(into);
    let from_e = m.reg.get(&from_canon);
    let into_e = m.reg.get(&into_canon);
    let compatible = from_canon != into_canon
        && matches!((from_e, into_e), (Some(a), Some(b)) if a.kind == b.kind);

    let mut warnings = Vec::new();
    let mut cycle_risk = false;
    let mut status_after = m.st.items.get(&into_canon).map(|s| s.status);
    let mut project_after = item_project(&m.st, &into_canon, &m.reg);
    let mut due_after = m.st.items.get(&into_canon).and_then(|s| s.due.clone());
    let mut aliases_added = Vec::new();
    let mut aliases_removed = Vec::new();
    let mut affected_relationships = BTreeSet::new();

    if !compatible {
        warnings.push("Entities must exist, differ, and share the same kind.".into());
    } else if into_e.is_some() {
        let mut next_k = m.k.clone();
        let batch = new_batch_id();
        let write_at = merge_write_at(&m.k, from, into, now);
        let ended_at = now.max(write_at);
        next_k.records.push(Record::Correction(Correction {
            id: new_fact_id(),
            batch: batch.clone(),
            op: CorrectionOp::MergeEntity { from: from_canon.clone(), into: into_canon.clone() },
            source: CorrectionSource::Owner,
            status: Status::Confirmed,
            resolves: None,
            at: write_at,
        }));
        next_k.batch_ends.insert(batch, ended_at);
        let next_reg = Registry::from_knowledge(&next_k);
        let visible = |reg: &Registry, id: &EntityId| {
            let mut names = BTreeSet::new();
            if let Some(entity) = reg.get(id) {
                names.extend(entity.aliases.iter().cloned());
            }
            names.extend(reg.scoped_alias_names(id).map(str::to_owned));
            names
        };
        let spelling_usable = |reg: &Registry, id: &EntityId, spelling: &str, scope: Option<&EntityId>| {
            let q = fold(spelling);
            reg.get(id).is_some_and(|entity| {
                fold(&entity.name) == q
                    || reg.aliases_in_scope(entity, scope).any(|alias| fold(alias) == q)
                    || reg.scoped_aliases(scope, id).any(|alias| {
                        fold(alias) == q && !reg.alias_excluded_in_scope(id, alias, scope)
                    })
                    || ((entity.kind != EntityKind::Person || scope.is_none())
                        && reg.scoped_aliases(None, id).any(|alias| {
                            fold(alias) == q && !reg.alias_excluded_in_scope(id, alias, scope)
                        }))
            })
        };
        let scoped_slots = |reg: &Registry, id: &EntityId| {
            let mut slots = BTreeSet::new();
            if let Some(entity) = reg.get(id) {
                slots.insert((entity.name.clone(), None));
                for alias in reg.aliases_in_scope(entity, None) {
                    slots.insert((alias.clone(), None));
                }
            }
            for project in reg.all().filter(|e| e.kind == EntityKind::Project).map(|e| e.id.clone()) {
                if let Some(entity) = reg.get(id) {
                    if spelling_usable(reg, id, &entity.name, Some(&project)) {
                        slots.insert((entity.name.clone(), Some(project.clone())));
                    }
                    for alias in reg.aliases_in_scope(entity, Some(&project)) {
                        slots.insert((alias.clone(), Some(project.clone())));
                    }
                }
                for alias in reg.scoped_aliases(Some(&project), id) {
                    if !reg.alias_excluded_in_scope(id, alias, Some(&project)) {
                        slots.insert((alias.to_string(), Some(project.clone())));
                    }
                }
            }
            for alias in reg.scoped_aliases(None, id) {
                slots.insert((alias.to_string(), None));
            }
            slots
        };
        let before_aliases = visible(&m.reg, &into_canon);
        let after_aliases = visible(&next_reg, &into_canon);
        aliases_added.extend(after_aliases.iter().filter(|alias| {
            !before_aliases.iter().any(|existing| fold(existing) == fold(alias))
        }).cloned());
        aliases_removed.extend(before_aliases.iter().filter(|alias| {
            !after_aliases.iter().any(|existing| fold(existing) == fold(alias))
                && !spelling_usable(&next_reg, &into_canon, alias, None)
        }).cloned());
        let canon_slots = |reg: &Registry, id: &EntityId| {
            scoped_slots(reg, id).into_iter().map(|(alias, scope)| {
                (alias, scope.map(|project| next_reg.canon(&project)))
            }).collect::<BTreeSet<_>>()
        };
        let identities: Vec<EntityId> = m.reg.all().map(|entity| entity.id.clone()).collect();
        for id in identities {
            let before_slots = canon_slots(&m.reg, &id);
            let after_id = next_reg.canon(&id);
            for (alias, scope) in before_slots {
                if spelling_usable(&next_reg, &after_id, &alias, scope.as_ref()) {
                    continue;
                }
                let still_somewhere = spelling_usable(&next_reg, &after_id, &alias, None)
                    || next_reg.all().filter(|e| e.kind == EntityKind::Project)
                        .any(|project| spelling_usable(&next_reg, &after_id, &alias, Some(&project.id)));
                if let Some(project) = scope {
                    let label = format!("{alias} in {}", entity_name(&next_reg, &project));
                    if !aliases_removed.iter().any(|existing| existing == &label) {
                        aliases_removed.push(label);
                    }
                } else if !still_somewhere && !aliases_removed.iter().any(|existing| fold(existing) == fold(&alias)) {
                    aliases_removed.push(alias.clone());
                }
                if !still_somewhere && !aliases_removed.iter().any(|existing| fold(existing) == fold(&alias)) {
                    aliases_removed.push(alias.clone());
                }
            }
        }
        let next_st = state::compute(&next_k, &m.notes, &next_reg);
        // Compare projections to include scope-only changes, disappearances,
        // and any links that become visible after recanonicalization.
        for id in m.st.graph.edges.keys().chain(next_st.graph.edges.keys()) {
            if m.st.graph.edges.get(id) != next_st.graph.edges.get(id) {
                affected_relationships.insert(id.clone());
            }
        }
        for id in m.st.graph.supersessions.keys().chain(next_st.graph.supersessions.keys()) {
            if m.st.graph.supersessions.get(id) != next_st.graph.supersessions.get(id) {
                affected_relationships.insert(id.clone());
            }
        }
        status_after = next_st.items.get(&into_canon).map(|s| s.status);
        project_after = item_project(&next_st, &into_canon, &next_reg);
        due_after = next_st.items.get(&into_canon).and_then(|s| s.due.clone());
        let after_mem = Memory { notes: m.notes.clone(), k: next_k, reg: next_reg, st: next_st };
        if relationships::validate_change(m, &after_mem).is_err() {
            cycle_risk = true;
            warnings.push("Merging these identities would create a parent cycle.".into());
        }
    }

    let affected_facts: Vec<FactId> = m.st.facts.values()
        .filter(|f| f.body.entities().iter().any(|id| m.reg.canon(id) == from_canon)
            || f.speaker.as_ref().is_some_and(|s| m.reg.canon(s) == from_canon))
        .map(|f| f.id.clone())
        .collect();
    let mut impact = IdentityImpact {
        from: from_canon.clone(),
        into: into_canon.clone(),
        from_name: from_e.map(|e| e.name.clone()).unwrap_or_else(|| from_canon.to_string()),
        into_name: into_e.map(|e| e.name.clone()).unwrap_or_else(|| into_canon.to_string()),
        compatible,
        reversible: true,
        cycle_risk,
        revision: String::new(),
        aliases_added,
        aliases_removed,
        affected_facts,
        affected_relationships: affected_relationships.into_iter().collect(),
        status_before: m.st.items.get(&into_canon).map(|s| s.status),
        status_after,
        project_before: item_project(&m.st, &into_canon, &m.reg),
        project_after,
        due_before: m.st.items.get(&into_canon).and_then(|s| s.due.clone()),
        due_after,
        warnings,
    };
    let write_at = merge_write_at(&m.k, from, into, now);
    let ended_at = now.max(write_at);
    impact.revision = merge_review_revision(&m.k, &m.reg, ended_at, &impact);
    Ok(impact)
}

fn merge_review_revision(
    k: &Knowledge,
    reg: &Registry,
    ended_at: DateTime<FixedOffset>,
    impact: &IdentityImpact,
) -> String {
    let day = ended_at.date_naive().max(projection_day(k));
    let mut hasher = Sha256::new();
    hasher.update(revision(k, reg).as_bytes());
    hasher.update(day.to_string().as_bytes());
    if let Ok(bytes) = serde_json::to_vec(&(
        &impact.from,
        &impact.into,
        impact.compatible,
        impact.cycle_risk,
        &impact.aliases_added,
        &impact.aliases_removed,
        &impact.affected_relationships,
        &impact.status_after,
        &impact.project_after,
        &impact.due_after,
    )) {
        hasher.update(bytes);
    }
    hex::encode(hasher.finalize())
}

/// Apply a previously previewed identity merge through reversible `MergeEntity`.
pub fn apply_identity_merge(
    kb: &Kb,
    from: &EntityId,
    into: &EntityId,
    expected_revision: &str,
    now: DateTime<FixedOffset>,
) -> Result<BatchId> {
    let _lease = crate::filer::write_lock(kb)?;
    let m = Memory::load(kb)?;
    let write_at = merge_write_at(&m.k, from, into, now);
    let ended_at = now.max(write_at);
    let preview = identity_impact_at(&m, from, into, ended_at)?;
    if preview.revision != expected_revision {
        return Err(stale("memory history changed; preview the merge again"));
    }
    if !preview.compatible {
        bail!("cannot merge these entities");
    }
    if preview.cycle_risk {
        bail!("merge would create a parent cycle");
    }
    let batch_id = new_batch_id();
    let correction = Record::Correction(Correction {
        id: new_fact_id(),
        batch: batch_id.clone(),
        op: CorrectionOp::MergeEntity {
            from: preview.from.clone(),
            into: preview.into.clone(),
        },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: write_at,
    });
    store::append_batch(kb, &batch_id, &[correction], &[], &[], ended_at)?;
    crate::filer::after_write_locked(kb, "pith: merge identities")?;
    let after = Memory::load(kb)?;
    if after.reg.get(&preview.from).map(|e| e.id.clone()) != Some(preview.into.clone()) {
        bail!("merge did not apply");
    }
    Ok(batch_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_scope() {
        assert!(!suggest(true, false, false));
        assert!(!suggest(false, true, false));
        assert!(suggest(false, true, true));
    }
}
