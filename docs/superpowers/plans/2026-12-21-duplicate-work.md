# Duplicate work in Ask Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Present a completed task and its matching release once while keeping both sources, and let users explicitly link other duplicates.

**Architecture:** The desktop app groups live, versioned fact targets after applying local edits. Automatic matches are computed on demand. Manual pairs are owner corrections with a primary fact, a secondary fact and a reversible batch. The primary wins conflicts and empty fields fall back to the secondary.

**Tech Stack:** Rust core, Tauri, Svelte, TypeScript, Vitest.

---

### Task 1 — Group and attribute answer rows

- [x] Add tests in `app/src/lib/workGroups.test.ts` for a task and release from one quote, incompatible values, unrelated captures, ambiguity, manual overrides and correct source routing.
- [x] Implement `groupWork(view, bundle, targets)` in `app/src/lib/workGroups.ts`. Return an AnswerView with rows extended by optional `work: { primary: string; secondary: string; manual: boolean; fields: Record<string,string> }`. Each field maps to its fact ID. Preserve citations, support exports and leave uncertain rows separate.
- [x] Run `cd app && npm test -- workGroups` and check all cases pass.

### Task 2 — Improve extraction

- [x] Add a focused regression check for the completed task example and a separate release with impact. Review `core/prompts/extract.md` and existing replay fixtures.
- [x] Teach the extraction prompt to use one item for a single completed task with incidental release wording. Preserve standalone releases and distinct milestones. Keep replay validation meaningful.
- [x] Run `cargo test -p pith-core --test eval` and the extraction tests.

### Task 3 — Persist reviewed merges

- [x] Exercise validation, stale versions, duplicate links, undo and redo in `core/tests/questions.rs`.
- [x] Add a reversible pair correction in `core/src/records.rs`, handle it in state and Changes, and expose live metadata in `core/src/questions.rs`. Keep the existing queued save implementation intact.
- [x] Run `cargo test -p pith-core --test questions` and check both originals survive undo.

### Integration and review

- [x] Wire `app/src-tauri/src/lib.rs`, `app/src/lib/commands.ts` and `Ask.svelte`. Add a two-row selection mode, review with choice of primary, apply, undo, and explicit source links. Route edits to their source and keep unrelated multi-source rows read-only.
- [x] Test a historical answer, edits, conflicts, cancellation and undo with simulated desktop commands. Run `cargo test --workspace`, `cd app && npm run check && npm test && npm run build` and `git diff --check`. Review the integrated diff and document limitations in README.md.

### Verification

- The Rust workspace passed 364 tests. The frontend passed 47 tests, Svelte checks and the production build.
- A headless browser using a saved mock chat exercised automatic grouping, cancel, primary selection, apply, editing a secondary field and undo.
- Extraction checks used the prompt examples and offline replays. No live provider or personal knowledge base was used for these tests.
