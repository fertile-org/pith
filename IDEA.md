# Quick-Note Personal Knowledge Base & Rich-Output Agent

> Working concept: **"Send a quick note, ask anything."**
> Status: Early concept / pre-repo design note
> License & model: Open source, local-first, no subscription, bring your own provider or coding agent.

---

## 1. The Story

Every workday generates dozens of small facts that matter later:

- *"I just assigned bug ABCXYZ to Alex."*
- *"Alex finished ABCXYZ and moved on to the billing refactor."*
- *"Cut API latency by 40% after switching the index on `events`."*
- *"Decided to hold off on mobile sync until Q2 because of support load."*

Right now, there is no good place for notes like these:

- **Chat tools with memory (ChatGPT, Claude)** can remember some facts, but they are not built as a work log. Memory goes stale when a task changes state, summaries drop exact details, and you cannot easily browse, audit, or fix what the model thinks is true.
- **Traditional note apps** make you organize folders, tags, and templates up front. If capturing a one-line thought takes more than a few seconds, the habit dies.
- **Hosted "AI second brain" apps** lock your notes into a cloud subscription, cap usage, or shut down—leaving you with raw exports and none of the structure the AI built.
- **Text-only chat answers** are the wrong format for many real questions. When you ask for a team status board, a system diagram, a comparison table, or year-end performance review slides, a wall of Markdown text is only half an answer.

I am building this tool for myself first: a fast, open-source, local-first app where I can dump quick notes in seconds, keep all data as plain Markdown on disk, plug in any LLM API key or local coding agent, and get answers rendered directly on screen in whatever format fits the question.

---

## 2. Core Principles

1. **Open source, no subscription.** No vendor lock-in, no usage tiers, no dependence on a single AI company staying friendly.
2. **Provider-agnostic.** Works with any LLM via API key (BYOK) or with local coding-agent harnesses (such as Coppice, Claude Code, Codex, or Cursor CLI).
3. **Local-first, plain files on disk.** Notes and structured knowledge live in a normal folder of Markdown files that you own, back up, grep, or open in any editor.
4. **Capture first, organize never (by hand).** Sending a note should be as fast as sending a message to yourself. The agent handles filing and updating state.
5. **Rich outputs are first-class, not an afterthought.** Questions do not have one fixed shape, so answers should not be limited to plain text. The app renders interactive HTML, canvases, tables, diagrams, spreadsheets, and slide decks directly on screen.
6. **Transparent and reversible.** AI agents misread dates and context. Every update the agent makes to your knowledge base is inspectable (git-backed diffs) and reversible with one click.

---

## 3. User Stories

### Story 1: Frictionless Capture
> *As a user in the middle of work, I press a global hotkey (or open a quick input on my phone), type "Assigned ticket ABCXYZ to Alex", and hit Enter. The window closes immediately. I do not choose a folder, tag, or template.*

### Story 2: Current-State ("Right Now") Queries
> *Two weeks later, I ask: "What is each team member working on right now?"*
> Because I also logged "Alex finished ABCXYZ" and "Alex picked up the auth migration," the app does not confuse old notes with current state. It renders a clean status board showing each person's active tasks, when each started, and links back to the original notes.

### Story 3: Year-End Performance Review
> *At the end of the year, I ask: "I need to write my performance review for this year—draft a slide deck from everything I shipped and led."*
> The agent gathers my accomplishments across the year, groups them by impact, cites the original dated notes, renders an interactive slide deck directly on screen so I can review and iterate, and lets me export it (HTML / `.pptx`).

### Story 4: Open-Ended Analysis & Visuals
> *Whenever I ask a question that calls for structure—a timeline of project decisions, a Mermaid architecture diagram, a budget or metrics spreadsheet, or a side-by-side comparison—the agent picks the right visual format and displays it natively in the app rather than dumping raw text.*

---

## 4. Product Expectations

### Capture Layer
- Global desktop hotkey for instant one-line capture (Windows and Linux first; cross-platform).
- Support for quick text notes, pasted snippets, links, and later voice/mobile capture (Android widget, share sheet, or lightweight bot/sync bridge).
- Raw captures are **never overwritten or deleted by the AI**. They form an append-only, timestamped ledger.

### Knowledge Base Layer (Solving Temporal State)
Plain vector search (RAG) over raw notes fails when facts change over time. Instead, the knowledge base uses two layers on disk:

```text
knowledge-base/
├── inbox/                  # Append-only, timestamped raw notes (source of truth)
│   └── 2026-12-12.md
├── state/                  # Agent-maintained living Markdown files
│   ├── people/             # e.g., alex.md (current tasks, history, 1:1 notes)
│   ├── projects/           # e.g., coppice.md (status, decisions, milestones)
│   ├── tickets/            # e.g., ABCXYZ.md (owner, status, dates, source links)
│   └── accomplishments/    # e.g., 2026.md (shipped work, impact, dates)
├── index.md                # High-level map of entities and files
├── AGENTS.md               # Schema and rules for how agents read/update the KB
└── .git/                   # Full version history for diffs and one-click undo
```

- **Ingest step:** When a new note arrives in `inbox/`, the agent updates the relevant `state/` files with `status`, `since` date, and a link to the raw note.
- **Review & undo:** The UI surfaces what the agent changed so mistakes are caught early and undone cleanly.
- **Lint pass (optional/periodic):** Flags contradictions (e.g., two owners on one ticket) or stale items with no update for 30+ days.

### Agent & Provider Layer
- Pluggable backend so the user can choose:
  - Direct API key (OpenAI, Anthropic, Google, local Ollama/OpenAI-compatible endpoints), or
  - Local coding-agent integration (Coppice, Claude Code, Codex, Cursor CLI) that operates directly on the Markdown folder using standard file tools.
- No hardcoded prompt hacks tied to a single vendor.

### Rich Output & Canvas Layer
The app treats the answer pane as a live workspace, not just a chat transcript:

- **Unified sandboxed HTML renderer:** An isolated iframe (`sandbox="allow-scripts allow-forms"`, no `allow-same-origin`, strict CSP, bundled offline libraries) lets the agent generate and display:
  - Interactive dashboards and status boards
  - Sortable/filterable tables and spreadsheet-like views
  - Diagrams (Mermaid, SVG, canvas)
  - Slide decks (Reveal.js / Marp-style HTML presentations)
  - Custom mini-tools or calculators tailored to the question
- **Iteration in place:** Follow-up prompts refine the rendered artifact ("group by project instead", "cut this to 6 slides", "highlight overdue items").
- **Real file exports:** Export rendered outputs to shareable formats (HTML, Markdown, CSV/XLSX, PDF, and `.pptx` for slides).

---

## 5. V1 Scope

### In Scope for V1
1. Desktop app (Windows & Linux first) with a global-hotkey quick-capture box.
2. Local Markdown folder with the `inbox/` + `state/` + `AGENTS.md` structure and git-backed history.
3. Provider setup supporting at least one generic API key (OpenAI-compatible / Anthropic) and one local coding-agent CLI integration.
4. Ask UI with a split view: conversation on one side, sandboxed rich-output canvas (HTML, tables, Mermaid diagrams, HTML slides) on the other.
5. Diff viewer and one-click undo for agent updates to `state/`.
6. Basic export (save HTML / copy Markdown / download CSV).

### Explicitly Out of Scope for V1
- Multi-user workspaces, team permissions, or real-time collaboration.
- Hosted cloud accounts, billing, or subscription infrastructure.
- Heavy third-party integrations (Jira, Slack, Linear, GitHub sync) — manual quick notes first to validate the core loop.
- Native iOS optimization (focus on Windows, Linux, web, and Android).

---

## 6. Success Criteria (Self-Test)

Before polishing for a public launch, v1 succeeds if I use it myself every day for 30 days and:

1. Capturing a work event takes under 5 seconds and becomes a real daily habit.
2. Asking "what is my team working on right now?" gives an accurate, trustworthy answer without me manually organizing folders.
3. At least half of my non-trivial questions produce a visual output (table, board, diagram, or slides) that is genuinely more useful than a plain text reply.
4. Agent edits to `state/` rarely break or hallucinate—and when they do, undo is painless.

---

## 7. Open Questions Before Coding

- **Project name:** Pick a short, memorable name for the repo.
- **Desktop stack:** Tauri (lightweight, Rust + web frontend) vs. Electron (faster iteration, easier Node/CLI subprocess handling) vs. local web server + browser UI.
- **Ingest timing:** Should the agent update `state/` immediately on every capture, in small batches (e.g., every few minutes), or on demand when you ask a question?
- **Mobile capture for v1:** Start with desktop-only, or add a lightweight Android/Telegram capture bridge that appends to `inbox/`?
- **Slide export:** Bundle HTML-to-PPTX export in v1, or keep HTML slides + PDF print in v1 and add `.pptx` in v1.1?
