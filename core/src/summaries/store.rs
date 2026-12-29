//! Disposable summary projection. Reads recheck evidence even if no job has run.

use super::{eligible_sources, is_summary_id, render, validate, Draft, Generation, Scope, Source};
use crate::jobs::{self, Job, Jobs, KIND_SUMMARY};
use crate::kb::Kb;
use crate::memory::Memory;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Extractive renderer identity. A version change invalidates stored summaries.
pub const RENDERER_VERSION: &str = "extractive-v1";

const SCHEMA: &str = "
CREATE TABLE summary(id TEXT PRIMARY KEY, scope TEXT, scope_rev TEXT, generator TEXT,
  payload TEXT, updated_at TEXT);
CREATE TABLE support(summary_id TEXT, sentence INTEGER, source TEXT, revision TEXT,
  PRIMARY KEY(summary_id,sentence,source));
CREATE INDEX affected ON support(source,summary_id);
CREATE TABLE semantic(summary_id TEXT PRIMARY KEY, revision TEXT NOT NULL);
";

/// A saved summary is current only when the scope revision matches and every
/// dependency still has the same live revision.
fn fresh(saved: &str, scope: &str, deps: &[(&str, Option<&str>)]) -> bool {
    saved == scope && !deps.is_empty() && deps.iter().all(|(r, now)| Some(*r) == *now)
}

#[cfg(test)]
#[test]
fn scope_change_invalidates() {
    assert!(!fresh("old", "new", &[("r", Some("r"))]));
    assert!(!fresh("a", "a", &[("r", None)]));
    assert!(fresh("a", "a", &[("r", Some("r"))]));
}

#[derive(Default)]
struct ViewCache {
    views: BTreeMap<(PathBuf, String), Draft>,
}

fn view_cache() -> &'static Mutex<ViewCache> {
    static CACHE: OnceLock<Mutex<ViewCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub(crate) fn drop_cached_views() {
    if let Ok(mut cache) = view_cache().lock() {
        cache.views.clear();
    }
}

pub fn sidecar_path(kb: &Kb) -> PathBuf {
    kb.pith_dir().join("summaries.sqlite")
}

pub fn summary_id(scope: &Scope) -> String {
    format!("summary:{}:{}:{}", scope.id, scope.from, scope.to)
}

fn hash_parts(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0xff]);
    }
    hex::encode(hasher.finalize())
}

fn source_revision(source: &Source) -> String {
    let notes = source.notes.iter().cloned().collect::<Vec<_>>().join(",");
    hash_parts(&[
        &source.id,
        &format!("{:?}", source.kind),
        &source.excerpt,
        source.project.as_deref().unwrap_or(""),
        &notes,
        &source.recorded.to_string(),
        &source
            .effective
            .map(|day| day.to_string())
            .unwrap_or_default(),
        &format!("{:?}", source.status),
        if source.confirmed { "1" } else { "0" },
        if source.planned { "1" } else { "0" },
        if source.inferred { "1" } else { "0" },
        if source.conflict { "1" } else { "0" },
    ])
}

fn live_revisions(memory: &Memory, scope: &Scope) -> BTreeMap<String, String> {
    eligible_sources(memory, scope)
        .into_iter()
        .map(|source| {
            let revision = source_revision(&source);
            (source.id, revision)
        })
        .collect()
}

/// Scope revision covers eligible sources, membership, conflicts, exclusions,
/// window, generation settings and renderer version.
pub fn current_scope_revision(memory: &Memory, scope: &Scope, generation: Generation) -> String {
    let sources = eligible_sources(memory, scope);
    let mut parts = vec![
        RENDERER_VERSION.to_string(),
        scope.id.clone(),
        scope.from.to_string(),
        scope.to.to_string(),
        if generation.enabled {
            "generation:on".into()
        } else {
            "generation:off".into()
        },
    ];
    for source in &sources {
        parts.push(format!(
            "src:{}:{}:{}",
            source.id,
            source_revision(source),
            source.project.as_deref().unwrap_or("")
        ));
    }
    let mut entities: Vec<_> = memory.reg.all().collect();
    entities.sort_by(|a, b| a.id.cmp(&b.id));
    for entity in entities {
        let in_scope = if scope.id.starts_with("project/") {
            entity.id.as_str() == scope.id
                || crate::state::item_project(&memory.st, &entity.id, &memory.reg)
                    .map(|project| memory.reg.canon(&project).to_string())
                    .as_deref()
                    == Some(scope.id.as_str())
        } else {
            memory.reg.canon(&entity.id).as_str() == scope.id
        };
        if !in_scope {
            continue;
        }
        let mut aliases: Vec<String> = entity.aliases.iter().cloned().collect();
        aliases.extend(
            memory
                .reg
                .scoped_aliases(None, &entity.id)
                .map(str::to_string),
        );
        if scope.id.starts_with("project/") {
            aliases.extend(
                memory
                    .reg
                    .scoped_aliases(
                        Some(&crate::ids::EntityId::new(scope.id.clone())),
                        &entity.id,
                    )
                    .map(str::to_string),
            );
        }
        aliases.sort();
        aliases.dedup();
        parts.push(format!(
            "ent:{}:{}:{}",
            entity.id,
            entity.name,
            aliases.join(",")
        ));
    }
    let mut conflicts: Vec<String> = sources
        .iter()
        .filter(|source| source.conflict)
        .map(|source| source.id.clone())
        .collect();
    conflicts.sort();
    for id in conflicts {
        parts.push(format!("conflict:{id}"));
    }
    let day = crate::relationships::projection_day(&memory.k);
    let mut exclusions: Vec<String> =
        crate::relationships::active_exclusions(&memory.k.assertions, day)
            .into_iter()
            .map(|exclusion| {
                format!(
                    "{}:{}:{}:{}",
                    exclusion.project,
                    exclusion.kind.as_str(),
                    exclusion.from,
                    exclusion.to
                )
            })
            .collect();
    exclusions.sort();
    for exclusion in exclusions {
        parts.push(format!("excl:{exclusion}"));
    }
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    hash_parts(&refs)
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
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='summary'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )?;
        if !exists {
            conn.execute_batch(SCHEMA)
                .context("creating summaries schema")?;
        } else {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS semantic(summary_id TEXT PRIMARY KEY, revision TEXT NOT NULL);",
            )?;
        }
        Ok(Self { conn })
    }
}

fn generator_label(generation: Generation) -> &'static str {
    if generation.enabled {
        "optional"
    } else {
        "extractive"
    }
}

fn now_stamp() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn stored_scopes(store: &Store) -> Result<Vec<(String, String, String)>> {
    let mut stmt = store
        .conn
        .prepare("SELECT id, scope, scope_rev FROM summary ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub(crate) fn parse_scope_key(scope_key: &str) -> Option<Scope> {
    let (id, rest) = scope_key.rsplit_once(':')?;
    let (id, from) = id.rsplit_once(':')?;
    Scope::parse(id, [from, rest]).ok()
}

pub(crate) fn list_saved(kb: &Kb) -> Result<Vec<(String, String, String, String)>> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let store = Store::open(kb)?;
    let mut stmt = store
        .conn
        .prepare("SELECT id, scope, scope_rev, updated_at FROM summary ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub(crate) fn sidecar_bytes(kb: &Kb) -> u64 {
    let path = sidecar_path(kb);
    let mut total = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    total += std::fs::metadata(path.with_extension("sqlite-wal"))
        .map(|m| m.len())
        .unwrap_or(0);
    total += std::fs::metadata(path.with_extension("sqlite-shm"))
        .map(|m| m.len())
        .unwrap_or(0);
    total
}

pub(crate) fn drop_saved(kb: &Kb, summary_id: &str) -> Result<()> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(());
    }
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM support WHERE summary_id=?1", [summary_id])?;
    tx.execute("DELETE FROM summary WHERE id=?1", [summary_id])?;
    tx.execute("DELETE FROM semantic WHERE summary_id=?1", [summary_id])?;
    tx.commit()?;
    drop_cached_views();
    Ok(())
}

pub(crate) fn support_ids(kb: &Kb, summary_id: &str) -> Result<Vec<String>> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let store = Store::open(kb)?;
    let mut stmt = store
        .conn
        .prepare("SELECT DISTINCT source FROM support WHERE summary_id=?1 ORDER BY source")?;
    let rows = stmt.query_map([summary_id], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn scope_key(scope: &Scope) -> String {
    format!("{}:{}:{}", scope.id, scope.from, scope.to)
}

/// Publish a rendered draft after rechecking the active scope revision.
pub fn publish(kb: &Kb, scope: &Scope) -> Result<Draft> {
    publish_with(kb, scope, Generation::default(), None)
}

fn publish_with(
    kb: &Kb,
    scope: &Scope,
    generation: Generation,
    expected: Option<&str>,
) -> Result<Draft> {
    let memory = Memory::shared(kb)?;
    let current = current_scope_revision(&memory, scope, generation);
    if let Some(expected) = expected {
        if expected != current {
            anyhow::bail!("summary revision changed before publish");
        }
    }
    let draft = render(&memory, scope);
    validate(&memory, &draft).map_err(|reject| anyhow::anyhow!("summary rejected: {reject}"))?;
    write_draft(kb, &memory, scope, generation, &current, &draft)?;
    Ok(draft)
}

fn write_draft(
    kb: &Kb,
    memory: &Memory,
    scope: &Scope,
    generation: Generation,
    expected: &str,
    draft: &Draft,
) -> Result<()> {
    let live = live_revisions(memory, scope);
    let mut store = Store::open(kb)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let latest = Memory::shared(kb)?;
    let active = current_scope_revision(&latest, scope, generation);
    if active != expected {
        return Ok(());
    }
    let id = summary_id(scope);
    let payload = serde_json::to_string(draft)?;
    tx.execute("DELETE FROM support WHERE summary_id=?1", [&id])?;
    tx.execute(
        "INSERT INTO summary(id, scope, scope_rev, generator, payload, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET scope=excluded.scope, scope_rev=excluded.scope_rev,
           generator=excluded.generator, payload=excluded.payload, updated_at=excluded.updated_at",
        params![
            id,
            scope_key(scope),
            expected,
            generator_label(generation),
            payload,
            now_stamp()
        ],
    )?;
    for (index, sentence) in draft.sentences.iter().enumerate() {
        for cite in &sentence.cites {
            if is_summary_id(cite) {
                anyhow::bail!("summary cannot support another summary");
            }
            let Some(revision) = live.get(cite) else {
                anyhow::bail!("summary cite {cite} is not an eligible source");
            };
            tx.execute(
                "INSERT OR IGNORE INTO support(summary_id, sentence, source, revision)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, index as i64, cite, revision],
            )?;
        }
    }
    tx.commit()?;
    drop_cached_views();
    record_semantic(kb, &id, expected)?;
    if let Ok(jobs) = Jobs::open(kb) {
        let generation_id = jobs.active_generation().unwrap_or_else(|_| "local".into());
        let _ = jobs.publish(&id, &generation_id, expected);
    }
    Ok(())
}

/// Reevaluate surviving independent support, then republish if anything remains.
pub fn republish(kb: &Kb, scope: &Scope) -> Result<Option<Draft>> {
    let memory = Memory::shared(kb)?;
    let draft = render(&memory, scope);
    if draft.sentences.is_empty() {
        hide_scope(kb, scope)?;
        return Ok(None);
    }
    validate(&memory, &draft).map_err(|reject| anyhow::anyhow!("summary rejected: {reject}"))?;
    let current = current_scope_revision(&memory, scope, Generation::default());
    write_draft(kb, &memory, scope, Generation::default(), &current, &draft)?;
    read(kb, scope)
}

fn hide_scope(kb: &Kb, scope: &Scope) -> Result<()> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(());
    }
    let store = Store::open(kb)?;
    let id = summary_id(scope);
    store
        .conn
        .execute("DELETE FROM support WHERE summary_id=?1", [&id])?;
    store
        .conn
        .execute("DELETE FROM summary WHERE id=?1", [&id])?;
    store
        .conn
        .execute("DELETE FROM semantic WHERE summary_id=?1", [&id])?;
    drop_cached_views();
    Ok(())
}

/// Read a summary only when every dependency and the scope revision are current.
pub fn read(kb: &Kb, scope: &Scope) -> Result<Option<Draft>> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(None);
    }
    let memory = Memory::shared(kb)?;
    let generation = Generation::default();
    let current = current_scope_revision(&memory, scope, generation);
    let cache_key = (kb.root.clone(), format!("{}:{current}", summary_id(scope)));
    if let Ok(cache) = view_cache().lock() {
        if let Some(draft) = cache.views.get(&cache_key) {
            if read_fresh(kb, &memory, scope, &current)? {
                return Ok(Some(draft.clone()));
            }
        }
    }
    let store = Store::open(kb)?;
    let id = summary_id(scope);
    let row: Option<(String, String, String)> = store
        .conn
        .query_row(
            "SELECT scope, scope_rev, payload FROM summary WHERE id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((saved_scope, saved_rev, payload)) = row else {
        return Ok(None);
    };
    if saved_scope != scope_key(scope) {
        return Ok(None);
    }
    let mut stmt = store.conn.prepare(
        "SELECT source, revision FROM support WHERE summary_id=?1 ORDER BY sentence, source",
    )?;
    let deps_owned: Vec<(String, String)> = stmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);
    let live = live_revisions(&memory, scope);
    let current_owned: Vec<Option<String>> = deps_owned
        .iter()
        .map(|(source, _)| live.get(source).cloned())
        .collect();
    let deps: Vec<(&str, Option<&str>)> = deps_owned
        .iter()
        .zip(&current_owned)
        .map(|((_, revision), now)| (revision.as_str(), now.as_deref()))
        .collect();
    if !fresh(&saved_rev, &current, &deps) {
        return Ok(None);
    }
    let draft: Draft = serde_json::from_str(&payload)?;
    if validate(&memory, &draft).is_err() {
        return Ok(None);
    }
    if let Ok(mut cache) = view_cache().lock() {
        cache.views.insert(cache_key, draft.clone());
    }
    Ok(Some(draft))
}

fn read_fresh(kb: &Kb, memory: &Memory, scope: &Scope, current: &str) -> Result<bool> {
    let store = Store::open(kb)?;
    let id = summary_id(scope);
    let saved: Option<String> = store
        .conn
        .query_row("SELECT scope_rev FROM summary WHERE id=?1", [&id], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(saved) = saved else {
        return Ok(false);
    };
    let mut stmt = store
        .conn
        .prepare("SELECT source, revision FROM support WHERE summary_id=?1")?;
    let deps_owned: Vec<(String, String)> = stmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let live = live_revisions(memory, scope);
    let current_owned: Vec<Option<String>> = deps_owned
        .iter()
        .map(|(source, _)| live.get(source).cloned())
        .collect();
    let deps: Vec<(&str, Option<&str>)> = deps_owned
        .iter()
        .zip(&current_owned)
        .map(|((_, revision), now)| (revision.as_str(), now.as_deref()))
        .collect();
    Ok(fresh(&saved, current, &deps))
}

/// Record a semantic reference for a published summary revision.
pub fn record_semantic(kb: &Kb, summary_id: &str, revision: &str) -> Result<()> {
    let store = Store::open(kb)?;
    store.conn.execute(
        "INSERT INTO semantic(summary_id, revision) VALUES (?1, ?2)
         ON CONFLICT(summary_id) DO UPDATE SET revision=excluded.revision",
        params![summary_id, revision],
    )?;
    Ok(())
}

/// Semantic summary hits that are still current. Stale vectors stay hidden.
pub fn semantic_hits(kb: &Kb) -> Result<Vec<String>> {
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let store = Store::open(kb)?;
    let mut stmt = store
        .conn
        .prepare("SELECT summary_id, revision FROM semantic ORDER BY summary_id")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let mut kept = Vec::new();
    for (id, revision) in rows {
        if semantic_visible(kb, &id, &revision)? {
            kept.push(id);
        }
    }
    Ok(kept)
}

pub fn semantic_visible(kb: &Kb, object_id: &str, stored_revision: &str) -> Result<bool> {
    if !is_summary_id(object_id) {
        return Ok(true);
    }
    let path = sidecar_path(kb);
    if !path.exists() {
        return Ok(false);
    }
    let store = Store::open(kb)?;
    let row: Option<(String, String)> = store
        .conn
        .query_row(
            "SELECT scope, scope_rev FROM summary WHERE id=?1",
            [object_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((scope_key, saved_rev)) = row else {
        return Ok(false);
    };
    if saved_rev != stored_revision {
        return Ok(false);
    }
    let Some(scope) = parse_scope_key(&scope_key) else {
        return Ok(false);
    };
    Ok(read(kb, &scope)?.is_some())
}

/// Drop and recreate the disposable sidecar. Authoritative logs stay untouched.
pub fn rebuild(kb: &Kb) -> Result<()> {
    drop_cached_views();
    let path = sidecar_path(kb);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let wal = path.with_extension("sqlite-wal");
    let shm = path.with_extension("sqlite-shm");
    let _ = std::fs::remove_file(wal);
    let _ = std::fs::remove_file(shm);
    Store::open(kb)?;
    Ok(())
}

/// Hide stale summaries immediately and enqueue replacement jobs.
pub(crate) fn after_change(kb: &Kb) -> Result<()> {
    drop_cached_views();
    if !kb.root.join("facts").is_dir() {
        return Ok(());
    }
    let path = sidecar_path(kb);
    if path.exists() {
        let memory = Memory::shared(kb)?;
        let store = Store::open(kb)?;
        let jobs = Jobs::open(kb)?;
        let now = jobs::now_secs();
        let generation = jobs.active_generation()?;
        for (id, scope_key, saved_rev) in stored_scopes(&store)? {
            let Some(scope) = parse_scope_key(&scope_key) else {
                continue;
            };
            let current = current_scope_revision(&memory, &scope, Generation::default());
            if saved_rev != current || read(kb, &scope)?.is_none() {
                jobs.enqueue(KIND_SUMMARY, &id, &current, &generation, now)?;
            }
        }
    }
    let _ = super::maintenance::enqueue_changed(kb, jobs::now_secs());
    Ok(())
}

/// Publish a claimed summary job only when the active revision still matches.
pub fn publish_job(kb: &Kb, job: &Job) -> Result<bool> {
    if job.kind != KIND_SUMMARY {
        return Ok(false);
    }
    let Some(scope) = scope_from_summary_id(&job.object_id) else {
        return Ok(false);
    };
    let memory = Memory::shared(kb)?;
    let current = current_scope_revision(&memory, &scope, Generation::default());
    let jobs = Jobs::open(kb)?;
    let generation = jobs.active_generation()?;
    if !jobs::publishable(
        (&job.revision, &job.generation),
        Some((current.as_str(), generation.as_str())),
    ) {
        return Ok(false);
    }
    match publish_with(kb, &scope, Generation::default(), Some(&job.revision)) {
        Ok(_) => Ok(read(kb, &scope)?.is_some()),
        Err(_) => Ok(false),
    }
}

pub(crate) fn scope_from_summary_id(id: &str) -> Option<Scope> {
    let rest = id.strip_prefix("summary:")?;
    parse_scope_key(rest)
}

pub(crate) fn clear_sidecar(kb: &Kb) -> Result<()> {
    drop_cached_views();
    let path = sidecar_path(kb);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    Ok(())
}
