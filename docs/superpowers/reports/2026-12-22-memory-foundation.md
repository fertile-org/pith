# Pith memory foundation

At 100k notes, **incremental state and index updates beat their full equivalents in all three Phase 1 runs**. Median times fell from 140 to 75 ms for state and from 1,067 to 400 ms for indexing within the same suite. Filing exposed 7/8 target titles. Ask still found 3/8 sources.

[Phase 0](2026-12-22-memory-baseline.md) and Phase 1 ran on AC power on an Apple M6 with 32 GiB, macOS 27.2.1 and Homebrew rustc 1.100.1. AC power was confirmed before each Phase 1 run.

## One status change on an existing item

Medians across three fresh release processes at `e0849b6`, in milliseconds. Full replay and rebuild use the original synthetic history with one completed item per note. Incremental operations add a note and a blocked status to that history. Both state timings include registry construction. Full timings have whole-millisecond precision.

| Prior notes | Full state | Advance | Full rebuild | Append | Planner request |
|---:|---:|---:|---:|---:|---:|
| 1k | 1 | 0.921 | 12 | 8.194 | 0.610 |
| 10k | 17 | 6.717 | 108 | 42.520 | 4.027 |
| 100k | 140 | 74.668 | 1,067 | 400.066 | 41.929 |

Each advance folded two facts and matched full replay. Each append changed three rows (note, fact and affected item). A repeat declined the fast path and reconciliation changed zero rows. Verification still examines history, so latency grows with size. The 100k append took 392–402 ms across runs. Retain full replay and rebuild for recovery. These isolated measurements exclude end-to-end filing and inference.

## Retrieval and prompt size

Arrows show Phase 0 → Phase 1. The 30-note probe counts title substrings in filing prompts and target sources among the first five distinct Ask notes. The literal case also checks the historical item ID. Ask used one fixed whole-query search term. All cases had zero distractors in both phases.

| Case | Filing titles | Filing user bytes | Ask sources, both phases |
|---|---:|---:|---:|
| literal | 1/1 → 1/1 | 8,194 → 8,288 | 1/1 |
| topic | 0/2 → 2/2 | 8,107 → 8,285 | 2/2 |
| filing | 0/2 → 2/2 | 8,137 → 8,315 | 0/2 |
| mixed | 0/2 → 2/2 | 8,119 → 8,297 | 0/2 |
| cross_language | 0/1 → 0/1 | 8,057 → 8,057 | 0/1 |

Filing prompts grew by up to 178 bytes. Both paths still missed the English query for a Vietnamese title. The `Harbor voucher` planner user message stayed at 145 bytes, although selection and request construction took 42 ms at 100k.

## Original scale probe

| Notes | Planner user bytes | Registry + state (ms) | Rebuild (ms) | First lookup (µs) | Index bytes |
|---:|---:|---:|---:|---:|---:|
| 1k | 24,971 → 145 | 1 → 1 | 6 → 12 | 169 → 164 | 1,007,616 → 1,368,064 |
| 10k | 258,971 → 145 | 17 → 17 | 50 → 108 | 140 → 169 | 9,551,872 → 13,004,800 |
| 100k | 2,688,971 → 145 | 141 → 140 | 488 → 1,067 | 247 → 248 | 96,976,896 → 131,948,544 |

Full rebuild time roughly doubled and the index grew about 36%. Median command maximum RSS rose from 395,902,976 to 832,389,120 bytes. The first run rebuilt dependencies and peaked at 934,789,120 bytes. The next two peaked at 832,372,736 and 832,389,120 bytes. Phase 1 also ran the disk and incremental probes and held multiple snapshots for comparison. This measures the whole harness and cannot isolate cache overhead or desktop RSS.

The table gives median run-level p95s in milliseconds, rank 95 of 100 samples. Synced capture uses a separate small inbox at each size.

| Workload | 1k | 10k | 100k |
|---|---:|---:|---:|
| Harbor voucher | 0.029 → 0.028 | 0.030 → 0.028 | 0.053 → 0.054 |
| inventory | 0.422 → 0.437 | 3.714 → 3.803 | 41.191 → 42.921 |
| báo cáo | 0.464 → 0.476 | 4.039 → 4.092 | 44.298 → 45.772 |
| chi phí | 0.019 → 0.025 | 0.018 → 0.020 | 0.043 → 0.044 |
| missingterm | 0.008 → 0.009 | 0.007 → 0.008 | 0.013 → 0.014 |
| Synced capture | 9.694 → 10.715 | 10.415 → 10.204 | 13.041 → 12.850 |

Frequent-term lookups slowed at all sizes. Capture slowed at 1k and improved slightly at 10k and 100k. All medians remain below the isolated lookup and capture targets of 300 and 100 ms respectively. Lookup uses an already-open index. Production searches also load files and verify index freshness, so these timings leave end-to-end search latency unverified.

## Disk and cache at 1k only

Each process made 1,000 synced appends and committed one complete batch in a disposable KB. Median inbox and store load took **20.817 ms**, first shared observation **10.076 ms**, and reuse **8.355 ms**. Both shared calls reread the files after the standalone load. OS caches were uncontrolled. The probe verified all persisted data, matching state and reuse of the same snapshot. No 100k disk measurement was made.

## Remaining work per operation

Separate AC-powered profiles gave these medians in milliseconds. At 100k, a single source ID calculation took 187 ms and a refresh with zero row changes took 553 ms. Refresh includes source ID calculation and SQLite work, so the columns overlap. The fact pass used zero corrections. Histories with corrections remain unmeasured.

| Notes | Registry | Effective facts | Extra filing items | Source ID | Unchanged refresh |
|---:|---:|---:|---:|---:|---:|
| 1k | 0.471 | 0.198 | 0.060 | 1.920 | 5.851 |
| 10k | 4.419 | 1.652 | 0.612 | 18.621 | 54.866 |
| 100k | 47.320 | 17.523 | 7.527 | 186.511 | 552.607 |

To reproduce, unpack `git archive e0849b6` in a disposable directory. Temporarily expose `state::effective_facts` and `index::source_id` there. Add a `component_profile` test to `memory_baseline.rs`. For each ascending size, use `history(size)`, a fresh KB and separate `Instant` timers.

1. Time `Registry::from_knowledge` and `effective_facts` once each. Drop the fact result and compute full state outside the timers.
2. Call `extract::gather` with default config and one new note, `Harbor voucher UI blocked`, one second after the last. Time only the `if k.filed.len() > RECENT_NOTES` block inside `gather`. Check the returned entities for both Harbor voucher UI and Harbor voucher sorting.
3. Time one `source_id` call. Rebuild the index outside the timer, then time `index::refresh_locked` and require `Some(0)`.
4. At 1k only, time the first `views::write_all` call. Markdown rendering and file output together took **77.177 ms**.

Run `cargo test --offline -p pith-core --release --test memory_baseline -- --exact component_profile --test-threads=1 --nocapture` in three fresh processes.

## Verification and reproduction

274 tests passed excluding reruns. This includes two regressions added after benchmarking for recovery from interrupted SQLite transactions during checked reads and explicit rebuilds. All three ignored probes ran in release mode and all 13 tests in the benchmark suite passed in each process. Offline replay passed 8/8. The app check, disposable upgrade and rollback, and recovery after a failed projection passed. Windows and Linux remain untested.

Repeat on AC power with competing workloads idle. Keep raw logs outside the repository.

```bash
set -eo pipefail
logs=$(mktemp -d)
{
  git rev-parse HEAD
  git status --short
  rustc -Vv
  sw_vers
  sysctl -n machdep.cpu.brand_string hw.memsize
  pmset -g batt
  for run in 1 2 3; do
    echo "Run $run"
    pmset -g batt
    python3 -c 'import resource,sys,subprocess
subprocess.run(sys.argv[1:],check=True)
print(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss,"maximum resident set size")' \
      cargo test -p pith-core --release --test memory_baseline -- --include-ignored --test-threads=1 --nocapture
  done
  pmset -g batt
} 2>&1 | tee "$logs/phase1.log"
```
