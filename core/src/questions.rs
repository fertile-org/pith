//! One-tap questions for unconfirmed best guesses, plus fixes and undo.
//! Answers are owner corrections: nothing on disk is edited or deleted.

use crate::assertions::{Assertion, AssertionBody, DecisionAction, VERSION};
use crate::entities::{entity_id, Entity, EntityKind, EntityOp, EntityRecord, Registry, Resolution};
use crate::feedback::{self, SourceExcerpt};
use crate::filer;
use crate::ids::{new_assertion_id, new_batch_id, new_fact_id, AssertionId, BatchId, EntityId, FactId, NoteId};
use crate::inbox::Note;
use crate::kb::Kb;
use crate::memory::Memory;
use crate::records::*;
use crate::relationships;
use crate::state::{self, State};
use crate::store::{self, Knowledge};
use crate::text::{fold, nfc};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDate};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerOption {
    Yes,
    NoNewEntity,
    PickEntity(EntityId),
    Drop,
    KeepDate,
    SetDate(When),
    LinkBoth,
    LinkSubset(Vec<EntityId>),
    LinkNeither,
    LinkDismiss,
}

impl AnswerOption {
    /// Text for a menu line, with the question's link context if present.
    pub fn label(&self, reg: &Registry, link: Option<&LinkQuestion>) -> String {
        match self {
            AnswerOption::Yes => "Yes".into(),
            AnswerOption::NoNewEntity => "No, someone new".into(),
            AnswerOption::PickEntity(id) => {
                format!("No, it is {}", reg.get(id).map_or(id.as_str(), |e| e.name.as_str()))
            }
            AnswerOption::Drop => "Drop it".into(),
            AnswerOption::KeepDate => "Date is right".into(),
            AnswerOption::SetDate(w) => format!("Set date {}", fmt_when(w)),
            AnswerOption::LinkBoth => match link.map(|q| q.candidates.len()) {
                Some(1) => "Yes".into(),
                Some(2) => "Yes, both".into(),
                _ => "Yes, all".into(),
            },
            AnswerOption::LinkSubset(ids) => {
                let names: Vec<String> = ids.iter().map(|id| reg.get(id).map_or_else(|| id.as_str().to_string(), |e| e.name.clone())).collect();
                if ids.len() == 1 {
                    format!("Only {}", names.join(", "))
                } else {
                    format!("Only {} of these", names.join(" and "))
                }
            }
            AnswerOption::LinkNeither => "Neither".into(),
            AnswerOption::LinkDismiss => "Dismiss for now".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkCandidateView {
    pub assertion: AssertionId,
    pub child: EntityId,
    pub child_name: String,
    pub parent: EntityId,
    pub parent_name: String,
    pub explicit: bool,
    pub facts: Vec<FactId>,
    pub excerpts: Vec<SourceExcerpt>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkQuestion {
    pub project: Option<EntityId>,
    pub parent: EntityId,
    pub revision: String,
    pub candidate_ids: Vec<AssertionId>,
    pub candidates: Vec<LinkCandidateView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Stable across runs: a hash of the question's kind and grouping key.
    pub id: String,
    pub kind: Doubt,
    pub prompt: String,
    /// The entity the question is about (ambiguous or new).
    pub entity: Option<EntityId>,
    /// The name as written, for an ambiguous-entity question.
    pub name: Option<String>,
    /// The facts the answer applies to; for a model correction, its id.
    pub facts: Vec<FactId>,
    pub options: Vec<AnswerOption>,
    /// Grouped parent-link context; never answered through identity merge options.
    pub link: Option<LinkQuestion>,
}

fn fmt_when(w: &When) -> String {
    match w {
        When::Day(d) => d.to_string(),
        When::Range { from, to } => format!("{from}..{to}"),
    }
}

fn doubt_name(d: Doubt) -> &'static str {
    match d {
        Doubt::NewEntity => "new_entity",
        Doubt::AmbiguousEntity => "ambiguous_entity",
        Doubt::RelativeDate => "relative_date",
        Doubt::Conflict => "conflict",
        Doubt::ModelUnsure => "model_unsure",
    }
}

fn question_id(kind: &str, key: &str) -> String {
    let digest = Sha256::digest(format!("{kind}\u{1f}{key}").as_bytes());
    hex::encode(digest)[..12].to_string()
}

fn kind_word(k: EntityKind) -> &'static str {
    match k {
        EntityKind::Person => "person",
        EntityKind::Project => "project",
        EntityKind::Item => "item",
    }
}

struct Group {
    at: DateTime<FixedOffset>,
    q: Question,
    /// Every fact names the entity in its body (so Replace can repoint it).
    replaceable: bool,
}

#[derive(Default)]
struct Groups(BTreeMap<String, Group>);

impl Groups {
    fn add(&mut self, id_kind: &str, key: &str, f: &Fact, replaceable: bool, make: impl FnOnce(String) -> Question) {
        let id = question_id(id_kind, key);
        let g = self.0.entry(id.clone()).or_insert_with(|| Group { at: f.at, q: make(id), replaceable: true });
        if !g.q.facts.contains(&f.id) {
            g.q.facts.push(f.id.clone());
        }
        g.at = g.at.max(f.at);
        g.replaceable &= replaceable;
    }
}

fn fact_entities(f: &Fact) -> Vec<EntityId> {
    let mut v = f.body.entities();
    v.extend(f.speaker.iter().cloned());
    v.sort();
    v.dedup();
    v
}

/// The words of `quote` that could be a short or mistyped name of `e`.
fn written_name(reg: &Registry, e: &Entity, quote: &str) -> Option<String> {
    let words: Vec<&str> = quote
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    (1..=3.min(words.len()).max(1)).rev().find_map(|n| {
        words.windows(n).map(|w| w.join(" ")).find(|s| reg.could_be(e, s))
    })
}

/// The fact as the owner would read it: what it says, and when.
pub fn describe(f: &Fact, reg: &Registry) -> String {
    let what = crate::ask::body_text(&f.body, reg);
    match &f.when {
        Some(w) => format!("{what}, {}", fmt_when(w)),
        None => what,
    }
}

fn yes_drop() -> Vec<AnswerOption> {
    vec![AnswerOption::Yes, AnswerOption::Drop]
}

fn simple(kind: Doubt, prompt: String, options: Vec<AnswerOption>) -> impl FnOnce(String) -> Question {
    move |id| Question { id, kind, prompt, entity: None, name: None, facts: Vec::new(), options, link: None }
}

/// Doubts left on facts whose entities the owner has not settled.
fn entity_questions(f: &Fact, doubt: Doubt, reg: &Registry, groups: &mut Groups) {
    let quote = fold(&f.quote);
    let mut asked = false;
    for id in fact_entities(f) {
        let Some(e) = reg.get(&id) else { continue };
        let in_body = f.body.entities().contains(&id);
        match doubt {
            Doubt::AmbiguousEntity => {
                if e.kind == EntityKind::Item
                    || std::iter::once(&e.name).chain(e.aliases.iter()).any(|n| quote.contains(&fold(n)))
                {
                    continue;
                }
                let Some(written) = written_name(reg, e, &f.quote).map(|w| nfc(&w)) else { continue };
                let candidates = match reg.resolve(e.kind, &written) {
                    Resolution::Known(_) => continue,
                    Resolution::Ambiguous { candidates, .. } => candidates,
                    Resolution::New(_) => Vec::new(),
                };
                asked = true;
                let key = format!("{}|{}", fold(&written), e.id);
                let (eid, ename) = (e.id.clone(), e.name.clone());
                groups.add("ambiguous_entity", &key, f, in_body, |qid| {
                    let mut options = vec![AnswerOption::Yes, AnswerOption::NoNewEntity];
                    options.extend(candidates.into_iter().filter(|c| *c != eid).map(AnswerOption::PickEntity));
                    options.push(AnswerOption::Drop);
                    Question {
                        id: qid,
                        kind: doubt,
                        prompt: format!("Is \"{written}\" the same as {ename}?"),
                        entity: Some(eid),
                        name: Some(written.clone()),
                        facts: Vec::new(),
                        options,
                        link: None,
                    }
                });
            }
            _ => {
                if e.confirmed {
                    continue;
                }
                asked = true;
                let (eid, ename, kind) = (e.id.clone(), e.name.clone(), e.kind);
                let similar = reg.similar_to(&e.id);
                groups.add("new_entity", e.id.as_str(), f, in_body, |qid| {
                    let mut options = vec![AnswerOption::Yes];
                    options.extend(similar.into_iter().map(AnswerOption::PickEntity));
                    options.push(AnswerOption::Drop);
                    Question {
                        id: qid,
                        kind: doubt,
                        prompt: format!("New {}: {ename}?", kind_word(kind)),
                        entity: Some(eid),
                        name: None,
                        facts: Vec::new(),
                        options,
                        link: None,
                    }
                });
            }
        }
    }
    if !asked {
        let prompt = format!("Please check: \"{}\" ({})", f.quote, describe(f, reg));
        groups.add(doubt_name(doubt), f.id.as_str(), f, false, simple(doubt, prompt, yes_drop()));
    }
}

fn date_prompt(f: &Fact, reg: &Registry) -> String {
    let when = f.when.as_ref().map_or("unknown".into(), fmt_when);
    if let FactBody::Item { item, op, due, to_status, .. } = &f.body {
        let name = reg.get(item).map_or(item.as_str(), |e| e.name.as_str());
        if let Some(d) = due {
            let due = fmt_when(d);
            if f.when.is_none() || due == when {
                return format!("Is {name} due on {due}?");
            }
            return format!("Was {name} updated on {when} and due on {due}?");
        }
        if *op == ItemOp::Plan && f.when.is_some() {
            return format!("Was the plan for {name} scheduled for {when}?");
        }
        if let (ItemOp::Status, Some(status)) = (op, to_status) {
            let status = crate::ask::tag(status).replace('_', " ");
            return format!("Was {name} {status} on {when}?");
        }
    }
    let mut excerpt: String = f.quote.chars().take(90).collect();
    if excerpt.len() < f.quote.len() {
        excerpt.push('…');
    }
    format!("Is {when} the right date for “{excerpt}”?")
}

// Shared topic words suggest a choice, never an automatic merge. Ignore the
// project itself and generic task words, and include completed work.
fn project_matches(e: &Entity, project: &EntityId, reg: &Registry, state: &State) -> Vec<EntityId> {
    let Some(project) = reg.get(project) else { return vec![] };
    let words = |entity: &Entity| {
        let mut set = BTreeSet::new();
        for name in std::iter::once(&entity.name).chain(&entity.aliases) {
            for word in fold(name).split(|c: char| !c.is_alphanumeric()) {
                if word.chars().count() >= 4 {
                    set.insert(word.strip_suffix('s').unwrap_or(word).to_owned());
                }
            }
        }
        set
    };
    let mut topic = words(e);
    let excluded = words(project);
    topic.retain(|w| !excluded.contains(w) && !matches!(w.as_str(),
        "feature" | "task" | "update" | "updating" | "project" | "with" | "from" | "this" | "that"));
    if topic.is_empty() {
        return vec![];
    }
    let mut matches = Vec::new();
    for (id, st) in &state.items {
        if *id == e.id || st.project.as_ref() != Some(&project.id) {
            continue;
        }
        let Some(candidate) = reg.get(id).filter(|c| c.confirmed) else { continue };
        let score = topic.intersection(&words(candidate)).count();
        if score > 0 {
            matches.push((std::cmp::Reverse(score), id.clone()));
        }
    }
    matches.sort();
    matches.into_iter().take(3).map(|(_, id)| id).collect()
}

/// Existing grouped Questions used for relationship decisions.
pub fn grouped_questions(k: &Knowledge, reg: &Registry, state: &State) -> Vec<Question> {
    derive(k, reg, state)
        .into_iter()
        .filter(|question| question.link.is_some())
        .collect()
}

/// Rejecting a grouped match never merges identities or writes a global rule.
pub fn rejection_changes_identity(choice: &AnswerOption) -> bool {
    matches!(choice, AnswerOption::PickEntity(_))
}

/// The open questions, newest first. Each is a best guess nobody has confirmed.
pub fn derive(k: &Knowledge, reg: &Registry, state: &State) -> Vec<Question> {
    let mut link_parent_entities: BTreeSet<EntityId> = BTreeSet::new();
    let mut link_questions: Vec<(DateTime<FixedOffset>, Question)> = Vec::new();
    if k.scoped_identity {
        let groups = feedback::open_link_groups(k, reg, state);
        if !groups.is_empty() {
            let rev = feedback::revision(k, reg);
            for ((project, parent, source_key), members) in groups {
                if members.is_empty() {
                    continue;
                }
                let mut candidates: Vec<LinkCandidateView> = Vec::new();
                let mut group_at: Option<DateTime<FixedOffset>> = None;
                for (a, child) in members {
                    let mut facts: Vec<FactId> = a.sources.iter().filter_map(|s| s.fact.clone())
                        .filter(|fid| state.facts.contains_key(fid)).collect();
                    facts.sort();
                    facts.dedup();
                    let about = relationships::assertion_subjects(a);
                    let excerpts = a.sources.iter().map(|s| SourceExcerpt {
                        note: s.note.clone(), quote: s.quote.clone(), fact: s.fact.clone(),
                        historical: s.fact.as_ref().is_some_and(|fact| {
                            !relationships::fact_still_supports(k, Some(state), Some(reg), fact, &about)
                        }),
                    }).collect();
                    group_at = Some(group_at.map_or(a.at, |cur: DateTime<FixedOffset>| cur.max(a.at)));
                    candidates.push(LinkCandidateView {
                        assertion: a.id.clone(),
                        child: child.clone(),
                        child_name: reg.get(&child).map_or_else(|| child.as_str().to_string(), |e| e.name.clone()),
                        parent: parent.clone(),
                        parent_name: reg.get(&parent).map_or_else(|| parent.as_str().to_string(), |e| e.name.clone()),
                        explicit: feedback::is_explicit_quote(a),
                        facts,
                        excerpts,
                    });
                }
                candidates.sort_by(|a, b| a.child.cmp(&b.child).then_with(|| a.assertion.cmp(&b.assertion)));
                let (last, preceding) = candidates.split_last().expect("nonempty link group");
                let parent_name = &last.parent_name;
                let prompt = if preceding.is_empty() {
                    format!("Is {} part of {parent_name}?", last.child_name)
                } else {
                    let names = preceding.iter().map(|c| c.child_name.as_str()).collect::<Vec<_>>().join(", ");
                    format!("Are the {names} and {} tasks part of {parent_name}?", last.child_name)
                };
                let child_ids: Vec<EntityId> = candidates.iter().map(|c| c.child.clone()).collect();
                let mut options = vec![AnswerOption::LinkBoth];
                for cid in &child_ids {
                    if !options.contains(&AnswerOption::LinkSubset(vec![cid.clone()])) {
                        options.push(AnswerOption::LinkSubset(vec![cid.clone()]));
                    }
                }
                options.push(AnswerOption::LinkNeither);
                options.push(AnswerOption::LinkDismiss);

                let parent_facts: Vec<FactId> = state.items.get(&parent).map(|s| s.facts.clone()).unwrap_or_default();
                let mut all_facts: Vec<FactId> = candidates.iter().flat_map(|c| c.facts.iter().cloned())
                    .chain(parent_facts).collect();
                all_facts.sort();
                all_facts.dedup();
                let key = format!("{}|{}|{}", project.as_ref().map(EntityId::as_str).unwrap_or(""), parent.as_str(), source_key);
                let qid = question_id("link_parent", &key);
                link_parent_entities.insert(parent.clone());
                link_questions.push((
                    group_at.unwrap_or_else(|| chrono::DateTime::parse_from_rfc3339("1970-01-01T00:00:00+00:00").unwrap()),
                    Question {
                        id: qid,
                        kind: Doubt::ModelUnsure,
                        prompt,
                        entity: Some(parent.clone()),
                        name: None,
                        facts: all_facts,
                        options,
                        link: Some(LinkQuestion {
                            project,
                            parent,
                            revision: rev.clone(),
                            candidate_ids: candidates.iter().map(|c| c.assertion.clone()).collect(),
                            candidates,
                        }),
                    },
                ));
            }
        }
    }

    let mut groups = Groups::default();
    for f in state.facts.values().filter(|f| f.status == Status::Unconfirmed) {
        for &doubt in &f.doubts {
            if doubt == Doubt::NewEntity && !link_parent_entities.is_empty() {
                if let FactBody::Item { item, .. } = &f.body {
                    if link_parent_entities.contains(&reg.canon(item)) {
                        // Redundant new-parent uncertainty is answered with the proposal.
                        continue;
                    }
                }
            }
            match doubt {
                Doubt::AmbiguousEntity | Doubt::NewEntity => entity_questions(f, doubt, reg, &mut groups),
                Doubt::RelativeDate => {
                    let prompt = date_prompt(f, reg);
                    let opts = vec![AnswerOption::KeepDate, AnswerOption::Drop];
                    groups.add("relative_date", f.id.as_str(), f, false, simple(doubt, prompt, opts));
                }
                Doubt::Conflict => {
                    let prompt = format!("\"{}\" ({}) conflicts with earlier facts", f.quote, describe(f, reg));
                    groups.add("conflict", f.id.as_str(), f, false, simple(doubt, prompt, yes_drop()));
                }
                Doubt::ModelUnsure => {
                    let prompt = format!("The model was not sure about \"{}\" ({}). Keep it?", f.quote, describe(f, reg));
                    groups.add("model_unsure", f.id.as_str(), f, false, simple(doubt, prompt, yes_drop()));
                }
            }
        }
    }

    // Only the first fact that creates an item carries NewEntity. Include
    // later updates even if the original fact was dropped or already edited.
    // In format 2 an owner-settled doubt never resurrects, so record the facts
    // an effective owner correction already settled once, before the item loop.
    let settled_new_entity: BTreeSet<FactId> = if k.scoped_identity {
        let corrections: Vec<Correction> = k
            .records
            .iter()
            .filter_map(|r| if let Record::Correction(c) = r { Some(c.clone()) } else { None })
            .collect();
        effective_corrections(&corrections)
            .into_iter()
            .filter(|c| {
                c.source == CorrectionSource::Owner
                    && c.resolves.as_ref().is_none_or(|r| r.contains(&Doubt::NewEntity))
                    && (c.status == Status::Confirmed || matches!(c.op, CorrectionOp::Replace { .. }))
            })
            .filter_map(|c| match &c.op {
                CorrectionOp::Confirm { fact } | CorrectionOp::Replace { fact, .. } => Some(fact.clone()),
                _ => None,
            })
            .collect()
    } else {
        BTreeSet::new()
    };
    for (item, st) in &state.items {
        // Redundant link parents are asked only through the open group, never as an identity merge.
        if link_parent_entities.contains(&reg.canon(item)) {
            groups.0.remove(&question_id("new_entity", item.as_str()));
            continue;
        }
        if k.scoped_identity {
            // Format 2 stamps NewEntity on every new-item reference; once those
            // doubts are settled, second pass must not invent fresh uncertainty.
            // Liveness is the live fact map: planned events never join the item
            // state. An item whose doubted fact was dropped without the doubt
            // ever being settled still qualifies.
            let canon_item = reg.canon(item);
            let mentions_item = |f: &Fact| matches!(&f.body,
                FactBody::Item { item: fact_item, .. } if reg.canon(fact_item) == canon_item);
            let has_open_new_entity = state
                .facts
                .values()
                .any(|f| f.doubts.contains(&Doubt::NewEntity) && mentions_item(f))
                || k.records.iter().any(|r| match r {
                    Record::Fact(f) if f.doubts.contains(&Doubt::NewEntity)
                        && !state.facts.contains_key(&f.id)
                        && !settled_new_entity.contains(&f.id) => mentions_item(f),
                    _ => false,
                });
            if !has_open_new_entity {
                continue;
            }
        }
        let Some(e) = reg.get(item).filter(|e| !e.confirmed) else { continue };
        let facts = || st.facts.iter().filter_map(|id| state.facts.get(id));
        // Status and due updates carry project context without changing the
        // item's assigned project. Use that context when no assignment exists.
        let project = st.project.as_ref().or_else(|| facts().rev().find_map(|f| match &f.body {
            FactBody::Item { project, .. } => project.as_ref(),
            _ => None,
        }));
        let candidates = project.map(|p| project_matches(e, p, reg, state)).unwrap_or_default();
        let id = question_id("new_entity", item.as_str());
        if candidates.is_empty() && !groups.0.contains_key(&id) {
            continue;
        }
        for f in facts() {
            groups.add("new_entity", item.as_str(), f, true, |id| Question {
                id, kind: Doubt::NewEntity, prompt: format!("New item: {}?", e.name),
                entity: Some(item.clone()), name: None, facts: vec![], options: yes_drop(), link: None,
            });
        }
        if let Some(group) = groups.0.get_mut(&id).filter(|_| !candidates.is_empty()) {
            let q = &mut group.q;
            q.prompt = format!("Create a separate item for “{}”?", e.name);
            for option in candidates.into_iter().map(AnswerOption::PickEntity) {
                if !q.options.contains(&option) {
                    q.options.insert(q.options.len() - 1, option);
                }
            }
        }
    }

    let mut out: Vec<(DateTime<FixedOffset>, Question)> = groups
        .0
        .into_values()
        .map(|mut g| {
            if !g.replaceable {
                g.q.options.retain(|o| !matches!(o, AnswerOption::NoNewEntity) && !(g.q.kind == Doubt::AmbiguousEntity && matches!(o, AnswerOption::PickEntity(_))));
            }
            (g.at, g.q)
        })
        .collect();
    out.extend(link_questions);

    let corrections: Vec<Correction> = k
        .records
        .iter()
        .filter_map(|r| if let Record::Correction(c) = r { Some(c.clone()) } else { None })
        .collect();
    for c in effective_corrections(&corrections) {
        let CorrectionSource::Model { quote, .. } = &c.source else { continue };
        if c.status != Status::Unconfirmed {
            continue;
        }
        let target = |id: &FactId| {
            k.records.iter().find_map(|r| match r {
                Record::Fact(f) if f.id == *id => Some(describe(f, reg)),
                _ => None,
            })
        };
        let what = match &c.op {
            CorrectionOp::Retract { fact } => match target(fact) {
                Some(t) => format!("drop a fact ({t})"),
                None => "drop a fact".to_string(),
            },
            CorrectionOp::Replace { fact, with, .. } => {
                let new = crate::ask::body_text(with, reg);
                match target(fact) {
                    Some(t) => format!("change a fact ({t}) to ({new})"),
                    None => format!("change a fact to ({new})"),
                }
            }
            CorrectionOp::MergeEntity { .. } => "merge two names".to_string(),
            _ => continue,
        };
        out.push((
            c.at,
            Question {
                id: question_id("model_correction", c.id.as_str()),
                kind: Doubt::ModelUnsure,
                prompt: format!("The model wants to {what}: \"{quote}\""),
                entity: None,
                name: None,
                facts: vec![c.id.clone()],
                options: yes_drop(),
                link: None,
            },
        ));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    out.into_iter().map(|(_, q)| q).collect()
}

/// One batch of owner corrections, written then rebuilt and committed.
struct Batch {
    id: BatchId,
    now: DateTime<FixedOffset>,
    records: Vec<Record>,
    entities: Vec<EntityRecord>,
}

impl Batch {
    fn new(now: DateTime<FixedOffset>) -> Batch {
        Batch { id: new_batch_id(), now, records: Vec::new(), entities: Vec::new() }
    }
    fn correct(&mut self, op: CorrectionOp) {
        self.correct_resolving(op, None);
    }
    fn correct_resolving(&mut self, op: CorrectionOp, resolves: Option<Vec<Doubt>>) {
        self.records.push(Record::Correction(Correction {
            id: new_fact_id(),
            batch: self.id.clone(),
            op,
            source: CorrectionSource::Owner,
            status: Status::Confirmed,
            resolves,
            at: self.now,
        }));
    }
    fn entity(&mut self, op: EntityOp) {
        self.entities.push(EntityRecord { batch: self.id.clone(), op, status: Status::Confirmed, at: self.now });
    }
    fn commit(self, kb: &Kb, message: &str) -> Result<BatchId> {
        let _lock = filer::write_lock(kb)?;
        self.commit_locked(kb, message)
    }
    fn commit_locked(self, kb: &Kb, message: &str) -> Result<BatchId> {
        if self.records.is_empty() && self.entities.is_empty() {
            bail!("nothing to write");
        }
        store::append_batch(kb, &self.id, &self.records, &self.entities, &[], self.now)?;
        filer::after_write_locked(kb, message)?;
        Ok(self.id)
    }
}

fn swap_entity(body: &FactBody, from: &EntityId, to: &EntityId) -> FactBody {
    let m = |id: &EntityId| if id == from { to.clone() } else { id.clone() };
    let mo = |id: &Option<EntityId>| id.as_ref().map(m);
    let mut b = body.clone();
    match &mut b {
        FactBody::Item { item, to, project, .. } => {
            *item = m(item);
            *to = mo(to);
            *project = mo(project);
        }
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => *project = mo(project),
        FactBody::Meeting { attendees, .. } => *attendees = attendees.iter().map(m).collect(),
        FactBody::Metric { .. } | FactBody::Idea { .. } | FactBody::Note { .. } => {}
    }
    b
}

/// True when every entity of `f` other than `skip` is settled in `reg`: it is
/// confirmed, the note supports it, and (people, projects) a name written in
/// the quote resolves to it exactly.
fn others_settled(w: &Memory, reg: &Registry, f: &Fact, skip: &[&EntityId]) -> bool {
    let note_text = w.notes.iter().find(|n| n.id == f.note).map_or(f.quote.as_str(), |n| n.text.as_str());
    let (note, quote) = (fold(note_text), fold(&f.quote));
    fact_entities(f).iter().filter(|id| !skip.contains(id)).all(|id| {
        let Some(e) = reg.get(id) else { return true };
        if !e.confirmed {
            return false;
        }
        let names: Vec<&String> = std::iter::once(&e.name).chain(e.aliases.iter()).collect();
        let supported = names.iter().any(|n| crate::extract::appears(&note, &fold(n)));
        let in_quote = e.kind == EntityKind::Item
            || names.iter().any(|n| {
                crate::extract::appears(&quote, &fold(n)) && reg.resolve(e.kind, n) == Resolution::Known(e.id.clone())
            });
        supported && in_quote
    })
}

fn answer_link(kb: &Kb, q: &Question, choice: &AnswerOption, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let link = q.link.as_ref().context("not a link question")?;
    let all: Vec<AssertionId> = link.candidates.iter().map(|c| c.assertion.clone()).collect();
    let children: BTreeSet<EntityId> = link.candidates.iter().map(|c| c.child.clone()).collect();
    let (confirm, reject, dismiss) = match choice {
        AnswerOption::LinkBoth => (all.clone(), Vec::new(), Vec::new()),
        AnswerOption::LinkSubset(picked) => {
            if picked.is_empty() || !picked.iter().all(|id| children.contains(id)) {
                bail!("that subset is not offered for this question");
            }
            let chosen: BTreeSet<&EntityId> = picked.iter().collect();
            let confirm = link.candidates.iter().filter(|c| chosen.contains(&c.child)).map(|c| c.assertion.clone()).collect();
            let reject = link.candidates.iter().filter(|c| !chosen.contains(&c.child)).map(|c| c.assertion.clone()).collect();
            (confirm, reject, Vec::new())
        }
        AnswerOption::LinkNeither => (Vec::new(), all.clone(), Vec::new()),
        AnswerOption::LinkDismiss => (Vec::new(), Vec::new(), all),
        _ => bail!("that answer is not offered for this question"),
    };
    save_link_answer(kb, &q.id, link, confirm, reject, dismiss, now)
}

/// Re-check that the displayed revision and every displayed candidate still
/// describe this exact grouped question.
pub fn link_answer_preview(
    m: &Memory, question_id: &str, revision: &str, candidate_ids: &[AssertionId],
) -> Result<LinkQuestion> {
    let refresh = || feedback::RefreshRequired("The link question changed; reload before saving.".into());
    let link = derive(&m.k, &m.reg, &m.st).into_iter()
        .find(|q| q.id == question_id)
        .and_then(|q| q.link)
        .ok_or_else(refresh)?;
    let ids: BTreeSet<_> = candidate_ids.iter().collect();
    if link.revision != revision || ids.len() != candidate_ids.len()
        || ids != link.candidate_ids.iter().collect()
    {
        return Err(refresh().into());
    }
    Ok(link)
}

/// Save an arbitrary subset of the previewed assertion IDs, not indices into a
/// menu or entity IDs shared by multiple assertions.
pub fn answer_link_subset(
    kb: &Kb, question_id: &str, revision: &str, candidate_ids: &[AssertionId],
    picked: &[AssertionId], dismiss: bool, now: DateTime<FixedOffset>,
) -> Result<BatchId> {
    let m = Memory::shared(kb)?;
    let link = link_answer_preview(&m, question_id, revision, candidate_ids)?;
    let chosen: BTreeSet<_> = picked.iter().collect();
    if chosen.len() != picked.len()
        || (dismiss && !chosen.is_empty())
        || !chosen.iter().all(|id| link.candidate_ids.contains(id))
    {
        return Err(feedback::RefreshRequired("That selection is not part of this question.".into()).into());
    }
    if dismiss {
        return save_link_answer(kb, question_id, &link, vec![], vec![], link.candidate_ids.clone(), now);
    }
    let (confirm, reject) = link.candidate_ids.iter().cloned().partition(|id| chosen.contains(id));
    save_link_answer(kb, question_id, &link, confirm, reject, vec![], now)
}

fn save_link_answer(
    kb: &Kb, question_id: &str, link: &LinkQuestion, confirm: Vec<AssertionId>,
    reject: Vec<AssertionId>, dismiss: Vec<AssertionId>, now: DateTime<FixedOffset>,
) -> Result<BatchId> {
    // Confirming any link to this parent affirms the parent entity itself. In every
    // terminal outcome the bundled NewEntity doubt on parent facts is settled so it
    // never re-emerges as a separate question; parent facts are never retracted and
    // identity is not confirmed by reject/dismiss.
    let confirm_parent = !confirm.is_empty();
    let parent = link.parent.clone();
    feedback::decide_with_corrections(
        kb,
        &feedback::DecisionRequest {
            expected_revision: link.revision.clone(),
            candidate_ids: link.candidate_ids.clone(),
            confirm,
            reject,
            dismiss,
            forget: Vec::new(),
            exclude: false,
        },
        now,
        move |m, batch_id| {
            link_answer_preview(m, question_id, &link.revision, &link.candidate_ids)?;
            let parent_canon = m.reg.canon(&parent);
            let mut fact_ids: Vec<FactId> = m.st.facts.values()
                .filter(|f| f.doubts.contains(&Doubt::NewEntity) && matches!(&f.body,
                    FactBody::Item { item, .. } if m.reg.canon(item) == parent_canon))
                .map(|f| f.id.clone())
                .collect();
            fact_ids.sort();
            fact_ids.dedup();
            let mut records = Vec::new();
            let mut push = |op: CorrectionOp, resolves: Option<Vec<Doubt>>| {
                records.push(Record::Correction(Correction {
                    id: new_fact_id(),
                    batch: batch_id.clone(),
                    op,
                    source: CorrectionSource::Owner,
                    status: Status::Confirmed,
                    resolves,
                    at: now,
                }));
            };
            if confirm_parent && m.reg.get(&parent).is_some_and(|e| !e.confirmed) {
                push(CorrectionOp::ConfirmEntity { entity: parent.clone() }, None);
            }
            for fid in fact_ids {
                push(CorrectionOp::Confirm { fact: fid }, Some(vec![Doubt::NewEntity]));
            }
            Ok(records)
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FactDetail {
    pub fact: FactId,
    pub description: String,
    pub note: NoteId,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExcerptDetail {
    pub child: EntityId,
    pub assertion: AssertionId,
    pub note: NoteId,
    pub quote: String,
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkDetails {
    pub question: String,
    pub parent: EntityId,
    pub facts: Vec<FactDetail>,
    pub excerpts: Vec<ExcerptDetail>,
}

/// Affected facts and verbatim source excerpts of a grouped link question, on demand.
pub fn link_details(kb: &Kb, question_id: &str) -> Result<LinkDetails> {
    let w = Memory::shared(kb)?;
    let q = derive(&w.k, &w.reg, &w.st)
        .into_iter()
        .find(|q| q.id == question_id && q.link.is_some())
        .context("This question changed. Please reload.")?;
    let link = q.link.as_ref().expect("checked");
    let facts = q.facts.iter().filter_map(|fid| w.st.facts.get(fid)).map(|f| FactDetail {
        fact: f.id.clone(),
        description: describe(f, &w.reg),
        note: f.note.clone(),
        quote: f.quote.clone(),
    }).collect();
    let mut excerpts = Vec::new();
    for c in &link.candidates {
        for ex in &c.excerpts {
            excerpts.push(ExcerptDetail {
                child: c.child.clone(),
                assertion: c.assertion.clone(),
                note: ex.note.clone(),
                quote: ex.quote.clone(),
                explicit: c.explicit,
            });
        }
    }
    Ok(LinkDetails { question: q.id, parent: link.parent.clone(), facts, excerpts })
}

/// Write the owner's answer to `q` as one batch of corrections.
pub fn answer(kb: &Kb, q: &Question, choice: &AnswerOption, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let offered = q.options.contains(choice)
        || (q.kind == Doubt::RelativeDate && matches!(choice, AnswerOption::SetDate(_)))
        || (q.link.is_some() && matches!(choice, AnswerOption::LinkSubset(_)));
    if !offered {
        bail!("that answer is not offered for this question");
    }
    if q.link.is_some() || matches!(
        choice,
        AnswerOption::LinkBoth
            | AnswerOption::LinkSubset(_)
            | AnswerOption::LinkNeither
            | AnswerOption::LinkDismiss
    ) {
        return answer_link(kb, q, choice, now);
    }
    let _lease = filer::write_lock(kb)?;
    let w = Memory::load(kb)?;
    answer_non_link_locked(kb, &w, q, choice, now)
}

/// A new-entity answer actually merges identities; ambiguity answers instead
/// repoint particular facts and must not be presented as a whole-identity merge.
pub fn answer_identity_pair<'a>(q: &'a Question, choice: &'a AnswerOption) -> Option<(&'a EntityId, &'a EntityId)> {
    match (q.kind, &q.entity, choice) {
        (Doubt::NewEntity, Some(from), AnswerOption::PickEntity(into)) => Some((from, into)),
        _ => None,
    }
}

pub fn answer_identity(
    kb: &Kb, question_id: &str, from: &EntityId, into: &EntityId, revision: &str,
    now: DateTime<FixedOffset>,
) -> Result<BatchId> {
    let _lease = filer::write_lock(kb)?;
    let m = Memory::load(kb)?;
    let refresh = || feedback::RefreshRequired("The question changed; preview the merge again.".into());
    let q = derive(&m.k, &m.reg, &m.st).into_iter().find(|q| q.id == question_id).ok_or_else(refresh)?;
    let choice = q.options.iter().find(|choice| answer_identity_pair(&q, choice) == Some((from, into)))
        .ok_or_else(refresh)?;
    let write_at = feedback::merge_write_at(&m.k, from, into, now);
    let ended_at = now.max(write_at);
    let impact = m.identity_impact_at(from, into, ended_at)?;
    if impact.revision != revision {
        return Err(refresh().into());
    }
    if !impact.compatible || impact.cycle_risk {
        bail!("this identity merge is not safe to apply");
    }
    let batch = answer_non_link_locked(kb, &m, &q, choice, write_at)?;
    let after = Memory::load(kb)?;
    if after.reg.get(from).map(|e| e.id.clone()) != Some(after.reg.get(into).map(|e| e.id.clone()).unwrap_or_else(|| into.clone())) {
        bail!("merge did not apply");
    }
    Ok(batch)
}

fn answer_non_link_locked(kb: &Kb, w: &Memory, q: &Question, choice: &AnswerOption, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let mut b = Batch::new(now);
    let ambiguous = q.kind == Doubt::AmbiguousEntity;
    // The generic "Please check" question has no entity: its prompt showed the whole interpretation.
    let entity_q = matches!(q.kind, Doubt::AmbiguousEntity | Doubt::NewEntity) && q.entity.is_some();
    // This answer's alias, merge or confirmation applied to a copy of the registry.
    let mut preview = w.reg.clone();
    let mut skip: Vec<&EntityId> = q.entity.iter().collect();
    if entity_q {
        match (choice, &q.entity, &q.name) {
            (AnswerOption::Yes, Some(e), Some(n)) if ambiguous => preview.alias(e, n),
            (AnswerOption::Yes, Some(e), _) => preview.confirm(e),
            (AnswerOption::PickEntity(p), Some(_), Some(n)) if ambiguous => {
                preview.alias(p, n);
                skip.push(p);
            }
            (AnswerOption::PickEntity(p), Some(e), _) => {
                preview.merge(e, p);
                skip.push(p);
            }
            _ => {}
        }
    }
    // The doubt this answer settles on `f`: only when no other entity of `f` is open.
    let resolves_for = |f: &FactId| {
        let settled = !entity_q || w.st.facts.get(f).is_none_or(|f| others_settled(w, &preview, f, &skip));
        Some(if settled { vec![q.kind] } else { vec![] })
    };
    let entity = |q: &Question| q.entity.clone().context("question has no entity");
    match choice {
        AnswerOption::Drop => q.facts.iter().for_each(|f| b.correct(CorrectionOp::Retract { fact: f.clone() })),
        AnswerOption::Yes | AnswerOption::KeepDate => {
            for f in &q.facts {
                let r = resolves_for(f);
                if r.as_ref().is_some_and(|r| !r.is_empty()) || !entity_q {
                    b.correct_resolving(CorrectionOp::Confirm { fact: f.clone() }, r);
                }
            }
            match (&q.entity, &q.name) {
                (Some(e), Some(name)) if ambiguous => b.entity(EntityOp::Alias { id: e.clone(), alias: name.clone() }),
                (Some(e), _) if q.kind == Doubt::NewEntity => b.correct(CorrectionOp::ConfirmEntity { entity: e.clone() }),
                _ => {}
            }
        }
        AnswerOption::NoNewEntity => {
            let old = entity(q)?;
            let name = q.name.clone().context("question has no name")?;
            let kind = w.reg.get(&old).context("entity no longer exists")?.kind;
            let new = entity_id(kind, &name);
            if w.reg.get(&new).is_none() {
                b.entity(EntityOp::Create { id: new.clone(), kind, name });
            }
            b.correct(CorrectionOp::ConfirmEntity { entity: new.clone() });
            for id in &q.facts {
                if let Some(f) = w.st.facts.get(id) {
                    b.correct_resolving(CorrectionOp::Replace { fact: id.clone(), with: swap_entity(&f.body, &old, &new), when: None }, resolves_for(id));
                }
            }
        }
        AnswerOption::PickEntity(pick) => {
            let old = entity(q)?;
            if ambiguous {
                for id in &q.facts {
                    if let Some(f) = w.st.facts.get(id) {
                        b.correct_resolving(CorrectionOp::Replace { fact: id.clone(), with: swap_entity(&f.body, &old, pick), when: None }, resolves_for(id));
                    }
                }
                if let Some(name) = &q.name {
                    b.entity(EntityOp::Alias { id: pick.clone(), alias: name.clone() });
                }
            } else {
                b.correct(CorrectionOp::MergeEntity { from: old, into: pick.clone() });
                for f in &q.facts {
                    if resolves_for(f).is_some_and(|r| !r.is_empty()) {
                        b.correct_resolving(CorrectionOp::Confirm { fact: f.clone() }, resolves_for(f));
                    }
                }
            }
        }
        AnswerOption::SetDate(when) => {
            for id in &q.facts {
                if let Some(f) = w.st.facts.get(id) {
                    b.correct_resolving(CorrectionOp::Replace { fact: id.clone(), with: f.body.clone(), when: Some(when.clone()) }, resolves_for(id));
                }
            }
        }
        _ => bail!("that answer is not offered for this question"),
    }
    b.commit_locked(kb, &format!("answer question {}", q.id))
}

/// Owner Retract of one fact.
pub fn retract(kb: &Kb, fact: &FactId, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let w = Memory::shared(kb)?;
    if !w.st.facts.contains_key(fact) {
        bail!("no such fact: {fact}");
    }
    let mut b = Batch::new(now);
    b.correct(CorrectionOp::Retract { fact: fact.clone() });
    let batch = b.commit(kb, &format!("retract fact {fact}"))?;
    let _ = crate::summaries::after_change(kb);
    Ok(batch)
}

pub fn parse_when(s: &str) -> Result<When> {
    let day = |t: &str| NaiveDate::parse_from_str(t.trim(), "%Y-%m-%d").with_context(|| format!("not a date (YYYY-MM-DD): {t}"));
    match s.split_once("..") {
        Some((a, z)) => Ok(When::Range { from: day(a)?, to: day(z)? }),
        None => Ok(When::Day(day(s)?)),
    }
}

fn valid_fields(body: &FactBody) -> &'static [&'static str] {
    match body {
        FactBody::Item { .. } => &["owner", "status", "due", "project", "when"],
        FactBody::Decision { .. } => &["project", "when"],
        FactBody::Shipped { .. } => &["status", "project", "when"],
        FactBody::Idea { .. } => &["status", "when"],
        FactBody::Metric { .. } | FactBody::Meeting { .. } | FactBody::Note { .. } => &["when"],
    }
}

fn lookup(reg: &Registry, kind: EntityKind, value: &str) -> Result<EntityId> {
    match reg.resolve(kind, value) {
        Resolution::Known(id) => Ok(id),
        _ => bail!("no {} matches \"{value}\"; give an exact name", kind_word(kind)),
    }
}

fn parse_status<T: serde::de::DeserializeOwned>(value: &str, valid: &str) -> Result<T> {
    let v = value.trim().to_lowercase().replace('-', "_");
    serde_json::from_value(serde_json::Value::String(v)).map_err(|_| anyhow::anyhow!("unknown status \"{value}\"; use one of: {valid}"))
}

/// Replace one field of a fact, keeping the rest of its current body.
pub fn replace_field(kb: &Kb, fact: &FactId, field: &str, value: &str, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let w = Memory::shared(kb)?;
    let f = w.st.facts.get(fact).with_context(|| format!("no such fact: {fact}"))?;
    let mut body = f.body.clone();
    let mut when = None;
    edit_field(&w.reg, &mut body, &mut when, field, value)?;
    let mut b = Batch::new(now);
    b.correct(CorrectionOp::Replace { fact: fact.clone(), with: body, when });
    b.commit(kb, &format!("fix {field} of fact {fact}"))
}

fn edit_field(reg: &Registry, body: &mut FactBody, when: &mut Option<When>, field: &str, value: &str) -> Result<()> {
    let valid = valid_fields(body);
    if !valid.contains(&field) {
        bail!("cannot set `{field}` on a {} fact; valid fields: {}", body.type_name(), valid.join(", "));
    }
    match (field, body) {
        ("when", _) => *when = Some(parse_when(value)?),
        ("owner", FactBody::Item { to, .. }) => *to = Some(lookup(reg, EntityKind::Person, value)?),
        ("due", FactBody::Item { due, .. }) => *due = Some(parse_when(value)?),
        ("status", FactBody::Item { to_status, .. } | FactBody::Shipped { to_status, .. }) => {
            *to_status = Some(parse_status(value, "open, in_progress, blocked, done, dropped")?)
        }
        ("status", FactBody::Idea { to_status, .. }) => *to_status = Some(parse_status(value, "open, parked, done")?),
        ("project", FactBody::Item { project, .. } | FactBody::Decision { project, .. } | FactBody::Shipped { project, .. }) => {
            *project = Some(lookup(reg, EntityKind::Project, value)?)
        }
        _ => unreachable!("field checked against valid_fields"),
    }
    Ok(())
}

#[derive(serde::Serialize)]
pub struct EditTarget {
    pub note: NoteId,
    pub quote: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge: Option<state::WorkMerge>,
    pub version: String,
    pub fields: &'static [&'static str],
    pub kind: &'static str,
    pub title: String,
    pub values: BTreeMap<String, String>,
}

fn version(f: &Fact, reg: &Registry) -> Result<String> {
    // The review also shows registry-resolved names, which can change independently.
    let fields = crate::ask::fact_item(f, reg).fields;
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&(f, fields))?)))
}

/// Resolve saved answer citations against the live knowledge base.
pub fn edit_targets(kb: &Kb, ids: &[FactId]) -> Result<BTreeMap<FactId, EditTarget>> {
    targets_for(Memory::shared(kb)?.as_ref(), ids)
}

fn targets_for(w: &Memory, ids: &[FactId]) -> Result<BTreeMap<FactId, EditTarget>> {
    let mut targets = BTreeMap::new();
    for id in ids {
        let Some(f) = w.st.facts.get(id) else { continue };
        let item = crate::ask::fact_item(f, &w.reg);
        let data = item.fields.unwrap_or_default();
        let fields = valid_fields(&f.body);
        let mut values = BTreeMap::new();
        for &field in fields {
            if let Some(v) = data[field].as_str() {
                values.insert(field.into(), v.into());
            }
        }
        if let Some(date) = item.date {
            values.insert("when".into(), f.when.as_ref().map(fmt_when).unwrap_or_else(|| date.to_string()));
        }
        targets.insert(id.clone(), EditTarget {
            note: f.note.clone(), quote: f.quote.clone(), merge: w.st.work_merges.get(id).cloned(),
            version: version(f, &w.reg)?, fields, kind: f.body.type_name(),
            title: data["title"].as_str().unwrap_or(&item.text).into(), values,
        });
    }
    Ok(targets)
}

/// Link two reviewed sources without replacing either fact or settling its doubts.
pub fn merge_work(
    kb: &Kb, primary: &FactId, secondary: &FactId, primary_version: &str, secondary_version: &str,
    now: DateTime<FixedOffset>,
) -> Result<BatchId> {
    if primary == secondary { bail!("Choose two different facts."); }
    let _lock = filer::write_lock(kb)?;
    let w = Memory::shared(kb)?;
    for (id, expected) in [(primary, primary_version), (secondary, secondary_version)] {
        let f = w.st.facts.get(id).context("This fact is gone. Refresh the answer.")?;
        if version(f, &w.reg)? != expected { bail!("This fact changed. Refresh the answer before merging."); }
        if !state::is_work(&f.body) { bail!("Only tasks and releases can be merged."); }
        if w.st.work_merges.contains_key(id) { bail!("This fact is already merged. Refresh the answer."); }
    }
    let mut batch = Batch::new(now);
    batch.correct(CorrectionOp::MergeWork { primary: primary.clone(), secondary: secondary.clone() });
    batch.commit_locked(kb, "merge duplicate work")
}

#[derive(serde::Deserialize)]
pub struct FactEdit {
    pub version: String,
    pub edits: BTreeMap<String, String>,
}

#[derive(serde::Serialize)]
pub struct SavedEdits {
    pub batch: BatchId,
    pub targets: BTreeMap<FactId, EditTarget>,
}

/// Validate all rows under the write lock and rebuild only once for the batch.
pub fn correct_facts(kb: &Kb, changes: BTreeMap<FactId, FactEdit>, now: DateTime<FixedOffset>) -> Result<SavedEdits> {
    if changes.is_empty() { bail!("No changes to apply."); }
    let _lock = filer::write_lock(kb)?;
    let mut w = Memory::load(kb)?;
    let mut batch = Batch::new(now);
    let ids: Vec<_> = changes.keys().cloned().collect();
    for (fact, change) in changes {
        let f = w.st.facts.get(&fact).context("This fact is gone. Refresh the answer.")?;
        if version(f, &w.reg)? != change.version { bail!("This fact changed. Refresh the answer before editing."); }
        if change.edits.is_empty() { bail!("No changes to apply."); }
        let mut body = f.body.clone();
        let mut when = None;
        for (field, value) in change.edits {
            edit_field(&w.reg, &mut body, &mut when, &field, value.trim())
                .with_context(|| format!("{} · {field}", crate::ask::body_text(&f.body, &w.reg)))?;
        }
        // A cell edit does not approve unrelated open questions.
        batch.correct_resolving(CorrectionOp::Replace { fact, with: body, when }, Some(vec![]));
    }
    // Derive the next versions from these exact records so queued edits never
    // adopt a concurrent writer's version or need another disk read.
    w.k.records.extend(batch.records.iter().cloned());
    w.st = state::compute(&w.k, &w.notes, &w.reg);
    let targets = targets_for(&w, &ids)?;
    let batch = batch.commit_locked(kb, "correct answer fields")?;
    Ok(SavedEdits { batch, targets })
}

pub fn correct_fact(kb: &Kb, id: &FactId, expected: &str, edits: &BTreeMap<String, String>, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let change = FactEdit { version: expected.into(), edits: edits.clone() };
    Ok(correct_facts(kb, BTreeMap::from([(id.clone(), change)]), now)?.batch)
}

/// Apply only reviewed fields to the same single fact shown in the preview.
pub fn approve_edits(kb: &Kb, id: &str, prompt: &str, edits: &BTreeMap<String, String>, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let w = Memory::shared(kb)?;
    let q = derive(&w.k, &w.reg, &w.st).into_iter()
        .find(|q| q.id == id && q.prompt == prompt && q.entity.is_none() && q.facts.len() == 1)
        .context("This question changed. Please reload.")?;
    let f = w.st.facts.get(&q.facts[0]).context("This fact is gone. Please reload.")?;
    if edits.is_empty() { bail!("No changes to approve."); }
    let mut body = f.body.clone();
    let mut when = None;
    for (field, value) in edits {
        edit_field(&w.reg, &mut body, &mut when, field, value)?;
    }
    let mut batch = Batch::new(now);
    batch.correct_resolving(CorrectionOp::Replace { fact: f.id.clone(), with: body, when }, Some(vec![q.kind]));
    batch.commit(kb, "approve corrected answer")
}

/// One note that contributed to a batch, with a short plain-text preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotePreview {
    pub id: NoteId,
    pub preview: String,
}

/// A complete filing or owner batch for the Changes screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSummary {
    pub batch: BatchId,
    pub at: DateTime<FixedOffset>,
    pub notes: Vec<NotePreview>,
    /// Plain-language lines via [`describe`] for every fact written in the batch.
    pub facts: Vec<String>,
    /// True when the batch’s facts, entity creations and corrections are all gone.
    pub undone: bool,
    /// True when Undo would still retract live facts, entities, aliases, or corrections.
    pub can_undo: bool,
}

fn note_preview(text: &str) -> String {
    let line = text.lines().next().unwrap_or(text).trim();
    const MAX: usize = 120;
    if line.chars().count() <= MAX {
        line.to_string()
    } else {
        let truncated: String = line.chars().take(MAX).collect();
        format!("{truncated}…")
    }
}

fn batch_at(k: &Knowledge, batch: &BatchId) -> DateTime<FixedOffset> {
    if let Some(&at) = k.batch_ends.get(batch) {
        return at;
    }
    let mut at: Option<DateTime<FixedOffset>> = None;
    let bump = |cur: &mut Option<DateTime<FixedOffset>>, t: DateTime<FixedOffset>| {
        *cur = Some(cur.map_or(t, |x| x.max(t)));
    };
    for r in &k.records {
        match r {
            Record::Fact(f) if f.batch == *batch => bump(&mut at, f.at),
            Record::Correction(c) if c.batch == *batch => bump(&mut at, c.at),
            _ => {}
        }
    }
    for e in k.entities.iter().filter(|e| e.batch == *batch) {
        bump(&mut at, e.at);
    }
    for l in k.filed.iter().filter(|l| l.batch == *batch) {
        bump(&mut at, l.at);
    }
    for a in k.assertions.iter().filter(|a| a.batch == *batch) {
        bump(&mut at, a.at);
    }
    at.unwrap_or_else(|| DateTime::parse_from_rfc3339("1970-01-01T00:00:00+00:00").unwrap())
}

fn entity_has_alias(reg: &Registry, id: &EntityId, alias: &str) -> bool {
    reg.get(id).is_some_and(|ent| {
        let folded = fold(alias);
        ent.aliases.iter().any(|a| fold(a) == folded)
    })
}

/// Shared read of undo-relevant state so `list_batches` flags and `undo_batch`
/// agree on exactly which batches and items can still be undone.
struct UndoContext {
    active_ids: BTreeSet<AssertionId>,
    live_relationships: BTreeSet<AssertionId>,
    withdrawn: BTreeSet<AssertionId>,
    live_corrections: BTreeSet<FactId>,
}

impl UndoContext {
    fn new(k: &Knowledge, state: &State) -> Self {
        let day = relationships::projection_day(k);
        let active_ids = state.graph.supported.keys().cloned().collect();
        let live_relationships = state.graph.edges.keys().cloned()
            .chain(state.graph.supersessions.keys().cloned())
            .collect();
        let withdrawn = relationships::decision_replay(&k.assertions, day).withdrawn;
        let corrections: Vec<Correction> = k.records.iter().filter_map(|r| match r {
            Record::Correction(c) => Some(c.clone()),
            _ => None,
        }).collect();
        let live_corrections = resolve_corrections(&corrections, true)
            .into_iter().map(|c| c.id).collect();
        Self { active_ids, live_relationships, withdrawn, live_corrections }
    }

    fn assertion_live(&self, a: &Assertion) -> bool {
        match &a.body {
            AssertionBody::Decision { .. } => !self.withdrawn.contains(&a.id),
            AssertionBody::PartOf { .. } | AssertionBody::RelatedTo { .. }
            | AssertionBody::DependsOn { .. } | AssertionBody::BlockedBy { .. }
            | AssertionBody::Supersedes { .. } => self.live_relationships.contains(&a.id),
            _ => self.active_ids.contains(&a.id),
        }
    }

    /// Returns `(undone, can_undo)`. Assertion items are undone once inactive
    /// (covering Reject, Dismiss, Forget, Edit/supersession and retraction), and
    /// decision items once withdrawn by an active reversal.
    fn flags(&self, k: &Knowledge, reg: &Registry, state: &State, batch: &BatchId) -> (bool, bool) {
        let mut had = false;
        let mut all_gone = true;
        let mut can_undo = false;
        for r in &k.records {
            match r {
                Record::Fact(f) if f.batch == *batch => {
                    had = true;
                    if state.facts.contains_key(&f.id) {
                        all_gone = false;
                        can_undo = true;
                    }
                }
                Record::Correction(c) if c.batch == *batch => {
                    had = true;
                    if self.live_corrections.contains(&c.id) {
                        all_gone = false;
                        can_undo = true;
                    }
                }
                _ => {}
            }
        }
        let mut created_seen = BTreeSet::new();
        for e in k.entities.iter().filter(|e| e.batch == *batch) {
            match &e.op {
                EntityOp::Create { id, .. } if created_seen.insert(id.clone()) => {
                    had = true;
                    if reg.get(id).is_some() {
                        all_gone = false;
                        can_undo = true;
                    }
                }
                EntityOp::Alias { id, alias } => {
                    had = true;
                    if entity_has_alias(reg, id, alias) {
                        all_gone = false;
                        can_undo = true;
                    }
                }
                _ => {}
            }
        }
        for a in k.assertions.iter().filter(|a| a.batch == *batch) {
            had = true;
            let gone = !self.assertion_live(a);
            if !gone {
                all_gone = false;
                can_undo = true;
            }
        }
        (had && all_gone, can_undo)
    }
}

/// Newest-first history of complete filing and owner batches.
pub fn list_batches(k: &Knowledge, notes: &[Note], reg: &Registry, state: &State) -> Vec<BatchSummary> {
    let mut ids: BTreeSet<BatchId> = k.batch_ends.keys().cloned().collect();
    for r in &k.records {
        match r {
            Record::Fact(f) => {
                ids.insert(f.batch.clone());
            }
            Record::Correction(c) => {
                ids.insert(c.batch.clone());
            }
        }
    }
    for e in &k.entities {
        ids.insert(e.batch.clone());
    }
    for l in &k.filed {
        ids.insert(l.batch.clone());
    }
    for a in &k.assertions {
        ids.insert(a.batch.clone());
    }

    let by_id: HashMap<&NoteId, &Note> = notes.iter().map(|n| (&n.id, n)).collect();

    let name = |id: &EntityId| reg.get(id).map_or_else(|| id.to_string(), |e| e.name.clone());
    let originals: HashMap<_, _> = k.records.iter().filter_map(|r| match r {
        Record::Fact(f) => Some((&f.id, f)),
        _ => None,
    }).collect();
    let target = |id: &FactId| originals.get(id).map_or_else(|| format!("change {id}"), |f| describe(f, reg));
    let undo_ctx = UndoContext::new(k, state);
    let assertion_by_id: BTreeMap<&AssertionId, &Assertion> =
        k.assertions.iter().map(|a| (&a.id, a)).collect();

    let mut out: Vec<BatchSummary> = ids
        .into_iter()
        .map(|batch| {
            let at = batch_at(k, &batch);
            let mut note_ids: BTreeSet<NoteId> = BTreeSet::new();
            for l in k.filed.iter().filter(|l| l.batch == batch) {
                note_ids.insert(l.note.clone());
            }
            let mut facts = Vec::new();
            for r in &k.records {
                if let Record::Fact(f) = r {
                    if f.batch == batch {
                        note_ids.insert(f.note.clone());
                        facts.push(describe(f, reg));
                    }
                }
            }
            for r in &k.records {
                let Record::Correction(c) = r else { continue };
                if c.batch != batch { continue; }
                facts.push(match &c.op {
                    CorrectionOp::Confirm { fact } => format!("Confirmed {}", target(fact)),
                    CorrectionOp::Retract { fact } => format!("Reversed {}", target(fact)),
                    CorrectionOp::Replace { with, when, .. } => {
                        let date = when.as_ref().map(|w| format!(", {}", fmt_when(w))).unwrap_or_default();
                        format!("Updated {}{date}", crate::ask::body_text(with, reg))
                    }
                    CorrectionOp::MergeWork { primary, secondary } => {
                        for id in [primary, secondary] {
                            if let Some(f) = originals.get(id) {
                                note_ids.insert(f.note.clone());
                            }
                        }
                        format!("Merged {} into {}", target(secondary), target(primary))
                    }
                    CorrectionOp::ConfirmEntity { entity } => format!("Confirmed {}", name(entity)),
                    CorrectionOp::MergeEntity { from, into } => format!("Merged {} into {}", name(from), name(into)),
                    CorrectionOp::RetractEntity { entity } => format!("Removed {}", name(entity)),
                    CorrectionOp::RetractAlias { entity, alias, exclude } => {
                        if *exclude {
                            format!("Excluded alias {alias} for {}", name(entity))
                        } else {
                            format!("Removed alias {alias} from {}", name(entity))
                        }
                    }
                });
            }
            if facts.is_empty() {
                for e in k.entities.iter().filter(|e| e.batch == batch) {
                    facts.push(match &e.op {
                        EntityOp::Merge { from, into } => format!("Merged {} into {}", name(from), name(into)),
                        EntityOp::Create { name, kind, .. } => format!("Added {} {name}", kind_word(*kind)),
                        EntityOp::Alias { id, alias } => format!("Added {alias} as an alias for {}", name(id)),
                    });
                }
            }
            let batch_assertions: Vec<&Assertion> = k.assertions.iter().filter(|a| a.batch == batch).collect();
            for a in &batch_assertions {
                facts.push(describe_assertion_batch(a, reg, &assertion_by_id));
                for s in &a.sources {
                    note_ids.insert(s.note.clone());
                }
                if let AssertionBody::Decision { targets, .. } = &a.body {
                    for t in targets {
                        if let Some(ta) = assertion_by_id.get(t) {
                            for s in &ta.sources {
                                note_ids.insert(s.note.clone());
                            }
                        }
                    }
                }
            }
            let notes: Vec<NotePreview> = note_ids
                .into_iter()
                .map(|id| {
                    let preview = by_id
                        .get(&id)
                        .map(|n| note_preview(&n.text))
                        .unwrap_or_default();
                    NotePreview { id, preview }
                })
                .collect();
            let (undone, can_undo) = undo_ctx.flags(k, reg, state, &batch);
            BatchSummary { batch, at, notes, facts, undone, can_undo }
        })
        .collect();

    out.retain(|b| !b.facts.is_empty() || !b.notes.is_empty());
    out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.batch.cmp(&a.batch)));
    out
}

fn describe_assertion_batch(
    a: &Assertion,
    reg: &Registry,
    by_id: &BTreeMap<&AssertionId, &Assertion>,
) -> String {
    match &a.body {
        AssertionBody::Decision { action, targets, exclusion, .. } => {
            let verb = match action {
                DecisionAction::Confirm => "Confirmed",
                DecisionAction::Reject => "Rejected",
                DecisionAction::Dismiss => "Dismissed",
                DecisionAction::Forget => "Forgot",
                DecisionAction::Edit => "Edited",
                DecisionAction::Reverse => "Undid decision",
            };
            let mut names: Vec<String> = targets.iter().take(3).map(|t| {
                by_id.get(t).map_or_else(|| format!("target {t}"), |ta| feedback::describe_body(&ta.body, reg).0)
            }).collect();
            if targets.len() > 3 {
                names.push(format!("and {} more", targets.len() - 3));
            }
            let mut line = format!("{verb} {}", names.join(", "));
            if exclusion.is_some() {
                line.push_str("; excluded from relearning in this scope");
            }
            line
        }
        _ => {
            let (text, _) = feedback::describe_body(&a.body, reg);
            if a.status == Status::Unconfirmed {
                format!("Proposed: {text}")
            } else {
                text
            }
        }
    }
}

/// Undo a batch by appending records: retractions for legacy rows and
/// `Decision` reversals (or withdrawals) for assertion rows, all committed in ONE
/// completed correction batch before a single end marker. Re-reading under the
/// writer lease keeps unrelated batches and corrections untouched.
pub fn undo_batch(kb: &Kb, batch: &BatchId, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let _lease = filer::write_lock(kb)?;
    let w = Memory::load(kb)?;
    let ctx = UndoContext::new(&w.k, &w.st);

    let batch_id = new_batch_id();
    let mut b = Batch { id: batch_id.clone(), now, records: Vec::new(), entities: Vec::new() };
    for r in &w.k.records {
        match r {
            Record::Fact(f) if f.batch == *batch && w.st.facts.contains_key(&f.id) => {
                b.correct(CorrectionOp::Retract { fact: f.id.clone() });
            }
            Record::Correction(c) if c.batch == *batch && ctx.live_corrections.contains(&c.id) => {
                b.correct(CorrectionOp::Retract { fact: c.id.clone() });
            }
            _ => {}
        }
    }
    let mut created = BTreeSet::new();
    for e in w.k.entities.iter().filter(|e| e.batch == *batch) {
        match &e.op {
            EntityOp::Create { id, .. } if created.insert(id.clone()) && w.reg.get(id).is_some() => {
                b.correct(CorrectionOp::RetractEntity { entity: id.clone() });
            }
            EntityOp::Alias { id, alias } if entity_has_alias(&w.reg, id, alias) => {
                b.correct(CorrectionOp::RetractAlias { entity: id.clone(), alias: alias.clone(), exclude: false })
            }
            _ => {}
        }
    }

    let day = relationships::projection_day(&w.k);
    let mut to_reverse: Vec<AssertionId> = Vec::new();
    let mut to_forget: Vec<AssertionId> = Vec::new();
    for a in w.k.assertions.iter().filter(|a| a.batch == *batch) {
        if matches!(a.body, AssertionBody::Decision { .. }) {
            if ctx.assertion_live(a) {
                to_reverse.push(a.id.clone());
            }
        } else if ctx.assertion_live(a) {
            to_forget.push(a.id.clone());
        }
    }
    to_reverse.sort();
    to_forget.sort();

    let mut dec_assertions: Vec<Assertion> = Vec::new();
    let make = |action: DecisionAction, targets: Vec<AssertionId>, predecessor_heads: Vec<AssertionId>| {
        let project = targets.first()
            .and_then(|id| w.k.assertions.iter().find(|a| &a.id == id))
            .and_then(|a| a.project.clone());
        Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: kb.device.clone(),
            batch: batch_id.clone(),
            at: now,
            origin: crate::assertions::AssertionOrigin::Owner,
            status: Status::Confirmed,
            project,
            generated_from: None,
            body: AssertionBody::Decision {
                action,
                targets,
                predecessor_heads,
                exclusion: None,
            },
            valid_from: None,
            valid_until: None,
            sources: vec![],
            depends_on: vec![],
            replaces: vec![],
        }
    };
    if !to_reverse.is_empty() {
        dec_assertions.push(make(DecisionAction::Reverse, to_reverse, vec![]));
    }
    if !to_forget.is_empty() {
        let heads = relationships::causal_predecessor_heads(&w.k.assertions, day, &to_forget);
        dec_assertions.push(make(DecisionAction::Forget, to_forget, heads));
    }

    if b.records.is_empty() && dec_assertions.is_empty() {
        bail!("no such batch, or nothing in it to undo: {batch}");
    }
    store::append_batch_with_assertions(kb, &batch_id, &b.records, &b.entities, &[], &dec_assertions, now)?;
    filer::after_write_locked(kb, &format!("undo batch {batch}"))?;
    let _ = crate::summaries::after_change(kb);
    Ok(batch_id)
}
