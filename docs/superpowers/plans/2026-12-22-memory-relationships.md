# Phase 2 · Relationships, time and owner feedback Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Recognize prior work without merging a feature into its tasks, and make every interpretation inspectable and reversible.

**Architecture:** Add versioned assertions to completed device batches. Derive graph and review state from the effective history, and use the existing writer lease for owner decisions.

**Tech Stack:** Rust, serde, chrono, SQLite, Tauri, Svelte and Vitest.

---

[Batch, shared gates and rollback](2026-12-22-memory-batch.md) · [Design](../specs/2026-12-22-personal-memory-design.md)

## Resume task 2.5

**Checkpoint `e8db28b` · 2026-12-23.** Tasks 2.1–2.4 passed spec and quality review. The earlier guard deployment and the final combined test run are still open. The checkpoint added only `feedback::suggest`, its module export and the passing `decision_scope` unit test. No production caller uses it yet. Start at the first unchecked implementation step under 2.5 and review the whole task including the checkpoint.

1. Add a failing integration case in `core/tests/relationships.rs` using the format-2 Harbor history and real filing path. Expect one grouped parent question, two completed children, no Meadow candidate and a blocked feature with a conditional restart. Preserve the format-1 control in `core/tests/personal_eval.rs`.
2. Connect proposals to `feedback::suggest` and extend `relationships::active_assertions` for causal decisions. Keep confirmed and provisional links separate. Quarantine cyclic decision dependencies from sync. Exercise subset selection, rejection without repeat, new independent support, stale previews, forget, exclusion and undo.
3. Carry the decision and identity-impact preview APIs into 2.6. The existing graph supports reversible merges. The owner-facing preview remains pending. Run the focused tests listed under 2.5, then both reviews.

**Migration constraints.** SQLite schema 2 is derived. It does not authorize format-2 history writes. Keep activation opt-in and test only on disposable KBs. After all writing devices have the guard and the owner acknowledges the upgrade, acquire `filer::write_lock` then `inbox.lock` across publication of `facts/FORMAT`. Atomic memory log publication requires `.pith` and `facts` on the same filesystem. Use fresh batch IDs after interrupted writes.

## File map and order

Run the batch fixture and score Phase 1 first. Use `core/src/knowledge_format.rs` for write compatibility, `core/src/assertions.rs` for wire records, `core/src/relationships.rs` for the graph, `core/src/temporal.rs` for event interpretation and `core/src/feedback.rs` for owner decisions. Register these in `core/src/lib.rs`. Integration tests share `core/tests/relationships.rs`. The desktop reads the same decisions as Questions and Changes.

### 2.1 · Guard every writer before upgrading

**Files** `core/src/knowledge_format.rs` · `core/src/lib.rs`, `core/src/kb.rs`, `core/src/inbox.rs`, `core/src/store.rs`, `core/src/filer.rs`, `core/src/git.rs` · `core/tests/relationships.rs`

- [x] Add this unit test beside the new function. Run `cargo test -p pith-core --lib format_guard_refuses_future` and expect an unresolved function.

```rust
#[test]
fn format_guard_refuses_future() {
    assert!(writable(None, 1));
    assert!(!writable(Some("2"), 1));
    assert!(!writable(Some("bad"), 2));
    assert!(writable(Some("2\n"), 2));
}
```

- [x] Add the following implementation and use it in the path described below.

```rust
fn writable(marker: Option<&str>, supported: u32) -> bool {
    match marker {
        None => true,
        Some(s) => matches!(s.trim().parse::<u32>(), Ok(v) if v >= 1 && v <= supported),
    }
}
```

- [x] Before changing the open or write paths, add this integration test in `core/tests/relationships.rs`. Run `cargo test -p pith-core --test relationships stale_writer`. On `566a304` it fails at `Kb::open(&kb.root).is_err()` because the current reader accepts format 999. After the guard all three refused operations must leave the disposable inbox and facts unchanged.
Use a newly initialized disposable KB for this test only. The synthetic marker is removed to let the test read and compare the original legacy history.

```rust
mod common;
#[test]
fn stale_writer() {
    use pith_core::{inbox, kb::Kb, store};
    let (_dir,kb) = common::setup();
    let facts = store::load(&kb).unwrap();
    let notes = inbox::read_all(&kb).unwrap();
    let marker = kb.facts_root().join("FORMAT");
    std::fs::write(&marker, "999\\n").unwrap();
    assert!(Kb::open(&kb.root).is_err());
    assert!(inbox::append(&kb,"stale writer",common::t0()).is_err());
    assert!(kb.add_owner_aliases(&["unsafe".into()]).is_err());
    std::fs::remove_file(marker).unwrap();
    assert_eq!(store::load(&kb).unwrap(), facts);
    assert_eq!(inbox::read_all(&kb).unwrap(), notes);
}
```

- [x] Read `facts/FORMAT` at open and immediately before every append, capture, rebuild and commit. Treat only NotFound as legacy. Propagate access errors. First release supports 1 and refuses newer versions with an upgrade message. Test a stale open handle after another device writes 2. Compare source hashes and verify zero writes.

- [ ] Ship this guard to all writing devices before activation. `566a304` ignores unknown files and cannot be made to refuse a write remotely. Require an explicit all-devices upgrade acknowledgment. Keep legacy mode if any writer is unguarded. Test with a guard-only binary. Keep `facts/FORMAT` in the Git path already staged by `git::commit`. Activate 2 under `filer::write_lock` only after task 2.6, using synced temporary file and atomic rename. Never remove the marker to downgrade.

- [x] Run `cargo test -p pith-core --lib format_guard_refuses_future` and `cargo test -p pith-core --test relationships`. Require the named unit test and all integration cases to pass. Commit `Guard KB writers against unsupported formats`.

### 2.2 · Persist assertions with provenance

**Files** `core/src/assertions.rs` · `core/src/store.rs`, `core/src/records.rs`, `core/src/index/refresh.rs`, `core/src/memory/cache.rs`, `core/src/state.rs`, `core/tests/store.rs` · `core/tests/relationships.rs`

- [x] Add this unit test beside the new function. Run `cargo test -p pith-core --lib only_winning_evidence` and expect an unresolved function.

```rust
#[test]
fn only_winning_evidence() {
    assert!(!eligible(false, None));
    assert!(!eligible(true, Some(false)));
    assert!(eligible(true, None));
    assert!(eligible(true, Some(true)));
}
```

- [x] Add the following implementation and use it in the path described below.

```rust
fn eligible(complete: bool, winning_extraction: Option<bool>) -> bool {
    complete && winning_extraction.unwrap_or(true)
}
```

- [x] Define a serde tagged `Assertion` envelope. Use existing ID newtypes for note, entity and batch references. Add `id_type!(AssertionId);` and `new_assertion_id` with the same random suffix as `new_fact_id` and prefix `a_` in `core/src/ids.rs`. Use `chrono::DateTime<chrono::FixedOffset>`, `Status`, `When` and offset-preserving timestamps. This is the serialized contract for a proposed edge. Require matching device directory, version, batch and endpoint types.

```json
{"v":2,"id":"a_ui","device":"d_a","batch":"b_a","at":"2026-12-22T10:00:00+07:00","origin":"inference","status":"unconfirmed","project":"project/harbor","from":"item/ui","kind":"part_of","to":"item/voucher","valid_from":"2026-12-22","valid_until":null,"sources":[{"note":"n_ui","fact":"f_ui","quote":"Voucher UI"},{"note":"n_update","fact":"f_stop","quote":"voucher feature"}],"depends_on":[],"replaces":[]}
```

- [x] Use a flattened enum tagged `kind`. Support `part_of`, `related_to`, `depends_on` and `blocked_by` with entity endpoints. Use a separate `supersedes` payload for assertion IDs. Add `event` with fact reference, role, basis, `When`, condition and reason. Add `alias`, `subtype` and `preference` with subject and value. Add `decision` with action, target assertion IDs, predecessor heads and optional scope exclusion. Owner reversals target decision IDs. Store a source note plus its verbatim span for non-owner claims. A decision may rely on explicit owner provenance and referenced targets. Keep model proposals unable to manufacture owner fields. Test serde round trips for every variant.

- [x] Store `facts/<device>/memory.jsonl` with `append_lines` before the same FiledEntry end marker. Extend `write_batch` with a slice and preserve `append_batch` as an empty-slice wrapper. Add `Knowledge.assertions`. Record owner decisions in separate completed batches. For extractions require the generating note's winning batch, and independently validate all other supports. Never count a duplicate, summary or second extraction as another source. Deduplicate identical IDs. Treat unequal payloads under one ID as conflicts. Fail closed on unknown completed record versions and corrupted assertion history. Preserve legacy malformed-line warnings.
- [x] Include sorted assertions in source digests, cache equivalence and the direct append guard. Compare serialized offsets as well as instants. Disable narrow append on changed assertions. Test missing marker, failed filing, late device winner, same-ID rewrite and alias change. Rebuild from complete records and compare effective IDs with incremental results.

- [x] Run `cargo test -p pith-core --lib only_winning_evidence` and `cargo test -p pith-core --test relationships`. Require the named unit test and all integration cases to pass. Commit `Persist versioned memory assertions in completed batches`.

### 2.3 · Build a scoped graph

**Files** `core/src/relationships.rs` · `core/src/entities.rs`, `core/src/state.rs`, `core/src/memory.rs`, `core/src/index.rs`, `core/src/index/refresh.rs`, `core/src/views.rs`, `core/tests/index_views.rs` · `core/tests/relationships.rs`

- [x] Add this unit test beside the new function. Run `cargo test -p pith-core --lib parent_cycle` and expect an unresolved function.

```rust
#[test]
fn parent_cycle() {
    let edges = [("ui","voucher"),("voucher","harbor")];
    assert!(!can_parent("harbor","ui",&edges));
    assert!(!can_parent("ui","ui",&edges));
    assert!(can_parent("sort","voucher",&edges));
}
```

- [x] Add the following implementation and use it in the path described below.

```rust
fn can_parent<'a>(child: &'a str, parent: &'a str, edges: &[(&'a str,&'a str)]) -> bool {
    let mut pending = vec![parent];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(node) = pending.pop() {
        if node == child { return false; }
        if seen.insert(node) {
            pending.extend(edges.iter().filter(|e| e.0 == node).map(|e| e.1));
        }
    }
    true
}
```

- [x] Resolve active owner corrections and canonicalize merged endpoints before checking reachability. Validate all selected edges together. For sync-created cycles quarantine all participating edges and show one conflict. Traverse active intervals only. Keep provisional links visible but outside confirmed rollups. No parent status inheritance.
- [x] Normalize `related_to` as a sorted pair. Keep `depends_on` and `blocked_by` directional with optional end times. Preserve a textual quoted blocker when no entity exists. `supersedes` points to prior assertion IDs. Route `same_as` exclusively through previewed reversible `MergeEntity`. Scope aliases by project and kind, require unique confirmed identity or explicit ID, and keep same-title items distinct. Use stable disambiguated IDs on creation. Store feature/task subtype as optional metadata.
- [x] Add derived `edges(assertion_id TEXT PRIMARY KEY,src TEXT,dst TEXT,kind TEXT,project TEXT,confirmed INTEGER)` plus forward and reverse indexes to SQLite schema 2. Rebuild known v0/v1 in `Index::checked` and `refresh_locked` through the leased migration path. Update `append_locked` version check. Preserve unknown versions. Use one transaction with existing manifest and checkpoint for full and changed edge rows. Keep unaffected edge entries intact on partial fact updates. Test v1 migration, undo, graph parity and interruption. Render confirmed and inferred links separately in Markdown.

- [x] Run `cargo test -p pith-core --lib parent_cycle` and `cargo test -p pith-core --test relationships`. Require the named unit test and all integration cases to pass. Commit `Derive scoped relationships without conflating identity`.

### 2.4 · Separate observations from plans

**Files** `core/src/temporal.rs` · `core/src/dates.rs`, `core/src/extract.rs`, `core/src/validate.rs`, `core/src/filer.rs`, `core/src/ask.rs`, `core/src/questions.rs`, `core/tests/dates.rs` · `core/tests/relationships.rs`

- [x] Add this unit test beside the new function. Run `cargo test -p pith-core --lib a_plan_does_not_restart` and expect an unresolved function.

```rust
#[test]
fn a_plan_does_not_restart() {
    assert!(!observed(true, false));
    assert!(!observed(false, true));
    assert!(observed(false, false));
}
```

- [x] Add the following implementation and use it in the path described below.

```rust
fn observed(scheduled: bool, conditional: bool) -> bool {
    !scheduled && !conditional
}
```

- [x] Extend the v2 extraction schema and validator with clause-local verbatim spans, event role, effective `When`, basis (explicit, relative, capture_inferred or unknown), condition and reason. Require dates and reasons to occur in their own quoted clause. Validate against `dates::explicit_dates` and `resolve_relative` with the capture offset. Ambiguous numeric dates require review. Missing observed dates may use labeled capture inference. Never reuse a future clause's date for current status.
- [x] In the Harbor case emit one blocked parent status fact and attach its reason. Store a separate planned restart assertion with Jan 1 and “after unblock”. Only observed events can set actual status. Explicit deadlines stay Due. Keep old due facts and dropped facts untouched. In Questions suppress a date prompt solely caused by the other clause. Preserve real date conflicts. Exercise English and Vietnamese, missing dates, a date range and Jan 3 actual restart.
- [x] Add `known_at` and `effective_on` to the history query. Cut off complete batches by recorded time before resolving winners and corrections, then apply effective dates and valid intervals. Preserve both the Dec 22 understanding and the later corrected one. Keep precision of ranges and mark unknown effective time. Cite original quotes in Ask.

- [x] Run `cargo test -p pith-core --lib a_plan_does_not_restart` and `cargo test -p pith-core --test relationships`. Require the named unit test and all integration cases to pass. Commit `Keep conditional restarts separate from observed status and deadlines`.

### 2.5 · Resolve one grouped question and retain exclusions

**Files** `core/src/feedback.rs` · `core/src/questions.rs`, `core/src/conflicts.rs`, `core/src/extract.rs`, `core/src/filer.rs`, `core/src/memory.rs`, `core/tests/questions.rs` · `core/tests/relationships.rs`

- [x] Add this unit test beside the new function. The checkpoint passed `cargo test -p pith-core --lib decision_scope`.

```rust
#[test]
fn decision_scope() {
    assert!(!suggest(true, false, false));
    assert!(!suggest(false, true, false));
    assert!(suggest(false, true, true));
}
```

- [x] Add the suggestion predicate. Wiring it into filing remains in the next step.

```rust
fn suggest(excluded: bool, settled: bool, independent_new_support: bool) -> bool {
    !excluded && (!settled || independent_new_support)
}
```

- [ ] Propose unconfirmed parents from same-project topic evidence with compatible child and feature descriptions. Distinguish inference from a verified explicit quote. Reuse confirmed links on follow-up even beyond 20 notes. Similarity alone cannot create edges. Use `(project,kind,canonical endpoints,sorted independent support IDs)` for a settled decision. Store exclusion without evidence suffix for persistent suppression. Apply before candidate expansion and question grouping.
- [ ] Group by parent and source decision. Ask “Are the UI and sorting tasks part of this feature?” Offer both, subset or neither. Group redundant new-parent uncertainty with the proposal, keeping distinct identity conflicts separate. Show the affected facts and excerpts on demand. Never route link selection to `PickEntity`. Test confirmed, rejected and dismissed outcomes separately.
- [ ] Re-read under lease, compare expected revision and candidate set, and append all selected confirmations and explicit rejections in one batch. A stale answer returns refresh-required. Forget withdraws active learning while preserving history. Offer an additional exclusion. Edits supersede prior assertions. A general preference requires explicit approval. Test that a one-off deadline correction creates none.
- [ ] Use `replaces` as causal predecessor IDs. Concurrent contradictory successors remain visible, inactive and unresolved until a decision references both. Undo appends a reversal referencing decision IDs. Resolve reversals newest dependency first including undo-of-undo. Extend `list_batches` and `undo_batch` for assertion-only and mixed batches, preserving unrelated corrections. Retraction invalidates dependent claims unless surviving independent evidence still supports them. Test shuffled logs, partial rejection and deterministic replay.

- [ ] Run `cargo test -p pith-core --lib decision_scope` and `cargo test -p pith-core --test relationships`. Require the named unit test and all integration cases to pass. Commit `Group feature link decisions and replay scoped feedback`.

### 2.6 · Give the owner control

**Files** Modify `app/src-tauri/src/lib.rs`, `app/src/lib/commands.ts`, `app/src/App.svelte`, `app/src/lib/Questions.svelte`, `app/src/lib/Changes.svelte` and `cli/src/main.rs`. Create `app/src/lib/Memory.svelte`, `app/src/lib/memory.ts` and `app/src/lib/memory.test.ts`.

- [ ] Run `npm --prefix app test -- memory.test.ts` with this test before adding the module. Expect module resolution failure.

```ts
import { expect, test } from "vitest"
import { partition } from "./memory"
test("explicit subset", () => {
  expect(partition(["ui","sort"], ["ui"])).toEqual({confirm:["ui"], reject:["sort"]})
})
```

- [ ] Implement the selection helper. Preview the rejected set and require Save. Cancel writes nothing.

```ts
export function partition(ids: string[], picked: string[]) {
  const chosen = new Set(picked)
  if (picked.some(id => !ids.includes(id))) throw Error("Refresh this question")
  return {confirm:ids.filter(id => chosen.has(id)), reject:ids.filter(id => !chosen.has(id))}
}
```

- [ ] Register `memory_list`, `memory_preview` and `memory_decide` via the Tauri handler using `open_kb` and blocking tasks. Use a revision plus ID list, validate again in Rust and refresh counters, Changes and Questions on save. Give CLI users the same list, preview and decision path. Show aliases, learned terminology, exclusions, inferred entities, relationships and preferences with filters for project, type, confirmation and search. Show reason, scope, excerpts, last change and affected items. Offer confirm, edit, reject, forget, exclude and undo. Preview merge impact before committing. Explain retained sources and Git history.
- [ ] Test keyboard-only subset selection, narrow viewport, stale preview, undo, and no action on cancellation. Run `npm --prefix app test -- memory.test.ts` and the batch gates. Walk through the full Harbor sequence before enabling format 2. Commit `Expose Memory inspection and reversible owner actions`.

#### 2.6a · One evidence path and one liveness result

Added 2026-12-26. Fourteen follow-up commits fixed reported quotes one at a time while the same rules stayed implemented separately in validation, filing, Graph, Registry, Memory and Questions. This step replaces the copies. It adds no feature, format or stored field, and embeddings take no part in it.

**Invariants.** Review of 2.6 is against this list.

1. **Clause.** A fact's project comes only from its own clause. A quote covering several clauses gives no project evidence. Each person is judged by the clauses of the quote that name them, so `Meadow: I met Lan\nHarbor: cards shipped` resolves Lan under Meadow even when Harbor excludes that alias.
2. **Scope.** An exclusion applies only in its own scope. The same alias in another project, and canonical names everywhere, keep working.
3. **Liveness.** Graph, Registry, Memory, preferences, Changes/Undo, Questions and Ask agree on which assertions are live for the same knowledge and day.
4. **Excerpts.** An excerpt is current only while its effective fact, after Retract and Replace, still supports the row. Otherwise it is historical.
5. **Last change.** `at` is the later of the last owner action aimed at the row and the last batch that changed what the row displays. Unrelated batches never move it.

**Files** Create `core/src/evidence.rs` and `core/tests/memory_invariants.rs`. Modify `core/src/{lib,text,validate,extract,temporal,relationships,entities,state,feedback,questions,ask,memory}.rs`. Put new tests in the new file, not in `relationships.rs`.

- [x] **Matrix tests first.** Write table-driven tests for the five invariants and record which cells fail before changing production code.
  - Clause and scope: separator (newline, `;`, `. `, `! `, `? `) × quote (clause only, full note) × fact type (item, decision, shipped, meeting, speaker) × format (1, 2) × clause order. Include abbreviations such as `Dr. Lan`. A format 2 event-gate rejection is a valid result only where the table says so.
  - Liveness: for each event sequence (retract source, replace source, exclude, reject, undo, undo of undo, merge, cross-project move, parent cycle, successor chain, unsupported successor), compare every consumer with the one liveness result. Shuffle the logs and require the same answer.
  - Excerpts and last change: after every batch in those sequences, compare each row with the row before it. Require `at` to move when the row changed and to stay when an unrelated batch was added.
- [x] **Clause and scope.** `evidence.rs` owns splitting text into clauses, the projects each clause names, finding the one clause for a quote (or reporting that it is ambiguous), and the clauses that name a person. Validation and filing both call it.
  - Remove `clause_text_for_quote`, `clause_projects_for`, `local_project_evidence` and the three repeated split blocks in `gather`.
  - Ticket keys and `@mentions` use the clause containing them. Topic expansion does too, so an alias is offered only under projects named in that clause.
  - `is_event_clause` uses the shared hard and sentence boundaries, with one abbreviation list. It keeps its separate-plan rule, which is about time and not scope.
  - Keep the existing rule that a multi-note request drops an alias excluded by any project in the batch. It limits what is sent to the model. Validation still decides.
- [x] **Liveness.** One resolver in `relationships.rs` returns live assertions, confirmation, suppressed edges with the reason, conflicts and the decision replay. `State` holds the result, and every consumer reads it.
  - `Graph::at` becomes a projection of that result. Remove the second copy of its scope and exclusion checks.
  - One function derives item projects from effective facts. `State` and the Registry phase both use it, replacing `inferred_item_projects`. Registry is built before State, so it may call the resolver itself, but its answer must equal the final one.
  - Dependencies on an excluded, cross-project, retracted-endpoint or cycle-quarantined edge are inactive. Repeat cycle detection until no more edges are suppressed.
  - A supported confirmed successor replaces its predecessors through the whole `replaces` chain. Losing support restores the predecessor. Exclusion, scope or cycle suppression does not, so an owner exclusion never revives an older belief.
  - Support and replacement depend on each other. Let `support(live)` be the supported set when `live` decides what is replaced. Start with `lower = {}`, then repeat `upper = support(lower)` and `lower = support(upper)` until `lower` is stable. Use `lower` for what is live and `upper` for what is replaced. Undecided loops stay inactive, and input order cannot matter.
- [x] **Excerpts and last change.** One predicate decides whether a cited fact still supports a row. It is false when the fact is retracted, or when a Replace dropped an entity the row is about. Liveness, Memory and Questions all use it.
  - One replay walks completed batches in order, builds the rows, and compares each with its previous version, ignoring `at`. Owner actions aimed at a row are the only other input.
  - Remove `merge_assertion_changes`, `fact_scope_changes`, `evidence_last_changes`, `displayed_item_project`, `displayed_edge_scope` and the replay half of `registry_last_changes`.
  - Cost: time `entries` on a synthetic KB with 1,000 batches before and after. If the new version takes more than twice as long, stop and report the numbers. Do not add a cache without a decision.
- [x] **Gates.** Run the full `pith-core` and `pith` tests, `npm --prefix app test`, `npm --prefix app run check` and `cargo check` for the Tauri crate. Existing expectations stay. If one contradicts an invariant, stop and report it instead of editing the test. Commit each step separately.

**Result, 2026-12-26** Implemented in `deae3fa` through `c6e4821`. Two review rounds found regressions, fixed in `88ebb25` and `c6e4821`. The final review found no remaining invariant violation. `pith-core` and `pith` tests passed three times in a row (464 passed, 6 ignored). The last-change replay stayed under the 2x limit on every synthetic shape timed: the worst was 168 ms against 105 ms, with 200 links and 40 replacements. The random replay check covers Graph, Memory and last change. Merges, Questions and Ask are covered by the matrix tests only.

**Stop rule** A new finding blocks 2.6 only if it breaks one of the five invariants on a current client. Fix it in the shared code and add a table row, not a one-off test. Anything else goes to the backlog in `TODO.md`. The older-client guard, native Harbor walkthrough and format 2 activation stay later gates.

**Rollback** Disable new proposals and writes to the extension. Preserve v2 reading, owner decisions and exclusions. Rebuild local projections using a compatible binary. Never rewrite old events or reinterpret historical due dates automatically.
