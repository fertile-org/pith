//! Current state computed by code from facts: corrections applied, entities
//! merged, facts folded in effective order. Output is deterministic.

use crate::assertions::{AssertionBody, EventRole};
use crate::entities::Registry;
use crate::ids::{BatchId, EntityId, FactId, NoteId};
use crate::inbox::Note;
use crate::records::*;
use crate::store::Knowledge;
use crate::text::fold;
use chrono::{DateTime, FixedOffset, NaiveDate};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Original and effective facts for one knowledge snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FactIndex {
    pub originals: BTreeMap<FactId, Fact>,
    pub effective: BTreeMap<FactId, Fact>,
    pub replaced: BTreeSet<FactId>,
    pub retracted: BTreeSet<FactId>,
}

/// Build the original/effective fact index once for a snapshot.
pub(crate) fn fact_index(k: &Knowledge) -> FactIndex {
    let originals: BTreeMap<_, _> = k
        .records
        .iter()
        .filter_map(|record| match record {
            Record::Fact(fact) => Some((fact.id.clone(), fact.clone())),
            _ => None,
        })
        .collect();
    let (effective, _, _) = effective_facts(k);
    let corrections: Vec<_> = k
        .records
        .iter()
        .filter_map(|record| match record {
            Record::Correction(correction) => Some(correction.clone()),
            _ => None,
        })
        .collect();
    let mut replaced = BTreeSet::new();
    let mut retracted = BTreeSet::new();
    for correction in effective_corrections(&corrections) {
        match correction.op {
            CorrectionOp::Replace { fact, .. } => {
                replaced.insert(fact);
            }
            CorrectionOp::Retract { fact } => {
                retracted.insert(fact);
            }
            _ => {}
        }
    }
    for id in originals.keys() {
        if !effective.contains_key(id) {
            retracted.insert(id.clone());
        }
    }
    FactIndex {
        originals,
        effective,
        replaced,
        retracted,
    }
}

/// Shared fold order: event date, capture time, then fact id.
pub(crate) fn effective_fact_order(
    fact: &Fact,
    captured: Option<DateTime<FixedOffset>>,
) -> (NaiveDate, DateTime<FixedOffset>, &FactId) {
    let cap = captured.unwrap_or(fact.at);
    let date = fact
        .when
        .as_ref()
        .map(start_of)
        .unwrap_or_else(|| cap.date_naive());
    (date, cap, &fact.id)
}

/// True when this item fact assigns the item's project.
pub(crate) fn item_sets_project(
    op: ItemOp,
    project: Option<&EntityId>,
    original_project: Option<&EntityId>,
) -> bool {
    project.is_some()
        && (matches!(op, ItemOp::Create | ItemOp::Assign | ItemOp::LinkProject)
            || project != original_project)
}

/// Effective project of an item, including project context on status/due facts.
pub(crate) fn item_project(st: &State, id: &EntityId, reg: &Registry) -> Option<EntityId> {
    if let Some(p) = st.items.get(id).and_then(|s| s.project.as_ref()) {
        return Some(reg.canon(p));
    }
    st.items.get(id).and_then(|s| {
        s.facts.iter().rev().find_map(|fid| {
            st.facts.get(fid).and_then(|f| match &f.body {
                FactBody::Item { project, .. } => project.as_ref(),
                _ => None,
            })
        })
    }).map(|p| reg.canon(p))
}

/// Item projects derived from effective facts, used before State exists.
pub(crate) fn item_projects_from_index(
    k: &Knowledge,
    reg: &Registry,
    index: &FactIndex,
) -> BTreeMap<EntityId, EntityId> {
    let planned: HashSet<_> = k.assertions.iter().filter_map(|assertion| match &assertion.body {
        AssertionBody::Event { fact, role: EventRole::Planned, .. } => Some(fact),
        _ => None,
    }).collect();
    let mut ordered: Vec<_> = index.effective.values().filter(|fact| {
        !planned.contains(&fact.id) && !matches!(fact.body, FactBody::Item { op: ItemOp::Plan, .. })
    }).collect();
    ordered.sort_by(|a, b| {
        effective_fact_order(a, k.captured.get(&a.note).copied())
            .cmp(&effective_fact_order(b, k.captured.get(&b.note).copied()))
    });
    let mut assigned: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let mut latest: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    for fact in ordered {
        let FactBody::Item { op, item, project, .. } = &fact.body else { continue };
        let Some(project) = project else { continue };
        let id = reg.canon(item);
        latest.insert(id.clone(), reg.canon(project));
        let original_project = index.originals.get(&fact.id).and_then(|original| match &original.body {
            FactBody::Item { project, .. } => project.as_ref(),
            _ => None,
        });
        if item_sets_project(*op, Some(project), original_project) {
            assigned.insert(id, reg.canon(project));
        }
    }
    for (id, project) in latest {
        assigned.entry(id).or_insert(project);
    }
    assigned
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemState {
    pub owner: Option<EntityId>,
    pub status: ItemStatus,
    pub since: Option<NaiveDate>,
    pub due: Option<When>,
    pub project: Option<EntityId>,
    pub facts: Vec<FactId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRow {
    pub project: Option<EntityId>,
    pub text: String,
    pub when: NaiveDate,
    pub in_force: bool,
    pub facts: Vec<FactId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShippedRow {
    pub status: Option<ItemStatus>,
    pub what: String,
    pub project: Option<EntityId>,
    pub impact: Option<String>,
    pub when: NaiveDate,
    pub facts: Vec<FactId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetricState {
    pub latest: (f64, Option<String>, NaiveDate),
    pub series: Vec<(NaiveDate, f64)>,
    pub facts: Vec<FactId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeetingRow {
    pub kind: Option<String>,
    pub attendees: Vec<EntityId>,
    pub when: NaiveDate,
    pub facts: Vec<FactId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IdeaRow {
    pub text: String,
    pub status: IdeaStatus,
    pub when: NaiveDate,
    pub facts: Vec<FactId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WorkMerge {
    pub primary: FactId,
    pub secondary: FactId,
    pub batch: BatchId,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub items: BTreeMap<EntityId, ItemState>,
    pub decisions: Vec<DecisionRow>,
    pub shipped: Vec<ShippedRow>,
    pub metrics: BTreeMap<String, MetricState>,
    pub meetings: Vec<MeetingRow>,
    pub ideas: Vec<IdeaRow>,
    /// Effective facts after corrections.
    pub facts: BTreeMap<FactId, Fact>,
    /// Live owner pairs indexed by either source. Both facts remain independent.
    pub work_merges: BTreeMap<FactId, WorkMerge>,
    pub graph: crate::relationships::Graph,
    /// Original and effective facts for this snapshot.
    pub(crate) facts_index: FactIndex,
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
            && self.decisions == other.decisions
            && self.shipped == other.shipped
            && self.metrics == other.metrics
            && self.meetings == other.meetings
            && self.ideas == other.ideas
            && self.facts == other.facts
            && self.work_merges == other.work_merges
            && self.graph == other.graph
    }
}

/// Drop the doubts an owner correction settles; model corrections settle none.
fn settle(f: &mut Fact, c: &Correction) {
    if c.source != CorrectionSource::Owner {
        return;
    }
    match &c.resolves {
        None => f.doubts.clear(),
        Some(r) => f.doubts.retain(|d| !r.contains(d)),
    }
}

/// Apply corrections (in `at` order, then id) to the facts of `k`.
/// Facts retracted by an unconfirmed (model-made) correction are also returned.
fn effective_facts(k: &Knowledge) -> (BTreeMap<FactId, Fact>, Vec<Fact>, BTreeMap<FactId, WorkMerge>) {
    let mut pairs = Vec::new();
    let mut facts: BTreeMap<FactId, Fact> = BTreeMap::new();
    let mut corrections: Vec<Correction> = Vec::new();
    let mut model_retracted = Vec::new();
    for r in &k.records {
        match r {
            Record::Fact(f) => {
                facts.insert(f.id.clone(), f.clone());
            }
            Record::Correction(c) => corrections.push(c.clone()),
        }
    }
    for c in effective_corrections(&corrections) {
        let owner_confirmed = c.status == Status::Confirmed;
        match &c.op {
            CorrectionOp::Retract { fact } => {
                if let Some(f) = facts.remove(fact) {
                    if c.status == Status::Unconfirmed {
                        model_retracted.push(f);
                    }
                }
            }
            CorrectionOp::Confirm { fact } => {
                if owner_confirmed {
                    if let Some(f) = facts.get_mut(fact) {
                        settle(f, &c);
                        if f.doubts.is_empty() {
                            f.status = Status::Confirmed;
                        }
                    }
                }
            }
            CorrectionOp::Replace { fact, with, when } => {
                if let Some(f) = facts.get_mut(fact) {
                    f.body = with.clone();
                    if when.is_some() {
                        f.when = when.clone();
                    }
                    settle(f, &c);
                    f.status = if c.status == Status::Confirmed && f.doubts.is_empty() {
                        Status::Confirmed
                    } else {
                        Status::Unconfirmed
                    };
                }
            }
            CorrectionOp::MergeWork { primary, secondary } => {
                if c.source == CorrectionSource::Owner && owner_confirmed && primary != secondary {
                    pairs.push(WorkMerge { primary: primary.clone(), secondary: secondary.clone(), batch: c.batch });
                }
            }
            CorrectionOp::MergeEntity { .. }
            | CorrectionOp::ConfirmEntity { .. }
            | CorrectionOp::RetractEntity { .. }
            | CorrectionOp::RetractAlias { .. } => {}
        }
    }
    // Undoing a retraction can revive an older pair. Keep the newest live
    // choice for each source, and never expose half a pair.
    let mut merges = BTreeMap::new();
    for pair in pairs.into_iter().rev() {
        if [&pair.primary, &pair.secondary].into_iter().all(|id| {
            !merges.contains_key(id) && facts.get(id).is_some_and(|f| is_work(&f.body))
        }) {
            merges.insert(pair.primary.clone(), pair.clone());
            merges.insert(pair.secondary.clone(), pair);
        }
    }
    (facts, model_retracted, merges)
}

pub(crate) fn is_work(body: &FactBody) -> bool {
    match body {
        FactBody::Item { op, .. } => *op != ItemOp::Plan,
        FactBody::Shipped { .. } => true,
        _ => false,
    }
}

struct Ctx<'a> {
    reg: &'a Registry,
}

impl Ctx<'_> {
    fn map(&self, id: &EntityId) -> EntityId {
        self.reg.get(id).map(|e| e.id.clone()).unwrap_or_else(|| id.clone())
    }
    fn map_opt(&self, id: &Option<EntityId>) -> Option<EntityId> {
        id.as_ref().map(|i| self.map(i))
    }
    fn entity_confirmed(&self, id: &EntityId) -> bool {
        self.reg.get(id).is_some_and(|e| e.confirmed)
    }
}

pub(crate) fn start_of(w: &When) -> NaiveDate {
    match w {
        When::Day(d) => *d,
        When::Range { from, .. } => *from,
    }
}

/// Facts that contributed to one row, with the confirmation of what they name.
#[derive(Default)]
struct Trace {
    facts: Vec<FactId>,
    all_confirmed: bool,
    /// True once a fact with an effect on the row was applied.
    applied: bool,
}

impl Trace {
    fn new() -> Self {
        Trace { facts: Vec::new(), all_confirmed: true, applied: false }
    }
    fn add(&mut self, f: &Fact) {
        self.facts.push(f.id.clone());
        self.all_confirmed &= f.status == Status::Confirmed;
        self.applied = true;
    }
    /// A fact the model retracted: listed and unconfirmed, but with no effect.
    fn add_retracted(&mut self, f: &Fact) {
        self.facts.push(f.id.clone());
        self.all_confirmed = false;
    }
    fn confirmed(&self, ctx: &Ctx, entities: &[&EntityId]) -> bool {
        self.all_confirmed && entities.iter().all(|e| ctx.entity_confirmed(e))
    }
}

struct ItemAcc {
    st: ItemState,
    trace: Trace,
    item: EntityId,
}

struct DecAcc {
    row: DecisionRow,
    trace: Trace,
    head: FactId,
}

struct IdeaAcc {
    row: IdeaRow,
    trace: Trace,
    key: String,
}

struct MetricAcc {
    points: Vec<(NaiveDate, f64, Option<String>)>,
    trace: Trace,
}

/// Select a single unchanged item history plus one new status or due event.
/// The index writer uses the same checks without copying the entire state.
pub(crate) fn append_isolated(
    old: &crate::memory::Memory,
    k: &Knowledge,
    notes: &[Note],
    reg: &Registry,
) -> Option<Knowledge> {
    use std::collections::HashSet;
    if k.scoped_identity != old.k.scoped_identity
        || k.records.len() != old.k.records.len() + 1
        || !crate::assertions::same_history(&old.k.assertions, &k.assertions)
        || k.entities != old.k.entities
        || old.k.entities.iter().zip(&k.entities).any(|(a, b)| a.at.offset() != b.at.offset())
        || !notes.starts_with(&old.notes)
        || old.notes.iter().zip(notes).any(|(a, b)| a.captured_at.offset() != b.captured_at.offset())
    {
        return None;
    }
    let Record::Fact(new) = k.records.last()? else { return None };
    let FactBody::Item { item, op: ItemOp::Status | ItemOp::Due, .. } = &new.body
    else { return None };
    let key = reg.get(item).map_or(item, |e| &e.id);
    let prior = old.st.items.get(key)?;
    let mut ids: HashSet<_> = prior.facts.iter().collect();
    if !ids.insert(&new.id) {
        return None;
    }
    let arrived: HashSet<_> = notes[old.notes.len()..].iter().map(|n| &n.id).collect();
    let mut local = Knowledge::default();
    let mut seen = HashSet::new();
    for (r, current) in old.k.records.iter().zip(&k.records) {
        if !r.same_source(current) {
            return None;
        }
        match r {
            Record::Fact(f) => {
                if f.id == new.id || arrived.contains(&f.note) {
                    return None;
                }
                // Every raw event must still appear unchanged in the effective trace.
                let belongs = matches!(&f.body, FactBody::Item { item, .. }
                    if reg.get(item).map_or(item, |e| &e.id) == key);
                if belongs != ids.contains(&f.id) {
                    return None;
                }
                if belongs {
                    if !seen.insert(&f.id) || old.st.facts.get(&f.id) != Some(f) {
                        return None;
                    }
                    local.records.push(r.clone());
                }
            }
            Record::Correction(c) => {
                let touches_item = match &c.op {
                    CorrectionOp::Replace { fact, .. } | CorrectionOp::Confirm { fact }
                    | CorrectionOp::Retract { fact } => ids.contains(fact),
                    CorrectionOp::MergeWork { primary, secondary } => {
                        ids.contains(primary) || ids.contains(secondary)
                    }
                    _ => false,
                };
                if ids.contains(&c.id) || touches_item {
                    return None;
                }
            }
        }
    }
    if local.records.len() != prior.facts.len() {
        return None;
    }
    local.records.push(Record::Fact(new.clone()));
    Some(local)
}

/// Fold an isolated append, returning the patched state and number of events replayed.
pub fn append_item(
    old: &crate::memory::Memory,
    k: &Knowledge,
    notes: &[Note],
    reg: &Registry,
) -> Option<(State, usize)> {
    let local = append_isolated(old, k, notes, reg)?;
    let mut patch = compute(&local, notes, reg);
    let (key, item) = patch.items.pop_first()?;
    let Record::Fact(new) = local.records.last()? else { return None };
    let mut next = old.st.clone();
    next.items.insert(key, item);
    next.facts.insert(new.id.clone(), new.clone());
    next.update_graph(k, reg);
    Some((next, local.records.len()))
}

/// Recompute affected histories and count replayed facts. A full replay counts all records, including corrections.
pub fn advance(
    old: &crate::memory::Memory,
    k: &Knowledge,
    notes: &[Note],
    reg: &Registry,
) -> (State, usize) {
    use std::collections::BTreeSet;
    if let Some(result) = append_item(old, k, notes, reg) {
        return result;
    }
    let full = || (compute(k, notes, reg), k.records.len());
    let stamps = |ns: &[Note]| {
        ns.iter()
            .map(|n| {
                (
                    n.id.clone(),
                    (
                        n.captured_at.timestamp(),
                        n.captured_at.timestamp_subsec_nanos(),
                        n.captured_at.offset().local_minus_utc(),
                    ),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let now = stamps(notes);
    let previous = stamps(&old.notes);
    if old.k.records.iter().any(|r| {
        matches!(r, Record::Fact(f)
            if !previous.contains_key(&f.note) && now.contains_key(&f.note))
    }) {
        return full();
    }
    if previous.iter().any(|(id, t)| now.get(id) != Some(t)) {
        return full();
    }

    let old_originals: BTreeMap<_, _> = old
        .k
        .records
        .iter()
        .filter_map(|r| match r {
            Record::Fact(f) => Some((&f.id, f)),
            _ => None,
        })
        .collect();
    let mut overwritten = BTreeSet::new();
    for r in &k.records {
        if let Record::Fact(f) = r {
            if let Some(prior) = old_originals.get(&f.id) {
                // Chrono compares instants, but the fallback date uses local time.
                if prior.at.offset() != f.at.offset() {
                    return full();
                }
                if prior.body != f.body {
                    overwritten.insert(f.id.clone());
                }
            }
        }
    }
    let (facts, removed, pairs) = effective_facts(k);
    let key = |f: &Fact, registry: &Registry| match &f.body {
        FactBody::Item { item, .. } => {
            Some(registry.get(item).map_or_else(|| item.clone(), |e| e.id.clone()))
        }
        _ => None,
    };
    let mut dirty = BTreeSet::new();
    for (id, f) in &old.st.facts {
        let changed_entity = f
            .body
            .entities()
            .into_iter()
            .chain(f.speaker.clone())
            .any(|e| old.reg.get(&e) != reg.get(&e));
        let changed_fact = facts.get(id).is_none_or(|new| {
            new != f || new.body.metric_bits() != f.body.metric_bits()
        });
        if changed_fact || changed_entity || overwritten.contains(id) {
            dirty.insert(key(f, &old.reg));
            if let Some(new) = facts.get(id) {
                dirty.insert(key(new, reg));
            }
        }
    }
    for (id, f) in &facts {
        if !old.st.facts.contains_key(id) {
            dirty.insert(key(f, reg));
        }
    }
    // A model-retracted fact is absent from State::facts but can mark a row
    // unconfirmed. Revisit the old partition when the trace disappears.
    let old_has_retractions = old.k.records.iter().any(|r| {
        matches!(r,
            Record::Correction(c) if matches!(c.op, CorrectionOp::Retract { .. })
                && c.status == Status::Unconfirmed)
    });
    if old_has_retractions {
        for f in effective_facts(&old.k).1 {
            dirty.insert(key(&f, &old.reg));
        }
    }
    for f in &removed {
        dirty.insert(key(f, reg));
    }
    let selected = facts
        .iter()
        .filter(|(_, f)| dirty.contains(&key(f, reg)))
        .map(|(id, f)| (id.clone(), f.clone()))
        .collect::<BTreeMap<_, _>>();
    let folded = selected.len() + removed.len();
    let mut next = fold_effective(k, notes, reg, selected, removed, pairs);
    for (id, it) in &old.st.items {
        if !dirty.contains(&Some(id.clone())) {
            next.items.insert(id.clone(), it.clone());
        }
    }
    if !dirty.contains(&None) {
        next.decisions = old.st.decisions.clone();
        next.shipped = old.st.shipped.clone();
        next.metrics = old.st.metrics.clone();
        next.meetings = old.st.meetings.clone();
        next.ideas = old.st.ideas.clone();
    }
    next.facts = facts;
    next.update_graph(k, reg);
    (next, folded)
}

pub fn compute(k: &Knowledge, notes: &[Note], reg: &Registry) -> State {
    let (facts, retracted, work_merges) = effective_facts(k);
    let mut state = fold_effective(k, notes, reg, facts, retracted, work_merges);
    state.update_graph(k, reg);
    state
}

pub(crate) fn compute_on(k: &Knowledge, notes: &[Note], reg: &Registry, day: NaiveDate) -> State {
    let (mut facts, mut retracted, work_merges) = effective_facts(k);
    let captured: HashMap<_, _> = notes.iter().map(|note| (&note.id, note.captured_at.date_naive())).collect();
    let mentioned: HashSet<_> = k.assertions.iter().filter_map(|assertion| match &assertion.body {
        AssertionBody::Event { fact, .. } => Some(fact),
        _ => None,
    }).collect();
    let active: HashSet<_> = crate::relationships::active_assertions_for_reg(k, reg, day).into_iter()
        .filter_map(|(assertion, _)| match &assertion.body {
            AssertionBody::Event { fact, .. } => Some(fact),
            _ => None,
        }).collect();
    let included = |fact: &Fact| {
        let event_date = fact.when.as_ref().map(start_of)
            .or_else(|| captured.get(&fact.note).copied()).unwrap_or_else(|| fact.at.date_naive());
        (!mentioned.contains(&fact.id) || active.contains(&fact.id))
            && (event_date <= day || matches!(fact.body, FactBody::Item { op: ItemOp::Plan, .. }))
    };
    facts.retain(|_, fact| included(fact));
    retracted.retain(included);
    let mut state = fold_effective(k, notes, reg, facts, retracted, work_merges);
    state.graph = crate::relationships::Graph::at(k, reg, &state, day);
    state
}

impl State {
    fn update_graph(&mut self, k: &Knowledge, reg: &Registry) {
        self.graph = crate::relationships::Graph::at(
            k, reg, self, crate::relationships::projection_day(k),
        );
    }
}

fn fold_effective(
    k: &Knowledge,
    notes: &[Note],
    reg: &Registry,
    facts: BTreeMap<FactId, Fact>,
    retracted: Vec<Fact>,
    work_merges: BTreeMap<FactId, WorkMerge>,
) -> State {
    let ctx = Ctx { reg };
    let originals: HashMap<_, _> = k.records.iter().filter_map(|record| match record {
        Record::Fact(f) => Some((&f.id, &f.body)),
        _ => None,
    }).collect();
    let captured: HashMap<&NoteId, _> = notes.iter().map(|n| (&n.id, n.captured_at)).collect();
    let planned: HashSet<_> = k.assertions.iter().filter_map(|assertion| match &assertion.body {
        AssertionBody::Event { fact, role: EventRole::Planned, .. } => Some(fact),
        _ => None,
    }).collect();

    let mut ordered: Vec<(NaiveDate, DateTime<FixedOffset>, &Fact)> = facts
        .values()
        .chain(retracted.iter())
        .map(|f| {
            let (date, cap, _) = effective_fact_order(f, captured.get(&f.note).copied());
            (date, cap, f)
        })
        .collect();
    ordered.sort_by(|a, b| (a.0, a.1, &a.2.id).cmp(&(b.0, b.1, &b.2.id)));

    let mut items: BTreeMap<EntityId, ItemAcc> = BTreeMap::new();
    let mut decisions: Vec<DecAcc> = Vec::new();
    let mut shipped = Vec::new();
    let mut metrics: BTreeMap<String, MetricAcc> = BTreeMap::new();
    let mut meetings = Vec::new();
    let mut ideas: Vec<IdeaAcc> = Vec::new();

    for (date, _, f) in &ordered {
        let date = *date;
        if planned.contains(&f.id) || matches!(f.body, FactBody::Item { op: ItemOp::Plan, .. }) {
            continue;
        }
        if !facts.contains_key(&f.id) {
            attach_retracted(f, &ctx, &mut items, &mut decisions, &mut metrics);
            continue;
        }
        match &f.body {
            FactBody::Item { op, item, to, to_status, due, project, .. } => {
                let key = ctx.map(item);
                let acc = items.entry(key.clone()).or_insert_with(|| ItemAcc {
                    st: ItemState {
                        owner: None,
                        status: ItemStatus::Open,
                        since: None,
                        due: None,
                        project: None,
                        facts: Vec::new(),
                        confirmed: false,
                    },
                    trace: Trace::new(),
                    item: key,
                });
                acc.trace.add(f);
                let st = &mut acc.st;
                // Extraction can include context from other operations. Apply only the
                // event's own fields and additional fields changed by a correction.
                let Some(FactBody::Item { to: old_to, to_status: old_status, due: old_due, project: old_project, .. }) =
                    originals.get(&f.id) else { continue };
                let assignment = matches!(op, ItemOp::Create | ItemOp::Assign);
                if let Some(t) = to.as_ref().filter(|_| assignment || to != old_to) {
                    st.owner = Some(ctx.map(t));
                    st.since = Some(date);
                    if *op == ItemOp::Assign && st.status == ItemStatus::Open {
                        st.status = ItemStatus::InProgress;
                    }
                }
                // A completion report may be the first mention of this task.
                let created_done = *op == ItemOp::Create && *to_status == Some(ItemStatus::Done);
                if let Some(status) = to_status.as_ref().filter(|_| *op == ItemOp::Status || created_done || to_status != old_status) {
                    st.status = *status;
                    st.since = Some(date);
                }
                if due != old_due || *op == ItemOp::Due {
                    st.due = due.clone();
                }
                if item_sets_project(*op, project.as_ref(), old_project.as_ref()) {
                    st.project = ctx.map_opt(project);
                }
            }
            FactBody::Decision { op, project, text, target } => {
                let project = ctx.map_opt(project);
                match op {
                    DecisionOp::Make => {
                        let mut trace = Trace::new();
                        trace.add(f);
                        decisions.push(DecAcc {
                            row: DecisionRow {
                                project,
                                text: text.clone(),
                                when: date,
                                in_force: true,
                                facts: Vec::new(),
                                confirmed: false,
                            },
                            trace,
                            head: f.id.clone(),
                        });
                    }
                    DecisionOp::Reverse | DecisionOp::Supersede => {
                        let hit = match target {
                            Some(t) => decisions.iter_mut().find(|d| &d.head == t),
                            None => decisions.iter_mut().rev().find(|d| d.row.in_force && d.row.project == project),
                        };
                        if let Some(d) = hit {
                            d.row.in_force = false;
                            d.trace.add(f);
                        }
                        if *op == DecisionOp::Supersede {
                            let mut trace = Trace::new();
                            trace.add(f);
                            decisions.push(DecAcc {
                                row: DecisionRow {
                                    project,
                                    text: text.clone(),
                                    when: date,
                                    in_force: true,
                                    facts: Vec::new(),
                                    confirmed: false,
                                },
                                trace,
                                head: f.id.clone(),
                            });
                        }
                    }
                }
            }
            FactBody::Shipped { what, project, impact, to_status } => {
                let mut trace = Trace::new();
                trace.add(f);
                shipped.push((
                    ShippedRow {
                        status: *to_status,
                        what: what.clone(),
                        project: ctx.map_opt(project),
                        impact: impact.clone(),
                        when: date,
                        facts: Vec::new(),
                        confirmed: false,
                    },
                    trace,
                ));
            }
            FactBody::Metric { name, value, unit } => {
                let acc = metrics
                    .entry(fold(name))
                    .or_insert_with(|| MetricAcc { points: Vec::new(), trace: Trace::new() });
                acc.trace.add(f);
                acc.points.push((date, *value, unit.clone()));
            }
            FactBody::Meeting { meeting_kind, attendees } => {
                let mut trace = Trace::new();
                trace.add(f);
                let mut mapped: Vec<EntityId> = Vec::new();
                for a in attendees {
                    let a = ctx.map(a);
                    if !mapped.contains(&a) {
                        mapped.push(a);
                    }
                }
                meetings.push((
                    MeetingRow { kind: meeting_kind.clone(), attendees: mapped, when: date, facts: Vec::new(), confirmed: false },
                    trace,
                ));
            }
            FactBody::Idea { op, text, to_status } => {
                let key = fold(text);
                let changed = matches!(originals.get(&f.id), Some(FactBody::Idea { to_status: old, .. }) if old != to_status);
                let status = if *op == IdeaOp::Status || changed { to_status.unwrap_or(IdeaStatus::Open) } else { IdeaStatus::Open };
                match ideas.iter_mut().find(|i| i.key == key) {
                    Some(i) => {
                        i.trace.add(f);
                        if *op == IdeaOp::Status || changed {
                            i.row.status = status;
                            i.row.when = date;
                        }
                    }
                    None => {
                        let mut trace = Trace::new();
                        trace.add(f);
                        ideas.push(IdeaAcc {
                            row: IdeaRow { text: text.clone(), status, when: date, facts: Vec::new(), confirmed: false },
                            trace,
                            key,
                        });
                    }
                }
            }
            FactBody::Note { .. } => {}
        }
    }

    State {
        items: items
            .into_values()
            .filter(|a| a.trace.applied)
            .map(|a| {
                let mut st = a.st;
                let mut named: Vec<&EntityId> = vec![&a.item];
                named.extend(st.owner.iter());
                named.extend(st.project.iter());
                st.confirmed = a.trace.confirmed(&ctx, &named);
                st.facts = a.trace.facts.clone();
                (a.item.clone(), st)
            })
            .collect(),
        decisions: decisions
            .into_iter()
            .map(|a| {
                let mut row = a.row;
                row.confirmed = a.trace.confirmed(&ctx, &row.project.iter().collect::<Vec<_>>());
                row.facts = a.trace.facts;
                row
            })
            .collect(),
        shipped: shipped
            .into_iter()
            .map(|(mut row, t)| {
                row.confirmed = t.confirmed(&ctx, &row.project.iter().collect::<Vec<_>>());
                row.facts = t.facts;
                row
            })
            .collect(),
        metrics: metrics
            .into_iter()
            .filter(|(_, a)| a.trace.applied)
            .map(|(name, mut a)| {
                // Stable: points were pushed in effective order.
                a.points.sort_by_key(|p| p.0);
                let (d, v, u) = a.points.last().cloned().expect("at least one point");
                let st = MetricState {
                    latest: (v, u, d),
                    series: a.points.iter().map(|p| (p.0, p.1)).collect(),
                    confirmed: a.trace.confirmed(&ctx, &[]),
                    facts: a.trace.facts,
                };
                (name, st)
            })
            .collect(),
        meetings: meetings
            .into_iter()
            .map(|(mut row, t)| {
                row.confirmed = t.confirmed(&ctx, &row.attendees.iter().collect::<Vec<_>>());
                row.facts = t.facts;
                row
            })
            .collect(),
        ideas: ideas
            .into_iter()
            .map(|a| {
                let mut row = a.row;
                row.confirmed = a.trace.confirmed(&ctx, &[]);
                row.facts = a.trace.facts;
                row
            })
            .collect(),
        facts,
        work_merges,
        graph: Default::default(),
        facts_index: fact_index(k),
    }
}

/// Record a model-retracted fact against the row it would have fed, without applying it.
fn attach_retracted(
    f: &Fact,
    ctx: &Ctx,
    items: &mut BTreeMap<EntityId, ItemAcc>,
    decisions: &mut [DecAcc],
    metrics: &mut BTreeMap<String, MetricAcc>,
) {
    match &f.body {
        FactBody::Item { item, .. } => {
            let key = ctx.map(item);
            items
                .entry(key.clone())
                .or_insert_with(|| ItemAcc {
                    st: ItemState {
                        owner: None,
                        status: ItemStatus::Open,
                        since: None,
                        due: None,
                        project: None,
                        facts: Vec::new(),
                        confirmed: false,
                    },
                    trace: Trace::new(),
                    item: key,
                })
                .trace
                .add_retracted(f);
        }
        FactBody::Metric { name, .. } => {
            metrics
                .entry(fold(name))
                .or_insert_with(|| MetricAcc { points: Vec::new(), trace: Trace::new() })
                .trace
                .add_retracted(f);
        }
        FactBody::Decision { op: DecisionOp::Reverse | DecisionOp::Supersede, project, target, .. } => {
            let project = ctx.map_opt(project);
            let hit = match target {
                Some(t) => decisions.iter_mut().find(|d| &d.head == t),
                None => decisions.iter_mut().rev().find(|d| d.row.project == project),
            };
            if let Some(d) = hit {
                d.trace.add_retracted(f);
            }
        }
        _ => {}
    }
}
