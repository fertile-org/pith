//! Deterministic per-device discovery scheduling.
//!
//! Clock and named timezone are injected. Date precision and zone stay separate
//! from UTC delivery instants. This module records pending rows only; it never
//! shows a card or requests operating-system permission.

use super::{candidates, enabled, Candidate, CandidateKind};
use crate::kb::Kb;
use crate::memory::Memory;
use crate::records::When;
use crate::summaries;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, LocalResult, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SIDECAR: &str = "discovery.sqlite";
const DAILY_CAP: u32 = 1;
const SCHEMA: &str = "
CREATE TABLE schedule(
  trigger TEXT NOT NULL,
  target TEXT NOT NULL,
  evidence_revision TEXT NOT NULL,
  occurrence TEXT NOT NULL,
  state TEXT NOT NULL,
  local_date TEXT NOT NULL,
  date_precision TEXT NOT NULL,
  zone TEXT NOT NULL,
  deliver_at_utc INTEGER NOT NULL,
  snooze_until_utc INTEGER,
  kind TEXT NOT NULL,
  project TEXT,
  prompt TEXT NOT NULL,
  sources TEXT NOT NULL,
  device TEXT NOT NULL,
  PRIMARY KEY (trigger, target, evidence_revision, occurrence)
);
CREATE TABLE day_counter(
  local_date TEXT PRIMARY KEY,
  shown INTEGER NOT NULL
);
CREATE TABLE meta(
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
";

pub(crate) fn quiet(minute: u16, start: u16, end: u16) -> bool {
    if start <= end {
        start <= minute && minute < end
    } else {
        minute >= start || minute < end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_overnight() {
        assert!(quiet(23 * 60, 22 * 60, 8 * 60));
        assert!(quiet(7 * 60, 22 * 60, 8 * 60));
        assert!(!quiet(8 * 60, 22 * 60, 8 * 60));
        assert!(!quiet(12 * 60, 0, 0));
    }

    #[test]
    fn rejects_invalid_minutes_and_unknown_zones() {
        assert!(validate_minute(1440).is_err());
        assert!(parse_zone("Not/AZone").is_err());
        assert!(parse_zone("UTC").is_ok());
        assert!(parse_zone("America/New_York").is_ok());
    }

    #[test]
    fn dst_gap_skips_forward_and_fold_picks_first() {
        let zone = parse_zone("America/New_York").unwrap();
        let gap = resolve_local(zone, "2026-03-08".parse().unwrap(), 2 * 60 + 30).unwrap();
        let local = gap.with_timezone(&zone);
        assert_eq!(local.hour(), 3);
        assert_eq!(local.minute(), 0);

        let fold = resolve_local(zone, "2026-11-01".parse().unwrap(), 1 * 60 + 30).unwrap();
        let first = zone
            .from_local_datetime(
                &"2026-11-01"
                    .parse::<NaiveDate>()
                    .unwrap()
                    .and_hms_opt(1, 30, 0)
                    .unwrap(),
            )
            .earliest()
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(fold, first);
    }

    #[test]
    fn leap_day_and_midnight_resolve() {
        let zone = parse_zone("UTC").unwrap();
        let leap = resolve_local(zone, "2028-02-29".parse().unwrap(), 0).unwrap();
        assert_eq!(leap, Utc.with_ymd_and_hms(2028, 2, 29, 0, 0, 0).unwrap());
        let midnight = resolve_local(zone, "2027-01-01".parse().unwrap(), 0).unwrap();
        assert_eq!(midnight, Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap());
    }
}

/// Injected clock. Tests use [`FakeClock`]; production uses [`SystemClock`].
pub trait Clock: Send + Sync {
    fn now_utc(&self) -> DateTime<Utc>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Debug)]
pub struct FakeClock {
    now: Mutex<DateTime<Utc>>,
}

impl FakeClock {
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }

    pub fn set(&self, now: DateTime<Utc>) {
        *self.now.lock().expect("fake clock") = now;
    }

    pub fn advance(&self, delta: Duration) {
        let mut now = self.now.lock().expect("fake clock");
        *now += delta;
    }
}

impl Clock for FakeClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.now.lock().expect("fake clock")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulePolicy {
    pub zone: String,
    pub quiet_start: u16,
    pub quiet_end: u16,
    pub deliver_minute: u16,
    pub day_first: bool,
}

impl Default for SchedulePolicy {
    fn default() -> Self {
        Self {
            zone: "UTC".into(),
            quiet_start: 22 * 60,
            quiet_end: 8 * 60,
            deliver_minute: 9 * 60,
            day_first: true,
        }
    }
}

impl SchedulePolicy {
    pub fn validate(&self) -> Result<Tz> {
        validate_minute(self.quiet_start)?;
        validate_minute(self.quiet_end)?;
        validate_minute(self.deliver_minute)?;
        parse_zone(&self.zone)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    Pending,
    Shown,
    Snoozed,
    Dismissed,
    Cancelled,
}

impl ScheduleState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Shown => "shown",
            Self::Snoozed => "snoozed",
            Self::Dismissed => "dismissed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "shown" => Some(Self::Shown),
            "snoozed" => Some(Self::Snoozed),
            "dismissed" => Some(Self::Dismissed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleKey {
    pub trigger: String,
    pub target: String,
    pub evidence_revision: String,
    pub occurrence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledRow {
    pub key: ScheduleKey,
    pub state: ScheduleState,
    pub local_date: String,
    pub date_precision: String,
    pub zone: String,
    pub deliver_at_utc: i64,
    pub snooze_until_utc: Option<i64>,
    pub kind: String,
    pub project: Option<String>,
    pub prompt: String,
    pub sources: Vec<String>,
    pub device: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleReport {
    pub pending: Vec<ScheduledRow>,
    pub cancelled: usize,
    pub coalesced: usize,
    pub skipped_expired: usize,
}

pub fn sidecar_path(kb: &Kb) -> PathBuf {
    kb.pith_dir().join(SIDECAR)
}

fn validate_minute(minute: u16) -> Result<()> {
    if minute >= 24 * 60 {
        bail!("invalid minute {minute}");
    }
    Ok(())
}

fn parse_zone(name: &str) -> Result<Tz> {
    name.parse::<Tz>()
        .map_err(|_| anyhow::anyhow!("unknown zone {name}"))
}

fn resolve_local(zone: Tz, date: NaiveDate, minute: u16) -> Result<DateTime<Utc>> {
    validate_minute(minute)?;
    let mut day = date;
    let mut cursor = minute;
    for _ in 0..(48 * 60) {
        let hour = (cursor / 60) as u32;
        let min = (cursor % 60) as u32;
        let naive = day
            .and_hms_opt(hour, min, 0)
            .context("local time components")?;
        match zone.from_local_datetime(&naive) {
            LocalResult::Single(dt) => return Ok(dt.with_timezone(&Utc)),
            LocalResult::Ambiguous(first, _) => return Ok(first.with_timezone(&Utc)),
            LocalResult::None => {
                cursor += 1;
                if cursor >= 24 * 60 {
                    cursor = 0;
                    day = day.succ_opt().context("next local day")?;
                }
            }
        }
    }
    bail!("could not resolve local time in {}", zone.name())
}

fn local_now(zone: Tz, now: DateTime<Utc>) -> DateTime<Tz> {
    now.with_timezone(&zone)
}

fn minute_of(local: DateTime<Tz>) -> u16 {
    (local.hour() * 60 + local.minute()) as u16
}

struct Store {
    conn: Connection,
}

impl Store {
    fn open(kb: &Kb) -> Result<Self> {
        std::fs::create_dir_all(kb.pith_dir())?;
        Self::open_at(&sidecar_path(kb))
    }

    fn open_at(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let exists: bool = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schedule'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !exists {
            conn.execute_batch(SCHEMA)
                .context("creating discovery schema")?;
        }
        Ok(Self { conn })
    }

    fn set_meta(tx: &Transaction<'_>, key: &str, value: &str) -> Result<()> {
        tx.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}

fn row_from_sql(r: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledRow> {
    let sources: String = r.get(13)?;
    Ok(ScheduledRow {
        key: ScheduleKey {
            trigger: r.get(0)?,
            target: r.get(1)?,
            evidence_revision: r.get(2)?,
            occurrence: r.get(3)?,
        },
        state: ScheduleState::parse(&r.get::<_, String>(4)?).unwrap_or(ScheduleState::Cancelled),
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
}

const SELECT_ROW: &str = "SELECT trigger, target, evidence_revision, occurrence, state, local_date,
        date_precision, zone, deliver_at_utc, snooze_until_utc, kind, project, prompt, sources, device
     FROM schedule";

pub fn scheduled_rows(kb: &Kb) -> Result<Vec<ScheduledRow>> {
    if !sidecar_path(kb).exists() {
        return Ok(Vec::new());
    }
    let store = Store::open(kb)?;
    let mut stmt = store.conn.prepare(&format!(
        "{SELECT_ROW} ORDER BY local_date, trigger, target, occurrence"
    ))?;
    let rows = stmt.query_map([], row_from_sql)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn shown_on(kb: &Kb, local_date: &str) -> Result<u32> {
    if !sidecar_path(kb).exists() {
        return Ok(0);
    }
    let store = Store::open(kb)?;
    Ok(store
        .conn
        .query_row(
            "SELECT shown FROM day_counter WHERE local_date=?1",
            [local_date],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0) as u32)
}

fn allowed_transition(from: ScheduleState, to: ScheduleState) -> bool {
    matches!(
        (from, to),
        (ScheduleState::Pending, ScheduleState::Shown)
            | (ScheduleState::Pending, ScheduleState::Snoozed)
            | (ScheduleState::Pending, ScheduleState::Dismissed)
            | (ScheduleState::Pending, ScheduleState::Cancelled)
            | (ScheduleState::Shown, ScheduleState::Dismissed)
            | (ScheduleState::Shown, ScheduleState::Cancelled)
            | (ScheduleState::Shown, ScheduleState::Snoozed)
            | (ScheduleState::Snoozed, ScheduleState::Pending)
            | (ScheduleState::Snoozed, ScheduleState::Dismissed)
            | (ScheduleState::Snoozed, ScheduleState::Cancelled)
            | (ScheduleState::Snoozed, ScheduleState::Shown)
    )
}

pub fn transition(
    kb: &Kb,
    key: &ScheduleKey,
    to: ScheduleState,
    snooze_until_utc: Option<i64>,
) -> Result<ScheduledRow> {
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = load_key(&tx, key)?.context("unknown schedule row")?;
    if current.device != kb.device {
        bail!("schedule row belongs to another device");
    }
    if !allowed_transition(current.state, to) {
        bail!(
            "invalid transition {} -> {}",
            current.state.as_str(),
            to.as_str()
        );
    }
    if to == ScheduleState::Shown && current.state != ScheduleState::Shown {
        let shown = tx
            .query_row(
                "SELECT shown FROM day_counter WHERE local_date=?1",
                [&current.local_date],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0) as u32;
        if shown >= DAILY_CAP {
            bail!("local-day cap reached");
        }
        tx.execute(
            "INSERT INTO day_counter(local_date, shown) VALUES (?1, 1)
             ON CONFLICT(local_date) DO UPDATE SET shown=shown+1",
            [&current.local_date],
        )?;
    }
    if current.state == ScheduleState::Shown && to == ScheduleState::Snoozed {
        tx.execute(
            "UPDATE day_counter SET shown=CASE WHEN shown>0 THEN shown-1 ELSE 0 END
             WHERE local_date=?1",
            [&current.local_date],
        )?;
    }
    tx.execute(
        "UPDATE schedule SET state=?1, snooze_until_utc=?2
         WHERE trigger=?3 AND target=?4 AND evidence_revision=?5 AND occurrence=?6",
        params![
            to.as_str(),
            snooze_until_utc,
            key.trigger,
            key.target,
            key.evidence_revision,
            key.occurrence
        ],
    )?;
    let updated = load_key(&tx, key)?.context("updated schedule row")?;
    tx.commit()?;
    Ok(updated)
}

fn load_key(tx: &Transaction<'_>, key: &ScheduleKey) -> Result<Option<ScheduledRow>> {
    Ok(tx
        .query_row(
            &format!(
                "{SELECT_ROW} WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4"
            ),
            params![
                key.trigger,
                key.target,
                key.evidence_revision,
                key.occurrence
            ],
            row_from_sql,
        )
        .optional()?)
}

pub fn dismiss(kb: &Kb, key: &ScheduleKey) -> Result<ScheduledRow> {
    transition(kb, key, ScheduleState::Dismissed, None)
}

pub fn snooze(kb: &Kb, key: &ScheduleKey, until_utc: i64) -> Result<ScheduledRow> {
    transition(kb, key, ScheduleState::Snoozed, Some(until_utc))
}

pub fn mark_shown(kb: &Kb, key: &ScheduleKey) -> Result<ScheduledRow> {
    transition(kb, key, ScheduleState::Shown, None)
}

/// Explicit reschedule after dismissal. Identical evidence stays dismissed until this call.
pub fn reschedule(
    kb: &Kb,
    key: &ScheduleKey,
    clock: &dyn Clock,
    policy: &SchedulePolicy,
) -> Result<ScheduledRow> {
    let zone = policy.validate()?;
    let now = clock.now_utc();
    let local = local_now(zone, now);
    let local_date = local.date_naive();
    let deliver = next_delivery(zone, policy, now)?;
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = load_key(&tx, key)?.context("unknown schedule row")?;
    if current.state != ScheduleState::Dismissed && current.state != ScheduleState::Cancelled {
        bail!("only dismissed or cancelled rows can be rescheduled");
    }
    let occurrence = format!("{}#reschedule", local_date);
    tx.execute(
        "INSERT INTO schedule(trigger, target, evidence_revision, occurrence, state, local_date,
            date_precision, zone, deliver_at_utc, snooze_until_utc, kind, project, prompt, sources, device)
         VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(trigger, target, evidence_revision, occurrence) DO UPDATE SET
            state='pending', local_date=excluded.local_date, date_precision=excluded.date_precision,
            zone=excluded.zone, deliver_at_utc=excluded.deliver_at_utc, snooze_until_utc=NULL,
            device=excluded.device",
        params![
            key.trigger,
            key.target,
            key.evidence_revision,
            occurrence,
            local_date.to_string(),
            current.date_precision,
            policy.zone,
            deliver.timestamp(),
            current.kind,
            current.project,
            current.prompt,
            serde_json::to_string(&current.sources)?,
            kb.device
        ],
    )?;
    let new_key = ScheduleKey {
        trigger: key.trigger.clone(),
        target: key.target.clone(),
        evidence_revision: key.evidence_revision.clone(),
        occurrence,
    };
    let row = load_key(&tx, &new_key)?.context("rescheduled row")?;
    tx.commit()?;
    Ok(row)
}

fn next_delivery(zone: Tz, policy: &SchedulePolicy, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let local = local_now(zone, now);
    let today = local.date_naive();
    let minute = minute_of(local);
    let mut target_minute = policy.deliver_minute;
    if quiet(target_minute, policy.quiet_start, policy.quiet_end) {
        target_minute = policy.quiet_end;
        if policy.quiet_start == policy.quiet_end {
            target_minute = policy.deliver_minute;
        }
    }
    if quiet(minute, policy.quiet_start, policy.quiet_end) {
        let end = if policy.quiet_start == policy.quiet_end {
            minute
        } else {
            policy.quiet_end
        };
        if minute >= policy.quiet_start && policy.quiet_start > policy.quiet_end {
            let tomorrow = today.succ_opt().context("next local day")?;
            return resolve_local(zone, tomorrow, end);
        }
        return resolve_local(zone, today, end);
    }
    if minute < target_minute {
        return resolve_local(zone, today, target_minute);
    }
    // Missed today's window: coalesce to now rather than emitting a backlog.
    Ok(now)
}

fn delivery_on_day(zone: Tz, policy: &SchedulePolicy, day: NaiveDate) -> Result<DateTime<Utc>> {
    let mut target_day = day;
    let mut target_minute = policy.deliver_minute;
    if policy.quiet_start != policy.quiet_end
        && quiet(target_minute, policy.quiet_start, policy.quiet_end)
    {
        target_minute = policy.quiet_end;
        if policy.quiet_start > policy.quiet_end && policy.deliver_minute >= policy.quiet_start {
            target_day = day.succ_opt().context("next local day")?;
        }
    }
    resolve_local(zone, target_day, target_minute)
}

pub(crate) fn evidence_revision(candidate: &Candidate) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{:?}", candidate.kind).as_bytes());
    hasher.update([0xff]);
    hasher.update(candidate.target.as_bytes());
    hasher.update([0xff]);
    hasher.update(candidate.prompt.as_bytes());
    hasher.update([0xff]);
    hasher.update(candidate.project.as_deref().unwrap_or("").as_bytes());
    hasher.update([0xff]);
    for source in &candidate.sources {
        hasher.update(source.as_bytes());
        hasher.update([0xfe]);
    }
    hex::encode(hasher.finalize())
}

fn trigger_of(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Discovery => "discovery",
        CandidateKind::Due => "due",
        CandidateKind::Review => "review",
    }
}

fn meadow_blocked(candidate: &Candidate) -> bool {
    let project = candidate.project.as_deref();
    if project != Some("project/harbor") {
        return false;
    }
    let folded = crate::text::fold(&candidate.prompt);
    if folded.contains("meadow") {
        return true;
    }
    candidate.sources.iter().any(|id| {
        let folded = crate::text::fold(id);
        folded.contains("meadow") || summaries::is_summary_id(id)
    })
}

fn event_precision(memory: &Memory, target: &str) -> (Option<NaiveDate>, &'static str) {
    let Some(assertion) = memory
        .k
        .assertions
        .iter()
        .find(|assertion| assertion.id.as_str() == target)
    else {
        return (None, "day");
    };
    match &assertion.body {
        crate::assertions::AssertionBody::Event { when, fact, .. } => {
            if let Some(when) = when {
                return match when {
                    When::Day(day) => (Some(*day), "day"),
                    When::Range { from, .. } => (Some(*from), "range"),
                };
            }
            if let Some(stored) = memory.st.facts.get(fact) {
                if let Some(when) = &stored.when {
                    return match when {
                        When::Day(day) => (Some(*day), "day"),
                        When::Range { from, .. } => (Some(*from), "range"),
                    };
                }
            }
            (None, "day")
        }
        _ => (None, "day"),
    }
}

fn cancel_pending(tx: &Transaction<'_>, device: &str) -> Result<usize> {
    Ok(tx.execute(
        "UPDATE schedule SET state='cancelled'
         WHERE device=?1 AND state IN ('pending','snoozed')",
        [device],
    )?)
}

/// Cancel queued delivery for this device. `include_shown` also hides a card
/// that was already claimed for today.
pub fn cancel_open_rows(kb: &Kb, include_shown: bool) -> Result<usize> {
    if !sidecar_path(kb).exists() {
        return Ok(0);
    }
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let sql = if include_shown {
        "UPDATE schedule SET state='cancelled'
         WHERE device=?1 AND state IN ('pending','snoozed','shown')"
    } else {
        "UPDATE schedule SET state='cancelled'
         WHERE device=?1 AND state IN ('pending','snoozed')"
    };
    let n = tx.execute(sql, [&kb.device])?;
    tx.commit()?;
    Ok(n)
}

pub(crate) fn cancel_target(kb: &Kb, target: &str) -> Result<usize> {
    if !sidecar_path(kb).exists() {
        return Ok(0);
    }
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let n = tx.execute(
        "UPDATE schedule SET state='cancelled'
         WHERE device=?1 AND target=?2 AND state IN ('pending','snoozed','shown')",
        params![&kb.device, target],
    )?;
    tx.commit()?;
    Ok(n)
}

pub(crate) fn restore_dismissed(kb: &Kb, key: &ScheduleKey) -> Result<ScheduledRow> {
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = load_key(&tx, key)?.context("unknown schedule row")?;
    if current.device != kb.device {
        bail!("schedule row belongs to another device");
    }
    if current.state != ScheduleState::Dismissed
        && current.state != ScheduleState::Shown
        && current.state != ScheduleState::Snoozed
    {
        bail!("only a dismissed, shown or snoozed occurrence can be restored");
    }
    let shown = tx
        .query_row(
            "SELECT shown FROM day_counter WHERE local_date=?1",
            [&current.local_date],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0);
    let next = if shown > 0 { "shown" } else { "pending" };
    if next == "shown" && current.state != ScheduleState::Shown {
        // Restoring a dismissed card that already counted toward today keeps the cap.
    } else if next == "pending" && current.state == ScheduleState::Shown {
        tx.execute(
            "UPDATE day_counter SET shown=CASE WHEN shown>0 THEN shown-1 ELSE 0 END
             WHERE local_date=?1",
            [&current.local_date],
        )?;
    }
    tx.execute(
        "UPDATE schedule SET state=?1, snooze_until_utc=NULL
         WHERE trigger=?2 AND target=?3 AND evidence_revision=?4 AND occurrence=?5",
        params![
            next,
            key.trigger,
            key.target,
            key.evidence_revision,
            key.occurrence
        ],
    )?;
    let updated = load_key(&tx, key)?.context("restored schedule row")?;
    tx.commit()?;
    Ok(updated)
}

/// Persist bounded scheduling state for the current device. Never shows a card.
pub fn schedule(kb: &Kb, clock: &dyn Clock, policy: &SchedulePolicy) -> Result<ScheduleReport> {
    let zone = policy.validate()?;
    let now = clock.now_utc();
    let local = local_now(zone, now);
    let today = local.date_naive();
    let mut report = ScheduleReport::default();

    if !enabled(kb) {
        if sidecar_path(kb).exists() {
            let mut store = Store::open(kb)?;
            let tx = store
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            report.cancelled = cancel_pending(&tx, &kb.device)?;
            Store::set_meta(&tx, "device", &kb.device)?;
            tx.commit()?;
        }
        return Ok(report);
    }

    let found = candidates(kb, today)?;
    let memory = Memory::load(kb)?;
    let mut wanted = Vec::new();
    for candidate in found
        .deadlines
        .iter()
        .chain(found.reviews.iter())
        .chain(found.discoveries.iter())
    {
        if meadow_blocked(candidate) {
            continue;
        }
        if candidate
            .sources
            .iter()
            .any(|id| summaries::is_summary_id(id))
        {
            continue;
        }
        wanted.push(candidate.clone());
    }

    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;

    let previous_device = tx
        .query_row("SELECT value FROM meta WHERE key='device'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?;
    if let Some(previous) = previous_device {
        if previous != kb.device {
            // Local sidecar only. Do not treat another device's rows as a delivery promise.
            tx.execute(
                "UPDATE schedule SET state='cancelled' WHERE device=?1 AND state IN ('pending','snoozed','shown')",
                [&previous],
            )?;
        }
    }
    Store::set_meta(&tx, "device", &kb.device)?;

    let previous_zone = tx
        .query_row("SELECT value FROM meta WHERE key='zone'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?;
    let zone_changed = previous_zone.as_deref() != Some(policy.zone.as_str());
    Store::set_meta(&tx, "zone", &policy.zone)?;
    Store::set_meta(&tx, "day_first", if policy.day_first { "1" } else { "0" })?;
    Store::set_meta(&tx, "last_run_utc", &now.timestamp().to_string())?;

    let mut stmt = tx.prepare(&format!("{SELECT_ROW} WHERE device=?1"))?;
    let existing = stmt
        .query_map([&kb.device], row_from_sql)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let live: std::collections::BTreeSet<(String, String, String)> = wanted
        .iter()
        .map(|candidate| {
            (
                trigger_of(candidate.kind).to_string(),
                candidate.target.clone(),
                evidence_revision(candidate),
            )
        })
        .collect();

    for row in &existing {
        let key = (
            row.key.trigger.clone(),
            row.key.target.clone(),
            row.key.evidence_revision.clone(),
        );
        let current = live.contains(&key);
        if !current
            && matches!(
                row.state,
                ScheduleState::Pending | ScheduleState::Snoozed | ScheduleState::Shown
            )
        {
            tx.execute(
                "UPDATE schedule SET state='cancelled'
                 WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4",
                params![
                    row.key.trigger,
                    row.key.target,
                    row.key.evidence_revision,
                    row.key.occurrence
                ],
            )?;
            report.skipped_expired += 1;
            continue;
        }
        if row.state == ScheduleState::Snoozed {
            if let Some(until) = row.snooze_until_utc {
                if until <= now.timestamp() && current {
                    tx.execute(
                        "UPDATE schedule SET state='pending', snooze_until_utc=NULL
                         WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4",
                        params![
                            row.key.trigger,
                            row.key.target,
                            row.key.evidence_revision,
                            row.key.occurrence
                        ],
                    )?;
                }
            }
        }
        let row_day: NaiveDate = row.local_date.parse().unwrap_or(today);
        if row.state == ScheduleState::Pending && row_day < today {
            tx.execute(
                "UPDATE schedule SET state='cancelled'
                 WHERE trigger=?1 AND target=?2 AND evidence_revision=?3 AND occurrence=?4",
                params![
                    row.key.trigger,
                    row.key.target,
                    row.key.evidence_revision,
                    row.key.occurrence
                ],
            )?;
            report.coalesced += 1;
            continue;
        }
        if current && matches!(row.state, ScheduleState::Pending | ScheduleState::Snoozed) {
            let minute = minute_of(local_now(zone, now));
            let deliver = if row_day > today
                || (zone_changed && !quiet(minute, policy.quiet_start, policy.quiet_end))
            {
                delivery_on_day(zone, policy, row_day.max(today))?
            } else {
                next_delivery(zone, policy, now)?
            };
            tx.execute(
                "UPDATE schedule SET zone=?1, deliver_at_utc=?2
                 WHERE trigger=?3 AND target=?4 AND evidence_revision=?5 AND occurrence=?6",
                params![
                    policy.zone,
                    deliver.timestamp(),
                    row.key.trigger,
                    row.key.target,
                    row.key.evidence_revision,
                    row.key.occurrence
                ],
            )?;
        }
    }

    let deliver = next_delivery(zone, policy, now)?;
    for candidate in &wanted {
        let trigger = trigger_of(candidate.kind);
        let revision = evidence_revision(candidate);
        let dismissed = existing.iter().any(|row| {
            row.key.trigger == trigger
                && row.key.target == candidate.target
                && row.key.evidence_revision == revision
                && row.state == ScheduleState::Dismissed
        });
        if dismissed {
            continue;
        }
        let already_today = existing.iter().any(|row| {
            row.key.trigger == trigger
                && row.key.target == candidate.target
                && row.key.evidence_revision == revision
                && row.local_date == today.to_string()
                && matches!(
                    row.state,
                    ScheduleState::Pending
                        | ScheduleState::Shown
                        | ScheduleState::Snoozed
                        | ScheduleState::Dismissed
                )
        });
        if already_today {
            continue;
        }
        let (event_day, precision) = event_precision(&memory, &candidate.target);
        if candidate.kind == CandidateKind::Due {
            if let Some(day) = event_day {
                if day > today {
                    let occurrence = day.to_string();
                    let future = resolve_local(zone, day, policy.deliver_minute)?;
                    insert_pending(
                        &tx,
                        kb,
                        candidate,
                        trigger,
                        &revision,
                        &occurrence,
                        &occurrence,
                        precision,
                        policy,
                        future.timestamp(),
                    )?;
                    continue;
                }
            }
        }
        if candidate.kind == CandidateKind::Review {
            if let Some(day) = event_day {
                // A planned date is stored as day precision and never treated as a deadline.
                let _ = day;
            }
        }
        insert_pending(
            &tx,
            kb,
            candidate,
            trigger,
            &revision,
            &today.to_string(),
            &today.to_string(),
            precision,
            policy,
            deliver.timestamp(),
        )?;
    }

    tx.commit()?;
    report.pending = scheduled_rows(kb)?
        .into_iter()
        .filter(|row| row.state == ScheduleState::Pending && row.device == kb.device)
        .collect();
    Ok(report)
}

fn insert_pending(
    tx: &Transaction<'_>,
    kb: &Kb,
    candidate: &Candidate,
    trigger: &str,
    revision: &str,
    occurrence: &str,
    local_date: &str,
    precision: &str,
    policy: &SchedulePolicy,
    deliver_at_utc: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO schedule(trigger, target, evidence_revision, occurrence, state, local_date,
            date_precision, zone, deliver_at_utc, snooze_until_utc, kind, project, prompt, sources, device)
         VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(trigger, target, evidence_revision, occurrence) DO UPDATE SET
            state=CASE WHEN schedule.state IN ('dismissed','shown') THEN schedule.state ELSE 'pending' END,
            local_date=excluded.local_date,
            date_precision=excluded.date_precision,
            zone=excluded.zone,
            deliver_at_utc=CASE WHEN schedule.state IN ('dismissed','shown') THEN schedule.deliver_at_utc ELSE excluded.deliver_at_utc END,
            prompt=excluded.prompt,
            sources=excluded.sources,
            device=excluded.device",
        params![
            trigger,
            candidate.target,
            revision,
            occurrence,
            local_date,
            precision,
            policy.zone,
            deliver_at_utc,
            trigger,
            candidate.project,
            candidate.prompt,
            serde_json::to_string(&candidate.sources)?,
            kb.device
        ],
    )?;
    Ok(())
}

/// Recompute pending UTC instants after a timezone edit.
pub fn recompute_timezone(
    kb: &Kb,
    clock: &dyn Clock,
    policy: &SchedulePolicy,
) -> Result<ScheduleReport> {
    schedule(kb, clock, policy)
}

/// Background drain hook. Failures stay inside discovery; capture and Ask stay usable.
pub fn drain(kb: &Kb) -> Result<usize> {
    if !enabled(kb) {
        return Ok(0);
    }
    let policy = super::schedule_policy(kb)?;
    let report = schedule(kb, &SystemClock, &policy)?;
    Ok(report.pending.len())
}
