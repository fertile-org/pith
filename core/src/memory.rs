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
    sync::Arc,
};

mod cache;

pub(crate) fn verified_digest(snapshot: &Arc<Memory>) -> Option<Vec<u8>> {
    cache::verified_digest(snapshot)
}

pub(crate) fn remember_digest(snapshot: &Arc<Memory>, digest: Vec<u8>) {
    cache::remember_digest(snapshot, digest)
}

#[derive(Clone)]
pub struct Memory {
    pub notes: Vec<Note>,
    pub k: Knowledge,
    pub reg: Registry,
    pub st: State,
}

/// Return a matching source snapshot and SQLite reader, repairing only known freshness failures.
pub fn consistent(kb: &Kb) -> Result<(Arc<Memory>, Index)> {
    use anyhow::Context;
    use fs4::{FileExt, TryLockError};

    crate::knowledge_format::check(&kb.root)?;
    let m = Memory::shared(kb)?;
    match Index::checked_snapshot(kb, &m) {
        Ok(idx) => return Ok((m, idx)),
        Err(e) if e.is::<crate::index::NeedsRefresh>() => {}
        Err(e) => return Err(e),
    }
    drop(m);

    std::fs::create_dir_all(kb.pith_dir())?;
    let path = kb.pith_dir().join("write.lock");
    let lease = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match FileExt::try_lock(&lease) {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => anyhow::bail!("memory refresh busy, retry"),
        Err(TryLockError::Error(e)) => {
            return Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
    // A writer may have published newer records before we acquired the lease.
    let current = Memory::shared(kb)?;
    let idx = crate::index::refresh_locked(kb, &current.k, &current.notes, &current.st)
        .and_then(|_| Index::checked_snapshot(kb, &current))
        .context("cannot refresh memory, inspect the error and run pith rebuild if damaged")?;
    // A concurrent fork can briefly keep a duplicate descriptor alive after close.
    // Release explicitly before the caller can start inference.
    FileExt::unlock(&lease).with_context(|| format!("unlocking {}", path.display()))?;
    Ok((current, idx))
}

impl Memory {
    pub fn shared(kb: &Kb) -> Result<Arc<Self>> {
        let notes = inbox::read_all(kb)?;
        let knowledge = store::load_with_notes(kb, &notes)?;
        Self::observe(kb, notes, knowledge)
    }

    pub(crate) fn observe(kb: &Kb, notes: Vec<Note>, k: Knowledge) -> Result<Arc<Self>> {
        cache::observe(kb, notes, k)
    }

    /// Time the shared load path: inbox read, `load_with_notes`, snapshot build, then compare.
    /// Snapshot build times `from_parts`, the constructor used on a cache miss.
    #[doc(hidden)]
    pub fn shared_load_stages(kb: &Kb) -> Result<(Arc<Self>, u128, u128, u128, u128)> {
        let start = std::time::Instant::now();
        let notes = inbox::read_all(kb)?;
        let inbox_us = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        let knowledge = store::load_with_notes(kb, &notes)?;
        let store_us = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        let _built = Self::from_parts(notes.clone(), knowledge.clone());
        let snapshot_build_us = start.elapsed().as_micros();
        let _cached = Self::observe(kb, notes.clone(), knowledge.clone())?;
        let start = std::time::Instant::now();
        let snapshot = Self::observe(kb, notes, knowledge)?;
        let snapshot_compare_us = start.elapsed().as_micros();
        Ok((
            snapshot,
            inbox_us,
            store_us,
            snapshot_build_us,
            snapshot_compare_us,
        ))
    }

    pub fn load(kb: &Kb) -> Result<Self> {
        Ok(Arc::unwrap_or_clone(Self::shared(kb)?))
    }
    pub fn known_at(kb: &Kb, cutoff: chrono::DateTime<chrono::FixedOffset>) -> Result<Self> {
        let mut notes = inbox::read_all(kb)?;
        notes.retain(|note| note.captured_at <= cutoff);
        let k = store::load_known_at(kb, &notes, cutoff)?;
        Ok(Self::from_parts(notes, k))
    }

    pub fn from_parts(notes: Vec<Note>, mut k: Knowledge) -> Self {
        for note in &notes {
            k.captured.insert(note.id.clone(), note.captured_at);
        }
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

    pub fn memory_entries(
        &self,
        filter: &crate::feedback::MemoryFilter,
    ) -> Vec<crate::feedback::MemoryEntry> {
        crate::feedback::entries(&self.k, &self.notes, &self.reg, &self.st, filter)
    }

    pub fn decision_revision(&self) -> String {
        crate::feedback::revision(&self.k, &self.reg)
    }

    pub fn decision_preview(
        &self,
        ids: &[crate::ids::AssertionId],
    ) -> Result<crate::feedback::DecisionPreview> {
        crate::feedback::preview_decision(&self.k, &self.notes, &self.reg, &self.st, ids)
    }

    pub fn identity_impact(
        &self,
        from: &crate::ids::EntityId,
        into: &crate::ids::EntityId,
    ) -> Result<crate::feedback::IdentityImpact> {
        crate::feedback::identity_impact(self, from, into)
    }

    pub fn identity_impact_at(
        &self,
        from: &crate::ids::EntityId,
        into: &crate::ids::EntityId,
        now: chrono::DateTime<chrono::FixedOffset>,
    ) -> Result<crate::feedback::IdentityImpact> {
        crate::feedback::identity_impact_at(self, from, into, now)
    }

    pub fn approved_preferences(&self) -> Vec<&crate::assertions::Assertion> {
        crate::feedback::approved_preferences_with_registry(
            &self.k,
            &self.reg,
            crate::relationships::projection_day(&self.k),
        )
    }

    pub fn decision_conflicts(&self) -> Vec<crate::conflicts::DecisionConflict> {
        crate::conflicts::decision_conflicts(
            &self.k,
            crate::relationships::projection_day(&self.k),
        )
    }
    pub fn retrieve(&self, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        anyhow::ensure!(plan.known_at.is_none(), "use Memory::retrieve_history for a recorded-time cutoff");
        self.retrieve_snapshot(idx, plan, budget)
    }

    pub fn retrieve_history(kb: &Kb, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        let cutoff = plan.known_at.ok_or_else(|| anyhow::anyhow!("historical retrieval requires known_at"))?;
        Self::known_at(kb, cutoff)?.retrieve_snapshot(idx, plan, budget)
    }

    fn retrieve_snapshot(&self, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        if !self.k.scoped_identity && plan.known_at.is_none() && plan.effective_on.is_none() {
            return ask::try_retrieve(idx, &self.st, &self.reg, plan, &self.waiting(), budget);
        }
        let snapshot;
        let state = if let Some(day) = plan.effective_on {
            snapshot = state::compute_on(&self.k, &self.notes, &self.reg, day);
            &snapshot
        } else {
            &self.st
        };
        // A current SQLite projection cannot supply past winners or corrections.
        let waiting = if plan.known_at.is_some() || plan.effective_on.is_some() {
            Vec::new()
        } else {
            self.waiting()
        };
        ask::try_retrieve_temporal(idx, state, &self.reg, plan, &waiting, budget, &self.k, &self.notes)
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
