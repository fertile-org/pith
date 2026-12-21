<p align="center">
  <img src="website/public/logo.svg" alt="" width="72" />
</p>

<h1 align="center">Pith</h1>

<p align="center">
  <strong>Send a quick note, ask anything</strong><br />
  Write work notes one line at a time. Ask anything later, and every answer cites what you wrote.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey" alt="macOS, Linux, and Windows" />
</p>

<p align="center">
  <img src="static/marketing.gif" alt="Pith product tour: capture a note, ask what people are working on, then undo the filing that produced a fact." width="960" />
</p>

## From a checkout to your first answer

Pith runs on your machine. Notes stay in a folder you own. Filing and answers use Claude Code, already signed in on that machine, or an Anthropic API key. There is no account to create.

No installer is published yet. **TODO:** link the macOS `.dmg`, Linux `.deb`, and Windows `.exe` downloads after the first GitHub Release. The tag workflow that builds them is [`.github/workflows/release.yml`](.github/workflows/release.yml), and the file names are in [RELEASING.md](RELEASING.md).

### 1. Build the CLI or the desktop app

The CLI needs Rust and git:

```sh
cargo build -p pith --release
```

The binary is `target/release/pith`.

The desktop app also needs Node.js 22. From `app/`:

```sh
npm ci
npm exec tauri dev
```

On Linux, install the libraries in [`.github/workflows/ci.yml`](.github/workflows/ci.yml) first. That list includes WebKitGTK 4.1. CI builds the same desktop app on macOS, Linux, and Windows.

### 2. Create a knowledge base

```sh
pith init ~/notes --owner "Ada"
```

`pith init` runs `git init` in that folder, so git has to be on `PATH`. The desktop app can create the same folder: choose it on the startup screen and enter an owner name. Aliases are optional. The desktop app then writes `kb_path` into `pith/config.toml` under the OS config directory (`~/.config/pith/config.toml` on Linux). Until that file exists, pass `--kb` to every CLI command.

### 3. Capture a note

`pith add` appends the note and returns. It does not call a model.

```sh
pith --kb ~/notes add "Assigned ticket ABC-123 to Alex"
```

`pith add -` reads stdin, which is the way to paste a multi-line note. In the desktop app, press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> or use the Capture button. Enter saves and closes. Shift+Enter inserts a line. Esc cancels. Settings can change the shortcut. If the shortcut does not register, the tray menu still has Capture.

Filing runs in the background. By default it waits until the oldest unfiled note is two minutes old, or until 10 notes are waiting, then writes facts. The desktop app starts that filer when the knowledge base is open. From the CLI, run `pith worker`, or file everything waiting now:

```sh
pith --kb ~/notes file --now
```

`pith status` shows unfiled notes, failed notes, open questions, and whether `claude` is on `PATH` and signed in.

### 4. Ask, and check the citation

```sh
pith --kb ~/notes ask "What is each person working on right now?"
```

The desktop Ask view draws the same answer as a table or a board when the answer has rows. Each claim cites the fact it came from. An unconfirmed claim stays visible and is marked. Mark a claim Wrong to retract that fact or replace `owner`, `status`, `when`, `due`, or `project`.

In Ask, click the current chat title or press **⌘K** on Mac or **Ctrl+K** on Windows and Linux. Search saved questions, answer summaries and corrections in the current knowledge base. Use the arrow keys and Enter to open a result. Press Esc to close.

In Ask, click a supported owner, project, status or date cell to edit it. Choose an existing person or project and click **Save**. You can also type a correction in the conversation, such as “Set shipped Topup voucher UI to Done and its project to Topup.” Review the proposed changes and click **Apply changes**. The table updates immediately. You can keep editing other cells while Pith saves. Changes queued during a save go into the next batch and can be undone together in Ask or Changes. Use **Refresh answer** to regenerate the summary and claims. When a completed task and its release share the same note, quote and normalized title, Ask shows one **Task & release** row if the match is unique and the fields agree. Both citations remain available. This also works on saved chats. New captures use a single completed task when “released” describes the same completion. Standalone releases and distinct milestones can still have their own facts.

For other duplicates, choose **Merge rows**, select two tasks or releases, then click **Review merge**. The primary row wins conflicts. The other row fills missing values. Use **Swap primary** to see the alternative before choosing **Merge as same work**. Undo from the merged row or Changes.

Merging links two facts without rewriting the captures. It applies to desktop tables, boards and their exports when both records appear in the answer. It does not rewrite generated summaries or combine unrelated records. Each editable field writes to the source that supplied it. An automatic grouping can separate again if an edit creates conflicting values. Rows with ambiguous sources stay read-only.

<img src="website/public/home/ask.png" alt="Ask view: the question about current work, a status board for Alex and Sam, and an unconfirmed claim with the question New person: Sam?" width="720" />

### 5. Undo a filing

Changes lists each batch: the note, the facts it produced, and Undo this batch. Undo retracts those facts. You can undo the undo later.

<img src="website/public/home/changes.png" alt="Changes view: one filing batch for the note Assigned ticket ABC-123 to Sam, with Undo this batch." width="720" />

## What it does

- **Capture returns before the model runs.** The hotkey and `pith add` only append the note. A slow or signed-out model cannot lose it.
- **A fact has to quote the note.** Code rejects a fact whose quote is not in the source note. Current state, such as who owns an item, is computed from the facts, not written by the model.
- **Doubt becomes a question.** A new name, an ambiguous name, a relative date, a conflict, or a model that flagged itself stays in the answer as unconfirmed and shows up as a one-tap question. Ignoring the question is allowed. The fact remains a marked best guess.
- **Answers are checked.** Ask cites the facts it used. A claim with no source is marked. Copy Markdown, export CSV when the answer is a table or board, or save HTML.
- **One folder of plain files.** Raw notes live under `inbox/<device>/` and are never rewritten. Facts live under `facts/<device>/`. `state/` and `index.md` are generated. `pith rebuild` recreates them. `.pith/` is per-machine and gitignored.
- **Local, with your model.** The default provider is Claude Code (`claude` on `PATH`). The other provider is the Anthropic API. The key goes in the OS keychain, or `ANTHROPIC_API_KEY` as a fallback. The default Anthropic model is `claude-sonnet-4-20250514`. Other connector ids in `connectors/` are not accepted.

## What else is inside

- **Library.** The inbox ledger by day, search over notes and facts, and the generated state pages. Open a citation from an answer and it jumps to the note.
- **Appearance.** In Settings → Appearance, choose System (the default), Light or Dark. The choice is stored on this device and applies to the main window and Quick Capture.
- **Dates in the wording.** Code resolves a fixed list of English and Vietnamese relative dates, including "yesterday" and "hôm qua". Day-first dates (DD/MM) are the default. Settings can switch that.
- **One git commit per batch.** The commit includes the new notes and the facts. If git cannot commit, the files are still written and the commit is skipped.
- **Questions and fixes from the CLI.** `pith questions` walks open questions. `pith fix <fact> --retract` or `--set field=value` writes a correction. `pith undo <batch>` retracts one batch.

## What it is not

- Not a cloud notes service
- Not a chat that keeps its own memory of your work
- Not a slide, spreadsheet, or diagram editor. Export is Markdown, CSV, and HTML
- Not every agent in the shared connectors crate. Pith calls Claude Code or the Anthropic API

## Get started

1. Build the CLI or the desktop app with the commands above. **TODO:** replace this step with download links when a release is published.
2. Run `pith init`, or create the folder from the desktop app.
3. Capture a note, then `pith file --now` if you do not want to wait for the batch window.
4. Ask a question. `pith ask --json` prints the checked answer as JSON.

Pith is early (the app version is 0.1.0, and no release is published). Please [open an issue](https://github.com/fertile-org/pith/issues) when something breaks or feels wrong.

## Contributors

`cargo test --workspace` runs the Rust tests. The desktop build and those tests also run in [`.github/workflows/ci.yml`](.github/workflows/ci.yml). `pith eval` scores the cases in `fixtures/public` from recorded replies, and does not go online unless you pass `--record` or `--live`.

The knowledge-base design is [docs/superpowers/specs/2026-12-12-knowledge-core-design.md](docs/superpowers/specs/2026-12-12-knowledge-core-design.md). The desktop UI is `app/`. The files in `design/` are static HTML mockups. Slide export and connectors other than Claude Code appear there and are not in the app.

Cutting a release is [RELEASING.md](RELEASING.md). `node scripts/gen-logo.mjs` refreshes the logo in this README. `node scripts/render-marketing.mjs` refreshes the tour and the two screens.

## License

The Rust crates declare Apache-2.0 in the workspace `Cargo.toml`. **TODO:** add a `LICENSE` file. The repository does not include one yet.
