//! Temporal interpretation for versioned event assertions.

use crate::assertions::{Assertion, AssertionBody, AssertionOrigin, AssertionSource, EventBasis, EventRole, VERSION};
use crate::dates::{ambiguous_numeric_date, dated_spans, explicit_dates, resolve_relative};
use crate::entities::Registry;
use crate::extract::RawFact;
use crate::ids::{new_assertion_id, EntityId};
use crate::records::{Fact, FactBody, ItemOp, ItemStatus, When};
use crate::state::State;
use crate::store::Knowledge;
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use regex::Regex;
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

fn item_op(fact: &Fact) -> Option<(EntityId, ItemOp)> {
    match &fact.body {
        FactBody::Item { item, op, .. } => Some((item.clone(), *op)),
        _ => None,
    }
}

fn event_start(when: Option<&When>, fact: &Fact) -> Option<NaiveDate> {
    when.or(fact.when.as_ref()).map(crate::state::start_of)
}

fn fulfills(plan: ItemOp, observed: ItemOp) -> bool {
    plan == observed || (plan == ItemOp::Plan && observed == ItemOp::Status)
}

/// Live planned events that are still pending for current Ask and the item page.
///
/// A plan is pending only while its assertion is live in `state.graph.live` and
/// no later live Observed event on the same item has overtaken it. Planned item
/// facts are stored as `ItemOp::Plan`; an observed `Status` on that item
/// fulfills them, and any other plan is fulfilled by the same operation. The
/// plan is overtaken when that observed event's effective start is on or after
/// the plan's effective start, or, if the plan has no effective time, when the
/// observed start is after the plan fact's recorded day. Retracted, replaced,
/// excluded or undone plans are not live and never appear. An overtaken plan is
/// omitted rather than shown as still pending.
pub(crate) struct PendingPlan<'a> {
    pub assertion: &'a Assertion,
    pub fact: &'a Fact,
    pub item: EntityId,
    pub confirmed: bool,
}

pub(crate) fn pending_plans<'a>(
    k: &'a Knowledge,
    state: &'a State,
    reg: &Registry,
) -> Vec<PendingPlan<'a>> {
    let mut observed = Vec::new();
    for assertion in &k.assertions {
        if !state.graph.live.contains_key(&assertion.id) {
            continue;
        }
        let AssertionBody::Event { fact, role: EventRole::Observed, when, .. } = &assertion.body else {
            continue;
        };
        let Some(stored) = state.facts.get(fact) else { continue };
        let Some((item, op)) = item_op(stored) else { continue };
        let start = event_start(when.as_ref(), stored).unwrap_or_else(|| stored.at.date_naive());
        observed.push((reg.canon(&item), op, start));
    }

    let mut plans = Vec::new();
    for assertion in &k.assertions {
        let Some(&confirmed) = state.graph.live.get(&assertion.id) else { continue };
        let AssertionBody::Event { fact, role: EventRole::Planned, when, .. } = &assertion.body else {
            continue;
        };
        let Some(stored) = state.facts.get(fact) else { continue };
        let Some((item, op)) = item_op(stored) else { continue };
        let item = reg.canon(&item);
        let plan_start = event_start(when.as_ref(), stored);
        let recorded = stored.at.date_naive();
        let overtaken = observed.iter().any(|(observed_item, observed_op, observed_start)| {
            observed_item == &item
                && fulfills(op, *observed_op)
                && match plan_start {
                    Some(start) => *observed_start >= start,
                    None => *observed_start > recorded,
                }
        });
        if overtaken {
            continue;
        }
        plans.push(PendingPlan { assertion, fact: stored, item, confirmed });
    }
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
    plans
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
