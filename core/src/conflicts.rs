//! Conflict rules. A conflict never rejects a fact; it marks it unconfirmed
//! so the owner gets a one-tap question.

use crate::assertions::{Assertion, DecisionAction};
use crate::ids::EntityId;
use crate::inbox::Note;
use crate::records::*;
use crate::state::State;
use crate::store::Knowledge;
use crate::text::fold;
use chrono::{Duration, NaiveDate};
use std::collections::BTreeSet;

/// The KB owner; reporting status as them is normal.
const ME: &str = "person/me";

fn start_of(w: &When) -> NaiveDate {
    match w {
        When::Day(d) => *d,
        When::Range { from, .. } => *from,
    }
}

/// Effective date of the fact being checked.
fn effective(f: &Fact, note: &Note) -> NaiveDate {
    f.when.as_ref().map(start_of).unwrap_or_else(|| note.captured_at.date_naive())
}

/// Effective date of an already-filed fact.
fn effective_existing(f: &Fact) -> NaiveDate {
    f.when.as_ref().map(start_of).unwrap_or_else(|| f.at.date_naive())
}

fn name(id: &EntityId) -> String {
    let s = id.to_string();
    s.rsplit('/').next().unwrap_or(&s).to_string()
}

fn item_name(id: &EntityId) -> String {
    name(id).to_uppercase()
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Owner,
    Status,
    Due,
    Project,
}

fn fields_of(body: &FactBody) -> &'static [Field] {
    match body {
        FactBody::Item { op: ItemOp::Create, to_status: Some(ItemStatus::Done), to, .. } => {
            if to.is_some() { &[Field::Owner, Field::Status] } else { &[Field::Status] }
        }
        FactBody::Item { op: ItemOp::Create, to: Some(_), .. } | FactBody::Item { op: ItemOp::Assign, .. } => {
            &[Field::Owner]
        }
        FactBody::Item { op: ItemOp::Status, .. } => &[Field::Status],
        FactBody::Item { op: ItemOp::Due, .. } => &[Field::Due],
        FactBody::Item { op: ItemOp::LinkProject, .. } => &[Field::Project],
        _ => &[],
    }
}

/// Human-readable reasons the fact conflicts with what is known; empty means none.
pub fn check(fact: &Fact, note: &Note, state: &State, same_batch: &[Fact]) -> Vec<String> {
    let mut reasons = Vec::new();
    let date = effective(fact, note);
    match &fact.body {
        FactBody::Item { op, item, to, to_status, .. } => {
            let st = state.items.get(item);
            // Rule 1: done by someone who is not the owner.
            if matches!(op, ItemOp::Status | ItemOp::Create) && *to_status == Some(ItemStatus::Done) {
                let me = EntityId::new(ME);
                let actor = match (to, &fact.speaker) {
                    (Some(t), _) => Some(t),
                    (None, Some(s)) if *s != me => Some(s),
                    _ => None,
                };
                if let (Some(owner), Some(actor)) = (st.and_then(|s| s.owner.as_ref()), actor) {
                    if actor != owner {
                        reasons.push(format!(
                            "{} is owned by {}, but {} marked it done",
                            item_name(item),
                            name(owner),
                            name(actor)
                        ));
                    }
                }
            }
            // Rule 2: reassigned right after being assigned, or two owners in one batch.
            if *op == ItemOp::Assign {
                if let Some(b) = to {
                    let previous = st.and_then(|st| {
                        let a = st.owner.as_ref().filter(|a| *a != b)?;
                        let recent = st
                            .facts
                            .iter()
                            .filter_map(|id| state.facts.get(id))
                            .filter(|f| matches!(&f.body, FactBody::Item { op: ItemOp::Create | ItemOp::Assign, item: i, to: Some(_), .. } if i == item))
                            .map(effective_existing)
                            .max()
                            .is_some_and(|owned| owned >= date - Duration::days(1));
                        recent.then_some(a)
                    });
                    let in_batch = same_batch.iter().find_map(|o| match &o.body {
                        FactBody::Item { op: ItemOp::Assign, item: i, to: Some(t), .. } if i == item && t != b => Some(t),
                        _ => None,
                    });
                    if let Some(a) = previous.or(in_batch) {
                        reasons.push(format!(
                            "{} was assigned to {} just before, now to {}",
                            item_name(item),
                            name(a),
                            name(b)
                        ));
                    }
                }
            }
            // Rule 5: out of order.
            for field in fields_of(&fact.body) {
                let Some(st) = st else { break };
                let late = st.facts.iter().filter_map(|id| state.facts.get(id)).any(|e| {
                    e.id != fact.id
                        && fields_of(&e.body).contains(field)
                        && effective_existing(e) > date
                        && note.captured_at > e.at
                });
                if late {
                    reasons.push(format!(
                        "{} already has a later {} entry, but this note was written afterwards",
                        item_name(item),
                        match field {
                            Field::Owner => "owner",
                            Field::Status => "status",
                            Field::Due => "due date",
                            Field::Project => "project",
                        }
                    ));
                }
            }
        }
        // Rule 3: metric jump.
        FactBody::Metric { name: mname, value, .. } => {
            if let Some(m) = state.metrics.get(&fold(mname)) {
                let latest = m.latest.0.abs();
                if latest != 0.0 && (value.abs() > latest * 10.0 || value.abs() < latest * 0.1) {
                    reasons.push(format!("{} is {}, but it was {} last time", mname, value, m.latest.0));
                }
            }
        }
        // Rule 4: reversed the day it was made.
        FactBody::Decision { op: DecisionOp::Reverse | DecisionOp::Supersede, project, target, .. } => {
            let row = match target {
                Some(t) => state.decisions.iter().find(|d| d.facts.first() == Some(t)),
                None => state.decisions.iter().rev().find(|d| d.in_force && d.project == *project),
            };
            if let Some(d) = row.filter(|d| d.when == date) {
                reasons.push(format!("The decision \"{}\" was made on the same day it is now reversed", d.text));
            }
        }
        _ => {}
    }
    reasons
}

/// Two decision actions disagree when one activates a claim and the other withdraws it.
pub(crate) fn contradictory_actions(left: DecisionAction, right: DecisionAction) -> bool {
    use DecisionAction::*;
    matches!(
        (left, right),
        (Confirm, Reject | Dismiss | Forget | Edit)
            | (Reject | Dismiss | Forget | Edit, Confirm)
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionConflictKind {
    ConcurrentSuccessors,
    DependencyCycle,
}

/// A conflict between decision histories that sync preserved for owner review.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DecisionConflict {
    pub kind: DecisionConflictKind,
    pub assertions: BTreeSet<crate::ids::AssertionId>,
    pub project: Option<EntityId>,
    pub explanation: String,
}

/// Concurrent contradictory successors and quarantined cyclic dependencies from sync.
pub fn decision_conflicts(k: &Knowledge, day: NaiveDate) -> Vec<DecisionConflict> {
    let by_id: std::collections::BTreeMap<_, &Assertion> =
        k.assertions.iter().map(|a| (&a.id, a)).collect();
    let project_of = |ids: &BTreeSet<crate::ids::AssertionId>| {
        ids.iter()
            .filter_map(|id| by_id.get(id).and_then(|a| a.project.clone()))
            .next()
    };
    let mut out = Vec::new();
    for group in crate::relationships::unresolved_successors(&k.assertions, day) {
        let explanation = if group.iter().any(|id| {
            by_id.get(id).is_some_and(|a| matches!(a.body, crate::assertions::AssertionBody::Decision { .. }))
        }) {
            "Concurrent owner decisions disagree; choose one resolution that references all of them."
                .into()
        } else {
            "Concurrent edits replace the same assertion; choose a successor referencing both.".into()
        };
        out.push(DecisionConflict {
            project: project_of(&group),
            assertions: group,
            kind: DecisionConflictKind::ConcurrentSuccessors,
            explanation,
        });
    }
    let cyclic = crate::relationships::quarantined_decisions(&k.assertions, day);
    if !cyclic.is_empty() {
        out.push(DecisionConflict {
            project: project_of(&cyclic),
            assertions: cyclic,
            kind: DecisionConflictKind::DependencyCycle,
            explanation: "Synced owner decisions have cyclic dependencies and were quarantined.".into(),
        });
    }
    out
}
