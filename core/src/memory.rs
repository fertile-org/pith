use crate::{
    ask::{self, Bundle, QueryPlan},
    config::Config,
    entities::{Entity, Registry},
    extract::{self, BatchContext},
    inbox::{self, Note},
    index::Index,
    kb::Kb,
    records::Outcome,
    state::{self, State},
    store::{self, Knowledge},
    text::fold,
};
use anyhow::Result;
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashSet},
};

pub struct Memory {
    pub notes: Vec<Note>,
    pub k: Knowledge,
    pub reg: Registry,
    pub st: State,
}

impl Memory {
    pub fn load(kb: &Kb) -> Result<Self> {
        Ok(Self::from_parts(inbox::read_all(kb)?, store::load(kb)?))
    }
    pub fn from_parts(notes: Vec<Note>, k: Knowledge) -> Self {
        let reg = Registry::from_knowledge(&k);
        let st = state::compute(&k, &notes, &reg);
        Self { notes, k, reg, st }
    }
    pub fn waiting(&self) -> Vec<Note> {
        let filed: HashSet<_> = self
            .k
            .filed
            .iter()
            .filter(|l| !matches!(l.outcome, Outcome::Failed { .. }))
            .map(|l| &l.note)
            .collect();
        self.notes
            .iter()
            .filter(|n| !filed.contains(&n.id))
            .cloned()
            .collect()
    }
    pub fn filing(&self, batch: &[Note], cfg: &Config) -> BatchContext {
        extract::gather(&self.k, &self.notes, batch, &self.reg, &self.st, cfg)
    }
    pub fn retrieve(&self, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        ask::try_retrieve(idx, &self.st, &self.reg, plan, &self.waiting(), budget)
    }
}

pub(crate) fn ranked<'a>(reg: &'a Registry, text: &str) -> Vec<&'a Entity> {
    let q = fold(text);
    let split = |c: char| !c.is_alphanumeric();
    let words: BTreeSet<_> = q.split(split).filter(|s| s.chars().count() >= 2).collect();
    ranked_by(reg, 64, |e| {
        let score = std::iter::once(&e.name)
            .chain(&e.aliases)
            .map(|name| {
                let n = fold(name);
                let exact = extract::appears(&q, &n);
                let overlap = n
                    .split(split)
                    .filter(|w| words.contains(*w))
                    .collect::<BTreeSet<_>>()
                    .len();
                (exact, overlap)
            })
            .max()
            .unwrap_or_default();
        (score != (false, 0)).then_some(score)
    })
}

/// Score only eligible candidates before applying the bound. Break ties by stable id.
pub(crate) fn ranked_by<S: Ord>(
    reg: &Registry,
    limit: usize,
    score: impl Fn(&Entity) -> Option<S>,
) -> Vec<&Entity> {
    let mut best = BTreeSet::new();
    for e in reg.all() {
        let Some(score) = score(e) else { continue };
        best.insert((Reverse(score), &e.id));
        if best.len() > limit {
            best.pop_last();
        }
    }
    best.into_iter().filter_map(|(_, id)| reg.get(id)).collect()
}

pub(crate) fn planner_names<'a>(reg: &'a Registry, text: &str) -> Vec<&'a str> {
    let small: Vec<_> = reg.all().take(65).map(|e| e.name.as_str()).collect();
    if small.len() <= 64 && serde_json::to_vec(&small).unwrap().len() <= 8192 {
        return small;
    }
    let mut names = Vec::new();
    let mut used = 2;
    for e in ranked(reg, text) {
        let name = e.name.as_str();
        if name.len() > 8190 || names.contains(&name) {
            continue;
        }
        let cost = serde_json::to_vec(name).unwrap().len() + usize::from(!names.is_empty());
        if used + cost <= 8192 {
            names.push(name);
            used += cost;
        }
    }
    names
}
