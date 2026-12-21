<script lang="ts">
  import {
    ask,
    answerTargets,
    correctFacts,
    mergeWork,
    type WorkMerge,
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

  import ChatHistory from "./ChatHistory.svelte";
  import MergeWork from "./MergeWork.svelte";
  import { groupWork } from "./workGroups";
  import { conversationTargets, liveWorkView, mergeCandidates, routeEdits } from "./workEditing";
  import EditableCell from "./EditableCell.svelte";
  import { singleFact, previewChange, withChanges, mergeChanges, countChanges, type CellChanges } from "./answerEdits";
  import Correction from "./Correction.svelte";
  import { tick, untrack } from "svelte";
  import { chatContext, restoreHistory } from "./chatHistory";
  type Props = { connector: Connector; kbPath: string; revision: number; visible?: boolean };
  let { connector, kbPath, revision, visible = true }: Props = $props();

  const key = untrack(() => "pith.chats.v1:" + kbPath);
  const history = restoreHistory(key);
  let chats = $state(history.chats);
  let current = $state(history.current);
  let selected = $state(history.selected);
  const session = $derived(chats[current]!);
  const active = $derived(session[selected] ?? null);
  let storageError = $state(history.error);
  let draft = $state("");
  let working = $state(false);
  let writing = $state<CellChanges>({});
  let queued = $state<CellChanges>({});
  const pending = $derived(mergeChanges(writing, queued));
  const pendingCount = $derived(countChanges(pending));
  const busy = $derived(working || pendingCount > 0);
  let undoing = $state(false);
  let merging = $state(false);
  let recentMerge = $state<WorkMerge | null>(null);
  let saveError = $state("");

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
    recentMerge = null;
    saveError = "";
    followupError = "";
    current = index;
    selected = turn;
    draft = "";
    actionError = "";
    wrongFor = null;
    sourceItem = null;
    replaceValue = "";
  }

  let log: HTMLDivElement;
  let answerPane: HTMLElement;
  async function openChatResult(index: number, turn: number) {
    if (index !== current || turn !== selected) selectChat(index, turn);
    await tick();
    log.querySelector('[aria-pressed="true"]')?.scrollIntoView({ block: "nearest" });
    answerPane.scrollTop = 0;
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

  let targets = $state<Targets>({});
  const original = $derived.by((): AnswerView | null => {
    if (!active?.answer || !active.bundle) return null;
    return buildAnswerView(active.answer, active.bundle);
  });

  const view = $derived.by((): ReturnType<typeof groupWork> | null => {
    if (!original || !active?.bundle) return null;
    const base = liveWorkView(original, active.bundle, targets, active.changes ?? {});
    return groupWork(withChanges(base, active.bundle, pending), active.bundle, targets);
  });
  const choices = $derived(view && active?.bundle ? mergeCandidates(view.rows, active.bundle, targets) : []);
  const chatTargets = $derived(conversationTargets(view?.rows ?? [], targets));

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
    saveError = "";
    recentMerge = null;
    const index = keepPrior ? selected : session.length;
    const prior = keepPrior ? active : null;
    const context = chatContext(session.slice(0, index));
    working = true;
    confirmingDelete = false;
    actionError = "";
    wrongFor = null;
    sourceItem = null;
    if (!keepPrior) draft = "";
    session[index] = { question: q, changes: prior?.changes, corrections: prior?.corrections, answer: prior?.answer ?? null, bundle: prior?.bundle ?? null, error: null };
    selected = index;
    try {
      if (connectorNeedsSettings) throw new Error(connectorErrorMessage());
      const result = await ask(context + q);
      saved = null;
      session[index] = { question: q, corrections: prior?.corrections, ...result, error: null };
    } catch (err) {
      session[index]!.error = message(err);
    } finally {
      working = false;
    }
  }

  let entities = $state<EntityLists | null>(null);
  let preview = $state<ReturnType<typeof previewChange>>(null);
  let saved = $state<{
    batch: string;
    fields: CellChanges;
    previous?: CellChanges;
    before: Targets;
  } | null>(null);
  let showSaved = $state(false);
  $effect(() => {
    showSaved = !!saved;
    if (!saved) return;
    const timer = setTimeout(() => showSaved = false, 6000);
    return () => clearTimeout(timer);
  });

  let followupError = $state("");
  let interpreting = $state(false);
  let loadingTargets = $state(false);

  $effect(() => {
    const bundle = active?.bundle;
    const answer = original;
    if (!visible) return;
    if (untrack(() => pendingCount > 0 || merging || undoing)) return;
    recentMerge = null;
    preview = null;
    saved = null;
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
      working = interpreting = true;
      try {
        preview = previewChange(await interpretFollowup(chatTargets, text), chatTargets);
        if (preview) return;
      } catch (err) {
        followupError = message(err);
        return;
      } finally {
        working = interpreting = false;
      }
    }
    saved = null;
    await runAsk(text, false);
  }

  async function applyMerge(primary: string, secondary: string) {
    if (busy || preview) return;
    working = merging = true;
    saveError = "";
    try {
      const { batch } = await mergeWork(kbPath, primary, secondary, targets);
      const merge = { batch, primary, secondary };
      targets[primary].merge = merge;
      targets[secondary].merge = merge;
      saved = null;
      recentMerge = merge;
    } finally {
      working = merging = false;
    }
  }

  async function undoMerge(merge: WorkMerge) {
    if (busy || preview) return;
    working = undoing = true;
    saveError = "";
    try {
      await undoBatch(merge.batch);
      saved = null;
      recentMerge = null;
      // A previously superseded pair may become active again.
      const ids = Object.keys(targets);
      targets = {};
      targets = await answerTargets(ids);
    } catch (err) {
      saveError = message(err);
    } finally {
      working = undoing = false;
    }
  }

  function saveChange(id: string, edits: Edits) {
    if (working || !active || !targets[id]) return;
    actionError = "";
    if (!pendingCount) saveError = "";
    recentMerge = null;
    queued = mergeChanges(queued, preview ? routeEdits(view?.rows ?? [], id, edits) : { [id]: edits });
    if (!countChanges(writing)) void flushChanges();
  }

  // One writer per answer. Edits made during a write share the next batch,
  // using the versions returned by the preceding successful write.
  async function flushChanges() {
    while (active && countChanges(queued)) {
      const entry = active;
      writing = queued;
      queued = {};
      const before: Targets = {};
      const changes: Record<string, { version: string; edits: Edits }> = {};
      for (const [id, edits] of Object.entries(writing)) {
        before[id] = targets[id];
        changes[id] = { version: targets[id].version, edits };
      }
      try {
        const result = await correctFacts(kbPath, changes);
        const accepted: CellChanges = {};
        for (const [id, edits] of Object.entries(writing)) {
          accepted[id] = {};
          for (const field of Object.keys(edits)) {
            accepted[id][field] = result.targets[id].values[field] ?? edits[field];
          }
        }
        saved = { batch: result.batch, fields: accepted, before, previous: entry.changes };
        targets = { ...targets, ...result.targets };
        entry.changes = mergeChanges(entry.changes, accepted);
        if (preview) {
          const correction = { message: draft.trim(), title: preview.target.title, batch: result.batch };
          entry.corrections = [...(entry.corrections ?? []), correction];
          draft = "";
          preview = null;
        }
        followupError = "";
      } catch (err) {
        const count = countChanges(writing);
        saveError = `Couldn't save ${count} ${count === 1 ? "change" : "changes"}. ${message(err)}`;
      } finally {
        writing = {};
      }
    }
  }

  async function undoChange() {
    if (!active || !saved || busy) return;
    working = undoing = true;
    saveError = "";
    try {
      const { batch, previous, before } = saved;
      await undoBatch(batch);
      active.changes = previous;
      targets = { ...targets, ...before };
      const entry = active.corrections?.find(c => c.batch === batch);
      if (entry) entry.undone = true;
      saved = null;
    } catch (err) {
      saveError = message(err);
    } finally {
      working = undoing = false;
    }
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

  function boardGroups(v: ReturnType<typeof groupWork>) {
    const key =
      v.columns.find((c) => /^status$/i.test(c.key))?.key ??
      v.columns.find((c) => /status/i.test(c.key))?.key ??
      "status";
    const map = new Map<string, typeof v.rows>();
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
  <div class="log" bind:this={log}>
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
              onclick={() => void saveChange(change.id, change.edits)}>Apply changes</button>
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
      <ChatHistory {chats} {current} disabled={busy || !visible} select={openChatResult} />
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
        disabled={working || (!!preview && pendingCount > 0)}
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

<main class="answer-pane" bind:this={answerPane}>
  <div class="answer-toolbar">
    <h1 style="font-size:20px">
      {#if active?.question}
        {active.question.length > 60 ? active.question.slice(0, 57) + "…" : active.question}
      {:else}
        Ask
      {/if}
    </h1>
    <span class="spacer"></span>
    {#if view && choices.length >= 2}
      <MergeWork {choices} {targets} columns={view.columns} disabled={busy || !!preview} apply={applyMerge} />
    {/if}
    <button class="btn btn-sm" type="button" disabled={!view || loadingTargets || busy} onclick={() => void copyMarkdown()}>
      Copy Markdown
    </button>
    <button
      class="btn btn-sm"
      type="button"
      disabled={!view || loadingTargets || view.kind === "text" || busy}
      onclick={exportCsv}
    >
      Export CSV
    </button>
    <button class="btn btn-sm" type="button" disabled={!view || loadingTargets || busy} onclick={saveHtml}>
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
    {#if active?.changes}
      <div class="summary-note">
        <span>Summary and claims predate your edits.</span>
        {#if saved && !showSaved}
          <button class="btn btn-sm" disabled={busy || !!preview} onclick={() => void undoChange()}>Undo last save</button>
        {/if}
        <button class="btn btn-sm" disabled={busy || !!preview} onclick={() => void reask()}>Refresh answer</button>
      </div>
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
                {@const direct = active?.bundle && singleFact(row.citeIds, active.bundle)}
                {@const link = row.work?.manual && targets[row.work.primary]?.merge}
                <tr>
                  {#each view.columns as col (col.key)}
                    {@const value = cellDisplay(row.cells[col.key] ?? null)}
                    {@const field: string = col.key === "date" ? "when" : col.key}
                    {@const id = row.work?.fields[field] ?? direct}
                    {@const target = id ? targets[id] : null}
                    <td class:title-cell={col.key === "title"} class:date-cell={["date", "due", "since"].includes(col.key)}>
                      {#if id && target?.fields.includes(field)}
                        {@const saving = pending[id]?.[field] !== undefined}
                        {#key id}
                          <EditableCell {target} {field} label={col.label} display={value}
                            pending={saving} saved={showSaved && saved?.fields[id]?.[field] !== undefined}
                            disabled={working || !!preview || saving}
                            save={(next) => saveChange(id, { [field]: next })} />
                        {/key}
                      {:else if col.key === "status" && value}
                        <span class="status-tag" class:done={value === "done"} class:blocked={value === "blocked"}>
                          {value.replaceAll("_", " ")}
                        </span>
                      {:else}
                        {value || "—"}
                      {/if}
                      {#if row.work && col.key === (view.columns.some(c => c.key === "title") ? "title" : view.columns[0].key)}
                        <div class="work-label">
                          {#if link}
                            Merged
                            <button disabled={busy || !!preview} onclick={() => void undoMerge(link)}>Undo merge</button>
                          {:else}
                            Task &amp; release
                          {/if}
                        </div>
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
                  {#if row.work}
                    {@const link = row.work.manual && targets[row.work.primary]?.merge}
                    <div class="work-label">
                      {#if link}
                        Merged <button disabled={busy || !!preview} onclick={() => void undoMerge(link)}>Undo merge</button>
                      {:else}
                        Task &amp; release
                      {/if}
                    </div>
                  {/if}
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
  {#if saveError || pendingCount || recentMerge || (saved && showSaved) || (working && !merging && !interpreting && active?.answer)}
    <div class="save-notice" class:failed={!!saveError} role="status" aria-live="polite">
      {#if saveError}
        <span>{saveError}</span>
        <button disabled={busy} onclick={() => { saveError = ""; void reask(); }}>Refresh</button>
        <button aria-label="Dismiss error" onclick={() => saveError = ""}>×</button>
      {:else if pendingCount || working}
        <span class="spinner" aria-hidden="true"></span>
        {#if pendingCount}
          Saving {pendingCount} {pendingCount === 1 ? "change" : "changes"}…
          {#if countChanges(queued)}<span>· {countChanges(queued)} queued</span>{/if}
        {:else}
          {undoing ? "Undoing changes…" : interpreting ? "Reading message…" : "Refreshing answer…"}
        {/if}
      {:else if recentMerge}
        {@const link = recentMerge}
        Rows merged · Both sources kept
        <button disabled={!!preview} onclick={() => void undoMerge(link)}>Undo</button>
        <button aria-label="Dismiss merge notice" onclick={() => recentMerge = null}>×</button>
      {:else if saved}
        {@const count = countChanges(saved.fields)}
        <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <path d="m3 10 4 4 10-10" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
        {count} {count === 1 ? "change" : "changes"} saved
        <button disabled={!!preview} onclick={() => void undoChange()}>Undo</button>
        <button aria-label="Dismiss saved changes" onclick={() => showSaved = false}>×</button>
      {/if}
    </div>
  {/if}
</main>

<style>
  .work-label { margin-top: 4px; display: flex; flex-wrap: wrap; align-items: center; gap: 8px; color: var(--muted); font-size: 12px; font-weight: 400; }
  .work-label button { border: 0; background: transparent; padding: 0; font: inherit; color: var(--accent-ink); text-decoration: underline; cursor: pointer; }
  .work-label button:disabled { cursor: default; opacity: .55; }
  .summary-note { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; color: var(--muted); font-size: 13px; }
  .save-notice {
    position: sticky; bottom: 0; z-index: 2; align-self: center;
    display: flex; align-items: center; gap: 10px; max-width: 100%; overflow-wrap: anywhere;
    padding: 8px 14px; min-height: 44px; border-radius: 12px; box-shadow: 0 4px 16px #10251f26;
    background: var(--primary); color: white; font-size: 13px; font-weight: 500;
  }
  .save-notice.failed { background: var(--danger-fill); }
  .save-notice button { background: transparent; color: inherit; border: 0; border-left: 1px solid #ffffff55; padding: 5px 4px 5px 12px; font-weight: 600; cursor: pointer; }
  .save-notice button:disabled { opacity: .55; cursor: default; }
  .save-notice button:enabled:hover { text-decoration: underline; }
  .spinner { width: 15px; height: 15px; border: 2px solid #ffffff66; border-top-color: white; border-radius: 50%; }
  @media (prefers-reduced-motion: no-preference) {
    .spinner { animation: spin .8s linear infinite; }
  }
  @keyframes spin { to { transform: rotate(360deg); } }
  .chat-notices { display: grid; gap: 10px; overflow: auto; max-height: 50%; overflow-wrap: anywhere; }
  .edit-preview { display: grid; gap: 10px; }
  .edit-preview span { display: inline-block; min-width: 66px; text-transform: capitalize; }
  .edit-preview b { color: var(--accent-ink); }
</style>
