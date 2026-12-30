//! Entity records, the registry built from them, and name resolution.

use crate::ids::{BatchId, EntityId, NoteId};
use crate::assertions::{AssertionBody, BeliefKey, DecisionAction};
use crate::records::{effective_corrections, Correction, CorrectionOp, Record, Status};
use crate::relationships::{active_assertions_for_reg, decision_replay, projection_day, registry_alias_exclusions};
use crate::state::ItemState;
use crate::store::Knowledge;
use crate::text::fold;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Person,
    Project,
    Item,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EntityOp {
    Create { id: EntityId, kind: EntityKind, name: String },
    Alias { id: EntityId, alias: String },
    Merge { from: EntityId, into: EntityId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRecord {
    pub batch: BatchId,
    #[serde(flatten)]
    pub op: EntityOp,
    pub status: Status,
    pub at: DateTime<FixedOffset>,
}

/// `person/` | `project/` | `item/` + folded name with spaces as `-` (diacritics kept).
pub fn entity_id(kind: EntityKind, name: &str) -> EntityId {
    let prefix = match kind {
        EntityKind::Person => "person",
        EntityKind::Project => "project",
        EntityKind::Item => "item",
    };
    EntityId::new(format!("{prefix}/{}", fold(name).replace(' ', "-")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    pub id: EntityId,
    pub kind: EntityKind,
    pub name: String,
    pub aliases: Vec<String>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Known(EntityId),
    New(EntityId),
    Ambiguous { best: EntityId, candidates: Vec<EntityId> },
}

#[derive(Debug, Default, Clone)]
pub struct Registry {
    entities: BTreeMap<EntityId, Entity>,
    created: HashMap<EntityId, DateTime<FixedOffset>>,
    redirect: HashMap<EntityId, EntityId>,
    retracted: BTreeSet<EntityId>,
    alias_history: BTreeMap<(EntityId, String), (BatchId, DateTime<FixedOffset>)>,
    scoped_aliases: BTreeMap<(Option<EntityId>, EntityId), BTreeSet<String>>,
    historical_scoped_aliases: BTreeMap<(Option<EntityId>, EntityId), BTreeSet<String>>,
    scoped_alias_exclusions: BTreeMap<(EntityId, EntityId), BTreeSet<String>>,
    global_alias_exclusions: BTreeMap<EntityId, BTreeSet<String>>,
    subtypes: BTreeMap<(Option<EntityId>, EntityId), String>,
    scoped_identity: bool,
}

impl Registry {
    pub fn from_records(recs: &[EntityRecord]) -> Registry {
        Registry::build(recs, &[])
    }

    /// Entity records and effective corrections as one stream ordered by
    /// (at, id): a Create comes before the other entity ops of the same
    /// instant, and corrections after them.
    fn build(recs: &[EntityRecord], corrections: &[Correction]) -> Registry {
        enum Ev<'a> {
            Rec(&'a EntityRecord),
            Corr(&'a Correction),
        }
        let mut evs: Vec<(DateTime<FixedOffset>, u8, &str, Ev)> = Vec::new();
        for r in recs {
            let rank = u8::from(!matches!(r.op, EntityOp::Create { .. }));
            evs.push((r.at, rank, "", Ev::Rec(r)));
        }
        for c in corrections {
            evs.push((c.at, 2, c.id.as_str(), Ev::Corr(c)));
        }
        evs.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        let mut reg = Registry::default();
        for (_, _, _, ev) in evs {
            match ev {
                Ev::Rec(r) => match &r.op {
                    EntityOp::Create { id, kind, name } => {
                        reg.create(id, *kind, name, r.status == Status::Confirmed, r.at)
                    }
                    EntityOp::Alias { id, alias } => {
                        reg.alias(id, alias);
                        let id = reg.canon(id);
                        if reg.get(&id).is_some_and(|e| e.aliases.iter().any(|a| fold(a) == fold(alias))) {
                            reg.alias_history.insert((id, fold(alias)), (r.batch.clone(), r.at));
                        }
                    }
                    EntityOp::Merge { from, into } => reg.merge_recorded(from, into, &r.batch, r.at),
                },
                Ev::Corr(c) => reg.apply_one(c),
            }
        }
        reg
    }

    /// Take part in resolution from now on: a Create made while validating a batch.
    pub fn add_created(&mut self, id: &EntityId, kind: EntityKind, name: &str, confirmed: bool, at: DateTime<FixedOffset>) {
        self.create(id, kind, name, confirmed, at);
    }

    /// Entity records, then merges and confirmations from the corrections in `k`.
    pub fn from_knowledge(k: &Knowledge) -> Registry {
        let corrections: Vec<Correction> = k
            .records
            .iter()
            .filter_map(|r| match r {
                Record::Correction(c) => Some(c.clone()),
                _ => None,
            })
            .collect();
        let mut reg = Registry::build(&k.entities, &effective_corrections(&corrections));
        reg.scoped_identity = k.scoped_identity;
        let day = projection_day(k);
        let replay = decision_replay(&k.assertions, day);
        let legacy = registry_alias_exclusions(&k.records);
        for scope in &replay.belief_exclusions {
            if let (Some(project), BeliefKey::Alias { subject, value }) = (&scope.project, &scope.belief) {
                reg.scoped_alias_exclusions.entry((reg.canon(project), reg.canon(subject)))
                    .or_default().insert(fold(value));
            }
        }
        for (_, scope) in &legacy {
            if let BeliefKey::Alias { subject, value } = &scope.belief {
                reg.global_alias_exclusions.entry(reg.canon(subject)).or_default().insert(fold(value));
            }
        }
        let mut blocked = Vec::new();
        for e in reg.all() {
            for value in &e.aliases {
                let body = AssertionBody::Alias { subject: e.id.clone(), value: value.clone() };
                if replay.belief_exclusions.iter().chain(legacy.iter().map(|(_, scope)| scope))
                    .any(|scope| scope.matches(&body, None, Some(&reg)))
                {
                    blocked.push((e.id.clone(), value.clone()));
                }
            }
        }
        for (id, value) in blocked {
            reg.entities.get_mut(&id).expect("registry alias subject").aliases.retain(|a| a != &value);
        }
        let owner_confirmed: BTreeSet<_> = k.assertions.iter().filter_map(|decision| {
            match &decision.body {
                AssertionBody::Decision { action: DecisionAction::Confirm, targets, .. }
                    if !replay.quarantined.contains(&decision.id) =>
                {
                    Some(targets.iter().cloned())
                }
                _ => None,
            }
        }).flatten().collect();
        for a in &k.assertions {
            if a.status != crate::records::Status::Confirmed && !owner_confirmed.contains(&a.id) {
                continue;
            }
            if let AssertionBody::Alias { subject, value } = &a.body {
                let id = reg.canon(subject);
                if reg.entities.contains_key(&id) {
                    let project = a.project.as_ref().map(|project| reg.canon(project));
                    reg.historical_scoped_aliases.entry((project, id)).or_default().insert(crate::text::nfc(value));
                }
            }
        }
        let mut assertions = active_assertions_for_reg(k, &reg, day);
        assertions.sort_by_key(|(a, _)| (a.at, &a.id));
        for (a, confirmed) in assertions {
            let project = a.project.as_ref().map(|project| reg.canon(project));
            match &a.body {
                AssertionBody::Alias { subject, value } if confirmed => {
                    let id = reg.canon(subject);
                    if reg.entities.contains_key(&id) {
                        reg.scoped_aliases.entry((project, id)).or_default().insert(crate::text::nfc(value));
                    }
                }
                AssertionBody::Subtype { subject, value } if confirmed => {
                    let id = reg.canon(subject);
                    if reg.entities.get(&id).is_some_and(|e| e.kind == EntityKind::Item) {
                        reg.subtypes.insert((project, id), value.clone());
                    }
                }
                _ => {}
            }
        }
        reg
    }

    /// Apply merges and entity corrections on top of what is already here, in order.
    pub fn apply_corrections(&mut self, corrections: &[Correction]) {
        for c in effective_corrections(corrections) {
            self.apply_one(&c);
        }
    }

    fn apply_one(&mut self, c: &Correction) {
        match &c.op {
            CorrectionOp::MergeEntity { from, into }
                if c.source == crate::records::CorrectionSource::Owner && c.status == Status::Confirmed =>
            {
                if matches!((self.get(from), self.get(into)), (Some(a), Some(b)) if a.kind == b.kind) {
                    self.merge_recorded(from, into, &c.batch, c.at);
                }
            }
            CorrectionOp::ConfirmEntity { entity } => {
                let id = self.canon(entity);
                if let Some(e) = self.entities.get_mut(&id) {
                    e.confirmed = true;
                }
            }
            // Exactly the given id: never the entity it was merged into.
            CorrectionOp::RetractEntity { entity } => {
                self.entities.remove(entity);
                self.created.remove(entity);
                self.redirect.remove(entity);
                self.retracted.insert(entity.clone());
            }
            CorrectionOp::RetractAlias { entity, alias, .. } => {
                let id = self.canon(entity);
                let f = fold(alias);
                if let Some(e) = self.entities.get_mut(&id) {
                    e.aliases.retain(|a| fold(a) != f);
                }
            }
            _ => {}
        }
    }

    /// Other entities of the same kind whose names could be this one.
    pub fn similar_to(&self, id: &EntityId) -> Vec<EntityId> {
        let Some(me) = self.get(id) else { return Vec::new() };
        let names = |e: &Entity| std::iter::once(e.name.clone()).chain(e.aliases.clone()).map(|n| fold(&n)).collect::<Vec<_>>();
        let mine = names(me);
        self.entities
            .values()
            .filter(|e| e.kind == me.kind && e.id != me.id)
            .filter(|e| names(e).iter().any(|n| mine.iter().any(|m| similar(m, n))))
            .map(|e| e.id.clone())
            .collect()
    }

    /// True when `written` could be a name for `e` without being one of them.
    pub fn could_be(&self, e: &Entity, written: &str) -> bool {
        let w = fold(written);
        std::iter::once(&e.name).chain(e.aliases.iter()).any(|n| similar(&w, &fold(n)))
    }

    fn create(&mut self, id: &EntityId, kind: EntityKind, name: &str, confirmed: bool, at: DateTime<FixedOffset>) {
        self.retracted.remove(id);
        if let Some(e) = self.entities.get_mut(id) {
            e.confirmed |= confirmed;
            return;
        }
        self.entities.insert(
            id.clone(),
            Entity { id: id.clone(), kind, name: crate::text::nfc(name), aliases: Vec::new(), confirmed },
        );
        self.created.insert(id.clone(), at);
    }

    pub(crate) fn canon(&self, id: &EntityId) -> EntityId {
        let mut cur = id.clone();
        for _ in 0..=self.redirect.len() {
            match self.redirect.get(&cur) {
                Some(next) => cur = next.clone(),
                None => break,
            }
        }
        cur
    }

    pub(crate) fn alias(&mut self, id: &EntityId, alias: &str) {
        let id = self.canon(id);
        if let Some(e) = self.entities.get_mut(&id) {
            add_alias(e, alias);
        }
    }

    pub(crate) fn merge(&mut self, from: &EntityId, into: &EntityId) {
        let (from, into) = (self.canon(from), self.canon(into));
        if from == into || !self.entities.contains_key(&into) {
            return;
        }
        let Some(gone) = self.entities.remove(&from) else { return };
        self.redirect.insert(from, into.clone());
        let target = self.entities.get_mut(&into).expect("checked");
        add_alias(target, &gone.name);
        for a in &gone.aliases {
            add_alias(target, a);
        }
    }

    fn merge_recorded(&mut self, from: &EntityId, into: &EntityId, batch: &BatchId, at: DateTime<FixedOffset>) {
        let from_id = self.canon(from);
        let before = self.get(into).map(|e| e.aliases.clone()).unwrap_or_default();
        let moved: Vec<_> = self.alias_history.iter()
            .filter(|((id, _), _)| id == &from_id)
            .map(|((_, alias), history)| (alias.clone(), history.clone()))
            .collect();
        self.merge(from, into);
        let id = self.canon(into);
        // Keep history for names that moved even when a later exclusion hid the
        // alias, so a subsequent merge can still attribute the original source.
        for (alias, history) in &moved {
            if !before.iter().any(|existing| fold(existing) == *alias) {
                self.alias_history.insert((id.clone(), alias.clone()), history.clone());
            }
        }
        if let Some(e) = self.entities.get(&id) {
            for alias in e.aliases.iter().filter(|a| !before.contains(a)) {
                let folded = fold(alias);
                if moved.iter().all(|(name, _)| name != &folded) {
                    self.alias_history.entry((id.clone(), folded)).or_insert((batch.clone(), at));
                }
            }
        }
    }

    pub(crate) fn alias_history(&self, id: &EntityId, alias: &str) -> Option<&(BatchId, DateTime<FixedOffset>)> {
        self.alias_history.get(&(self.canon(id), fold(alias)))
    }

    pub(crate) fn created_at(&self, id: &EntityId) -> Option<DateTime<FixedOffset>> {
        self.created.get(&self.canon(id)).copied()
    }

    pub(crate) fn confirm(&mut self, id: &EntityId) {
        let id = self.canon(id);
        if let Some(e) = self.entities.get_mut(&id) {
            e.confirmed = true;
        }
    }

    pub fn get(&self, id: &EntityId) -> Option<&Entity> {
        self.entities.get(&self.canon(id))
    }

    pub(crate) fn is_retracted(&self, id: &EntityId) -> bool {
        self.retracted.contains(&self.canon(id))
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values()
    }

    pub(crate) fn uses_scoped_identity(&self) -> bool {
        self.scoped_identity
    }

    /// Confirmed assertion aliases for this entity and project.
    pub fn scoped_aliases(&self, project: Option<&EntityId>, id: &EntityId) -> impl Iterator<Item = &str> {
        let key = (project.map(|p| self.canon(p)), self.canon(id));
        self.scoped_aliases.get(&key).into_iter().flatten().map(String::as_str)
    }

    /// Confirmed assertion aliases recorded for this entity in any project.
    pub fn scoped_alias_names(&self, id: &EntityId) -> impl Iterator<Item = &str> {
        let id = self.canon(id);
        self.scoped_aliases.iter()
            .filter(move |((_, subject), _)| *subject == id)
            .flat_map(|(_, names)| names.iter().map(String::as_str))
    }

    /// Confirmed assertion aliases, including ones later forgotten or excluded.
    pub fn historical_scoped_aliases(&self, project: Option<&EntityId>, id: &EntityId) -> impl Iterator<Item = &str> {
        let key = (project.map(|p| self.canon(p)), self.canon(id));
        self.historical_scoped_aliases.get(&key).into_iter().flatten().map(String::as_str)
    }

    /// Historic assertion aliases recorded for this entity in any project.
    pub fn historical_scoped_alias_names(&self, id: &EntityId) -> impl Iterator<Item = &str> {
        let id = self.canon(id);
        self.historical_scoped_aliases.iter()
            .filter(move |((_, subject), _)| *subject == id)
            .flat_map(|(_, names)| names.iter().map(String::as_str))
    }

    /// Folded alias spellings held by a scoped or global exclusion for this entity.
    pub fn excluded_alias_names(&self, id: &EntityId) -> impl Iterator<Item = &str> {
        let id = self.canon(id);
        let scoped_id = id.clone();
        let global = self.global_alias_exclusions.get(&id).into_iter().flatten().map(String::as_str);
        self.scoped_alias_exclusions.iter()
            .filter(move |((_, subject), _)| *subject == scoped_id)
            .flat_map(|(_, names)| names.iter().map(String::as_str))
            .chain(global)
    }

    /// Registry aliases withdrawn by a global owner exclusion.
    pub fn globally_excluded_aliases(&self, id: &EntityId) -> impl Iterator<Item = &str> {
        self.global_alias_exclusions.get(&self.canon(id)).into_iter().flatten().map(String::as_str)
    }

    /// True when a scoped owner exclusion hides this registry alias in `project`.
    pub fn alias_excluded_in_scope(&self, id: &EntityId, alias: &str, project: Option<&EntityId>) -> bool {
        if self.global_alias_exclusions.get(&self.canon(id)).is_some_and(|names| names.contains(&fold(alias))) {
            return true;
        }
        let Some(project) = project else { return false };
        self.scoped_alias_exclusions
            .get(&(self.canon(project), self.canon(id)))
            .is_some_and(|names| names.contains(&fold(alias)))
    }

    /// Registry aliases that remain usable for name matching in `project`.
    pub fn aliases_in_scope<'a>(
        &'a self,
        entity: &'a Entity,
        project: Option<&'a EntityId>,
    ) -> impl Iterator<Item = &'a String> + 'a {
        entity.aliases.iter().filter(move |alias| !self.alias_excluded_in_scope(&entity.id, alias, project))
    }

    pub fn subtype(&self, project: Option<&EntityId>, id: &EntityId) -> Option<&str> {
        let subject = self.canon(id);
        self.subtypes.get(&(project.map(|p| self.canon(p)), subject.clone()))
            .or_else(|| self.subtypes.get(&(None, subject)))
            .map(String::as_str)
    }

    /// A direct ID can resolve without name matching. Name resolution uses the
    /// subject's kind and project and requires a unique, confirmed exact match.
    pub fn resolve_scoped(
        &self,
        kind: EntityKind,
        name: &str,
        project: Option<&EntityId>,
        items: &BTreeMap<EntityId, ItemState>,
    ) -> Resolution {
        if let Some(e) = self.get(&EntityId::new(name)).filter(|e| e.kind == kind) {
            return Resolution::Known(e.id.clone());
        }
        let project = project.map(|p| self.canon(p));
        let q = fold(name);
        let mut exact = Vec::new();
        let mut candidates = Vec::new();
        for e in self.entities.values().filter(|e| e.kind == kind) {
            let in_scope = kind != EntityKind::Item
                || items.get(&e.id).and_then(|item| item.project.as_ref()) == project.as_ref();
            let alias_project = if kind == EntityKind::Project {
                Some(project.clone().unwrap_or_else(|| e.id.clone()))
            } else {
                project.clone()
            };
            let aliases = self.aliases_in_scope(e, alias_project.as_ref());
            let names = std::iter::once(e.name.as_str()).chain(aliases.map(String::as_str))
                .filter(|_| in_scope)
                .chain(self.scoped_aliases(project.as_ref(), &e.id).filter(|alias| {
                    kind != EntityKind::Project
                        || !self.alias_excluded_in_scope(&e.id, alias, alias_project.as_ref())
                }))
                .chain(
                    (kind == EntityKind::Project && project.is_none())
                        .then(|| self.scoped_aliases(Some(&e.id), &e.id))
                        .into_iter()
                        .flatten()
                        .filter(|alias| !self.alias_excluded_in_scope(&e.id, alias, Some(&e.id))),
                );
            let mut matched = false;
            let mut similar_name = false;
            for n in names {
                let value = fold(n);
                matched |= q == value;
                similar_name |= similar(&q, &value);
            }
            if matched {
                exact.push(e);
            } else if similar_name {
                candidates.push(e);
            }
        }
        if exact.len() == 1 && exact[0].confirmed {
            return Resolution::Known(exact[0].id.clone());
        }
        candidates.extend(exact);
        self.ambiguous_or_new(candidates, kind, name)
    }

    /// The capture ID makes same-title items distinct across notes and devices.
    pub(crate) fn captured_entity_id(
        kind: EntityKind, name: &str, note: &NoteId, project: Option<&EntityId>,
    ) -> EntityId {
        let base = entity_id(kind, name);
        let scope = project.map_or("", EntityId::as_str);
        EntityId::new(format!("{base}~{note}~{scope}"))
    }

    pub fn resolve(&self, kind: EntityKind, name: &str) -> Resolution {
        let q = fold(name);
        let mut exact = Vec::new();
        let mut candidates: Vec<&Entity> = Vec::new();
        for e in self.entities.values().filter(|e| e.kind == kind) {
            let names = || std::iter::once(&e.name).chain(e.aliases.iter()).map(|n| fold(n));
            if names().any(|n| n == q) {
                exact.push(e);
            } else if names().any(|n| similar(&q, &n)) {
                candidates.push(e);
            }
        }
        if exact.len() == 1 {
            return Resolution::Known(exact[0].id.clone());
        }
        candidates.extend(exact);
        self.ambiguous_or_new(candidates, kind, name)
    }

    fn ambiguous_or_new(&self, candidates: Vec<&Entity>, kind: EntityKind, name: &str) -> Resolution {
        if candidates.is_empty() {
            return Resolution::New(entity_id(kind, name));
        }
        let best = candidates
            .iter()
            .max_by(|a, b| (self.created[&a.id], &a.id).cmp(&(self.created[&b.id], &b.id)))
            .expect("non-empty")
            .id
            .clone();
        let mut ids: Vec<EntityId> = candidates.iter().map(|e| e.id.clone()).collect();
        ids.sort();
        Resolution::Ambiguous { best, candidates: ids }
    }
}

fn add_alias(e: &mut Entity, alias: &str) {
    let f = fold(alias);
    if f.is_empty() || fold(&e.name) == f || e.aliases.iter().any(|a| fold(a) == f) {
        return;
    }
    e.aliases.push(crate::text::nfc(alias));
}

fn strip_diacritics(s: &str) -> String {
    s.nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .map(|c| if c == 'đ' { 'd' } else { c })
        .collect()
}

/// Ambiguity rules on two distinct folded names.
fn similar(a: &str, b: &str) -> bool {
    if a == b {
        return false;
    }
    if strip_diacritics(a) == strip_diacritics(b) {
        return true;
    }
    let (short, long) = if a.chars().count() <= b.chars().count() { (a, b) } else { (b, a) };
    if short.chars().count() >= 2 && long.starts_with(short) {
        return true;
    }
    let (sw, lw): (Vec<&str>, Vec<&str>) = (short.split(' ').collect(), long.split(' ').collect());
    if sw.len() < lw.len() && lw.windows(sw.len()).any(|w| w == sw.as_slice()) {
        return true;
    }
    short.chars().count() >= 4 && levenshtein(short, long) <= 1
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}
