use crate::{
    ask::{self, Bundle, BundleItem, QueryPlan},
    config::Config,
    entities::{Entity, EntityKind, Registry, Resolution},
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
pub mod retrieval;
pub use retrieval::{snapshot_revision, Evidence, Intent, SearchPage, SearchRequest};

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

    /// Filing uses the shared search path and keeps gather evidence.
    pub fn filing_search(
        &self,
        kb: &Kb,
        batch: &[Note],
        cfg: &Config,
    ) -> Result<(BatchContext, retrieval::SearchPage)> {
        let ctx = self.filing(batch, cfg);
        let project = filing_project(self, batch);
        let page = self.search(kb, retrieval::filing_request(batch, project.clone(), 6_000))?;
        Ok((
            extract::with_search_evidence(
                ctx,
                &page,
                &self.notes,
                &self.st.facts,
                batch,
                project.as_deref(),
                &self.reg,
                &self.st,
            ),
            page,
        ))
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
        self.retrieve_snapshot(None, idx, plan, budget)
    }

    pub fn retrieve_on(&self, kb: &Kb, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        anyhow::ensure!(plan.known_at.is_none(), "use Memory::retrieve_history for a recorded-time cutoff");
        self.retrieve_snapshot(Some(kb), idx, plan, budget)
    }

    pub fn retrieve_history(kb: &Kb, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        let cutoff = plan.known_at.ok_or_else(|| anyhow::anyhow!("historical retrieval requires known_at"))?;
        Self::known_at(kb, cutoff)?.retrieve_snapshot(Some(kb), idx, plan, budget)
    }

    fn retrieve_snapshot(&self, kb: Option<&Kb>, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        let bundle = if !self.k.scoped_identity && plan.known_at.is_none() && plan.effective_on.is_none() {
            ask::try_retrieve(idx, &self.st, &self.reg, plan, &self.waiting(), budget)?
        } else {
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
            ask::try_retrieve_temporal(idx, state, &self.reg, plan, &waiting, budget, &self.k, &self.notes)?
        };
        let intent = match plan.mode {
            ask::Mode::History => retrieval::Intent::History,
            ask::Mode::Search => retrieval::Intent::Discovery,
            ask::Mode::Current => retrieval::Intent::Current,
        };
        let text = plan.terms.iter().chain(plan.entities.iter()).cloned().collect::<Vec<_>>().join(" ");
        let project = ask_project(self, plan);
        let page = retrieval::search(
            self,
            kb,
            Some(idx),
            &retrieval::ask_request(
                intent,
                if text.is_empty() { plan.entities.join(" ") } else { text },
                plan.entities.clone(),
                project.clone(),
                plan.effective_on.map(|day| day.to_string()),
                plan.known_at.map(|at| at.to_rfc3339()),
                budget,
            ),
        )?;
        let bundle = merge_search_evidence(bundle, &page, self, budget, project.as_deref());
        Ok(match kb {
            Some(kb) if plan.known_at.is_none() => {
                crate::summaries::attach_ask_bundle(kb, self, bundle, budget, project.as_deref())
            }
            _ => bundle,
        })
    }
}

pub(crate) fn filing_project(memory: &Memory, batch: &[Note]) -> Option<String> {
    let mut projects = BTreeSet::new();
    for note in batch {
        for project in crate::evidence::named_projects(&memory.reg, &fold(&note.text)) {
            projects.insert(memory.reg.canon(&project).to_string());
        }
    }
    (projects.len() == 1).then(|| projects.into_iter().next().expect("one project"))
}

fn ask_project(memory: &Memory, plan: &QueryPlan) -> Option<String> {
    if !matches!(plan.mode, ask::Mode::Current | ask::Mode::History) {
        return None;
    }
    let mut projects = BTreeSet::new();
    for name in &plan.entities {
        match memory.reg.resolve(EntityKind::Project, name) {
            Resolution::Known(id) => {
                projects.insert(memory.reg.canon(&id).to_string());
            }
            Resolution::Ambiguous { candidates, .. } => {
                for id in candidates {
                    if memory
                        .reg
                        .get(&id)
                        .is_some_and(|entity| entity.kind == EntityKind::Project)
                    {
                        projects.insert(memory.reg.canon(&id).to_string());
                    }
                }
            }
            Resolution::New(_) => {}
        }
        match memory.reg.resolve(EntityKind::Item, name) {
            Resolution::Known(id) => {
                if let Some(project) = state::item_project(&memory.st, &id, &memory.reg) {
                    projects.insert(project.to_string());
                }
            }
            Resolution::Ambiguous { candidates, .. } => {
                for id in candidates {
                    if let Some(project) = state::item_project(&memory.st, &id, &memory.reg) {
                        projects.insert(project.to_string());
                    }
                }
            }
            Resolution::New(_) => {}
        }
    }
    (projects.len() == 1).then(|| projects.into_iter().next().expect("one project"))
}

/// Add validated note and fact search rows after the existing retrieve path.
/// Entity and state hits stay out so a search score cannot authorize identity.
fn merge_search_evidence(
    mut bundle: Bundle,
    page: &retrieval::SearchPage,
    memory: &Memory,
    budget: usize,
    project: Option<&str>,
) -> Bundle {
    let mut seen: HashSet<String> = bundle.items.iter().map(|item| item.id.clone()).collect();
    let budget_chars = budget.saturating_mul(3);
    for row in &page.rows {
        if project.is_some_and(|wanted| !retrieval::evidence_in_project(memory, row, wanted)) {
            continue;
        }
        let Some(item) = search_bundle_item(row, memory) else {
            continue;
        };
        if !seen.insert(item.id.clone()) {
            continue;
        }
        bundle.items.push(item);
        if bundle_chars(&bundle) > budget_chars {
            if let Some(dropped) = bundle.items.pop() {
                seen.remove(&dropped.id);
            }
        }
    }
    bundle
}

fn search_bundle_item(row: &retrieval::Evidence, memory: &Memory) -> Option<BundleItem> {
    if row.id.starts_with("entity:")
        || row.id.starts_with("state:")
        || row.id.starts_with("edge:")
    {
        return None;
    }
    if let Some(fact_id) = row
        .id
        .strip_prefix("fact:")
        .or_else(|| row.id.starts_with("f_").then_some(row.id.as_str()))
    {
        let fact = memory.st.facts.get(&crate::ids::FactId::new(fact_id))?;
        return Some(ask::fact_item(fact, &memory.reg));
    }
    let note_id = row
        .id
        .strip_prefix("note:")
        .or_else(|| row.id.starts_with("n_").then_some(row.id.as_str()))?;
    let note = memory.notes.iter().find(|note| note.id.as_str() == note_id)?;
    Some(BundleItem {
        id: note.id.to_string(),
        kind: "note".into(),
        text: cap_note(&note.text),
        quote: None,
        date: Some(note.captured_at.date_naive()),
        confirmed: false,
        facts: vec![],
        fields: None,
    })
}

fn cap_note(text: &str) -> String {
    const NOTE_CAP: usize = 2000;
    if text.chars().count() <= NOTE_CAP {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(NOTE_CAP).collect();
    capped.push('…');
    capped
}

fn bundle_chars(bundle: &Bundle) -> usize {
    serde_json::to_string(bundle).map_or(0, |text| text.chars().count())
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
