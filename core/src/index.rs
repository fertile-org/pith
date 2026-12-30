//! SQLite projections of notes, effective facts, and relationships with full-text search.

use crate::entities::Registry;
use crate::ids::EntityId;
use crate::inbox::Note;
use crate::kb::Kb;
use crate::records::{Fact, FiledLine, Outcome, When};
use crate::state::State;
use crate::store::Knowledge;
use anyhow::{Context, Result};
use chrono::NaiveDate;
use rusqlite::{params, Connection, OpenFlags};
use std::collections::HashSet;

mod refresh;
pub use refresh::append_locked;

pub(crate) fn source_id(k: &Knowledge, notes: &[Note]) -> Result<Vec<u8>> {
    refresh::source(k, notes)
}

const VERSION: i64 = 2;

const SCHEMA: &str = "
CREATE TABLE notes(id TEXT PRIMARY KEY, device TEXT, captured_at TEXT, text TEXT, filed INTEGER);
CREATE TABLE facts(id TEXT PRIMARY KEY, note TEXT, type TEXT, op TEXT, entity TEXT,
                   when_from TEXT, when_to TEXT, quote TEXT, status TEXT, json TEXT);
CREATE TABLE items(id TEXT PRIMARY KEY, owner TEXT, status TEXT, since TEXT, due TEXT,
                   project TEXT, confirmed INTEGER);
CREATE TABLE edges(assertion_id TEXT PRIMARY KEY, src TEXT, dst TEXT, kind TEXT,
                   project TEXT, confirmed INTEGER);
CREATE INDEX edges_forward ON edges(src, project, kind);
CREATE INDEX edges_reverse ON edges(dst, project, kind);
CREATE VIRTUAL TABLE search USING fts5(kind UNINDEXED, ref_id UNINDEXED, text,
                                       tokenize = 'unicode61 remove_diacritics 0');
CREATE TABLE manifest(
  kind TEXT NOT NULL, id TEXT NOT NULL, digest BLOB NOT NULL,
  search_id INTEGER UNIQUE, PRIMARY KEY(kind,id)
) WITHOUT ROWID;
CREATE TABLE checkpoint(singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                        source BLOB NOT NULL);
PRAGMA user_version=2;
";

fn path(kb: &Kb) -> std::path::PathBuf {
    kb.pith_dir().join("index.sqlite")
}

fn tag<T: serde::Serialize>(v: &T) -> Option<String> {
    serde_json::to_value(v).ok()?.as_str().map(str::to_string)
}

fn day(w: &When) -> (NaiveDate, NaiveDate) {
    match w {
        When::Day(d) => (*d, *d),
        When::Range { from, to } => (*from, *to),
    }
}

fn is_filed(l: &FiledLine) -> bool {
    !matches!(l.outcome, Outcome::Failed { .. })
}

/// Drop and recreate the index from `k`, `notes` and the computed `state`.
pub fn rebuild(kb: &Kb, k: &Knowledge, notes: &[Note], state: &State) -> Result<()> {
    crate::knowledge_format::check(&kb.root)?;
    std::fs::create_dir_all(kb.pith_dir())?;
    let dest = path(kb);
    if dest.try_exists()? {
        // Read the version before replacing the index. Opening read-write also lets
        // SQLite recover a hot journal before the replacement takes over its path.
        let old = Connection::open_with_flags(&dest, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        match old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)) {
            Ok(version) => ensure_known_version(version)?,
            Err(error) if matches!(error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    // Build beside the live index and rename over it, so a failure keeps the old one.
    let p = dest.with_file_name("index.sqlite.tmp");
    for f in [p.clone(), p.with_file_name("index.sqlite.tmp-journal")] {
        if f.exists() {
            std::fs::remove_file(&f).with_context(|| format!("removing {}", f.display()))?;
        }
    }
    let mut conn = Connection::open(&p).with_context(|| format!("creating {}", p.display()))?;
    conn.execute_batch(SCHEMA)?;
    let tx = conn.transaction()?;
    refresh::apply(&tx, k, notes, state)?;
    tx.commit()?;
    drop(conn);
    std::fs::rename(&p, &dest).with_context(|| format!("replacing {}", dest.display()))?;
    // Index replacement rewrites `.pith/index.sqlite` only. Vector rows stay in
    // `.pith/semantic.sqlite` and are not part of this rebuild.
    Ok(())
}

fn ensure_known_version(version: i64) -> Result<()> {
    anyhow::ensure!(matches!(version, 0 | 1 | VERSION), "unsupported index version {version}");
    Ok(())
}

/// Refresh the index while holding the knowledge base write lock.
/// Returns the changed row count or None for a missing or legacy index rebuilt in full.
pub fn refresh_locked(
    kb: &Kb,
    k: &Knowledge,
    notes: &[Note],
    state: &State,
) -> Result<Option<usize>> {
    crate::knowledge_format::check(&kb.root)?;
    let file = path(kb);
    if !file.try_exists()? {
        rebuild(kb, k, notes, state)?;
        return Ok(None);
    }
    let mut db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure_known_version(version)?;
    if version != VERSION {
        drop(db);
        rebuild(kb, k, notes, state)?;
        return Ok(None);
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed = refresh::apply(&tx, k, notes, state)?;
    tx.commit()?;
    Ok(Some(changed))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// "note" or "fact".
    pub kind: String,
    pub id: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Default)]
pub struct FactFilter {
    pub entities: Vec<EntityId>,
    pub types: Vec<String>,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

pub struct Index {
    conn: Connection,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum NeedsRefresh {
    #[error("missing index")]
    Missing,
    #[error("index migration required")]
    Legacy,
    #[error("stale index")]
    Stale,
    #[error("index rollback required")]
    Rollback,
}

impl Index {
    /// Pin the verified snapshot until this reader drops. Keep it local to retrieval.
    pub fn checked(kb: &Kb, k: &Knowledge, notes: &[Note]) -> Result<Self> {
        Ok(Self::checked_open(kb, k, notes, None)?.0)
    }

    /// Use a digest remembered for this exact snapshot Arc after a fresh observation.
    /// A mismatch falls back to hashing the supplied knowledge and notes.
    pub(crate) fn checked_snapshot(
        kb: &Kb,
        snapshot: &std::sync::Arc<crate::memory::Memory>,
    ) -> Result<Self> {
        let cached = crate::memory::verified_digest(snapshot);
        let used_cache = cached.is_some();
        match Self::checked_open(kb, &snapshot.k, &snapshot.notes, cached) {
            Ok((idx, digest)) => {
                crate::memory::remember_digest(snapshot, digest);
                Ok(idx)
            }
            Err(error) if used_cache && error.is::<NeedsRefresh>() => {
                let (idx, digest) = Self::checked_open(kb, &snapshot.k, &snapshot.notes, None)?;
                crate::memory::remember_digest(snapshot, digest);
                Ok(idx)
            }
            Err(error) => Err(error),
        }
    }

    fn checked_open(
        kb: &Kb,
        k: &Knowledge,
        notes: &[Note],
        cached: Option<Vec<u8>>,
    ) -> Result<(Self, Vec<u8>)> {
        use rusqlite::OptionalExtension;
        if !path(kb).try_exists()? {
            return Err(NeedsRefresh::Missing.into());
        }
        let expected = match cached {
            Some(digest) => digest,
            None => refresh::source(k, notes)?,
        };
        let idx = Self::open(kb)?;
        idx.conn.execute_batch("BEGIN DEFERRED")?;
        let version: i64 = match idx.conn.query_row("PRAGMA user_version", [], |r| r.get(0)) {
            Err(e) if e.sqlite_error().is_some_and(|sql| {
                sql.extended_code.get() == rusqlite::ffi::SQLITE_READONLY_ROLLBACK
            }) => return Err(NeedsRefresh::Rollback.into()),
            result => result?,
        };
        ensure_known_version(version)?;
        if version != VERSION {
            return Err(NeedsRefresh::Legacy.into());
        }
        let actual: Option<Vec<u8>> = idx.conn.query_row(
            "SELECT source FROM checkpoint WHERE singleton=1", [], |r| r.get(0)
        ).optional()?;
        if actual.as_ref() != Some(&expected) {
            return Err(NeedsRefresh::Stale.into());
        }
        Ok((idx, expected))
    }

    pub fn open(kb: &Kb) -> Result<Index> {
        let p = path(kb);
        let conn = Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {} (run `pith rebuild`)", p.display()))?;
        Ok(Index { conn })
    }

    /// Full-text search. Every word is matched literally, so operators and
    /// punctuation in the query are plain text.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT kind, ref_id, snippet(search, 2, '[', ']', '…', 12) FROM search
             WHERE search MATCH ?1 ORDER BY rank, kind, ref_id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![terms.join(" "), limit as i64], |r| {
            Ok(Hit { kind: r.get(0)?, id: r.get(1)?, snippet: r.get(2)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The full text of one note, if it is indexed.
    pub fn note_text(&self, id: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare("SELECT text FROM notes WHERE id = ?1")?;
        let mut rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
        Ok(rows.next().transpose()?)
    }

    pub fn facts_where(&self, f: &FactFilter) -> Result<Vec<Fact>> {
        let mut sql = String::from("SELECT json FROM facts WHERE 1=1");
        let mut args: Vec<String> = Vec::new();
        let bind = |args: &mut Vec<String>, v: String| {
            args.push(v);
            format!("?{}", args.len())
        };
        if !f.entities.is_empty() {
            let parts: Vec<String> = f
                .entities
                .iter()
                .map(|e| format!("instr(entity, {}) > 0", bind(&mut args, format!("|{}|", e.as_str()))))
                .collect();
            sql.push_str(&format!(" AND ({})", parts.join(" OR ")));
        }
        if !f.types.is_empty() {
            let parts: Vec<String> =
                f.types.iter().map(|t| format!("type = {}", bind(&mut args, t.clone()))).collect();
            sql.push_str(&format!(" AND ({})", parts.join(" OR ")));
        }
        if let Some(from) = f.from {
            sql.push_str(&format!(" AND when_to >= {}", bind(&mut args, from.to_string())));
        }
        if let Some(to) = f.to {
            sql.push_str(&format!(" AND when_from <= {}", bind(&mut args, to.to_string())));
        }
        sql.push_str(" ORDER BY when_from, id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| r.get::<_, String>(0))?;
        rows.map(|j| Ok(serde_json::from_str(&j?)?)).collect()
    }
}
