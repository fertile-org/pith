# Personal memory Phase 0 implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Measure what filing and Ask can retrieve today, reproduce missing historical context offline and establish a repeatable performance baseline before changing retrieval.

**Architecture:** Exercise public core APIs from an integration test with a deterministic in-memory history and a disposable on-disk SQLite index. Keep the existing end-to-end replay suite as a separate guard against extraction and citation regressions. Report misses without making the current misses permanent test expectations.

**Tech Stack:** Rust, Cargo integration tests, bundled SQLite FTS5, serde_json, tempfile and existing Pith helpers.

---

## Decision and boundaries

[Approved architecture](../specs/2026-12-22-personal-memory-design.md) · first independently runnable unit · commands run from repository root.

**First semantic configuration to evaluate in Phase 3:** [multilingual-e5-small](https://huggingface.co/intfloat/multilingual-e5-small) using the [Xenova INT8 ONNX export](https://huggingface.co/Xenova/multilingual-e5-small/tree/main/onnx) (118 MB model file), ONNX Runtime CPU and [sqlite-vec embedded in bundled rusqlite](https://alexgarcia.xyz/sqlite-vec/rust.html). Keep FTS5. No database daemon or mandatory embedding API key. The runtime, tokenizer and vectors add to the model download and disk footprint.

- Compare INT8 with the [original FP32 ONNX model](https://huggingface.co/intfloat/multilingual-e5-small/tree/main/onnx) on the same bilingual cases. Pin revision, artifact hashes, tokenizer, license metadata and runtime at integration time. Confirm matching tokenization and pooling with reference texts on macOS, Windows and Linux.
- For asymmetric retrieval use `query: ` for questions or incoming notes and `passage: ` for indexed text, including Vietnamese. Split at sentence boundaries within 512 tokenizer tokens including prefix and special tokens. Use mask-aware mean pooling and L2 normalization. Store 384 float32 values per vector. INT8 describes model weights. 100,000 such vectors alone take 153.6 MB. Measure the real vector count separately.
- Start with [vec0 cosine KNN](https://alexgarcia.xyz/sqlite-vec/features/knn.html) in a device-local sidecar outside the index replacement path. Benchmark against exact cosine search. Measure end-to-end local latency including query embedding, filtering and evidence assembly at 100k notes. Compare scoped and global lookups. If scans dominate, benchmark a separate approximate index against the exact results before adopting it.
- Ship only after comparison with structured + FTS, embeddings alone and fused retrieval on a frozen held-out set. Require improved cross-language recall, no new unsafe merges or retracted claims, and the spec's quality and latency gates. Prefer FP32 if INT8 alone fails quality. If neither qualifies, keep structured and lexical retrieval enabled and compare another multilingual model. Missing models must leave capture and search usable.

Phase 0 introduces no model download, vector dependency, production writes, MCP server or UI. The following tasks form one plan. Later subsystems have separate entry criteria at the end.

## File map

- Create `core/tests/memory_baseline.rs` for the synthetic history, scoring, filing and Ask probes, and ignored scale run. Append the Rust blocks below in order. Use `core/tests/common/mod.rs` unchanged for temporary KBs and timestamps.
- Create `docs/superpowers/reports/2026-12-22-memory-baseline.md` from captured output in Task 5. Keep raw logs outside Git.
- Reuse `core/src/extract.rs`, `core/src/ask.rs`, `core/src/state.rs`, `core/src/index.rs`, `core/src/inbox.rs` and `core/tests/eval.rs` unchanged. Keep new cases outside `fixtures/public` so existing replay keys remain valid.

## Task 1 — Define scoring independently of search

**File:** create `core/tests/memory_baseline.rs`.

- [ ] Add this failing test. Duplicate hits must not consume two positions. Exclusions measure distracting candidates separately from actual wrong merges.

```rust
mod common;
use common::{add, secs, setup, t0};
use pith_core::{
    ask::{self, Mode, QueryPlan},
    config::Config,
    entities::{entity_id, EntityKind, EntityOp, EntityRecord, Registry},
    extract, ids::{BatchId, FactId, NoteId}, inbox::Note,
    index::{self, Index}, records::*, state, store::Knowledge,
};
use serde_json::json;
use std::{collections::BTreeSet, time::Instant};

#[test]
fn score_distinct_five() {
    let got = ["a", "a", "x", "b", "c", "d", "e"];
    assert_eq!(score(&got, &["a", "d", "e"], &["x"]), (2, 3, 1));
    assert_eq!(score(&[], &["a"], &[]), (0, 1, 0));
}
```

- [ ] Run `cargo test -p pith-core --test memory_baseline score_distinct_five`. Expect unresolved `score`.
- [ ] Append the scorer. Divide summed hits by summed targets for micro recall. Never include a zero-target row in that denominator.

```rust
fn score(got: &[&str], want: &[&str], exclude: &[&str]) -> (usize, usize, usize) {
    let mut seen = BTreeSet::new();
    let top: BTreeSet<_> = got.iter().copied().filter(|id| seen.insert(*id)).take(5).collect();
    let count = |xs: &[&str]| xs.iter().filter(|x| top.contains(**x)).count();
    (count(want), want.len(), count(exclude))
}
```

- [ ] Repeat the test. Expect one pass. Imports used in later tasks may warn.
- [ ] Run `git add core/tests/memory_baseline.rs && git commit -m "Define distinct top-five memory retrieval scoring"`.

## Task 2 — Generate reproducible bilingual history

**File:** append to `core/tests/memory_baseline.rs`.

- [ ] Add the fixture test.

```rust
#[test]
fn stable_history() {
    let (notes, k) = history(30);
    assert_eq!((notes.len(), k.filed.len(), k.records.len()), (30, 30, 30));
    assert_eq!(history(30), (notes.clone(), k.clone()));
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    assert_eq!(st.items.len(), 30);
    assert!(st.items.values().all(|x| x.status == ItemStatus::Done));
    assert!(notes.iter().skip(10).all(|n| !n.text.contains("voucher")));
}
```

- [ ] Run `cargo test -p pith-core --test memory_baseline stable_history`. Expect missing `history`.
- [ ] Append the generator. Each synthetic row represents one complete batch. Keep IDs in chronological order. This workload models many named items and intentionally stresses the planner.

```rust
fn history(size: usize) -> (Vec<Note>, Knowledge) {
    assert!(size >= 30);
    let mut notes = Vec::with_capacity(size);
    let mut k = Knowledge::default();
    let mut projects = BTreeSet::new();
    for i in 0..size {
        let (project, title) = match i {
            0 => ("Harbor", "Harbor voucher UI".to_owned()),
            1 => ("Harbor", "Harbor voucher sorting".to_owned()),
            2 => ("Meadow", "Meadow voucher UI".to_owned()),
            3 => ("Harbor", "Harbor login".to_owned()),
            4 => ("Travel", "Duyệt chi phí công tác".to_owned()),
            5 => ("Travel", "Đặt vé máy bay".to_owned()),
            _ if i % 2 == 0 => ("Ops", format!("Kiểm tra báo cáo {i}")),
            _ => ("Ops", format!("Review inventory {i}")),
        };
        let at = t0() + secs(i as i64 * 60);
        let note = NoteId::new(format!("n_{}_{i:08}", at.format("%Y%m%d%H%M%S")));
        let batch = BatchId::new(format!("b_{i:08}"));
        let pid = entity_id(EntityKind::Project, project);
        let item = entity_id(EntityKind::Item, &title);
        let create = |kind, id, name| EntityRecord {
            batch: batch.clone(), op: EntityOp::Create { id, kind, name },
            status: Status::Confirmed, at,
        };
        if projects.insert(project) {
            k.entities.push(create(EntityKind::Project, pid.clone(), project.into()));
        }
        k.entities.push(create(EntityKind::Item, item.clone(), title.clone()));
        notes.push(Note { id: note.clone(), device: "d_eval".into(), captured_at: at, text: title.clone() });
        k.records.push(Record::Fact(Fact {
            id: FactId::new(format!("f_{i:08}")), note: note.clone(), batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create, item, project: Some(pid), to_status: Some(ItemStatus::Done),
                to: None, due: None, text: None,
            },
            when: Some(When::Day(at.date_naive())), when_text: None, quote: title,
            speaker: None, status: Status::Confirmed, doubts: vec![], by: "fixture".into(), at,
        }));
        k.filed.push(FiledLine { note, batch: batch.clone(), outcome: Outcome::Filed, at });
        k.batch_ends.insert(batch, at);
    }
    (notes, k)
}
```

- [ ] Repeat the test. Expect one pass and 30 completed items.
- [ ] Run `git add core/tests/memory_baseline.rs && git commit -m "Generate deterministic bilingual memory histories"`.

## Task 3 — Compare filing visibility and Ask search

**File:** append to `core/tests/memory_baseline.rs`.

- [ ] Add the integration test. The literal control must succeed. Report semantic misses without requiring a specific baseline failure.

```rust
#[test]
fn bilingual_probe() {
    let (dir, kb) = setup();
    let (notes, k) = history(30);
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    index::rebuild(&kb, &k, &notes, &st).unwrap();
    let idx = Index::open(&kb).unwrap();
    let mut total = (0, 0);
    for (name, query, want, avoid) in cases() {
        let mut input = notes.last().unwrap().clone();
        input.id = NoteId::new("n_probe");
        input.captured_at += secs(86400);
        input.text = query.into();
        let ctx = extract::gather(&k, &notes, &[input], &reg, &st, &Config::default());
        let payload = extract::request(&ctx).user;
        let visible = want.iter().filter(|&&i| payload.contains(&notes[i].text)).count();
        let hits = lookup(&idx, &st, &reg, query);
        let ids = |rows: &[usize]| rows.iter().map(|&i| notes[i].id.as_str()).collect::<Vec<_>>();
        let ranked = hits.iter().map(String::as_str).collect::<Vec<_>>();
        let (found, targets, distractors) = score(&ranked, &ids(&want), &ids(&avoid));
        if name == "literal" {
            assert_eq!((found, targets, visible), (1, 1, 1));
        }
        total.0 += found;
        total.1 += targets;
        println!("{}", json!({"case":name,"filing_visible":visible,"filing_bytes":payload.len(),
            "ask_found":found,"targets":targets,"distractors":distractors,"ranking":hits}));
    }
    assert_eq!(total.1, 8);
    println!("{}", json!({"ask_hits":total.0,"ask_targets":total.1}));
    drop(idx);
    drop(dir);
}
```

- [ ] Run `cargo test -p pith-core --test memory_baseline bilingual_probe -- --nocapture`. Expect unresolved `cases` and `lookup`.
- [ ] Append labeled cases and a fixed search plan. Map fact and note hits to the same source ID. The synthetic fixture has one item per source. This measures source recall as a proxy for candidate discovery. Filing visibility measures the presence of the exact title anywhere in the serialized input. Neither metric establishes correct identity resolution.

```rust
fn cases() -> Vec<(&'static str, &'static str, Vec<usize>, Vec<usize>)> {
    vec![
        ("literal", "Harbor voucher UI", vec![0], vec![2]),
        ("topic", "Harbor voucher", vec![0, 1], vec![2, 3]),
        ("filing", "Harbor voucher feature stopped by compliance", vec![0, 1], vec![2]),
        ("mixed", "Voucher Harbor bị chặn", vec![0, 1], vec![2]),
        ("cross_language", "business trip expense approval", vec![4], vec![5]),
    ]
}

fn lookup(idx: &Index, st: &state::State, reg: &Registry, query: &str) -> Vec<String> {
    let plan = QueryPlan {
        entities: vec![], types: vec![], from: None, to: None,
        mode: Mode::Search, terms: vec![query.to_owned()],
    };
    let bundle = ask::try_retrieve(idx, st, reg, &plan, &[], 6000).unwrap();
    bundle.items.into_iter().map(|row| {
        if row.kind == "fact" {
            st.facts[&FactId::new(row.id)].note.to_string()
        } else {
            assert_eq!(row.kind, "note");
            row.id
        }
    }).collect()
}
```

- [ ] Repeat the command. Expect five case records, eight targets and a passing control. The fixed term bypasses model planning. Preserve the full output to diagnose ranking differences.
- [ ] Run `git add core/tests/memory_baseline.rs && git commit -m "Measure filing context and Ask retrieval on bilingual cases"`.

## Task 4 — Measure capture, rebuild and query costs

**File:** append to `core/tests/memory_baseline.rs`.

- [ ] Add the percentile check and an explicitly opt-in workload. Restrict scale runs to one test thread.

```rust
#[test]
fn nearest_rank_p95() {
    assert_eq!(p95((1..=100).rev().collect()), 95);
    assert_eq!(p95(vec![3]), 3);
}

#[test]
#[ignore = "local performance baseline"]
fn scale_memory() {
    for size in [1_000, 10_000, 100_000] {
        measure(size);
    }
}
```

- [ ] Run `cargo test -p pith-core --test memory_baseline nearest_rank_p95`. Expect unresolved `p95` and `measure`.
- [ ] Append the workload. Capture uses the real sync-to-disk path in a separate disposable inbox. Query timing excludes setup, model inference and the separately measured replay. The first query after opening may still benefit from OS caching.

```rust
fn p95(mut samples: Vec<u128>) -> u128 {
    samples.sort_unstable();
    samples[(samples.len() * 95).div_ceil(100) - 1]
}

fn measure(size: usize) {
    let (_dir, kb) = setup();
    let (notes, k) = history(size);
    let start = Instant::now();
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    let replay_ms = start.elapsed().as_millis();
    let start = Instant::now();
    index::rebuild(&kb, &k, &notes, &st).unwrap();
    let rebuild_ms = start.elapsed().as_millis();
    let bytes = std::fs::metadata(kb.pith_dir().join("index.sqlite")).unwrap().len();
    let planner_bytes = ask::plan_request("Harbor voucher", &reg, t0().date_naive()).user.len();
    let idx = Index::open(&kb).unwrap();
    let start = Instant::now();
    assert!(!lookup(&idx, &st, &reg, "Harbor voucher").is_empty());
    let first_us = start.elapsed().as_micros();
    let mut times = Vec::new();
    for term in ["Harbor voucher", "inventory", "báo cáo", "chi phí", "missingterm"] {
        let samples = (0..100).map(|_| {
            let start = Instant::now();
            std::hint::black_box(lookup(&idx, &st, &reg, term));
            start.elapsed().as_micros()
        }).collect();
        times.push(json!({"term":term,"p95_us":p95(samples)}));
    }
    let capture = (0..100).map(|i| {
        let at = t0() + secs(i);
        let start = Instant::now();
        add(&kb, "Synthetic capture", at);
        start.elapsed().as_micros()
    }).collect();
    println!("{}", json!({"notes":size,"capture_p95_us":p95(capture),
        "registry_and_state_ms":replay_ms,"rebuild_ms":rebuild_ms,"index_bytes":bytes,
        "first_lookup_us":first_us,"warm":times,"planner_user_bytes":planner_bytes}));
}
```

- [ ] Run `cargo test -p pith-core --test memory_baseline`. Expect four passes and one ignored test. Run `rustfmt --edition 2021 --config skip_children=true core/tests/memory_baseline.rs` to leave shared helpers untouched.
- [ ] Run `git add core/tests/memory_baseline.rs && git commit -m "Add opt-in memory scale measurements"`.

## Task 5 — Publish a reproducible baseline and decide what to optimize

**File:** create `docs/superpowers/reports/2026-12-22-memory-baseline.md`. Commands below target the macOS development machine.

- [ ] Run `cargo test -p pith-core --test eval eval_offline_meets_bar -- --nocapture`. Require a passing replay suite. Investigate any failure before comparing retrieval changes. Never refresh recordings to turn a failing case green.
- [ ] Run `cargo test -p pith-core --release --test memory_baseline --no-run`. Expect a compiled integration test. Run on AC power with competing workloads idle.
- [ ] Capture three fresh-process runs. Set pipe failure propagation so an error cannot be hidden by the output capture.

```bash
set -eo pipefail
logs=$(mktemp -d)
{
  git rev-parse HEAD
  rustc -Vv
  sw_vers
  sysctl -n machdep.cpu.brand_string hw.memsize
  cargo test -p pith-core --release --test memory_baseline bilingual_probe -- --nocapture
  for run in 1 2 3; do
    echo "Run $run"
    /usr/bin/time -l cargo test -p pith-core --release --test memory_baseline scale_memory -- --ignored --nocapture --test-threads=1
  done
} 2>&1 | tee "$logs/run.log"
```

- [ ] Require five case rows and nine scale rows. Check that each run contains all three sizes. Inspect maximum resident set size as a coarse process measurement. Do not infer production desktop memory use from the test harness.
- [ ] Generate the report from those observations in the same shell. Keep only synthetic metrics and environment details.

```bash
mkdir -p docs/superpowers/reports
report=docs/superpowers/reports/2026-12-22-memory-baseline.md
{
  printf '# Pith memory baseline\n\n'
  printf 'Offline public replay passed. Each scale has 100 warm lookups per term and 100 synced inbox appends per run.\n\n'
  printf 'Filing measures title visibility. Ask uses one fixed search term per query. The synthetic history has one item per note.\n\n'
  printf 'Registry and state timing excludes disk loading. First lookup is process-local. Capture uses a small inbox. Planner sizes are UTF-8 bytes.\n\n'
  printf 'Compare per-term p95 across runs. Treat the 300 ms retrieval and 100 ms capture goals as targets. No embedding or agent cost is included.\n\n'
  printf '\x60\x60\x60text\n'
  sed -n '1,14p' "$logs/run.log"
  grep -E '(^Run [123]$|maximum resident set size|"(case|ask_hits|capture_p95_us)")' "$logs/run.log"
  printf '\x60\x60\x60\n'
} > "$report"
```

- [ ] Review the generated file. Remove machine-local paths. Append a short interpretation naming the missed case IDs, affected language pairs, median of the three observed p95 values per workload at 100k, largest measured cost and its corresponding Phase 1 priority. If fewer than three complete runs succeed, document the failure and rerun before claiming a baseline.
- [ ] Run `cargo test -p pith-core -p pith` and `git diff --check`. Expect all regular tests to pass. Stage and check the report with `git add docs/superpowers/reports/2026-12-22-memory-baseline.md && git diff --cached --check`. Commit with `git commit -m "Record offline Pith memory baseline and bottlenecks"`.

## Handoff to subsequent plans

These are dependencies and acceptance boundaries, separate from the five executable Phase 0 tasks.

| Phase | Next implementation surface | Evidence required to advance |
| --- | --- | --- |
| 1 | Shared Rust retrieval API around `core/src/ask.rs`, `extract.rs` and `index.rs`. Incremental writes in `filer.rs` with durable checkpoints. | Compare incremental state against full replay for crashes, undo and out-of-order device sync. Measure bounded planner input and actual disk load. |
| 2 | `records.rs`, `entities.rs`, `state.rs`, `questions.rs` and desktop Memory controls | Test the spec's parent vs identity case, planned restart vs actual event, scoped rejection, forget and undo. Add separate multi-item gold labels and measure precision and abstentions. |
| 3 | Local embedding worker, replaceable vector sidecar and hybrid ranking in `core/src/` | Freeze a larger independent bilingual dataset before tuning. Compare the configurations above on identical device snapshots. Test missing assets, stale vectors, interrupted migration and three-platform packaging. |
| 4 | `core/src/llm/`, `connectors/src/` and read-only memory tools | Compare fixed retrieval against bounded investigation. Test timeouts, hostile note text, scope and citation validation. Record calls, tokens and latency. |
| 5–7 | Summaries, then external MCP and proactive features | Verify evidence invalidation. Require separate access and product reviews before external or proactive behavior. |

The five visible cases are regression probes. They cannot certify 95% candidate recall, 99% identity precision or safe automation. Report those separately on held-out labels before release.
