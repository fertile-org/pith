//! Temporal interpretation for versioned event assertions.

use crate::assertions::{Assertion, AssertionBody, AssertionOrigin, AssertionSource, EventBasis, EventRole, VERSION};
use crate::dates::{ambiguous_numeric_date, dated_spans, explicit_dates, resolve_relative};
use crate::entities::Registry;
use crate::extract::RawFact;
use crate::ids::{new_assertion_id, EntityId, FactId, NoteId};
use crate::inbox::Note;
use crate::records::{Correction, CorrectionOp, Fact, FactBody, ItemOp, ItemStatus, Record, When};
use crate::state::State;
use crate::store::Knowledge;
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

fn observed(scheduled: bool, conditional: bool) -> bool {
    !scheduled && !conditional
}

/// Reject whole-note evidence spanning separate clauses. A comma before a
/// date's year or a subordinate condition is part of the same clause.
pub(crate) fn is_event_clause(quote: &str) -> bool {
    static SEPARATE_PLAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)(?:[,;.!?]\s*|\s+(?:and|but|và|nhưng)\s+)(?:(?:we|they|I)\s+(?:will|plan|intend)\b|(?:will|plans?\s+to|intend\s+to|scheduled\s+to)\b|(?:(?:chúng tôi|chúng ta|mình|tôi)\s+)?(?:dự kiến|lên kế hoạch|sẽ)\b)"
    ).expect("event clause boundary"));
    crate::evidence::folded_clauses(quote).len() <= 1 && !SEPARATE_PLAN.is_match(quote)
}

fn future_or_conditional(quote: &str) -> (bool, bool) {
    static FUTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)\b(?:(?:will|shall|plans?\s+to|intend(?:s)?\s+to|scheduled\s+to|going\s+to)\b|(?:dự kiến|lên kế hoạch|sẽ)\b)"
    ).expect("future language"));
    static CONDITIONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)\b(?:if|only\s+when|provided\s+that|conditional\s+on|nếu|chỉ\s+khi|với\s+điều\s+kiện)\b"
    ).expect("conditional language"));
    (FUTURE.is_match(quote), CONDITIONAL.is_match(quote))
}

fn restart_prerequisite(quote: &str) -> Option<&str> {
    static RESTART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^\s*(?:(?:please|hãy|vui\s+lòng)\s+)?|\b(?:can|could|may|should|will|plans?\s+to|có\s+thể|nên|sẽ)\s+)(?:restart|resume|continue|chạy\s+lại|tiếp\s+tục|khởi\s+động\s+lại|khôi\s+phục)\b")
            .expect("restart command")
    });
    static PREREQUISITE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:(?:after|once|when)\s+(?:unblock(?:ed|ing)?|approval|approved|clearance|cleared)|(?:sau\s+)?khi\s+(?:được\s+)?(?:duyệt|phê\s+duyệt|thông\s+qua|gỡ\s+chặn|mở\s+chặn))\b")
            .expect("restart prerequisite")
    });
    let restart = RESTART.find(quote)?;
    PREREQUISITE.find_at(quote, restart.end()).map(|span| span.as_str())
}

fn has_deadline(quote: &str, due_operation: bool) -> bool {
    static DEADLINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:due|deadline|no\s+later\s+than|hạn|chậm\s+nhất)\b")
            .expect("explicit deadline wording")
    });
    static DUE_BY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:trước\s+ngày|(?:by|before)\s+(?:\d|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|today|tomorrow|(?:next|this)\s+))")
            .expect("deadline time bounds")
    });
    DEADLINE.is_match(quote) || (due_operation && DUE_BY.is_match(quote))
}

#[derive(Debug, Clone)]
pub(crate) struct Event {
    pub role: EventRole,
    pub basis: EventBasis,
    pub when: Option<When>,
    pub date_text: Option<String>,
    pub condition: Option<String>,
    pub reason: Option<String>,
    pub date_doubt: bool,
    pub evidence_doubt: bool,
}

impl Event {
    pub(crate) fn interpret(raw: &RawFact, captured: NaiveDateTime, chat_day: Option<NaiveDate>) -> Self {
        use crate::extract::RawBody;
        let supplied = raw.event.as_ref();
        let supplied_role = supplied.map(|e| e.role);
        let due_operation = matches!(raw.body, RawBody::Item { op: ItemOp::Due, .. });
        let planned_operation = supplied_role == Some(EventRole::Planned)
            || matches!(raw.body, RawBody::Item { op: ItemOp::Plan, .. });
        let deadline = (due_operation || planned_operation)
            && matches!(raw.body, RawBody::Item { .. })
            && has_deadline(&raw.quote, due_operation);
        let given_condition = supplied.and_then(|e| e.condition.as_deref());
        let prerequisite = restart_prerequisite(&raw.quote);
        let condition = given_condition.or(prerequisite);
        let reason = supplied.and_then(|e| e.reason.as_deref());
        let valid_span = |span: &str| !span.trim().is_empty() && raw.quote.contains(span);
        let (future_words, conditional_words) = future_or_conditional(&raw.quote);
        let scheduled = (planned_operation || future_words) && !deadline;
        let mut role = if !observed(scheduled, condition.is_some() || conditional_words) {
            EventRole::Planned
        } else if deadline {
            EventRole::Due
        } else {
            EventRole::Observed
        };
        let proposed = proposed_when(raw);
        let date_text = supplied.and_then(|e| e.date_text.as_deref()).or(raw.when_text.as_deref());
        let local_text = date_text.filter(|span| valid_span(span));
        let text = crate::text::nfc(&raw.quote);
        let relative = resolve_relative(&text, captured);
        let (explicit, conflicting_days) = explicit_when(&text, captured.date(), role);
        let (when, basis) = if conflicting_days {
            (None, EventBasis::Unknown)
        } else if let Some(when) = explicit {
            (Some(when), EventBasis::Explicit)
        } else if let Some(when) = relative {
            (Some(when), EventBasis::Relative)
        } else if role == EventRole::Observed {
            let day = chat_day.unwrap_or_else(|| captured.date());
            (Some(When::Day(day)), EventBasis::CaptureInferred)
        } else {
            (None, EventBasis::Unknown)
        };
        let future_observation = role == EventRole::Observed && when.as_ref().is_some_and(|when| {
            match when {
                When::Day(day) => *day > captured.date(),
                When::Range { from, .. } => *from > captured.date(),
            }
        });
        if future_observation {
            role = EventRole::Planned;
        }
        let date_doubt = conflicting_days || ambiguous_numeric_date(&text)
            || date_text.is_some_and(|_| {
                local_text.is_none_or(|excerpt| match basis {
                    EventBasis::Explicit => {
                        explicit_when(&crate::text::nfc(excerpt), captured.date(), role).0 != when
                    }
                    EventBasis::Relative => resolve_relative(excerpt, captured) != when,
                    _ => true,
                })
            })
            || proposed.is_some_and(|proposed| when.as_ref() != Some(proposed))
            || supplied.is_some_and(|e| e.basis != basis)
            || (role == EventRole::Due && when.is_none());
        let evidence_doubt = future_observation || (due_operation && !deadline)
            || (deadline && role != EventRole::Due)
            || condition.is_some_and(|span| !valid_span(span))
            || reason.is_some_and(|span| !valid_span(span))
            || supplied_role.is_some_and(|given| given != role && given_condition.is_none());
        Self {
            role,
            basis,
            when,
            date_text: local_text.map(str::to_owned),
            condition: condition.filter(|span| valid_span(span)).map(str::to_owned),
            reason: reason.filter(|span| valid_span(span)).map(str::to_owned),
            date_doubt,
            evidence_doubt,
        }
    }

    pub(crate) fn suppress_borrowed_date(
        &mut self, raw: &RawFact, others: &[RawFact], captured: NaiveDateTime,
    ) {
        if !self.date_doubt || self.basis != EventBasis::CaptureInferred
            || !explicit_dates(&raw.quote, captured.year()).is_empty()
            || resolve_relative(&raw.quote, captured).is_some()
        {
            return;
        }
        if others.iter().filter(|other| other.quote != raw.quote).any(|other| {
            let sibling = Self::interpret(other, captured, None);
            sibling.role != EventRole::Observed && !sibling.date_doubt
                && sibling.when.is_some() && sibling.when.as_ref() == proposed_when(raw)
        }) {
            self.date_doubt = false;
        }
    }

    pub(crate) fn assertion(&self, fact: &Fact, device: &str) -> Assertion {
        let project = match &fact.body {
            FactBody::Item { project, .. }
            | FactBody::Shipped { project, .. }
            | FactBody::Decision { project, .. } => project.clone(),
            _ => None,
        };
        Assertion {
            v: VERSION,
            id: new_assertion_id(),
            device: device.to_owned(),
            batch: fact.batch.clone(),
            at: fact.at,
            origin: AssertionOrigin::Extraction,
            status: fact.status,
            project,
            generated_from: Some(fact.note.clone()),
            body: AssertionBody::Event {
                fact: fact.id.clone(),
                role: self.role,
                basis: self.basis,
                when: self.when.clone(),
                condition: self.condition.clone(),
                reason: self.reason.clone(),
            },
            valid_from: None,
            valid_until: None,
            sources: vec![AssertionSource {
                note: fact.note.clone(),
                fact: Some(fact.id.clone()),
                quote: fact.quote.clone(),
            }],
            depends_on: vec![],
            replaces: vec![],
        }
    }

    pub(crate) fn apply_to(&self, body: &mut FactBody) {
        if let FactBody::Item { op, to, to_status, due, text, .. } = body {
            match self.role {
                EventRole::Observed => {
                    if *op == ItemOp::Due {
                        *op = ItemOp::Comment;
                        *due = None;
                        *to_status = None;
                    }
                    // Preserve only a quoted blocker reason on the status fact.
                    if *op == ItemOp::Status {
                        *due = None;
                        if *to_status == Some(ItemStatus::Blocked) {
                            *text = self.reason.clone();
                        }
                    }
                }
                EventRole::Planned => {
                    *op = ItemOp::Plan;
                    *due = None;
                }
                EventRole::Due => {
                    *op = ItemOp::Due;
                    *due = self.when.clone();
                    *to = None;
                    *to_status = None;
                }
            }
        }
    }
}

fn proposed_when(raw: &RawFact) -> Option<&When> {
    use crate::extract::RawBody;
    raw.event.as_ref().and_then(|event| event.when.as_ref()).or_else(|| {
        if let RawBody::Item { op: ItemOp::Due, due: Some(due), .. } = &raw.body {
            return Some(due);
        }
        raw.when.as_ref()
    })
}

/// Resolve the written endpoints. A yearless plan rolls forward and a
/// yearless observation rolls back when it crosses New Year.
fn explicit_when(text: &str, captured: NaiveDate, role: EventRole) -> (Option<When>, bool) {
    let year = captured.year();
    let alternate = if role == EventRole::Observed { year - 1 } else { year + 1 };
    let mut dates = dated_spans(text, year);
    let other_year = dated_spans(text, alternate);
    for ((date, _), (alternate, _)) in dates.iter_mut().zip(other_year) {
        if match role {
            EventRole::Observed => *date > captured,
            EventRole::Planned | EventRole::Due => *date < captured,
        } {
            *date = alternate;
        }
    }
    dates.sort_by_key(|(_, span)| span.start);
    match dates.as_slice() {
        [] => (None, false),
        [(day, _)] => (Some(When::Day(*day)), false),
        [(from, left), (to, right)] if right.start >= left.end
            && range_connector(&text[..left.start], &text[left.end..right.start]) =>
        {
            if from > to {
                return (None, true);
            }
            (Some(When::Range { from: *from, to: *to }), false)
        }
        [(day, _), rest @ ..] if rest.iter().all(|(date, _)| date == day) => {
            (Some(When::Day(*day)), false)
        }
        _ => (None, true),
    }
}

fn event_start(when: Option<&When>, fact: &Fact) -> Option<NaiveDate> {
    when.or(fact.when.as_ref()).map(crate::state::start_of)
}

fn item_status(fact: &Fact) -> Option<(EntityId, ItemOp, Option<ItemStatus>)> {
    match &fact.body {
        FactBody::Item { item, op, to_status, .. } => Some((item.clone(), *op, *to_status)),
        _ => None,
    }
}

/// Recording time of an effective status: the fact time, or a later in-effect
/// Replace that produced the current `to_status`. The fact id is the stable tie-break.
fn status_recorded(
    fact: &Fact,
    status: ItemStatus,
    originals: &HashMap<FactId, Option<ItemStatus>>,
    replaces: &HashMap<FactId, Vec<Correction>>,
) -> (DateTime<FixedOffset>, FactId) {
    let mut at = fact.at;
    let mut tie = fact.id.clone();
    if originals.get(&fact.id).copied().flatten() != Some(status) {
        if let Some(corrections) = replaces.get(&fact.id) {
            for correction in corrections {
                let CorrectionOp::Replace { with, .. } = &correction.op else { continue };
                let FactBody::Item { to_status: Some(replaced), .. } = with else { continue };
                if *replaced == status && (correction.at, &correction.id) > (at, &tie) {
                    at = correction.at;
                    tie = correction.id.clone();
                }
            }
        }
    }
    (at, tie)
}

fn status_index(k: &Knowledge) -> (HashMap<FactId, Option<ItemStatus>>, HashMap<FactId, Vec<Correction>>) {
    let mut originals = HashMap::new();
    let mut corrections = Vec::new();
    for record in &k.records {
        match record {
            Record::Fact(fact) => {
                originals.insert(
                    fact.id.clone(),
                    item_status(fact).and_then(|(_, _, status)| status),
                );
            }
            Record::Correction(correction) => corrections.push(correction.clone()),
        }
    }
    let mut replaces: HashMap<FactId, Vec<Correction>> = HashMap::new();
    for correction in crate::records::effective_corrections(&corrections) {
        if let CorrectionOp::Replace { fact, .. } = &correction.op {
            replaces.entry(fact.clone()).or_default().push(correction);
        }
    }
    (originals, replaces)
}

fn recorded_after(
    status_at: DateTime<FixedOffset>,
    status_id: &FactId,
    plan_at: DateTime<FixedOffset>,
    plan_id: &FactId,
) -> bool {
    (status_at, status_id) > (plan_at, plan_id)
}

fn overtakes(plan_target: Option<ItemStatus>, status: ItemStatus) -> bool {
    matches!(status, ItemStatus::Done | ItemStatus::Dropped) || plan_target == Some(status)
}

struct StatusFact {
    recorded_at: DateTime<FixedOffset>,
    recorded_id: FactId,
    start: NaiveDate,
    status: ItemStatus,
}

/// Live planned events that are still pending for current Ask and the item page.
///
/// A plan stays pending while its assertion is live in `state.graph.live` and no
/// effective status fact on the same canonical item has overtaken it. Status
/// facts are the live item facts that carry `to_status` from create, status or
/// done, including owner corrections and facts with no Event assertion. Planned
/// facts keep `to_status` after `Event::apply_to`, but they are not status
/// facts. A plan with target status T is overtaken by a status fact
/// recorded after the plan (`at`, then fact id), whose effective start is not
/// before the day the plan was recorded, and whose status is T, done or
/// dropped. Any other status leaves the plan pending. A plan without a target
/// status is overtaken only by done or dropped. A backdated status whose
/// effective start is before the plan's recorded day does not count. If the
/// overtaking fact is later retracted or undone, the plan is pending again. A
/// plan whose date has passed with no restart stays visible. Retracted,
/// replaced, excluded or undone plans are not live and never appear.
///
/// Among remaining pending plans on the same canonical item and project scope
/// with the same target status, a newer plan moves an older one when it was
/// recorded later from a different note, both have dates and the dates differ,
/// they share a capture device or were recorded at least
/// [`MOVED_PLAN_DEVICE_GAP`] apart, and a newer unconfirmed plan does not move
/// an older confirmed one. Check-ins without a target are never moved. If the
/// newer plan is no longer pending, the older one is pending again unless it
/// was itself overtaken. Capture device comes from the source note; an unknown
/// device counts as a different device.
pub(crate) struct PendingPlan<'a> {
    pub assertion: &'a Assertion,
    pub fact: &'a Fact,
    pub item: EntityId,
    pub confirmed: bool,
}

pub(crate) struct MovedPlan<'a> {
    pub assertion: &'a Assertion,
    pub fact: &'a Fact,
    pub item: EntityId,
    pub confirmed: bool,
    pub moved_to: NaiveDate,
}

/// Different capture devices keep both plans unless they were recorded at least
/// this far apart.
pub(crate) const MOVED_PLAN_DEVICE_GAP: Duration = Duration::hours(24);

pub(crate) fn pending_plans<'a>(
    k: &'a Knowledge,
    state: &'a State,
    reg: &Registry,
    notes: &[Note],
) -> (Vec<PendingPlan<'a>>, Vec<MovedPlan<'a>>) {
    let mut live_plans = Vec::new();
    let mut planned_items = BTreeSet::new();
    for assertion in &k.assertions {
        let Some(&confirmed) = state.graph.live.get(&assertion.id) else { continue };
        let AssertionBody::Event { fact, role: EventRole::Planned, .. } = &assertion.body else {
            continue;
        };
        let Some(stored) = state.facts.get(fact) else { continue };
        let Some((item, _, target)) = item_status(stored) else { continue };
        let item = reg.canon(&item);
        planned_items.insert(item.clone());
        live_plans.push((assertion, stored, item, target, confirmed));
    }
    if live_plans.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let (originals, replaces) = status_index(k);
    let mut status_by_item: BTreeMap<EntityId, Vec<StatusFact>> = BTreeMap::new();
    for fact in state.facts.values() {
        let Some((item, op, Some(status))) = item_status(fact) else { continue };
        if op == ItemOp::Plan {
            continue;
        }
        let item = reg.canon(&item);
        if !planned_items.contains(&item) {
            continue;
        }
        let (recorded_at, recorded_id) = status_recorded(fact, status, &originals, &replaces);
        let start = fact.when.as_ref().map(crate::state::start_of).unwrap_or_else(|| recorded_at.date_naive());
        status_by_item.entry(item).or_default().push(StatusFact {
            recorded_at,
            recorded_id,
            start,
            status,
        });
    }

    let mut plans = Vec::new();
    for (assertion, stored, item, target, confirmed) in live_plans {
        let recorded_day = stored.at.date_naive();
        let overtaken = status_by_item.get(&item).into_iter().flatten().any(|status| {
            recorded_after(status.recorded_at, &status.recorded_id, stored.at, &stored.id)
                && status.start >= recorded_day
                && overtakes(target, status.status)
        });
        if overtaken {
            continue;
        }
        plans.push(PendingPlan { assertion, fact: stored, item, confirmed });
    }
    let (plans, moved) = split_moved_plans(plans, state, reg, notes);
    let mut plans = plans;
    plans.sort_by(|a, b| {
        let a_start = match &a.assertion.body {
            AssertionBody::Event { when, .. } => event_start(when.as_ref(), a.fact),
            _ => None,
        };
        let b_start = match &b.assertion.body {
            AssertionBody::Event { when, .. } => event_start(when.as_ref(), b.fact),
            _ => None,
        };
        (a_start, &a.assertion.id).cmp(&(b_start, &b.assertion.id))
    });
    (plans, moved)
}

fn plan_target(plan: &PendingPlan<'_>) -> Option<ItemStatus> {
    item_status(plan.fact).and_then(|(_, _, status)| status)
}

fn status_key(status: ItemStatus) -> u8 {
    match status {
        ItemStatus::Open => 0,
        ItemStatus::InProgress => 1,
        ItemStatus::Blocked => 2,
        ItemStatus::Done => 3,
        ItemStatus::Dropped => 4,
    }
}

fn plan_date(plan: &PendingPlan<'_>) -> Option<NaiveDate> {
    match &plan.assertion.body {
        AssertionBody::Event { when, .. } => event_start(when.as_ref(), plan.fact),
        _ => plan.fact.when.as_ref().map(crate::state::start_of),
    }
}

fn plan_project(
    plan: &PendingPlan<'_>,
    state: &State,
    reg: &Registry,
) -> Option<EntityId> {
    if let Some(project) = crate::state::item_project(state, &plan.item, reg) {
        return Some(project);
    }
    let project = match &plan.fact.body {
        FactBody::Item { project: Some(project), .. } => Some(project),
        _ => plan.assertion.project.as_ref(),
    };
    project.map(|project| reg.canon(project))
}

struct PlanMove {
    index: usize,
    at: DateTime<FixedOffset>,
    note: NoteId,
    date: Option<NaiveDate>,
    device: Option<String>,
    confirmed: bool,
}

#[derive(Default)]
struct MovePool {
    newest: Option<usize>,
    newest_diff_date: Option<usize>,
    newest_diff_note: Option<usize>,
    newest_diff_both: Option<usize>,
    newest_diff_date_other_note: Option<usize>,
    newest_diff_note_other_date: Option<usize>,
}

impl MovePool {
    fn add_older(&mut self, group: &[PlanMove], index: usize) {
        let plan = &group[index];
        if plan.date.is_none() {
            return;
        }
        let Some(newest) = self.newest else {
            self.newest = Some(index);
            return;
        };
        let head = &group[newest];
        if self.newest_diff_date.is_none() && plan.date != head.date {
            self.newest_diff_date = Some(index);
        }
        if self.newest_diff_note.is_none() && plan.note != head.note {
            self.newest_diff_note = Some(index);
        }
        if self.newest_diff_both.is_none() && plan.date != head.date && plan.note != head.note {
            self.newest_diff_both = Some(index);
        }
        if let Some(diff) = self.newest_diff_date {
            if self.newest_diff_date_other_note.is_none()
                && plan.date != head.date
                && plan.note != group[diff].note
            {
                self.newest_diff_date_other_note = Some(index);
            }
        }
        if let Some(diff) = self.newest_diff_note {
            if self.newest_diff_note_other_date.is_none()
                && plan.note != head.note
                && plan.date != group[diff].date
            {
                self.newest_diff_note_other_date = Some(index);
            }
        }
    }

    fn newest_mover(&self, group: &[PlanMove], older: &PlanMove) -> Option<usize> {
        let newest = self.newest?;
        let head = &group[newest];
        let date = older.date?;
        if head.date != Some(date) && head.note != older.note {
            return Some(newest);
        }
        if head.date == Some(date) && head.note == older.note {
            return self.newest_diff_both;
        }
        if head.date == Some(date) {
            let diff = self.newest_diff_date?;
            if group[diff].note != older.note {
                return Some(diff);
            }
            return self.newest_diff_date_other_note;
        }
        let diff = self.newest_diff_note?;
        if group[diff].date != Some(date) {
            return Some(diff);
        }
        self.newest_diff_note_other_date
    }
}

fn later_plan<'a>(group: &'a [PlanMove], left: Option<usize>, right: Option<usize>) -> Option<&'a PlanMove> {
    match (left, right) {
        (Some(left), Some(right)) => {
            if (group[left].at, left) >= (group[right].at, right) {
                Some(&group[left])
            } else {
                Some(&group[right])
            }
        }
        (Some(left), None) => Some(&group[left]),
        (None, Some(right)) => Some(&group[right]),
        (None, None) => None,
    }
}

fn split_moved_plans<'a>(
    plans: Vec<PendingPlan<'a>>,
    state: &State,
    reg: &Registry,
    notes: &[Note],
) -> (Vec<PendingPlan<'a>>, Vec<MovedPlan<'a>>) {
    let devices: HashMap<_, _> = notes.iter().map(|note| (&note.id, note.device.as_str())).collect();
    let mut groups: BTreeMap<(EntityId, Option<EntityId>, u8), Vec<usize>> = BTreeMap::new();
    for (index, plan) in plans.iter().enumerate() {
        let Some(target) = plan_target(plan) else { continue };
        groups
            .entry((plan.item.clone(), plan_project(plan, state, reg), status_key(target)))
            .or_default()
            .push(index);
    }

    let mut moved_to: Vec<Option<NaiveDate>> = vec![None; plans.len()];
    for indexes in groups.values_mut() {
        indexes.sort_by(|left, right| {
            (plans[*left].fact.at, &plans[*left].fact.id)
                .cmp(&(plans[*right].fact.at, &plans[*right].fact.id))
        });
        let group: Vec<PlanMove> = indexes
            .iter()
            .map(|&index| {
                let plan = &plans[index];
                PlanMove {
                    index,
                    at: plan.fact.at,
                    note: plan.fact.note.clone(),
                    date: plan_date(plan),
                    device: devices.get(&plan.fact.note).map(|device| (*device).to_string()),
                    confirmed: plan.confirmed,
                }
            })
            .collect();
        let mut by_device: HashMap<String, (MovePool, MovePool)> = HashMap::new();
        let mut old_all = MovePool::default();
        let mut old_confirmed = MovePool::default();
        let mut later = group.len();
        let mut far = group.len();
        for i in (0..group.len()).rev() {
            let older = &group[i];
            while later > i + 1 && group[later - 1].at > older.at {
                later -= 1;
                if let Some(device) = &group[later].device {
                    let (all, confirmed) = by_device.entry(device.clone()).or_default();
                    all.add_older(&group, later);
                    if group[later].confirmed {
                        confirmed.add_older(&group, later);
                    }
                }
            }
            let threshold = older.at + MOVED_PLAN_DEVICE_GAP;
            while far > i + 1 && group[far - 1].at >= threshold {
                far -= 1;
                old_all.add_older(&group, far);
                if group[far].confirmed {
                    old_confirmed.add_older(&group, far);
                }
            }
            if older.date.is_some() {
                let same_device = older.device.as_ref().and_then(|device| by_device.get(device));
                let device_mover = same_device.and_then(|(all, confirmed)| {
                    if older.confirmed {
                        confirmed.newest_mover(&group, older)
                    } else {
                        all.newest_mover(&group, older)
                    }
                });
                let distant_mover = if older.confirmed {
                    old_confirmed.newest_mover(&group, older)
                } else {
                    old_all.newest_mover(&group, older)
                };
                if let Some(mover) = later_plan(&group, device_mover, distant_mover) {
                    if let Some(date) = mover.date {
                        moved_to[older.index] = Some(date);
                    }
                }
            }
        }
    }

    let mut pending = Vec::new();
    let mut moved = Vec::new();
    for (index, plan) in plans.into_iter().enumerate() {
        if let Some(date) = moved_to[index] {
            moved.push(MovedPlan {
                assertion: plan.assertion,
                fact: plan.fact,
                item: plan.item,
                confirmed: plan.confirmed,
                moved_to: date,
            });
        } else {
            pending.push(plan);
        }
    }
    moved.sort_by(|a, b| {
        (plan_date_moved(a), &a.assertion.id).cmp(&(plan_date_moved(b), &b.assertion.id))
    });
    (pending, moved)
}

fn plan_date_moved(plan: &MovedPlan<'_>) -> Option<NaiveDate> {
    match &plan.assertion.body {
        AssertionBody::Event { when, .. } => event_start(when.as_ref(), plan.fact),
        _ => plan.fact.when.as_ref().map(crate::state::start_of),
    }
}

fn range_connector(prefix: &str, between: &str) -> bool {
    let between = between.trim().to_lowercase();
    match between.as_str() {
        "-" | "–" | "—" | "to" | "through" | "until" | "đến" | "tới" => true,
        "and" => prefix.split_whitespace().last().is_some_and(|word| word.eq_ignore_ascii_case("between")),
        "và" => prefix.split_whitespace().last().is_some_and(|word| word.eq_ignore_ascii_case("giữa")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_does_not_restart() {
        assert!(!observed(true, false));
        assert!(!observed(false, true));
        assert!(observed(false, false));
    }
}
