# Default path decisions

Recorded 2026-12-29 on `feature/memory-relationships`. Pith still has no users besides the developer. Backward compatibility with older unmarked stores is not a release constraint. The owner asked for defaults that do not require a choice, and for format 2 to be on.

## What is on by default

Knowledge format 2 is the default.

- `pith init` and the desktop first-run path write `facts/FORMAT` containing `2`.
- Opening a knowledge base whose `facts/FORMAT` marker is missing publishes `2` under the writer lock and the inbox lock, with a synced temporary file and an atomic rename.
- A missing marker still reads as format 1 until that publication. An explicit `FORMAT` of `1` stays format 1. The marker is never removed to downgrade.
- Format 2 turns on scoped identity, the event-clause gate, planned facts, and the relationship graph that the Harbor blocked-state and 2027-01-01 plan need.
- The public offline eval recordings stay on format 1, because those request hashes were captured before format 2. That pin is a test fixture choice. It is not the product default.

The earlier activation checklist required the writer guard on every writing device, an owner acknowledgment, and a disposable-only format 2 trial. Those gates assumed other writers and a need to keep format 1 as the silent default. They no longer block this default.

## What stays off by default

These stay available and unused unless a later measurement or a separate approval says otherwise.

- Semantic ranking stays off. The local multilingual encoder, sqlite-vec sidecar, and hybrid fusion remain optional. The Phase 3 cross-language gate failed. Search score still never authorizes identity. Model download stays opt-in. There is no hidden download on launch. The no-feature build and lexical fallback stay.
- Adaptive Ask and filing stay off. Production Ask and filing stay on the direct `complete_json` path. JSON investigation stays opt-in through `ask_json` and `file_batch_json`. Native MCP launch stays unavailable. On the Phase 4 held-out sample, extra JSON rounds did not beat fixed search.
- Summaries stay default-off. They are never sources. Generation stays extractive unless generation settings are enabled. January 1 is never treated as a completed restart. The small Phase 5 sample showed an inspectable Harbor account, and also extra prompt size and latency.
- External memory access stays default-deny. Default builds expose no endpoint. Real-client connection, owner knowledge-base use, write tools, and a public listener stay withheld.
- Discovery cards stay default-off. Delivery stays in-app, on one selected device, one card per local day, with no operating-system notification. The real-device pilot stays withheld.

## What this default does not claim

- The native Harbor walkthrough and a real-model run were not done. The format 2 Harbor acceptance test still uses canned replies and a fixed clock.
- Official 100,000-note AC-power speed gates remain unmeasured. Format 2 saves still reread the whole history.
- Literal Ask recall on the frozen Phase 1 control was 0/200. Filing still exposed forbidden candidates on held-out cases. Turning format 2 on does not by itself solve retrieval.
- The Memory last-changed date cache in `TODO.md` is still later work.

## Rollback

Leave `facts/FORMAT` in place. To keep a disposable store on format 1, write `1` into that marker before opening it with a build that upgrades missing markers. Do not delete the marker to go back to format 1.
