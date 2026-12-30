//! Scoped relationships derived from effective memory history.

use crate::assertions::{
    Assertion, AssertionBody, AssertionOrigin, BeliefExclusion, BeliefKey, DecisionAction,
    EdgeKind, MemoryExclusion, ScopeExclusion,
};
use crate::conflicts::contradictory_actions;
use crate::entities::Registry;
use crate::ids::{AssertionId, EntityId, FactId, NoteId};
use crate::records::{effective_corrections, Correction, CorrectionOp, Record, Status};
use crate::state::{item_project, FactIndex, State};
use crate::store::Knowledge;
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Relationship {
    pub assertion_id: AssertionId,
    pub from: EntityId,
    pub to: Option<EntityId>,
    pub kind: EdgeKind,
    pub reason: Option<String>,
    pub project: Option<EntityId>,
    pub confirmed: bool,
    pub valid_from: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Supersession {
    pub assertion_id: AssertionId,
    pub from: AssertionId,
    pub to: AssertionId,
    pub project: Option<EntityId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ParentCycle {
    pub assertions: BTreeSet<AssertionId>,
    pub project: Option<EntityId>,
    pub confirmed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    pub edges: BTreeMap<AssertionId, Relationship>,
    pub supersessions: BTreeMap<AssertionId, Supersession>,
    pub conflicts: Vec<ParentCycle>,
    /// In-use assertion IDs and confirmation after the shared resolver.
    pub(crate) live: BTreeMap<AssertionId, bool>,
    /// Supported assertions, including suppressed relationships that stay confirmed.
    pub(crate) supported: BTreeMap<AssertionId, bool>,
    /// Relationship edges suppressed from the graph, with the reason.
    pub(crate) suppressed: BTreeMap<AssertionId, String>,
}

impl Graph {
    /// Derive the active graph on a specific day from the current effective history.
    /// Validity bounds are inclusive. Missing bounds are open-ended.
    pub fn at(
        k: &Knowledge,
        reg: &Registry,
        state: &State,
        day: NaiveDate,
    ) -> Self {
        resolve(k, reg, Some(state), day).1
    }

    /// Immediate confirmed parents in the given project scope.
    pub fn parents<'a>(
        &'a self,
        child: &'a EntityId,
        project: Option<&'a EntityId>,
    ) -> impl Iterator<Item = &'a EntityId> {
        self.edges
            .values()
            .filter(move |e| {
                e.kind == EdgeKind::PartOf
                    && e.confirmed
                    && &e.from == child
                    && e.project.as_ref() == project
            })
            .filter_map(|e| e.to.as_ref())
    }

    fn quarantine_cycles(&mut self) {
        // Confirmed relationships establish the acyclic hierarchy. Provisional
        // links are checked against that hierarchy and only quarantine themselves.
        for confirmed in [true, false] {
            let conflicts = parent_cycles(self.edges.values(), confirmed);
            for conflict in &conflicts {
                for id in &conflict.assertions {
                    if self
                        .edges
                        .get(id)
                        .is_some_and(|edge| edge.confirmed == confirmed)
                    {
                        self.edges.remove(id);
                    }
                }
            }
            self.conflicts.extend(conflicts);
        }
    }
}

fn parent_cycles<'a>(
    edges: impl Iterator<Item = &'a Relationship>,
    confirmed: bool,
) -> Vec<ParentCycle> {
    let mut conflicts = Vec::new();
    let mut by_scope = BTreeMap::<_, Vec<_>>::new();
    for edge in edges.filter(|e| e.kind == EdgeKind::PartOf && (!confirmed || e.confirmed)) {
        by_scope.entry(edge.project.clone()).or_default().push(edge);
    }
    for (project, candidates) in by_scope {
        let edges: Vec<_> = candidates
            .iter()
            .filter_map(|e| Some((e.from.as_str(), e.to.as_ref()?.as_str())))
            .collect();
        let mut cyclic = BTreeMap::<_, Vec<_>>::new();
        for e in candidates {
            let Some(to) = e.to.as_ref() else { continue };
            if !can_parent(e.from.as_str(), to.as_str(), &edges) {
                cyclic
                    .entry(&e.from)
                    .or_default()
                    .push((to, &e.assertion_id));
                cyclic
                    .entry(to)
                    .or_default()
                    .push((&e.from, &e.assertion_id));
            }
        }
        // An edge is cyclic exactly when both endpoints are in one strongly
        // connected component. Connected components of these edges group each conflict.
        while let Some((&start, _)) = cyclic.first_key_value() {
            let mut pending = vec![start];
            let mut assertions = BTreeSet::new();
            while let Some(node) = pending.pop() {
                for (next, id) in cyclic.remove(node).into_iter().flatten() {
                    assertions.insert(id.clone());
                    pending.push(next);
                }
            }
            conflicts.push(ParentCycle {
                assertions,
                project: project.clone(),
                confirmed,
            });
        }
    }
    conflicts
}

/// Validate one locally selected set against the effective history before publication.
pub(crate) fn validate_change(
    before: &crate::memory::Memory,
    after: &crate::memory::Memory,
) -> anyhow::Result<()> {
    let mut days = BTreeSet::from([NaiveDate::MIN, projection_day(&after.k)]);
    for a in before.k.assertions.iter().chain(&after.k.assertions) {
        days.extend(a.valid_from);
        days.extend(a.valid_until.and_then(|day| day.succ_opt()));
    }
    for day in days {
        let old = Graph::at(&before.k, &before.reg, &before.st, day);
        let new = Graph::at(&after.k, &after.reg, &after.st, day);
        for conflict in new.conflicts {
            anyhow::ensure!(
                old.conflicts.iter().any(|previous| {
                    previous.project == conflict.project
                        && previous.confirmed == conflict.confirmed
                        && conflict.assertions.is_subset(&previous.assertions)
                }),
                "relationship selection creates a parent cycle on {day}: {:?}",
                conflict.assertions,
            );
        }
    }
    Ok(())
}

/// Use the latest dated record or completed write in the snapshot so rebuild
/// and refresh derive the same graph on every device. Date-specific reads use Graph::at.
pub fn projection_day(k: &Knowledge) -> NaiveDate {
    k.batch_ends
        .values()
        .map(|at| at.date_naive())
        .chain(k.assertions.iter().map(|a| a.at.date_naive()))
        .max()
        .unwrap_or(NaiveDate::MIN)
}

fn within_interval(a: &Assertion, day: NaiveDate) -> bool {
    a.valid_from.is_none_or(|from| from <= day) && a.valid_until.is_none_or(|to| day <= to)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DecisionReplay {
    /// Winning non-reversed action per target assertion ID.
    pub actions: BTreeMap<AssertionId, DecisionAction>,
    /// Decisions that currently take effect (not reversed, quarantined or unresolved).
    pub applied: BTreeSet<AssertionId>,
    /// Decision IDs withdrawn by an active reversal.
    pub withdrawn: BTreeSet<AssertionId>,
    /// Synced decisions in dependency cycles or causally downstream of cycles.
    pub quarantined: BTreeSet<AssertionId>,
    /// Groups of concurrent contradictory successors still awaiting one decision on all of them.
    pub unresolved: Vec<BTreeSet<AssertionId>>,
    /// Decision IDs inside `unresolved` groups that are still live (not withdrawn or quarantined).
    pub unresolved_decisions: BTreeSet<AssertionId>,
    /// Non-decision targets governed by unresolved contradictory decisions (held inactive).
    pub contested_targets: BTreeSet<AssertionId>,
    /// Active scope exclusions from applied decisions.
    pub exclusions: Vec<ScopeExclusion>,
    pub belief_exclusions: Vec<BeliefExclusion>,
}

pub(crate) fn retracted_fact_ids(records: &[Record]) -> BTreeSet<FactId> {
    let corrections: Vec<Correction> = records
        .iter()
        .filter_map(|r| match r {
            Record::Correction(c) => Some(c.clone()),
            _ => None,
        })
        .collect();
    effective_corrections(&corrections)
        .into_iter()
        .filter_map(|c| match c.op {
            CorrectionOp::Retract { fact } => Some(fact),
            _ => None,
        })
        .collect()
}

/// Entities a memory row is about, used to judge whether a cited fact still supports it.
pub(crate) fn assertion_subjects(a: &Assertion) -> Vec<EntityId> {
    match &a.body {
        AssertionBody::Alias { subject, .. }
        | AssertionBody::Subtype { subject, .. }
        | AssertionBody::Preference { subject, .. } => vec![subject.clone()],
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => vec![from.clone(), to.clone()],
        AssertionBody::BlockedBy { from, to, .. } => {
            let mut ids = vec![from.clone()];
            if let Some(to) = to {
                ids.push(to.clone());
            }
            ids
        }
        AssertionBody::Supersedes { .. } | AssertionBody::Event { .. } | AssertionBody::Decision { .. } => vec![],
    }
}

fn fact_involves(fact: &crate::records::Fact, reg: Option<&Registry>, id: &EntityId) -> bool {
    let id = reg.map(|reg| reg.canon(id)).unwrap_or_else(|| id.clone());
    fact.body.entities().iter().chain(fact.speaker.as_ref()).any(|entity| {
        reg.map(|reg| reg.canon(entity)).unwrap_or_else(|| entity.clone()) == id
    })
}

/// False when the cited fact is retracted, or a Replace dropped a subject the original fact named.
pub(crate) fn fact_still_supports(
    k: &Knowledge,
    st: Option<&State>,
    reg: Option<&Registry>,
    fact_id: &FactId,
    about: &[EntityId],
) -> bool {
    if let Some(state) = st.filter(|state| {
        !state.facts_index.originals.is_empty()
            || !k.records.iter().any(|record| matches!(record, Record::Fact(_)))
    }) {
        return fact_still_supports_in(&state.facts_index, reg, fact_id, about);
    }
    fact_still_supports_in(&crate::state::fact_index(k), reg, fact_id, about)
}

pub(crate) fn fact_still_supports_in(
    index: &FactIndex,
    reg: Option<&Registry>,
    fact_id: &FactId,
    about: &[EntityId],
) -> bool {
    if index.retracted.contains(fact_id) {
        return false;
    }
    let Some(effective) = index.effective.get(fact_id) else {
        return false;
    };
    if !index.replaced.contains(fact_id) {
        return true;
    }
    let Some(original) = index.originals.get(fact_id) else {
        return false;
    };
    about.iter().all(|id| !fact_involves(original, reg, id) || fact_involves(effective, reg, id))
}

fn decision_parts(a: &Assertion) -> (DecisionAction, &[AssertionId], &[AssertionId]) {
    let AssertionBody::Decision {
        action,
        targets,
        predecessor_heads,
        ..
    } = &a.body
    else {
        unreachable!("decision body")
    };
    (*action, targets, predecessor_heads)
}

fn scope_key(scope: &ScopeExclusion) -> (EntityId, &'static str, EntityId, EntityId) {
    (
        scope.project.clone(),
        scope.kind.as_str(),
        scope.from.clone(),
        scope.to.clone(),
    )
}

pub(crate) fn decision_replay(assertions: &[Assertion], day: NaiveDate) -> DecisionReplay {
    let decisions: BTreeMap<&AssertionId, &Assertion> = assertions
        .iter()
        .filter(|a| {
            a.origin == AssertionOrigin::Owner
                && a.status == Status::Confirmed
                && within_interval(a, day)
                && matches!(a.body, AssertionBody::Decision { .. })
        })
        .map(|a| (&a.id, a))
        .collect();

    let mut refs: BTreeMap<&AssertionId, BTreeSet<&AssertionId>> = BTreeMap::new();
    for (id, a) in &decisions {
        let (action, targets, predecessor_heads) = decision_parts(a);
        let set: BTreeSet<_> = predecessor_heads
            .iter()
            .chain(targets.iter().filter(|_| action == DecisionAction::Reverse))
            // `replaces` lists causal predecessor IDs for decisions too.
            .chain(&a.replaces)
            .filter(|target| *target != *id && decisions.contains_key(target))
            .collect();
        refs.insert(id, set);
    }

    // Topological order (predecessors first). Unscheduled leftovers are cyclic
    // dependencies plus every decision causally downstream of them.
    let mut indegree: BTreeMap<&AssertionId, usize> =
        refs.iter().map(|(id, r)| (*id, r.len())).collect();
    let mut successors: BTreeMap<&AssertionId, Vec<&AssertionId>> = BTreeMap::new();
    for (id, priors) in &refs {
        for prior in priors {
            successors.entry(prior).or_default().push(id);
        }
    }
    let mut ready: BTreeSet<(chrono::DateTime<chrono::FixedOffset>, &AssertionId)> = indegree
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(id, _)| (decisions[id].at, *id))
        .collect();
    let mut topo: Vec<&AssertionId> = Vec::with_capacity(decisions.len());
    while let Some((_, id)) = ready.pop_first() {
        topo.push(id);
        if let Some(next) = successors.get(id) {
            for n in next {
                let count = indegree.get_mut(n).expect("known decision");
                *count -= 1;
                if *count == 0 {
                    ready.insert((decisions[n].at, *n));
                }
            }
        }
    }
    let scheduled: BTreeSet<&AssertionId> = topo.iter().copied().collect();
    let quarantined: BTreeSet<AssertionId> = decisions
        .keys()
        .filter(|id| !scheduled.contains(*id))
        .map(|id| (*id).clone())
        .collect();

    // Resolve reversals newest causal dependency first, including undo-of-undo.
    let mut withdrawn: BTreeSet<&AssertionId> = BTreeSet::new();
    for id in topo.iter().rev() {
        let (action, targets, _) = decision_parts(decisions[id]);
        if action == DecisionAction::Reverse && !withdrawn.contains(id) {
            for target in targets {
                if decisions.contains_key(target) {
                    withdrawn.insert(target);
                }
            }
        }
    }

    // Transitive causal ancestry for topological decisions.
    let mut ancestors: BTreeMap<&AssertionId, BTreeSet<&AssertionId>> = BTreeMap::new();
    for id in &topo {
        let mut set = refs[*id].clone();
        for prior in &refs[*id] {
            if let Some(older) = ancestors.get(prior) {
                set.extend(older.iter().copied());
            }
        }
        ancestors.insert(id, set);
    }

    let live: Vec<&AssertionId> = topo
        .iter()
        .filter(|id| !withdrawn.contains(*id))
        .copied()
        .collect();

    // A later decision references an earlier decision if it names it in targets,
    // predecessor_heads or replaces. Referencing both resolves a concurrent pair.
    let resolved_by_both = |a_id: &AssertionId, b_id: &AssertionId| {
        live.iter().any(|r| {
            *r != a_id && *r != b_id && {
                let r = decisions[r];
                decision_references(r, a_id) && decision_references(r, b_id)
            }
        })
    };

    let mut by_target: BTreeMap<&AssertionId, BTreeSet<&AssertionId>> = BTreeMap::new();
    for id in &live {
        let (action, targets, _) = decision_parts(decisions[id]);
        if action != DecisionAction::Reverse {
            for target in targets {
                by_target.entry(target).or_default().insert(id);
            }
        }
    }
    let mut adj: BTreeMap<&AssertionId, BTreeSet<&AssertionId>> = BTreeMap::new();
    for ids in by_target.values() {
        let list: Vec<_> = ids.iter().copied().collect();
        for (i, a_id) in list.iter().enumerate() {
            let a = decisions[a_id];
            let (action_a, ..) = decision_parts(a);
            for b_id in &list[i + 1..] {
                let b = decisions[b_id];
                let (action_b, ..) = decision_parts(b);
                if !contradictory_actions(action_a, action_b) {
                    continue;
                }
                if ancestors[*a_id].contains(b_id) || ancestors[*b_id].contains(a_id) {
                    continue;
                }
                if resolved_by_both(a_id, b_id) {
                    continue;
                }
                adj.entry(a_id).or_default().insert(b_id);
                adj.entry(b_id).or_default().insert(a_id);
            }
        }
    }

    let mut unresolved = Vec::new();
    let mut unresolved_decisions: BTreeSet<AssertionId> = BTreeSet::new();
    let mut seen: BTreeSet<&AssertionId> = BTreeSet::new();
    for start in adj.keys() {
        if seen.contains(start) {
            continue;
        }
        let mut stack = vec![*start];
        let mut group = BTreeSet::new();
        seen.insert(start);
        while let Some(node) = stack.pop() {
            group.insert((*node).clone());
            for next in &adj[node] {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        for id in &group {
            unresolved_decisions.insert(id.clone());
        }
        if group.len() > 1 {
            unresolved.push(group);
        }
    }
    unresolved.sort_by(|a, b| a.iter().next().cmp(&b.iter().next()));

    let mut contested_targets: BTreeSet<AssertionId> = BTreeSet::new();
    for id in &unresolved_decisions {
        if let Some(a) = decisions.get(id) {
            let (_, targets, _) = decision_parts(a);
            contested_targets.extend(targets.iter().cloned());
        }
    }

    let mut replay = DecisionReplay {
        quarantined,
        withdrawn: withdrawn.iter().map(|id| (*id).clone()).collect(),
        unresolved,
        unresolved_decisions,
        contested_targets,
        ..Default::default()
    };
    for id in live.iter().rev() {
        if replay.unresolved_decisions.contains(id) {
            continue;
        }
        let (action, targets, _) = decision_parts(decisions[id]);
        replay.applied.insert((*id).clone());
        if action != DecisionAction::Reverse {
            for target in targets {
                replay.actions.entry((*target).clone()).or_insert(action);
            }
        }
    }

    let mut applied: Vec<&&Assertion> = replay
        .applied
        .iter()
        .filter_map(|id| decisions.get(id))
        .collect();
    applied.sort_by_key(|a| (a.at, &a.id));
    for a in applied {
        let AssertionBody::Decision {
            action, targets, exclusion: Some(scope), ..
        } = &a.body
        else {
            continue;
        };
        // An exclusion rides with its rejection/forget decision and only remains
        // active while that decision's action still governs at least one target.
        let still_governs = targets
            .iter()
            .any(|t| replay.actions.get(t) == Some(action));
        if still_governs {
            match scope {
                MemoryExclusion::Edge(scope) if !replay.exclusions.contains(scope) =>
                    replay.exclusions.push(scope.clone()),
                MemoryExclusion::Belief(scope) if !replay.belief_exclusions.contains(scope) =>
                    replay.belief_exclusions.push(scope.clone()),
                _ => {}
            }
        }
    }
    replay.exclusions.sort_by_key(scope_key);
    replay
}

impl BeliefExclusion {
    pub(crate) fn for_body(body: &AssertionBody, project: Option<EntityId>) -> Option<Self> {
        let belief = match body {
            AssertionBody::Alias { subject, value } => BeliefKey::Alias { subject: subject.clone(), value: value.clone() },
            AssertionBody::Subtype { subject, value } => BeliefKey::Subtype { subject: subject.clone(), value: value.clone() },
            AssertionBody::Preference { subject, value } => BeliefKey::Preference { subject: subject.clone(), value: value.clone() },
            AssertionBody::Supersedes { from, to } => BeliefKey::Supersedes { from: from.clone(), to: to.clone() },
            AssertionBody::PartOf { from, to } | AssertionBody::RelatedTo { from, to }
            | AssertionBody::DependsOn { from, to } => BeliefKey::Relationship {
                edge: match body {
                    AssertionBody::PartOf { .. } => EdgeKind::PartOf,
                    AssertionBody::RelatedTo { .. } => EdgeKind::RelatedTo,
                    _ => EdgeKind::DependsOn,
                },
                from: from.clone(), to: Some(to.clone()), reason: None,
            },
            AssertionBody::BlockedBy { from, to, reason } => BeliefKey::Relationship {
                edge: EdgeKind::BlockedBy, from: from.clone(), to: to.clone(),
                reason: if to.is_none() { reason.clone() } else { None },
            },
            _ => return None,
        };
        Some(Self { project, belief })
    }

    fn canonical(&self, reg: Option<&Registry>) -> Self {
        let canon = |id: &EntityId| reg.map_or_else(|| id.clone(), |r| r.canon(id));
        let value_key = |value: &str| crate::text::fold(value.trim());
        use BeliefKey::*;
        let belief = match &self.belief {
            Alias { subject, value } => Alias { subject: canon(subject), value: value_key(value) },
            Subtype { subject, value } => Subtype { subject: canon(subject), value: value_key(value) },
            Preference { subject, value } => Preference { subject: canon(subject), value: value_key(value) },
            Relationship { edge, from, to, reason } => {
                let (mut from, mut to) = (canon(from), to.as_ref().map(canon));
                if *edge == EdgeKind::RelatedTo {
                    if let Some(to) = to.as_mut().filter(|to| **to < from) {
                        std::mem::swap(&mut from, to);
                    }
                }
                Relationship { edge: *edge, from, to, reason: reason.as_deref().map(value_key) }
            }
            other => other.clone(),
        };
        Self { project: self.project.as_ref().map(canon), belief }
    }

    pub(crate) fn matches(&self, body: &AssertionBody, project: Option<&EntityId>, reg: Option<&Registry>) -> bool {
        Self::for_body(body, project.cloned())
            .is_some_and(|other| self.canonical(reg) == other.canonical(reg))
    }
}

pub(crate) fn registry_alias_exclusions(records: &[Record]) -> Vec<(Correction, BeliefExclusion)> {
    if !records.iter().any(|r| matches!(r, Record::Correction(c)
        if matches!(c.op, CorrectionOp::RetractAlias { exclude: true, .. }))) {
        return vec![];
    }
    let corrections: Vec<_> = records.iter().filter_map(|r| match r {
        Record::Correction(c) => Some(c.clone()),
        _ => None,
    }).collect();
    effective_corrections(&corrections).into_iter().filter_map(|c| {
        let CorrectionOp::RetractAlias { entity, alias, exclude: true } = &c.op else { return None };
        let scope = BeliefExclusion {
            project: None,
            belief: BeliefKey::Alias { subject: entity.clone(), value: alias.clone() },
        };
        (c.source == crate::records::CorrectionSource::Owner && c.status == Status::Confirmed)
            .then_some((c, scope))
    }).collect()
}

fn reaches_replaces(
    start: &AssertionId,
    goal: &AssertionId,
    by_id: &BTreeMap<&AssertionId, &Assertion>,
) -> bool {
    let mut pending = vec![start];
    let mut seen = BTreeSet::new();
    while let Some(node) = pending.pop() {
        if node == goal {
            return true;
        }
        if seen.insert(node) {
            if let Some(a) = by_id.get(&node) {
                pending.extend(a.replaces.iter());
            }
        }
    }
    false
}

fn quote_names_entity_with(
    reg: &Registry,
    project: Option<&EntityId>,
    entity: &EntityId,
    quote: &str,
    honor_exclusions: bool,
) -> bool {
    let Some(e) = reg.get(entity) else { return false };
    let hay = crate::text::fold(quote);
    let scoped: Vec<String> = if honor_exclusions {
        let mut names: Vec<String> = reg.scoped_aliases(project, entity)
            .filter(|alias| !reg.alias_excluded_in_scope(entity, alias, project))
            .map(str::to_owned)
            .collect();
        if project.is_some() {
            names.extend(
                reg.scoped_aliases(None, entity)
                    .filter(|alias| !reg.alias_excluded_in_scope(entity, alias, project))
                    .map(str::to_owned),
            );
        }
        names
    } else {
        reg.historical_scoped_aliases(project, entity)
            .chain(reg.historical_scoped_aliases(None, entity))
            .chain(project.into_iter().flat_map(|id| reg.historical_scoped_aliases(Some(id), entity)))
            .map(str::to_owned)
            .collect()
    };
    let aliases: Vec<&str> = if honor_exclusions {
        reg.aliases_in_scope(e, project).map(String::as_str).collect()
    } else {
        e.aliases.iter().map(String::as_str)
            .chain(reg.globally_excluded_aliases(entity))
            .collect()
    };
    let names: Vec<&str> = std::iter::once(e.name.as_str())
        .chain(aliases)
        .chain(scoped.iter().map(String::as_str))
        .collect();
    names.iter().any(|n| crate::extract::appears(&hay, &crate::text::fold(n)))
}

fn claim_project(
    a: &Assertion,
    reg: &Registry,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
) -> Option<EntityId> {
    if let Some(project) = a.project.as_ref() {
        return Some(reg.canon(project));
    }
    let (from, to) = match &a.body {
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => (from, Some(to)),
        AssertionBody::BlockedBy { from, to, .. } => (from, to.as_ref()),
        AssertionBody::Alias { subject, .. }
        | AssertionBody::Subtype { subject, .. }
        | AssertionBody::Preference { subject, .. } => (subject, None),
        _ => return None,
    };
    let from = reg.canon(from);
    let to = to.map(|id| reg.canon(id));
    let lookup = |id: &EntityId| {
        state.and_then(|state| item_project(state, id, reg))
            .or_else(|| inferred.and_then(|projects| projects.get(id).cloned()))
    };
    let scopes: BTreeSet<_> = std::iter::once(&from)
        .chain(to.as_ref())
        .filter_map(lookup)
        .collect();
    (scopes.len() == 1).then(|| scopes.into_iter().next().expect("one project"))
}

fn sources_support_claim(
    a: &Assertion,
    retracted_facts: &BTreeSet<FactId>,
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
    speakers: &BTreeMap<FactId, EntityId>,
    honor_exclusions: bool,
) -> bool {
    let quotes: Vec<&str> = a.sources.iter()
        .filter(|s| s.fact.as_ref().is_none_or(|fact| !retracted_facts.contains(fact)))
        .map(|s| s.quote.as_str())
        .collect();
    if quotes.is_empty() {
        return false;
    }
    let named = |id: &EntityId| {
        quotes.iter().any(|quote| {
            quote_supports_endpoints(reg, state, inferred, a, id, None, quote, honor_exclusions)
                || quote_names_entity_with_opt(reg, state, inferred, a, id, quote, honor_exclusions)
        })
    };
    match &a.body {
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => named(from) && named(to),
        AssertionBody::BlockedBy { from, to, .. } => named(from) && to.as_ref().is_none_or(named),
        _ => quotes.iter().any(|quote| {
            a.sources.iter().any(|s| s.quote == *quote && source_supports_claim_with(a, s, reg, state, inferred, speakers, honor_exclusions))
        }),
    }
}

fn quote_names_entity_with_opt(
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
    a: &Assertion,
    entity: &EntityId,
    quote: &str,
    honor_exclusions: bool,
) -> bool {
    if let Some(reg) = reg.filter(|r| r.get(entity).is_some()) {
        let project = claim_project(a, reg, state, inferred);
        quote_names_entity_with(reg, project.as_ref(), entity, quote, honor_exclusions)
    } else {
        true
    }
}

fn quote_supports_endpoints(
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
    a: &Assertion,
    from: &EntityId,
    to: Option<&EntityId>,
    quote: &str,
    honor_exclusions: bool,
) -> bool {
    if let Some(reg) = reg.filter(|r| r.get(from).is_some() && to.is_none_or(|id| r.get(id).is_some())) {
        let project = claim_project(a, reg, state, inferred);
        quote_names_entity_with(reg, project.as_ref(), from, quote, honor_exclusions)
            && to.is_none_or(|id| quote_names_entity_with(reg, project.as_ref(), id, quote, honor_exclusions))
    } else {
        // Synthetic assertions without registered endpoints fall back to source-note support.
        true
    }
}

fn cited_speaker_supports(
    a: &Assertion,
    s: &crate::assertions::AssertionSource,
    reg: Option<&Registry>,
    state: Option<&State>,
    speakers: &BTreeMap<FactId, EntityId>,
) -> bool {
    let Some(fact) = s.fact.as_ref() else { return false };
    let speaker = state.and_then(|state| state.facts.get(fact).and_then(|fact| fact.speaker.as_ref()))
        .or_else(|| speakers.get(fact));
    let Some(speaker) = speaker else { return false };
    let subject = match &a.body {
        AssertionBody::Preference { subject, .. } | AssertionBody::Alias { subject, .. } => subject,
        _ => return false,
    };
    reg.map(|reg| reg.canon(speaker) == reg.canon(subject)).unwrap_or(speaker == subject)
}

/// Whether a surviving source quote still semantically supports `a` on its own.
fn source_supports_claim(
    a: &Assertion,
    s: &crate::assertions::AssertionSource,
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
    speakers: &BTreeMap<FactId, EntityId>,
) -> bool {
    source_supports_claim_with(a, s, reg, state, inferred, speakers, true)
}

fn source_supports_claim_with(
    a: &Assertion,
    s: &crate::assertions::AssertionSource,
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
    speakers: &BTreeMap<FactId, EntityId>,
    honor_exclusions: bool,
) -> bool {
    match &a.body {
        AssertionBody::Event { fact, .. } => s.fact.as_ref() == Some(fact),
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => {
            quote_supports_endpoints(reg, state, inferred, a, from, Some(to), &s.quote, honor_exclusions)
        }
        AssertionBody::BlockedBy { from, to, .. } => {
            quote_supports_endpoints(reg, state, inferred, a, from, to.as_ref(), &s.quote, honor_exclusions)
        }
        AssertionBody::Alias { subject, value }
        | AssertionBody::Subtype { subject, value }
        | AssertionBody::Preference { subject, value } => {
            let hay = crate::text::fold(&s.quote);
            crate::extract::appears(&hay, &crate::text::fold(value))
                && (quote_names_entity_with_opt(reg, state, inferred, a, subject, &s.quote, honor_exclusions)
                    || cited_speaker_supports(a, s, reg, state, speakers))
        }
        _ => true,
    }
}

fn exclusion_invalidates_quotes(
    a: &Assertion,
    retracted_facts: &BTreeSet<FactId>,
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
    speakers: &BTreeMap<FactId, EntityId>,
) -> bool {
    if a.origin == AssertionOrigin::Owner
        || !matches!(
            a.body,
            AssertionBody::PartOf { .. }
                | AssertionBody::RelatedTo { .. }
                | AssertionBody::DependsOn { .. }
                | AssertionBody::BlockedBy { .. }
        )
    {
        return false;
    }
    let any = a.sources.iter().any(|s| s.fact.as_ref().is_none_or(|fact| !retracted_facts.contains(fact)));
    let supported_now = sources_support_claim(a, retracted_facts, reg, state, inferred, speakers, true);
    let supported_without_exclusions = sources_support_claim(a, retracted_facts, reg, state, inferred, speakers, false);
    any && !supported_now && supported_without_exclusions
}

fn fact_speakers(index: &FactIndex) -> BTreeMap<FactId, EntityId> {
    index
        .effective
        .iter()
        .filter_map(|(id, fact)| fact.speaker.clone().map(|speaker| (id.clone(), speaker)))
        .collect()
}

struct EdgeProjection {
    kind: EdgeKind,
    from: EntityId,
    to: Option<EntityId>,
    reason: Option<String>,
    project: Option<EntityId>,
    suppression: Option<&'static str>,
}

/// Effective endpoints, project and suppression for one relationship edge.
fn edge_projection(
    a: &Assertion,
    replay: &DecisionReplay,
    reg: &Registry,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
) -> Option<EdgeProjection> {
    let (kind, from, to, reason) = match &a.body {
        AssertionBody::PartOf { from, to } => (EdgeKind::PartOf, from, Some(to), None),
        AssertionBody::RelatedTo { from, to } => (EdgeKind::RelatedTo, from, Some(to), None),
        AssertionBody::DependsOn { from, to } => (EdgeKind::DependsOn, from, Some(to), None),
        AssertionBody::BlockedBy { from, to, reason } => {
            (EdgeKind::BlockedBy, from, to.as_ref(), reason.clone())
        }
        _ => return None,
    };
    let (mut from, mut to) = (reg.canon(from), to.map(|id| reg.canon(id)));
    if kind == EdgeKind::RelatedTo {
        if let Some(to) = to.as_mut().filter(|to| **to < from) {
            std::mem::swap(&mut from, to);
        }
    }
    let lookup = |id: &EntityId| {
        state
            .and_then(|state| item_project(state, id, reg))
            .or_else(|| inferred.and_then(|projects| projects.get(id).cloned()))
    };
    let scopes: BTreeSet<_> = std::iter::once(&from)
        .chain(to.as_ref())
        .filter_map(lookup)
        .collect();
    let mut project = a.project.as_ref().map(|id| reg.canon(id));
    let mut suppression = None;
    if reg.is_retracted(&from)
        || to.as_ref().is_some_and(|id| reg.is_retracted(id))
        || (kind == EdgeKind::PartOf
            && (scopes.len() > 1
                || project
                    .as_ref()
                    .is_some_and(|p| scopes.iter().any(|scope| scope != p))))
    {
        suppression = Some("scope");
    }
    if project.is_none() && scopes.len() == 1 {
        project = Some(scopes.into_iter().next().expect("one project"));
    }
    if suppression.is_none()
        && (project.as_ref().is_some_and(|id| reg.is_retracted(id))
            || is_excluded(&replay.exclusions, reg, project.as_ref(), kind, &from, to.as_ref())
            || replay
                .belief_exclusions
                .iter()
                .any(|scope| scope.matches(&a.body, project.as_ref(), Some(reg))))
    {
        suppression = Some("scope");
    }
    Some(EdgeProjection {
        kind,
        from,
        to,
        reason,
        project,
        suppression,
    })
}

fn relationship_excluded_from_graph(
    a: &Assertion,
    replay: &DecisionReplay,
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
) -> bool {
    let Some(reg) = reg else { return false };
    edge_projection(a, replay, reg, state, inferred)
        .is_some_and(|edge| edge.suppression.is_some())
}

/// Same belief-exclusion match applied when selecting liveness candidates.
/// Relationship belief keys stay out of that candidate filter because graph
/// projection applies them later with the inferred project.
fn belief_excluded_as_candidate(
    a: &Assertion,
    replay: &DecisionReplay,
    registry_exclusions: &[(Correction, BeliefExclusion)],
    reg: Option<&Registry>,
) -> bool {
    replay
        .belief_exclusions
        .iter()
        .filter(|scope| !matches!(scope.belief, BeliefKey::Relationship { .. }))
        .any(|scope| scope.matches(&a.body, a.project.as_ref(), reg))
        || registry_exclusions
            .iter()
            .any(|(_, scope)| scope.matches(&a.body, None, reg))
}

/// True when an active owner exclusion currently hides this assertion.
/// Every belief type uses this one check so excluding a successor cannot
/// revive its predecessor.
fn excluded_by_active_owner_exclusion(
    a: &Assertion,
    replay: &DecisionReplay,
    registry_exclusions: &[(Correction, BeliefExclusion)],
    reg: Option<&Registry>,
    state: Option<&State>,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
) -> bool {
    belief_excluded_as_candidate(a, replay, registry_exclusions, reg)
        || relationship_excluded_from_graph(a, replay, reg, state, inferred)
}

struct LivenessInput<'a> {
    retracted_facts: &'a BTreeSet<FactId>,
    reg: Option<&'a Registry>,
    registry_exclusions: &'a [(Correction, BeliefExclusion)],
    state: Option<&'a State>,
    inferred: Option<&'a BTreeMap<EntityId, EntityId>>,
    speakers: &'a BTreeMap<FactId, EntityId>,
    suppressed: &'a BTreeSet<AssertionId>,
    knowledge: Option<&'a Knowledge>,
    facts: Option<&'a FactIndex>,
}

fn active_assertions_inner<'a, 'b>(
    assertions: &'a [Assertion],
    day: NaiveDate,
    input: LivenessInput<'b>,
) -> (Vec<(&'a Assertion, bool)>, DecisionReplay) {
    let LivenessInput {
        retracted_facts,
        reg,
        registry_exclusions,
        state,
        inferred,
        speakers,
        suppressed,
        knowledge,
        facts,
    } = input;
    let mut replay = decision_replay(assertions, day);
    let by_id: BTreeMap<&AssertionId, &Assertion> =
        assertions.iter().map(|a| (&a.id, a)).collect();

    let mut cands: BTreeMap<&AssertionId, (&Assertion, bool)> = BTreeMap::new();
    for a in assertions {
        if !within_interval(a, day)
            || matches!(a.body, AssertionBody::Decision { .. })
            || replay.contested_targets.contains(&a.id)
            || reg.is_some_and(|reg| match &a.body {
                AssertionBody::Alias { subject, .. } | AssertionBody::Subtype { subject, .. }
                | AssertionBody::Preference { subject, .. } => reg.is_retracted(subject),
                _ => false,
            })
            // Registry aliases have no project scope, so their exclusions
            // also cover scoped assertion aliases for the same identity.
            || belief_excluded_as_candidate(a, &replay, registry_exclusions, reg)
        {
            continue;
        }
        let entry = match replay.actions.get(&a.id) {
            Some(
                DecisionAction::Reject
                | DecisionAction::Dismiss
                | DecisionAction::Forget
                | DecisionAction::Edit,
            ) => continue,
            Some(DecisionAction::Confirm) => (a, true),
            _ => (a, a.status == Status::Confirmed),
        };
        cands.entry(&a.id).or_insert(entry);
    }

    // Concurrent confirmed successors of the same `replaces` predecessor stay
    // visible in history, inactive here, and unresolved until a decision names both.
    let confirmed_ids: Vec<&AssertionId> = cands
        .iter()
        .filter(|(_, (_, confirmed))| *confirmed)
        .map(|(id, _)| *id)
        .collect();
    let mut succ_adj: BTreeMap<&AssertionId, BTreeSet<&AssertionId>> = BTreeMap::new();
    for (i, a_id) in confirmed_ids.iter().enumerate() {
        let a = cands[a_id].0;
        if a.replaces.is_empty() {
            continue;
        }
        for b_id in &confirmed_ids[i + 1..] {
            let b = cands[b_id].0;
            if a.body == b.body || a.replaces.iter().all(|p| !b.replaces.contains(p)) {
                continue;
            }
            if reaches_replaces(a_id, b_id, &by_id) || reaches_replaces(b_id, a_id, &by_id) {
                continue;
            }
            let resolved = replay.applied.iter().any(|r| {
                by_id.get(r).is_some_and(|d| decision_references(d, a_id) && decision_references(d, b_id))
            });
            if resolved {
                continue;
            }
            succ_adj.entry(a_id).or_default().insert(b_id);
            succ_adj.entry(b_id).or_default().insert(a_id);
        }
    }
    let mut seen: BTreeSet<&AssertionId> = BTreeSet::new();
    let mut succ_groups: Vec<BTreeSet<AssertionId>> = Vec::new();
    for start in succ_adj.keys() {
        if seen.contains(start) {
            continue;
        }
        let mut stack = vec![*start];
        let mut group = BTreeSet::new();
        seen.insert(start);
        while let Some(node) = stack.pop() {
            group.insert((*node).clone());
            for next in &succ_adj[node] {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        succ_groups.push(group);
    }
    succ_groups.sort_by(|a, b| a.iter().next().cmp(&b.iter().next()));
    replay.unresolved.extend(succ_groups);
    replay.unresolved.sort_by(|a, b| a.iter().next().cmp(&b.iter().next()));
    for id in succ_adj.keys() {
        cands.remove(id);
    }

    // A cited fact backs a source only while the shared support predicate holds.
    let source_live = |a: &Assertion, fact: &FactId| {
        if let Some(index) = facts {
            fact_still_supports_in(index, reg, fact, &assertion_subjects(a))
        } else {
            knowledge.map_or_else(
                || !retracted_facts.contains(fact),
                |k| fact_still_supports(k, state, reg, fact, &assertion_subjects(a)),
            )
        }
    };
    let live_sources = |a: &'a Assertion| -> Vec<&'a crate::assertions::AssertionSource> {
        a.sources
            .iter()
            .filter(|s| s.fact.as_ref().is_none_or(|fact| source_live(a, fact)))
            .collect()
    };
    let retracted_source_notes = |a: &Assertion| -> BTreeSet<NoteId> {
        a.sources
            .iter()
            .filter(|s| s.fact.as_ref().is_some_and(|fact| !source_live(a, fact)))
            .map(|s| s.note.clone())
            .collect()
    };
    let source_ok = |a: &'a Assertion| {
        a.origin == AssertionOrigin::Owner || !live_sources(a).is_empty()
    };

    // Least fixed point over depends_on: unsupported cycles never bootstrap
    // themselves. When cited evidence or a dependency fails, surviving sources
    // must still semantically support the claim independently of failed notes.
    let support_with = |replaced_now: &BTreeSet<AssertionId>| {
        let mut supported: BTreeSet<AssertionId> = BTreeSet::new();
        loop {
            let mut changed = false;
            for (id, (a, _)) in &cands {
                if supported.contains(*id) || !source_ok(a) {
                    continue;
                }
                let is_active = |d: &AssertionId| {
                    !replaced_now.contains(d)
                        && !suppressed.contains(d)
                        && (supported.contains(d) || replay.applied.contains(d))
                        && by_id.get(d).is_none_or(|dep| !relationship_excluded_from_graph(dep, &replay, reg, state, inferred))
                };
                let add = if exclusion_invalidates_quotes(a, retracted_facts, reg, state, inferred, speakers) {
                    false
                } else if !a.depends_on.is_empty() && a.depends_on.iter().all(is_active) {
                    true
                } else if a.depends_on.is_empty() && retracted_source_notes(a).is_empty() {
                    true
                } else {
                    let mut tainted: BTreeSet<NoteId> = retracted_source_notes(a);
                    for dep in &a.depends_on {
                        if !is_active(dep) {
                            if let Some(dep_a) = by_id.get(dep) {
                                tainted.extend(dep_a.sources.iter().map(|s| &s.note).cloned());
                            }
                        }
                    }
                    live_sources(a)
                        .iter()
                        .any(|s| !tainted.contains(&s.note) && source_supports_claim(a, s, reg, state, inferred, speakers))
                };
                if add {
                    supported.insert((*id).clone());
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        supported
    };
    let confirmed_before_forget = |a: &Assertion| {
        a.status == Status::Confirmed
            || assertions.iter().any(|decision| {
                replay.applied.contains(&decision.id)
                    && matches!(
                        &decision.body,
                        AssertionBody::Decision {
                            action: DecisionAction::Confirm,
                            targets,
                            ..
                        } if targets.contains(&a.id)
                    )
            })
    };
    // Exclusion, unlike Forget without exclude or Reject, keeps a supported
    // successor replacing its predecessors so an older belief does not revive.
    let excluded_replacements: Vec<&Assertion> = assertions
        .iter()
        .filter(|a| {
            !a.replaces.is_empty()
                && confirmed_before_forget(a)
                && matches!(
                    replay.actions.get(&a.id),
                    Some(DecisionAction::Forget | DecisionAction::Reject)
                )
                && excluded_by_active_owner_exclusion(
                    a,
                    &replay,
                    registry_exclusions,
                    reg,
                    state,
                    inferred,
                )
                && source_ok(a)
        })
        .collect();
    let replacement_chain = |live: &BTreeSet<AssertionId>| {
        let mut replaced = BTreeSet::new();
        let mut stack: Vec<AssertionId> = cands
            .iter()
            .filter(|(id, (_, confirmed))| *confirmed && live.contains(*id))
            .flat_map(|(_, (a, _))| a.replaces.iter().cloned())
            .chain(
                excluded_replacements
                    .iter()
                    .flat_map(|a| a.replaces.iter().cloned()),
            )
            .collect();
        while let Some(id) = stack.pop() {
            if replaced.insert(id.clone()) {
                if let Some(pred) = by_id.get(&id) {
                    stack.extend(pred.replaces.iter().cloned());
                }
            }
        }
        replaced
    };
    let live_from = |supported: BTreeSet<AssertionId>, replaced: &BTreeSet<AssertionId>| {
        supported
            .into_iter()
            .filter(|id| !replaced.contains(id))
            .collect::<BTreeSet<_>>()
    };
    // Support and replacement depend on each other. lower is live, upper is
    // the replacement view; undecided loops never enter lower.
    let mut lower = BTreeSet::new();
    let mut upper;
    let mut steps = 0;
    loop {
        upper = live_from(support_with(&replacement_chain(&lower)), &replacement_chain(&lower));
        let next = live_from(support_with(&replacement_chain(&upper)), &replacement_chain(&upper));
        if next == lower {
            break;
        }
        steps += 1;
        if steps > cands.len() + 2 {
            lower = lower.intersection(&next).cloned().collect();
            upper = live_from(support_with(&replacement_chain(&lower)), &replacement_chain(&lower));
            break;
        }
        lower = next;
    }
    let replaced = replacement_chain(&upper);
    let mut active: Vec<_> = cands
        .into_iter()
        .filter(|(id, _)| lower.contains(*id) && !replaced.contains(*id))
        .map(|(_, pair)| pair)
        .collect();
    active.sort_by_key(|(a, _)| &a.id);
    (active, replay)
}

fn decision_references(a: &Assertion, id: &AssertionId) -> bool {
    let AssertionBody::Decision { targets, predecessor_heads, .. } = &a.body else {
        return false;
    };
    targets.contains(id) || predecessor_heads.contains(id) || a.replaces.contains(id)
}

pub(crate) fn active_assertions_for_reg<'a>(
    k: &'a Knowledge,
    reg: &Registry,
    day: NaiveDate,
) -> Vec<(&'a Assertion, bool)> {
    active_assertions_for_reg_in(k, reg, day, None)
}

pub(crate) fn active_assertions_for_reg_in<'a>(
    k: &'a Knowledge,
    reg: &Registry,
    day: NaiveDate,
    state: Option<&State>,
) -> Vec<(&'a Assertion, bool)> {
    resolve(k, reg, state, day).0
}

/// One liveness result: live assertions, confirmation, suppressed edges, conflicts, replay.
pub(crate) fn resolve<'a>(
    k: &'a Knowledge,
    reg: &Registry,
    state: Option<&State>,
    day: NaiveDate,
) -> (Vec<(&'a Assertion, bool)>, Graph, DecisionReplay) {
    let owned_index;
    let index = if let Some(state) = state.filter(|state| {
        !state.facts_index.originals.is_empty()
            || !k.records.iter().any(|record| matches!(record, Record::Fact(_)))
    }) {
        &state.facts_index
    } else {
        owned_index = crate::state::fact_index(k);
        &owned_index
    };
    let inferred = crate::state::item_projects_from_index(k, reg, index);
    let speakers = fact_speakers(index);
    let retracted = index.retracted.clone();
    let exclusions = registry_alias_exclusions(&k.records);
    let mut suppressed = BTreeSet::new();
    loop {
        let (live, replay) = active_assertions_inner(
            &k.assertions,
            day,
            LivenessInput {
                retracted_facts: &retracted,
                reg: Some(reg),
                registry_exclusions: &exclusions,
                state,
                inferred: Some(&inferred),
                speakers: &speakers,
                suppressed: &suppressed,
                knowledge: Some(k),
                facts: Some(index),
            },
        );
        let mut graph = project_graph(k, reg, state, &live, &replay, Some(&inferred));
        // Scope, retraction and exclusion are settled before cycle detection so a
        // dead edge cannot quarantine a live one.
        let mut grew = false;
        for (a, _) in &live {
            if !is_relationship(a) || graph.supersessions.contains_key(&a.id) {
                continue;
            }
            if !graph.edges.contains_key(&a.id) {
                graph.suppressed.insert(a.id.clone(), "scope".into());
                if suppressed.insert(a.id.clone()) {
                    grew = true;
                }
            }
        }
        let projected: BTreeSet<_> = graph.edges.keys().cloned().collect();
        graph.quarantine_cycles();
        for id in &projected {
            if !graph.edges.contains_key(id) {
                graph.suppressed.insert(id.clone(), "cycle".into());
                if suppressed.insert(id.clone()) {
                    grew = true;
                }
            }
        }
        if !grew {
            // Confirmation stays on suppressed relationships; Graph is the live projection.
            graph.supported = live
                .iter()
                .map(|(a, confirmed)| (a.id.clone(), *confirmed))
                .collect();
            graph.live = live
                .iter()
                .filter(|(a, _)| {
                    !is_relationship(a)
                        || graph.edges.contains_key(&a.id)
                        || graph.supersessions.contains_key(&a.id)
                })
                .map(|(a, confirmed)| (a.id.clone(), *confirmed))
                .collect();
            return (live, graph, replay);
        }
    }
}

fn is_relationship(a: &Assertion) -> bool {
    matches!(
        a.body,
        AssertionBody::PartOf { .. }
            | AssertionBody::RelatedTo { .. }
            | AssertionBody::DependsOn { .. }
            | AssertionBody::BlockedBy { .. }
            | AssertionBody::Supersedes { .. }
    )
}

fn project_graph(
    k: &Knowledge,
    reg: &Registry,
    state: Option<&State>,
    live: &[(&Assertion, bool)],
    replay: &DecisionReplay,
    inferred: Option<&BTreeMap<EntityId, EntityId>>,
) -> Graph {
    let mut graph = Graph::default();
    let assertions: BTreeSet<_> = k.assertions.iter().map(|a| &a.id).collect();
    for (a, confirmed) in live {
        if let AssertionBody::Supersedes { from, to } = &a.body {
            let project = a.project.as_ref().map(|id| reg.canon(id));
            if project.as_ref().is_some_and(|id| reg.is_retracted(id)) {
                continue;
            }
            if from != to && assertions.contains(from) && assertions.contains(to) {
                graph.supersessions.insert(
                    a.id.clone(),
                    Supersession {
                        assertion_id: a.id.clone(),
                        from: from.clone(),
                        to: to.clone(),
                        project,
                        confirmed: *confirmed,
                    },
                );
            }
            continue;
        }
        let Some(edge) = edge_projection(a, replay, reg, state, inferred) else {
            continue;
        };
        if edge.suppression.is_some() {
            continue;
        }
        graph.edges.insert(
            a.id.clone(),
            Relationship {
                assertion_id: a.id.clone(),
                from: edge.from,
                to: edge.to,
                kind: edge.kind,
                reason: edge.reason,
                project: edge.project,
                confirmed: *confirmed,
                valid_from: a.valid_from,
                valid_until: a.valid_until,
            },
        );
    }
    graph
}

/// Select claims after applying active owner decisions in causal order.
pub fn active_assertions(
    assertions: &[Assertion],
    day: NaiveDate,
) -> Vec<(&Assertion, bool)> {
    let retracted = BTreeSet::new();
    let speakers = BTreeMap::new();
    let suppressed = BTreeSet::new();
    active_assertions_inner(assertions, day, LivenessInput {
        retracted_facts: &retracted,
        reg: None,
        registry_exclusions: &[],
        state: None,
        inferred: None,
        speakers: &speakers,
        suppressed: &suppressed,
        knowledge: None,
        facts: None,
    }).0
}

/// Exclusions from decisions still active on `day`. Withdrawn exclusions drop out.
pub fn active_exclusions(assertions: &[Assertion], day: NaiveDate) -> Vec<ScopeExclusion> {
    decision_replay(assertions, day).exclusions
}

/// Concurrent contradictory successor/decision groups not yet resolved by one decision.
pub fn unresolved_successors(
    assertions: &[Assertion],
    day: NaiveDate,
) -> Vec<BTreeSet<AssertionId>> {
    let retracted = BTreeSet::new();
    let speakers = BTreeMap::new();
    let suppressed = BTreeSet::new();
    active_assertions_inner(assertions, day, LivenessInput {
        retracted_facts: &retracted,
        reg: None,
        registry_exclusions: &[],
        state: None,
        inferred: None,
        speakers: &speakers,
        suppressed: &suppressed,
        knowledge: None,
        facts: None,
    }).1.unresolved
}

/// Synced decisions quarantined because of dependency cycles (and their dependents).
pub fn quarantined_decisions(
    assertions: &[Assertion],
    day: NaiveDate,
) -> BTreeSet<AssertionId> {
    decision_replay(assertions, day).quarantined
}

/// True when an active exclusion suppresses this edge. Canonicalizes endpoints via `reg`.
pub fn is_excluded(
    exclusions: &[ScopeExclusion],
    reg: &Registry,
    project: Option<&EntityId>,
    kind: EdgeKind,
    from: &EntityId,
    to: Option<&EntityId>,
) -> bool {
    let project = project.map(|p| reg.canon(p));
    let mut pair: (EntityId, Option<EntityId>) = (reg.canon(from), to.map(|t| reg.canon(t)));
    let order_pair = |p: (EntityId, Option<EntityId>)| {
        if kind == EdgeKind::RelatedTo {
            if let Some(t) = &p.1 {
                if p.0 > *t {
                    return (t.clone(), Some(p.0));
                }
            }
        }
        p
    };
    pair = order_pair(pair);
    exclusions.iter().any(|scope| {
        if scope.kind != kind || project.as_ref() != Some(&reg.canon(&scope.project)) {
            return false;
        }
        order_pair((reg.canon(&scope.from), Some(reg.canon(&scope.to)))) == pair
    })
}

/// Current causal head decisions affecting `targets`, for `predecessor_heads`.
pub(crate) fn causal_predecessor_heads(
    assertions: &[Assertion],
    day: NaiveDate,
    targets: &[AssertionId],
) -> Vec<AssertionId> {
    // The same eligible decision pool `decision_replay` uses: owner origin,
    // confirmed and within its validity interval. Rows outside it never bridge
    // causal reachability between live decisions.
    let decisions: BTreeMap<&AssertionId, &Assertion> = assertions
        .iter()
        .filter(|a| {
            a.origin == AssertionOrigin::Owner
                && a.status == Status::Confirmed
                && within_interval(a, day)
                && matches!(a.body, AssertionBody::Decision { .. })
        })
        .map(|a| (&a.id, a))
        .collect();
    let replay = decision_replay(assertions, day);
    let target_set: BTreeSet<&AssertionId> = targets.iter().collect();
    // Live causal maxima include unresolved concurrent decision heads: a new
    // decision targeting them must reference every current head to resolve them.
    let live_pool: BTreeSet<&AssertionId> = replay
        .applied
        .iter()
        .chain(replay.unresolved_decisions.iter())
        .collect();
    let candidates: Vec<AssertionId> = live_pool
        .into_iter()
        .filter_map(|id| decisions.get(id).map(|a| (id, *a)))
        .filter(|(_, a)| {
            let (_, t, _) = decision_parts(a);
            t.iter().any(|id| target_set.contains(id))
        })
        .map(|(id, _)| id.clone())
        .collect();

    // Build causal refs over all decisions to test reachability between candidates.
    let mut refs: BTreeMap<&AssertionId, BTreeSet<&AssertionId>> = BTreeMap::new();
    for (id, a) in &decisions {
        let (action, t, heads) = decision_parts(a);
        refs.insert(
            id,
            heads
                .iter()
                .chain(t.iter().filter(|_| action == DecisionAction::Reverse))
                .chain(&a.replaces)
                .filter(|r| decisions.contains_key(*r))
                .collect(),
        );
    }
    let reaches = |start: &AssertionId, goal: &AssertionId| -> bool {
        let mut stack = vec![start];
        let mut seen = BTreeSet::new();
        while let Some(node) = stack.pop() {
            if node == goal {
                return true;
            }
            if seen.insert(node) {
                if let Some(next) = refs.get(&node) {
                    stack.extend(next.iter().copied());
                }
            }
        }
        false
    };

    let mut heads: Vec<AssertionId> = candidates
        .iter()
        .filter(|c| {
            !candidates
                .iter()
                .any(|other| other != *c && reaches(other, c))
        })
        .cloned()
        .collect();
    heads.sort();
    heads.dedup();
    heads
}

fn can_parent<'a>(child: &'a str, parent: &'a str, edges: &[(&'a str, &'a str)]) -> bool {
    let mut pending = vec![parent];
    let mut seen = BTreeSet::new();
    while let Some(node) = pending.pop() {
        if node == child {
            return false;
        }
        if seen.insert(node) {
            pending.extend(edges.iter().filter(|e| e.0 == node).map(|e| e.1));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_cycle() {
        let edges = [("ui", "voucher"), ("voucher", "harbor")];
        assert!(!can_parent("harbor", "ui", &edges));
        assert!(!can_parent("ui", "ui", &edges));
        assert!(can_parent("sort", "voucher", &edges));
    }
}
