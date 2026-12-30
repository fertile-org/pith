# Phase 7 · Proactive discoveries and reminders Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Surface useful follow-ups at the owner’s request without turning uncertain plans into events or repeated interruptions.

**Architecture:** Evaluate local rules against confirmed evidence. Persist disposable scheduling state per device, and send reviewed feedback through Phase 2 corrections. No dependency on external MCP.

**Tech Stack:** Rust, chrono, local SQLite queue, Svelte and optional reviewed desktop notification integration.

---

[Batch, shared gates and rollback](2026-12-22-memory-batch.md) · [Design](../specs/2026-12-22-personal-memory-design.md)

## 7.0 · Product decision

**Files** Create `docs/superpowers/reports/proactive-memory-review.md`. Read [Phase 2 temporal semantics](2026-12-22-memory-relationships.md) and [Phase 5 maintenance](2026-12-22-memory-summaries.md). Summaries are optional and never qualify as new support.

- [ ] Review real user value, allowed triggers, quality bar, delivery surfaces, snooze behavior, frequency, timezone travel, quiet hours, privacy, accessible wording and multi-device policy separately. Proposed first pilot is in-app only on one explicitly selected device with one card per day and no operating-system notification. Make the stricter defaults configurable only within the approved scope.
- [ ] Record the owner decision separately from Phase 6. Without approval stop at the review document. Do not start background scans, schedule reminders or request OS permissions. The following tasks apply only to approved triggers and surfaces.
- [ ] Create `core/src/discovery.rs` for candidates, `core/src/discovery/schedule.rs` for clock logic, `core/src/discovery/delivery.rs` for delivery and `core/tests/discovery.rs` for integration. Register `pub mod discovery;` in `core/src/lib.rs`. Keep the setting disabled per KB and per device by default.

### 7.1 · Separate discoveries, deadlines and conditional reviews

**Files** `core/src/discovery.rs` · `core/src/memory/retrieval.rs`, `core/src/temporal.rs`, `core/src/feedback.rs`, `core/src/questions.rs` · `core/tests/discovery.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib conditional_requires_opt_in` and expect an unresolved function.

```rust
#[test]
fn conditional_requires_opt_in() {
    assert_eq!(kind(true,true,false), None);
    assert_eq!(kind(true,true,true), Some("review"));
    assert_eq!(kind(true,false,true), Some("due"));
    assert_eq!(kind(false,false,true), None);
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn kind(confirmed: bool, conditional: bool, requested: bool) -> Option<&'static str> {
    match (confirmed,conditional,requested) {
        (true,true,true) => Some("review"),
        (true,false,true) => Some("due"),
        _ => None,
    }
}
```

- [ ] Only call `kind` on an eligible confirmed deadline or an owner-requested conditional check-in. A planned event never qualifies as a deadline. Require an explicit check-in for conditional plans. Skip completed, dismissed, disputed, retracted, unsupported and superseded evidence. Test that the Harbor item stays blocked on Jan 1 with no inferred restart. If explicitly requested, ask “Has compliance cleared the Harbor voucher restart?”.
- [ ] Keep discoveries separate. Nominate a relationship only with new independent support in owner-selected projects. Respect scoped exclusions and already-settled evidence. Use existing grouped Questions for decisions. Test that a summary, re-embedding or duplicate device filing never creates another suggestion. Rejection of a match cannot silently merge, reject an unrelated kind or generate a global rule.

- [ ] Run `cargo test -p pith-core --lib conditional_requires_opt_in` and `cargo test -p pith-core --test discovery`. Require the named unit test and all integration cases to pass. Commit `Derive opt-in follow-ups from active evidence`.

### 7.2 · Make scheduling deterministic

**Files** `core/src/discovery/schedule.rs` · `core/src/jobs.rs`, `core/src/discovery.rs`, `core/src/config.rs` · `core/tests/discovery.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib quiet_overnight` and expect an unresolved function.

```rust
#[test]
fn quiet_overnight() {
    assert!(quiet(23*60,22*60,8*60));
    assert!(quiet(7*60,22*60,8*60));
    assert!(!quiet(8*60,22*60,8*60));
    assert!(!quiet(12*60,0,0));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn quiet(minute: u16, start: u16, end: u16) -> bool {
    if start <= end { start <= minute && minute < end }
    else { minute >= start || minute < end }
}
```

- [ ] Inject clock and named timezone. Reject invalid minutes and unknown zones. Equal endpoints disable the quiet window. Store date precision and zone separately from UTC delivery instants. If the approved policy uses fixed local times, skip forward over nonexistent times and pick the first occurrence of repeated times. Recompute after timezone edits. Test midnight, leap day, daylight transitions, locale change, sleep and restart with a fake clock.
- [ ] Persist `.pith/discovery.sqlite` rows keyed by KB-local trigger, target, evidence revision and occurrence. Record `pending`, `shown`, `snoozed`, `dismissed` and `cancelled` transitions transactionally. Use a local-day counter for caps. Preserve dismissal for identical evidence and allow explicit rescheduling. Coalesce missed windows, skip expired events and never emit a backlog burst. Avoid cross-device promises without a shared delivery protocol.

- [ ] Run `cargo test -p pith-core --lib quiet_overnight` and `cargo test -p pith-core --test discovery`. Require the named unit test and all integration cases to pass. Commit `Persist bounded scheduling and snooze decisions per device`.

### 7.3 · Revalidate before showing any card

**Files** `core/src/discovery/delivery.rs` · `app/src-tauri/src/lib.rs`, `app/src/lib/commands.ts`, `app/src/lib/Settings.svelte`, `app/src/lib/Memory.svelte`, `app/src/lib/Discoveries.svelte`, `app/src/lib/discoveries.test.ts` · `core/tests/discovery.rs`

- [ ] Add this unit test beside the new function. Run `cargo test -p pith-core --lib disable_cancels_pending` and expect an unresolved function.

```rust
#[test]
fn disable_cancels_pending() {
    assert!(!show(false,true,false,0));
    assert!(!show(true,false,false,0));
    assert!(!show(true,true,false,1));
    assert!(show(true,true,false,0));
}
```

- [ ] Add the following implementation and use it in the path described below.

```rust
fn show(enabled: bool, current: bool, quiet: bool, shown_today: u32) -> bool {
    enabled && current && !quiet && shown_today == 0
}
```

- [ ] Check current KB, settings epoch, selected device, occurrence, dismissal, scope, revision, quiet window and cap in the final claim transaction. Cancel stale jobs on edit, undo, shutdown, consent withdrawal and KB switch. Render the current row by stable key. An interrupted render must not create duplicate cards.
- [ ] Provide opt-in, pause, quiet hours, snooze, dismiss, stop suggesting, open evidence and disable. Label uncertain plans. Explain triggering sources. Distinguish dismissing one occurrence from confirming an exclusion and from editing the underlying fact. Offer undo for owner decisions. Avoid revealing note text in unattended surfaces. Require an independent explicit notification opt-in if approved beyond the pilot.
- [ ] Run `npm --prefix app test -- discoveries.test.ts`. Verify keyboard access, disable while queued, rapid double action, zero cards after exclusion and correct source navigation. Replay two simulated devices and ensure only the selected pilot device is enabled.

- [ ] Run `cargo test -p pith-core --lib disable_cancels_pending` and `cargo test -p pith-core --test discovery`. Require the named unit test and all integration cases to pass. Commit `Show revocable in-app follow-ups without changing factual state`.

**Release** Run a synthetic clock replay before any approved pilot. Measure candidate precision, duplicates, stale cards, quiet-hour violations, usefulness feedback and dismissals with counts. Require zero invalid status transitions, duplicate deliveries, quiet-hour violations and unsolicited notifications. No automatic expansion based on engagement. Roll back by disabling the scheduler, cancelling pending work and retaining approved owner corrections. Capture and Ask remain usable.
