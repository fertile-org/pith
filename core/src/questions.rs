//! One-tap questions for unconfirmed best guesses, plus fixes and undo.
//! Answers are owner corrections: nothing on disk is edited or deleted.

use crate::entities::{entity_id, Entity, EntityKind, EntityOp, EntityRecord, Registry, Resolution};
use crate::filer;
use crate::ids::{new_batch_id, new_fact_id, BatchId, EntityId, FactId};
use crate::inbox;
use crate::kb::Kb;
use crate::records::*;
use crate::state::{self, State};
use crate::store::{self, Knowledge};
use crate::text::{fold, nfc};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDate};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerOption {
    Yes,
    NoNewEntity,
    PickEntity(EntityId),
    Drop,
    KeepDate,
    SetDate(When),
}

impl AnswerOption {
    /// Text for a menu line.
    pub fn label(&self, reg: &Registry) -> String {
        match self {
            AnswerOption::Yes => "Yes".into(),
            AnswerOption::NoNewEntity => "No, someone new".into(),
            AnswerOption::PickEntity(id) => {
                format!("No, it is {}", reg.get(id).map_or(id.as_str(), |e| e.name.as_str()))
            }
            AnswerOption::Drop => "Drop it".into(),
            AnswerOption::KeepDate => "Date is right".into(),
            AnswerOption::SetDate(w) => format!("Set date {}", fmt_when(w)),
        }
    }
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
    move |id| Question { id, kind, prompt, entity: None, name: None, facts: Vec::new(), options }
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

/// The open questions, newest first. Each is a best guess nobody has confirmed.
pub fn derive(k: &Knowledge, reg: &Registry, state: &State) -> Vec<Question> {
    let mut groups = Groups::default();
    for f in state.facts.values().filter(|f| f.status == Status::Unconfirmed) {
        for &doubt in &f.doubts {
            match doubt {
                Doubt::AmbiguousEntity | Doubt::NewEntity => entity_questions(f, doubt, reg, &mut groups),
                Doubt::RelativeDate => {
                    let when = f.when.as_ref().map_or("no date".to_string(), fmt_when);
                    let prompt = format!("\"{}\" ({}) taken as {when}. Right?", f.quote, describe(f, reg));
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
            },
        ));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    out.into_iter().map(|(_, q)| q).collect()
}

/// Everything a write needs: the facts as they stand now.
struct World {
    notes: Vec<inbox::Note>,
    k: Knowledge,
    reg: Registry,
    st: State,
}

fn world(kb: &Kb) -> Result<World> {
    let notes = inbox::read_all(kb)?;
    let k = store::load(kb)?;
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    Ok(World { notes, k, reg, st })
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
        if self.records.is_empty() && self.entities.is_empty() {
            bail!("nothing to write");
        }
        store::append_batch(kb, &self.id, &self.records, &self.entities, &[], self.now)?;
        filer::after_write(kb, message)?;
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
fn others_settled(w: &World, reg: &Registry, f: &Fact, skip: &[&EntityId]) -> bool {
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

/// Write the owner's answer to `q` as one batch of corrections.
pub fn answer(kb: &Kb, q: &Question, choice: &AnswerOption, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let offered = q.options.contains(choice)
        || (q.kind == Doubt::RelativeDate && matches!(choice, AnswerOption::SetDate(_)));
    if !offered {
        bail!("that answer is not offered for this question");
    }
    let w = world(kb)?;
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
        let settled = !entity_q || w.st.facts.get(f).is_none_or(|f| others_settled(&w, &preview, f, &skip));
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
    }
    b.commit(kb, &format!("answer question {}", q.id))
}

/// Owner Retract of one fact.
pub fn retract(kb: &Kb, fact: &FactId, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let w = world(kb)?;
    if !w.st.facts.contains_key(fact) {
        bail!("no such fact: {fact}");
    }
    let mut b = Batch::new(now);
    b.correct(CorrectionOp::Retract { fact: fact.clone() });
    b.commit(kb, &format!("retract fact {fact}"))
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
        FactBody::Decision { .. } | FactBody::Shipped { .. } => &["project", "when"],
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
    let w = world(kb)?;
    let f = w.st.facts.get(fact).with_context(|| format!("no such fact: {fact}"))?;
    let valid = valid_fields(&f.body);
    if !valid.contains(&field) {
        bail!("cannot set `{field}` on a {} fact; valid fields: {}", f.body.type_name(), valid.join(", "));
    }
    let mut body = f.body.clone();
    let mut when = None;
    match (field, &mut body) {
        ("when", _) => when = Some(parse_when(value)?),
        ("owner", FactBody::Item { to, .. }) => *to = Some(lookup(&w.reg, EntityKind::Person, value)?),
        ("due", FactBody::Item { due, .. }) => *due = Some(parse_when(value)?),
        ("status", FactBody::Item { to_status, .. }) => {
            *to_status = Some(parse_status(value, "open, in_progress, blocked, done, dropped")?)
        }
        ("status", FactBody::Idea { to_status, .. }) => *to_status = Some(parse_status(value, "open, parked, done")?),
        ("project", FactBody::Item { project, .. } | FactBody::Decision { project, .. } | FactBody::Shipped { project, .. }) => {
            *project = Some(lookup(&w.reg, EntityKind::Project, value)?)
        }
        _ => unreachable!("field checked against valid_fields"),
    }
    let mut b = Batch::new(now);
    b.correct(CorrectionOp::Replace { fact: fact.clone(), with: body, when });
    b.commit(kb, &format!("fix {field} of fact {fact}"))
}

/// Retract every record of `batch` and every entity it created. Works for
/// filer batches and for owner batches alike (undoing a fix restores the
/// state before it; undoing an undo brings the fix back).
pub fn undo_batch(kb: &Kb, batch: &BatchId, now: DateTime<FixedOffset>) -> Result<BatchId> {
    let w = world(kb)?;
    let mut b = Batch::new(now);
    for r in &w.k.records {
        match r {
            Record::Fact(f) if f.batch == *batch => b.correct(CorrectionOp::Retract { fact: f.id.clone() }),
            Record::Correction(c) if c.batch == *batch => b.correct(CorrectionOp::Retract { fact: c.id.clone() }),
            _ => {}
        }
    }
    let mut created = Vec::new();
    let mut touched = !b.records.is_empty();
    for e in w.k.entities.iter().filter(|e| e.batch == *batch) {
        touched = true;
        match &e.op {
            EntityOp::Create { id, .. } if !created.contains(id) => {
                created.push(id.clone());
                b.correct(CorrectionOp::RetractEntity { entity: id.clone() });
            }
            EntityOp::Alias { id, alias } => {
                b.correct(CorrectionOp::RetractAlias { entity: id.clone(), alias: alias.clone() })
            }
            _ => {}
        }
    }
    if !touched || b.records.is_empty() {
        bail!("no such batch, or nothing in it to undo: {batch}");
    }
    b.commit(kb, &format!("undo batch {batch}"))
}
