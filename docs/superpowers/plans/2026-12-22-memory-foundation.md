# Personal memory Phase 1 implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give filing and Ask a consistent view of personal memory, cap the names sent to the planner and eliminate routine full index replacement and full state replay in a running desktop session.

**Architecture:** Use one Rust snapshot for each request. Keep the current file loaders, registry, deterministic replay and explicit rebuild as correctness references. Add bounded candidate selection, transactional SQLite reconciliation and a disposable in-process state cache in four independently reviewable milestones.

**Tech Stack:** Rust 2021, bundled rusqlite with FTS5, serde_json, sha2, tempfile, Cargo integration tests and the existing Tauri bridge. No new service or model.

---

## Contract and sequence

Read the [design](../specs/2026-12-22-personal-memory-design.md), [Phase 0 report](../reports/2026-12-22-memory-baseline.md) and [baseline test](../../../core/tests/memory_baseline.rs). Start from a clean branch containing `5127bac`. Work from the repository root. Run A before B or C. D consumes A and C. Ship in order so each release can return to the previous read path independently.

| Milestone | Phase 0 observation at 100k | Exit test |
| --- | --- | --- |
| 1A · Shared reads | Filing surfaced 1/8 titles. Fixed Ask found 3/8 source pairs. | Same answers, IDs, citations and small request bytes through the new API. No duplicate pre-batch load in a worker iteration. |
| 1B · Bounded context | Planner user JSON was 2,688,971 bytes for “Harbor voucher”. | At most 64 names and 8,192 serialized bytes for the names array. At most 8,512 user bytes on the fixed short query. Both completed Harbor items reach filing outside the recent window. |
| 1C · SQLite | 488 ms median full rebuild. | One-item edit changes only affected rows. A no-op writes no content rows. Search, filters and checkpoint survive rollback and match clean rebuild. |
| 1D · State | 141 ms median in-memory registry + state computation. | Unchanged reads reuse a snapshot. Updating one existing item folds only that item's history. Every optimized result equals replay. |

The byte and count limits are proposed engineering defaults. Measure query text separately and never silently truncate the owner's input. The 300 ms warm retrieval and 100 ms capture p95 targets remain in force. Measure the full read and write paths separately from those budgets. Embeddings, inferred relationships, date semantics, new learnings, MCP and new UI are outside Phase 1. The multilingual misses remain visible for Phase 3.

### File map

| Files | Responsibility |
| --- | --- |
| `core/src/lib.rs`, new `core/src/memory.rs` | Owned snapshot, shared candidate lookup, filing context, waiting notes and Ask bundle |
| `core/src/{ask,extract,filer,library,questions}.rs`, `app/src-tauri/src/lib.rs`, `cli/src/main.rs` | Route callers through the snapshot, preserve public compatibility functions and mutation locks |
| `core/src/index.rs`, new `core/src/index/refresh.rs` | Shared projection encoder, row fingerprints, FTS row ownership, atomic refresh and recovery |
| New `core/src/memory/cache.rs`, `core/src/state.rs` | Warm snapshot reuse, dependency comparison and partition replay using the existing fold |
| `core/tests/{memory_baseline,ask,validate,filer,index_views,store,state,questions,library,eval}.rs`, new `core/tests/memory.rs` | Baselines, replay compatibility, parity, failure injection and migration |
| New `docs/superpowers/reports/2026-12-22-memory-foundation.md` | Results with revision, environment, units and decision for each milestone |

Use the existing test helpers in `core/tests/common/mod.rs`. Leave the recordings in `fixtures/public` untouched. For each task run the named focused test after adding it, observe the stated failure, apply the change, rerun to green and review `git diff --check`. Commit only the named files. Every milestone also runs the gates at the end.

### Navigation

1. [Shared reads](#1a--shared-memory-api) · A1–A3
2. [Bounded planner and filing candidates](#1b--bounded-planner-and-filing-candidates) · B1–B2
3. [Transactional indexing](#1c--transactional-incremental-indexing) · C1–C3
4. [Incremental state and warm reads](#1d--incremental-state-and-warm-reads) · D1–D4, including direct append checks D3a and D3b
5. [Release gates](#release-migration-and-recovery-gates)

## 1A · Shared memory API

### A1. Represent a single observation of the knowledge base

**Files:** create `core/src/memory.rs` and `core/tests/memory.rs`. Export `pub mod memory;` in `core/src/lib.rs`.

- [ ] Start with this test. Run `cargo test -p pith-core --test memory snapshot_matches_replay`. Expect an unresolved module.

```rust
mod common;
use common::*;
use pith_core::{config::Config, entities::Registry, inbox, memory::Memory, state, store};

#[test]
fn snapshot_matches_replay() {
    let (_dir, kb) = setup();
    let n = add(&kb, "Harbor voucher", t0());
    let m = Memory::load(&kb).unwrap();
    let notes = inbox::read_all(&kb).unwrap();
    let k = store::load(&kb).unwrap();
    assert_eq!(m.st, state::compute(&k, &notes, &Registry::from_knowledge(&k)));
    assert_eq!(m.waiting(), vec![n.clone()]);
    let payload = |c: &pith_core::extract::BatchContext| pith_core::extract::request(c).user;
    assert_eq!(payload(&m.filing(&[n], &Config::default())), payload(&ctx(&kb, &notes)));
}
```

- [ ] Add the owned value and keep construction separate from reading files. No connector calls or SQLite handles in the value.

```rust
use crate::{ask::{self, Bundle, QueryPlan}, config::Config, entities::Registry,
    extract::{self, BatchContext}, inbox::{self, Note}, index::Index, kb::Kb,
    records::Outcome, state::{self, State}, store::{self, Knowledge}};
use anyhow::Result;
use std::collections::HashSet;

pub struct Memory {
    pub notes: Vec<Note>,
    pub k: Knowledge,
    pub reg: Registry,
    pub st: State,
}

impl Memory {
    pub fn load(kb: &Kb) -> Result<Self> {
        Ok(Self::from_parts(inbox::read_all(kb)?, store::load(kb)?))
    }
    pub fn from_parts(notes: Vec<Note>, k: Knowledge) -> Self {
        let reg = Registry::from_knowledge(&k);
        let st = state::compute(&k, &notes, &reg);
        Self { notes, k, reg, st }
    }
    pub fn waiting(&self) -> Vec<Note> {
        let filed: HashSet<_> = self.k.filed.iter()
            .filter(|l| !matches!(l.outcome, Outcome::Failed { .. }))
            .map(|l| &l.note).collect();
        self.notes.iter().filter(|n| !filed.contains(&n.id)).cloned().collect()
    }
    pub fn filing(&self, batch: &[Note], cfg: &Config) -> BatchContext {
        extract::gather(&self.k, &self.notes, batch, &self.reg, &self.st, cfg)
    }
    pub fn retrieve(&self, idx: &Index, plan: &QueryPlan, budget: usize) -> Result<Bundle> {
        ask::try_retrieve(idx, &self.st, &self.reg, plan, &self.waiting(), budget)
    }
}
```

- [ ] Rerun A1. Expect one pass. Commit `Introduce an owned memory snapshot with replay parity`.

### A2. Route Ask and filing through the same API

**Files:** `core/src/ask.rs`, `core/src/filer.rs`, `core/tests/memory.rs`.

- [ ] Add a test that separates all-device Ask visibility from the device-local filing queue.

```rust
#[test]
fn cross_device_waiting_is_visible_to_ask() {
    use pith_core::{ask::{Mode, QueryPlan}, filer, index::{self, Index}};
    let (_dir, kb) = setup();
    let mut n = add(&kb, "remote voucher", t0());
    n.device = "remote".into();
    let m = Memory::from_parts(vec![n.clone()], Default::default());
    assert!(filer::pending(&kb, &m.k, &m.notes).is_empty());
    index::rebuild(&kb, &m.k, &m.notes, &m.st).unwrap();
    let p = QueryPlan { mode: Mode::Search, terms: vec!["voucher".into()],
        entities: vec![], types: vec![], from: None, to: None };
    let b = m.retrieve(&Index::open(&kb).unwrap(), &p, 6000).unwrap();
    assert!(b.items.iter().any(|i| i.kind == "unfiled" && i.id == n.id.as_str()));
}
```

- [ ] Run `cargo test -p pith-core --test memory --test ask --test filer` as a characterization gate. Verify `rg -n 'state::compute|store::load' core/src/{ask,filer}.rs` exposes both duplicate loads before refactoring.
- [ ] In `ask::ask` replace the load through bundle creation with this block. Keep the existing verified answer call and error contexts. Keep `try_retrieve` public and fallible.

```rust
let m = crate::memory::Memory::load(kb)?;
let planned = plan(model, question, &m.reg, now.date_naive()).context("planning the lookup")?;
let bundle = m.retrieve(&Index::open(kb)?, &planned, cfg.bundle_budget_tokens)
    .context("retrieving from the index")?;
```

- [ ] Add a trailing `m: &crate::memory::Memory` parameter to private `file_batch_locked`. Replace the pre-batch load with the bindings below. Use `m.filing(batch, cfg)` for the first request. Replace the retry gather with `let ctx2 = m.filing(&subset, cfg);`. Keep validation and conflict checks against this same snapshot.

```rust
let reg = &m.reg;
let st = &m.st;
let ctx = m.filing(batch, cfg);
```

- [ ] In public `file_batch` load once after acquiring the existing lock and pass `&m`. In `run_once` keep the current inexpensive queue check. Only after choosing a nonempty batch move the existing vectors into the snapshot. Preserve the separate post-write refresh, including any inbox captures made during inference.

```rust
batch.map(|b| {
    let m = crate::memory::Memory::from_parts(notes, k);
    file_batch_locked(kb, model, cfg, &b, now, &m)
}).transpose()
```

- [ ] Verify with `cargo test -p pith-core --test memory --test ask --test filer --test eval`. Inspect `file_batch_locked` for any remaining `all` or `k` references and use `m.notes` or `m.k`. Remove imports only when unused. Commit `Share request snapshots between Ask and filing`.

### A3. Consolidate read-only consumers and keep owner edits isolated

**Files:** `core/src/{library,questions}.rs`, `app/src-tauri/src/lib.rs`, `cli/src/main.rs` and `core/tests/memory.rs`.

- [ ] Add and run `cargo test -p pith-core --test memory bridge_parity`. This is a behavior-preserving refactor. Require the test to pass before and after.

```rust
#[test]
fn bridge_parity() {
    let (_d, kb) = setup();
    add(&kb, "A pending note", t0());
    let m = Memory::load(&kb).unwrap();
    let (notes, k, reg, st) = pith_core::library::load_world(&kb).unwrap();
    assert_eq!((&notes, &k, &st), (&m.notes, &m.k, &m.st));
    assert_eq!(pith_core::questions::derive(&k, &reg, &st),
               pith_core::questions::derive(&m.k, &m.reg, &m.st));
}
```

- [ ] In `library::load_world` destructure the value and return the existing tuple. In `questions::world` convert the same fields to the existing owned `World`. Never let preview replacements mutate shared cached state.

```rust
let crate::memory::Memory { notes, k, reg, st } = crate::memory::Memory::load(kb)?;
Ok((notes, k, reg, st))
```

- [ ] Replace repeated read blocks in desktop `read_counts`, `questions_list`, `questions_answer` (locate by `questions::derive`), `batches_list` and CLI `status` and `run_questions` with the matching destructure. Preserve the local variable names and existing worker thread boundary.

```rust
let (notes, knowledge, registry, computed) = pith_core::library::load_world(&kb)?;
```

- [ ] Run `cargo test -p pith-core -p pith` and `cargo check -p pith-app` with frontend dependencies installed. Require the original replay case count and unchanged prompts. Commit `Use shared memory loading for desktop and CLI readers`.

## 1B · Bounded planner and filing candidates

### B1. Rank names and aliases under a serialized limit

**Files:** `core/src/memory.rs`, `core/src/ask.rs`, `core/tests/memory_baseline.rs`.

- [ ] Append the following fast regression. Run `cargo test -p pith-core --test memory_baseline bounded_planner`. Expect the old planner to exceed both limits.

```rust
#[test]
fn bounded_planner() {
    let (_, mut k) = history(1000);
    let id = entity_id(EntityKind::Item, "Review inventory 999");
    k.entities.push(EntityRecord {
        batch: BatchId::new("b_alias"), status: Status::Confirmed, at: t0() + secs(60000),
        op: EntityOp::Alias { id, alias: "Kiểm kê cuối".into() },
    });
    let reg = Registry::from_knowledge(&k);
    for (query, required) in [("Harbor voucher", "Harbor voucher UI"),
                              ("Kiểm kê cuối", "Review inventory 999")] {
        let req = ask::plan_request(query, &reg, t0().date_naive());
        let v: serde_json::Value = serde_json::from_str(&req.user).unwrap();
        let names = v["entities"].as_array().unwrap();
        assert!(names.len() <= 64 && serde_json::to_vec(names).unwrap().len() <= 8192);
        assert!(names.iter().any(|n| n.as_str() == Some(required)));
        assert_eq!(v["question"], query);
    }
}
```

- [ ] Implement the shared lexical selector. Give direct whole-name and alias mentions priority, then token overlap, then stable ID. Fold Unicode through Pith's existing helper. No fuzzy identity changes. Skip empty candidates. For large registries keep only the best 64 during ranking.

```rust
use crate::{entities::Entity, text::fold};
use std::{cmp::Reverse, collections::BTreeSet};

pub(crate) fn ranked<'a>(reg: &'a Registry, text: &str) -> Vec<&'a Entity> {
    let q = fold(text);
    let split = |c: char| !c.is_alphanumeric();
    let words: BTreeSet<_> = q.split(split).filter(|s| s.chars().count() >= 2).collect();
    let mut best = BTreeSet::new();
    for e in reg.all() {
        let score = std::iter::once(&e.name).chain(&e.aliases).map(|name| {
            let n = fold(name);
            let exact = extract::appears(&q, &n);
            let overlap = n.split(split).filter(|w| words.contains(*w))
                .collect::<BTreeSet<_>>().len();
            (exact, overlap)
        }).max().unwrap_or_default();
        if score == (false, 0) { continue; }
        best.insert((Reverse(score), &e.id));
        if best.len() > 64 { best.pop_last(); }
    }
    best.into_iter().filter_map(|(_, id)| reg.get(id)).collect()
}

pub(crate) fn planner_names<'a>(reg: &'a Registry, text: &str) -> Vec<&'a str> {
    let small: Vec<_> = reg.all().take(65).map(|e| e.name.as_str()).collect();
    if small.len() <= 64 && serde_json::to_vec(&small).unwrap().len() <= 8192 {
        return small;
    }
    let mut names = Vec::new();
    let mut used = 2;
    for e in ranked(reg, text) {
        let name = e.name.as_str();
        if name.len() > 8190 || names.contains(&name) { continue; }
        let cost = serde_json::to_vec(name).unwrap().len() + usize::from(!names.is_empty());
        if used + cost <= 8192 {
            names.push(name);
            used += cost;
        }
    }
    names
}
```

- [ ] In `ask::plan_request` replace only the `let names` line with `let names = crate::memory::planner_names(reg, question);`. Keep order, schema, prompt and JSON keys identical on small registries. Preserve questions without identified anchors, including “what is everyone doing?”.
- [ ] Add this second test. It exercises the JSON byte budget independently of the count limit, escaped names and repeated determinism.

```rust
#[test]
fn planner_limits_encoded_bytes() {
    let mut k = Knowledge::default();
    for i in 0..40 {
        let name = format!("Harbor {} {i}", "ế\"".repeat(120));
        k.entities.push(EntityRecord {
            batch: BatchId::new("long"), at: t0(), status: Status::Confirmed,
            op: EntityOp::Create { id: entity_id(EntityKind::Item, &name),
                                   kind: EntityKind::Item, name },
        });
    }
    let reg = Registry::from_knowledge(&k);
    let request = || ask::plan_request("Harbor", &reg, t0().date_naive()).user;
    let first = request();
    assert_eq!(first, request());
    let v: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert!(!v["entities"].as_array().unwrap().is_empty());
    assert!(serde_json::to_vec(&v["entities"]).unwrap().len() <= 8192);
}
```

- [ ] Run `cargo test -p pith-core --test memory_baseline --test ask --test eval`. Check both budget tests and all replay keys. Commit `Bound planner names by count and encoded bytes`.

### B2. Surface historical candidates during filing without granting identity

**Files:** `core/src/extract.rs`, `core/tests/memory_baseline.rs`.

- [ ] Add and run `cargo test -p pith-core --test memory_baseline older_project_items`. The existing gatherer misses both titles.

```rust
#[test]
fn older_project_items() {
    let (notes, k) = history(30);
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let mut n = notes[29].clone();
    n.id = NoteId::new("n_update");
    n.text = "Harbor voucher feature stopped by compliance".into();
    let c = extract::gather(&k, &notes, &[n], &reg, &st, &Config::default());
    let has = |i: usize| c.entities.iter().any(|e| e.name == notes[i].text);
    assert!(has(0) && has(1));
    assert!(!has(2) && !has(3));
    assert!(c.open_items.is_empty());
}
```

- [ ] In `extract::gather` after explicit mentions and keys, before constructing `people`, add a bounded supplement. Scope it to a project explicitly named in each source note. Require an additional shared topic word. Exclude items from unrelated projects. Explicitly named entities remain in the original map. Keep the existing open-item semantics.

```rust
let mut extra = 0;
if k.filed.len() > RECENT_NOTES {
    for p in &notes {
        let q = fold(&p.note.text);
        for e in crate::memory::ranked(reg, &q) {
            if extra >= 8 { break; }
            if e.kind != EntityKind::Item || matched.contains_key(&e.id) { continue; }
            let Some(project) = state.items.get(&e.id)
                .and_then(|it| it.project.as_ref()).and_then(|id| reg.get(id)) else { continue };
            let names = std::iter::once(&project.name).chain(&project.aliases)
                .map(|s| fold(s)).collect::<Vec<_>>();
            if !names.iter().any(|n| appears(&q, n)) { continue; }
            let title = fold(&e.name);
            let topic = title.split(|c: char| !c.is_alphanumeric()).any(|w| {
                w.chars().count() >= 3 && appears(&q, w)
                    && !names.iter().any(|n| appears(n, w))
            });
            if topic {
                matched.insert(e.id.clone(), summary(e));
                extra += 1;
            }
        }
    }
}
```

- [ ] Preserve `validate::supported` and the verbatim-quote gate. A candidate is discovery context. Never silently merge or assign a parent. Run `cargo test -p pith-core --test memory_baseline --test validate --test questions --test eval`. Require the literal control, both in-project titles and no Meadow match. Do not assert that a multilingual paraphrase now succeeds.
- [ ] Benchmark selector CPU separately in D4. This first selector bounds output but still scans the registry. Commit `Include completed same-project candidates in filing context`.

## 1C · Transactional incremental indexing

Keep `index::rebuild` as the explicit repair and migration path. Use one shared encoder for both rebuild and reconciliation. Compare content using a durable manifest keyed by (kind, ID). A manifest scan is linear in this milestone. Measure actual elapsed time independently from the number of writes. Record both costs. Never use a largest timestamp as a sync cursor. The earliest completed batch can win after a later device import.

### C1. Introduce a versioned projection and stable FTS ownership

**Files:** `core/src/index.rs`, new `core/src/index/refresh.rs`, `core/tests/index_views.rs`.

- [ ] Append this migration test. Run `cargo test -p pith-core --test index_views projection_schema`. Expect version zero before the change.

```rust
#[test]
fn projection_schema() {
    let (_d, kb, _) = filed_kb();
    filer::rebuild(&kb).unwrap();
    let db = rusqlite::Connection::open(kb.pith_dir().join("index.sqlite")).unwrap();
    let count = |q: &str| db.query_row(q, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("PRAGMA user_version"), 1);
    assert_eq!(count("SELECT count(*) FROM manifest"),
        count("SELECT (SELECT count(*) FROM notes)+(SELECT count(*) FROM facts)+(SELECT count(*) FROM items)"));
    assert_eq!(count("SELECT count(*) FROM search"), 7);
    assert_eq!(count("SELECT count(*) FROM manifest m JOIN search s ON s.rowid=m.search_id
                      AND s.kind=m.kind AND s.ref_id=m.id"), 7);
    assert_eq!(count("SELECT count(*) FROM checkpoint WHERE length(source)=32"), 1);
}
```

- [ ] Extend `SCHEMA` in `index.rs`. Leave the existing tables and tokenizer intact. Use SQLite-assigned row IDs for search and record the mapping in the same transaction.

```sql
CREATE TABLE manifest(
  kind TEXT NOT NULL, id TEXT NOT NULL, digest BLOB NOT NULL,
  search_id INTEGER UNIQUE, PRIMARY KEY(kind,id)
) WITHOUT ROWID;
CREATE TABLE checkpoint(singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                        source BLOB NOT NULL);
PRAGMA user_version=1;
```

- [ ] Add `mod refresh;` to `index.rs`. In `index/refresh.rs` implement deterministic input fingerprints. Hash the winning loaded records, ordered entity operations, effective filing outcomes, completed batch map and all note metadata including local timestamp offsets. Use the same routine on read and write. Local warnings are reported separately. D3 checks the local-day inputs during reuse. Profile the cost of hashing separately.

```rust
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn digest(value: &impl serde::Serialize) -> Result<Vec<u8>> {
    let mut h = Sha256::new();
    serde_json::to_writer(&mut h, value)?;
    Ok(h.finalize().to_vec())
}

pub(super) fn source(k: &Knowledge, notes: &[Note]) -> Result<Vec<u8>> {
    let mut h = Sha256::new();
    serde_json::to_writer(&mut h, &(1u32, &k.records, &k.entities, &k.filed, &k.batch_ends))?;
    for n in notes {
        serde_json::to_writer(&mut h, &(&n.id, &n.device, n.captured_at, &n.text))?;
    }
    Ok(h.finalize().to_vec())
}
```

- [ ] Move the current three prepared insert loops from `index::rebuild` into `refresh::apply` below. Preserve exact extraction of canonical entities (including speaker), effective date fallback, FTS text, status and item due range start. Move the existing `reg`, `canon`, `filed` and `captured` bindings with the loops. `rebuild` should still own temp-file creation, schema, transaction commit, connection close and rename. Call `refresh::apply(&tx, k, notes, state)?;` inside its transaction.

```rust
type Previous = BTreeMap<(String,String), (Vec<u8>, Option<i64>)>;

fn remove(tx: &rusqlite::Transaction<'_>, kind: &str, id: &str, row: Option<i64>) -> Result<()> {
    let sql = match kind {
        "note" => "DELETE FROM notes WHERE id=?1",
        "fact" => "DELETE FROM facts WHERE id=?1",
        "item" => "DELETE FROM items WHERE id=?1",
        _ => anyhow::bail!("unknown projection kind"),
    };
    anyhow::ensure!(tx.execute(sql, [id])? == 1, "missing projection row");
    if let Some(row) = row {
        let deleted = tx.execute("DELETE FROM search WHERE rowid=?1 AND kind=?2 AND ref_id=?3",
                                params![row,kind,id])?;
        anyhow::ensure!(deleted == 1, "invalid search mapping");
    }
    tx.execute("DELETE FROM manifest WHERE kind=?1 AND id=?2", params![kind,id])?;
    Ok(())
}

fn put(tx: &rusqlite::Transaction<'_>, old: &mut Previous, kind: &str, id: &str,
       fingerprint: Vec<u8>, text: Option<&str>, insert: impl FnOnce() -> rusqlite::Result<usize>)
       -> Result<usize> {
    if let Some((prior, row)) = old.remove(&(kind.to_owned(), id.to_owned())) {
        if prior == fingerprint { return Ok(0); }
        remove(tx, kind, id, row)?;
    }
    insert()?;
    let row = if let Some(s) = text {
        tx.prepare_cached("INSERT INTO search(kind,ref_id,text) VALUES (?1,?2,?3)")?
            .execute(params![kind,id,s])?;
        Some(tx.last_insert_rowid())
    } else { None };
    tx.prepare_cached("INSERT INTO manifest(kind,id,digest,search_id) VALUES (?1,?2,?3,?4)")?
        .execute(params![kind,id,fingerprint,row])?;
    Ok(1)
}
```

- [ ] Use this exact signature and transaction prelude. Count logical changed rows once. A change to an existing fact counts as one logical row even when the FTS entry is replaced.

```rust
pub(super) fn apply(tx: &rusqlite::Transaction<'_>, k: &Knowledge,
                    notes: &[Note], state: &State) -> Result<usize> {
    let mut old = tx.prepare("SELECT kind,id,digest,search_id FROM manifest")?
        .query_map([], |r| Ok(((r.get(0)?,r.get(1)?),(r.get(2)?,r.get(3)?))))?
        .collect::<rusqlite::Result<Previous>>()?;
    let mut changed = 0;
```

- [ ] Keep `n_ins`, `f_ins`, `i_ins`. Remove `s_ins`. Inside the three loops replace each old execute block with its matching block below. The fact JSON already carries the operation, type, quote, status and note ID. Canonical identities and fallback dates are additional inputs.

```rust
// notes
let filed_flag = filed.contains(&n.id) as i64;
let at = n.captured_at.to_rfc3339();
changed += put(tx, &mut old, "note", n.id.as_str(),
    digest(&(&n.device, &at, &n.text, filed_flag))?, Some(&n.text),
    || n_ins.execute(params![n.id.as_str(), n.device, at, n.text, filed_flag]))?;

// facts
let json = serde_json::to_string(f)?;
changed += put(tx, &mut old, "fact", f.id.as_str(),
    digest(&(&json, &entity, from, to))?, Some(&f.quote),
    || f_ins.execute(params![f.id.as_str(), f.note.as_str(), f.body.type_name(), op,
        entity, from.to_string(), to.to_string(), f.quote, tag(&f.status), json]))?;

// items
let due = it.due.as_ref().map(|w| day(w).0.to_string());
changed += put(tx, &mut old, "item", id.as_str(),
    digest(&(&it.owner, it.status, it.since, &due, &it.project, it.confirmed))?, None,
    || i_ins.execute(params![id.as_str(), it.owner.as_ref().map(|o| o.as_str()),
        tag(&it.status), it.since.map(|d| d.to_string()), due,
        it.project.as_ref().map(|p| p.as_str()), it.confirmed as i64]))?;
```

- [ ] Close `apply` after the three loops. Any error drops the uncommitted transaction. Retain the existing full rebuild test for an unremovable temporary path.

```rust
    changed += old.len();
    for ((kind,id), (_,row)) in old { remove(tx, &kind, &id, row)?; }
    tx.execute("INSERT INTO checkpoint(singleton,source) VALUES(1,?1)
        ON CONFLICT(singleton) DO UPDATE SET source=excluded.source
        WHERE checkpoint.source<>excluded.source", [source(k, notes)?])?;
    Ok(changed)
}
```

- [ ] Run `cargo test -p pith-core --test index_views --test ask`. Require valid row mappings, existing deterministic rebuild and existing index error propagation. Commit `Version SQLite projections and record FTS ownership`.

### C2. Reconcile after writes and prove rollback

**Files:** `core/src/index.rs`, `core/src/filer.rs`, `core/tests/index_views.rs`.

- [ ] Add both tests. Run `cargo test -p pith-core --test index_views refresh_`. Expect unresolved `refresh_locked`.

```rust
#[test]
fn refresh_delta_and_legacy() {
    use pith_core::{index, library};
    let (_d, kb, _) = filed_kb();
    let (mut notes, k, _, st) = library::load_world(&kb).unwrap();
    let refresh = |ns: &[Note]| index::refresh_locked(&kb, &k, ns, &st).unwrap();
    assert_eq!(refresh(&notes), Some(0));
    notes[0].text = "brandnewtoken".into();
    assert_eq!(refresh(&notes), Some(1));
    assert_eq!(refresh(&notes), Some(0));
    let hits = Index::open(&kb).unwrap().search("brandnewtoken", 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, notes[0].id.as_str());
    rusqlite::Connection::open(kb.pith_dir().join("index.sqlite")).unwrap()
        .execute_batch("PRAGMA user_version=0").unwrap();
    assert_eq!(refresh(&notes), None);
    assert_eq!(refresh(&notes), Some(0));
}

#[test]
fn refresh_rolls_back() {
    use pith_core::{index, library};
    let (_d, kb, _) = filed_kb();
    let (mut notes, k, _, st) = library::load_world(&kb).unwrap();
    let db = rusqlite::Connection::open(kb.pith_dir().join("index.sqlite")).unwrap();
    let stamp = || db.query_row("SELECT source FROM checkpoint", [], |r| r.get::<_,Vec<u8>>(0)).unwrap();
    let before = stamp();
    db.execute_batch("CREATE TRIGGER stop_refresh BEFORE UPDATE ON checkpoint
                      BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    notes[0].text = "rollbacktoken".into();
    assert!(index::refresh_locked(&kb, &k, &notes, &st).is_err());
    assert_eq!(stamp(), before);
    assert!(Index::open(&kb).unwrap().search("rollbacktoken", 5).unwrap().is_empty());
    db.execute_batch("DROP TRIGGER stop_refresh").unwrap();
    assert_eq!(index::refresh_locked(&kb, &k, &notes, &st).unwrap(), Some(1));
}
```

- [ ] Add the lower-level writer next to `index::rebuild`. Tests use single-writer disposable KBs. All production callers must already own `filer::write_lock`. A newer schema must fail closed. Never catch arbitrary lock, disk or trigger failures as permission to replace an index.

```rust
pub fn refresh_locked(kb: &Kb, k: &Knowledge, notes: &[Note], state: &State)
    -> Result<Option<usize>> {
    let file = path(kb);
    if !file.try_exists()? { rebuild(kb,k,notes,state)?; return Ok(None); }
    let mut db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 {
        drop(db);
        rebuild(kb,k,notes,state)?;
        return Ok(None);
    }
    anyhow::ensure!(version == 1, "unsupported index version {version}");
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed = refresh::apply(&tx,k,notes,state)?;
    tx.commit()?;
    Ok(Some(changed))
}
```

- [ ] Keep `filer::rebuild_locked` as explicit full repair. Replace only the call to `rebuild_locked(kb)?` inside `after_write_locked` with the block below. Preserve Git commit after both projections succeed. Keep the existing view pruning and content comparisons. Full Markdown rendering remains a separate measured cost.

```rust
let m = crate::memory::Memory::load(kb)?;
index::refresh_locked(kb, &m.k, &m.notes, &m.st)?;
views::write_all(kb, &m.st, &m.reg, &m.notes)?;
```

- [ ] Add a production-path test proving an owner retraction deletes the fact and its search entry while preserving the original note. Check undo and a fresh rebuild return the same results. Run `cargo test -p pith-core --test index_views --test questions --test filer --test store`.

```rust
#[test]
fn refresh_retract_undo() {
    use pith_core::questions;
    let (_d, kb, _) = filed_kb();
    let search = || Index::open(&kb).unwrap().search("weekly releases", 10).unwrap()
        .into_iter().map(|h| (h.kind,h.id)).collect::<Vec<_>>();
    let before = search();
    let id = Index::open(&kb).unwrap().facts_where(&FactFilter::default()).unwrap()
        .into_iter().find(|f| f.quote.contains("weekly releases")).unwrap().id;
    let b = questions::retract(&kb, &id, t0()+secs(700)).unwrap();
    assert_eq!(search().iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["note"]);
    questions::undo_batch(&kb, &b, t0()+secs(701)).unwrap();
    assert_eq!(search(), before);
    filer::rebuild(&kb).unwrap();
    assert_eq!(search(), before);
}
```

- [ ] Commit `Reconcile changed SQLite and FTS rows atomically after writes`.

### C3. Reject stale projections and recover without blocking on inference

**Files:** `core/src/{index,memory,ask,library}.rs`, `core/tests/memory.rs`.

- [ ] Add the stale-read test below. Run `cargo test -p pith-core --test memory stale_index`. Expect a missing checked reader.

```rust
#[test]
fn stale_index_is_rejected() {
    use pith_core::{filer, index::Index};
    let (_d,kb) = setup();
    filer::rebuild(&kb).unwrap();
    let prior = Memory::load(&kb).unwrap();
    let pinned = Index::checked(&kb, &prior.k, &prior.notes).unwrap();
    add(&kb, "new evidence", t0());
    let next = Memory::load(&kb).unwrap();
    assert!(Index::checked(&kb, &next.k, &next.notes).is_err());
    assert!(pinned.search("evidence", 5).unwrap().is_empty());
    drop(pinned);
    filer::rebuild(&kb).unwrap();
    assert!(Index::checked(&kb, &next.k, &next.notes).is_ok());
}
```

- [ ] Add a checked reader in `impl Index`. Pin one short read transaction for checkpoint verification and local retrieval. Drop the index before invoking the answer model. Leave raw `Index::open` available for low-level tests and rebuild inspection.

```rust
pub fn checked(kb: &Kb, k: &Knowledge, notes: &[Note]) -> Result<Self> {
    let expected = refresh::source(k,notes)?;
    let idx = Self::open(kb)?;
    idx.conn.execute_batch("BEGIN DEFERRED")?;
    let version: i64 = idx.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    anyhow::ensure!(version == 1, "index migration required");
    let actual: Vec<u8> = idx.conn.query_row(
        "SELECT source FROM checkpoint WHERE singleton=1", [], |r| r.get(0))?;
    anyhow::ensure!(actual == expected, "stale index");
    Ok(idx)
}
```

- [ ] Preserve usability of Ask with newly captured, unfiled notes. On a missing or stale projection first try a nonblocking writer lease. Re-read sources under the lease. If another writer holds it, return a clear retryable freshness error. Never serve old facts, block a reader behind an LLM call, or publish an old snapshot over a later writer. Failed repair must include the underlying cause and the explicit `pith rebuild` recovery hint. On a genuine model or SQL failure propagate the error. Use the following reader wrapper in `memory.rs`.

```rust
pub fn consistent(kb: &Kb) -> Result<(Memory,Index)> {
    use anyhow::Context;
    use fs4::FileExt;
    let m = Memory::load(kb)?;
    if let Ok(idx) = Index::checked(kb,&m.k,&m.notes) { return Ok((m,idx)); }
    let lease = std::fs::OpenOptions::new().create(true).write(true).truncate(false)
        .open(kb.pith_dir().join("write.lock"))?;
    FileExt::try_lock(&lease).map_err(|e| anyhow::anyhow!("memory refresh busy, retry: {e:?}"))?;
    let current = Memory::load(kb)?;
    crate::index::refresh_locked(kb,&current.k,&current.notes,&current.st)
        .context("cannot refresh memory, inspect the error and run pith rebuild if damaged")?;
    let idx = Index::checked(kb,&current.k,&current.notes)?;
    Ok((current,idx))
}
```

- [ ] Use `let (current, idx) = crate::memory::consistent(kb)?;` **after** Ask planning. If the loaded knowledge or notes changed during planning, drop the index, replan once with the current registry, recheck and decline on repeated change. Build the bundle inside a block so the SQLite reader ends before `answer`. In `library::search_notes` use `crate::memory::consistent(kb)?.1.search(query, limit)`. Confirm missing-index tests expect either recovery or a typed error and never silent empty results.

```rust
let mut m = crate::memory::Memory::load(kb)?;
let mut retries = 0;
let bundle = loop {
    let planned = plan(model, question, &m.reg, now.date_naive()).context("planning the lookup")?;
    let (current, idx) = crate::memory::consistent(kb)?;
    if current.k == m.k && current.notes == m.notes {
        break current.retrieve(&idx, &planned, cfg.bundle_budget_tokens)
            .context("retrieving from the index")?;
    }
    drop(idx);
    anyhow::ensure!(retries == 0, "memory changed during planning, retry");
    retries += 1;
    m = current;
};
```

- [ ] Extend the stale test with `let (current, idx) = pith_core::memory::consistent(&kb).unwrap(); assert_eq!(current.notes, next.notes); drop(idx);` immediately after dropping `pinned`. Run `cargo test -p pith-core --test memory --test ask --test library --test eval`. Confirm no lock survives into inference. Commit `Verify SQLite freshness and repair stale reads from completed records`.

## 1D · Incremental state and warm reads

This milestone optimizes repeated reads and the expensive chronological fold. Keep the file loaders as the authority for partial batches, duplicate winners, undo and external changes. Explicitly measure remaining linear work (parsing, registry reconstruction, correction resolution, row comparison and Markdown rendering). No claim of constant-time writes.

### D1. Split effective history from the chronological fold

**Files:** `core/src/state.rs` and `core/tests/state.rs`.

- [ ] Add this test and run `cargo test -p pith-core --test state partitioned_item`. Expect missing `advance`. The previous state is part of the input, and a backdated fact must be sorted by effective time.

```rust
#[test]
fn partitioned_item() {
    let event = |id, n, i, day, status| fact(id,n,"b",item(ItemOp::Status,i,None,Some(status)),Some(d(day)),0);
    let mut k = knowledge(vec![
        event("a","n1","item/abc-1",5,ItemStatus::Done),
        event("b","n2","item/xyz-2",1,ItemStatus::Open),
    ], base_entities());
    let notes = vec![note("n1",5), note("n2",1), note("n3",6)];
    let old = pith_core::memory::Memory::from_parts(notes.clone(), k.clone());
    k.records.push(event("c","n3","item/abc-1",2,ItemStatus::Blocked));
    let reg = Registry::from_knowledge(&k);
    let (next, folded) = pith_core::state::advance(&old,&k,&notes,&reg);
    assert_eq!(next, compute(&k,&notes,&reg));
    assert_eq!(folded, 2);
    assert_eq!(next.items[&eid("item/abc-1")].status, ItemStatus::Done);
}
```

- [ ] In `state.rs` extract the current `compute` body from `let originals` through the final `State` expression into `fold_effective`. Preserve all sort keys, trace handling, original-versus-corrected field comparisons and the existing `attach_retracted` behavior. Keep the original public signature. Reuse the current `Ctx` initialization inside the helper.

```rust
pub fn compute(k: &Knowledge, notes: &[Note], reg: &Registry) -> State {
    let (facts, retracted, work_merges) = effective_facts(k);
    fold_effective(k, notes, reg, facts, retracted, work_merges)
}

fn fold_effective(k: &Knowledge, notes: &[Note], reg: &Registry,
    facts: BTreeMap<FactId, Fact>, retracted: Vec<Fact>,
    work_merges: BTreeMap<FactId, WorkMerge>) -> State {
    let ctx = Ctx { reg };
```

- [ ] Implement a conservative partitioner. Recompute global correction precedence and live work pairs using the existing code. Group item events by canonical item. Treat all other types as one partition until per-type dependency boundaries have their own parity tests. Refresh both old and new keys for replacements. Revisit every model-retracted trace on both sides. For safety use full replay when historical registry mappings or original field semantics may have changed.

```rust
pub fn advance(old: &crate::memory::Memory, k: &Knowledge, notes: &[Note], reg: &Registry)
    -> (State, usize) {
    use std::collections::BTreeSet;
    let full = || (compute(k,notes,reg), k.records.len());
    let stamps = |ns: &[Note]| ns.iter().map(|n|
        (n.id.clone(), (n.captured_at.timestamp(), n.captured_at.timestamp_subsec_nanos(),
                        n.captured_at.offset().local_minus_utc())))
        .collect::<BTreeMap<_,_>>();
    let now = stamps(notes);
    let previous = stamps(&old.notes);
    if old.k.records.iter().any(|r| matches!(r,Record::Fact(f)
        if !previous.contains_key(&f.note) && now.contains_key(&f.note))) { return full(); }
    if previous.iter().any(|(id,t)| now.get(id) != Some(t)) { return full(); }

    let (facts, removed, pairs) = effective_facts(k);
    let original = |r: &Record| match r {
        Record::Fact(f) => Some((f.id.clone(), f.body.clone())), _ => None,
    };
    let old_bodies: BTreeMap<_,_> = old.k.records.iter().filter_map(original).collect();
    let mut overwritten = BTreeSet::new();
    for r in &k.records {
        if let Record::Fact(f) = r {
            if old_bodies.get(&f.id).is_some_and(|b| b != &f.body) {
                overwritten.insert(f.id.clone());
            }
        }
    }
    let key = |f: &Fact, registry: &Registry| match &f.body {
        FactBody::Item { item, .. } =>
            Some(registry.get(item).map_or_else(|| item.clone(), |e| e.id.clone())),
        _ => None,
    };
    let mut dirty = BTreeSet::new();
    for (id,f) in &old.st.facts {
        let changed_entity = f.body.entities().into_iter().chain(f.speaker.clone())
            .any(|e| old.reg.get(&e) != reg.get(&e));
        if facts.get(id) != Some(f) || changed_entity || overwritten.contains(id) {
            dirty.insert(key(f,&old.reg));
            if let Some(new) = facts.get(id) { dirty.insert(key(new,reg)); }
        }
    }
    for (id,f) in &facts {
        if !old.st.facts.contains_key(id) { dirty.insert(key(f,reg)); }
    }
    // A model-retracted fact is absent from State::facts but can mark a row
    // unconfirmed. Revisit the old partition when the trace disappears.
    let old_has_retractions = old.k.records.iter().any(|r| matches!(r,
        Record::Correction(c) if matches!(c.op, CorrectionOp::Retract { .. })
            && c.source != CorrectionSource::Owner));
    if old_has_retractions {
        for f in effective_facts(&old.k).1 { dirty.insert(key(&f,&old.reg)); }
    }
    for f in &removed { dirty.insert(key(f,reg)); }
    let selected = facts.iter().filter(|(_,f)| dirty.contains(&key(f,reg)))
        .map(|(id,f)| (id.clone(),f.clone())).collect::<BTreeMap<_,_>>();
    let folded = selected.len() + removed.len();
    let mut next = fold_effective(k,notes,reg,selected,removed,pairs);
    for (id,it) in &old.st.items {
        if !dirty.contains(&Some(id.clone())) { next.items.insert(id.clone(),it.clone()); }
    }
    if !dirty.contains(&None) {
        next.decisions = old.st.decisions.clone();
        next.shipped = old.st.shipped.clone();
        next.metrics = old.st.metrics.clone();
        next.meetings = old.st.meetings.clone();
        next.ideas = old.st.ideas.clone();
    }
    next.facts = facts;
    (next,folded)
}
```

- [ ] Run `cargo test -p pith-core --test state`. Require the new test and every existing ordering, correction, assignment, metric and work-merge test to pass. Commit `Reuse unaffected item histories during chronological folding`.

### D2. Exercise correction chains and device winners against the oracle

**Files:** `core/tests/state.rs`, `core/tests/store.rs`.

- [ ] Extend the existing test-only `run` helper in `core/tests/state.rs`. Every existing fixture now compares every prefix against a full replay. Use `compute` directly for expected values to avoid recursive tests. Check the reverse transition as well so deleting or losing an authoritative record is covered.

```rust
fn run(k: &Knowledge, notes: &[Note]) -> pith_core::state::State {
    use pith_core::{memory::Memory, state::advance};
    let mut m = Memory::from_parts(notes.to_vec(), Knowledge {
        records: Vec::new(), ..k.clone()
    });
    for end in (1..=k.records.len()).chain((0..k.records.len()).rev()) {
        let mut next = k.clone();
        next.records.truncate(end);
        let reg = Registry::from_knowledge(&next);
        let (st, _) = advance(&m,&next,notes,&reg);
        assert_eq!(st,compute(&next,notes,&reg),"record prefix {end}");
        m = Memory { notes: notes.to_vec(), k: next, reg, st };
    }
    compute(k,notes,&Registry::from_knowledge(k))
}
```

- [ ] Add an actual late-arriving earlier winner in `core/tests/store.rs`. Both device handles point at the same root. Reuse the file's `write` helper. Check that an incomplete batch makes no contribution before the end marker and that a new winner removes the previous fact.

```rust
#[test]
fn late_device_winner_matches_full_replay() {
    use pith_core::{entities::Registry, memory::Memory, state};
    let tmp = tempfile::tempdir().unwrap();
    let a = kb_for(tmp.path(), "d_a");
    let b = kb_for(tmp.path(), "d_b");
    let n = NoteId::new("n_conflict");
    let loser = write(&a, &n, "2026-12-12T12:00:00+07:00");
    let prior = Memory::from_parts(vec![],load(&a).unwrap());
    let partial = BatchId::new("b_partial");
    let at = "2026-12-12T09:00:00+07:00";
    append_batch_without_end_marker(&b,&partial,&[Record::Fact(fact(&partial,&n,at))],
        &[], &[filed(&n,&partial,at)], t(at)).unwrap();
    assert_eq!(load(&a).unwrap(),prior.k);
    let winner = write(&b,&n,"2026-12-12T10:00:00+07:00");
    let k = load(&a).unwrap();
    let reg = Registry::from_knowledge(&k);
    let (next,_) = state::advance(&prior,&k,&[],&reg);
    assert_eq!(next,state::compute(&k,&[],&reg));
    assert!(!next.facts.contains_key(&loser.id));
    assert!(next.facts.contains_key(&winner.id));
}
```

- [ ] Run `cargo test -p pith-core --test state --test store --test questions`. For any mismatch capture the first failing prefix as a named test and expand the invalidated set or take the full fold for that case. Never change replay semantics to accept an optimization. Commit `Compare incremental state against corrections and late device replay`.

### D3. Share immutable snapshots across desktop operations

**Files:** `core/src/memory.rs`, new `core/src/memory/cache.rs`, `core/src/{ask,library,questions,filer}.rs`, `app/src-tauri/src/lib.rs`, `core/tests/memory.rs`.

- [ ] Add `mod cache;` in `memory.rs`. Derive `Clone` on `Memory`. Keep `from_parts` uncached as an oracle. Add this isolated test inside `memory/cache.rs` and run `cargo test -p pith-core --lib snapshot_reuse`. Expect missing `Cache`. A private test instance prevents parallel tests evicting the measured entry.

```rust
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_reuse() {
        let mut c = Cache::default();
        let a = PathBuf::from("a");
        let first = c.observe(a.clone(), vec![], Knowledge::default());
        let second = c.observe(a, vec![], Knowledge::default());
        assert!(Arc::ptr_eq(&first,&second));
        let other = c.observe(PathBuf::from("b"), vec![], Knowledge::default());
        assert!(!Arc::ptr_eq(&first,&other));
    }
}
```

- [ ] Use a single most-recent KB slot per process. Key by canonical root. The snapshot is immutable. Read inputs before taking the cache mutex, release it before SQLite, Git, connector calls or mutation. Compare the exact loaded inputs before reuse. A stale concurrent observer can evict a newer cache entry but cannot pass the next equality check with different inputs. A poisoned cache is disposable.

```rust
use super::*;
use std::{path::PathBuf, sync::{Arc,Mutex,OnceLock}};

#[derive(Default)]
struct Cache(Option<(PathBuf,Arc<Memory>)>);

impl Cache {
    fn observe(&mut self, root: PathBuf, notes: Vec<Note>, k: Knowledge) -> Arc<Memory> {
        let prior = self.0.as_ref().filter(|(path,_)| path == &root).map(|(_,m)| m);
        let m = match prior {
            Some(old) if old.k == k && old.notes == notes
                && old.notes.iter().zip(&notes).all(|(a,b)| a.captured_at.offset() == b.captured_at.offset())
                && old.k.records.iter().zip(&k.records).all(|(a,b)| match (a,b) {
                    (crate::records::Record::Fact(x),crate::records::Record::Fact(y)) =>
                        x.at.offset() == y.at.offset(),
                    _ => true,
                }) => return Arc::clone(old),
            Some(old) if old.k == k && old.notes == notes => Memory::from_parts(notes,k),
            Some(old) => {
                let reg = Registry::from_knowledge(&k);
                let (st,_) = state::advance(old,&k,&notes,&reg);
                Memory { notes, k, reg, st }
            }
            None => Memory::from_parts(notes,k),
        };
        let shared = Arc::new(m);
        self.0 = Some((root,Arc::clone(&shared)));
        shared
    }
}

pub(super) fn observe(kb: &Kb, notes: Vec<Note>, k: Knowledge) -> Result<Arc<Memory>> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let root = kb.root.canonicalize()?;
    let mut c = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|mut e| {
        **e.get_mut() = Cache::default();
        e.into_inner()
    });
    Ok(c.observe(root,notes,k))
}
```

- [ ] Chrono compares instants across offsets. The extra checks preserve local effective dates when a note or fallback fact changes its offset without changing its instant. In D1 route any existing fact with a changed offset through full replay. In C3 compare exact serialized source stamps when the Arc has been evicted. Expose `pub(crate) fn source_id(k: &Knowledge, notes: &[Note]) -> Result<Vec<u8>> { refresh::source(k, notes) }` in `index.rs`.

- [ ] Add the following methods to `impl Memory`. Route `Memory::load` through the owned clone only for callers needing mutation. For `run_once` call `Memory::observe(kb,notes,k)?` instead of `from_parts` so the pre-batch snapshot seeds post-write computation. In `consistent` change the first tuple element to `Arc<Memory>`. Use `shared` for both reads and the Ask planning snapshot. In the C3 loop use `if std::sync::Arc::ptr_eq(&m, &current) || crate::index::source_id(&m.k,&m.notes)? == crate::index::source_id(&current.k,&current.notes)?`. Drop the reader before model calls. Explicit `filer::rebuild_locked` always constructs its state through full `state::compute`.

```rust
pub fn shared(kb: &Kb) -> Result<std::sync::Arc<Self>> {
    Self::observe(kb,inbox::read_all(kb)?,store::load(kb)?)
}
pub(crate) fn observe(kb: &Kb, notes: Vec<Note>, k: Knowledge) -> Result<std::sync::Arc<Self>> {
    cache::observe(kb,notes,k)
}
pub fn load(kb: &Kb) -> Result<Self> { Ok((*Self::shared(kb)?).clone()) }
```

- [ ] In desktop `read_counts`, `questions_list`, `questions_answer` and `batches_list` and in both filer write paths borrow directly from `Memory::shared` instead of using the tuple wrapper. Keep owned clones for `questions::world` and callers consuming the tuple by value. Never overwrite a snapshot with a preview in `questions::correct_facts`. Its existing hypothetical recomputation stays isolated until a commit succeeds.

```rust
let m = pith_core::memory::Memory::shared(&kb)?;
let (notes, knowledge, registry, computed) = (&m.notes, &m.k, &m.reg, &m.st);
```

- [ ] Run `cargo test -p pith-core -p pith` and `cargo check -p pith-app`. Confirm no new warnings or cross-test cache pollution. Commit `Reuse immutable memory snapshots across desktop requests`.

### Performance check before enabling the optimized paths

A disposable release-mode check of the initial reconciliation and partition examples above on this machine produced a 145-byte planner user message, about 42 ms selector time, 176 ms state advance and 559 ms refresh at 100k. A second isolated pass with the direct path below measured about 75 ms for state advance and 391 ms for refresh. These preliminary results exclude desktop plumbing, disk loading and view regeneration. They do not replace the three-run release comparison. It caught a real design risk. Re-encoding every projected row and building two complete maps of original bodies can cost more than rebuilding. Keep C2 and D1 as recovery paths. Execute the two tasks below after D3 and before the D4 release comparison.

### D3a. Fast path for a new status or due event on an existing item

**Files:** `core/src/state.rs` and `core/tests/state.rs`.

- [ ] Add a paired test to `partitioned_item`. After the backdated append also run this direct assertion before calling `advance`. Expect an unresolved helper first. Add the inverse assertion on a changed original record.

```rust
let fast = pith_core::state::append_item(&old, &k, &notes, &reg).unwrap();
assert_eq!(fast.0, compute(&k, &notes, &reg));
let mut rewritten = k.clone();
rewritten.records.swap(0,1);
assert!(pith_core::state::append_item(&old,&rewritten,&notes,&reg).is_none());
```

- [ ] Implement the narrow eligibility check. Existing corrections to other items remain valid. Fall back on any correction touching this item's raw facts, entity changes, historical edits, duplicate IDs or interleaved records. This is an opportunistic optimization. The old item trace supplies prior event IDs, avoiding a second global correction pass. The cache owns immutable snapshots, so include the cost of cloning when measuring the path.

```rust
pub fn append_item(old: &crate::memory::Memory, k: &Knowledge, notes: &[Note], reg: &Registry)
    -> Option<(State,usize)> {
    if k.entities != old.k.entities || k.records.len() != old.k.records.len()+1
        || !k.records.starts_with(&old.k.records) || !notes.starts_with(&old.notes)
        || old.notes.iter().zip(notes).any(|(a,b)| a.captured_at.offset()!=b.captured_at.offset())
    { return None; }
    let Record::Fact(new) = k.records.last()? else { return None };
    let FactBody::Item { item, op: ItemOp::Status | ItemOp::Due, .. } = &new.body
        else { return None };
    let key = reg.get(item).map_or(item,|e| &e.id);
    let prior = old.st.items.get(key)?;
    let belongs = |f: &Fact| match &f.body {
        FactBody::Item { item, .. } => reg.get(item).map_or(item,|e| &e.id) == key,
        _ => false,
    };
    let mut local = Knowledge::default();
    for r in &old.k.records {
        if let Record::Fact(f) = r {
            if f.id == new.id { return None; }
            if belongs(f) { local.records.push(r.clone()); }
        }
    }
    if local.records.len() != prior.facts.len() { return None; }
    let mut ids = std::collections::HashSet::new();
    for r in &local.records {
        let Record::Fact(f) = r else { return None };
        if !ids.insert(f.id.clone()) || old.st.facts.get(&f.id) != Some(f) { return None; }
    }
    if !prior.facts.iter().all(|id| ids.contains(id)) { return None; }
    ids.insert(new.id.clone());
    for r in &k.records {
        if let Record::Correction(c) = r {
            if ids.contains(&c.id) { return None; }
            match &c.op {
                CorrectionOp::Replace { fact,.. } | CorrectionOp::Confirm { fact }
                    | CorrectionOp::Retract { fact } if ids.contains(fact) => return None,
                CorrectionOp::MergeWork { primary,secondary }
                    if ids.contains(primary) || ids.contains(secondary) => return None,
                _ => {}
            }
        }
    }
    local.records.push(Record::Fact(new.clone()));
    let mut patch = compute(&local,notes,reg);
    let mut next = old.st.clone();
    next.items.insert(key.clone(),patch.items.remove(key)?);
    next.facts.insert(new.id.clone(),new.clone());
    Some((next,local.records.len()))
}
```

- [ ] Guard against a previously missing capture time arriving for an old fact. Before collecting `local`, if any old fact refers to a newly added note, return `None`. Apply the same check in D1 with `return full()`. This covers sync that delivers facts before notes.

```rust
let arrived: std::collections::HashSet<_> = notes[old.notes.len()..].iter().map(|n| &n.id).collect();
if old.k.records.iter().any(|r| matches!(r,Record::Fact(f) if arrived.contains(&f.note))) {
    return None;
}
```

- [ ] In D1 use a set difference by ID because a sync can reorder or shrink the note list. When a record refers to a newly arrived note, take full replay. Make `advance` try `append_item` first. Run the prefix and late-device tests. Verify the fast branch is actually entered in D4. Commit `Limit routine item folding to its prior trace and incoming event`.

### D3b. Direct SQLite update from a verified predecessor

**Files:** `core/src/index.rs`, `core/src/index/refresh.rs`, `core/src/filer.rs`, `core/tests/memory_baseline.rs` and `core/tests/index_views.rs`.

- [ ] Carry the pre-batch `&Memory` from `file_batch_locked` through both calls to `finish`. Preserve the original `after_write_locked` for corrections. A new `after_filing_locked(kb, before, message)` uses the same view and Git tail but calls the direct writer below with the pre-batch snapshot. Fall back to C2 if it returns `None`. Propagate errors. This method must run under the existing lock.
- [ ] Copy the `foundation_cost` probe from D4 into `core/tests/memory_baseline.rs` now. Run `cargo test -p pith-core --test memory_baseline foundation_cost --no-run` and expect the direct writer to be missing. This fixture simulates capture before extraction and a prior index that predates that capture.

- [ ] In C1 split `apply` into the existing wrapper and `apply_rows`. The wrapper loads the complete manifest and passes its map and `source(k,notes)?`. The new helper accepts the same four arguments followed by `mut old: Previous, stamp: Vec<u8>`. Move the body from `let mut changed` onwards into it. Bind `[stamp]` at checkpoint update. Only keys in the supplied map can be deleted. For the narrow path, pass a one-note, one-fact, one-item projection and the full post-batch source stamp. Supply the real registry to `apply_rows` as a final `reg: &Registry` parameter, removing its internal registry reconstruction. Pass `&Registry::from_knowledge(k)` in the complete wrapper.
- [ ] Add `pub use refresh::append_locked;` in `index.rs`. Use a checked read of only the three affected manifest entries. The old checkpoint must match the pre-batch source or the same input minus the last unfiled note. Never treat a mismatch as authorization to partially update a different history.

```rust
pub fn append_locked(kb: &Kb, before: &crate::memory::Memory, after: &crate::memory::Memory)
    -> Result<Option<usize>> {
    use crate::records::{Record,FactBody};
    let Some(Record::Fact(f)) = after.k.records.last() else { return Ok(None) };
    let FactBody::Item { item,.. } = &f.body else { return Ok(None) };
    let Some(n) = after.notes.last() else { return Ok(None) };
    if before.k.records.iter().any(|r| matches!(r,Record::Fact(prior) if prior.note == n.id)) {
        return Ok(None);
    }
    if f.note != n.id || before.notes != after.notes ||
        after.k.filed.len() != before.k.filed.len()+1 ||
        !after.k.filed.starts_with(&before.k.filed) ||
        !after.k.filed.last().is_some_and(|l| l.note == n.id && is_filed(l)) ||
        !path(kb).try_exists()? { return Ok(None); }
    // Validate the same narrow eligibility predicate as D3a. Extract its
    // read-only checks into state::append_isolated to avoid cloning state twice.
    if crate::state::append_item(before,&after.k,&after.notes,&after.reg).is_none() {
        return Ok(None);
    }
    let mut db = Connection::open_with_flags(path(kb),OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    if db.query_row("PRAGMA user_version",[],|r| r.get::<_,i64>(0))? != 1 { return Ok(None); }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let prior: Vec<u8> = tx.query_row("SELECT source FROM checkpoint",[],|r| r.get(0))?;
    if prior != source(&before.k,&before.notes[..before.notes.len()-1])?
        && prior != source(&before.k,&before.notes)? { return Ok(None); }
    let key = after.reg.get(item).map_or(item,|e| &e.id);
    let mut rows = State::default();
    rows.facts.insert(f.id.clone(),f.clone());
    let Some(it) = after.st.items.get(key) else { return Ok(None) };
    rows.items.insert(key.clone(),it.clone());
    let mut old = Previous::new();
    for (kind,id) in [("note",n.id.as_str()),("fact",f.id.as_str()),("item",key.as_str())] {
        use rusqlite::OptionalExtension;
        let entry = tx.query_row("SELECT digest, search_id FROM manifest WHERE kind=?1 AND id=?2",
            params![kind,id],|r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some(v) = entry { old.insert((kind.into(),id.into()),v); }
    }
    let changed = apply_rows(&tx,&after.k,std::slice::from_ref(n),&rows,old,
        source(&after.k,&after.notes)?,&after.reg)?;
    tx.commit()?;
    Ok(Some(changed))
}
```

- [ ] Before benchmarking, extract the pure eligibility and subset builder from `append_item` into `pub fn append_isolated(old: &crate::memory::Memory, k: &Knowledge, notes: &[Note], reg: &Registry) -> Option<Knowledge>`. Return `Some(local)` after adding the new record. Keep the post-selection computation in `append_item`. Replace the check above with `append_isolated`. A duplicate state clone would invalidate the comparison.
- [ ] If the preceding note was already part of the checkpoint, verify filed-flag changes still write exactly one note row. Test a stale predecessor, dropped batch marker, same-ID rewrite and second application. Both stale cases must return `None` and route through reconciliation. Require complete SQL parity against forced rebuild before rollout. Run `cargo test -p pith-core --test index_views --test store --test state --test filer` and D4 in release mode. Commit `Update only verified append rows and retain reconciliation on divergence`.

### D4. Measure the actual improvement and document what remains

**Files:** `core/tests/memory_baseline.rs` and new `docs/superpowers/reports/2026-12-22-memory-foundation.md`.

- [ ] Keep the original `scale_memory` test and its output keys. Verify the D3b ignored release probe for a single new fact on an existing item. Use the original synthetic sizes and the unchanged full fold as the oracle. Drop index readers before measuring writes.

```rust
#[test]
#[ignore = "phase 1 release comparison"]
fn foundation_cost() {
    use pith_core::memory::Memory;
    for size in [1000,10_000,100_000] {
        let (_d,kb) = setup();
        let (mut notes,mut k) = history(size);
        let old = Memory::from_parts(notes.clone(),k.clone());
        index::rebuild(&kb,&k,&notes,&old.st).unwrap();
        let start = Instant::now();
        let req = ask::plan_request("Harbor voucher",&old.reg,t0().date_naive());
        let planner_us = start.elapsed().as_micros();
        assert!(req.user.len() <= 8512);
        let mut f = old.st.facts[&FactId::new("f_00000000")].clone();
        let mut n = notes[0].clone();
        n.id = NoteId::new("n_changed");
        n.text = "Harbor voucher UI blocked".into();
        n.captured_at = notes.last().unwrap().captured_at + secs(1);
        f.id = FactId::new("f_changed");
        f.batch = BatchId::new("b_changed");
        f.note = n.id.clone();
        f.at = n.captured_at;
        f.when = Some(When::Day(n.captured_at.date_naive()));
        f.quote = n.text.clone();
        if let FactBody::Item { op,to_status,.. } = &mut f.body {
            *op = ItemOp::Status;
            *to_status = Some(ItemStatus::Blocked);
        }
        k.batch_ends.insert(f.batch.clone(), f.at);
        k.filed.push(FiledLine { note:f.note.clone(), batch:f.batch.clone(),
                                outcome:Outcome::Filed, at:f.at });
        k.records.push(Record::Fact(f));
        notes.push(n);
        let start = Instant::now();
        let reg = Registry::from_knowledge(&k);
        let (next,folded) = state::advance(&old,&k,&notes,&reg);
        let advance_us = start.elapsed().as_micros();
        assert_eq!(next,state::compute(&k,&notes,&reg));
        assert_eq!(folded,2);
        let after = Memory { notes, k, reg, st: next };
        let mut before = old;
        before.notes.push(after.notes.last().unwrap().clone());
        let start = Instant::now();
        let writes = index::append_locked(&kb,&before,&after).unwrap();
        let refresh_us = start.elapsed().as_micros();
        assert_eq!(writes,Some(3));
        assert_eq!(index::append_locked(&kb,&before,&after).unwrap(),None);
        assert_eq!(index::refresh_locked(&kb,&after.k,&after.notes,&after.st).unwrap(),Some(0));
        println!("{}", json!({"notes_before":size,"planner_us":planner_us,
            "planner_bytes":req.user.len(),"advance_us":advance_us,"folded":folded,
            "refresh_us":refresh_us,"changed_rows":writes}));
    }
}
```

- [ ] Run production-path timings separately. Never substitute a ten-row inbox for a 100k-note store. Use this ignored test to serialize the generated history in a disposable KB with real records and completion markers. Time disk load separately from the first shared observation and reuse. Check the inbox format against `inbox::read_all`. Generate real note IDs with the existing capture API in the disk test.

```rust
#[test]
#[ignore = "disk and cache comparison"]
fn disk_cost() {
    use pith_core::{inbox,memory::Memory,store};
    let (_d,kb) = setup();
    let (notes, mut k) = history(1000);
    let batch = BatchId::new("b_disk");
    for (i,n) in notes.iter().enumerate() {
        let saved = add(&kb,&n.text,n.captured_at);
        if let Record::Fact(f) = &mut k.records[i] {
            f.note = saved.id.clone();
            f.batch = batch.clone();
        }
        k.filed[i].note = saved.id;
        k.filed[i].batch = batch.clone();
    }
    for e in &mut k.entities { e.batch = batch.clone(); }
    store::append_batch(&kb,&batch,&k.records,&k.entities,&k.filed,t0()).unwrap();
    let start = Instant::now();
    let (ns,ks) = (inbox::read_all(&kb).unwrap(),store::load(&kb).unwrap());
    let disk_us = start.elapsed().as_micros();
    assert_eq!(ns.len(),notes.len());
    let expected = Memory::from_parts(ns,ks);
    let start = Instant::now();
    let first = Memory::shared(&kb).unwrap();
    let first_us = start.elapsed().as_micros();
    let start = Instant::now();
    let warm = Memory::shared(&kb).unwrap();
    let warm_us = start.elapsed().as_micros();
    assert!(std::sync::Arc::ptr_eq(&first,&warm));
    assert_eq!(warm.st,expected.st);
    println!("{}",json!({"disk_notes":notes.len(),"disk_us":disk_us,
                         "first_us":first_us,"warm_us":warm_us}));
}
```

- [ ] Run in release mode on AC power. Run `disk_cost` at 1,000 real synced appends only and label it separately from the 100k in-memory series. Report the median of three independent process results at each size. Retain raw output outside the repository.

```bash
set -eo pipefail
logs=$(mktemp -d)
cargo test -p pith-core --release --test memory_baseline --no-run
{
  git rev-parse HEAD
  rustc -Vv
  for run in 1 2 3; do
    echo "Run $run"
    cargo test -p pith-core --release --test memory_baseline -- --include-ignored --test-threads=1 --nocapture
  done
} 2>&1 | tee "$logs/phase1.log"
```

- [ ] In the report compare the 1k, 10k and 100k original tests with Phase 0 on equivalent hardware. Include title visibility and source hits by case, user bytes, selector time, full vs incremental state and index costs, real disk load, warm cache hit, memory overhead and the number of folded facts and edited rows. Record regressions even if correctness passes. The append workload adds three rows (note, fact, affected item). A full manifest scan may dominate. Do not describe logical row reduction as a latency improvement without timings.
- [ ] If the optimized routine path is slower than full replay or full rebuild at 100k across three runs, keep the reference path available and block default rollout of that optimization. Profile input hashing, registry rebuild, fact cloning, sorting and SQLite scan separately. Require a measured improvement before enabling it. Do not loosen correctness assertions to meet timing goals.
- [ ] Commit `Compare Phase 1 retrieval and projection costs with the original baseline`.

## Release, migration and recovery gates

- [ ] For each milestone run `cargo test -p pith-core -p pith`, `cargo test -p pith-core --test eval eval_offline_meets_bar -- --nocapture` and `git diff --check`. Check serialized requests against offline recordings without recording new model output. Run `cargo check -p pith-app` for app changes. Run the existing macOS, Windows and Linux CI matrix before distribution.
- [ ] Validate upgrade on a **disposable** KB with a legacy index, no index, interrupted batch and stale temporary rebuild file. Never benchmark on an owner's knowledge base. Verify current statuses, source links, question IDs, undo, duplicate winners and Markdown output against full replay. Confirm `.pith/` remains ignored.
- [ ] For rollback, stop writers, switch to the last compatible build and run `pith --kb "$KB" rebuild` on the selected test copy. Compare query results and canonical history before and after. Rebuild only derived files. Never reset Git history or rewrite an inbox, entity or fact record during migration.
- [ ] Require clean recovery from a failed projection after a durable append. Do not retry the append. Reopen, reconcile from completed records, regenerate views using explicit rebuild if interrupted and verify one copy per fact. Treat unknown schema versions as an incompatibility requiring review.
- [ ] Review each milestone against its exit tests before starting the dependent one. Retain the lexical fallback, deterministic replay and per-device source logs for the later relationship and embedding phases.
