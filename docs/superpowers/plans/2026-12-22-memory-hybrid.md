# Phase 3 · Local embeddings and hybrid retrieval Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Improve bilingual retrieval while keeping capture and lexical search usable without models or network access.

**Architecture:** Use one scoped evidence API with interchangeable vector readers. Make the active model generation and all embedding work device-local, revision checked and disposable.

**Tech Stack:** Rust, rusqlite FTS5, candidate sqlite-vec vec0, multilingual-e5-small via ONNX Runtime CPU, Svelte.

---

[Batch, shared gates and rollback](2026-12-22-memory-batch.md) · [Design](../specs/2026-12-22-personal-memory-design.md)

## File map and prerequisites

Require Phase 2 replay parity and frozen bilingual labels. Add `pub mod semantic;` in `core/src/lib.rs`. Create `core/src/semantic.rs` and children `encoder.rs`, `vectors.rs` plus shared `core/src/jobs.rs` registered through `core/src/lib.rs`. Add `pub mod retrieval;` to `core/src/memory.rs`. Use `core/tests/semantic.rs` for integration. Keep production dependencies optional under `semantic` in `core/Cargo.toml` with forwarding features in the app and CLI manifests. Preserve the no-feature build.

### 3.0 · Measure the unoptimized path before changing it

- [ ] Instrument `core/tests/personal_eval.rs` at inbox read, store load, snapshot compare, `Index::checked`, query, scope filtering and bundle assembly. Run the batch release command. Compare 100k warm p95 to 300 ms before allocating any time to inference. The prior 187 ms fingerprint alone is material.
- [ ] Add this unit test and helper to `core/src/memory/cache.rs`. Run `cargo test -p pith-core --lib digest_is_snapshot_bound` before the helper and after. A distinct allocation with identical contents must miss this shortcut.

```rust
fn cached_digest<T>(old: &std::sync::Weak<T>, now: &std::sync::Arc<T>, digest: &[u8]) -> Option<Vec<u8>> {
    let prev = old.upgrade()?;
    std::sync::Arc::ptr_eq(&prev, now).then(|| digest.to_vec())
}

#[test]
fn digest_is_snapshot_bound() {
    use std::sync::Arc;
    let a = Arc::new(1);
    let b = Arc::new(1);
    let key = Arc::downgrade(&a);
    assert_eq!(cached_digest(&key,&a,&[7]), Some(vec![7]));
    assert_eq!(cached_digest(&key,&b,&[7]), None);
    drop(a);
    assert_eq!(cached_digest(&key,&b,&[7]), None);
}
```

- [ ] In `core/src/memory/cache.rs` memoize the verified source digest for an immutable snapshot using a weak Arc reference and pointer equality. Pass the cached digest through an internal checked-open helper in `core/src/index.rs` after fresh observation. Keep public `Index::checked` independently verifying supplied inputs. Never trust file timestamps alone. If parsing still dominates, separately benchmark per-device incremental parsing with validated byte prefixes and replay fallback. Test same-size rewrites, offset changes, tail repair, Git replacement and concurrent KB switching. Retain the reference path on any mismatch. Commit `Measure complete reads and reuse verified immutable fingerprints`.

### 3.1 · Pin and verify the local encoder

**Files** `core/src/semantic/encoder.rs` · `core/src/semantic.rs`, `core/Cargo.toml`, `Cargo.lock`, `app/src-tauri/Cargo.toml`, `cli/Cargo.toml`, `core/models/e5-small.json` · `core/tests/semantic.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib masked_pooling` and expect an unresolved function.

```rust
#[test]
fn masked_pooling() {
    let out = pool(&[vec![3.,4.],vec![9.,0.]], &[1,0], 2).unwrap();
    assert!((out[0]-0.6).abs() < 1e-6);
    assert!(pool(&[vec![0.]], &[1], 1).is_none());
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn pool(rows: &[Vec<f32>], mask: &[u8], dim: usize) -> Option<Vec<f32>> {
    if rows.len() != mask.len() || dim == 0 { return None; }
    let mut sum = vec![0f32; dim];
    let mut n = 0;
    for (row,&m) in rows.iter().zip(mask) {
        if row.len() != dim || m > 1 { return None; }
        if m == 0 { continue; }
        for (s,x) in sum.iter_mut().zip(row) { *s += x; }
        n += 1;
    }
    if n == 0 { return None; }
    for x in &mut sum { *x /= n as f32; }
    let norm = sum.iter().map(|x| x*x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm == 0. { return None; }
    Some(sum.into_iter().map(|x| x/norm).collect())
}
```

- [ ] Follow the [approved candidate comparison](2026-12-22-memory-baseline.md). Evaluate Xenova multilingual-e5-small INT8 ONNX first against original intfloat FP32, same bilingual texts. Verify artifact revisions, SHA-256, license and redistribution, tokenizer files, graph inputs and outputs, runtime and per-platform packages before writing the manifest. Pin tested compatible versions of `ort` and `tokenizers`. Block unverified builds. No hidden runtime download on launch.
- [ ] Define `pub trait Encoder { fn encode(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>>; }`. Encode incoming text with `query: ` and indexed passages with `passage: `. Use sentence boundaries with tokenizer fallback for oversized sentences. Count prefix and special tokens within 512. Record byte spans on the original note. Pool 384 dimensions and compare to reference vectors on English, Vietnamese, mixed, padded and truncated examples. Use proposed cosine ≥0.999 against the same artifact and preprocessing, evaluate quantization quality separately. Reject invalid dimensions and nonfinite values. Fake encoder tests must run offline.

- [ ] Run `cargo test -p pith-core --lib masked_pooling` and `cargo test -p pith-core --test semantic`. Require the named unit test and all integration cases to pass. Commit `Verify multilingual E5 inference and deterministic preprocessing`.

### 3.2 · Separate model generations and index rows

**Files** `core/src/semantic/vectors.rs` · `core/src/semantic.rs`, `core/src/index.rs`, `core/tests/personal_eval.rs` · `core/tests/semantic.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib compatible_vectors` and expect an unresolved function.

```rust
#[test]
fn compatible_vectors() {
    assert_eq!(cosine(&[1.,0.], &[1.,0.]), Some(1.));
    assert_eq!(cosine(&[1.], &[1.,0.]), None);
    assert_eq!(cosine(&[f32::NAN], &[1.]), None);
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() { return None; }
    let dot = |x:&[f32], y:&[f32]| x.iter().zip(y).map(|(u,v)| u*v).sum::<f32>();
    let score = dot(a,b) / (dot(a,a)*dot(b,b)).sqrt();
    score.is_finite().then_some(score)
}
```

- [ ] Implement `VectorReader::nearest(&self, generation: &str, query: &[f32], project: Option<&str>, limit: usize) -> anyhow::Result<Vec<(String,f32)>>`. Return passage IDs with higher-is-better similarity and deterministic ID ties. Use exact scoped cosine as the oracle. Compare a statically registered sqlite-vec build against bundled rusqlite. Verify single SQLite linkage, no runtime extension loading. For filtered queries use scoped KNN where supported or exact scoped scan. Global top-k followed by filtering can lose every valid neighbor.
- [ ] Use `.pith/semantic.sqlite` outside index replacement. Apply this schema in the candidate build with foreign keys enabled. Allocate stable row IDs per generation. Delete vector and metadata in one transaction. Validate model, generation, revision, dimensions and scope again on read.

```sql
CREATE TABLE generations(generation_id INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, model TEXT, tokenizer TEXT, prep TEXT,
  dims INTEGER CHECK(dims=384), active INTEGER NOT NULL CHECK(active IN (0,1)));
CREATE UNIQUE INDEX one_active ON generations(active) WHERE active=1;
CREATE TABLE passages(rowid INTEGER PRIMARY KEY, generation TEXT REFERENCES generations(id),
  object_id TEXT, revision TEXT, part INTEGER, project TEXT, start_byte INTEGER, end_byte INTEGER,
  UNIQUE(generation,object_id,revision,part));
CREATE VIRTUAL TABLE vectors USING vec0(generation_id INTEGER PARTITION KEY,
  embedding float[384] distance_metric=cosine);
```

- [ ] Use the stable integer `generation_id` from the generations table as the partition key and require that partition in every KNN query. Verify partition support with the pinned extension. If unavailable, isolate generations in separate files and switch the active pointer only after validation. No cross-generation distance comparisons. Benchmark memory, bytes, scoped/global quality and latency at actual passage counts. Compare approximate indexing only if exact search dominates. Preserve FTS on missing engine, broken assets or sidecar corruption.

- [ ] Run `cargo test -p pith-core --lib compatible_vectors` and `cargo test -p pith-core --test semantic`. Require the named unit test and all integration cases to pass. Commit `Compare scoped vector search with exact cosine`.

### 3.3 · Resume and retire background work

**Files** `core/src/jobs.rs` · `core/src/filer.rs`, `core/src/semantic.rs`, `app/src-tauri/src/lib.rs`, `app/src/lib/Settings.svelte`, `app/src/lib/commands.ts` · `core/tests/semantic.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib late_job_cannot_publish` and expect an unresolved function.

```rust
#[test]
fn late_job_cannot_publish() {
    assert!(!publishable(("old","v1"), Some(("new","v1"))));
    assert!(!publishable(("old","v1"), None));
    assert!(publishable(("r","v2"), Some(("r","v2"))));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn publishable(job: (&str,&str), current: Option<(&str,&str)>) -> bool {
    Some(job) == current
}
```

- [ ] In `.pith/jobs.sqlite` create `jobs(kind,object_id,revision,generation,state,lease_until,attempts,next_run)` with composite primary key on the first four fields. Reconcile desired vs published revisions on startup, commit and sync. Claim one ready job under an immediate transaction with a bounded lease. Prefer filing and state, then embeddings, summaries and maintenance. Expire abandoned leases, retry with capped backoff. Commit sidecar result before marking work done. Repeat after crash idempotently.
- [ ] Encode outside locks. Recheck revision and generation at publish and retrieval. Remove superseded spans and tombstones. Embed meaningful events, passages, entity names and scoped aliases. Use structured fields for routine owner/date/status. Rebuild replacement generation while the old remains usable, verify full eligible coverage plus sample queries, then switch atomically. Test interruption on either side of switch, late jobs, KB close, deletion, undo and two devices with different models.
- [ ] In Settings show download size, license, local storage estimate, provider disclosure, progress, pause, retry, defer, disable and remove. Download only after opt-in to a temporary file, stream with size limit, verify digest before rename. No cloud embedding in this phase. Test offline startup, checksum failure and cancellation with local test doubles. Confirm no model files in Git and durable capture while indexing.

- [ ] Run `cargo test -p pith-core --lib late_job_cannot_publish` and `cargo test -p pith-core --test semantic`. Require the named unit test and all integration cases to pass. Commit `Run local embedding jobs with revision checks and resumable migration`.

### 3.4 · Fuse bounded evidence

**Files** `core/src/memory/retrieval.rs` · `core/src/memory.rs`, `core/src/ask.rs`, `core/src/extract.rs`, `core/src/filer.rs`, `core/tests/personal_eval.rs` · `core/tests/semantic.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib fusion_ranks_corroboration` and expect an unresolved function.

```rust
#[test]
fn fusion_ranks_corroboration() {
    assert!(rrf(Some(2),Some(2)) > rrf(Some(1),None));
    assert_eq!(rrf(None,None), 0.);
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn rrf(lexical: Option<usize>, semantic: Option<usize>) -> f64 {
    [lexical,semantic].into_iter().flatten().filter(|r| *r > 0)
        .map(|r| 1.0 / (60.0 + r as f64)).sum()
}
```

- [ ] Define these request and response contracts in `core/src/memory/retrieval.rs`. `None` is unrestricted only for an internal authorized request. `Some(empty)` must return no evidence. A caller may narrow the inherited scope and budget.

```rust
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Intent { Filing, Current, History, Compare, Discovery }
pub struct SearchRequest {
    pub intent: Intent,
    pub text: String,
    pub anchors: Vec<String>,
    pub allowed_ids: Option<std::collections::BTreeSet<String>>,
    pub project: Option<String>,
    pub effective_on: Option<String>,
    pub known_at: Option<String>,
    pub limit: usize,
    pub remaining_tokens: usize,
}
pub struct Evidence {
    pub id: String,
    pub canonical_id: String,
    pub source_ids: Vec<String>,
    pub revision: String,
    pub excerpt: String,
    pub effective: Option<String>,
    pub recorded_at: String,
    pub confirmed: bool,
    pub reasons: Vec<String>,
}
pub struct SearchPage {
    pub rows: Vec<Evidence>,
    pub source_revision: String,
    pub tokens: usize,
    pub truncated: bool,
    pub partial_reason: Option<String>,
}
```

- [ ] Expose `Memory::search` to filing, Ask and discovery. Input fields are intent, text, allowed IDs, project, effective and known time, result count and remaining token budget. Return `SearchPage` with validated `Evidence` carrying stable ID, canonical ID, note/fact references, revision, original excerpt, dates, confirmation, reasons, freshness and truncation. Resolve explicit anchors first. Never use a search score to authorize identity. Search scoped aliases and state even without vectors.
- [ ] Filter stale, excluded and out-of-scope evidence before ranking. Collapse spans by source before assigning one-based rank per list. Pin exact IDs, score with reciprocal rank fusion, then tie-break by scope match, confirmed relationship, independent support, applicable date and stable ID. Expand at most two hops and 32 visited nodes with cycle checks. Allow cross-project search only for comparison intent. Preserve negative and contradictory evidence. Revalidate cited sources against active records.
- [ ] Start with 6,000 retrieved tokens across rounds. Allocate 500 entities, 1,000 state, 500 edges, 1,500 history, 1,500 excerpts and 1,000 summaries. Return unused space to source quotes until Phase 5. Count serialized evidence with a verified tokenizer or conservatively bound by UTF-8 bytes. Track full prompt separately. Test huge notes, no vectors, stale scope, hostile text, Meadow distractors and bilingual paraphrases. Compare all modes on held-out cases.

- [ ] Run `cargo test -p pith-core --lib fusion_ranks_corroboration` and `cargo test -p pith-core --test semantic`. Require the named unit test and all integration cases to pass. Commit `Share scoped hybrid retrieval across filing and Ask`.

**Release** Run `cargo test -p pith-core --features semantic --test semantic` on all three platforms with pinned assets and the no-feature gates. Require cross-language improvement over lexical, no unsafe regressions and the batch targets. Choose INT8 if qualified, FP32 if only it qualifies, otherwise leave semantic mode off. Document selection, licensing, sizes and fallback in the evaluation report. Roll back by disabling the reader and worker or switching to a still-current verified generation. Preserve canonical history.
