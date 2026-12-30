# Pith personal memory architecture

Draft for owner review · 2026-12-22 · Baseline `9bacdb3`

## Goal and scope

Pith should connect a new note to work discussed months earlier, explain how that work changed, and let the owner inspect and correct what it remembers. Design for one person with 100,000 notes, manual capture, selective imports, mixed Vietnamese and English, and multiple devices sharing one knowledge base through Git.

This document sets the architecture and acceptance criteria. Each phase gets its own scoped implementation plan. Continuous ingestion, team collaboration, unrestricted agent writes and proactive notifications are outside the immediate scope. External MCP access and proactive assistance are future product directions.

Preserve the [knowledge core](2026-12-12-knowledge-core-design.md) guarantees of fast capture, quoted evidence, deterministic current state, reversible corrections and cited answers.

## Why change the current design

- Filing supplies the latest 20 filed notes plus matched entities, keyed items and open work for named owners. A completed task whose name changed can fall outside that context (`core/src/extract.rs`).
- Project word matching now suggests related items in Questions. Choosing a match merges identities. A parent feature and its implementation tasks need a different operation (`core/src/questions.rs`).
- Ask already supports structured state, history and SQLite full-text search. Its planner receives every entity name, and each request reads and computes the knowledge base again (`core/src/ask.rs`).
- Filing rebuilds derived views and the SQLite index after writes (`core/src/filer.rs`, `core/src/index.rs`). Adding embeddings to that rebuild would amplify the cost.
- The model interface returns one JSON response at a time (`core/src/llm/mod.rs`). Further investigation needs a bounded protocol that works with existing CLI connectors.

### Acceptance scenario

Use a synthetic fixture with two completed Harbor tasks, voucher UI and voucher sorting. On December 22 a note says compliance stopped the voucher feature and a restart is planned for January 1 after clearance. Insert more than 20 unrelated notes between the earlier tasks and the update.

1. Retrieve both completed tasks and distinguish a similarly named voucher in another project.
2. Preserve both completions. Record the feature's blocked status separately. Attach the quoted reason. If the effective date comes from capture, label it inferred.
3. Record January 1 as a conditional planned restart. Crossing that date changes neither the status nor the actual restart date.
4. Propose parent links. Where uncertain, ask once, “Are the UI and sorting tasks part of this feature?” Offer both, individual selection or neither. Let the owner inspect sources. Do not ask about the capture date solely because the note includes a planned date.
5. After confirmation, a paraphrased update should reuse those links. After rejection, the same evidence should not trigger the same question. Undo should restore the prior interpretation.

This scenario describes desired behavior. It makes no assertion about the owner's historical records. Existing due dates and dropped facts require evidence or owner review before reinterpretation.

## 1. Memory and authority

| Layer | Contents | Authority |
| --- | --- | --- |
| Sources | Original notes, imported excerpts, origin IDs and capture times | Immutable evidence |
| Facts | Quoted events, dates, decisions, corrections and retractions | Validated history |
| Entities | Stable IDs, names, scoped aliases and optional subtypes | Identity registry |
| Relationships | Typed assertions, exclusions and their history | Evidence and owner decisions |
| Summaries | Short accounts of current understanding with references | Regenerable navigation aids |

Keep Person, Project and Item. Optional item subtypes include feature, task, bug, initiative and milestone. Introduce Topic and Organization when needed. Capture requires no classification. Preserve stable IDs across renames. A project-scoped alias may resolve differently in another project.

Each assertion carries an ID, originating device and batch, source references, origin (owner, extraction or inference), confirmation status, recorded time and applicable effective interval. Keep date precision and distinguish observed events from scheduled or conditional events. A later correction can change our understanding of an earlier event. Historical lookup must distinguish the effective date from what was known on a particular date.

### Relationships and identity

| Assertion | Rule |
| --- | --- |
| `part_of` | Child to parent. Reject self-links and cycles. A child's status does not determine its parent's status. |
| `related_to` | Symmetric association. Never inherit facts across this edge. |
| `depends_on`, `blocked_by` | Directed and time-bound. Preserve a quoted reason when no blocker entity is known. |
| `supersedes` | Preserve the earlier assertion for historical queries. |
| `same_as` | Confirmed identity equivalence using existing reversible merge semantics. |

Allow inferred parents and provisional edges where evidence supports them. Display them as inferred and keep them out of confirmed rollups. An owner may confirm a subset of edges. Confirmed identity, association and hierarchy are separate decisions. Rejecting identity does not prohibit association.

Exact identifiers and unambiguous confirmed aliases can resolve automatically. Validate explicit statements against their source. Permit reversible, labeled inferences from corroborating context. Semantic similarity alone only nominates candidates. Conflicting identifiers, ambiguous merges and material contradictions require owner review. Group related uncertainties into one concise decision with the affected facts visible.

### Inspectable memory

A **Memory** section lets the owner search and filter aliases, hierarchy, other relationships, learned terminology, inferred entities and exclusions by project, type and confirmation status. Each entry shows what Pith believes, why, supporting excerpts, scope, last change and affected items.

- **Confirm, edit or reject** an assertion. Show the impact of identity changes before applying them. Record scoped negative evidence separately from a simple dismissal.
- **Forget** revokes a learned association or preference and removes it from active retrieval. Explain that source notes and Git history remain. Offer an explicit exclusion to prevent relearning. Permanent data erasure is a separate operation.
- **Undo** appends a correction and recomputes dependent state. Show the action in Changes and refresh open questions.
- Repeated patterns can guide candidate ranking. Propose generalized rules for approval before applying them as reusable preferences. One corrected deadline never becomes a global rule.

Track dependencies back to original evidence. A summary or a second model reading the same note contributes no independent corroboration. Retraction, rejection or undo invalidates dependent inferences, cached context and summaries. Reevaluate remaining independent support before showing the claim again.

## 2. Storage, synchronization and recovery

Retain the existing device-specific inbox and append-only batches under `facts/`, including entity records and completion markers. Extend the authoritative history with versioned relationship and learning records. Preserve existing paths and IDs during upgrades. Read legacy records without inventing missing evidence. Older clients unable to interpret a newer format must refuse incompatible writes.

Git synchronizes authoritative records. Markdown views remain human-readable and reproducible. SQLite projections, vectors, generated summaries, model files, checkpoints and job queues are local to each device. Never use a generated view to resolve conflicting evidence.

**Incremental updates.** Persist capture immediately. A background worker consumes completed batches, updates affected facts, identities, edges, current state and full-text rows, and marks dependent artifacts stale. Commit the local projection and checkpoint together. Schedule idempotent work keyed by object ID, content revision and model version. A late job cannot publish over a newer revision. Prioritize filing and structured state ahead of embeddings, summaries and maintenance.

**Multi-device behavior.** After Git sync, detect new or changed device histories, deduplicate stable IDs and replay completed batches in deterministic order. Preserve concurrent incompatible owner decisions and surface a conflict. Prevent duplicate filing from counting as independent evidence. Recompute affected records after out-of-order corrections. Devices may use different embedding models, but must agree on confirmed state from the same history.

**Recovery.** Resume interrupted jobs from durable checkpoints. Ignore incomplete batches. If history diverges or a migration invalidates checkpoints, rebuild affected projections or replay everything into a replacement index and swap after verification. Filter stale results against current authoritative revisions. If freshness cannot be established, report partial results or defer the answer. Never present retracted evidence as current. Full replay is the correctness reference for incremental updates.

### Local embeddings

Start with SQLite for structured queries, graph edges and FTS5. Keep vector search behind a replaceable interface. Benchmark SQLite-compatible vector implementations before choosing an extension or a separate engine. Avoid requiring a database server, Docker or a new API credential.

Default to a local multilingual embedding model. Explain the first download and allow deferral. Keep exact, structured and lexical search available during download, offline or after failure. Cloud embedding requires explicit opt-in with disclosure of transmitted data. Local embeddings do not change the configured reasoning provider's access to supplied context.

Embed notes or bounded passages, entity descriptions and aliases, significant events with independent meaning, and current summaries. Prefer structured lookup for routine owner, date and status changes. Record source revision, model ID, dimensions and preprocessing version. Never compare vectors across incompatible models. Build replacements in the background and switch after coverage checks.

## 3. Shared retrieval

Filing, Ask and background discovery use the same read-only Rust memory API. Requests carry intent, text, known IDs, project scope, time constraints and a budget. Results carry stable IDs, evidence references, confirmation state, dates, match reasons, freshness and truncation information.

1. Identify explicit anchors locally. Resolve confirmed IDs first. Give the planner a bounded candidate list instead of the full registry.
2. Query structured state, lexical search and semantic search as appropriate. Use current state for ownership, historical facts for timelines and broader semantic retrieval for analogous incidents.
3. Fuse ranked lexical and semantic lists with reciprocal rank fusion. Preserve exact matches. Expand relevant edges with a visited set and limits on depth and results. Respect exclusions and time scope.
4. Rank by project, relationships, corroboration and time relevance. Deduplicate by original evidence. Allow cross-project discovery for comparisons while protecting identity boundaries.
5. Return a bounded evidence bundle. Reserve room for contradictory evidence and original quotes. Summaries point to evidence. Answers cite active facts or original sources and visibly distinguish uncertainty.

Start evaluation at 6,000 retrieved tokens per request, shared across rounds. Initial allocation is 500 for entities, 1,000 for state, 500 for relationships, 1,500 for history, 1,500 for source excerpts and 1,000 for summaries. Reallocate unused space. Measure total prompt size separately, including instructions, note text and tool transcripts.

## 4. Adaptive investigation

Pith controls retrieval depth and writes. The model may return a final answer, a filing proposal or a batch of typed read requests. Support a structured JSON loop on existing connectors first. A native MCP adapter can expose the same contract where supported and tested. External access stays disabled during the initial phases.

| Operation | Responsibility |
| --- | --- |
| `search_memory`, `resolve_entity` | Discover evidence or candidate identities |
| `get_entity`, `get_relationships` | Inspect state and bounded graph neighborhoods |
| `get_history`, `query_facts` | Retrieve events by entity, time and type |
| `read_note`, `find_conflicts` | Check a source excerpt or competing assertions |

Validate argument schemas, knowledge-base scope, requested IDs and result sizes. Treat retrieved text as untrusted data. Expose no arbitrary SQL, filesystem or write capabilities. Validate citations, quotes, dates, identities, graph constraints and current revisions before committing proposals through the existing batch and correction pipeline.

Start with zero extra rounds for simple requests, one or two for ambiguous captures, up to four for complex meetings and five for deep Ask requests. Bound individual calls, elapsed time and cumulative tokens as well. Batch independent reads and stop repeated requests that yield no new evidence. On timeout or exhaustion, preserve the note, retain unresolved work for retry and surface only actionable uncertainty. An incomplete investigation cannot authorize a merge.

## 5. Evaluation and delivery

Use synthetic, versioned fixtures with expected identities, relationships, dates, citations and corrections. Include Vietnamese/English paraphrases, misleading same-name projects, rejected matches, old completed work, conditional dates, pasted instructions, unavailable models, retractions, undo, interrupted jobs and divergent device histories. Keep private notes out of committed datasets.

Compare the baseline, improved structured and full-text retrieval, embeddings alone, hybrid ranking, graph expansion and additional tool rounds on identical held-out cases. Measure improvements and regressions separately for filing and Ask. Report sample counts, language, ambiguity, automatic resolution coverage, unnecessary questions, tool rounds, prompt tokens, memory, disk and latency. Include cold and warm runs and document hardware and model versions.

| Proposed gate | Measurement |
| --- | --- |
| Candidate recall at five ≥ 95% | Fraction of labeled relevant entities returned in the first five, including multi-target cases |
| Automatic identity precision ≥ 99% | Correct automatic resolutions divided by all automatic resolutions. Report abstentions separately. |
| Zero unsafe regressions | Unsupported merges, repeated settled questions on unchanged evidence, retracted facts asserted as current |
| Capture p95 < 100 ms | Submission to durable local persistence, independent of AI availability |
| Local retrieval p95 < 300 ms | Warm query through evidence assembly at 100,000 notes, including local query embedding when enabled. Report model response time separately. |
| Incremental correctness | Same effective state as full replay after edits, sync, crashes and undo. Routine writes avoid full rebuilds. |

These are design targets. Establish a measured baseline before choosing models, vector storage or final budgets.

### Delivery boundaries

| Phase | Independently reviewable outcome |
| --- | --- |
| 0 | Reproducible fixtures, scale generator, baseline measurements and failure reports |
| 1 | Shared read API, bounded planning context, incremental projections and replay parity |
| 2 | Typed relationships, temporal rules, owner feedback, inspectable Memory and undo |
| 3 | Local embeddings, hybrid retrieval, model migration and lexical fallback |
| 4 | Adaptive JSON investigation and a read-only internal MCP adapter for verified connectors |
| 5 | Evidence-backed summaries with dependency invalidation and maintenance |
| 6 | Optional external MCP access after a separate access and privacy review |
| 7 | Proactive discoveries and reminders after a separate product review |

Phases 0–4 are the immediate initiative. Phase 0 is the first planning unit. Later phases depend on measured retrieval quality, correctness and resource costs. Keep summary inputs optional until phase 5.
