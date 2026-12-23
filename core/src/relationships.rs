//! Scoped relationships derived from effective memory history.

use crate::assertions::{Assertion, AssertionBody, AssertionOrigin, DecisionAction, EdgeKind};
use crate::entities::Registry;
use crate::ids::{AssertionId, EntityId};
use crate::records::Status;
use crate::state::ItemState;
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
}

impl Graph {
    /// Derive the active graph on a specific day from the current effective history.
    /// Validity bounds are inclusive. Missing bounds are open-ended.
    pub fn at(
        k: &Knowledge,
        reg: &Registry,
        items: &BTreeMap<EntityId, ItemState>,
        day: NaiveDate,
    ) -> Self {
        let mut graph = Self::default();
        let assertions: BTreeSet<_> = k.assertions.iter().map(|a| &a.id).collect();
        for (a, confirmed) in active_assertions(&k.assertions, day) {
            use AssertionBody::*;
            let project = a.project.as_ref().map(|id| reg.canon(id));
            let (kind, from, to, reason) = match &a.body {
                PartOf { from, to } => (EdgeKind::PartOf, from, Some(to), None),
                RelatedTo { from, to } => (EdgeKind::RelatedTo, from, Some(to), None),
                DependsOn { from, to } => (EdgeKind::DependsOn, from, Some(to), None),
                BlockedBy { from, to, reason } => {
                    (EdgeKind::BlockedBy, from, to.as_ref(), reason.clone())
                }
                Supersedes { from, to }
                    if from != to && assertions.contains(from) && assertions.contains(to) =>
                {
                    graph.supersessions.insert(
                        a.id.clone(),
                        Supersession {
                            assertion_id: a.id.clone(),
                            from: from.clone(),
                            to: to.clone(),
                            project,
                            confirmed,
                        },
                    );
                    continue;
                }
                _ => continue,
            };
            let (mut from, mut to) = (reg.canon(from), to.map(|id| reg.canon(id)));
            if kind == EdgeKind::RelatedTo {
                if let Some(to) = to.as_mut().filter(|to| **to < from) {
                    std::mem::swap(&mut from, to);
                }
            }
            let scopes: BTreeSet<_> = std::iter::once(&from)
                .chain(to.as_ref())
                .filter_map(|id| items.get(id).and_then(|item| item.project.as_ref()))
                .collect();
            if kind == EdgeKind::PartOf
                && (scopes.len() > 1
                    || project
                        .as_ref()
                        .is_some_and(|p| scopes.iter().any(|s| *s != p)))
            {
                continue;
            }
            let project = project.or_else(|| {
                (scopes.len() == 1).then(|| (*scopes.first().expect("one project")).clone())
            });
            graph.edges.insert(
                a.id.clone(),
                Relationship {
                    assertion_id: a.id.clone(),
                    from,
                    to,
                    kind,
                    reason,
                    project,
                    confirmed,
                    valid_from: a.valid_from,
                    valid_until: a.valid_until,
                },
            );
        }
        graph.quarantine_cycles();
        graph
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
        let old = Graph::at(&before.k, &before.reg, &before.st.items, day);
        let new = Graph::at(&after.k, &after.reg, &after.st.items, day);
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

/// Select claims after applying active owner decisions in causal order.
pub(crate) fn active_assertions(
    assertions: &[Assertion],
    day: NaiveDate,
) -> Vec<(&Assertion, bool)> {
    let mut decisions: BTreeMap<_, _> = assertions
        .iter()
        .filter(|a| {
            a.origin == AssertionOrigin::Owner
                && a.status == Status::Confirmed
                && within_interval(a, day)
                && matches!(a.body, AssertionBody::Decision { .. })
        })
        .map(|a| (&a.id, a))
        .collect();
    let mut dependents = BTreeMap::<_, usize>::new();
    let mut references = BTreeMap::<_, BTreeSet<_>>::new();
    for (id, a) in &decisions {
        let AssertionBody::Decision {
            action,
            targets,
            predecessor_heads,
            ..
        } = &a.body
        else {
            unreachable!()
        };
        let refs: BTreeSet<_> = predecessor_heads
            .iter()
            .chain(
                targets
                    .iter()
                    .filter(|_| *action == DecisionAction::Reverse),
            )
            .chain(&a.replaces)
            .filter(|target| decisions.contains_key(target))
            .collect();
        for prior in &refs {
            *dependents.entry(*prior).or_default() += 1;
        }
        references.insert(*id, refs);
    }
    let mut heads: BTreeSet<_> = decisions
        .values()
        .filter(|a| !dependents.contains_key(&a.id))
        .map(|a| (a.at, &a.id))
        .collect();
    let mut withdrawn = BTreeSet::new();
    let mut actions = BTreeMap::new();
    while let Some((_, id)) = heads.pop_last() {
        let a = decisions.remove(id).expect("known decision head");
        let AssertionBody::Decision {
            action, targets, ..
        } = &a.body
        else {
            unreachable!()
        };
        if !withdrawn.contains(id) {
            if *action == DecisionAction::Reverse {
                withdrawn.extend(targets);
            } else {
                for target in targets {
                    actions.entry(target).or_insert(*action);
                }
            }
        }
        for prior in &references[id] {
            let count = dependents.get_mut(prior).expect("known dependency");
            *count -= 1;
            if *count == 0 {
                heads.insert((decisions[prior].at, prior));
            }
        }
    }
    let eligible: Vec<_> = assertions
        .iter()
        .filter(|a| within_interval(a, day) && !matches!(a.body, AssertionBody::Decision { .. }))
        .filter_map(|a| match actions.get(&a.id) {
            Some(
                DecisionAction::Reject
                | DecisionAction::Dismiss
                | DecisionAction::Forget
                | DecisionAction::Edit,
            ) => None,
            Some(DecisionAction::Confirm) => Some((a, true)),
            _ => Some((a, a.status == Status::Confirmed)),
        })
        .collect();
    let replaced: BTreeSet<_> = eligible
        .iter()
        .filter(|(_, confirmed)| *confirmed)
        .flat_map(|(a, _)| a.replaces.iter())
        .collect();
    eligible
        .into_iter()
        .filter(|(a, _)| !replaced.contains(&a.id))
        .collect()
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
        let edges = [("ui", "voucher"), ("voucher", "topup")];
        assert!(!can_parent("topup", "ui", &edges));
        assert!(!can_parent("ui", "ui", &edges));
        assert!(can_parent("sort", "voucher", &edges));
    }
}
