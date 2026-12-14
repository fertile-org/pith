<script lang="ts">
  import {
    ask,
    factReplace,
    factRetract,
    libraryResolveCite,
    questionsAnswer,
    questionsList,
    type Answer,
    type Bundle,
    type BundleItem,
    type Connector,
    type Question,
  } from "./commands";
  import {
    REPLACE_FIELDS,
    answerToCsv,
    answerToHtml,
    answerToMarkdown,
    buildAnswerView,
    citedFactIds,
    findBundleItem,
    presentClaim,
    resolveFactId,
    type AnswerView,
  } from "./answerView";
  import { clientNoteIdFromCite, linkedFactsForCite } from "./libraryHelpers";

  type Props = { connector: Connector };
  let { connector }: Props = $props();

  type SessionEntry = {
    question: string;
    answer: Answer | null;
    bundle: Bundle | null;
    error: string | null;
  };

  let draft = $state("");
  let busy = $state(false);
  let session = $state<SessionEntry[]>([]);
  let active = $state<SessionEntry | null>(null);
  let inlineQs = $state<Question[]>([]);
  let sourceItem = $state<BundleItem | null>(null);
  let wrongFor = $state<number | null>(null);
  let replaceField = $state<(typeof REPLACE_FIELDS)[number]>("owner");
  let replaceValue = $state("");
  let actionError = $state("");

  const view = $derived.by((): AnswerView | null => {
    if (!active?.answer || !active.bundle) return null;
    return buildAnswerView(active.answer, active.bundle);
  });

  const paneState = $derived.by(() => {
    if (busy && !active?.answer) return "loading" as const;
    if (active?.error) return "error" as const;
    if (!active) return "empty" as const;
    if (active.answer) return "normal" as const;
    if (busy) return "loading" as const;
    return "empty" as const;
  });

  const connectorNeedsSettings = $derived(
    connector === "signed_out" || connector === "not_found" || connector === "unsupported",
  );

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  function connectorErrorMessage(): string {
    if (connector === "signed_out") {
      return "Couldn't reach the model connector. It isn't signed in.";
    }
    if (connector === "not_found") {
      return "Couldn't reach the model connector. No connector was found.";
    }
    if (connector === "unsupported") {
      return "Couldn't reach the model connector. This connector isn't supported.";
    }
    return "Couldn't complete that ask.";
  }

  async function loadInlineQuestions(answer: Answer, bundle: Bundle) {
    const hasUnconfirmed =
      answer.summary_flag === "unconfirmed" ||
      answer.claims.some((c) => c.flag === "unconfirmed");
    if (!hasUnconfirmed) {
      inlineQs = [];
      return;
    }
    try {
      const all = await questionsList();
      const cited = citedFactIds(answer, bundle);
      inlineQs = all.filter((q) => q.facts.some((f) => cited.has(f)));
    } catch {
      inlineQs = [];
    }
  }

  async function runAsk(question: string, keepPrior: boolean) {
    const q = question.trim();
    if (!q || busy) return;
    busy = true;
    actionError = "";
    wrongFor = null;
    sourceItem = null;

    if (connectorNeedsSettings) {
      const entry: SessionEntry = {
        question: q,
        answer: keepPrior ? (active?.answer ?? null) : null,
        bundle: keepPrior ? (active?.bundle ?? null) : null,
        error: connectorErrorMessage(),
      };
      if (!keepPrior) {
        session = [...session, entry];
        active = entry;
      } else if (active) {
        active = { ...active, error: entry.error };
      }
      busy = false;
      return;
    }

    const prior = keepPrior ? active : null;
    const placeholder: SessionEntry = {
      question: q,
      answer: prior?.answer ?? null,
      bundle: prior?.bundle ?? null,
      error: null,
    };
    if (!keepPrior) {
      session = [...session, { question: q, answer: null, bundle: null, error: null }];
      active = session[session.length - 1] ?? placeholder;
      draft = "";
    } else if (active) {
      active = { ...active, error: null };
    }

    try {
      const result = await ask(q);
      const entry: SessionEntry = {
        question: q,
        answer: result.answer,
        bundle: result.bundle,
        error: null,
      };
      if (keepPrior && active) {
        active = entry;
        session = session.map((s, i) => (i === session.length - 1 ? entry : s));
      } else {
        session = [...session.slice(0, -1), entry];
        active = entry;
      }
      await loadInlineQuestions(result.answer, result.bundle);
    } catch (err) {
      const errText = connectorNeedsSettings ? connectorErrorMessage() : message(err);
      const entry: SessionEntry = {
        question: q,
        answer: prior?.answer ?? null,
        bundle: prior?.bundle ?? null,
        error: errText,
      };
      if (keepPrior && active) {
        active = { ...active, error: errText };
      } else {
        session = [...session.slice(0, -1), entry];
        active = entry;
      }
    } finally {
      busy = false;
    }
  }

  function submitAsk() {
    void runAsk(draft, false);
  }

  async function reask() {
    if (!active?.question) return;
    await runAsk(active.question, true);
  }

  async function answerQuestion(q: Question, optionIndex: number) {
    actionError = "";
    try {
      await questionsAnswer(q.id, optionIndex);
      inlineQs = inlineQs.filter((x) => x.id !== q.id);
      await reask();
    } catch (err) {
      actionError = message(err);
    }
  }

  async function openSource(citeId: string) {
    wrongFor = null;
    actionError = "";
    const bundle = active?.bundle ?? null;
    if (bundle) {
      sourceItem = findBundleItem(citeId, bundle);
    }
    const local = clientNoteIdFromCite(citeId, bundle);
    try {
      const noteId =
        local ??
        (await libraryResolveCite(citeId, linkedFactsForCite(citeId, bundle))).note_id;
      location.hash = `#library?note=${encodeURIComponent(noteId)}`;
    } catch (err) {
      actionError = message(err);
    }
  }

  function factForClaim(claimIndex: number): string | null {
    const claim = active?.answer?.claims[claimIndex];
    if (!claim || !active?.bundle) return null;
    for (const cite of claim.cites ?? []) {
      const id = resolveFactId(cite, active.bundle);
      if (id) return id;
    }
    return null;
  }

  async function retractClaim(claimIndex: number) {
    const factId = factForClaim(claimIndex);
    if (!factId) {
      actionError = "No linked fact id to retract.";
      return;
    }
    actionError = "";
    try {
      await factRetract(factId);
      wrongFor = null;
      await reask();
    } catch (err) {
      actionError = message(err);
    }
  }

  async function replaceClaim(claimIndex: number) {
    const factId = factForClaim(claimIndex);
    if (!factId) {
      actionError = "No linked fact id to replace.";
      return;
    }
    if (!replaceValue.trim()) {
      actionError = "Enter a replacement value.";
      return;
    }
    actionError = "";
    try {
      await factReplace(factId, replaceField, replaceValue.trim());
      wrongFor = null;
      replaceValue = "";
      await reask();
    } catch (err) {
      actionError = message(err);
    }
  }

  async function copyMarkdown() {
    if (!view) return;
    try {
      await navigator.clipboard.writeText(answerToMarkdown(view));
    } catch (err) {
      actionError = message(err);
    }
  }

  function downloadBlob(filename: string, mime: string, body: string) {
    const blob = new Blob([body], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    a.click();
    URL.revokeObjectURL(url);
  }

  function exportCsv() {
    if (!view) return;
    const csv = answerToCsv(view);
    if (!csv) return;
    downloadBlob("pith-answer.csv", "text/csv;charset=utf-8", csv);
  }

  function saveHtml() {
    if (!view) return;
    downloadBlob("pith-answer.html", "text/html;charset=utf-8", answerToHtml(view));
  }

  function cellDisplay(value: string | boolean | null): string {
    if (value == null) return "";
    if (typeof value === "boolean") return value ? "yes" : "no";
    return value;
  }

  function boardGroups(v: AnswerView): { status: string; rows: AnswerView["rows"] }[] {
    const key =
      v.columns.find((c) => /^status$/i.test(c.key))?.key ??
      v.columns.find((c) => /status/i.test(c.key))?.key ??
      "status";
    const map = new Map<string, AnswerView["rows"]>();
    for (const row of v.rows) {
      const status = cellDisplay(row.cells[key] ?? null) || "Other";
      const list = map.get(status) ?? [];
      list.push(row);
      map.set(status, list);
    }
    return [...map.entries()].map(([status, rows]) => ({ status, rows }));
  }
</script>

<section class="chat" aria-label="Conversation">
  <div class="log">
    {#if session.length === 0}
      <p class="muted">Ask a question about your notes. Answers cite the sources they come from.</p>
    {/if}
    {#each session as entry, i (i + entry.question)}
      <div class="you">{entry.question}</div>
    {/each}

    {#if active?.answer}
      <p>
        {active.answer.summary}
        {#if active.answer.summary_flag === "unconfirmed"}
          <span class="chip chip-warn">unconfirmed</span>
        {/if}
      </p>
    {/if}

    {#each inlineQs as q (q.id)}
      <div class="q">
        <b>{q.prompt}</b>
        {#if q.facts.length}
          <span class="muted" style="font-size:13px">Affects {q.facts.length} fact{q.facts.length === 1 ? "" : "s"}</span>
        {/if}
        <div class="row">
          {#each q.options as opt, oi (oi)}
            <button class="btn btn-sm {oi === 0 ? 'btn-primary' : ''}" type="button" disabled={busy} onclick={() => void answerQuestion(q, oi)}>
              {opt.label}
            </button>
          {/each}
        </div>
      </div>
    {/each}

    {#if session.length > 1}
      <div class="recent">
        <span class="muted" style="font-size:12px;font-weight:600">Recent</span>
        {#each session as entry, i (i + "r" + entry.question)}
          <button
            class="recent-item"
            type="button"
            onclick={() => {
              active = entry;
              if (entry.answer && entry.bundle) void loadInlineQuestions(entry.answer, entry.bundle);
              else inlineQs = [];
            }}
          >
            {entry.question}
          </button>
        {/each}
      </div>
    {/if}
  </div>

  <form
    class="composer"
    onsubmit={(event) => {
      event.preventDefault();
      submitAsk();
    }}
  >
    <label class="sr-only" for="ask-input">Ask your notes</label>
    <textarea
      id="ask-input"
      rows="1"
      placeholder="Ask about your notes…"
      bind:value={draft}
      disabled={busy}
      onkeydown={(event) => {
        if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          submitAsk();
        }
      }}
    ></textarea>
    <button class="btn btn-primary" type="submit" disabled={busy || !draft.trim()}>Ask</button>
  </form>
</section>

<main class="answer-pane">
  <div class="answer-toolbar">
    <h1 style="font-size:20px">
      {#if active?.question}
        {active.question.length > 60 ? active.question.slice(0, 57) + "…" : active.question}
      {:else}
        Ask
      {/if}
    </h1>
    <span class="spacer"></span>
    <button class="btn btn-sm" type="button" disabled={!view || busy} onclick={() => void copyMarkdown()}>
      Copy Markdown
    </button>
    <button
      class="btn btn-sm"
      type="button"
      disabled={!view || view.kind === "text" || busy}
      onclick={exportCsv}
    >
      Export CSV
    </button>
    <button class="btn btn-sm" type="button" disabled={!view || busy} onclick={saveHtml}>
      Save HTML
    </button>
  </div>

  {#if actionError}
    <p class="form-error" role="alert">{actionError}</p>
  {/if}

  {#if paneState === "empty"}
    <div class="card ask-state">
      <h2 style="font-size:16px">Ask your first question</h2>
      <p class="muted">Try “What is each person working on right now?” Answers cite the notes they come from.</p>
    </div>
  {:else if paneState === "loading"}
    <div class="card ask-state" aria-busy="true">
      <p class="muted" style="margin-bottom:12px">Finding the facts that answer this…</p>
      <div class="skeleton" style="width:60%"></div>
      <br />
      <div class="skeleton"></div>
      <br />
      <div class="skeleton" style="width:80%"></div>
    </div>
  {:else if paneState === "error"}
    <div class="err" role="alert">
      <b>{active?.error ?? "Couldn't complete that ask."}</b>
      {#if connectorNeedsSettings}
        {" "}
        <a href="#settings">Open Settings → Connectors</a> to fix the connector, then ask again. Your notes are safe
        and still being saved.
      {/if}
    </div>
    {#if view}
      <!-- keep prior answer visible under the error while re-asking -->
    {/if}
  {/if}

  {#if view && (paneState === "normal" || (paneState === "error" && active?.answer) || (busy && active?.answer))}
    {#if busy && active?.answer}
      <p class="muted" aria-live="polite">Updating answer…</p>
    {/if}
    <div class="card answer-card">
      <p>
        {view.summary}
        {#if view.summaryFlag === "unconfirmed"}
          <span class="chip chip-warn">unconfirmed</span>
        {:else if view.summaryFlag === "unsupported"}
          <span class="chip chip-danger">unsupported</span>
        {/if}
      </p>

      {#if view.kind === "table"}
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                {#each view.columns as col (col.key)}
                  <th>{col.label}</th>
                {/each}
              </tr>
            </thead>
            <tbody>
              {#each view.rows as row, ri (ri)}
                <tr>
                  {#each view.columns as col (col.key)}
                    <td>
                      {cellDisplay(row.cells[col.key] ?? null)}
                      {#if col === view.columns[0]}
                        {#each row.citeIds as cite (cite)}
                          <button class="cite" type="button" onclick={() => void openSource(cite)}>{cite}</button>
                        {/each}
                      {/if}
                    </td>
                  {/each}
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else if view.kind === "board"}
        <div class="board">
          {#each boardGroups(view) as group (group.status)}
            <div class="board-col">
              <h2 style="font-size:13px">{group.status}</h2>
              {#each group.rows as row, ri (ri)}
                <div class="board-card">
                  {#each view.columns as col (col.key)}
                    {#if !/^status$/i.test(col.key)}
                      <div>
                        <span class="muted" style="font-size:11px">{col.label}</span>
                        <div>{cellDisplay(row.cells[col.key] ?? null)}</div>
                      </div>
                    {/if}
                  {/each}
                  {#each row.citeIds as cite (cite)}
                    <button class="cite" type="button" onclick={() => void openSource(cite)}>{cite}</button>
                  {/each}
                </div>
              {/each}
            </div>
          {/each}
        </div>
      {/if}

      {#if view.claims.length}
        <div>
          <h2 style="font-size:14px;margin-bottom:4px">Claims</h2>
          {#each view.claims as claim, ci (ci)}
            {@const p = presentClaim(claim)}
            <div class="claim {p.warnUnconfirmed ? 'unconfirmed' : ''} {p.struck ? 'unsupported' : ''}">
              <span class="t">{p.text}</span>
              {#each p.citeIds as cite (cite)}
                <button class="cite" type="button" onclick={() => void openSource(cite)}>{cite}</button>
              {/each}
              {#if p.warnUnconfirmed}
                <span class="chip chip-warn">unconfirmed</span>
              {/if}
              {#if p.showNoSource}
                <span class="chip chip-danger">no source</span>
              {/if}
              {#if !p.struck}
                <button
                  class="btn btn-sm"
                  type="button"
                  onclick={() => {
                    wrongFor = wrongFor === ci ? null : ci;
                    sourceItem = null;
                  }}
                >
                  Wrong?
                </button>
              {/if}
              {#if wrongFor === ci}
                {@const factId = factForClaim(ci)}
                <div class="wrong-menu">
                  <button
                    class="btn btn-sm"
                    type="button"
                    disabled={!factId || busy}
                    onclick={() => void retractClaim(ci)}
                  >
                    Retract fact
                  </button>
                  {#if !factId}
                    <span class="muted" style="font-size:12px">No linked fact id — retract/replace disabled.</span>
                  {:else}
                    <div class="replace-row">
                      <select bind:value={replaceField}>
                        {#each REPLACE_FIELDS as field (field)}
                          <option value={field}>{field}</option>
                        {/each}
                      </select>
                      <input class="field" bind:value={replaceValue} placeholder="New value" />
                      <button class="btn btn-sm btn-primary" type="button" disabled={busy} onclick={() => void replaceClaim(ci)}>
                        Replace
                      </button>
                    </div>
                  {/if}
                  {#each p.citeIds as cite (cite)}
                    <button class="btn btn-sm" type="button" onclick={() => void openSource(cite)}>Open source</button>
                  {/each}
                </div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}

  {#if sourceItem}
    <div class="card source-panel" role="dialog" aria-label="Source">
      <div class="answer-toolbar">
        <h2 style="font-size:14px">Source</h2>
        <span class="spacer"></span>
        <button class="btn btn-sm" type="button" onclick={() => (sourceItem = null)}>Close</button>
      </div>
      <dl class="source-dl">
        <dt>Id</dt>
        <dd class="mono">{sourceItem.id}</dd>
        <dt>Kind</dt>
        <dd>{sourceItem.kind}</dd>
        <dt>Text</dt>
        <dd>{sourceItem.text}</dd>
        {#if sourceItem.quote}
          <dt>Quote</dt>
          <dd>{sourceItem.quote}</dd>
        {/if}
        <dt>Date</dt>
        <dd class="mono">{sourceItem.date ?? "—"}</dd>
        <dt>Confirmed</dt>
        <dd>{sourceItem.confirmed ? "yes" : "no"}</dd>
        <dt>Facts</dt>
        <dd class="mono">{sourceItem.facts.length ? sourceItem.facts.join(", ") : "—"}</dd>
      </dl>
    </div>
  {/if}
</main>
