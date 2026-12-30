//! Ask: plan the lookup, retrieve a small bundle, answer with citations, then
//! verify every citation and every number or date against what was cited.

use crate::assertions::{Assertion, AssertionBody, EventBasis, EventRole};
use crate::config::Config;
use crate::entities::{EntityKind, Registry, Resolution};
use crate::ids::{EntityId, FactId};
use crate::index::{FactFilter, Index};
use crate::inbox::Note;
use crate::investigation::{
    budget_open, loop_complete, run_json, snapshot_revision, Budget, Clock, LoopError, LoopRequest,
    LoopResult, Purpose, RequestShape, Session, SystemClock,
};
use crate::kb::Kb;
use crate::llm::{JsonRequest, Model};
use crate::memory::Memory;
use crate::records::{Fact, FactBody, When};
use crate::state::{self, State};
use crate::store::Knowledge;
use crate::text::fold;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Current,
    History,
    Search,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryPlan {
    pub entities: Vec<String>,
    pub types: Vec<String>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_at: Option<DateTime<FixedOffset>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_on: Option<NaiveDate>,
    pub mode: Mode,
    pub terms: Vec<String>,
}

const FACT_TYPES: [&str; 7] = ["item", "decision", "shipped", "metric", "meeting", "idea", "note"];

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| s.as_str()).map(str::to_string).collect())
        .unwrap_or_default()
}

fn date_of(v: &Value, key: &str) -> Option<NaiveDate> {
    v.get(key)?.as_str()?.parse().ok()
}

impl QueryPlan {
    /// Read a plan from untrusted model output: unknown types are dropped,
    /// bad dates ignored, and a missing or unknown mode means `current`.
    pub fn from_value(v: &Value) -> Result<QueryPlan> {
        if !v.is_object() {
            bail!("malformed query plan: not a JSON object");
        }
        Self::from_value_in(v, FixedOffset::east_opt(0).expect("UTC offset"))
    }

    fn from_value_in(v: &Value, offset: FixedOffset) -> Result<QueryPlan> {
        let mode = match v.get("mode").and_then(Value::as_str) {
            Some("history") => Mode::History,
            Some("search") => Mode::Search,
            _ => Mode::Current,
        };
        Ok(QueryPlan {
            entities: strings(v, "entities"),
            types: strings(v, "types").into_iter().filter(|t| FACT_TYPES.contains(&t.as_str())).collect(),
            from: date_of(v, "from"),
            to: date_of(v, "to"),
            known_at: v.get("known_at").and_then(Value::as_str).and_then(|text| {
                DateTime::parse_from_rfc3339(text).ok().or_else(|| {
                    let day = text.parse::<NaiveDate>().ok()?;
                    offset.from_local_datetime(&day.and_hms_nano_opt(23, 59, 59, 999_999_999)?).single()
                })
            }),
            effective_on: date_of(v, "effective_on"),
            mode,
            terms: strings(v, "terms"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BundleItem {
    /// `f_…` fact, `n_…` note or unfiled note, `row:…` state row.
    pub id: String,
    /// "fact" | "row" | "note" | "unfiled"
    pub kind: String,
    pub text: String,
    pub quote: Option<String>,
    pub date: Option<NaiveDate>,
    pub confirmed: bool,
    pub facts: Vec<FactId>,
    // Desktop presentation only. Keep retrieval budgets and model requests unchanged.
    #[serde(skip)]
    pub fields: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Bundle {
    pub items: Vec<BundleItem>,
    pub truncated: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    Unconfirmed,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub text: String,
    #[serde(default)]
    pub cites: Vec<String>,
    /// Only code sets this; whatever the model sends is ignored.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub flag: Option<Flag>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub summary: String,
    /// Only code sets this; whatever the model sends is ignored.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub summary_flag: Option<Flag>,
    pub claims: Vec<Claim>,
    #[serde(default)]
    pub suggested_view: String,
    #[serde(default)]
    pub data: Value,
}

// ---- plan ----

fn plan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "entities": {"type": "array", "items": {"type": "string"}},
            "types": {"type": "array", "items": {"type": "string", "enum": FACT_TYPES}},
            "from": {"type": "string"},
            "to": {"type": "string"},
            "mode": {"type": "string", "enum": ["current", "history", "search"]},
            "terms": {"type": "array", "items": {"type": "string"}}
        },
        "required": ["entities", "types", "mode", "terms"]
    })
}

pub fn plan_request(question: &str, reg: &Registry, today: NaiveDate) -> JsonRequest {
    let names = crate::memory::planner_names(reg, question);
    JsonRequest {
        system: include_str!("../prompts/plan.md").to_string(),
        user: json!({"question": question, "entities": names, "today": today.to_string()}).to_string(),
        schema: plan_schema(),
    }
}

pub fn plan(model: &dyn Model, question: &str, reg: &Registry, today: NaiveDate) -> Result<QueryPlan> {
    let v = model.complete_json(&plan_request(question, reg, today))?;
    QueryPlan::from_value(&v)
}

fn plan_temporal(
    model: &dyn Model, question: &str, reg: &Registry, now: DateTime<FixedOffset>,
) -> Result<QueryPlan> {
    let mut req = plan_request(question, reg, now.date_naive());
    req.system.push_str(
        "\nFor historical questions, known_at is the latest recorded time the owner wants to consider (RFC3339 or a local YYYY-MM-DD day). effective_on is the YYYY-MM-DD day to evaluate the effective history. Omit each unless asked. Use history for event sequences and current for the state as of a day.",
    );
    req.schema["properties"]["known_at"] = json!({"type": "string"});
    req.schema["properties"]["effective_on"] = json!({"type": "string", "format": "date"});
    let v = model.complete_json(&req)?;
    if !v.is_object() {
        bail!("malformed query plan: not a JSON object");
    }
    QueryPlan::from_value_in(&v, *now.offset())
}

// ---- retrieve ----

const KINDS: [EntityKind; 3] = [EntityKind::Person, EntityKind::Project, EntityKind::Item];
const NOTE_CAP: usize = 2000;
const SEARCH_LIMIT: usize = 20;

/// Planned names to registry ids. Known: that id. Ambiguous: best and every
/// candidate. New in every kind: only a search term.
fn resolve_names(reg: &Registry, names: &[String]) -> (BTreeSet<EntityId>, Vec<String>) {
    let mut ids = BTreeSet::new();
    let mut unknown = Vec::new();
    for name in names {
        let before = ids.len();
        let mut found = false;
        for kind in KINDS {
            match reg.resolve(kind, name) {
                Resolution::Known(id) => {
                    found = true;
                    ids.insert(id);
                }
                Resolution::Ambiguous { best, candidates } => {
                    found = true;
                    ids.insert(best);
                    ids.extend(candidates);
                }
                Resolution::New(_) => {}
            }
        }
        if !found && ids.len() == before {
            unknown.push(name.clone());
        }
    }
    (ids, unknown)
}

pub(crate) fn tag<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn name_of(reg: &Registry, id: &EntityId) -> String {
    reg.get(id).map(|e| e.name.clone()).unwrap_or_else(|| id.to_string())
}

fn canon(reg: &Registry, id: &EntityId) -> EntityId {
    reg.get(id).map(|e| e.id.clone()).unwrap_or_else(|| id.clone())
}

fn cap(s: &str) -> String {
    if s.chars().count() <= NOTE_CAP {
        return s.to_string();
    }
    let mut t: String = s.chars().take(NOTE_CAP).collect();
    t.push('…');
    t
}

fn when_start(w: &When) -> NaiveDate {
    match w {
        When::Day(d) => *d,
        When::Range { from, .. } => *from,
    }
}

fn when_text(w: &When) -> String {
    match w {
        When::Day(d) => d.to_string(),
        When::Range { from, to } => format!("{from} to {to}"),
    }
}

pub(crate) fn body_text(body: &FactBody, reg: &Registry) -> String {
    let n = |id: &EntityId| name_of(reg, id);
    match body {
        FactBody::Item { op, item, to, to_status, due, project, text } => {
            let mut s = format!("item {} {}", tag(op), n(item));
            if let Some(t) = to {
                s += &format!(" to {}", n(t));
            }
            if let Some(st) = to_status {
                s += &format!(" status {}", tag(st));
            }
            if let Some(d) = due {
                s += &format!(" due {}", when_text(d));
            }
            if let Some(p) = project {
                s += &format!(" project {}", n(p));
            }
            if let Some(t) = text {
                s += &format!(": {t}");
            }
            s
        }
        FactBody::Decision { op, text, project, .. } => {
            let p = project.as_ref().map(|p| format!(" ({})", n(p))).unwrap_or_default();
            format!("decision {}{p}: {text}", tag(op))
        }
        FactBody::Shipped { what, impact, project, to_status } => {
            let mut s = format!("shipped {what}");
            if let Some(p) = project { s += &format!(" project {}", n(p)); }
            if let Some(st) = to_status { s += &format!(" status {}", tag(st)); }
            if let Some(i) = impact { s += &format!(": {i}"); }
            s
        }
        FactBody::Metric { name, value, unit } => format!("metric {name}: {}", value_text(*value, unit.as_deref())),
        FactBody::Meeting { meeting_kind, attendees } => {
            let who: Vec<String> = attendees.iter().map(n).collect();
            format!("meeting {} with {}", meeting_kind.as_deref().unwrap_or(""), who.join(", "))
        }
        FactBody::Idea { op, text, to_status } => {
            let status = to_status.map(|s| format!(" status {}", tag(&s))).unwrap_or_default();
            format!("idea {}: {text}{status}", tag(op))
        }
        FactBody::Note { tags } => format!("note {}", tags.join(" ")),
    }
}

fn value_text(v: f64, unit: Option<&str>) -> String {
    match unit {
        Some("%") => format!("{v}%"),
        Some(u) if !u.is_empty() => format!("{v} {u}"),
        _ => v.to_string(),
    }
}

pub(crate) fn fact_item(f: &Fact, reg: &Registry) -> BundleItem {
    BundleItem {
        id: f.id.to_string(),
        kind: "fact".into(),
        text: body_text(&f.body, reg),
        quote: Some(f.quote.clone()),
        date: Some(f.when.as_ref().map(when_start).unwrap_or_else(|| f.at.date_naive())),
        confirmed: f.status == crate::records::Status::Confirmed,
        facts: vec![f.id.clone()],
        fields: match &f.body {
            FactBody::Item { item, to, to_status, due, project, text, op } => Some(json!({
                "title": name_of(reg, item), "owner": to.as_ref().map(|id| name_of(reg, id)),
                "status": to_status, "project": project.as_ref().map(|id| name_of(reg, id)),
                "due": due.as_ref().map(when_text), "details": text, "action": op,
            })),
            FactBody::Shipped { what, project, impact, to_status } => Some(json!({
                "title": format!("shipped {what}"), "project": project.as_ref().map(|id| name_of(reg, id)),
                "status": to_status, "details": impact,
            })),
            FactBody::Idea { text, to_status, .. } => Some(json!({"title": text, "status": to_status})),
            FactBody::Decision { text, project, .. } => Some(json!({
                "title": text, "project": project.as_ref().map(|id| name_of(reg, id)),
            })),
            _ => None,
        },
    }
}

fn note_date(id: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(id.strip_prefix("n_")?.get(..8)?, "%Y%m%d").ok()
}

fn current_rows(state: &State, reg: &Registry, plan: &QueryPlan, ents: &BTreeSet<EntityId>) -> Vec<BundleItem> {
    let all = plan.entities.is_empty();
    let types: Vec<&str> =
        if plan.types.is_empty() { vec!["item"] } else { plan.types.iter().map(String::as_str).collect() };
    let mut out = Vec::new();
    if types.contains(&"item") {
        for (id, it) in &state.items {
            let hit = ents.contains(id)
                || it.owner.as_ref().is_some_and(|o| ents.contains(o))
                || it.project.as_ref().is_some_and(|p| ents.contains(p));
            if !(all || hit) {
                continue;
            }
            let mut text = format!(
                "{}: owner {}, {}",
                name_of(reg, id),
                it.owner.as_ref().map_or("none".to_string(), |o| name_of(reg, o)),
                tag(&it.status)
            );
            if let Some(s) = it.since {
                text += &format!(" since {s}");
            }
            if let Some(d) = &it.due {
                text += &format!(", due {}", when_text(d));
            }
            if let Some(p) = &it.project {
                text += &format!(", project {}", name_of(reg, p));
            }
            out.push(BundleItem {
                id: format!("row:{id}"),
                kind: "row".into(),
                text,
                quote: None,
                date: it.since,
                confirmed: it.confirmed,
                facts: it.facts.clone(),
                fields: Some(json!({
                    "title": name_of(reg, id), "owner": it.owner.as_ref().map(|id| name_of(reg, id)),
                    "status": it.status, "project": it.project.as_ref().map(|id| name_of(reg, id)),
                    "due": it.due.as_ref().map(when_text),
                })),
            });
        }
    }
    if types.contains(&"decision") {
        for dec in &state.decisions {
            let hit = dec.project.as_ref().is_some_and(|p| ents.contains(p));
            let Some(head) = dec.facts.first() else { continue };
            if !(all || hit) {
                continue;
            }
            let force = if dec.in_force { "in force" } else { "not in force" };
            out.push(BundleItem {
                id: format!("row:decision:{head}"),
                kind: "row".into(),
                text: format!("Decision: {} ({force}, {})", dec.text, dec.when),
                quote: None,
                date: Some(dec.when),
                confirmed: dec.confirmed,
                facts: dec.facts.clone(),
                fields: None,
            });
        }
    }
    if types.contains(&"metric") {
        let names: Vec<String> = plan.entities.iter().map(|e| fold(e)).collect();
        for (key, m) in &state.metrics {
            if !all && !names.iter().any(|n| !n.is_empty() && fold(key).contains(n.as_str())) {
                continue;
            }
            let (v, unit, when) = &m.latest;
            out.push(BundleItem {
                id: format!("row:metric:{key}"),
                kind: "row".into(),
                text: format!("{key}: {} (latest {when})", value_text(*v, unit.as_deref())),
                quote: None,
                date: Some(*when),
                confirmed: m.confirmed,
                facts: m.facts.clone(),
                fields: None,
            });
        }
    }
    out
}

fn size(b: &Bundle) -> usize {
    serde_json::to_string(b).map_or(0, |s| s.chars().count())
}

/// One entry while fitting: the item, where it came from, and its history key.
struct Entry {
    pos: usize,
    item: BundleItem,
    agg: Option<(String, String)>,
}

/// `try_retrieve` for callers that accept an empty bundle when the index fails.
pub fn retrieve(
    idx: &Index,
    state: &State,
    reg: &Registry,
    plan: &QueryPlan,
    unfiled: &[Note],
    budget_tokens: usize,
) -> Bundle {
    try_retrieve(idx, state, reg, plan, unfiled, budget_tokens).unwrap_or_default()
}

fn history_items(
    idx: &Index,
    state: &State,
    reg: &Registry,
    plan: &QueryPlan,
    ents: &BTreeSet<EntityId>,
    types: &[String],
) -> Result<Vec<(BundleItem, Option<(String, String)>)>> {
    // Planned names that matched nothing known select nothing.
    if !plan.entities.is_empty() && ents.is_empty() {
        return Ok(Vec::new());
    }
    let filter = FactFilter { entities: ents.iter().cloned().collect(), types: types.to_vec(), from: plan.from, to: plan.to };
    let mut out = Vec::new();
    for indexed in idx.facts_where(&filter)? {
        // The index may be a write behind: the facts as they stand now decide.
        let Some(f) = state.facts.get(&indexed.id) else { continue };
        let mut e: Vec<String> = f.body.entities().iter().map(|e| canon(reg, e).to_string()).collect();
        e.sort();
        let metric = match &f.body {
            FactBody::Metric { name, .. } => name.clone(),
            _ => String::new(),
        };
        let key = (format!("{}{}", e.join("|"), metric), f.body.type_name().to_string());
        out.push((fact_item(f, reg), Some(key)));
    }
    Ok(out)
}

struct Events<'a> {
    knowledge: &'a Knowledge,
    active: BTreeMap<&'a FactId, (&'a Assertion, bool)>,
    known: BTreeSet<&'a FactId>,
}

impl<'a> Events<'a> {
    fn new(k: &'a Knowledge, state: &State) -> Self {
        let known = k.assertions.iter().filter_map(|assertion| match &assertion.body {
            AssertionBody::Event { fact, .. } => Some(fact),
            _ => None,
        }).collect();
        let mut active = BTreeMap::new();
        let mut assertions: Vec<_> = k.assertions.iter().filter(|a| state.graph.live.contains_key(&a.id)).collect();
        assertions.sort_by_key(|a| (a.at, &a.id));
        for assertion in assertions {
            if let AssertionBody::Event { fact, .. } = &assertion.body {
                let confirmed = state.graph.live.get(&assertion.id).copied().unwrap_or(false);
                active.insert(fact, (assertion, confirmed));
            }
        }
        Self { knowledge: k, active, known }
    }

    fn item(&self, fact: &Fact, reg: &Registry, plan: &QueryPlan) -> Option<BundleItem> {
        let mut item = fact_item(fact, reg);
        let mut effective = fact.when.as_ref();
        if let Some((assertion, _)) = self.active.get(&fact.id) {
            let AssertionBody::Event { role, basis, when, condition, reason, .. } = &assertion.body else {
                unreachable!("event map contains event assertions");
            };
            let adjusted = match (&fact.body, role) {
                (FactBody::Item { due, .. }, EventRole::Due) => due.as_ref(),
                (_, EventRole::Observed) => fact.when.as_ref(),
                (_, EventRole::Planned | EventRole::Due) => when.as_ref(),
            };
            effective = adjusted;
            let basis = if adjusted != when.as_ref() && adjusted.is_some() {
                "corrected"
            } else {
                match basis {
                    EventBasis::Explicit => "explicit",
                    EventBasis::Relative => "relative",
                    EventBasis::CaptureInferred => "capture inferred",
                    EventBasis::Unknown => "unknown",
                }
            };
            let date = adjusted.map_or_else(|| "unknown effective time".into(), when_text);
            let label = match role {
                EventRole::Observed => "observed",
                EventRole::Planned => "planned",
                EventRole::Due => "deadline",
            };
            item.text = format!("{label} — {} ({date}, {basis})", item.text);
            if let Some(condition) = condition {
                item.text.push_str(&format!("; condition: {condition}"));
            }
            if let Some(reason) = reason {
                item.text.push_str(&format!("; reason: {reason}"));
            }
            item.date = adjusted.map(when_start);
            item.quote = assertion.sources.iter()
                .find(|source| source.fact.as_ref() == Some(&fact.id))
                .map(|source| source.quote.clone())
                .or(item.quote);
        } else if self.known.contains(&fact.id) {
            return None;
        } else if effective.is_none() {
            item.text.push_str(" (unknown effective time)");
            item.date = None;
        }
        if let Some(date) = effective {
            let start = when_start(date);
            let end = match date {
                When::Day(day) => *day,
                When::Range { to, .. } => *to,
            };
            if plan.effective_on.is_some_and(|day| start > day)
                || plan.from.is_some_and(|from| end < from)
                || plan.to.is_some_and(|to| start > to)
            {
                return None;
            }
        }
        Some(item)
    }

    fn history(
        &self, state: &State, reg: &Registry, plan: &QueryPlan, ents: &BTreeSet<EntityId>,
        types: &[String],
    ) -> Vec<(BundleItem, Option<(String, String)>)> {
        let mut items: Vec<_> = state.facts.values().filter(|fact| {
            (types.is_empty() || types.iter().any(|kind| kind == fact.body.type_name()))
                && (plan.entities.is_empty()
                    || fact.body.entities().iter().any(|id| ents.contains(&reg.canon(id))))
        }).filter_map(|fact| self.item(fact, reg, plan)).map(|item| (item, None)).collect();
        items.sort_by(|(a, _), (b, _)| (a.date, &a.id).cmp(&(b.date, &b.id)));
        items
    }
}

/// Per-thread retrieve stage times. Off unless `begin_retrieve_stages` ran.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetrieveStages {
    pub query_us: u128,
    pub scope_us: u128,
    pub bundle_us: u128,
}

thread_local! {
    static RETRIEVE_STAGES: std::cell::RefCell<Option<RetrieveStages>> =
        const { std::cell::RefCell::new(None) };
}

#[doc(hidden)]
pub fn begin_retrieve_stages() {
    RETRIEVE_STAGES.with(|slot| *slot.borrow_mut() = Some(RetrieveStages::default()));
}

#[doc(hidden)]
pub fn take_retrieve_stages() -> Option<RetrieveStages> {
    RETRIEVE_STAGES.with(|slot| slot.borrow_mut().take())
}

fn retrieve_timing() -> bool {
    RETRIEVE_STAGES.with(|slot| slot.borrow().is_some())
}

fn add_retrieve_stage(query: bool, scope: bool, bundle: bool, started: std::time::Instant) {
    let us = started.elapsed().as_micros();
    RETRIEVE_STAGES.with(|slot| {
        if let Some(stages) = slot.borrow_mut().as_mut() {
            if query {
                stages.query_us += us;
            }
            if scope {
                stages.scope_us += us;
            }
            if bundle {
                stages.bundle_us += us;
            }
        }
    });
}

/// Retrieve the bundle; any index failure is an error, never an empty bundle.
pub fn try_retrieve(
    idx: &Index,
    state: &State,
    reg: &Registry,
    plan: &QueryPlan,
    unfiled: &[Note],
    budget_tokens: usize,
) -> Result<Bundle> {
    anyhow::ensure!(plan.known_at.is_none(), "use Memory::retrieve_history for a recorded-time cutoff");
    try_retrieve_inner(idx, state, reg, plan, unfiled, budget_tokens, None, &[])
}

pub(crate) fn try_retrieve_temporal(
    idx: &Index, state: &State, reg: &Registry, plan: &QueryPlan, unfiled: &[Note], budget: usize,
    knowledge: &Knowledge, notes: &[Note],
) -> Result<Bundle> {
    try_retrieve_inner(idx, state, reg, plan, unfiled, budget, Some(Events::new(knowledge, state)), notes)
}

fn try_retrieve_inner(
    idx: &Index, state: &State, reg: &Registry, plan: &QueryPlan, unfiled: &[Note],
    budget_tokens: usize, events: Option<Events<'_>>, notes: &[Note],
) -> Result<Bundle> {
    let (ents, unknown) = resolve_names(reg, &plan.entities);
    let history = |types: &[String]| {
        match &events {
            Some(events) => Ok(events.history(state, reg, plan, &ents, types)),
            None => history_items(idx, state, reg, plan, &ents, types),
        }
    };
    let mut raw: Vec<(BundleItem, Option<(String, String)>)> = Vec::new();
    match plan.mode {
        Mode::Current => {
            let rows = current_rows(state, reg, plan, &ents);
            if let Some(events) = &events {
                let supporting: BTreeSet<_> = rows.iter().flat_map(|row| &row.facts).collect();
                raw.extend(supporting.iter().copied().filter_map(|id| state.facts.get(id))
                    .filter_map(|fact| events.item(fact, reg, plan)).map(|item| (item, None)));
                // Live pending plans for the selected item rows. They are extra
                // bundle items, not supporting facts of the status row.
                let selected: BTreeSet<_> = rows.iter().filter_map(|row| {
                    row.id.strip_prefix("row:").map(EntityId::new)
                        .filter(|id| state.items.contains_key(id))
                }).collect();
                let types_allow_items = plan.types.is_empty()
                    || plan.types.iter().any(|kind| kind == "item");
                if types_allow_items {
                    for pending in crate::temporal::pending_plans(events.knowledge, state, reg, notes).0 {
                        if !selected.contains(&pending.item) || supporting.contains(&pending.fact.id) {
                            continue;
                        }
                        if let Some(item) = events.item(pending.fact, reg, plan) {
                            raw.push((item, None));
                        }
                    }
                }
            }
            raw.extend(rows.into_iter().map(|i| (i, None)));
            // Kinds with no state row come from the facts.
            let hist: Vec<String> =
                plan.types.iter().filter(|t| ["shipped", "meeting", "idea"].contains(&t.as_str())).cloned().collect();
            if !hist.is_empty() {
                raw.extend(history(&hist)?);
            }
        }
        Mode::History => raw.extend(history(&plan.types)?),
        Mode::Search if plan.known_at.is_some() || plan.effective_on.is_some() => {
            let terms: Vec<_> = plan.terms.iter().chain(plan.entities.iter())
                .map(|term| fold(term)).filter(|term| !term.is_empty()).collect();
            if let Some(events) = &events {
                raw.extend(state.facts.values()
                    .filter_map(|fact| events.item(fact, reg, plan))
                    .filter(|item| {
                        let quoted = item.quote.as_deref().map(fold).unwrap_or_default();
                        let body = fold(&item.text);
                        terms.iter().any(|term| quoted.contains(term) || body.contains(term))
                    }).map(|item| (item, None)));
            }
        }
        Mode::Search => {
            let mut terms: Vec<String> = plan.terms.iter().chain(unknown.iter()).cloned().collect();
            if terms.is_empty() {
                terms = plan.entities.clone();
            }
            let mut seen = HashSet::new();
            for t in &terms {
                let search_started = retrieve_timing().then(std::time::Instant::now);
                let hits = idx.search(t, SEARCH_LIMIT)?;
                if let Some(started) = search_started {
                    add_retrieve_stage(true, false, false, started);
                }
                let scope_started = retrieve_timing().then(std::time::Instant::now);
                for hit in hits {
                    if !seen.insert(hit.id.clone()) {
                        continue;
                    }
                    if hit.kind == "fact" {
                        if let Some(f) = state.facts.get(&FactId::new(hit.id.clone())) {
                            if let Some(item) = events.as_ref().map_or_else(
                                || Some(fact_item(f, reg)), |events| events.item(f, reg, plan),
                            ) {
                                raw.push((item, None));
                            }
                        }
                    } else if let Some(text) = idx.note_text(&hit.id)? {
                        raw.push((
                            BundleItem {
                                date: note_date(&hit.id),
                                id: hit.id,
                                kind: "note".into(),
                                text: cap(&text),
                                quote: None,
                                confirmed: false,
                                facts: vec![],
                                fields: None,
                            },
                            None,
                        ));
                    }
                }
                if let Some(started) = scope_started {
                    add_retrieve_stage(false, true, false, started);
                }
            }
        }
    }

    // Unfiled notes that mention a planned name or term.
    let scope_started = retrieve_timing().then(std::time::Instant::now);
    let mut needles: Vec<String> = plan.entities.iter().chain(plan.terms.iter()).map(|s| fold(s)).collect();
    needles.extend(ents.iter().filter_map(|e| reg.get(e)).map(|e| fold(&e.name)));
    needles.retain(|n| !n.is_empty());
    let mut tail = Vec::new();
    for n in unfiled {
        let text = fold(&n.text);
        if needles.iter().any(|needle| text.contains(needle)) {
            tail.push(BundleItem {
                id: n.id.to_string(),
                kind: "unfiled".into(),
                text: cap(&n.text),
                quote: None,
                date: Some(n.captured_at.date_naive()),
                confirmed: false,
                facts: vec![],
                fields: None,
            });
        }
    }
    if let Some(started) = scope_started {
        add_retrieve_stage(false, true, false, started);
    }

    let bundle_started = retrieve_timing().then(std::time::Instant::now);
    let mut entries: Vec<Entry> = raw
        .into_iter()
        .chain(tail.into_iter().map(|i| (i, None)))
        .enumerate()
        .map(|(pos, (item, agg))| Entry { pos, item, agg })
        .collect();
    let build = |entries: &[Entry], truncated: Option<String>| Bundle {
        items: entries.iter().map(|e| e.item.clone()).collect(),
        truncated,
    };
    let budget_chars = budget_tokens.saturating_mul(3);
    if size(&build(&entries, None)) <= budget_chars {
        let bundle = build(&entries, None);
        if let Some(started) = bundle_started {
            add_retrieve_stage(false, false, true, started);
        }
        return Ok(bundle);
    }

    // Over budget: keep only the latest fact per (entity, type) ...
    let before = entries.len();
    let mut latest: BTreeMap<(String, String), (Option<NaiveDate>, String)> = BTreeMap::new();
    for e in entries.iter().filter(|e| e.agg.is_some()) {
        let cur = (e.item.date, e.item.id.clone());
        let slot = latest.entry(e.agg.clone().expect("filtered")).or_insert_with(|| cur.clone());
        if cur > *slot {
            *slot = cur;
        }
    }
    entries.retain(|e| match &e.agg {
        Some(k) => latest.get(k).is_some_and(|(_, id)| *id == e.item.id),
        None => true,
    });
    let folded = before - entries.len();

    // ... then drop the oldest, unfiled notes last.
    entries.sort_by(|a, b| {
        let key = |e: &Entry| (e.item.kind == "unfiled", e.item.date, e.pos);
        key(a).cmp(&key(b))
    });
    let mut dropped = 0usize;
    loop {
        let note = truncation_note(folded, dropped);
        let bundle = build(&entries, note);
        let total = size(&bundle);
        if total <= budget_chars || entries.is_empty() {
            entries.sort_by_key(|e| e.pos);
            let bundle = build(&entries, truncation_note(folded, dropped));
            if let Some(started) = bundle_started {
                add_retrieve_stage(false, false, true, started);
            }
            return Ok(bundle);
        }
        let avg = (total / entries.len()).max(1);
        let k = ((total - budget_chars) / (2 * avg)).clamp(1, entries.len());
        entries.drain(..k);
        dropped += k;
    }
}

fn truncation_note(folded: usize, dropped: usize) -> Option<String> {
    let mut parts = Vec::new();
    if folded > 0 {
        parts.push(format!("{folded} older facts were folded into the latest fact per entity and type"));
    }
    if dropped > 0 {
        parts.push(format!("{dropped} of the oldest items were left out"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("Over the size budget: {}.", parts.join(", and ")))
    }
}

// ---- answer ----

pub(crate) fn answer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": {"type": "string"},
            "claims": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "cites": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["text", "cites"]
            }},
            "suggested_view": {"type": "string"},
            "data": {"type": "object"}
        },
        "required": ["summary", "claims"]
    })
}

pub fn answer_request(question: &str, bundle: &Bundle) -> JsonRequest {
    JsonRequest {
        system: include_str!("../prompts/answer.md").to_string(),
        user: json!({"question": question, "bundle": bundle}).to_string(),
        schema: answer_schema(),
    }
}

pub fn answer(model: &dyn Model, question: &str, bundle: &Bundle) -> Result<Answer> {
    let v = model.complete_json(&answer_request(question, bundle))?;
    serde_json::from_value(v).map_err(|e| anyhow!("malformed answer from the model: {e}"))
}

// ---- verify ----

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("valid regex"))
}
fn iso_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b\d{4}-\d{2}-\d{2}\b")
}
fn dm_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b\d{1,2}/\d{1,2}(?:/\d{2,4})?\b")
}
fn num_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(\d+(?:[.,]\d+)?)(\s?%)?")
}

/// (day, month, year) of a d/m or d/m/y token; two-digit years mean 20yy.
fn parse_dm(s: &str) -> Option<(u32, u32, Option<i32>)> {
    let mut p = s.split('/');
    let d = p.next()?.parse().ok()?;
    let m = p.next()?.parse().ok()?;
    let y = p.next().and_then(|y| y.parse::<i32>().ok()).map(|y| if y < 100 { 2000 + y } else { y });
    Some((d, m, y))
}

/// Replace every match of `re` in `s` with a space, returning the matches.
fn take<'a>(re: &Regex, s: &'a str) -> (Vec<&'a str>, String) {
    (re.find_iter(s).map(|m| m.as_str()).collect(), re.replace_all(s, " ").into_owned())
}

fn numbers(s: &str) -> Vec<(String, bool)> {
    num_re().captures_iter(s).map(|c| (c[1].replace(',', "."), c.get(2).is_some())).collect()
}

/// True when every date and number in `text` appears in the text, quote or
/// date of one of `cited` (dates are not re-checked as numbers).
fn tokens_supported(text: &str, cited: &[&BundleItem]) -> bool {
    let sources: Vec<String> =
        cited.iter().map(|i| format!("{}\n{}", i.text, i.quote.as_deref().unwrap_or(""))).collect();
    let (isos, rest) = take(iso_re(), text);
    let (dms, rest) = take(dm_re(), &rest);
    for iso in isos {
        let ok = cited.iter().zip(&sources).any(|(i, s)| {
            i.date.is_some_and(|d| d.to_string() == iso) || iso_re().find_iter(s).any(|m| m.as_str() == iso)
        });
        if !ok {
            return false;
        }
    }
    for dm in dms {
        let Some((d, m, y)) = parse_dm(dm) else { return false };
        let ok = cited.iter().zip(&sources).any(|(i, s)| {
            i.date.is_some_and(|x| x.day() == d && x.month() == m && y.is_none_or(|y| x.year() == y))
                || dm_re().find_iter(s).filter_map(|t| parse_dm(t.as_str())).any(|(sd, sm, sy)| {
                    sd == d && sm == m && (y.is_none() || sy == y)
                })
        });
        if !ok {
            return false;
        }
    }
    // Source numbers exclude the digits of dates.
    let have: HashSet<(String, bool)> = sources
        .iter()
        .flat_map(|s| {
            let (_, s) = take(iso_re(), s);
            let (_, s) = take(dm_re(), &s);
            numbers(&s)
        })
        .collect();
    numbers(&rest).into_iter().all(|(n, pct)| have.contains(&(n.clone(), pct)) || (!pct && have.contains(&(n, true))))
}

fn claim_flag(c: &Claim, bundle: &Bundle) -> Option<Flag> {
    if c.cites.is_empty() {
        return Some(Flag::Unsupported);
    }
    let mut cited = Vec::new();
    for id in &c.cites {
        if crate::summaries::is_summary_id(id) {
            return Some(Flag::Unsupported);
        }
        match bundle.items.iter().find(|i| &i.id == id) {
            Some(i) if i.kind == "summary" || crate::summaries::is_summary_id(&i.id) => {
                return Some(Flag::Unsupported);
            }
            Some(i) => cited.push(i),
            None => return Some(Flag::Unsupported),
        }
    }
    if !tokens_supported(&c.text, &cited) {
        return Some(Flag::Unsupported);
    }
    if cited.iter().any(|i| !i.confirmed) {
        return Some(Flag::Unconfirmed);
    }
    None
}

/// Set each claim's flag from the bundle; whatever the model said is replaced.
pub fn verify(mut ans: Answer, bundle: &Bundle) -> Answer {
    for c in &mut ans.claims {
        c.flag = claim_flag(c, bundle);
    }
    let all: Vec<&BundleItem> = bundle
        .items
        .iter()
        .filter(|item| item.kind != "summary" && !crate::summaries::is_summary_id(&item.id))
        .collect();
    ans.summary_flag = if !tokens_supported(&ans.summary, &all) {
        Some(Flag::Unsupported)
    } else if ans.claims.iter().any(|c| c.flag.is_some()) {
        Some(Flag::Unconfirmed)
    } else {
        None
    };
    ans
}

fn fact_project_id(memory: &Memory, fact: &Fact) -> Option<String> {
    let raw = match &fact.body {
        FactBody::Item { project, item, .. } => project
            .clone()
            .or_else(|| state::item_project(&memory.st, item, &memory.reg)),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => project.clone(),
        _ => None,
    }?;
    Some(memory.reg.canon(&raw).to_string())
}

fn citation_active(id: &str, memory: &Memory) -> bool {
    if crate::summaries::is_summary_id(id) {
        return false;
    }
    if id.starts_with("f_") {
        return memory.st.facts.keys().any(|fact| fact.as_str() == id);
    }
    if let Some(row) = id.strip_prefix("row:") {
        if let Some(head) = row.strip_prefix("decision:") {
            return memory.st.facts.keys().any(|fact| fact.as_str() == head)
                || memory
                    .st
                    .decisions
                    .iter()
                    .any(|dec| dec.facts.iter().any(|fact| fact.as_str() == head));
        }
        if let Some(metric) = row.strip_prefix("metric:") {
            return memory.st.metrics.contains_key(metric);
        }
        let entity = EntityId::new(row);
        let canon = memory.reg.canon(&entity);
        return memory.st.items.contains_key(&canon) || memory.reg.get(&canon).is_some();
    }
    memory.notes.iter().any(|note| note.id.as_str() == id)
}

fn citation_in_scope(id: &str, memory: &Memory, project: Option<&str>) -> bool {
    let Some(wanted) = project else {
        return true;
    };
    if id.starts_with("f_") {
        return memory
            .st
            .facts
            .values()
            .find(|fact| fact.id.as_str() == id)
            .and_then(|fact| fact_project_id(memory, fact))
            .is_none_or(|found| found == wanted);
    }
    if let Some(row) = id.strip_prefix("row:") {
        if row.starts_with("decision:") || row.starts_with("metric:") {
            return true;
        }
        let entity = EntityId::new(row);
        return state::item_project(&memory.st, &entity, &memory.reg)
            .map(|found| memory.reg.canon(&found).to_string())
            .is_none_or(|found| found == wanted);
    }
    let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == id) else {
        return false;
    };
    let mut projects = BTreeSet::new();
    let mut filed = false;
    for fact in memory.st.facts.values().filter(|fact| fact.note == note.id) {
        filed = true;
        if let Some(found) = fact_project_id(memory, fact) {
            projects.insert(found);
        }
    }
    if !filed || projects.is_empty() {
        return true;
    }
    projects.iter().all(|found| found == wanted)
}

/// Recheck citations against the delivered bundle and the current snapshot.
pub fn verify_fresh(
    ans: Answer,
    mut bundle: Bundle,
    memory: &Memory,
    planned: &str,
    project: Option<&str>,
) -> (Answer, Bundle) {
    let mut ans = verify(ans, &bundle);
    let current = snapshot_revision(memory);
    let mut stale = planned != current;
    for claim in &mut ans.claims {
        if claim.cites.is_empty() {
            continue;
        }
        let delivered = claim.cites.iter().all(|id| {
            !crate::summaries::is_summary_id(id)
                && bundle
                    .items
                    .iter()
                    .any(|item| item.id == *id && item.kind != "summary")
        });
        let live = claim.cites.iter().all(|id| {
            !crate::summaries::is_summary_id(id)
                && citation_active(id, memory)
                && citation_in_scope(id, memory, project)
        });
        if !delivered || !live {
            claim.flag = Some(Flag::Unsupported);
            stale = true;
        }
    }
    if stale {
        if ans.summary_flag.is_none() {
            ans.summary_flag = Some(Flag::Unconfirmed);
        }
        if bundle.truncated.is_none() {
            bundle.truncated = Some("Evidence changed or a citation is no longer current.".into());
        }
    } else if ans.claims.iter().any(|claim| claim.flag.is_some()) {
        ans.summary_flag = Some(Flag::Unconfirmed);
    }
    (ans, bundle)
}

fn ask_scope(memory: &Memory, plan: &QueryPlan) -> Option<String> {
    if !matches!(plan.mode, Mode::Current | Mode::History) {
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

pub fn ask(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    question: &str,
    now: DateTime<FixedOffset>,
) -> Result<(Answer, Bundle)> {
    ask_with(kb, model, cfg, question, now, false)
}

/// JSON investigation Ask. Production [`ask`] stays on direct mode.
pub fn ask_json(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    question: &str,
    now: DateTime<FixedOffset>,
) -> Result<(Answer, Bundle)> {
    if !model.enforces_deadline() {
        return ask(kb, model, cfg, question, now);
    }
    ask_with(kb, model, cfg, question, now, true)
}

fn ask_with(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    question: &str,
    now: DateTime<FixedOffset>,
    json_loop: bool,
) -> Result<(Answer, Bundle)> {
    let mut m = crate::memory::Memory::shared(kb)?;
    let mut retried = false;
    let (bundle, planned_rev, scope) = loop {
        let planned = if m.k.scoped_identity {
            plan_temporal(model, question, &m.reg, now)
        } else {
            plan(model, question, &m.reg, now.date_naive())
        }
        .context("planning the lookup")?;
        let (current, idx) = crate::memory::consistent(kb)?;
        if std::sync::Arc::ptr_eq(&m, &current)
            || crate::index::source_id(&m.k, &m.notes)?
                == crate::index::source_id(&current.k, &current.notes)?
        {
            let bundle = if planned.known_at.is_some() {
                crate::memory::Memory::retrieve_history(
                    kb,
                    &idx,
                    &planned,
                    cfg.bundle_budget_tokens,
                )
            } else {
                current.retrieve_on(kb, &idx, &planned, cfg.bundle_budget_tokens)
            }
            .context("retrieving evidence")?;
            break (
                bundle,
                snapshot_revision(&current),
                ask_scope(&current, &planned),
            );
        }
        drop(idx);
        anyhow::ensure!(!retried, "memory changed during planning, retry");
        retried = true;
        m = current;
    };
    let raw = if json_loop {
        answer_json(kb, model, question, &bundle, scope.as_deref())?
    } else {
        answer(model, question, &bundle).context("answering")?
    };
    let current = Memory::shared(kb).context("checking answer freshness")?;
    Ok(verify_fresh(
        raw,
        bundle,
        &current,
        &planned_rev,
        scope.as_deref(),
    ))
}

fn answer_json(
    kb: &Kb,
    model: &dyn Model,
    question: &str,
    bundle: &Bundle,
    scope: Option<&str>,
) -> Result<Answer> {
    let memory = Memory::shared(kb)?;
    let clock = SystemClock;
    let cancel = AtomicBool::new(false);
    let req = answer_request(question, bundle);
    let mut budget = Budget::start(RequestShape::DeepAsk, &req.user, None, clock.now());
    if !budget_open(&budget, &clock) {
        bail!("investigation budget expired");
    }
    let projects = scope.map(|project| BTreeSet::from([project.to_string()]));
    let mut session = Session::new(kb.clone(), None, projects, snapshot_revision(&memory));
    let request = LoopRequest {
        purpose: Purpose::Ask,
        system: req.system,
        user: req.user,
        shape: RequestShape::DeepAsk,
        temporal: memory.k.scoped_identity,
        context_window: None,
    };
    match run_json(
        model,
        kb,
        &memory,
        &mut session,
        &request,
        &mut budget,
        &clock,
        &cancel,
    ) {
        Ok(result) if loop_complete(&result) => match result {
            LoopResult::Answer(answer) => Ok(answer),
            _ => bail!("investigation did not return an answer"),
        },
        Ok(LoopResult::Incomplete { reason }) => bail!("investigation incomplete: {reason}"),
        Ok(_) => bail!("investigation did not finish"),
        Err(LoopError::DirectRequired) => answer(model, question, bundle),
        Err(err) => Err(err.into()),
    }
}

/// The text the CLI prints: the summary, then each claim with its flag and
/// sources, then a note when the bundle was cut down.
pub fn render(ans: &Answer, bundle: &Bundle) -> String {
    let label = match ans.summary_flag {
        Some(Flag::Unsupported) => " [unverified summary]",
        Some(Flag::Unconfirmed) => " [unconfirmed]",
        None => "",
    };
    let mut out = format!("{}{label}\n", ans.summary);
    for c in &ans.claims {
        let flag = match c.flag {
            Some(Flag::Unconfirmed) => " [unconfirmed]",
            Some(Flag::Unsupported) => " [unsupported — no source]",
            None => "",
        };
        let src = if c.cites.is_empty() { String::new() } else { format!(" ({})", c.cites.join(", ")) };
        out += &format!("\n- {}{flag}{src}", c.text);
    }
    out.push('\n');
    if let Some(t) = &bundle.truncated {
        out += &format!("\nPartial: {t}\n");
    }
    out
}
