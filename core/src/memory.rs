use crate::{
    ask::{self, Bundle, QueryPlan},
    config::Config,
    entities::Registry,
    extract::{self, BatchContext},
    inbox::{self, Note},
    index::Index,
    kb::Kb,
    records::Outcome,
    state::{self, State},
    store::{self, Knowledge},
};
use anyhow::Result;
use std::collections::HashSet;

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
