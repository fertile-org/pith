//! Device-local background jobs. Capture and lexical search stay usable if this queue is missing.

use crate::kb::Kb;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// A late job may publish only when revision and generation still match.
pub(crate) fn publishable(job: (&str, &str), current: Option<(&str, &str)>) -> bool {
    Some(job) == current
}

#[cfg(test)]
#[test]
fn late_job_cannot_publish() {
    assert!(!publishable(("old", "v1"), Some(("new", "v1"))));
    assert!(!publishable(("old", "v1"), None));
    assert!(publishable(("r", "v2"), Some(("r", "v2"))));
}

pub const KIND_FILING: &str = "filing";
pub const KIND_STATE: &str = "state";
pub const KIND_EMBED: &str = "embed";
pub const KIND_SUMMARY: &str = "summary";
pub const KIND_MAINTENANCE: &str = "maintenance";
pub const KIND_DISCOVERY: &str = "discovery";

const LEASE_SECS: i64 = 30;
const BACKOFF_CAP_SECS: i64 = 300;
const SCHEMA: &str = "
CREATE TABLE jobs(
  kind TEXT NOT NULL,
  object_id TEXT NOT NULL,
  revision TEXT NOT NULL,
  generation TEXT NOT NULL,
  state TEXT NOT NULL,
  lease_until INTEGER,
  attempts INTEGER NOT NULL,
  next_run INTEGER NOT NULL,
  PRIMARY KEY (kind, object_id, revision, generation)
);
CREATE TABLE published(
  object_id TEXT NOT NULL,
  generation TEXT NOT NULL,
  revision TEXT NOT NULL,
  PRIMARY KEY (object_id, generation)
);
CREATE TABLE meta(
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub kind: String,
    pub object_id: String,
    pub revision: String,
    pub generation: String,
    pub state: String,
    pub lease_until: Option<i64>,
    pub attempts: i64,
    pub next_run: i64,
}

pub fn jobs_path(kb: &Kb) -> PathBuf {
    kb.pith_dir().join("jobs.sqlite")
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn backoff_secs(attempts: i64) -> i64 {
    let shift = attempts.clamp(0, 16) as u32;
    (1i64 << shift).min(BACKOFF_CAP_SECS)
}

fn kind_rank(kind: &str) -> i64 {
    match kind {
        KIND_FILING | KIND_STATE => 0,
        KIND_EMBED => 1,
        KIND_SUMMARY => 2,
        KIND_DISCOVERY => 3,
        _ => 4,
    }
}

pub struct Jobs {
    conn: Connection,
    path: PathBuf,
}

impl Jobs {
    pub fn open(kb: &Kb) -> Result<Self> {
        std::fs::create_dir_all(kb.pith_dir())?;
        Self::open_at(&jobs_path(kb))
    }

    pub fn open_at(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let exists: bool = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='jobs'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !exists {
            conn.execute_batch(SCHEMA).context("creating jobs schema")?;
        }
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn closed(&self) -> Result<bool> {
        Ok(self.meta("closed")?.as_deref() == Some("1"))
    }

    pub fn set_closed(&self, closed: bool) -> Result<()> {
        self.set_meta("closed", if closed { "1" } else { "0" })
    }

    pub fn active_generation(&self) -> Result<String> {
        Ok(self
            .meta("active_generation")?
            .unwrap_or_else(crate::semantic::default_generation))
    }

    pub fn set_active_generation(&self, generation: &str) -> Result<()> {
        self.set_meta("active_generation", generation)
    }

    pub fn enqueue(
        &self,
        kind: &str,
        object_id: &str,
        revision: &str,
        generation: &str,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO jobs(kind, object_id, revision, generation, state, lease_until, attempts, next_run)
             VALUES (?1, ?2, ?3, ?4, 'pending', NULL, 0, ?5)
             ON CONFLICT(kind, object_id, revision, generation) DO UPDATE SET
               state=CASE WHEN jobs.state='done' THEN jobs.state ELSE 'pending' END,
               next_run=CASE WHEN jobs.state='done' THEN jobs.next_run ELSE MIN(jobs.next_run, excluded.next_run) END",
            params![kind, object_id, revision, generation, now],
        )?;
        Ok(())
    }

    pub fn expire_leases(&self, now: i64) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE jobs SET state='pending', lease_until=NULL
             WHERE state='leased' AND lease_until IS NOT NULL AND lease_until < ?1",
            [now],
        )?;
        Ok(n)
    }

    /// Claim one ready job under an immediate transaction with a bounded lease.
    pub fn claim_one(&mut self, now: i64) -> Result<Option<Job>> {
        self.claim_kinds(now, &[])
    }

    /// Claim one ready job, optionally restricted to the given kinds.
    /// An empty `kinds` list keeps the original filing/state preference order.
    pub fn claim_kinds(&mut self, now: i64, kinds: &[&str]) -> Result<Option<Job>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE jobs SET state='pending', lease_until=NULL
             WHERE state='leased' AND lease_until IS NOT NULL AND lease_until < ?1",
            [now],
        )?;
        let kind_filter = if kinds.is_empty() {
            String::new()
        } else {
            let listed = kinds
                .iter()
                .map(|kind| format!("'{}'", kind.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(",");
            format!(" AND kind IN ({listed})")
        };
        let sql = format!(
            "SELECT kind, object_id, revision, generation, state, lease_until, attempts, next_run
             FROM jobs
             WHERE state='pending' AND next_run <= ?1{kind_filter}
             ORDER BY CASE kind
               WHEN 'filing' THEN 0
               WHEN 'state' THEN 0
               WHEN 'embed' THEN 1
               WHEN 'summary' THEN 2
               WHEN 'discovery' THEN 3
               ELSE 4 END,
               next_run, kind, object_id, revision, generation
             LIMIT 1"
        );
        let mut stmt = tx.prepare(&sql)?;
        let job = stmt
            .query_row([now], |r| {
                Ok(Job {
                    kind: r.get(0)?,
                    object_id: r.get(1)?,
                    revision: r.get(2)?,
                    generation: r.get(3)?,
                    state: r.get(4)?,
                    lease_until: r.get(5)?,
                    attempts: r.get(6)?,
                    next_run: r.get(7)?,
                })
            })
            .optional()?;
        drop(stmt);
        let Some(mut job) = job else {
            tx.commit()?;
            return Ok(None);
        };
        let lease_until = now + LEASE_SECS;
        tx.execute(
            "UPDATE jobs SET state='leased', lease_until=?1, attempts=attempts+1
             WHERE kind=?2 AND object_id=?3 AND revision=?4 AND generation=?5",
            params![
                lease_until,
                job.kind,
                job.object_id,
                job.revision,
                job.generation
            ],
        )?;
        tx.commit()?;
        job.state = "leased".into();
        job.lease_until = Some(lease_until);
        job.attempts += 1;
        Ok(Some(job))
    }

    /// Mark filing jobs done only after the note is no longer waiting on the filer.
    pub fn complete_filed_notes(
        &self,
        still_pending: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "SELECT object_id, revision, generation FROM jobs
             WHERE kind=?1 AND state IN ('pending','leased')",
        )?;
        let rows = stmt.query_map([KIND_FILING], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let open = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for (object_id, revision, generation) in open {
            if still_pending.contains(&object_id) {
                continue;
            }
            self.conn.execute(
                "UPDATE jobs SET state='done', lease_until=NULL
                 WHERE kind=?1 AND object_id=?2 AND revision=?3 AND generation=?4",
                params![KIND_FILING, object_id, revision, generation],
            )?;
        }
        Ok(())
    }

    pub fn mark_done(&self, job: &Job) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET state='done', lease_until=NULL
             WHERE kind=?1 AND object_id=?2 AND revision=?3 AND generation=?4",
            params![job.kind, job.object_id, job.revision, job.generation],
        )?;
        Ok(())
    }

    pub fn retry_later(&self, job: &Job, now: i64) -> Result<()> {
        let delay = backoff_secs(job.attempts);
        self.conn.execute(
            "UPDATE jobs SET state='pending', lease_until=NULL, next_run=?1
             WHERE kind=?2 AND object_id=?3 AND revision=?4 AND generation=?5",
            params![
                now + delay,
                job.kind,
                job.object_id,
                job.revision,
                job.generation
            ],
        )?;
        Ok(())
    }

    pub fn published_revision(&self, object_id: &str, generation: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT revision FROM published WHERE object_id=?1 AND generation=?2",
                params![object_id, generation],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn publish(&self, object_id: &str, generation: &str, revision: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO published(object_id, generation, revision) VALUES (?1, ?2, ?3)
             ON CONFLICT(object_id, generation) DO UPDATE SET revision=excluded.revision",
            params![object_id, generation, revision],
        )?;
        Ok(())
    }

    pub fn unpublish(&self, object_id: &str, generation: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM published WHERE object_id=?1 AND generation=?2",
            params![object_id, generation],
        )?;
        Ok(())
    }

    pub fn published_ids(&self, generation: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT object_id, revision FROM published WHERE generation=?1 ORDER BY object_id",
        )?;
        let rows = stmt.query_map([generation], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn pending_count(&self, kind: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE kind=?1 AND state IN ('pending','leased')",
            [kind],
            |r| r.get(0),
        )?)
    }

    pub fn pending_jobs(&self, kind: &str) -> Result<Vec<Job>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, object_id, revision, generation, state, lease_until, attempts, next_run
             FROM jobs WHERE kind=?1 AND state IN ('pending','leased')
             ORDER BY object_id, revision, generation",
        )?;
        let rows = stmt.query_map([kind], |r| {
            Ok(Job {
                kind: r.get(0)?,
                object_id: r.get(1)?,
                revision: r.get(2)?,
                generation: r.get(3)?,
                state: r.get(4)?,
                lease_until: r.get(5)?,
                attempts: r.get(6)?,
                next_run: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn mark_kind_done(&self, kind: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE jobs SET state='done', lease_until=NULL
             WHERE kind=?1 AND state IN ('pending','leased')",
            [kind],
        )?)
    }

    pub fn schema_sql(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("SELECT sql FROM sqlite_master WHERE name='jobs'", [], |r| {
                r.get(0)
            })?)
    }

    pub fn job_state(
        &self,
        kind: &str,
        object_id: &str,
        revision: &str,
        generation: &str,
    ) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT state FROM jobs WHERE kind=?1 AND object_id=?2 AND revision=?3 AND generation=?4",
                params![kind, object_id, revision, generation],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// Desired embedding objects for the current knowledge base.
pub fn desired_embeddings(kb: &Kb) -> Result<Vec<(String, String, String)>> {
    crate::semantic::desired_objects(kb)
}

/// Reconcile desired vs published revisions. Safe to call on startup, commit and sync.
pub fn reconcile(kb: &Kb) -> Result<()> {
    if !kb.root.join("facts").is_dir() {
        return Ok(());
    }
    let jobs = Jobs::open(kb)?;
    if jobs.closed()? {
        return Ok(());
    }
    let now = now_secs();
    jobs.expire_leases(now)?;
    let generation = jobs.active_generation()?;
    jobs.set_active_generation(&generation)?;

    let notes = crate::inbox::read_all(kb)?;
    let knowledge = crate::store::load_with_notes(kb, &notes)?;
    let pending = crate::filer::pending(kb, &knowledge, &notes);
    let pending_ids: std::collections::BTreeSet<_> = pending
        .iter()
        .map(|note| note.id.as_str().to_string())
        .collect();
    for note in pending {
        jobs.enqueue(
            KIND_FILING,
            note.id.as_str(),
            &crate::semantic::content_revision(&note.text),
            "local",
            now,
        )?;
    }
    jobs.complete_filed_notes(&pending_ids)?;
    let digest = crate::index::source_id(&knowledge, &notes)?;
    jobs.enqueue(KIND_STATE, "kb", &hex::encode(digest), "local", now)?;

    let desired = crate::semantic::desired_objects(kb)?;
    let published = jobs.published_ids(&generation)?;
    let desired_ids: std::collections::BTreeSet<_> =
        desired.iter().map(|(id, _, _)| id.clone()).collect();
    for (object_id, revision, text) in &desired {
        let _ = text;
        let current = jobs.published_revision(object_id, &generation)?;
        if current.as_deref() != Some(revision.as_str()) {
            jobs.enqueue(KIND_EMBED, object_id, revision, &generation, now)?;
        }
    }
    let mut stale = false;
    for (object_id, _) in published {
        if !desired_ids.contains(&object_id) {
            stale = true;
            jobs.enqueue(KIND_MAINTENANCE, &object_id, "tombstone", &generation, now)?;
        }
    }
    if stale {
        jobs.enqueue(KIND_MAINTENANCE, "kb", "sweep", &generation, now)?;
    }
    if let Some(building) = jobs.meta("building_generation")? {
        if building != generation {
            for (object_id, revision, _) in &desired {
                let current = jobs.published_revision(object_id, &building)?;
                if current.as_deref() != Some(revision.as_str()) {
                    jobs.enqueue(KIND_EMBED, object_id, revision, &building, now)?;
                }
            }
            jobs.enqueue(KIND_MAINTENANCE, "kb", "migrate", &building, now)?;
        }
    }
    let _ = kind_rank(KIND_MAINTENANCE);
    let _ = crate::summaries::after_change(kb);
    let _ = crate::discovery::after_knowledge_change(kb);
    if crate::discovery::enabled(kb) {
        let revision = crate::memory::Memory::load(kb)
            .ok()
            .map(|memory| crate::feedback::revision(&memory.k, &memory.reg))
            .unwrap_or_else(|| "unknown".into());
        jobs.enqueue(KIND_DISCOVERY, "kb", &revision, "local", now)?;
    } else {
        let _ = jobs.mark_kind_done(KIND_DISCOVERY);
        let _ = crate::discovery::schedule(
            kb,
            &crate::discovery::SystemClock,
            &crate::discovery::SchedulePolicy::default(),
        );
    }
    Ok(())
}

pub fn close(kb: &Kb) -> Result<()> {
    let _ = crate::discovery::shutdown(kb);
    let jobs = Jobs::open(kb)?;
    jobs.set_closed(true)
}

pub fn reopen(kb: &Kb) -> Result<()> {
    let jobs = Jobs::open(kb)?;
    jobs.set_closed(false)
}

/// Run ready embedding and maintenance jobs. Filing and state stay on the
/// existing filer. Summaries run only after those higher priorities are idle.
pub fn drain(kb: &Kb, limit: usize) -> Result<usize> {
    let ran = crate::semantic::drain_jobs(kb, limit)?;
    if let Ok(jobs) = Jobs::open(kb) {
        if jobs.pending_count(KIND_FILING).unwrap_or(1) == 0 {
            let _ = jobs.mark_kind_done(KIND_STATE);
        }
    }
    let extra = crate::summaries::drain(kb, 1).unwrap_or(0);
    let discoveries = if Jobs::open(kb)
        .ok()
        .and_then(|jobs| jobs.pending_count(KIND_FILING).ok())
        .unwrap_or(1)
        == 0
    {
        let n = crate::discovery::drain(kb).unwrap_or(0);
        if let Ok(jobs) = Jobs::open(kb) {
            let _ = jobs.mark_kind_done(KIND_DISCOVERY);
        }
        n
    } else {
        0
    };
    Ok(ran + extra + discoveries)
}

/// Mark derived-state jobs done after the filer has refreshed views and index.
pub fn complete_state(kb: &Kb) -> Result<()> {
    let jobs = Jobs::open(kb)?;
    jobs.mark_kind_done(KIND_STATE)?;
    Ok(())
}

pub fn after_sync(kb: &Kb) -> Result<()> {
    reconcile(kb)?;
    let _ = drain(kb, 8);
    Ok(())
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn open_jobs() -> (tempfile::TempDir, Jobs) {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Jobs::open_at(&dir.path().join("jobs.sqlite")).unwrap();
        (dir, jobs)
    }

    #[test]
    fn claim_prefers_filing_and_state_before_embeddings() {
        let (_dir, mut jobs) = open_jobs();
        let now = 1_000;
        jobs.enqueue(KIND_MAINTENANCE, "kb", "sweep", "g1", now)
            .unwrap();
        jobs.enqueue(KIND_SUMMARY, "s1", "r1", "g1", now).unwrap();
        jobs.enqueue(KIND_EMBED, "note:a", "r1", "g1", now).unwrap();
        jobs.enqueue(KIND_STATE, "kb", "d1", "local", now).unwrap();
        jobs.enqueue(KIND_FILING, "n1", "r1", "local", now).unwrap();
        let first = jobs.claim_one(now).unwrap().unwrap();
        assert!(
            first.kind == KIND_FILING || first.kind == KIND_STATE,
            "{first:?}"
        );
        jobs.mark_done(&first).unwrap();
        let second = jobs.claim_one(now).unwrap().unwrap();
        assert!(
            second.kind == KIND_FILING || second.kind == KIND_STATE,
            "{second:?}"
        );
        jobs.mark_done(&second).unwrap();
        let third = jobs.claim_one(now).unwrap().unwrap();
        assert_eq!(third.kind, KIND_EMBED);
        jobs.mark_done(&third).unwrap();
        let fourth = jobs.claim_one(now).unwrap().unwrap();
        assert_eq!(fourth.kind, KIND_SUMMARY);
        jobs.mark_done(&fourth).unwrap();
        let fifth = jobs.claim_one(now).unwrap().unwrap();
        assert_eq!(fifth.kind, KIND_MAINTENANCE);
    }

    #[test]
    fn abandoned_lease_expires_and_backoff_is_capped() {
        let (_dir, mut jobs) = open_jobs();
        jobs.enqueue(KIND_EMBED, "note:a", "r1", "g1", 10).unwrap();
        let claimed = jobs.claim_one(10).unwrap().unwrap();
        assert_eq!(claimed.state, "leased");
        assert!(jobs.claim_one(10).unwrap().is_none());
        assert_eq!(jobs.expire_leases(10 + LEASE_SECS + 1).unwrap(), 1);
        let again = jobs.claim_one(10 + LEASE_SECS + 1).unwrap().unwrap();
        jobs.retry_later(&again, 100).unwrap();
        assert!(jobs.claim_one(100).unwrap().is_none());
        assert_eq!(backoff_secs(0), 1);
        assert_eq!(backoff_secs(20), BACKOFF_CAP_SECS);
        let ready = jobs
            .claim_one(100 + backoff_secs(again.attempts))
            .unwrap()
            .unwrap();
        assert_eq!(ready.object_id, "note:a");
    }
}
