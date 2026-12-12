//! SQLite index over notes and effective facts, with full-text search.
//! A derived file: always rebuilt from the facts, never edited.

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

const SCHEMA: &str = "
CREATE TABLE notes(id TEXT PRIMARY KEY, device TEXT, captured_at TEXT, text TEXT, filed INTEGER);
CREATE TABLE facts(id TEXT PRIMARY KEY, note TEXT, type TEXT, op TEXT, entity TEXT,
                   when_from TEXT, when_to TEXT, quote TEXT, status TEXT, json TEXT);
CREATE TABLE items(id TEXT PRIMARY KEY, owner TEXT, status TEXT, since TEXT, due TEXT,
                   project TEXT, confirmed INTEGER);
CREATE VIRTUAL TABLE search USING fts5(kind UNINDEXED, ref_id UNINDEXED, text,
                                       tokenize = 'unicode61 remove_diacritics 0');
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
    std::fs::create_dir_all(kb.pith_dir())?;
    let dest = path(kb);
    // Build beside the live index and rename over it, so a failure keeps the old one.
    let p = dest.with_file_name("index.sqlite.tmp");
    for f in [p.clone(), p.with_file_name("index.sqlite.tmp-journal")] {
        if f.exists() {
            std::fs::remove_file(&f).with_context(|| format!("removing {}", f.display()))?;
        }
    }
    let reg = Registry::from_knowledge(k);
    let canon = |id: &EntityId| reg.get(id).map(|e| e.id.clone()).unwrap_or_else(|| id.clone());
    let filed: HashSet<_> = k.filed.iter().filter(|l| is_filed(l)).map(|l| &l.note).collect();
    let captured: std::collections::HashMap<_, _> = notes.iter().map(|n| (&n.id, n.captured_at)).collect();

    let mut conn = Connection::open(&p).with_context(|| format!("creating {}", p.display()))?;
    conn.execute_batch(SCHEMA)?;
    let tx = conn.transaction()?;
    {
        let mut n_ins = tx.prepare("INSERT INTO notes VALUES (?1,?2,?3,?4,?5)")?;
        let mut s_ins = tx.prepare("INSERT INTO search(kind, ref_id, text) VALUES (?1,?2,?3)")?;
        for n in notes {
            n_ins.execute(params![
                n.id.as_str(),
                n.device,
                n.captured_at.to_rfc3339(),
                n.text,
                filed.contains(&n.id) as i64
            ])?;
            s_ins.execute(params!["note", n.id.as_str(), n.text])?;
        }
        let mut f_ins = tx.prepare("INSERT INTO facts VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)")?;
        for f in state.facts.values() {
            let mut ents: Vec<EntityId> = f.body.entities().iter().map(|e| canon(e)).collect();
            ents.extend(f.speaker.iter().map(|e| canon(e)));
            ents.sort();
            ents.dedup();
            let entity = format!("|{}|", ents.iter().map(|e| e.as_str()).collect::<Vec<_>>().join("|"));
            let (from, to) = match &f.when {
                Some(w) => day(w),
                None => {
                    let d = captured.get(&f.note).map_or(f.at.date_naive(), |c| c.date_naive());
                    (d, d)
                }
            };
            let op = serde_json::to_value(&f.body)
                .ok()
                .and_then(|v| v.get("op").and_then(|o| o.as_str().map(str::to_string)));
            f_ins.execute(params![
                f.id.as_str(),
                f.note.as_str(),
                f.body.type_name(),
                op,
                entity,
                from.to_string(),
                to.to_string(),
                f.quote,
                tag(&f.status),
                serde_json::to_string(f)?
            ])?;
            s_ins.execute(params!["fact", f.id.as_str(), f.quote])?;
        }
        let mut i_ins = tx.prepare("INSERT INTO items VALUES (?1,?2,?3,?4,?5,?6,?7)")?;
        for (id, it) in &state.items {
            i_ins.execute(params![
                id.as_str(),
                it.owner.as_ref().map(|o| o.as_str()),
                tag(&it.status),
                it.since.map(|d| d.to_string()),
                it.due.as_ref().map(|w| day(w).0.to_string()),
                it.project.as_ref().map(|p| p.as_str()),
                it.confirmed as i64
            ])?;
        }
    }
    tx.commit()?;
    drop(conn);
    std::fs::rename(&p, &dest).with_context(|| format!("replacing {}", dest.display()))?;
    Ok(())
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

impl Index {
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
