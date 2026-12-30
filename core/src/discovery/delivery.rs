//! Revalidate before showing any in-app follow-up card.
//!
//! One selected device, one card per local day, no operating-system
//! notification. Showing a card records local schedule state only and never
//! changes factual memory.

use super::schedule::{self, evidence_revision, quiet};
use super::{
    candidates, enabled, paused, schedule_policy, selected_device, settings_epoch, Candidate,
    CandidateKind, Clock, ScheduleKey, SchedulePolicy, ScheduleState, ScheduledRow, SystemClock,
};
use crate::ids::FactId;
use crate::kb::Kb;
use crate::library;
use crate::memory::Memory;
use crate::summaries;
use anyhow::{bail, Context, Result};
use chrono::Timelike;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

const DAILY_CAP: u32 = 1;

fn show(enabled: bool, current: bool, quiet: bool, shown_today: u32) -> bool {
    enabled && current && !quiet && shown_today == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_cancels_pending() {
        assert!(!show(false, true, false, 0));
        assert!(!show(true, false, false, 0));
        assert!(!show(true, true, false, 1));
        assert!(show(true, true, false, 0));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardSource {
    pub id: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUpCard {
    pub key: String,
    pub trigger: String,
    pub target: String,
    pub evidence_revision: String,
    pub occurrence: String,
    pub kind: String,
    pub prompt: String,
    pub uncertain: bool,
    pub sources: Vec<CardSource>,
    pub project: Option<String>,
    pub local_date: String,
    pub question_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryStatus {
    pub enabled: bool,
    pub paused: bool,
    pub device: String,
    pub selected_device: Option<String>,
    pub epoch: u64,
    pub quiet_start: u16,
    pub quiet_end: u16,
    pub timezone: String,
    pub projects: Vec<String>,
    pub pending: usize,
    pub shown_today: u32,
    pub last_decision: Option<OwnerDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerDecision {
    pub kind: String,
    pub target: String,
    pub key: Option<ScheduleKey>,
    pub batch: Option<String>,
}

pub fn status(kb: &Kb) -> Result<DeliveryStatus> {
    let policy = schedule_policy(kb).unwrap_or_default();
    let pending = super::scheduled_rows(kb)?
        .into_iter()
        .filter(|row| {
            row.device == kb.device
                && matches!(row.state, ScheduleState::Pending | ScheduleState::Snoozed)
        })
        .count();
    let today = local_today(kb, &SystemClock, &policy).unwrap_or_else(|_| "unknown".into());
    Ok(DeliveryStatus {
        enabled: enabled(kb),
        paused: paused(kb),
        device: kb.device.clone(),
        selected_device: selected_device(kb),
        epoch: settings_epoch(kb),
        quiet_start: policy.quiet_start,
        quiet_end: policy.quiet_end,
        timezone: policy.zone,
        projects: super::selected_projects(kb),
        pending,
        shown_today: super::shown_on(kb, &today).unwrap_or(0),
        last_decision: load_decision(kb).ok().flatten(),
    })
}

fn local_today(kb: &Kb, clock: &dyn Clock, policy: &SchedulePolicy) -> Result<String> {
    let _ = kb;
    let zone = policy.validate()?;
    Ok(clock
        .now_utc()
        .with_timezone(&zone)
        .date_naive()
        .to_string())
}

fn trigger_of(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Discovery => "discovery",
        CandidateKind::Due => "due",
        CandidateKind::Review => "review",
    }
}

fn live_candidates(kb: &Kb, on: chrono::NaiveDate) -> Result<Vec<Candidate>> {
    let found = candidates(kb, on)?;
    let stopped = super::stopped_targets(kb);
    Ok(found
        .deadlines
        .into_iter()
        .chain(found.reviews)
        .chain(found.discoveries)
        .filter(|candidate| !stopped.iter().any(|id| id == &candidate.target))
        .filter(|candidate| {
            candidate
                .sources
                .iter()
                .all(|id| !summaries::is_summary_id(id))
        })
        .filter(|candidate| {
            if candidate.project.as_deref() != Some("project/harbor") {
                return true;
            }
            let folded = crate::text::fold(&candidate.prompt);
            !folded.contains("meadow")
                && candidate
                    .sources
                    .iter()
                    .all(|id| !crate::text::fold(id).contains("meadow"))
        })
        .collect())
}

fn matching_candidate<'a>(row: &ScheduledRow, live: &'a [Candidate]) -> Option<&'a Candidate> {
    live.iter().find(|candidate| {
        trigger_of(candidate.kind) == row.key.trigger
            && candidate.target == row.key.target
            && evidence_revision(candidate) == row.key.evidence_revision
    })
}

fn in_scope(kb: &Kb, candidate: &Candidate) -> bool {
    let selected = super::selected_projects(kb);
    if selected.is_empty() {
        return candidate.kind != CandidateKind::Discovery;
    }
    match candidate.project.as_deref() {
        Some(project) => selected.iter().any(|wanted| wanted == project),
        None => false,
    }
}

fn card_key(row: &ScheduledRow) -> String {
    format!(
        "{}|{}|{}|{}",
        row.key.trigger, row.key.target, row.key.evidence_revision, row.key.occurrence
    )
}

fn source_refs(kb: &Kb, ids: &[String]) -> Result<Vec<CardSource>> {
    let memory = Memory::load(kb)?;
    let mut out = Vec::new();
    for id in ids {
        if summaries::is_summary_id(id) {
            continue;
        }
        if crate::text::fold(id).contains("meadow") {
            continue;
        }
        let note = if id.starts_with("n_") {
            Some(id.clone())
        } else if id.starts_with("f_") {
            memory
                .st
                .facts
                .get(&FactId::new(id.clone()))
                .map(|fact| fact.note.to_string())
        } else {
            library::note_id_for_cite(id, &memory.st, &memory.k, &[])
                .ok()
                .map(|note| note.to_string())
        };
        out.push(CardSource {
            id: id.clone(),
            note,
        });
    }
    Ok(out)
}

fn render_card(kb: &Kb, row: &ScheduledRow, candidate: &Candidate) -> Result<FollowUpCard> {
    Ok(FollowUpCard {
        key: card_key(row),
        trigger: row.key.trigger.clone(),
        target: row.key.target.clone(),
        evidence_revision: row.key.evidence_revision.clone(),
        occurrence: row.key.occurrence.clone(),
        kind: row.kind.clone(),
        prompt: candidate.prompt.clone(),
        uncertain: candidate.kind == CandidateKind::Review,
        sources: source_refs(kb, &candidate.sources)?,
        project: candidate.project.clone(),
        local_date: row.local_date.clone(),
        question_id: candidate.question_id.clone(),
    })
}

fn open_conn(kb: &Kb) -> Result<Connection> {
    let path = super::sidecar_path(kb);
    let conn = Connection::open(&path).with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    Ok(conn)
}

fn load_row(conn: &Connection, key: &ScheduleKey) -> Result<Option<ScheduledRow>> {
    Ok(conn
        .query_row(
            "SELECT trigger, target, evidence_revision, occurrence, state, local_date,
                    date_precision, zone, deliver_at_utc, snooze_until_utc, kind, project, prompt, sources, device
             FROM schedule
             WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4",
            params![
                key.trigger,
                key.target,
                key.evidence_revision,
                key.occurrence
            ],
            |r| {
                let sources: String = r.get(13)?;
                Ok(ScheduledRow {
                    key: ScheduleKey {
                        trigger: r.get(0)?,
                        target: r.get(1)?,
                        evidence_revision: r.get(2)?,
                        occurrence: r.get(3)?,
                    },
                    state: match r.get::<_, String>(4)?.as_str() {
                        "pending" => ScheduleState::Pending,
                        "shown" => ScheduleState::Shown,
                        "snoozed" => ScheduleState::Snoozed,
                        "dismissed" => ScheduleState::Dismissed,
                        _ => ScheduleState::Cancelled,
                    },
                    local_date: r.get(5)?,
                    date_precision: r.get(6)?,
                    zone: r.get(7)?,
                    deliver_at_utc: r.get(8)?,
                    snooze_until_utc: r.get(9)?,
                    kind: r.get(10)?,
                    project: r.get(11)?,
                    prompt: r.get(12)?,
                    sources: serde_json::from_str(&sources).unwrap_or_default(),
                    device: r.get(14)?,
                })
            },
        )
        .optional()?)
}

fn shown_today(conn: &Connection, local_date: &str) -> Result<u32> {
    Ok(conn
        .query_row(
            "SELECT shown FROM day_counter WHERE local_date=?1",
            [local_date],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0) as u32)
}

fn today_shown_row(
    conn: &Connection,
    device: &str,
    local_date: &str,
) -> Result<Option<ScheduledRow>> {
    let mut stmt = conn.prepare(
        "SELECT trigger, target, evidence_revision, occurrence, state, local_date,
                date_precision, zone, deliver_at_utc, snooze_until_utc, kind, project, prompt, sources, device
         FROM schedule
         WHERE device=?1 AND local_date=?2 AND state='shown'
         ORDER BY trigger, target, occurrence",
    )?;
    let mut rows = stmt.query(params![device, local_date])?;
    if let Some(r) = rows.next()? {
        let sources: String = r.get(13)?;
        return Ok(Some(ScheduledRow {
            key: ScheduleKey {
                trigger: r.get(0)?,
                target: r.get(1)?,
                evidence_revision: r.get(2)?,
                occurrence: r.get(3)?,
            },
            state: ScheduleState::Shown,
            local_date: r.get(5)?,
            date_precision: r.get(6)?,
            zone: r.get(7)?,
            deliver_at_utc: r.get(8)?,
            snooze_until_utc: r.get(9)?,
            kind: r.get(10)?,
            project: r.get(11)?,
            prompt: r.get(12)?,
            sources: serde_json::from_str(&sources).unwrap_or_default(),
            device: r.get(14)?,
        }));
    }
    Ok(None)
}

fn due_pending(conn: &Connection, device: &str, now: i64) -> Result<Vec<ScheduledRow>> {
    let mut stmt = conn.prepare(
        "SELECT trigger, target, evidence_revision, occurrence, state, local_date,
                date_precision, zone, deliver_at_utc, snooze_until_utc, kind, project, prompt, sources, device
         FROM schedule
         WHERE device=?1 AND state='pending' AND deliver_at_utc<=?2
         ORDER BY CASE trigger WHEN 'review' THEN 0 WHEN 'due' THEN 1 ELSE 2 END,
                  deliver_at_utc, trigger, target, occurrence",
    )?;
    let rows = stmt.query_map(params![device, now], |r| {
        let sources: String = r.get(13)?;
        Ok(ScheduledRow {
            key: ScheduleKey {
                trigger: r.get(0)?,
                target: r.get(1)?,
                evidence_revision: r.get(2)?,
                occurrence: r.get(3)?,
            },
            state: ScheduleState::Pending,
            local_date: r.get(5)?,
            date_precision: r.get(6)?,
            zone: r.get(7)?,
            deliver_at_utc: r.get(8)?,
            snooze_until_utc: r.get(9)?,
            kind: r.get(10)?,
            project: r.get(11)?,
            prompt: r.get(12)?,
            sources: serde_json::from_str(&sources).unwrap_or_default(),
            device: r.get(14)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn cancel_row(conn: &Connection, key: &ScheduleKey) -> Result<()> {
    conn.execute(
        "UPDATE schedule SET state='cancelled'
         WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4",
        params![
            key.trigger,
            key.target,
            key.evidence_revision,
            key.occurrence
        ],
    )?;
    Ok(())
}

fn decision_path(kb: &Kb) -> std::path::PathBuf {
    kb.pith_dir().join("discovery-decision.json")
}

fn save_decision(kb: &Kb, decision: &OwnerDecision) -> Result<()> {
    std::fs::create_dir_all(kb.pith_dir())?;
    std::fs::write(decision_path(kb), serde_json::to_vec_pretty(decision)?)?;
    Ok(())
}

fn load_decision(kb: &Kb) -> Result<Option<OwnerDecision>> {
    let path = decision_path(kb);
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&std::fs::read(path)?)?))
}

fn clear_decision(kb: &Kb) -> Result<()> {
    let path = decision_path(kb);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Pull the current in-app card after revalidating the claim.
pub fn current_card(
    kb: &Kb,
    clock: &dyn Clock,
    policy: &SchedulePolicy,
) -> Result<Option<FollowUpCard>> {
    let zone = policy.validate()?;
    let now = clock.now_utc();
    let local = now.with_timezone(&zone);
    let minute = (local.hour() * 60 + local.minute()) as u16;
    let today = local.date_naive();
    let quiet_now = quiet(minute, policy.quiet_start, policy.quiet_end);
    let _ = super::schedule(kb, clock, policy)?;
    if !super::sidecar_path(kb).exists() {
        return Ok(None);
    }

    if !super::sidecar_path(kb).starts_with(kb.pith_dir()) {
        return Ok(None);
    }

    let mut conn = open_conn(kb)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    // Final claim checks: current KB, settings epoch, selected device, occurrence,
    // dismissal, scope, revision, quiet window and daily cap.
    let epoch = settings_epoch(kb);
    let live = live_candidates(kb, today)?;
    if settings_epoch(kb) != epoch {
        tx.commit()?;
        return Ok(None);
    }
    let selected = selected_device(kb);
    let delivering = enabled(kb)
        && !paused(kb)
        && selected.as_deref() == Some(kb.device.as_str())
        && kb.root.join(".pith").exists();

    if let Some(shown) = today_shown_row(&*tx, &kb.device, &today.to_string())? {
        let current = matching_candidate(&shown, &live)
            .filter(|candidate| in_scope(kb, candidate))
            .filter(|_| shown.device == kb.device)
            .filter(|_| {
                shown.key.occurrence == shown.local_date || !shown.key.occurrence.is_empty()
            })
            .filter(|_| shown.state != ScheduleState::Dismissed)
            .filter(|_| {
                shown.key.evidence_revision.len() == 64 || !shown.key.evidence_revision.is_empty()
            });
        if delivering && current.is_some() {
            // Quiet hours hide an already-shown card without dismissing it or
            // consuming another day's slot. Re-display does not use show(),
            // which requires shown_today == 0.
            if quiet_now {
                tx.commit()?;
                return Ok(None);
            }
            let card = render_card(kb, &shown, current.unwrap())?;
            tx.commit()?;
            return Ok(Some(card));
        }
        cancel_row(&*tx, &shown.key)?;
        tx.commit()?;
        return Ok(None);
    }

    let already = shown_today(&*tx, &today.to_string())?;
    if !show(delivering, !live.is_empty(), quiet_now, already) {
        tx.commit()?;
        return Ok(None);
    }

    let pending = due_pending(&*tx, &kb.device, now.timestamp())?;
    for row in pending {
        if row.device != kb.device {
            continue;
        }
        if row.state == ScheduleState::Dismissed || row.state != ScheduleState::Pending {
            continue;
        }
        if row.key.occurrence.is_empty() {
            cancel_row(&*tx, &row.key)?;
            continue;
        }
        let Some(candidate) = matching_candidate(&row, &live) else {
            cancel_row(&*tx, &row.key)?;
            continue;
        };
        if candidate
            .sources
            .iter()
            .any(|id| summaries::is_summary_id(id))
        {
            cancel_row(&*tx, &row.key)?;
            continue;
        }
        if !in_scope(kb, candidate) {
            cancel_row(&*tx, &row.key)?;
            continue;
        }
        let current = evidence_revision(candidate) == row.key.evidence_revision
            && candidate.target == row.key.target;
        if !show(delivering, current, quiet_now, already) {
            continue;
        }
        if already >= DAILY_CAP {
            break;
        }
        tx.execute(
            "INSERT INTO day_counter(local_date, shown) VALUES (?1, 1)
             ON CONFLICT(local_date) DO UPDATE SET shown=shown+1",
            [today.to_string()],
        )?;
        tx.execute(
            "UPDATE schedule SET state='shown', snooze_until_utc=NULL
             WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4",
            params![
                row.key.trigger,
                row.key.target,
                row.key.evidence_revision,
                row.key.occurrence
            ],
        )?;
        let claimed = load_row(&*tx, &row.key)?.context("claimed card")?;
        let card = render_card(kb, &claimed, candidate)?;
        tx.commit()?;
        return Ok(Some(card));
    }

    tx.commit()?;
    Ok(None)
}

pub fn current_card_now(kb: &Kb) -> Result<Option<FollowUpCard>> {
    let policy = schedule_policy(kb)?;
    current_card(kb, &SystemClock, &policy)
}

fn parse_key(card_key: &str) -> Result<ScheduleKey> {
    let parts: Vec<&str> = card_key.splitn(4, '|').collect();
    if parts.len() != 4 {
        bail!("invalid card key");
    }
    Ok(ScheduleKey {
        trigger: parts[0].into(),
        target: parts[1].into(),
        evidence_revision: parts[2].into(),
        occurrence: parts[3].into(),
    })
}

pub fn dismiss_card(kb: &Kb, key: &str) -> Result<OwnerDecision> {
    let parsed = parse_key(key)?;
    if let Ok(row) =
        super::scheduled_rows(kb).map(|rows| rows.into_iter().find(|row| row.key == parsed))
    {
        if let Some(row) = row {
            if row.state != ScheduleState::Dismissed {
                super::dismiss(kb, &parsed)?;
            }
        }
    }
    let decision = OwnerDecision {
        kind: "dismiss".into(),
        target: parsed.target.clone(),
        key: Some(parsed),
        batch: None,
    };
    save_decision(kb, &decision)?;
    Ok(decision)
}

pub fn snooze_card(kb: &Kb, key: &str, until_utc: i64) -> Result<OwnerDecision> {
    let parsed = parse_key(key)?;
    super::snooze(kb, &parsed, until_utc)?;
    let decision = OwnerDecision {
        kind: "snooze".into(),
        target: parsed.target.clone(),
        key: Some(parsed),
        batch: None,
    };
    save_decision(kb, &decision)?;
    Ok(decision)
}

pub fn stop_suggesting(kb: &Kb, target: &str) -> Result<OwnerDecision> {
    super::stop_target(kb, target)?;
    let decision = OwnerDecision {
        kind: "stop".into(),
        target: target.to_owned(),
        key: None,
        batch: None,
    };
    save_decision(kb, &decision)?;
    Ok(decision)
}

pub fn undo_decision(kb: &Kb) -> Result<Option<OwnerDecision>> {
    let Some(decision) = load_decision(kb)? else {
        return Ok(None);
    };
    match decision.kind.as_str() {
        "dismiss" => {
            if let Some(key) = &decision.key {
                let _ = schedule::restore_dismissed(kb, key);
            }
        }
        "stop" => {
            super::resume_target(kb, &decision.target)?;
        }
        "snooze" => {
            if let Some(key) = &decision.key {
                let _ = schedule::restore_dismissed(kb, key);
            }
        }
        "exclude" => {
            if let Some(batch) = &decision.batch {
                let _ = crate::questions::undo_batch(
                    kb,
                    &crate::ids::BatchId::new(batch.clone()),
                    chrono::Local::now().fixed_offset(),
                );
            }
        }
        _ => {}
    }
    clear_decision(kb)?;
    Ok(Some(decision))
}

/// Confirm a scoped exclusion for a discovery card. Distinct from dismissing
/// one occurrence and from editing the underlying fact.
pub fn exclude_card(kb: &Kb, question_id: &str) -> Result<OwnerDecision> {
    let memory = Memory::load(kb)?;
    let question = crate::questions::grouped_questions(&memory.k, &memory.reg, &memory.st)
        .into_iter()
        .find(|question| question.id == question_id)
        .context("that discovery question is gone")?;
    let link = question
        .link
        .context("discovery exclusion needs a grouped match")?;
    let batch = crate::feedback::decide(
        kb,
        &crate::feedback::DecisionRequest {
            expected_revision: link.revision.clone(),
            candidate_ids: link.candidate_ids.clone(),
            reject: link.candidate_ids.clone(),
            exclude: true,
            ..Default::default()
        },
        chrono::Local::now().fixed_offset(),
    )?;
    let _ = cancel_stale(kb);
    let decision = OwnerDecision {
        kind: "exclude".into(),
        target: question_id.to_owned(),
        key: None,
        batch: Some(batch.to_string()),
    };
    save_decision(kb, &decision)?;
    Ok(decision)
}

pub fn open_source(kb: &Kb, source_id: &str) -> Result<String> {
    if summaries::is_summary_id(source_id) {
        bail!("summaries are not discovery sources");
    }
    let memory = Memory::load(kb)?;
    let note = library::note_id_for_cite(source_id, &memory.st, &memory.k, &[])?;
    Ok(note.to_string())
}

/// Cancel queued cards whose evidence, consent or device is no longer current.
pub fn cancel_stale(kb: &Kb) -> Result<usize> {
    if !super::sidecar_path(kb).exists() {
        return Ok(0);
    }
    if !enabled(kb) || paused(kb) {
        return schedule::cancel_open_rows(kb, !enabled(kb));
    }
    let policy = schedule_policy(kb)?;
    let _ = super::schedule(kb, &SystemClock, &policy)?;
    Ok(0)
}

pub fn after_knowledge_change(kb: &Kb) -> Result<()> {
    cancel_stale(kb)?;
    Ok(())
}

/// Consent withdrawal, KB switch and process shutdown drop queued delivery.
pub fn shutdown(kb: &Kb) -> Result<()> {
    let _ = schedule::cancel_open_rows(kb, false);
    Ok(())
}
