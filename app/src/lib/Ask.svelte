<script lang="ts">
  import {
    ask,
    answerTargets,
    correctFact,
    interpretFollowup,
    libraryEntities,
    undoBatch,
    type Edits,
    type EntityLists,
    type Targets,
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

  import EditableCell from "./EditableCell.svelte";
  import { singleFact, previewChange } from "./answerEdits";
  import Correction from "./Correction.svelte";
  import { untrack } from "svelte";
  import { chatContext, restoreHistory } from "./chatHistory";
  type Props = { connector: Connector; kbPath: string; revision: number };
  let { connector, kbPath, revision }: Props = $props();

  const key = untrack(() => "pith.chats.v1:" + kbPath);
  const history = restoreHistory(key);
  let chats = $state(history.chats);
  let current = $state(history.current);
  let selected = $state(history.selected);
  const session = $derived(chats[current]!);
  const active = $derived(session[selected] ?? null);
  let storageError = $state(history.error);
  let draft = $state("");
  let busy = $state(false);

  $effect(() => {
    if (history.error) return;
    try {
      localStorage.setItem(key, JSON.stringify({ chats, current, selected }));
      storageError = "";
    } catch {
      storageError = "Chat history could not be saved. Storage may be full.";
    }
  });

  function selectChat(index: number, turn = chats[index]!.length - 1) {
    if (busy) return;
    confirmingDelete = false;
    preview = null;
    saved = null;
    followupError = "";
    current = index;
    selected = turn;
    draft = "";
    actionError = "";
    wrongFor = null;
    sourceItem = null;
    replaceValue = "";
  }

  let confirmingDelete = $state(false);

  function deleteChat() {
    if (busy) return;
    chats.splice(current, 1);
    if (!chats.length) chats.push([]);
    selectChat(0);
  }

  function newChat() {
    if (!session.length) return;
    const empty = chats.findIndex(chat => !chat.length);
    if (empty < 0) chats.unshift([]);
    selectChat(Math.max(0, empty));
  }

  let openQuestions = $state<Question[]>([]);
  const inlineQs = $derived.by(() => {
    if (!active?.answer || !active.bundle) return [];
    const cited = citedFactIds(active.answer, active.bundle);
    return openQuestions.filter(q => q.facts.some(f => cited.has(f)));
  });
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

  $effect(() => {
    void revision;
    const entry = active;
    if (!entry?.answer || !entry.bundle) {
      openQuestions = [];
      return;
    }
    const { answer } = entry;
    if (answer.summary_flag !== "unconfirmed" && !answer.claims.some(c => c.flag === "unconfirmed")) {
      openQuestions = [];
      return;
    }
    let stale = false;
    void questionsList().then(all => {
      if (!stale) openQuestions = all;
    }).catch(() => {});
    return () => { stale = true; };
  });

  async function runAsk(question: string, keepPrior: boolean) {
    const q = question.trim();
    if (!q || busy) return;
    preview = null;
    followupError = "";
    const index = keepPrior ? selected : session.length;
    const prior = keepPrior ? active : null;
    const context = chatContext(session.slice(0, index));
    busy = true;
    confirmingDelete = false;
    actionError = "";
    wrongFor = null;
    sourceItem = null;
    if (!keepPrior) draft = "";
    session[index] = { question: q, corrections: prior?.corrections, answer: prior?.answer ?? null, bundle: prior?.bundle ?? null, error: null };
    selected = index;
    try {
      if (connectorNeedsSettings) throw new Error(connectorErrorMessage());
      const result = await ask(context + q);
      session[index] = { question: q, corrections: prior?.corrections, ...result, error: null };
    } catch (err) {
      session[index]!.error = message(err);
    } finally {
      busy = false;
    }
  }

  let targets = $state<Targets>({});
  let entities = $state<EntityLists | null>(null);
  let preview = $state<ReturnType<typeof previewChange>>(null);
  let saved = $state<{batch: string; title: string} | null>(null);
  let followupError = $state("");
  let interpreting = $state(false);
  let loadingTargets = $state(false);

  $effect(() => {
    const bundle = active?.bundle;
    const answer = view;
    targets = {};
    loadingTargets = false;
    if (!bundle || !answer) return;
    const citations = answer.rows.length ? answer.rows.map(r => r.citeIds)
      : answer.claims.flatMap(c => (c.cites ?? []).map(id => [id]));
    const ids = [...new Set(citations.map(c => singleFact(c, bundle)).filter((id): id is string => !!id))];
    if (!ids.length) return;
    let stale = false;
    loadingTargets = true;
    void answerTargets(ids).then(result => {
      if (!stale) targets = result;
    }).catch(err => {
      if (!stale) actionError = message(err);
    }).finally(() => { if (!stale) loadingTargets = false; });
    void libraryEntities().then(result => { if (!stale) entities = result; }).catch(() => {});
    return () => { stale = true; };
  });

  async function submitAsk(askOnly = false) {
    const text = draft.trim();
    if (!text || busy || loadingTargets || preview) return;
    followupError = "";
    if (!askOnly && Object.keys(targets).length && !connectorNeedsSettings) {
      busy = interpreting = true;
      try {
        preview = previewChange(await interpretFollowup(targets, text), targets);
        if (preview) return;
      } catch (err) {
        followupError = message(err);
        return;
      } finally {
        busy = interpreting = false;
      }
    }
    saved = null;
    await runAsk(text, false);
  }

  async function saveChange(id: string, version: string, edits: Edits) {
    if (busy) return false;
    busy = true;
    actionError = "";
    try {
      const { batch } = await correctFact(id, version, edits);
      saved = { batch, title: targets[id].title };
      if (preview && active) {
        active.corrections = [...(active.corrections ?? []), { message: draft.trim(), ...saved }];
        draft = "";
      }
      preview = null;
      followupError = "";
    } catch (err) {
      actionError = message(err);
      return false;
    } finally {
      busy = false;
    }
    await reask();
    return true;
  }

  async function undoChange() {
    if (!saved || busy) return;
    busy = true;
    try {
      const batch = saved.batch;
      await undoBatch(batch);
      const entry = active?.corrections?.find(c => c.batch === batch);
      if (entry) entry.undone = true;
      saved = null;
    } catch (err) {
      actionError = message(err);
      return;
    } finally {
      busy = false;
    }
    await reask();
  }

  async function reask() {
    if (!active?.question) return;
    await runAsk(active.question, true);
  }

  async function answerQuestion(q: Question, optionIndex: number) {
    actionError = "";
    try {
      await questionsAnswer(q.id, optionIndex);
      openQuestions = openQuestions.filter((x) => x.id !== q.id);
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
    {#each session as entry, i}
      <button class="you" aria-pressed={selected === i} disabled={busy} onclick={() => selectChat(current, i)}>
        {entry.question}
      </button>
      {#if entry.answer}
        <p>{entry.answer.summary}
          {#if entry.answer.summary_flag === "unconfirmed"}
            <span class="chip chip-warn">unconfirmed</span>
          {/if}
        </p>
      {/if}
      {#each entry.corrections ?? [] as correction}
        <div class="you">{correction.message}</div>
        <p class="muted">{correction.undone ? "Undid changes to" : "Updated"} {correction.title}</p>
      {/each}
    {/each}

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
          {#if q.editable}
            {#key q.prompt}
              <Correction question={q} disabled={busy} onApproved={() => void reask()} />
            {/key}
          {/if}
        </div>
      </div>
    {/each}

  </div>

  {#if preview || followupError || confirmingDelete || storageError}
    <div class="chat-notices">
      {#if preview}
        {@const change = preview}
        <section class="card edit-preview" aria-label="Review changes">
          <strong>{change.target.title}</strong>
          {#each Object.entries(change.edits) as [field, value]}
            <div><span class="muted">{field === "when" ? "Date" : field}</span>
              {change.target.values[field] || "—"} → <b>{field === "status" ? value.replaceAll("_", " ") : value}</b>
            </div>
          {/each}
          <div class="row">
            <button class="btn btn-sm btn-primary" disabled={busy}
              onclick={() => void saveChange(change.id, change.target.version, change.edits)}>Apply changes</button>
            <button class="btn btn-sm" disabled={busy} onclick={() => { preview = null; actionError = ""; }}>Cancel</button>
          </div>
        </section>
      {/if}
      {#if followupError}
        <div role="alert">{followupError}
          <button class="btn btn-sm" disabled={busy} onclick={() => void submitAsk(true)}>Ask as a question</button>
        </div>
      {/if}
      {#if confirmingDelete}
        <div class="row">
          <p>Delete this chat from this device?</p>
          <button class="btn btn-sm" onclick={deleteChat}>Delete chat</button>
          <button class="btn btn-sm" onclick={() => (confirmingDelete = false)}>Cancel</button>
        </div>
      {/if}
      {#if storageError}<p class="form-error" role="alert">{storageError}</p>{/if}
    </div>
  {/if}
  <footer class="chat-footer">
    <div class="chat-actions">
      <select class="field" aria-label="Chat history" disabled={busy} value={current}
        onchange={(e) => selectChat(Number(e.currentTarget.value))}>
        {#each chats as chat, i}
          <option value={i}>{chat[0]?.question || "New chat"}</option>
        {/each}
      </select>
      <button class="btn btn-sm" disabled={busy || !session.length} onclick={newChat}>New chat</button>
      <button class="btn btn-sm" type="button" aria-label="Delete chat" title="Delete chat"
        disabled={busy || !session.length} onclick={() => (confirmingDelete = true)}>
        <svg width="14" height="14" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true">
          <path d="M2 5h16M7 5V2h6v3M4 5l1 13h10l1-13M8 8v7m4-7v7" />
        </svg>
      </button>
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
        placeholder={Object.keys(targets).length ? "Ask or describe a correction…" : "Ask about your notes…"}
        oninput={() => { preview = null; followupError = ""; }}
        bind:value={draft}
        disabled={busy}
        onkeydown={(event) => {
          if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
            event.preventDefault();
            submitAsk();
          }
        }}
      ></textarea>
      <button class="btn btn-primary" type="submit" disabled={busy || loadingTargets || !!preview || !draft.trim()}>{interpreting ? "Reading…" : "Ask"}</button>
    </form>
  </footer>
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

  {#if saved}
    <div class="row" role="status">
      Updated {saved.title}
      <button class="btn btn-sm" disabled={busy || !!preview} onclick={() => void undoChange()}>Undo</button>
    </div>
  {/if}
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
      <button class="btn btn-sm" onclick={() => void reask()}>Retry</button>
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
    {#if busy && !interpreting && active?.answer}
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
        <datalist id="edit-owner">
          {#each entities?.people ?? [] as person}<option value={person.name}></option>{/each}
        </datalist>
        <datalist id="edit-project">
          {#each entities?.projects ?? [] as project}<option value={project.name}></option>{/each}
        </datalist>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                {#each view.columns as col (col.key)}
                  <th scope="col">{col.label}</th>
                {/each}
                <th scope="col">Source</th>
              </tr>
            </thead>
            <tbody>
              {#each view.rows as row, ri (ri)}
                {@const id = active?.bundle && singleFact(row.citeIds, active.bundle)}
                {@const target = id ? targets[id] : null}
                <tr>
                  {#each view.columns as col (col.key)}
                    {@const value = cellDisplay(row.cells[col.key] ?? null)}
                    {@const field = col.key === "date" ? "when" : col.key}
                    <td class:title-cell={col.key === "title"} class:date-cell={["date", "due", "since"].includes(col.key)}>
                      {#if id && target?.fields.includes(field)}
                        {#key target.version}
                          <EditableCell {target} {field} label={col.label} display={value} disabled={busy || !!preview}
                            save={(next) => saveChange(id, target.version, { [field]: next })} />
                        {/key}
                      {:else if col.key === "status" && value}
                        <span class="status-tag" class:done={value === "done"} class:blocked={value === "blocked"}>
                          {value.replaceAll("_", " ")}
                        </span>
                      {:else}
                        {value || "—"}
                      {/if}
                    </td>
                  {/each}
                  <td>
                    {#each row.citeIds as cite, ci (ci)}
                      <button class="cite" type="button" title={cite} onclick={() => void openSource(cite)}>
                        View{row.citeIds.length > 1 ? " " + (ci + 1) : ""}
                      </button>
                    {:else}—{/each}
                  </td>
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

<style>
  .chat-notices { display: grid; gap: 10px; overflow: auto; max-height: 50%; overflow-wrap: anywhere; }
  .edit-preview { display: grid; gap: 10px; }
  .edit-preview span { display: inline-block; min-width: 66px; text-transform: capitalize; }
  .edit-preview b { color: var(--accent-ink); }
</style>
