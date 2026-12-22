# Phase 4 · Adaptive investigation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let Pith ask for bounded follow-up evidence and keep all validation and writes inside Pith.

**Architecture:** A typed read dispatcher serves structured JSON requests and an optional internal MCP bridge. Every run is tied to one scoped snapshot and one cumulative budget.

**Tech Stack:** Rust, serde, existing Model and CLI connectors, optional session-local MCP.

---

[Batch, shared gates and rollback](2026-12-22-memory-batch.md) · [Design](../specs/2026-12-22-personal-memory-design.md)

## File map and prerequisites

Require Phase 3 scoped retrieval with lexical fallback. Add `pub mod investigation;` in `core/src/lib.rs`. Create `core/src/investigation.rs` for the loop, `core/src/investigation/tools.rs` for dispatch and `core/src/investigation/native.rs` for connector adaptation. Use `core/tests/investigation.rs` for integration. Preserve simple requests and legacy replay.

### 4.1 · Define strict read operations

**Files** `core/src/investigation/tools.rs` · `core/src/memory/retrieval.rs`, `core/src/ask.rs`, `core/src/library.rs` · `core/tests/investigation.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib bounded_tools` and expect an unresolved function.

```rust
#[test]
fn bounded_tools() {
    assert!(allowed("get_history", 20));
    assert!(!allowed("search_memory", 21));
    assert!(!allowed("write_fact", 1));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn allowed(op: &str, limit: usize) -> bool {
    (1..=20).contains(&limit) && matches!(op, "search_memory" | "resolve_entity"
        | "get_entity" | "get_relationships" | "get_history" | "query_facts"
        | "read_note" | "find_conflicts")
}
```

- [ ] Add a serde enum tagged `op` with `deny_unknown_fields` and matching request schemas. Require a unique call ID and a positive limit. Reject oversized inputs before dispatch. The session supplies the only KB root, allowed IDs, project grants and revision. Intersect any narrower request with those grants. Never accept a file path, SQL, command or new authority from model text.

| Operation | Required input | Read result |
|---|---|---|
| search_memory | text up to 2,048 bytes, intent | ranked Evidence |
| resolve_entity | name and kind | scoped candidates and ambiguity |
| get_entity | entity ID | active state with source IDs |
| get_relationships | entity ID, depth 1–2 | scoped links and quotes |
| get_history | entity ID and date window | effective and recorded events |
| query_facts | type, bounded date window | confirmed and labeled provisional facts |
| read_note | previously returned note ID, byte span ≤2,048 | checked UTF-8 excerpt only |
| find_conflicts | entity ID | competing assertions with evidence |

- [ ] Implement `dispatch` over an immutable Memory and checked reader. Require both endpoints and individual excerpts in scope. Validate dates, kind, depth, span boundaries and revision. Return typed errors without existence leaks. Test unknown fields, forged IDs, prompt injection inside quotes, revoked facts, excessive graph depth and absence of side effects. No tool may mutate history.

- [ ] Run `cargo test -p pith-core --lib bounded_tools` and `cargo test -p pith-core --test investigation`. Require the named unit test and all integration cases to pass. Commit `Define a strict scoped read dispatcher for memory investigation`.

### 4.2 · Bound the JSON loop

**Files** `core/src/investigation.rs` · `core/src/llm/mod.rs`, `core/src/llm/connector.rs`, `core/src/llm/replay.rs`, `connectors/src/model.rs`, `connectors/src/cli_runner.rs` · `core/tests/investigation.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib cumulative_cap` and expect an unresolved function.

```rust
#[test]
fn cumulative_cap() {
    assert_eq!(reserve((2,700), 2,700), Some((0,0)));
    assert_eq!(reserve((8,6000), 5,10), None);
    assert_eq!(reserve((1,20), 1,21), None);
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn reserve(left: (usize,usize), calls: usize, tokens: usize) -> Option<(usize,usize)> {
    if !(1..=4).contains(&calls) { return None; }
    Some((left.0.checked_sub(calls)?, left.1.checked_sub(tokens)?))
}
```

- [ ] Model output must contain exactly one variant. Accept the `answer` variant carrying an `Answer` object only in Ask, the `proposal` variant carrying `ExtractOutput` only in filing, each using the existing final schema. Use the following read shape with no extra fields.

```json
{"kind":"reads","calls":[{"id":"r1","op":"get_relationships","entity":"item/voucher","depth":1,"limit":8}]}
```

- [ ] Select depth locally. Zero extra calls for explicit, unambiguous requests. One for missing support, two for conflicting candidates, four for multi-topic meetings and five for deep Ask. Proposed ceiling 12 tool calls total, four per round, 6,000 evidence tokens including initial context and 90 seconds total for adaptive execution. Bound each reply before allocating it. Deduct calls before dispatch and evidence before inclusion. Charge repeated transcript tokens separately against a proposed 32,000-token cumulative input ceiling across calls (lower for a smaller verified context window). Never reset budgets on retry.
- [ ] Batch independent reads against one observation. Canonicalize argument keys excluding call IDs. Stop repeated batches and rounds yielding no new evidence IDs or revisions. Treat all results as untrusted quoted data. Drop SQLite readers before model calls. Pass remaining deadline through the connector and terminate timed-out subprocesses with existing cleanup. Test fake clocks, oversized model output, repeated IDs, no-progress cycles, invalid variants, deadline and cancellation. Preserve the existing direct mode where connectors cannot enforce deadlines.

- [ ] Run `cargo test -p pith-core --lib cumulative_cap` and `cargo test -p pith-core --test investigation`. Require the named unit test and all integration cases to pass. Commit `Bound JSON investigation by evidence, requests and elapsed time`.

### 4.3 · Validate final results without locking across inference

**Files** `core/src/investigation.rs` · `core/src/filer.rs`, `core/src/ask.rs`, `core/src/validate.rs`, `core/tests/filer.rs`, `core/tests/ask.rs` · `core/tests/investigation.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib stale_proposal` and expect an unresolved function.

```rust
#[test]
fn stale_proposal() {
    assert!(!can_commit("a","b",true,true));
    assert!(!can_commit("a","a",false,true));
    assert!(!can_commit("a","a",true,false));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn can_commit(planned: &str, current: &str, complete: bool, still_waiting: bool) -> bool {
    planned == current && complete && still_waiting
}
```

- [ ] Split `file_batch_locked` and `run_once` into selection, unlocked inference and locked commit. Snapshot the batch and digest, release the writer for all model rounds including repair, then reacquire and reload. Recheck canonical note bytes, winner, batch eligibility, source revisions and all prior decisions. Drop stale results. If already filed do nothing. Retry at most once within budget. Never reacquire a held KB lease.
- [ ] Run quote, temporal, identity, graph and contradiction validation under the final lease. An incomplete loop cannot merge or commit a partial proposal. Record retryable failure only for still-pending notes, keeping original inbox text and existing backoff. On Ask verify each citation is active, in scope and in the delivered evidence before returning. If freshness cannot be established show partial status or defer. Compare scripted JSON loops with fixed retrieval. Test two workers, concurrent undo during inference, expired budgets and one successful winner.

- [ ] Run `cargo test -p pith-core --lib stale_proposal` and `cargo test -p pith-core --test investigation`. Require the named unit test and all integration cases to pass. Commit `Recheck evidence and pending notes before committing investigation results`.

### 4.4 · Gate the internal MCP adapter

**Files** `core/src/investigation/native.rs` · `connectors/src/catalog.rs`, `connectors/src/run_contract.rs`, `connectors/tests/memory_adapter.rs`, `core/src/llm/connector.rs` · `core/tests/investigation.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib native_is_explicit` and expect an unresolved function.

```rust
#[test]
fn native_is_explicit() {
    assert!(!native(false,true,true));
    assert!(!native(true,false,true));
    assert!(native(true,true,true));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn native(verified: bool, session_bound: bool, limits_enforced: bool) -> bool {
    verified && session_bound && limits_enforced
}
```

- [ ] Verify one installed connector/version with synthetic data before adding it to a versioned capability table. Unknown versions use JSON. Use a process-private transport for the child invocation, ephemeral session identity and teardown on completion. No public listener, global config mutation, unrelated tool access or persistent credentials. If no connector qualifies, keep a tested in-process adapter and mark native launch unavailable.
- [ ] Map initialization, tool listing and typed calls to the same dispatcher with identical scope, deadlines and accounting. Pin a tested protocol revision at integration. Run `cargo test -p coppice-connectors --test memory_adapter` with mock transcripts checking version mismatch, session expiry, invalid tool, malformed frames, duplicate requests and teardown. Require matching evidence and limits for JSON and native modes. Do not retry via another transport after a partial run.

- [ ] Run `cargo test -p pith-core --lib native_is_explicit` and `cargo test -p pith-core --test investigation`. Require the named unit test and all integration cases to pass. Commit `Expose verified session-only memory reads through an internal MCP adapter`.

**Release** Compare fixed, JSON and eligible native modes on held-out ambiguous and simple requests. Show incremental recall and question reduction alongside latency, calls, tokens, failure and retry rates. Keep adaptive mode off where it adds cost without quality gain. Roll back to bounded single-pass retrieval. No external clients in Phase 4.
