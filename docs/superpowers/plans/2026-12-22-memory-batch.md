# Personal memory · Phases 2–7 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver one reviewable batch of six sequenced plans for learning from prior work, retrieving it and acting only within owner-approved boundaries.

**Architecture:** Extend the existing Rust memory snapshot and append-only history. Keep search, summaries and notification queues disposable. Ship independently with conservative defaults and a replay oracle at each boundary.

**Tech Stack:** Rust 2021, rusqlite + FTS5, Svelte 5, Tauri, CLI connectors, optional local ONNX and embedded vector search.

---

## Handoff · 2026-12-23

**Resume [Phase 2, task 2.5](2026-12-22-memory-relationships.md#resume-task-25)** on `feature/memory-relationships`. Last code commit `e8db28b`. The branch is local. No owner knowledge base was upgraded.

| Work | State | Commit |
|---|---|---|
| Synthetic fixtures and frozen Phase 1 comparison | Complete for baseline use | `07b1623`, `04991bb` |
| 2.1 Writer compatibility guard | Implemented and reviewed. Deployment pending | `a510b61` |
| 2.2 Versioned assertion storage | Implemented and reviewed | `825b571` |
| 2.3 Scoped relationships and SQLite schema 2 | Implemented and reviewed | `99559ec` |
| 2.4 Conditional plans and historical reads | Implemented and reviewed | `65df0d5` |
| 2.5 Grouped decisions | Only the suggestion predicate and its unit test exist | `e8db28b` |
| 2.6 Memory controls, then Phases 3–5 | Pending in that order | No implementation |
| Phases 6–7 | Outside the current execution request | Separate approvals required |

Continue using fresh GPT-6.2-Sol medium implementers with spec review followed by quality review. To conserve the weekly allowance, run focused regressions for fixes and consolidate broad verification into one final run. The combined checks below remain outstanding on the completed implementation. Do not infer release readiness from the earlier green runs.

Use `PITH_CONTROL_REV=04991bb` for the [frozen control](../reports/memory-evaluation.md#comparing-against-frozen-phase-1). The live tree now has a different product fingerprint. Extend `compare_modes` for Phase 2 onward and compare by dataset revision and query. The 400 held-out cases were rule-generated and sample-reviewed. Independent labeling and automatic identity precision remain unverified.

## Start here

Base `566a304` on `feature/memory-foundation`. Read the [approved direction](../specs/2026-12-22-personal-memory-design.md), [Phase 0 model shortlist](2026-12-22-memory-baseline.md) and [Phase 1 measurements](../reports/2026-12-22-memory-foundation.md). One planning batch gives each phase its own implementation, release decision and rollback. No automatic rollout from one phase to the next.

| Order | Execution file | First usable outcome | Go / hold |
|---|---|---|---|
| 2 | [Relationships, time and owner feedback](2026-12-22-memory-relationships.md) | A feature can be blocked while its two children stay done | Required first. Ship format guards before producing new records |
| 3 | [Local multilingual retrieval](2026-12-22-memory-hybrid.md) | An English note can find Vietnamese evidence | Benchmark candidates. Keep lexical mode when a gate fails |
| 4 | [Bounded investigation](2026-12-22-memory-investigation.md) | Ask or filing can check additional sources | JSON first. Native adapter only per verified connector |
| 5 | [Grounded summaries](2026-12-22-memory-summaries.md) | Inspect a short account and open its supporting events | Optional after measured evidence quality and invalidation tests |
| 6 | [External MCP](2026-12-22-memory-external.md) | An explicitly approved client can read a narrow scope | Separate owner access and privacy decision before integration |
| 7 | [Discoveries and reminders](2026-12-22-memory-discovery.md) | Inspect an opt-in suggestion without changing state | Separate product decision. Independent of Phase 6 approval |

Phases 2–4 are the immediate initiative. Phase 4 needs the Phase 3 retrieval interface, even if semantic ranking remains disabled. Phases 6 and 7 both consume the scoped read contract from Phase 4. Run in table order, recording a deferred decision for any optional phase that lacks approval. Never block local features on permission to share data.

At 100k synthetic notes the fixed planner payload is 145 bytes. Filing exposed 7/8 titles, fixed Ask found 3/8 sources, and cross-language retrieval missed. An incremental update took about 75 ms for state plus 400 ms for SQLite. One source fingerprint took 187 ms. The 46 ms warm lookup figure excludes file loading and verification. Measure the complete path before promising a 300 ms response. Source counts and title visibility measure different things.

## First execution batch

Start with the synthetic Harbor control, the Phase 1 comparison runner and 2.1. Freeze the larger set before tuning retrieval. Run tasks 2.2–2.6 behind a disabled writer switch. Deliver the migration guard separately before enabling it on any existing KB. Each numbered task ends in a scoped local commit. Keep model selection, connector verification, access review and product review as evidence-based decisions.

| Critical handoff | Producer | Consumer check |
|---|---|---|
| Completed event and stable source ID | 2.2–2.4 | Replaying a reversed device order yields the same effective graph and event dates |
| Revision and scoped exclusion | 2.5 | 3.4 and 4.1 cannot resurrect a rejected edge by similarity or tool call |
| Checked original evidence | 3.4 | 4.3 and 5.1 can trace each assertion to an active source |
| Budgeted read session | 4.1–4.4 | Phase 6 can narrow every grant, including both endpoints of a link |
| Dependency revision and withdrawal | 2.5, 3.3, 5.2 | Disabling a feature hides stale search hits, sentences and pending cards before cleanup |

## Shared acceptance fixture and scoring

**Files** Create `fixtures/memory/v1/harbor.json`, `core/tests/common/personal.rs`, `core/tests/personal_eval.rs` and `docs/superpowers/reports/memory-evaluation.md`. Reuse `core/tests/common/mod.rs` setup, add, file and t0. Import the helper via `mod common;` and `pub mod personal;` in common. Leave `fixtures/public` untouched.

- [x] Commit this synthetic case as JSON. Map logical keys to actual IDs after filing. Generate one distinct inventory note and one completed unrelated item per gap position, in separate successful batches. Use the capture offset for every day boundary.

```json
{
  "version": 1,
  "id": "harbor-compliance",
  "history": [
    ["ui","Harbor","Voucher UI","done"],
    ["sort","Harbor","Voucher sorting","done"],
    ["meadow","Meadow","Voucher UI","done"]
  ],
  "gap": 25,
  "at": "2026-12-22T10:00:00+07:00",
  "text": "Harbor voucher feature is stopped by compliance, we will continue to run it again in 1/1/2027 after unblock.",
  "relevant": ["ui","sort"],
  "exclude": ["meadow"],
  "parent": "Harbor voucher feature",
  "status": "blocked",
  "effective": "2026-12-22",
  "basis": "capture_inferred",
  "planned": "2027-01-01",
  "condition": "after unblock",
  "actual_restart": null,
  "follow_up": "Tính năng voucher của Harbor vẫn đang chờ tuân thủ."
}
```

- [x] Generate two same-title items with distinct stable IDs and project references through the store fixture. Do not let a global slug collapse the negative control. Seed Dec 12 history, Dec 13 gap at one-minute intervals, then file the update. Use deterministic canned replies and an injected clock. Test recovery on Dec 23, Jan 1 and Jan 2, and an explicit resumed event Jan 3. The Jan 1 plan never backfills an actual date.
- [ ] Before tuning, create `fixtures/memory/v1/dev.jsonl` and `held_out.jsonl` using the same shape plus `family`, `language`, `intent`, `automatic_target` (nullable), `expected_questions`, `active_sources` and `forbidden_sources`. Freeze by Git revision in the evaluation report. Split by project and paraphrase family. Keep Harbor in development. Proposed minimum per intent is 40 development and 200 independently labeled held-out requests, balanced across English, Vietnamese, mixed and translated queries. Include at least 100 resolvable cases per intent and adversarial no-match, scoped homonyms, concurrent owners, pasted instructions, stale citations and hostile text. Have a second review check labels before scoring. Never train or tune against the held-out cases.
- [x] Add this scoring primitive in `core/tests/personal_eval.rs`. Run `cargo test -p pith-core --test personal_eval distinct_five` first with the test alone (missing function), then with the helper (one pass).

```rust
fn hits(got: &[&str], want: &[&str]) -> usize {
    let mut seen = std::collections::BTreeSet::new();
    got.iter().copied().filter(|id| seen.insert(*id)).take(5)
        .filter(|id| want.contains(id)).count()
}

#[test]
fn distinct_five() {
    assert_eq!(hits(&["a","a","x","y","z","b","c"], &["a","b","c"]), 2);
}
```

- [ ] Record raw numerator and denominator per language, intent and ambiguity class. Measure recall as total distinct correct targets at five divided by total gold targets. Separately count false positives on empty gold. Precision is correct automatic identities divided by attempted automatic identities. Count abstentions, coverage, unnecessary questions, repeated settled questions, unsupported merges, stale claims, contradictory evidence lost, tool calls and prompt tokens. Missing predictions score as misses. No automatic decisions means unmeasured precision. With fewer than 100 decisions per intent keep any expanded automation experimental. Report sample uncertainty and all failures.
- [x] Create ignored test `compare_modes` in `core/tests/personal_eval.rs`. Feed the same ordered requests to each available mode on the same snapshot. Start with frozen Phase 1 and Phase 2, then add semantic only, fused, fused + graph, JSON rounds and summaries. Produce one JSON line per query with mode, dataset revision, latency, result IDs, citations, budget usage and scores. Keep synthetic raw logs in a temporary folder. Never emit real owner quotes. Record unavailable modes as unavailable. Run the baseline before modifying retrieval. Commit `Freeze bilingual memory evaluation and Harbor acceptance cases`.

## Execution discipline and release gates

- [ ] For each chapter start from a green parent commit. Run the listed failing test before writing the function, then implement the production integration and adversarial tests before committing. Rust snippets use module-local unit tests. Add tests to each named integration suite too. Wire new modules through their parent with `mod` or `pub mod`. Use `git add --` with the task's exact changed paths and `git diff --cached --check` before each scoped commit. Review against the design and then review correctness. Fix findings before downstream work.
- [ ] At each boundary run the following from the repository root. All selected tests must pass. The offline suite must pass all eight recorded cases with zero unsupported, wrong or uncited claims. Preserve previous request bytes by keeping legacy replay mode available. New request shapes get separate synthetic recordings. Run frontend checks for every desktop change.

```bash
set -eo pipefail
cargo test -p pith-core -p pith -p coppice-connectors
cargo test -p pith-core --test eval eval_offline_meets_bar -- --nocapture
cargo check -p pith-app
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
git diff --check
```

- [ ] Run release probes in three fresh processes on AC power. Use separate prepared 1k, 10k and 100k disposable stores with real inbox and completed device batches. Prepare bulk histories outside timed work, then time 100 durable captures at each size. Record raw device and OS, CPU, RAM, revision, model and runtime digest, index and sidecar bytes, peak RSS, cold start, warm p50/p95, and queue catch-up. Include file loads, freshness checks, local query inference, scoped filtering and bundle assembly. Report model response and total prompt separately. Do not reuse the small inbox or open-reader microbenchmarks as the end-to-end measurement.

```bash
set -eo pipefail
logs=$(mktemp -d)
cargo test --release -p pith-core --test personal_eval --no-run
for run in 1 2 3; do
  cargo test --release -p pith-core --test personal_eval compare_modes -- --ignored --test-threads=1 --nocapture >"$logs/run-$run.log" 2>&1
done
```

- [ ] From Phase 3 repeat the release command with `--features semantic` added after `-p pith-core` on both Cargo commands and pinned assets installed locally. The default build measures lexical fallback. For semantic release evidence fail the run if the target mode is missing or silently using fallback.

- [ ] Record decisions and regressions in `docs/superpowers/reports/memory-evaluation.md` by phase. For expanded automation require recall@5 ≥95%, automatic precision ≥99%, zero unsafe regressions, capture p95 <100 ms and warm local retrieval p95 <300 ms at 100k. Report each intent separately. If a gate fails, keep the last safe mode, record the failing slice, profile it and retest with newly frozen validation data after tuning. Preserve manual review and capture. Do not lower thresholds or skip freshness checks.
- [ ] For every new projection compare replay and incremental results after every prefix including failed writes, duplicate winners, reordering, interrupted jobs, undo and hot journals. Verify `.pith/` stays ignored. Test upgraded and fresh installs on macOS, Windows and Linux using `.github/workflows/ci.yml` before distribution. Update `README.md` and `RELEASING.md` with feature switches, required versions, recovery and user-visible limitations. Never downgrade a knowledge base to a writer unable to interpret its history.
