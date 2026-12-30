# Phase 6 · Optional external MCP access Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Allow a specifically approved local client to read a narrow, revocable subset of memory.

**Architecture:** Use the Phase 4 dispatcher behind a separate default-deny capability boundary. Scope each session to a single KB, one approved client and explicit projects, operations and expiry.

**Tech Stack:** Rust, optional local stdio MCP transport, Tauri and device-local settings.

---

[Batch, shared gates and rollback](2026-12-22-memory-batch.md) · [Design](../specs/2026-12-22-personal-memory-design.md)

## 6.0 · Access and privacy review comes first

**Files** Create `docs/superpowers/reports/external-memory-review.md` before any external integration. Follow the [Phase 4 dispatcher](2026-12-22-memory-investigation.md). The following design is a proposal for review. This plan grants no access.

- [ ] Document user problem, receiving application, distribution and client identity, approved transport, shared KB, project allowlist, exposed fields, note excerpt policy, retention, logging, expiry, revocation, abuse limits and how to remove access. Include a synthetic preview and an explicit warning that the receiving application may forward or retain returned text. No assumption that revocation deletes earlier copies.
- [ ] Record a separate owner decision, date and reviewed scope. If unapproved, defer the entire implementation below, leave external access unavailable and proceed independently to Phase 7 review. No listener, registration, shared credentials, test transmission to a real client or product behavior is authorized by planning.
- [ ] After approval add a default-off `external-memory` feature in `core/Cargo.toml` and `cli/Cargo.toml` with matching forwarding. Register `core/src/external.rs` in `core/src/lib.rs`. Keep pure policy tests available without transport. Create `core/src/external/session.rs` and `core/src/external/redact.rs`. Integration tests in `core/tests/external.rs` use synthetic sessions.

### 6.1 · Bind approval to one session

**Files** `core/src/external/session.rs` · `core/src/external.rs`, `app/src-tauri/src/lib.rs`, `app/src/lib/Settings.svelte`, `app/src/lib/commands.ts` · `core/tests/external.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib revoked_or_expired` and expect an unresolved function.

```rust
#[test]
fn revoked_or_expired() {
    assert!(!live(9,10,2,3));
    assert!(!live(10,10,2,2));
    assert!(live(9,10,2,2));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn live(now: i64, expires: i64, issued_epoch: u64, current_epoch: u64) -> bool {
    now < expires && issued_epoch == current_epoch
}
```

- [ ] Require an explicit device-local grant. Bind verified client identity, canonical KB identity, allowed project IDs, read operation allowlist, fields, expiry and revision. No implicit access for newly added projects. Default to one foreground session with a proposed 15-minute maximum. Authenticate the specific launch through a reviewed local pairing flow and one-use capability via private OS channel. Never accept client-supplied display names as identity. No secrets in Git, logs, command lines or prompts. If binding is unavailable keep transport disabled.
- [ ] Display active sessions, approved fields, actual recipient and a revoke control. Check expiry, revocation epoch, feature and owner session before dispatch and again before output. Revoke on KB switch, lock, permission edits or shutdown. Terminate streams and purge pending results. Test restart, replayed pairing, wrong client, KB replacement and revoke mid-query.

- [ ] Run `cargo test -p pith-core --lib revoked_or_expired` and `cargo test -p pith-core --test external`. Require the named unit test and all integration cases to pass. Commit `Require explicit device-local grants for external sessions`.

### 6.2 · Filter at the evidence boundary

**Files** `core/src/external/redact.rs` · `core/src/investigation/tools.rs`, `core/src/memory/retrieval.rs`, `core/src/external.rs` · `core/tests/external.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib mixed_scope_is_private` and expect an unresolved function.

```rust
#[test]
fn mixed_scope_is_private() {
    assert!(!permitted(&["harbor"], &["harbor","meadow"]));
    assert!(!permitted(&["harbor"], &[]));
    assert!(permitted(&["harbor"], &["harbor"]));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn permitted(grants: &[&str], sources: &[&str]) -> bool {
    !sources.is_empty() && sources.iter().all(|s| grants.contains(s))
}
```

- [ ] Start with confirmed structured `get_entity` and `query_facts` only if approved. Limit output to explicit fields. Exclude raw notes, quotes, unsourced text, private paths, prompts, inferred identities, preferences, cross-project edges, unscoped data and summaries by default. Require every underlying source in scope. No model calls or unrestricted graph traversal.
- [ ] Filter before ranking, counts, pagination and serialization. Use session-local opaque handles for IDs. Unavailable and denied objects yield identical errors. Test mixed-scope notes, forbidden aliases, stale IDs, cursor reuse across grants, injected text, hidden counts and malformed requests. Compare structurally with an allowlisted fixture, including error bodies.

- [ ] Run `cargo test -p pith-core --lib mixed_scope_is_private` and `cargo test -p pith-core --test external`. Require the named unit test and all integration cases to pass. Commit `Restrict external evidence to approved projects and fields`.

### 6.3 · Bound transport and audit activity

**Files** `core/src/external.rs` · `cli/src/main.rs`, `cli/Cargo.toml`, `core/src/investigation/native.rs`, `README.md`, `RELEASING.md` · `core/tests/external.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib session_limits` and expect an unresolved function.

```rust
#[test]
fn session_limits() {
    assert!(!within(21,10,1));
    assert!(!within(1,32769,1));
    assert!(within(1,2048,1));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn within(rows: usize, bytes: usize, calls_this_minute: usize) -> bool {
    rows <= 20 && bytes <= 32768 && calls_this_minute <= 30
}
```

- [ ] Add the approved local stdio entry only in feature builds. Default builds expose no external endpoint. Keep diagnostics off protocol stdout. Limit frame input before parsing, check requested tools and protocol revision, cap wall time, aggregate bytes and request rate. Reject excess with no partial private output. No socket, remote hosting, write tools or background registration.
- [ ] Store bounded device-local metadata for timestamp, client handle, operation, result count and decision. Never store query strings, content or secret values. Add owner-visible audit and clear controls. Apply the approved retention period. Verify Git exclusion and shutdown with a synthetic process pair.
- [ ] Run `cargo test -p pith-core --features external-memory --test external` and `cargo check -p pith --features external-memory` after approval. Require all negative cases denied, no unauthorized bytes, and zero mutations of canonical files. Verify no external command in a normal build.

- [ ] Run `cargo test -p pith-core --lib session_limits` and `cargo test -p pith-core --test external`. Require the named unit test and all integration cases to pass. Commit `Ship a disabled-by-default local read transport after access review`.

**Release** Require separate approval of the tested build and exposure preview before any real connection. Record decision in the review file without private identifiers. Reject broadened scope until reviewed. To roll back, revoke all grants, terminate sessions and disable the feature. Local capture, internal JSON and Ask must work independently.
