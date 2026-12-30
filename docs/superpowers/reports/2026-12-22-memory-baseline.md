# Pith memory baseline

Offline public replay passed all eight cases. In a separate 30-note synthetic probe, Ask found **3 of 8** target notes and filing exposed **1 of 8** target titles.

| Case | Query → history language | Ask, first 5 distinct notes | Filing titles | Filing user bytes | Ask distractors |
|---|---|---:|---:|---:|---:|
| `literal` | English → English | 1/1 | 1/1 | 8,194 | 0 |
| `topic` | English → English | 2/2 | 0/2 | 8,107 | 0 |
| `filing` | English → English | 0/2 | 0/2 | 8,137 | 0 |
| `mixed` | English + Vietnamese → English | 0/2 | 0/2 | 8,119 | 0 |
| `cross_language` | English → Vietnamese | 0/1 | 0/1 | 8,057 | 0 |

Both paths missed `filing`, `mixed` and `cross_language`. Filing also missed `topic`. Ask used a fixed search plan with the entire query as one term and no entity, type or date filters. Fact hits map back to source notes before deduplication. Filing counts title substrings in the user prompt, which can include the query itself. For `literal`, the test also verified the historical item ID in the gathered entities.

## Scale results

Each cell below is the median of three run-level p95s in milliseconds. Each run used 100 samples per workload and size, with p95 taken at rank 95.

| Workload | 1k notes | 10k notes | 100k notes |
|---|---:|---:|---:|
| Harbor voucher | 0.029 | 0.030 | 0.053 |
| inventory | 0.422 | 3.714 | 41.191 |
| báo cáo | 0.464 | 4.039 | 44.298 |
| chi phí | 0.019 | 0.018 | 0.043 |
| missingterm | 0.008 | 0.007 | 0.013 |
| Synced capture | 9.694 | 10.415 | 13.041 |

The following values are medians of one observation per size per run.

| Notes | Registry + state (ms) | Index rebuild (ms) | First lookup (µs) | Index bytes | Planner user bytes |
|---:|---:|---:|---:|---:|---:|
| 1,000 | 1 | 6 | 169 | 1,007,616 | 24,971 |
| 10,000 | 17 | 50 | 140 | 9,551,872 | 258,971 |
| 100,000 | 141 | 488 | 247 | 96,976,896 | 2,688,971 |

## Phase 1 priority

At 100k notes the full index rebuild was the largest timed operation (488 ms median), followed by registry and state computation (141 ms). Prioritize incremental index and state updates behind a shared read API, checking results against full replay. Bound the planner’s candidate list as well. Its user message reached 2,688,971 UTF-8 bytes for `Harbor voucher`.

The frequent terms `báo cáo` and `inventory` had the highest lookup costs. All observed lookup and capture p95s stayed below the respective 300 ms and 100 ms targets in isolation. These results leave end-to-end latency and bilingual recall on real histories open.

## Measurement limits

- Each fresh process measured all three sizes in ascending order, with one completed item per note. Registry and state computation excludes loading history from disk.
- First lookup measures `Harbor voucher` after opening the newly rebuilt index in the same process. The index was warm for repeated lookups. Each series includes its first timed call, with no separate warm-up for the other terms. OS caches were uncontrolled.
- Capture timed 100 synced appends to a separate small inbox at each size. The synthetic history was never appended to that inbox. The probe excludes embedding and agent costs.
- Maximum RSS was 395,673,600, 395,902,976 and 398,737,408 bytes in run order. This coarse command-level measurement covers the test harness across sizes and cannot establish desktop memory use.

## Reproduction

Use the revision below on macOS with AC power and competing workloads idle. AC power was confirmed before the runs. Background load was unrecorded. Stop on replay failure and investigate before comparing results. Keep recordings unchanged.

```bash
set -eo pipefail
cargo test -p pith-core --test eval eval_offline_meets_bar -- --nocapture
cargo test -p pith-core --release --test memory_baseline --no-run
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

## Recorded environment and raw metrics

The first line is the Git revision. The final two environment lines give CPU and RAM in bytes.

```text
9e47f635c0e0322dc26f5c773991cc6624e1ff45
rustc 1.100.1 (20ddd0171 2026-11-25) (Homebrew)
binary: rustc
commit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf
commit-date: 2026-11-25
host: aarch64-apple-darwin
release: 1.100.1
LLVM version: 23.1.7
ProductName:		macOS
ProductVersion:		27.2.1
BuildVersion:		26B7131
Apple M6
34359738368
```

Five case rows and one Ask total precede three complete runs of three sizes each. Timing suffixes indicate microseconds or milliseconds. Maximum RSS is in bytes.

```text
{"ask_found":1,"case":"literal","distractors":0,"filing_bytes":8194,"filing_visible":1,"ranking":["n_20261212100000_00000000","n_20261212100000_00000000"],"targets":1}
{"ask_found":2,"case":"topic","distractors":0,"filing_bytes":8107,"filing_visible":0,"ranking":["n_20261212100000_00000000","n_20261212100100_00000001","n_20261212100000_00000000","n_20261212100100_00000001"],"targets":2}
{"ask_found":0,"case":"filing","distractors":0,"filing_bytes":8137,"filing_visible":0,"ranking":[],"targets":2}
{"ask_found":0,"case":"mixed","distractors":0,"filing_bytes":8119,"filing_visible":0,"ranking":[],"targets":2}
{"ask_found":0,"case":"cross_language","distractors":0,"filing_bytes":8057,"filing_visible":0,"ranking":[],"targets":1}
{"ask_hits":3,"ask_targets":8}
Run 1
{"capture_p95_us":16077,"first_lookup_us":169,"index_bytes":1007616,"notes":1000,"planner_user_bytes":24971,"rebuild_ms":6,"registry_and_state_ms":1,"warm":[{"p95_us":29,"term":"Harbor voucher"},{"p95_us":420,"term":"inventory"},{"p95_us":464,"term":"báo cáo"},{"p95_us":19,"term":"chi phí"},{"p95_us":7,"term":"missingterm"}]}
{"capture_p95_us":9888,"first_lookup_us":140,"index_bytes":9551872,"notes":10000,"planner_user_bytes":258971,"rebuild_ms":50,"registry_and_state_ms":17,"warm":[{"p95_us":30,"term":"Harbor voucher"},{"p95_us":3678,"term":"inventory"},{"p95_us":3979,"term":"báo cáo"},{"p95_us":23,"term":"chi phí"},{"p95_us":7,"term":"missingterm"}]}
{"capture_p95_us":13056,"first_lookup_us":255,"index_bytes":96976896,"notes":100000,"planner_user_bytes":2688971,"rebuild_ms":479,"registry_and_state_ms":139,"warm":[{"p95_us":53,"term":"Harbor voucher"},{"p95_us":41821,"term":"inventory"},{"p95_us":43825,"term":"báo cáo"},{"p95_us":42,"term":"chi phí"},{"p95_us":13,"term":"missingterm"}]}
395673600  maximum resident set size
Run 2
{"capture_p95_us":9694,"first_lookup_us":265,"index_bytes":1007616,"notes":1000,"planner_user_bytes":24971,"rebuild_ms":12,"registry_and_state_ms":2,"warm":[{"p95_us":58,"term":"Harbor voucher"},{"p95_us":640,"term":"inventory"},{"p95_us":460,"term":"báo cáo"},{"p95_us":20,"term":"chi phí"},{"p95_us":9,"term":"missingterm"}]}
{"capture_p95_us":11610,"first_lookup_us":142,"index_bytes":9551872,"notes":10000,"planner_user_bytes":258971,"rebuild_ms":51,"registry_and_state_ms":18,"warm":[{"p95_us":25,"term":"Harbor voucher"},{"p95_us":3744,"term":"inventory"},{"p95_us":4097,"term":"báo cáo"},{"p95_us":18,"term":"chi phí"},{"p95_us":7,"term":"missingterm"}]}
{"capture_p95_us":13041,"first_lookup_us":247,"index_bytes":96976896,"notes":100000,"planner_user_bytes":2688971,"rebuild_ms":488,"registry_and_state_ms":141,"warm":[{"p95_us":51,"term":"Harbor voucher"},{"p95_us":41191,"term":"inventory"},{"p95_us":44488,"term":"báo cáo"},{"p95_us":53,"term":"chi phí"},{"p95_us":14,"term":"missingterm"}]}
395902976  maximum resident set size
Run 3
{"capture_p95_us":9176,"first_lookup_us":157,"index_bytes":1007616,"notes":1000,"planner_user_bytes":24971,"rebuild_ms":6,"registry_and_state_ms":1,"warm":[{"p95_us":28,"term":"Harbor voucher"},{"p95_us":422,"term":"inventory"},{"p95_us":470,"term":"báo cáo"},{"p95_us":19,"term":"chi phí"},{"p95_us":8,"term":"missingterm"}]}
{"capture_p95_us":10415,"first_lookup_us":134,"index_bytes":9551872,"notes":10000,"planner_user_bytes":258971,"rebuild_ms":50,"registry_and_state_ms":17,"warm":[{"p95_us":33,"term":"Harbor voucher"},{"p95_us":3714,"term":"inventory"},{"p95_us":4039,"term":"báo cáo"},{"p95_us":18,"term":"chi phí"},{"p95_us":8,"term":"missingterm"}]}
{"capture_p95_us":10754,"first_lookup_us":247,"index_bytes":96976896,"notes":100000,"planner_user_bytes":2688971,"rebuild_ms":495,"registry_and_state_ms":142,"warm":[{"p95_us":57,"term":"Harbor voucher"},{"p95_us":41071,"term":"inventory"},{"p95_us":44298,"term":"báo cáo"},{"p95_us":43,"term":"chi phí"},{"p95_us":13,"term":"missingterm"}]}
398737408  maximum resident set size
```
