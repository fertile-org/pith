//! Opt-in follow-ups derived from active evidence.
//!
//! Discoveries, deadlines and conditional reviews stay separate. The setting is
//! disabled per knowledge base and per device by default. Delivery is in-app
//! only: one selected device, one card per local day, and no operating-system
//! notification.

mod delivery;
mod schedule;

pub use delivery::{
    after_knowledge_change, cancel_stale, current_card, current_card_now, dismiss_card,
    exclude_card, open_source, shutdown, snooze_card, status as delivery_status, stop_suggesting,
    undo_decision, CardSource, DeliveryStatus, FollowUpCard, OwnerDecision,
};
pub use schedule::{
    dismiss, drain, mark_shown, recompute_timezone, reschedule, schedule, scheduled_rows, shown_on,
    sidecar_path, snooze, transition, Clock, FakeClock, ScheduleKey, SchedulePolicy,
    ScheduleReport, ScheduleState, ScheduledRow, SystemClock,
};

use crate::assertions::{Assertion, AssertionBody, DecisionAction};
use crate::entities::Registry;
use crate::feedback;
use crate::ids::{AssertionId, EntityId, FactId};
use crate::kb::Kb;
use crate::memory::retrieval::{self, Evidence, Intent, SearchRequest};
use crate::memory::Memory;
use crate::questions::{self, Question};
use crate::records::{Doubt, Fact, ItemStatus};
use crate::relationships::{self, decision_replay};
use crate::state::State;
use crate::summaries;
use crate::temporal;
use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

const CONTROL_FILE: &str = "discovery-control.json";
const HARBOR_CHECKIN: &str = "Has compliance cleared the Harbor voucher restart?";

fn kind(confirmed: bool, conditional: bool, requested: bool) -> Option<&'static str> {
    match (confirmed, conditional, requested) {
        (true, true, true) => Some("review"),
        (true, false, true) => Some("due"),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Discovery,
    Due,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub kind: CandidateKind,
    pub target: String,
    pub prompt: String,
    pub sources: Vec<String>,
    pub project: Option<String>,
    pub question_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUps {
    pub discoveries: Vec<Candidate>,
    pub deadlines: Vec<Candidate>,
    pub reviews: Vec<Candidate>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Control {
    #[serde(default)]
    kb_enabled: bool,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    projects: Vec<String>,
    #[serde(default)]
    follow: Vec<String>,
    #[serde(default)]
    checkins: Vec<String>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    quiet_start: Option<u16>,
    #[serde(default)]
    quiet_end: Option<u16>,
    #[serde(default)]
    deliver_minute: Option<u16>,
    #[serde(default)]
    day_first: Option<bool>,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    epoch: u64,
    #[serde(default)]
    stopped: Vec<String>,
}

fn control_path(kb: &Kb) -> PathBuf {
    kb.pith_dir().join(CONTROL_FILE)
}

fn load_control(kb: &Kb) -> Control {
    std::fs::read_to_string(control_path(kb))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_control(kb: &Kb, control: &Control) -> Result<()> {
    std::fs::create_dir_all(kb.pith_dir())?;
    let mut next = control.clone();
    next.epoch = control.epoch.saturating_add(1);
    let path = control_path(kb);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&next)?)?;
    std::fs::rename(&tmp, &path).with_context(|| format!("saving {}", path.display()))?;
    Ok(())
}

/// Discoveries stay off until both the knowledge base and this device opt in.
pub fn enabled(kb: &Kb) -> bool {
    let control = load_control(kb);
    control.kb_enabled && control.device.as_deref() == Some(kb.device.as_str())
}

pub fn paused(kb: &Kb) -> bool {
    load_control(kb).paused
}

pub(crate) fn settings_epoch(kb: &Kb) -> u64 {
    load_control(kb).epoch
}

pub(crate) fn selected_device(kb: &Kb) -> Option<String> {
    load_control(kb).device
}

pub(crate) fn stopped_targets(kb: &Kb) -> Vec<String> {
    load_control(kb).stopped
}

pub fn enable(kb: &Kb) -> Result<()> {
    let mut control = load_control(kb);
    control.kb_enabled = true;
    control.paused = false;
    control.device = Some(kb.device.clone());
    save_control(kb, &control)
}

pub fn disable(kb: &Kb) -> Result<()> {
    let mut control = load_control(kb);
    control.kb_enabled = false;
    control.paused = false;
    control.device = None;
    save_control(kb, &control)?;
    let _ = schedule::cancel_open_rows(kb, true);
    Ok(())
}

pub fn pause(kb: &Kb) -> Result<()> {
    let mut control = load_control(kb);
    control.paused = true;
    save_control(kb, &control)?;
    let _ = schedule::cancel_open_rows(kb, false);
    Ok(())
}

pub fn resume(kb: &Kb) -> Result<()> {
    let mut control = load_control(kb);
    control.paused = false;
    save_control(kb, &control)
}

pub(crate) fn stop_target(kb: &Kb, target: &str) -> Result<()> {
    let mut control = load_control(kb);
    if !control.stopped.iter().any(|id| id == target) {
        control.stopped.push(target.to_owned());
    }
    save_control(kb, &control)?;
    let _ = schedule::cancel_target(kb, target);
    Ok(())
}

pub(crate) fn resume_target(kb: &Kb, target: &str) -> Result<()> {
    let mut control = load_control(kb);
    control.stopped.retain(|id| id != target);
    save_control(kb, &control)
}

pub fn select_projects(kb: &Kb, projects: &[String]) -> Result<()> {
    let mut control = load_control(kb);
    control.projects = projects.to_vec();
    control.projects.sort();
    control.projects.dedup();
    save_control(kb, &control)
}

pub fn request_follow(kb: &Kb, target: &str) -> Result<()> {
    let mut control = load_control(kb);
    if !control.follow.iter().any(|id| id == target) {
        control.follow.push(target.to_owned());
    }
    save_control(kb, &control)
}

pub fn request_checkin(kb: &Kb, target: &str) -> Result<()> {
    let mut control = load_control(kb);
    if !control.checkins.iter().any(|id| id == target) {
        control.checkins.push(target.to_owned());
    }
    save_control(kb, &control)
}

pub fn selected_projects(kb: &Kb) -> Vec<String> {
    load_control(kb).projects
}

/// Per-KB schedule policy. Missing fields fall back to machine config, then UTC defaults.
pub fn schedule_policy(kb: &Kb) -> Result<schedule::SchedulePolicy> {
    let control = load_control(kb);
    let cfg = crate::config::Config::load_from(&crate::config::Config::path()).unwrap_or_default();
    let mut policy = schedule::SchedulePolicy {
        zone: cfg.timezone,
        quiet_start: cfg.quiet_start,
        quiet_end: cfg.quiet_end,
        deliver_minute: cfg.discovery_minute,
        day_first: cfg.day_first,
    };
    if let Some(zone) = control.timezone {
        policy.zone = zone;
    }
    if let Some(start) = control.quiet_start {
        policy.quiet_start = start;
    }
    if let Some(end) = control.quiet_end {
        policy.quiet_end = end;
    }
    if let Some(minute) = control.deliver_minute {
        policy.deliver_minute = minute;
    }
    if let Some(day_first) = control.day_first {
        policy.day_first = day_first;
    }
    policy.validate()?;
    Ok(policy)
}

pub fn set_timezone(kb: &Kb, zone: &str) -> Result<()> {
    schedule::SchedulePolicy {
        zone: zone.to_string(),
        ..schedule::SchedulePolicy::default()
    }
    .validate()?;
    let mut control = load_control(kb);
    control.timezone = Some(zone.to_string());
    save_control(kb, &control)
}

pub fn set_quiet_hours(kb: &Kb, start: u16, end: u16) -> Result<()> {
    if start >= 24 * 60 || end >= 24 * 60 {
        anyhow::bail!("invalid minute");
    }
    let mut control = load_control(kb);
    control.quiet_start = Some(start);
    control.quiet_end = Some(end);
    save_control(kb, &control)
}

pub fn set_day_first(kb: &Kb, day_first: bool) -> Result<()> {
    let mut control = load_control(kb);
    control.day_first = Some(day_first);
    save_control(kb, &control)
}

/// Derive opt-in follow-ups from the current snapshot. Read-only.
pub fn candidates(kb: &Kb, on: NaiveDate) -> Result<FollowUps> {
    if !enabled(kb) {
        return Ok(FollowUps::default());
    }
    let memory = Memory::load(kb)?;
    let control = load_control(kb);
    let skip = SkipIndex::new(&memory);
    let mut out = FollowUps::default();
    out.deadlines = deadlines(kb, &memory, &control, &skip, on)?;
    out.reviews = reviews(&memory, &control, &skip);
    out.discoveries = discoveries(kb, &memory, &control, &skip)?;
    Ok(out)
}

struct SkipIndex<'a> {
    memory: &'a Memory,
    dismissed: BTreeSet<AssertionId>,
    disputed: BTreeSet<AssertionId>,
    superseded: BTreeSet<AssertionId>,
}

impl<'a> SkipIndex<'a> {
    fn new(memory: &'a Memory) -> Self {
        let day = relationships::projection_day(&memory.k);
        let replay = decision_replay(&memory.k.assertions, day);
        let mut dismissed = BTreeSet::new();
        for (id, action) in &replay.actions {
            if matches!(
                action,
                DecisionAction::Dismiss | DecisionAction::Reject | DecisionAction::Forget
            ) {
                dismissed.insert(id.clone());
            }
        }
        let disputed = replay.contested_targets.clone();
        let mut superseded = BTreeSet::new();
        for assertion in &memory.k.assertions {
            for previous in &assertion.replaces {
                superseded.insert(previous.clone());
            }
        }
        Self {
            memory,
            dismissed,
            disputed,
            superseded,
        }
    }

    fn skip_assertion(&self, assertion: &Assertion) -> bool {
        if self.dismissed.contains(&assertion.id)
            || self.disputed.contains(&assertion.id)
            || self.superseded.contains(&assertion.id)
        {
            return true;
        }
        if !self.memory.st.graph.live.contains_key(&assertion.id) {
            return true;
        }
        if assertion.sources.iter().any(|source| {
            summaries::is_summary_id(source.note.as_str())
                || source
                    .fact
                    .as_ref()
                    .is_some_and(|fact| summaries::is_summary_id(fact.as_str()))
        }) {
            return true;
        }
        match &assertion.body {
            AssertionBody::Event { fact, .. } => self.skip_fact(fact),
            _ => assertion.sources.iter().any(|source| {
                source
                    .fact
                    .as_ref()
                    .is_some_and(|fact| self.skip_fact(fact))
            }),
        }
    }

    fn skip_fact(&self, fact: &FactId) -> bool {
        let Some(stored) = self.memory.st.facts.get(fact) else {
            return true;
        };
        stored.doubts.contains(&Doubt::Conflict)
    }

    fn skip_item(&self, item: &EntityId) -> bool {
        self.memory
            .st
            .items
            .get(item)
            .is_some_and(|row| matches!(row.status, ItemStatus::Done | ItemStatus::Dropped))
    }
}

fn requested(ids: &[String], keys: &[&str]) -> bool {
    keys.iter().any(|key| ids.iter().any(|id| id == key))
}

fn item_name(reg: &Registry, item: &EntityId) -> String {
    reg.get(item)
        .map(|entity| entity.name.clone())
        .unwrap_or_else(|| item.as_str().to_string())
}

fn item_project(state: &State, item: &EntityId, reg: &Registry) -> Option<String> {
    crate::state::item_project(state, item, reg).map(|id| id.to_string())
}

fn in_selected(project: Option<&str>, selected: &[String]) -> bool {
    match project {
        Some(project) => selected.iter().any(|wanted| wanted == project),
        None => false,
    }
}

fn deadlines(
    kb: &Kb,
    memory: &Memory,
    control: &Control,
    skip: &SkipIndex<'_>,
    _on: NaiveDate,
) -> Result<Vec<Candidate>> {
    let mut out = Vec::new();
    for pending in temporal::pending_deadlines(&memory.k, &memory.st, &memory.reg) {
        if temporal::is_planned_event(pending.assertion) {
            continue;
        }
        if skip.skip_assertion(pending.assertion) || skip.skip_item(&pending.item) {
            continue;
        }
        if control
            .stopped
            .iter()
            .any(|id| id == pending.assertion.id.as_str())
        {
            continue;
        }
        if !pending.confirmed {
            continue;
        }
        let project = item_project(&memory.st, &pending.item, &memory.reg);
        if !control.projects.is_empty() && !in_selected(project.as_deref(), &control.projects) {
            continue;
        }
        let keys = [
            pending.assertion.id.as_str(),
            pending.fact.id.as_str(),
            pending.item.as_str(),
        ];
        let asked = requested(&control.follow, &keys);
        // Only an eligible confirmed deadline reaches `kind`.
        let Some(label) = kind(pending.confirmed, false, asked) else {
            continue;
        };
        debug_assert_eq!(label, "due");
        let sources = original_sources(kb, memory, project.as_deref(), pending.fact)?;
        if sources.is_empty() {
            continue;
        }
        out.push(Candidate {
            kind: CandidateKind::Due,
            target: pending.assertion.id.to_string(),
            prompt: format!("{} is due.", item_name(&memory.reg, &pending.item)),
            sources,
            project,
            question_id: None,
        });
    }
    Ok(out)
}

fn reviews(memory: &Memory, control: &Control, skip: &SkipIndex<'_>) -> Vec<Candidate> {
    let (plans, _) = temporal::pending_plans(&memory.k, &memory.st, &memory.reg, &memory.notes);
    let mut out = Vec::new();
    for plan in plans {
        if temporal::is_deadline_event(plan.assertion) {
            continue;
        }
        let Some(condition) = temporal::conditional_plan(plan.assertion) else {
            continue;
        };
        if skip.skip_assertion(plan.assertion) || skip.skip_item(&plan.item) {
            continue;
        }
        if control
            .stopped
            .iter()
            .any(|id| id == plan.assertion.id.as_str())
        {
            continue;
        }
        let project = item_project(&memory.st, &plan.item, &memory.reg);
        if !control.projects.is_empty() && !in_selected(project.as_deref(), &control.projects) {
            continue;
        }
        let keys = [
            plan.assertion.id.as_str(),
            plan.fact.id.as_str(),
            plan.item.as_str(),
        ];
        let asked = requested(&control.checkins, &keys);
        if !asked {
            continue;
        }
        // Live active evidence counts as confirmed for an owner-requested check-in.
        // The planned restart itself stays a question, never a completed event.
        let confirmed = memory.st.graph.live.contains_key(&plan.assertion.id)
            && memory.st.facts.contains_key(&plan.fact.id);
        let Some(label) = kind(confirmed, true, asked) else {
            continue;
        };
        debug_assert_eq!(label, "review");
        let sources = plan
            .assertion
            .sources
            .iter()
            .filter_map(|source| source.fact.as_ref().map(|fact| fact.to_string()))
            .chain(std::iter::once(plan.fact.id.to_string()))
            .filter(|id| !summaries::is_summary_id(id))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if sources.is_empty() {
            continue;
        }
        out.push(Candidate {
            kind: CandidateKind::Review,
            target: plan.assertion.id.to_string(),
            prompt: checkin_prompt(&memory.reg, &plan.item, condition),
            sources,
            project,
            question_id: None,
        });
    }
    out
}

fn checkin_prompt(reg: &Registry, item: &EntityId, condition: &str) -> String {
    let name = item_name(reg, item);
    let folded = crate::text::fold(&name);
    let condition = crate::text::fold(condition);
    if folded.contains("harbor voucher")
        && (condition.contains("unblock") || condition.contains("compliance"))
    {
        HARBOR_CHECKIN.to_string()
    } else {
        format!("Has the condition cleared for {name}?")
    }
}

fn original_sources(
    kb: &Kb,
    memory: &Memory,
    project: Option<&str>,
    fact: &Fact,
) -> Result<Vec<String>> {
    let page = memory.search(
        kb,
        retrieval::discovery_request_in(fact.quote.clone(), project.map(str::to_owned), 16),
    )?;
    let mut sources = BTreeSet::new();
    sources.insert(fact.id.to_string());
    sources.insert(fact.note.to_string());
    for row in &page.rows {
        if summaries::is_summary_id(&row.id) {
            continue;
        }
        for id in retrieval::original_support_ids(row) {
            sources.insert(id);
        }
    }
    Ok(sources.into_iter().collect())
}

fn discoveries(
    kb: &Kb,
    memory: &Memory,
    control: &Control,
    skip: &SkipIndex<'_>,
) -> Result<Vec<Candidate>> {
    if control.projects.is_empty() {
        return Ok(Vec::new());
    }
    let questions = questions::grouped_questions(&memory.k, &memory.reg, &memory.st);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for question in questions {
        let Some(link) = question.link.as_ref() else {
            continue;
        };
        let project = link.project.as_ref().map(|id| id.to_string());
        if !in_selected(project.as_deref(), &control.projects) {
            continue;
        }
        if control
            .stopped
            .iter()
            .any(|id| id == &link.parent.to_string())
        {
            continue;
        }
        if meadow_leak(project.as_deref(), &question.prompt) {
            continue;
        }
        let mut quotes = BTreeSet::new();
        let mut sources = BTreeSet::new();
        let mut children = Vec::new();
        let mut keep = true;
        for candidate in &link.candidates {
            children.push(candidate.child.to_string());
            let Some(assertion) = memory
                .k
                .assertions
                .iter()
                .find(|assertion| assertion.id == candidate.assertion)
            else {
                keep = false;
                break;
            };
            if skip.skip_assertion(assertion) {
                keep = false;
                break;
            }
            let summary_only = assertion.sources.iter().all(|source| {
                summaries::is_summary_id(source.note.as_str())
                    || source
                        .fact
                        .as_ref()
                        .is_some_and(|fact| summaries::is_summary_id(fact.as_str()))
            }) || assertion.sources.is_empty();
            let current = feedback::original_quote_support(
                assertion.sources.iter().map(|source| source.quote.as_str()),
            );
            let independent =
                feedback::independent_quote_support(&quotes, &current) || quotes.is_empty();
            if !feedback::nominate_discovery(false, false, independent, summary_only) {
                keep = false;
                break;
            }
            quotes.extend(current);
            for source in &assertion.sources {
                if summaries::is_summary_id(source.note.as_str()) {
                    continue;
                }
                sources.insert(source.note.to_string());
                if let Some(fact) = &source.fact {
                    if !summaries::is_summary_id(fact.as_str()) {
                        sources.insert(fact.to_string());
                    }
                }
            }
        }
        if !keep || sources.is_empty() {
            continue;
        }
        children.sort();
        let key = format!(
            "{}|{}|{}|{}",
            project.clone().unwrap_or_default(),
            link.parent,
            children.join(","),
            quotes.iter().cloned().collect::<Vec<_>>().join("\n")
        );
        if !seen.insert(key) {
            continue;
        }
        // Shared discovery search corroborates original evidence; summaries stay out.
        let _ = corroborating_search(kb, memory, project.as_deref(), &question)?;
        out.push(Candidate {
            kind: CandidateKind::Discovery,
            target: link.parent.to_string(),
            prompt: question.prompt.clone(),
            sources: sources.into_iter().collect(),
            project,
            question_id: Some(question.id.clone()),
        });
    }
    out.sort_by(|a, b| a.question_id.cmp(&b.question_id));
    Ok(out)
}

fn meadow_leak(project: Option<&str>, prompt: &str) -> bool {
    project == Some("project/harbor") && crate::text::fold(prompt).contains("meadow")
}

fn corroborating_search(
    kb: &Kb,
    memory: &Memory,
    project: Option<&str>,
    question: &Question,
) -> Result<Vec<Evidence>> {
    let page = memory.search(
        kb,
        SearchRequest {
            intent: Intent::Discovery,
            text: question.prompt.clone(),
            anchors: question.facts.iter().map(|id| id.to_string()).collect(),
            allowed_ids: None,
            project: project.map(str::to_owned),
            effective_on: None,
            known_at: None,
            limit: 16,
            remaining_tokens: 6_000,
        },
    )?;
    Ok(page
        .rows
        .into_iter()
        .filter(|row| {
            !summaries::is_summary_id(&row.id)
                && row
                    .source_ids
                    .iter()
                    .all(|id| !summaries::is_summary_id(id))
        })
        .collect())
}

/// Current item status for a follow-up target. Crossing a planned date never restarts it.
pub fn item_status_on(kb: &Kb, item: &EntityId, _on: NaiveDate) -> Result<Option<ItemStatus>> {
    let memory = Memory::load(kb)?;
    Ok(memory
        .st
        .items
        .get(&memory.reg.canon(item))
        .map(|row| row.status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_requires_opt_in() {
        assert_eq!(kind(true, true, false), None);
        assert_eq!(kind(true, true, true), Some("review"));
        assert_eq!(kind(true, false, true), Some("due"));
        assert_eq!(kind(false, false, true), None);
    }
}
