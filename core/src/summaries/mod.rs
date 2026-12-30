//! Evidence-backed summaries. Sentences cite active original sources.
//! Summaries are never sources. Persistence lives in the disposable sidecar.

mod maintenance;
mod store;

pub use maintenance::{
    attach_ask_bundle, clear_local_cache, current_hints, current_objects, disable, drain, drain_at,
    enable, enabled, generation_enabled, inspect, maintain, maintain_at, pause, paused,
    rebuild_local, regenerate, resume, scope_project, set_generation, status, summary_scope,
    AskHint, ControlStatus, InspectSentence, InspectSummary, SHARED_TOKENS, SUMMARY_TOKENS,
};
pub(crate) use store::{after_change, drop_cached_views};
pub use store::{
    current_scope_revision, publish, publish_job, read, rebuild, record_semantic, republish,
    semantic_hits, semantic_visible, summary_id, RENDERER_VERSION,
};

use crate::assertions::{Assertion, AssertionBody, AssertionOrigin, EventRole};
use crate::ids::{EntityId, FactId};
use crate::llm::{JsonRequest, Model};
use crate::memory::Memory;
use crate::records::{Doubt, Fact, FactBody, ItemStatus, Status};
use crate::state;
use crate::text::{fold, quote_in};
use anyhow::{anyhow, Result};
use chrono::NaiveDate;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// A sentence is grounded only when it cites at least one delivered original.
fn grounded(cites: &[&str], delivered_originals: &[&str]) -> bool {
    !cites.is_empty() && cites.iter().all(|id| delivered_originals.contains(id))
}

/// Summary IDs are never original sources.
pub fn is_summary_id(id: &str) -> bool {
    let id = id.trim();
    id.starts_with("summary:") || id.starts_with("summary/")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Observed,
    Planned,
    Inferred,
    Disputed,
    Conditional,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Planned => "planned",
            Self::Inferred => "inferred",
            Self::Disputed => "disputed",
            Self::Conditional => "conditional",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "observed" => Some(Self::Observed),
            "planned" => Some(Self::Planned),
            "inferred" => Some(Self::Inferred),
            "disputed" => Some(Self::Disputed),
            "conditional" => Some(Self::Conditional),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sentence {
    pub role: Role,
    #[serde(default)]
    pub text: String,
    pub cites: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub scope: String,
    pub window: [String; 2],
    pub sentences: Vec<Sentence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub id: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
}

impl Scope {
    pub fn new(id: impl Into<String>, from: NaiveDate, to: NaiveDate) -> Self {
        Self {
            id: id.into(),
            from,
            to,
        }
    }

    pub fn parse(scope: &str, window: [&str; 2]) -> Result<Self> {
        let from = window[0]
            .parse()
            .map_err(|_| anyhow!("invalid summary window start"))?;
        let to = window[1]
            .parse()
            .map_err(|_| anyhow!("invalid summary window end"))?;
        if from > to {
            anyhow::bail!("inverted summary window");
        }
        Ok(Self::new(scope, from, to))
    }
}

/// Explicit generation settings. The default path is extractive and never
/// sends content to a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Generation {
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Note,
    Fact,
    Assertion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub kind: SourceKind,
    pub notes: BTreeSet<String>,
    pub project: Option<String>,
    pub recorded: NaiveDate,
    pub effective: Option<NaiveDate>,
    pub excerpt: String,
    pub status: Option<ItemStatus>,
    pub confirmed: bool,
    pub planned: bool,
    pub inferred: bool,
    pub conflict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reject {
    EmptyCites,
    SummaryCite,
    Fabricated,
    Inactive,
    Ungrounded,
    WrongProject,
    WrongDate,
    WrongStatus,
    Negation,
    Excerpt,
    Number,
    MissingCounterevidence,
    UnsupportedGeneralization,
    MixedRoles,
}

impl std::fmt::Display for Reject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Reject {}

/// Original notes, verified facts and direct sourced assertions in scope.
pub fn eligible_sources(memory: &Memory, scope: &Scope) -> Vec<Source> {
    let mut out = Vec::new();
    let planned_facts = planned_fact_ids(memory);

    for fact in memory.st.facts.values() {
        if !fact_in_scope(memory, fact, scope) {
            continue;
        }
        let recorded = recorded_day(memory, fact);
        let effective = fact.when.as_ref().map(state::start_of);
        if !overlaps_window(recorded, effective, scope) {
            continue;
        }
        let planned = planned_facts.contains(&fact.id);
        out.push(Source {
            id: fact.id.to_string(),
            kind: SourceKind::Fact,
            notes: BTreeSet::from([fact.note.to_string()]),
            project: fact_project(memory, fact),
            recorded,
            effective,
            excerpt: fact_excerpt(memory, fact),
            status: fact_status(fact),
            confirmed: fact.status == Status::Confirmed,
            planned,
            inferred: false,
            conflict: fact.doubts.iter().any(|doubt| *doubt == Doubt::Conflict),
        });
    }

    for note in &memory.notes {
        if !note_in_scope(memory, note, scope) {
            continue;
        }
        let recorded = note.captured_at.date_naive();
        if !overlaps_window(recorded, Some(recorded), scope) {
            continue;
        }
        out.push(Source {
            id: note.id.to_string(),
            kind: SourceKind::Note,
            notes: BTreeSet::from([note.id.to_string()]),
            project: note_project(memory, note),
            recorded,
            effective: Some(recorded),
            excerpt: note.text.clone(),
            status: None,
            confirmed: false,
            planned: false,
            inferred: false,
            conflict: false,
        });
    }

    for assertion in &memory.k.assertions {
        if !memory.st.graph.live.contains_key(&assertion.id) {
            continue;
        }
        if assertion.sources.is_empty() {
            continue;
        }
        if !assertion_in_scope(memory, assertion, scope) {
            continue;
        }
        let recorded = assertion.at.date_naive();
        let effective = assertion_effective(assertion);
        if !overlaps_window(recorded, effective, scope) {
            continue;
        }
        let notes = assertion_notes(memory, assertion);
        if notes.is_empty() {
            continue;
        }
        let planned = matches!(
            assertion.body,
            AssertionBody::Event {
                role: EventRole::Planned,
                ..
            }
        );
        out.push(Source {
            id: assertion.id.to_string(),
            kind: SourceKind::Assertion,
            notes,
            project: assertion_project(memory, assertion),
            recorded,
            effective,
            excerpt: assertion
                .sources
                .iter()
                .map(|source| source.quote.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            status: assertion_status(memory, assertion),
            confirmed: memory
                .st
                .graph
                .live
                .get(&assertion.id)
                .copied()
                .unwrap_or(false),
            planned,
            inferred: assertion.origin == AssertionOrigin::Inference
                || assertion.status != Status::Confirmed,
            conflict: false,
        });
    }

    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Count independent original notes after resolving every cite.
pub fn corroboration(memory: &Memory, cites: &[String]) -> usize {
    let mut notes = BTreeSet::new();
    for cite in cites {
        if is_summary_id(cite) {
            continue;
        }
        notes.extend(resolve_notes(memory, cite));
    }
    notes.len()
}

/// Extractive renderer. Default path: no model call.
pub fn render(memory: &Memory, scope: &Scope) -> Draft {
    let sources = eligible_sources(memory, scope);
    let delivered = delivered_ids(&sources);
    let mut sentences = Vec::new();

    sentences.extend(observed_state(memory, scope, &sources));
    sentences.extend(planned_actions(memory, scope, &sources));
    sentences.extend(conditional_actions(memory, scope, &sources));
    sentences.extend(inferred_sentences(memory, &sources));
    sentences.extend(disputed_sentences(memory, scope, &sources));

    sentences.retain(|sentence| {
        validate_sentence(memory, scope, sentence, &sources, &delivered).is_ok()
    });
    sentences.sort_by(|a, b| {
        role_order(a.role)
            .cmp(&role_order(b.role))
            .then_with(|| a.cites.cmp(&b.cites))
            .then_with(|| a.text.cmp(&b.text))
    });

    Draft {
        scope: scope.id.clone(),
        window: [scope.from.to_string(), scope.to.to_string()],
        sentences,
    }
}

/// Optional generator. Without explicit generation settings this stays extractive.
pub fn summarize(
    memory: &Memory,
    scope: &Scope,
    model: Option<&dyn Model>,
    generation: Generation,
) -> Result<Draft> {
    if !generation.enabled {
        return Ok(render(memory, scope));
    }
    let Some(model) = model else {
        return Ok(render(memory, scope));
    };
    generate(memory, scope, model)
}

/// Validate a draft against current original support.
pub fn validate(memory: &Memory, draft: &Draft) -> Result<(), Reject> {
    let scope = Scope::parse(&draft.scope, [&draft.window[0], &draft.window[1]])
        .map_err(|_| Reject::WrongDate)?;
    let sources = eligible_sources(memory, &scope);
    let delivered = delivered_ids(&sources);
    if draft.sentences.is_empty() {
        return Ok(());
    }
    for sentence in &draft.sentences {
        validate_sentence(memory, &scope, sentence, &sources, &delivered)?;
    }
    missing_counterevidence(memory, &scope, draft, &sources)?;
    Ok(())
}

fn generate(memory: &Memory, scope: &Scope, model: &dyn Model) -> Result<Draft> {
    let sources = eligible_sources(memory, scope);
    let approved: Vec<String> = sources
        .iter()
        .filter(|source| source.kind != SourceKind::Note)
        .map(|source| source.id.clone())
        .collect();
    let req = JsonRequest {
        system: "Select and group approved fact IDs for a scoped summary. Do not invent IDs, values or dates.".into(),
        user: json!({
            "scope": scope.id,
            "window": [scope.from.to_string(), scope.to.to_string()],
            "approved": approved,
        })
        .to_string(),
        schema: json!({
            "type": "object",
            "properties": {
                "sentences": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "role": {"type": "string"},
                            "cites": {"type": "array", "items": {"type": "string"}}
                        },
                        "required": ["role", "cites"]
                    }
                }
            },
            "required": ["sentences"]
        }),
    };
    let value = model
        .complete_json(&req)
        .map_err(|err| anyhow!("summary generator failed: {err}"))?;
    let mut draft = draft_from_selection(memory, scope, &value, &approved)?;
    for sentence in &mut draft.sentences {
        sentence.text = render_sentence(memory, sentence);
    }
    validate(memory, &draft).map_err(|reject| anyhow!("generated summary rejected: {reject}"))?;
    Ok(draft)
}

fn draft_from_selection(
    memory: &Memory,
    scope: &Scope,
    value: &Value,
    approved: &[String],
) -> Result<Draft> {
    let rows = value
        .get("sentences")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("generator reply missing sentences"))?;
    let mut sentences = Vec::new();
    for row in rows {
        let role = row
            .get("role")
            .and_then(Value::as_str)
            .and_then(Role::parse)
            .ok_or_else(|| anyhow!("generator reply has an unknown role"))?;
        let cites: Vec<String> = row
            .get("cites")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if cites
            .iter()
            .any(|id| is_summary_id(id) || !approved.iter().any(|ok| ok == id))
        {
            anyhow::bail!("generator cited an unapproved ID");
        }
        let mut sentence = Sentence {
            role,
            text: String::new(),
            cites,
        };
        sentence.text = render_sentence(memory, &sentence);
        sentences.push(sentence);
    }
    Ok(Draft {
        scope: scope.id.clone(),
        window: [scope.from.to_string(), scope.to.to_string()],
        sentences,
    })
}

fn validate_sentence(
    memory: &Memory,
    scope: &Scope,
    sentence: &Sentence,
    sources: &[Source],
    delivered: &[String],
) -> Result<(), Reject> {
    if sentence.cites.is_empty() {
        return Err(Reject::EmptyCites);
    }
    if sentence.cites.iter().any(|id| is_summary_id(id)) {
        return Err(Reject::SummaryCite);
    }
    let cite_refs: Vec<&str> = sentence.cites.iter().map(String::as_str).collect();
    let delivered_refs: Vec<&str> = delivered.iter().map(String::as_str).collect();
    if !grounded(&cite_refs, &delivered_refs) {
        if sentence
            .cites
            .iter()
            .any(|id| !known_id(memory, id) && !delivered.iter().any(|ok| ok == id))
        {
            return Err(Reject::Fabricated);
        }
        return Err(Reject::Ungrounded);
    }
    let cited: Vec<&Source> = sentence
        .cites
        .iter()
        .filter_map(|id| sources.iter().find(|source| source.id == *id))
        .collect();
    if cited.len() != sentence.cites.len() {
        return Err(Reject::Inactive);
    }
    if cited.iter().any(|source| source.notes.is_empty()) {
        return Err(Reject::Inactive);
    }
    if cited
        .iter()
        .any(|source| !source_matches_scope(source, scope))
    {
        return Err(Reject::WrongProject);
    }
    if cited
        .iter()
        .any(|source| !overlaps_window(source.recorded, source.effective, scope))
    {
        return Err(Reject::WrongDate);
    }
    if sentence.role == Role::Observed && cited.iter().any(|source| source.planned) {
        return Err(Reject::WrongStatus);
    }
    if sentence.role == Role::Observed && cited.iter().any(|source| source.inferred) {
        return Err(Reject::WrongStatus);
    }
    if sentence.role == Role::Planned && cited.iter().any(|source| !source.planned) {
        return Err(Reject::MixedRoles);
    }
    if sentence.role == Role::Conditional
        && cited
            .iter()
            .any(|source| !source.planned && source.kind != SourceKind::Assertion)
    {
        return Err(Reject::MixedRoles);
    }
    check_text(memory, scope, sentence, &cited)?;
    Ok(())
}

fn check_text(
    memory: &Memory,
    scope: &Scope,
    sentence: &Sentence,
    cited: &[&Source],
) -> Result<(), Reject> {
    let text = sentence.text.as_str();
    if text.is_empty() {
        return Ok(());
    }
    let folded = fold(text);
    if completed_restart(&folded) && sentence.role == Role::Observed {
        return Err(Reject::WrongStatus);
    }
    if sentence.role == Role::Observed && planned_restart_language(&folded) {
        return Err(Reject::WrongStatus);
    }
    if unsupported_generalization(memory, &folded, sentence, cited) {
        return Err(Reject::UnsupportedGeneralization);
    }
    if let Some(claimed) = claimed_status(&folded) {
        let supported = cited.iter().any(|source| source.status == Some(claimed));
        if sentence.role == Role::Observed && !supported {
            return Err(Reject::WrongStatus);
        }
        if sentence.role == Role::Observed
            && cited.iter().any(|source| source.planned)
            && claimed == ItemStatus::InProgress
        {
            return Err(Reject::WrongStatus);
        }
    }
    if negated_claim(&folded, cited) {
        return Err(Reject::Negation);
    }
    for excerpt in quoted_spans(text) {
        if !cited.iter().any(|source| {
            quote_in(&source.excerpt, &excerpt) || fold(&source.excerpt).contains(&fold(&excerpt))
        }) {
            return Err(Reject::Excerpt);
        }
    }
    if !dates_supported(text, cited, scope) {
        return Err(Reject::WrongDate);
    }
    if !numbers_supported(text, cited) {
        return Err(Reject::Number);
    }
    if sentence.role != Role::Disputed && cites_conflict_side_only(cited) {
        return Err(Reject::MissingCounterevidence);
    }
    Ok(())
}

fn missing_counterevidence(
    memory: &Memory,
    scope: &Scope,
    draft: &Draft,
    sources: &[Source],
) -> Result<(), Reject> {
    let conflicts = conflict_groups(memory, scope, sources);
    if conflicts.is_empty() {
        return Ok(());
    }
    let cited: BTreeSet<&str> = draft
        .sentences
        .iter()
        .flat_map(|sentence| sentence.cites.iter().map(String::as_str))
        .collect();
    let disputed = draft
        .sentences
        .iter()
        .any(|sentence| sentence.role == Role::Disputed);
    for group in conflicts {
        let covered = group
            .iter()
            .filter(|id| cited.contains(id.as_str()))
            .count();
        if covered == 1 && !disputed {
            return Err(Reject::MissingCounterevidence);
        }
        if covered == 1 {
            let has_both = draft.sentences.iter().any(|sentence| {
                sentence.role == Role::Disputed
                    && group
                        .iter()
                        .all(|id| sentence.cites.iter().any(|cite| cite == id))
            });
            if !has_both {
                return Err(Reject::MissingCounterevidence);
            }
        }
    }
    Ok(())
}

fn observed_state(memory: &Memory, scope: &Scope, sources: &[Source]) -> Vec<Sentence> {
    let mut sentences = Vec::new();
    let planned = planned_fact_ids(memory);
    for (item, state) in &memory.st.items {
        if !item_in_scope(memory, item, scope) {
            continue;
        }
        let cites: Vec<String> = state
            .facts
            .iter()
            .filter(|id| !planned.contains(*id))
            .filter_map(|id| memory.st.facts.get(id))
            .filter(|fact| fact_status(fact) == Some(state.status))
            .filter(|fact| sources.iter().any(|source| source.id == fact.id.as_str()))
            .map(|fact| fact.id.to_string())
            .collect();
        if cites.is_empty() {
            continue;
        }
        let name = entity_name(memory, item);
        let mut sentence = Sentence {
            role: Role::Observed,
            text: String::new(),
            cites,
        };
        sentence.text = format!(
            "{name} is {}{}.",
            status_text(state.status),
            state
                .since
                .map(|day| format!(" as of {day}"))
                .unwrap_or_default()
        );
        sentences.push(sentence);
    }
    sentences
}

fn planned_actions(memory: &Memory, scope: &Scope, sources: &[Source]) -> Vec<Sentence> {
    let (plans, _) =
        crate::temporal::pending_plans(&memory.k, &memory.st, &memory.reg, &memory.notes);
    let mut sentences = Vec::new();
    for plan in plans {
        if !item_in_scope(memory, &plan.item, scope) {
            continue;
        }
        let mut cites = Vec::new();
        if sources
            .iter()
            .any(|source| source.id == plan.fact.id.as_str())
        {
            cites.push(plan.fact.id.to_string());
        }
        if sources
            .iter()
            .any(|source| source.id == plan.assertion.id.as_str())
        {
            cites.push(plan.assertion.id.to_string());
        }
        if cites.is_empty() {
            continue;
        }
        let name = entity_name(memory, &plan.item);
        let date = crate::temporal::plan_date(&plan)
            .map(|day| format!(" on {day}"))
            .unwrap_or_default();
        let target = plan_target_text(plan.fact);
        sentences.push(Sentence {
            role: Role::Planned,
            text: format!("{name} is planned to be {target}{date}."),
            cites,
        });
    }
    sentences
}

fn conditional_actions(memory: &Memory, scope: &Scope, sources: &[Source]) -> Vec<Sentence> {
    let (plans, _) =
        crate::temporal::pending_plans(&memory.k, &memory.st, &memory.reg, &memory.notes);
    let mut sentences = Vec::new();
    for plan in plans {
        if !item_in_scope(memory, &plan.item, scope) {
            continue;
        }
        let condition = match &plan.assertion.body {
            AssertionBody::Event {
                condition: Some(condition),
                ..
            } if !condition.trim().is_empty() => condition.clone(),
            _ => continue,
        };
        if !sources
            .iter()
            .any(|source| source.id == plan.assertion.id.as_str())
        {
            continue;
        }
        let name = entity_name(memory, &plan.item);
        sentences.push(Sentence {
            role: Role::Conditional,
            text: format!("{name} proceeds only {condition}."),
            cites: vec![plan.assertion.id.to_string()],
        });
    }
    sentences
}

fn inferred_sentences(memory: &Memory, sources: &[Source]) -> Vec<Sentence> {
    sources
        .iter()
        .filter(|source| source.inferred && source.kind != SourceKind::Note)
        .map(|source| {
            let label = source.status.map(status_text).unwrap_or("unconfirmed");
            Sentence {
                role: Role::Inferred,
                text: format!("Unconfirmed {label} remains open."),
                cites: vec![source.id.clone()],
            }
        })
        .filter(|sentence| {
            sentence.cites.iter().all(|id| {
                memory.st.facts.contains_key(&FactId::new(id.clone()))
                    || memory
                        .k
                        .assertions
                        .iter()
                        .any(|assertion| assertion.id.as_str() == id)
            })
        })
        .collect()
}

fn disputed_sentences(memory: &Memory, scope: &Scope, sources: &[Source]) -> Vec<Sentence> {
    conflict_groups(memory, scope, sources)
        .into_iter()
        .map(|cites| Sentence {
            role: Role::Disputed,
            text: "Competing status evidence remains unresolved.".into(),
            cites,
        })
        .collect()
}

fn render_sentence(memory: &Memory, sentence: &Sentence) -> String {
    let mut parts = Vec::new();
    for cite in &sentence.cites {
        if let Some(fact) = memory.st.facts.get(&FactId::new(cite.clone())) {
            parts.push(authoritative_fact(memory, fact, sentence.role));
        } else if let Some(assertion) = memory
            .k
            .assertions
            .iter()
            .find(|assertion| assertion.id.as_str() == cite)
        {
            parts.push(authoritative_assertion(memory, assertion, sentence.role));
        } else if let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == cite) {
            parts.push(note.text.clone());
        }
    }
    if parts.is_empty() {
        format!("{} evidence.", sentence.role.as_str())
    } else {
        parts.join(" ")
    }
}

fn authoritative_fact(memory: &Memory, fact: &Fact, role: Role) -> String {
    let name = match &fact.body {
        FactBody::Item { item, .. } => entity_name(memory, item),
        _ => fact.quote.clone(),
    };
    let status = fact_status(fact).map(status_text).unwrap_or("recorded");
    let date = fact
        .when
        .as_ref()
        .map(state::start_of)
        .or_else(|| Some(recorded_day(memory, fact)));
    match role {
        Role::Planned => format!(
            "{name} is planned to be {status}{}.",
            date.map(|day| format!(" on {day}")).unwrap_or_default()
        ),
        Role::Conditional => format!("{name} remains conditional."),
        Role::Observed => format!(
            "{name} is {status}{}.",
            date.map(|day| format!(" as of {day}")).unwrap_or_default()
        ),
        Role::Inferred => format!("Unconfirmed {status} for {name}."),
        Role::Disputed => format!("Disputed {status} for {name}."),
    }
}

fn authoritative_assertion(memory: &Memory, assertion: &Assertion, role: Role) -> String {
    match &assertion.body {
        AssertionBody::Event {
            fact,
            role: event_role,
            when,
            condition,
            ..
        } => {
            let name = memory
                .st
                .facts
                .get(fact)
                .and_then(|stored| match &stored.body {
                    FactBody::Item { item, .. } => Some(entity_name(memory, item)),
                    _ => None,
                })
                .unwrap_or_else(|| assertion.id.to_string());
            let date = when.as_ref().map(state::start_of);
            match (role, event_role) {
                (Role::Conditional, _) => format!(
                    "{name} proceeds only {}.",
                    condition.as_deref().unwrap_or("when its condition holds")
                ),
                (_, EventRole::Planned) => format!(
                    "{name} is planned{}.",
                    date.map(|day| format!(" on {day}")).unwrap_or_default()
                ),
                _ => format!(
                    "{name} was observed{}.",
                    date.map(|day| format!(" on {day}")).unwrap_or_default()
                ),
            }
        }
        _ => assertion
            .sources
            .first()
            .map(|source| source.quote.clone())
            .unwrap_or_else(|| assertion.id.to_string()),
    }
}

fn delivered_ids(sources: &[Source]) -> Vec<String> {
    sources.iter().map(|source| source.id.clone()).collect()
}

fn planned_fact_ids(memory: &Memory) -> BTreeSet<FactId> {
    memory
        .k
        .assertions
        .iter()
        .filter_map(|assertion| match &assertion.body {
            AssertionBody::Event {
                fact,
                role: EventRole::Planned,
                ..
            } => Some(fact.clone()),
            _ => None,
        })
        .collect()
}

fn fact_in_scope(memory: &Memory, fact: &Fact, scope: &Scope) -> bool {
    if scope.id.starts_with("project/") {
        return fact_project(memory, fact).as_deref() == Some(scope.id.as_str());
    }
    fact.body
        .entities()
        .iter()
        .any(|id| memory.reg.canon(id).as_str() == scope.id || id.as_str() == scope.id)
}

fn note_in_scope(memory: &Memory, note: &crate::inbox::Note, scope: &Scope) -> bool {
    if scope.id.starts_with("project/") {
        return match note_project(memory, note) {
            Some(project) => project == scope.id,
            None => {
                let filed = memory.st.facts.values().any(|fact| fact.note == note.id);
                !filed && fold(&note.text).contains(&fold(&scope_name(memory, scope)))
            }
        };
    }
    memory.st.facts.values().any(|fact| {
        fact.note == note.id
            && fact
                .body
                .entities()
                .iter()
                .any(|id| memory.reg.canon(id).as_str() == scope.id || id.as_str() == scope.id)
    })
}

fn assertion_in_scope(memory: &Memory, assertion: &Assertion, scope: &Scope) -> bool {
    if let Some(project) = assertion_project(memory, assertion) {
        if scope.id.starts_with("project/") {
            return project == scope.id;
        }
    }
    match &assertion.body {
        AssertionBody::Event { fact, .. } => memory
            .st
            .facts
            .get(fact)
            .is_some_and(|stored| fact_in_scope(memory, stored, scope)),
        AssertionBody::PartOf { from, to }
        | AssertionBody::RelatedTo { from, to }
        | AssertionBody::DependsOn { from, to } => {
            entity_matches(memory, from, scope) || entity_matches(memory, to, scope)
        }
        AssertionBody::BlockedBy { from, to, .. } => {
            entity_matches(memory, from, scope)
                || to
                    .as_ref()
                    .is_some_and(|id| entity_matches(memory, id, scope))
        }
        _ => assertion
            .project
            .as_ref()
            .is_some_and(|project| project.as_str() == scope.id),
    }
}

fn item_in_scope(memory: &Memory, item: &EntityId, scope: &Scope) -> bool {
    if scope.id.starts_with("project/") {
        return state::item_project(&memory.st, item, &memory.reg)
            .map(|project| memory.reg.canon(&project).to_string())
            .as_deref()
            == Some(scope.id.as_str());
    }
    memory.reg.canon(item).as_str() == scope.id || item.as_str() == scope.id
}

fn entity_matches(memory: &Memory, id: &EntityId, scope: &Scope) -> bool {
    if scope.id.starts_with("project/") {
        return memory.reg.canon(id).as_str() == scope.id
            || state::item_project(&memory.st, id, &memory.reg)
                .map(|project| memory.reg.canon(&project).to_string())
                .as_deref()
                == Some(scope.id.as_str());
    }
    memory.reg.canon(id).as_str() == scope.id
}

fn source_matches_scope(source: &Source, scope: &Scope) -> bool {
    if scope.id.starts_with("project/") {
        return source.project.as_deref() == Some(scope.id.as_str());
    }
    true
}

fn fact_project(memory: &Memory, fact: &Fact) -> Option<String> {
    let raw = match &fact.body {
        FactBody::Item { project, item, .. } => project
            .clone()
            .or_else(|| state::item_project(&memory.st, item, &memory.reg)),
        FactBody::Decision { project, .. } | FactBody::Shipped { project, .. } => project.clone(),
        _ => None,
    }?;
    Some(memory.reg.canon(&raw).to_string())
}

fn note_project(memory: &Memory, note: &crate::inbox::Note) -> Option<String> {
    let mut projects = BTreeSet::new();
    let mut filed = false;
    for fact in memory.st.facts.values().filter(|fact| fact.note == note.id) {
        filed = true;
        if let Some(project) = fact_project(memory, fact) {
            projects.insert(project);
        }
    }
    if !filed || projects.len() != 1 {
        return None;
    }
    projects.into_iter().next()
}

fn assertion_project(memory: &Memory, assertion: &Assertion) -> Option<String> {
    if let Some(project) = &assertion.project {
        return Some(memory.reg.canon(project).to_string());
    }
    match &assertion.body {
        AssertionBody::Event { fact, .. } => memory
            .st
            .facts
            .get(fact)
            .and_then(|stored| fact_project(memory, stored)),
        _ => None,
    }
}

fn recorded_day(memory: &Memory, fact: &Fact) -> NaiveDate {
    memory
        .notes
        .iter()
        .find(|note| note.id == fact.note)
        .map(|note| note.captured_at.date_naive())
        .unwrap_or_else(|| fact.at.date_naive())
}

fn overlaps_window(recorded: NaiveDate, effective: Option<NaiveDate>, scope: &Scope) -> bool {
    in_window(recorded, scope) || effective.is_some_and(|day| in_window(day, scope))
}

fn in_window(day: NaiveDate, scope: &Scope) -> bool {
    day >= scope.from && day <= scope.to
}

fn fact_excerpt(memory: &Memory, fact: &Fact) -> String {
    memory
        .notes
        .iter()
        .find(|note| note.id == fact.note)
        .map(|note| format!("{}\n{}", fact.quote, note.text))
        .unwrap_or_else(|| fact.quote.clone())
}

fn fact_status(fact: &Fact) -> Option<ItemStatus> {
    match &fact.body {
        FactBody::Item { to_status, .. } | FactBody::Shipped { to_status, .. } => *to_status,
        _ => None,
    }
}

fn assertion_status(memory: &Memory, assertion: &Assertion) -> Option<ItemStatus> {
    match &assertion.body {
        AssertionBody::Event { fact, .. } => memory.st.facts.get(fact).and_then(fact_status),
        _ => None,
    }
}

fn assertion_effective(assertion: &Assertion) -> Option<NaiveDate> {
    match &assertion.body {
        AssertionBody::Event { when, .. } => when.as_ref().map(state::start_of),
        _ => assertion.valid_from,
    }
}

fn assertion_notes(memory: &Memory, assertion: &Assertion) -> BTreeSet<String> {
    let mut notes = BTreeSet::new();
    for source in &assertion.sources {
        notes.insert(source.note.to_string());
        if let Some(fact) = &source.fact {
            if let Some(stored) = memory.st.facts.get(fact) {
                notes.insert(stored.note.to_string());
            }
        }
    }
    notes
}

fn resolve_notes(memory: &Memory, id: &str) -> BTreeSet<String> {
    if is_summary_id(id) {
        return BTreeSet::new();
    }
    if let Some(note) = memory.notes.iter().find(|note| note.id.as_str() == id) {
        return BTreeSet::from([note.id.to_string()]);
    }
    if let Some(fact) = memory.st.facts.values().find(|fact| fact.id.as_str() == id) {
        return BTreeSet::from([fact.note.to_string()]);
    }
    if let Some(assertion) = memory
        .k
        .assertions
        .iter()
        .find(|assertion| assertion.id.as_str() == id)
    {
        return assertion_notes(memory, assertion);
    }
    BTreeSet::new()
}

fn known_id(memory: &Memory, id: &str) -> bool {
    memory.notes.iter().any(|note| note.id.as_str() == id)
        || memory.st.facts.values().any(|fact| fact.id.as_str() == id)
        || memory
            .k
            .assertions
            .iter()
            .any(|assertion| assertion.id.as_str() == id)
}

fn entity_name(memory: &Memory, id: &EntityId) -> String {
    memory
        .reg
        .get(id)
        .map(|entity| entity.name.clone())
        .unwrap_or_else(|| id.to_string())
}

fn scope_name(memory: &Memory, scope: &Scope) -> String {
    memory
        .reg
        .get(&EntityId::new(scope.id.clone()))
        .map(|entity| entity.name.clone())
        .unwrap_or_else(|| scope.id.clone())
}

fn status_text(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Open => "open",
        ItemStatus::InProgress => "in progress",
        ItemStatus::Blocked => "blocked",
        ItemStatus::Done => "done",
        ItemStatus::Dropped => "dropped",
    }
}

fn plan_target_text(fact: &Fact) -> &'static str {
    fact_status(fact).map(status_text).unwrap_or("updated")
}

fn role_order(role: Role) -> u8 {
    match role {
        Role::Observed => 0,
        Role::Planned => 1,
        Role::Conditional => 2,
        Role::Inferred => 3,
        Role::Disputed => 4,
    }
}

fn claimed_status(folded: &str) -> Option<ItemStatus> {
    if folded.contains("in progress") || folded.contains("in_progress") {
        Some(ItemStatus::InProgress)
    } else if folded.contains("blocked") {
        Some(ItemStatus::Blocked)
    } else if folded.contains("dropped") {
        Some(ItemStatus::Dropped)
    } else if folded.contains(" done") || folded.ends_with("done") || folded.contains("is done") {
        Some(ItemStatus::Done)
    } else if folded.contains(" open") || folded.contains("is open") {
        Some(ItemStatus::Open)
    } else {
        None
    }
}

fn completed_restart(folded: &str) -> bool {
    let restart = folded.contains("restart")
        || folded.contains("resume")
        || folded.contains("continued")
        || folded.contains("ran again");
    let completed = folded.contains("completed")
        || folded.contains("restarted")
        || folded.contains("resumed")
        || folded.contains("did restart");
    restart && completed
}

fn planned_restart_language(folded: &str) -> bool {
    (folded.contains("restart") || folded.contains("run it again") || folded.contains("resume"))
        && (folded.contains("completed") || folded.contains("restarted") || folded.contains("done"))
}

fn negated_claim(folded: &str, cited: &[&Source]) -> bool {
    let source = cited
        .iter()
        .map(|item| fold(&item.excerpt))
        .collect::<Vec<_>>()
        .join(" ");
    let source_stopped = source.contains("stopped")
        || source.contains("blocked")
        || source.contains("not ")
        || source.contains("never ");
    let claims_running = folded.contains("unblocked")
        || folded.contains("running")
        || folded.contains("restarted")
        || (folded.contains("in progress") && !folded.contains("planned"));
    source_stopped && claims_running
}

fn quoted_spans(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];
        if let Some(end) = rest.find('"') {
            out.push(rest[..end].to_string());
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    out
}

fn dates_supported(text: &str, cited: &[&Source], scope: &Scope) -> bool {
    for date in iso_dates(text) {
        let ok = cited.iter().any(|source| {
            source.effective == Some(date)
                || source.recorded == date
                || iso_dates(&source.excerpt).contains(&date)
        });
        if !ok {
            return false;
        }
        if date < scope.from && cited.iter().all(|source| source.effective != Some(date)) {
            return false;
        }
    }
    true
}

fn numbers_supported(text: &str, cited: &[&Source]) -> bool {
    let sources: Vec<String> = cited.iter().map(|source| source.excerpt.clone()).collect();
    let (_, rest) = take_dates(text);
    let have: BTreeSet<String> = sources
        .iter()
        .flat_map(|source| {
            let (_, stripped) = take_dates(source);
            numbers(&stripped)
        })
        .collect();
    numbers(&rest)
        .into_iter()
        .all(|number| have.contains(&number))
}

fn unsupported_generalization(
    memory: &Memory,
    folded: &str,
    sentence: &Sentence,
    cited: &[&Source],
) -> bool {
    let general = folded.contains(" all ")
        || folded.starts_with("all ")
        || folded.contains(" every ")
        || folded.contains(" always ")
        || folded.contains("everything");
    if general && corroboration(memory, &sentence.cites) < 2 {
        return true;
    }
    if folded.contains("project is done") || folded.contains("everything is done") {
        return cited
            .iter()
            .all(|source| source.status != Some(ItemStatus::Done))
            || corroboration(memory, &sentence.cites) < 2;
    }
    false
}

fn cites_conflict_side_only(cited: &[&Source]) -> bool {
    cited.iter().any(|source| source.conflict) && cited.len() == 1
}

fn conflict_groups(memory: &Memory, scope: &Scope, sources: &[Source]) -> Vec<Vec<String>> {
    let mut groups = Vec::new();
    let facts: Vec<&Fact> = memory
        .st
        .facts
        .values()
        .filter(|fact| fact_in_scope(memory, fact, scope))
        .filter(|fact| sources.iter().any(|source| source.id == fact.id.as_str()))
        .filter(|fact| {
            !sources
                .iter()
                .any(|source| source.id == fact.id.as_str() && source.planned)
        })
        .collect();
    for (index, left) in facts.iter().enumerate() {
        for right in facts.iter().skip(index + 1) {
            if competing_status(left, right)
                && (left.status != Status::Confirmed
                    || right.status != Status::Confirmed
                    || left.doubts.iter().any(|doubt| *doubt == Doubt::Conflict)
                    || right.doubts.iter().any(|doubt| *doubt == Doubt::Conflict))
            {
                groups.push(vec![left.id.to_string(), right.id.to_string()]);
            }
        }
    }
    groups
}

fn competing_status(left: &Fact, right: &Fact) -> bool {
    match (&left.body, &right.body) {
        (
            FactBody::Item {
                item: left_item,
                to_status: left_status,
                ..
            },
            FactBody::Item {
                item: right_item,
                to_status: right_status,
                ..
            },
        ) => left_item == right_item && left_status.is_some() && left_status != right_status,
        _ => false,
    }
}

fn iso_dates(text: &str) -> Vec<NaiveDate> {
    iso_re()
        .find_iter(text)
        .filter_map(|found| found.as_str().parse().ok())
        .collect()
}

fn take_dates(text: &str) -> (Vec<String>, String) {
    let found = iso_re()
        .find_iter(text)
        .map(|found| found.as_str().to_string())
        .collect();
    (found, iso_re().replace_all(text, " ").into_owned())
}

fn numbers(text: &str) -> Vec<String> {
    num_re()
        .captures_iter(text)
        .map(|capture| capture[1].replace(',', "."))
        .collect()
}

fn iso_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").expect("iso date"))
}

fn num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d+(?:[.,]\d+)?)").expect("number"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_is_not_a_source() {
        assert!(!grounded(&[], &["f1"]));
        assert!(!grounded(&["summary:1"], &["f1"]));
        assert!(grounded(&["f1", "f2"], &["f2", "f1"]));
    }
}
