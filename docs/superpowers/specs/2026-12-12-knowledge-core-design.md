# Pith knowledge core — design

Status: draft for approval · 2026-12-12 · updated after builder check

## 1. Intent

Pith turns quick work notes into answers you can trust. The owner (first user: the author) writes ~20 one-line notes a day and later asks questions like "what is each person working on right now?" or "what did I ship this year?".

The owner's starting assumption: **models hallucinate routinely, and people do not review diffs.** So accuracy cannot depend on the model behaving or on a human checking every change. It has to come from how knowledge is stored and from what context the model is given:

- Store small, checkable facts, each tied to the exact words of a raw note.
- Let code, not the model, compute current state from those facts.
- For each question, give the model only the facts it needs, never the whole folder.
- Check answers mechanically against their cited facts.
- Ask the owner only about real doubt, as one-tap questions, never as diffs to read.

This document covers the **knowledge core**: capture, the background queue, fact extraction, storage, state, and question answering, usable from a command line. The desktop app, global hotkey and rich (HTML/slides) output come later and sit on top of this core.

## 2. Goals, non-goals, anti-goals

**Goals**
1. `pith add "…"` returns in well under 100 ms and never calls a model.
2. Notes are filed into facts in the background, alone or in batches.
3. Every fact carries a verbatim quote from its note; facts whose quote is not in the note are rejected by code.
4. Current state (owner, status, latest decision, latest metric value, …) is computed by code from facts.
5. Answers cite facts; uncited claims and unconfirmed facts are visibly marked.
6. Doubtful facts are used as best guesses, tagged **unconfirmed**, and produce a one-tap question.
7. The owner fixes mistakes by tapping "wrong", answering a question, or writing a new note. Undo is always possible.
8. Scales to ~5,000 notes/year for several years in one knowledge base.

**Non-goals (this project)**
- Desktop UI, global hotkey, tray, mobile capture.
- Rich output (HTML boards, diagrams, slides) and exports. The answer format must make these possible later (§8.4).
- Integrations (Jira, Slack, GitHub).
- Multi-user anything.

**Anti-goals: failure even if it "works"**
- An answer states something as fact with no source behind it.
- Capturing a note waits on, or can fail because of, a model or network.
- Anything rewrites or deletes a raw note.
- A note is silently lost or never filed.
- Accuracy depends on the owner reviewing diffs.

## 3. Constraints

- Local-first: the knowledge base is a normal folder of plain text, owned by the user, tracked in git.
- Provider-agnostic: works through local agent CLIs via the `connectors/` crate (copied verbatim from Coppice, later a shared library) and through at least one API key provider.
- Written in Rust, as a library the desktop app can call directly. The app will be a web UI packaged as a desktop app, like Coppice. The owner prefers **Tauri** unless it has a big trade-off, with Electron as the fallback. A Rust core makes Tauri the natural fit (no Node bridge or sidecar). The desktop app is not part of this project, but the core's API must not assume a CLI.
- **Linux and Windows from the start**: file locking, fsync/atomic append, process spawning and paths must work on both, and CI runs on both.
- **Notes are multilingual and messy.** Real notes from the owner are mostly Vietnamese mixed with English, and include pasted chat logs with several speakers, @mentions, embedded timestamps (`[08/12/2026 14:16:35] Lan: …`), Jira links, and bullet-list todos. They are not just one-liners (see §6.5).
- **Sync between computers is a planned future feature** (owner confirmed). Sync itself is out of scope here, but the on-disk format must be sync-ready now (see §6.6), so it never needs a migration.
- The owner's real notes are private work data. They must never be committed to this (open-source) repository; see §10.
- `connectors/` must stay byte-identical to Coppice's copy. Pith-specific launch/parse code lives outside it.

## 4. Approaches considered

| | Approach | Trade-off |
|---|---|---|
| A | **Markdown only**: facts live as records inside `state/*.md`; code parses every file per query | Simplest, purest "plain files". No index, weak search at 5k notes/year; agent and code edit the same files, so one bad edit can damage history. |
| **B** | **Plain-file fact log plus a disposable index** *(chosen)* | Raw notes and facts are the truth in plain files under git; SQLite index rebuilt from them for fast queries and search; `state/*.md` are generated read-only views. Cost: two representations, kept in sync by always rebuilding the index from files. |
| C | **SQLite as the source of truth**, Markdown exported | Fast and simple to query, but knowledge lives in a database, breaking local-first ownership and readable git history. |

The owner chose **B**.

## 5. Decisions made with the owner

- Capture never triggers the agent; notes queue and are processed in the background, one by one or in batches.
- Accuracy comes from managing knowledge and giving the model precise, minimal context, not everything.
- Review is not relied on. Doubt surfaces as one-tap questions, and correction happens where the owner already looks (answers, new notes).
- An unresolved doubtful fact is **used as a best guess, marked unconfirmed** (not held out of state).
- Fact types cover: people/tickets/tasks, decisions, shipped work, ideas, meetings, metrics, personal todos and plans.
- Storage approach B.

## 6. Knowledge base layout

```text
<kb>/
├── inbox/<device>/        # raw notes, append-only — source of truth #1
│   └── 2026-12-12.md
├── facts/<device>/        # extracted facts, append-only — source of truth #2
│   ├── 2026-12.jsonl      # one fact or correction per line, by month of capture
│   ├── entities.jsonl     # entity creations, aliases, merges
│   └── filed.jsonl        # one line per note processed: filed | no_facts | failed
├── state/                 # generated by code from facts; never edited by agent or user
│   ├── people/alex.md
│   ├── projects/…  items/…  decisions.md  metrics/…  ideas.md  shipped/2026.md
├── index.md               # generated map of entities
├── AGENTS.md              # human-readable schema and rules (also given to the model)
├── .pith/                 # gitignored: index.sqlite, locks, worker state, logs
└── .git/
```

`inbox/` and `facts/` are the truth. Everything in `state/`, `index.md` and `.pith/` can be deleted and rebuilt (`pith rebuild`).

### 6.1 Raw notes (`inbox/<device>/YYYY-MM-DD.md`)

```markdown
## 14:32:05 · n_20261212143205_k3
Assigned ticket ABC-XYZ to Alex
```

- Note id = capture time (local, second precision) + a random suffix long enough to be unique across devices (≥ 64 bits). The file is by local date, under the capturing device's folder.
- Text is stored exactly as typed or pasted (UTF-8, normalised to NFC).
- `pith add` takes a lock, appends, fsyncs and returns. No git commit, no model call. It also reads text from stdin for pasted multi-line snippets.
- Notes are never edited. A correction is a new note.

### 6.2 Facts (`facts/<device>/YYYY-MM.jsonl`)

One JSON object per line. Common fields:

```json
{"id":"f_7Hq2","note":"n_20261212143205_k3","type":"item","op":"assign",
 "item":"item/abc-xyz","to":"person/alex",
 "when":"2026-12-12","when_text":null,
 "quote":"Assigned ticket ABC-XYZ to Alex",
 "status":"confirmed","doubts":[],
 "by":"claude-code 2.1.4","at":"2026-12-12T14:33:10+07:00"}
```

- `when` is the date the event happened (resolved), and `when_text` is the original wording ("last Friday") when the note used a relative date. When missing, the note's capture date is used.
- `status`: `confirmed` | `unconfirmed`. `doubts` lists why (`new_entity`, `ambiguous_entity`, `relative_date`, `conflict`, `model_unsure`).
- **Corrections are also append-only lines**, never edits: `{"type":"correction","op":"retract","fact":"f_7Hq2",…}`, `{"op":"confirm",…}`, `{"op":"replace","fact":…,"with":{…}}`, `{"op":"merge_entity","from":"person/al","into":"person/alex"}`. Undo of a whole batch = retract its facts. This works even after later batches, unlike `git revert`.

### 6.3 Fact types

| Type | Ops (initial set) | State computed by code |
|---|---|---|
| `item`: tickets, tasks, todos, plan steps | `create`, `assign`, `status` (open/in_progress/blocked/done/dropped), `due`, `link_project`, `comment` | owner, status, since, due, history |
| `decision` | `make`, `reverse`, `supersede` | decisions in force per project, with history |
| `shipped` | `record` (what, project, impact text) | shipped list per year/project |
| `metric` | `record` (name, value, unit, as-of) | latest value and series |
| `meeting` | `held` (kind, attendees, date) | meeting log; outcomes are separate facts linked by note |
| `idea` | `log`, `status` (open/parked/done) | ideas by status/topic |
| `note` | `keep` (topic tags only) | nothing; searchable only |

A plan is a project plus dated `item`s. People and projects are **entities**, not fact types. One note may yield several facts (a 1:1 note → meeting + assignment + decision), each with its own quote.

### 6.4 Entities (`facts/<device>/entities.jsonl`)

Entities have ids (`person/alex`, `project/mobile-sync`, `item/abc-xyz`), a display name and aliases. Rules:
- A name matching exactly one alias resolves silently (confirmed).
- A new name creates an entity marked unconfirmed (doubt `new_entity`).
- A name matching several, or close to an existing one ("Al"/"Alex"), resolves to the best guess, unconfirmed (doubt `ambiguous_entity`).
- Confirming or merging adds aliases, so the same doubt never recurs.

### 6.5 Messy notes: pasted chats, links, languages

- **Owner identity.** `pith init` asks for the owner's name and aliases (e.g. `Minh`), creating `person/me`. "I", "anh" (when the owner is the speaker), and the owner's name resolve to it.
- **Speakers.** In pasted chat logs, each fact records the `speaker` of the quoted line. "Lan asked to clean up dead code" and "Minh decided internal tickets don't need the PO" are different facts with different speakers.
- **Embedded timestamps.** When a quoted line carries its own timestamp (`[08/12/2026 14:16:35]`), that is the fact's `when`, not the capture time. Code parses common chat timestamp formats (day-first by default; a setting changes it).
- **Ticket keys from links.** Code extracts issue keys from URLs and text (`ABC-1506` from `…/browse/ABC-1506`) before extraction. They are given to the model as known item ids, so the same ticket always maps to `item/abc-1506`.
- **@mentions** are treated as person names for entity resolution.
- **Relative dates in Vietnamese and English** ("tuần sau", "giữa tuần sau", "hôm qua", "next week", "yesterday"): code resolves a fixed list of patterns in both languages. Wording outside the list keeps the model's date and adds the doubt `relative_date`. Vague timing like "giữa tuần sau" (mid next week) is stored as a date range.
- **Quote check** compares after Unicode NFC normalisation and whitespace/case folding, never after stripping diacritics. "Lan" and "Lán" are different.
- **Language of answers**: answers use the language of the question. Facts keep their quotes in the original language; field values (status, type) are fixed English codes.

### 6.6 Sync-ready format

Sync itself is future work. These rules make it possible without a migration:
- Each device writes only under its own `inbox/<device>/` and `facts/<device>/` folders, named by a device id created at first run. Append-only files that only one device writes can't conflict in git or a sync folder.
- All ids (note, fact, batch, entity-creation) are globally unique (random ≥ 64 bits).
- Readers merge all device folders. State is computed from the union.
- **Duplicate filing** (two devices filing the same note before syncing): `rebuild` keeps the facts from the earliest `filed` line for a note and ignores the others. It is deterministic, so every device computes the same state.
- **Entity duplicates** (two devices both create `person/lan`): entity ids are derived from the normalised name, so they collide on purpose and merge. Conflicting aliases become a question.
- In this project, only the device that captured a note files it. A `filer` setting lets one device file for all devices later.

## 7. Background filing

### 7.1 Queue

The queue is implicit and durable: **notes in this device's `inbox/<device>/` with no line in any `filed.jsonl`**. There is no separate queue store to lose or get out of sync. One worker per knowledge base (lock in `.pith/`).

Batching: the worker waits until either ~2 minutes have passed since the oldest unfiled note or 10 notes are waiting, then files them together in capture order. Both numbers are settings. "Right away" means a batch window of ~5 s.

Processing order does not affect correctness. State is computed from facts sorted by `when` and then note time, never by filing order. So a note that failed and is filed a day later still lands in the right place.

**Correction notes** *(builder's call)*. Extraction may also output correction lines (`retract`, `replace`) when a note explicitly corrects earlier knowledge ("ABC-221 was never Alex's, my mistake"). These carry a quote from the correcting note (quote check applies as usual) and must target a fact present in the context. A correction made by the model is always `unconfirmed` and produces a question, so a misread note can't silently delete knowledge. If a newly filed fact has an earlier `when` than an existing fact on the same field but was captured later (e.g. "actually Sam took it over last Monday"), it gets the doubt `conflict`. State uses the `when` order, and the question lets the owner flip it.

### 7.2 Pipeline per batch

1. **Gather context (code).** For the batch: the notes with capture times; known entities whose names or aliases appear in the notes; the current state of items/projects those notes mention; **the open items of every person mentioned, and the last ~20 filed notes with their facts** (so "Alex finished it" or "the migration" can resolve to an existing item); today's date and timezone; AGENTS.md rules and the fact schema. Nothing else. *(Builder's call.)* The model may match unnamed or free-text references to an existing item. Such a match is always marked `ambiguous_entity` unless the item is the person's only open item. If nothing matches, it creates a new item, also unconfirmed.
2. **Extract (model).** The model returns JSON: for each note, a list of facts (schema in §6.3), or `no_facts`. It must copy a quote for each fact and may flag `model_unsure`.
3. **Validate (code).** For each fact:
   - Schema check; reject on failure.
   - **Quote check**: the quote must appear in the note text (whitespace and case normalised). Reject on failure.
   - Entity resolution per §6.4.
   - **Dates**: code resolves relative wording ("yesterday", "last Friday", "next week", weekday names) against the capture time. If the model's date disagrees, or the wording can't be parsed, the code's date wins (or the capture date) and the fact gets the doubt `relative_date`.
   - **Conflict rules** against current state, for example: status `done` on an item owned by someone else than the subject, a second open owner, a metric jump over 10×, a decision reversing one made the same day. Each conflict adds the doubt `conflict`, not a rejection.
   - A fact with any doubt is `unconfirmed`.
4. **Retry.** If every fact of a note was rejected, re-ask once for that note with the rejection reasons. If it still fails, file the note as `failed` with the reason. Failed notes are retried on a back-off and listed by `pith status`, never dropped.
5. **Write.** Append facts and `filed` lines, regenerate affected `state/` pages, update the index, and make **one git commit per batch** that also includes the new inbox lines (message: the notes' first lines).

### 7.3 Questions to the owner

Questions are not stored separately. They are derived from unconfirmed facts and grouped by entity, so one "Is Al the same as Alex?" covers every affected fact. Each has one-tap answers that write correction lines: *Yes* (confirm/merge), *No, new person* (confirm the new entity), *Pick another…*, *Wrong, drop it* (retract). Ignoring questions is allowed and harmless: facts stay best guesses, visibly tagged.

## 8. Answering questions

### 8.1 Pipeline

1. **Plan (model, small call).** The question plus the entity list (names only) and today's date go to the model, which returns a query plan as JSON: entities, fact types, time range, and mode (`current` state vs `history` vs `search`).
2. **Retrieve (code).** Run the plan against the index:
   - `current`: computed state rows (with the ids of the facts behind each row).
   - `history`: facts in range, sorted.
   - `search`: full-text hits over notes and facts.

   - Always: **notes not yet filed** that match the plan's entities or search terms, included as raw excerpts marked `unfiled` and treated like unconfirmed facts in verification. Asking never waits for filing. *(Builder's call.)*

   Result: a **context bundle** of rows/facts, each with an id, its quote and its `confirmed`/`unconfirmed` status, plus raw note excerpts where useful. The bundle has a size budget (default ~30k tokens). If over budget, code aggregates first (counts per project/month, latest-only), then truncates oldest-first, and the bundle says so.
3. **Answer (model).** The model gets the question and the bundle only. Rules: every claim cites bundle ids (`[f_7Hq2]`, `[n_…]`); say "not in your notes" rather than guess; don't use outside knowledge about the owner's work. Output is structured JSON (§8.4).
4. **Verify (code).**
   - Each citation must exist in the bundle; claims with no valid citation are marked **unsupported**.
   - Every number and date in a claim must appear in one of its cited facts, or the claim is marked **unsupported**.
   - Claims citing unconfirmed facts are marked **unconfirmed**.
   - Unsupported claims are shown struck-through or flagged, never as fact.

### 8.2 Model access

A small trait (`complete_json(system, user, schema) -> JSON`) with two implementations:
- **Agent CLI via connectors**, starting with Claude Code. The descriptor and run contract give binary, flags and read-only permission mode. Pith runs the CLI non-interactively in an **empty temporary directory**, with the context in the prompt, so the agent cannot roam the knowledge base or edit files. Pith owns the process spawning and output parsing for each supported CLI; the connectors crate does not do this.
- **Anthropic API key**, used directly over HTTP.

Codex and other connectors are added one at a time behind the same trait.

### 8.3 Fixes from answers

Each claim in an answer keeps its cited fact ids, so "wrong" on a claim offers: retract the fact, correct a field (writes a `replace` correction), or open the source note. Writing a new note ("actually Sam owns ABC-221") also works: it is filed like any note, and the newer fact wins in computed state.

### 8.4 Answer format

```json
{"summary":"…","claims":[{"text":"Alex is on the auth migration since 2 Dec","cites":["f_…"],"flag":null}],
 "sections":[…], "suggested_view":"table|board|timeline|text", "data":{…}}
```

The CLI prints it as text with markers ([unconfirmed], [unsupported]) and source ids. The later rich-output renderer uses `suggested_view` and `data`.

## 9. Command line (this project's user surface)

| Command | Does |
|---|---|
| `pith add "text"` / `pith add -` | append a note, return immediately |
| `pith worker` | run the background filer (foreground process; desktop app later supervises it) |
| `pith file --now` | file everything queued, once, and exit |
| `pith ask "question"` | answer with citations and flags |
| `pith questions` | list open questions and answer them interactively |
| `pith fix <fact-id>` / `pith undo <batch>` | retract or correct |
| `pith status` | queue length, failed notes, open questions, connector readiness |
| `pith rebuild` | rebuild index and `state/` from `inbox/` + `facts/` |
| `pith init <dir>` | create a knowledge base (folders, AGENTS.md, git init) |

Settings: per machine in `~/.config/pith/config.toml` (knowledge base path, connector or API key, batch window). Keys come from the OS keychain or environment variables, never from the knowledge base.

## 10. Measuring accuracy

Accuracy is the product, so it gets a test harness from day one:
- **Golden set**, two parts:
  - `fixtures/public/`: committed. Synthetic notes written to match the owner's real style: Vietnamese/English mix, pasted multi-speaker chat logs with timestamps, Jira links, @mentions, todo lists, corrections, relative dates, nicknames, multi-fact notes. Includes expected facts, questions and expected answer claims.
  - `fixtures/private/`: **gitignored, never committed.** The owner's real notes and expected results. The owner gave a first sample (4 notes: task assignments with priorities, a goals/plan note, a chat log with a decision and a plan list, a personal todo list); more come from daily use.
- **Offline tests** (`cargo test`) replay recorded model outputs through validation, state computation and answer verification: deterministic, no network.
- **Live eval** (`pith eval`): runs the golden set through a real connector and reports fact precision/recall, unconfirmed rate, and the share of unsupported answer claims. It is used to compare prompts and models.

**Good enough for daily use** (proposed by the builder; owner to confirm when approving this doc): on both fixture sets, zero answer claims shown as fact without a valid source, and at least 95% of extracted facts correct. The unconfirmed rate is tracked but has no bar yet.

The owner's own notes are the best eval source over time. `pith eval --export` turns corrections made in daily use into new golden cases (owner reviews before adding).

## 11. Left to the builder

- Crate layout (e.g. `pith-core` library + `pith` CLI binary in the existing workspace), Rust libraries (SQLite binding, git via `git2` or the git CLI, file watching vs polling).
- Exact prompts, JSON schemas and the conflict-rule list beyond the examples in §7.2. Keep them in files that the eval can compare.
- Index schema and full-text engine (SQLite FTS5 is the expected choice).
- Format of generated `state/` pages, as long as they are readable Markdown with links to source notes and a "generated — do not edit" header.
- Output parsing for Claude Code's non-interactive JSON output.
- How `pith questions` looks in a terminal.
