# Pith TODO

Unfinished work that is recorded for later. The relationships plan sends findings that do not break an invariant here.

## Memory last-changed date cache

Recorded 2026-12-28. The owner chose a saved cache as the way to keep Memory dates fast as history grows. This is future work. It is not implemented.

Keep Memory last-changed dates in a local cache under `.pith/`. The note and fact logs stay the source of truth. The cache is safe to delete, and Pith rebuilds it from the logs.

Why: the Memory list still recomputes each row's last-changed date from that row's neighbourhood. That timing is under 1 second at 10,000 notes in memory, on battery, and it still grows faster than the note count. About 4.8 seconds was measured at 30,000 notes when the history also had merges. A saved cache avoids redoing that work on an ordinary open.

Constraints:

- Store the cache only under `.pith/`. That directory stays local.
- Key the cache to the logs it was built from. A missing cache, a mismatch, or a discarded cache rebuilds the dates from the logs.
- Compare rebuilt dates with a full replay before trusting them. If invalidation misses a change, the cached date can be stale while the row still looks normal. A mismatch discards the cache.
- The cache uses disk. The first open after it is missing is slow until the rebuild finishes.

Related costs that still grow with history:

- Each refresh still rereads the note and fact files.
- Every format 2 save still rereads the whole history to check the change.

## Default path still unmeasured

Recorded 2026-12-29 with the format 2 default. See `docs/superpowers/reports/default-path-decisions.md`.

- Native Harbor walkthrough and a real-model run.
- Official 100,000-note AC-power capture and warm-retrieval gates.
- Semantic ranking, summaries, extra Ask/filing rounds, discoveries, and external access stay off until a later decision.
