//! Ask: plan the lookup, retrieve a small bundle, answer with citations, then
//! verify every citation and every number or date against what was cited.

use crate::config::Config;
use crate::entities::{EntityKind, Registry, Resolution};
use crate::ids::{EntityId, FactId, NoteId};
use crate::index::{FactFilter, Index};
use crate::inbox::{self, Note};
use crate::kb::Kb;
use crate::llm::{JsonRequest, Model};
use crate::records::{Fact, FactBody, Outcome, When};
use crate::state::{self, State};
use crate::store;
use crate::text::fold;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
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
    let names: Vec<&str> = reg.all().map(|e| e.name.as_str()).collect();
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

/// Retrieve the bundle; any index failure is an error, never an empty bundle.
pub fn try_retrieve(
    idx: &Index,
    state: &State,
    reg: &Registry,
    plan: &QueryPlan,
    unfiled: &[Note],
    budget_tokens: usize,
) -> Result<Bundle> {
    let (ents, unknown) = resolve_names(reg, &plan.entities);
    let mut raw: Vec<(BundleItem, Option<(String, String)>)> = Vec::new();
    match plan.mode {
        Mode::Current => {
            raw.extend(current_rows(state, reg, plan, &ents).into_iter().map(|i| (i, None)));
            // Kinds with no state row come from the facts.
            let hist: Vec<String> =
                plan.types.iter().filter(|t| ["shipped", "meeting", "idea"].contains(&t.as_str())).cloned().collect();
            if !hist.is_empty() {
                raw.extend(history_items(idx, state, reg, plan, &ents, &hist)?);
            }
        }
        Mode::History => raw.extend(history_items(idx, state, reg, plan, &ents, &plan.types)?),
        Mode::Search => {
            let mut terms: Vec<String> = plan.terms.iter().chain(unknown.iter()).cloned().collect();
            if terms.is_empty() {
                terms = plan.entities.clone();
            }
            let mut seen = HashSet::new();
            for t in &terms {
                for hit in idx.search(t, SEARCH_LIMIT)? {
                    if !seen.insert(hit.id.clone()) {
                        continue;
                    }
                    if hit.kind == "fact" {
                        if let Some(f) = state.facts.get(&FactId::new(hit.id.clone())) {
                            raw.push((fact_item(f, reg), None));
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
            }
        }
    }

    // Unfiled notes that mention a planned name or term.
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
        return Ok(build(&entries, None));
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
            return Ok(build(&entries, truncation_note(folded, dropped)));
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

fn answer_schema() -> Value {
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
        match bundle.items.iter().find(|i| &i.id == id) {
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
    let all: Vec<&BundleItem> = bundle.items.iter().collect();
    ans.summary_flag = if !tokens_supported(&ans.summary, &all) {
        Some(Flag::Unsupported)
    } else if ans.claims.iter().any(|c| c.flag.is_some()) {
        Some(Flag::Unconfirmed)
    } else {
        None
    };
    ans
}

pub fn ask(
    kb: &Kb,
    model: &dyn Model,
    cfg: &Config,
    question: &str,
    now: DateTime<FixedOffset>,
) -> Result<(Answer, Bundle)> {
    let notes = inbox::read_all(kb)?;
    let k = store::load(kb)?;
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let idx = Index::open(kb)?;
    // Every note no complete batch has filed, failed or in back-off included.
    let filed: std::collections::HashSet<&NoteId> =
        k.filed.iter().filter(|l| !matches!(l.outcome, Outcome::Failed { .. })).map(|l| &l.note).collect();
    let waiting: Vec<Note> = notes.iter().filter(|n| !filed.contains(&n.id)).cloned().collect();
    let planned = plan(model, question, &reg, now.date_naive()).context("planning the lookup")?;
    let bundle = try_retrieve(&idx, &st, &reg, &planned, &waiting, cfg.bundle_budget_tokens)
        .context("retrieving from the index")?;
    let ans = verify(answer(model, question, &bundle).context("answering")?, &bundle);
    Ok((ans, bundle))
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
