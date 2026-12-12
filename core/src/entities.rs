//! Entity records, the registry built from them, and name resolution.

use crate::ids::{BatchId, EntityId};
use crate::records::{effective_corrections, Correction, CorrectionOp, Record, Status};
use crate::store::Knowledge;
use crate::text::fold;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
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
}

impl Registry {
    pub fn from_records(recs: &[EntityRecord]) -> Registry {
        let mut reg = Registry::default();
        let mut sorted: Vec<&EntityRecord> = recs.iter().collect();
        sorted.sort_by_key(|r| r.at);
        for r in &sorted {
            if let EntityOp::Create { id, kind, name } = &r.op {
                reg.create(id, *kind, name, r.status == Status::Confirmed, r.at);
            }
        }
        for r in &sorted {
            match &r.op {
                EntityOp::Create { .. } => {}
                EntityOp::Alias { id, alias } => reg.alias(id, alias),
                EntityOp::Merge { from, into } => reg.merge(from, into),
            }
        }
        reg
    }

    /// Entity records, then merges and confirmations from the corrections in `k`.
    pub fn from_knowledge(k: &Knowledge) -> Registry {
        let mut reg = Registry::from_records(&k.entities);
        let corrections: Vec<Correction> = k
            .records
            .iter()
            .filter_map(|r| match r {
                Record::Correction(c) => Some(c.clone()),
                _ => None,
            })
            .collect();
        reg.apply_corrections(&corrections);
        reg
    }

    /// Apply merges and entity confirmations from corrections, in `at` order.
    pub fn apply_corrections(&mut self, corrections: &[Correction]) {
        for c in effective_corrections(corrections) {
            match &c.op {
                CorrectionOp::MergeEntity { from, into } => self.merge(from, into),
                CorrectionOp::ConfirmEntity { entity } => {
                    let id = self.canon(entity);
                    if let Some(e) = self.entities.get_mut(&id) {
                        e.confirmed = true;
                    }
                }
                CorrectionOp::RetractEntity { entity } => {
                    let id = self.canon(entity);
                    self.entities.remove(&id);
                }
                _ => {}
            }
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

    fn canon(&self, id: &EntityId) -> EntityId {
        let mut cur = id.clone();
        for _ in 0..=self.redirect.len() {
            match self.redirect.get(&cur) {
                Some(next) => cur = next.clone(),
                None => break,
            }
        }
        cur
    }

    fn alias(&mut self, id: &EntityId, alias: &str) {
        let id = self.canon(id);
        if let Some(e) = self.entities.get_mut(&id) {
            add_alias(e, alias);
        }
    }

    fn merge(&mut self, from: &EntityId, into: &EntityId) {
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

    pub fn get(&self, id: &EntityId) -> Option<&Entity> {
        self.entities.get(&self.canon(id))
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values()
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
