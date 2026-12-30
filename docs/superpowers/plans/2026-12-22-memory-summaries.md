# Phase 5 · Evidence-backed summaries Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give long-running projects short, inspectable accounts that disappear immediately when their support changes.

**Architecture:** Generate optional summaries from effective sources through the local job queue. Keep evidence and dependency revisions alongside each sentence and verify them on every read.

**Tech Stack:** Rust, SQLite sidecar, existing structured Model interface, Tauri and Svelte.

---

[Batch, shared gates and rollback](2026-12-22-memory-batch.md) · [Design](../specs/2026-12-22-personal-memory-design.md)

## File map and prerequisites

Require Phase 4 evidence validation, Phase 3 jobs and measured need from long-history cases. Add `pub mod summaries;` to `core/src/lib.rs`. Create `core/src/summaries.rs` for sentence validation, `core/src/summaries/store.rs` for the projection and `core/src/summaries/maintenance.rs` for scheduling. Use `core/tests/summaries.rs`. Keep all caches under `.pith/`.

### 5.1 · Define sentence-level support

**Files** `core/src/summaries.rs` · `core/src/ask.rs`, `core/src/memory/retrieval.rs`, `core/tests/personal_eval.rs` · `core/tests/summaries.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib summary_is_not_a_source` and expect an unresolved function.

```rust
#[test]
fn summary_is_not_a_source() {
    assert!(!grounded(&[], &["f1"]));
    assert!(!grounded(&["summary:1"], &["f1"]));
    assert!(grounded(&["f1","f2"], &["f2","f1"]));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn grounded(cites: &[&str], delivered_originals: &[&str]) -> bool {
    !cites.is_empty() && cites.iter().all(|id| delivered_originals.contains(id))
}
```

- [ ] Use entity or project plus time window as scope. Start with an extractive renderer for recent state, milestones, unresolved conflict and conditional next actions. Keep observed, planned, inferred and disputed sentences separate. All factual clauses require active original support. An optional generator may select and group approved fact IDs via `Model::complete_json`. Render authoritative values and dates in Rust. No summary-to-summary support. Avoid sending new content to a provider without explicit generation settings.

```json
{"scope":"project/harbor","window":["2026-12-01","2026-12-31"],"sentences":[{"role":"observed","cites":["f_stop"]},{"role":"conditional","cites":["a_restart"]}]}
```

- [ ] Build the eligible source list from original notes, verified facts and direct sourced assertions. Resolve through to original notes before counting corroboration. Validate project, date, status, negation, excerpts and numbers. Reject fabricated references, missing counterevidence and unsupported generalizations. Test two summaries of one note count once, and Jan 1 never appears as a completed restart.

- [ ] Run `cargo test -p pith-core --lib summary_is_not_a_source` and `cargo test -p pith-core --test summaries`. Require the named unit test and all integration cases to pass. Commit `Render scoped summaries from verified evidence`.

### 5.2 · Invalidate on any source or scope change

**Files** `core/src/summaries/store.rs` · `core/src/jobs.rs`, `core/src/questions.rs`, `core/src/memory/cache.rs`, `core/src/semantic/vectors.rs` · `core/tests/summaries.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib scope_change_invalidates` and expect an unresolved function.

```rust
#[test]
fn scope_change_invalidates() {
    assert!(!fresh("old","new",&[("r",Some("r"))]));
    assert!(!fresh("a","a",&[("r",None)]));
    assert!(fresh("a","a",&[("r",Some("r"))]));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn fresh(saved: &str, scope: &str, deps: &[(&str,Option<&str>)]) -> bool {
    saved == scope && !deps.is_empty() && deps.iter().all(|(r,now)| Some(*r) == *now)
}
```

- [ ] Use the shared Phase 3 queue in `core/src/jobs.rs`. Keep this queue usable with semantic features disabled. Derive scope revision from sorted eligible source revisions, membership, conflict and exclusion decisions, window, generation settings and renderer version. This covers newly arrived contrary evidence without a prior dependency edge.
- [ ] Install these tables in `.pith/summaries.sqlite`. Replace payload and all dependencies in one transaction after rechecking the active revision. A mismatch discards work. Use read-time validation even if the job queue has not run.

```sql
CREATE TABLE summary(id TEXT PRIMARY KEY, scope TEXT, scope_rev TEXT, generator TEXT,
  payload TEXT, updated_at TEXT);
CREATE TABLE support(summary_id TEXT, sentence INTEGER, source TEXT, revision TEXT,
  PRIMARY KEY(summary_id,sentence,source));
CREATE INDEX affected ON support(source,summary_id);
```

- [ ] Test retraction, changed alias, new contradiction, undo, late sync, duplicate winning note, interrupted publish and stale vector return. Hide invalid content immediately including semantic results. Reevaluate surviving independent support before republishing. Rebuilding these files must leave authoritative source checksums unchanged.

- [ ] Run `cargo test -p pith-core --lib scope_change_invalidates` and `cargo test -p pith-core --test summaries`. Require the named unit test and all integration cases to pass. Commit `Invalidate summaries and semantic references by evidence revision`.

### 5.3 · Maintain within a bounded budget

**Files** `core/src/summaries/maintenance.rs` · `core/src/filer.rs`, `core/src/ask.rs`, `core/src/memory/retrieval.rs`, `app/src/lib/Memory.svelte`, `app/src/lib/Settings.svelte`, `app/src/lib/commands.ts`, `app/src-tauri/src/lib.rs` · `core/tests/summaries.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib work_yields_to_filing` and expect an unresolved function.

```rust
#[test]
fn work_yields_to_filing() {
    assert!(!ready(true,1,0));
    assert!(!ready(true,0,1));
    assert!(ready(true,0,0));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn ready(enabled: bool, pending_filing: usize, pending_state: usize) -> bool {
    enabled && pending_filing == 0 && pending_state == 0
}
```

- [ ] Process one changed scope at a time after higher priorities. Bound retries and disk use. Coalesce revisions. Skip unchanged generations and cancel on KB close. Prune unreachable cache entries and vectors in small transactions. Expose enable, pause, rebuild and clear-local-cache controls. Test recovery with a fake clock, full disk and unavailable model.
- [ ] Reserve at most 1,000 of the shared 6,000 tokens. Include original evidence for every used sentence. Omit summary sentences that displace their own support or material contradictions. Final answers cite only active evidence. Index current summaries as discovery hints with dependency metadata, preserving scope. Show updated time, uncertainty, source links and regenerate action. Test that disabling summaries restores the same evidence-only path.

- [ ] Run `cargo test -p pith-core --lib work_yields_to_filing` and `cargo test -p pith-core --test summaries`. Require the named unit test and all integration cases to pass. Commit `Schedule disposable summaries behind filing and preserve original citations`.

**Release** Compare summaries on/off for timeline accuracy, evidence coverage, conflicting dates, prompt size, latency, disk and generation costs. Require zero unsupported sentences and zero stale claims after mutation. Retain the feature only where it produces measurable benefit. Roll back by disabling scheduling and filtering summary rows and vectors before retrieval. Deleting a local cache must never delete a source.
