<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { open } from "@tauri-apps/plugin-dialog";
  import Capture from "./lib/Capture.svelte";
  import Ask from "./lib/Ask.svelte";
  import Questions from "./lib/Questions.svelte";
  import Changes from "./lib/Changes.svelte";
  import Memory from "./lib/Memory.svelte";
  import Library from "./lib/Library.svelte";
  import Settings from "./lib/Settings.svelte";
  import UpdateBanner from "./lib/UpdateBanner.svelte";
  import ConnectorHelp from "./lib/ConnectorHelp.svelte";
  import {
    captureShow,
    hotkeyStatus,
    configGet,
    configSave,
    connectorsList,
    kbInit,
    kbOpen,
    splitAliases,
    status as fetchStatus,
    type ConnectorInfo,
    type KbInfo,
    type Status,
  } from "./lib/commands";
  import { READINESS_LABEL, chipView, readinessTone, usable } from "./lib/connectorsView";

  const isCapture = getCurrentWindow().label === "capture";

  const NAV = [
    { id: "ask", label: "Ask", icon: "M5 3.5h10A2.5 2.5 0 0 1 17.5 6v6a2.5 2.5 0 0 1-2.5 2.5H9L4 18v-3.7A2.5 2.5 0 0 1 2.5 12V6A2.5 2.5 0 0 1 5 3.5ZM6 8h8m-8 3h5" },
    { id: "questions", label: "Questions", icon: "M17.75 10a7.75 7.75 0 1 1-15.5 0 7.75 7.75 0 1 1 15.5 0ZM7.8 7.7a2.25 2.25 0 1 1 3.7 1.75c-.9.7-1.5 1-1.5 2.05m0 2.5v.1" },
    { id: "changes", label: "Changes", icon: "M2.5 3.5v4h4M2.8 7.4a7.5 7.5 0 1 1 .2 5.6M10 6v4l3 2" },
    { id: "memory", label: "Memory", icon: "M4 3h12v14H4zM7 7h6m-6 3h6m-6 3h4" },
    { id: "library", label: "Library", icon: "M3 3v14M7 3v14M10.5 4l3.8-1 3.4 13-3.8 1z" },
    { id: "settings", label: "Settings", icon: "M2.5 6h3m4 0h8m-15 8h8m4 0h3M9.5 6a2 2 0 1 1-4 0 2 2 0 1 1 4 0Zm5 8a2 2 0 1 1-4 0 2 2 0 1 1 4 0Z" },
  ] as const;

  type Route = (typeof NAV)[number]["id"];

  let booting = $state(true);
  let gate = $state(true);
  let folder = $state("");
  let owner = $state("");
  let aliases = $state("");
  let error = $state("");
  let busy = $state(false);
  let step = $state<1 | 2>(1);
  let connectors = $state<ConnectorInfo[]>([]);
  let connectorId = $state("");
  let checking = $state(false);
  const picked = $derived(connectors.find((c) => c.id === connectorId) ?? null);
  let revision = $state(0);
  let listCount = $state<number | null>(null);
  let kbPath = $state("");
  let route = $state<Route>("ask");
  let libraryNoteId = $state<string | null>(null);
  let hotkeyError = $state("");
  let chip = $state<Status>({
    queue_len: 0,
    failed_count: 0,
    open_questions: 0,
    connector: "not_found",
    connector_name: "",
    worker_running: false,
    worker_error: null,
  });

  const questionCount = $derived(route === "questions" && listCount !== null ? listCount : chip.open_questions);

  function applyHash() {
    const raw = location.hash.replace(/^#/, "");
    const q = raw.indexOf("?");
    const path = (q >= 0 ? raw.slice(0, q) : raw) || "ask";
    const params = new URLSearchParams(q >= 0 ? raw.slice(q + 1) : "");
    route = NAV.some((item) => item.id === path) ? (path as Route) : "ask";
    listCount = null;
    libraryNoteId = route === "library" ? params.get("note") : null;
  }

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  async function enter(root: string) {
    kbPath = root;
    gate = false;
    location.hash = "#ask";
    route = "ask";
    chip = await fetchStatus();
  }

  async function boot() {
    try {
      const cfg = await configGet();
      if (!cfg.kb_path) return;
      const info = await kbOpen(cfg.kb_path);
      await enter(info.root);
    } catch (err) {
      error = message(err);
    } finally {
      booting = false;
    }
  }

  async function pickFolder() {
    const chosen = await open({
      directory: true,
      multiple: false,
      title: "Knowledge base folder",
    });
    if (typeof chosen === "string") {
      folder = chosen;
      error = "";
    }
  }

  async function loadConnectors() {
    checking = true;
    try {
      connectors = await connectorsList();
    } catch (err) {
      error = message(err);
    } finally {
      checking = false;
    }
  }

  /** Step 1 -> 2. Writes nothing; the KB and the model are saved together on Open Pith. */
  async function toModelStep() {
    error = "";
    if (!folder) {
      error = "Choose a folder.";
      return;
    }
    step = 2;
    if (!connectorId) {
      try {
        connectorId = (await configGet()).provider.id;
      } catch (err) {
        error = message(err);
      }
    }
    await loadConnectors();
  }

  function backToFolder() {
    error = "";
    step = 1;
  }

  /** Opens (or creates) the KB, then saves the chosen connector. Nothing is saved if the KB fails. */
  async function submit() {
    error = "";
    if (!picked || !usable(picked)) return;
    busy = true;
    try {
      let info: KbInfo;
      try {
        info = await kbOpen(folder);
      } catch (err) {
        const text = message(err);
        if (!text.includes("not a knowledge base")) throw err;
        if (!owner.trim()) {
          step = 1;
          error = "Owner name is required for a new folder.";
          return;
        }
        info = await kbInit(folder, owner.trim(), splitAliases(aliases));
      }
      const cfg = await configGet();
      // A model name belongs to one connector; keep it only when the connector is unchanged.
      const model = cfg.provider.id === picked.id ? cfg.provider.model : undefined;
      await configSave({
        ...cfg,
        provider: { kind: "connector", id: picked.id, ...(model ? { model } : {}) },
      });
      await enter(info.root);
    } catch (err) {
      error = message(err);
    } finally {
      busy = false;
    }
  }

  const view = $derived(gate ? null : chipView(chip));

  onMount(() => {
    if (isCapture) return;
    let stop: UnlistenFn | undefined;
    let stopHotkey: UnlistenFn | undefined;
    let dead = false;
    void listen<Status>("status", (event) => {
      chip = event.payload;
      revision++;
    }).then((unlisten) => {
      if (dead) unlisten();
      else stop = unlisten;
    });
    void listen<string>("hotkey-error", (event) => {
      hotkeyError = event.payload;
    }).then((unlisten) => {
      if (dead) unlisten();
      else stopHotkey = unlisten;
    });
    const onHash = () => {
      if (!gate) applyHash();
    };
    window.addEventListener("hashchange", onHash);
    void hotkeyStatus().then(status => {
      if (status.issue) hotkeyError = status.issue;
    }).catch((err) => (hotkeyError = message(err)));
    void boot();
    return () => {
      dead = true;
      stop?.();
      stopHotkey?.();
      window.removeEventListener("hashchange", onHash);
    };
  });
</script>

{#if isCapture}
  <Capture />
{:else if booting}
  <main class="splash">
    <img src="/logo.png" alt="" width="64" height="64" />
    <h1>Pith</h1>
    <p class="muted" role="status">Opening your knowledge base…</p>
    <div class="startup-track" aria-hidden="true"></div>
  </main>
{:else}
  <div class="app">
    {#if hotkeyError}
      <div class="banner" role="status">
        <span>{hotkeyError}</span>
        <button class="btn btn-sm" type="button" onclick={() => (hotkeyError = "")}>Dismiss</button>
      </div>
    {/if}
    {#if !gate}
      <UpdateBanner />
    {/if}
    {#if gate}
      <header class="topbar">
        <span class="brand"><img src="/logo.png" alt="" width="24" height="24" /><b>Pith</b></span>
        <span class="spacer"></span>
        <button class="btn btn-sm" type="button" onclick={() => void captureShow()}>Capture</button>
      </header>
      <main class="setup">
        <div class="card setup-card">
          <div class="steps" aria-label="Setup progress">
            <span class:on={step === 1} aria-current={step === 1 ? "step" : undefined}>1 Knowledge base</span>
            <span aria-hidden="true">›</span>
            <span class:on={step === 2} aria-current={step === 2 ? "step" : undefined}>2 Model</span>
          </div>
          {#if step === 1}
            <h1>Set up your knowledge base</h1>
            <form
              class="setup-form"
              onsubmit={(event) => {
                event.preventDefault();
                void toModelStep();
              }}
            >
              <label class="lbl">
                Knowledge base folder
                <span class="picker">
                  <input class="field mono" readonly value={folder} placeholder="No folder chosen" />
                  <button class="btn" type="button" onclick={() => void pickFolder()}>Choose…</button>
                </span>
                <span class="hint">
                  Pick an empty folder to start a new knowledge base, or an existing one to open it.
                </span>
              </label>
              <label class="lbl">
                Owner
                <input class="field" bind:value={owner} autocomplete="name" />
                <span class="hint">
                  Required for a new folder. Ignored if this folder is already a knowledge base.
                </span>
              </label>
              <label class="lbl">
                Aliases <span class="hint">optional</span>
                <textarea class="field" rows="2" bind:value={aliases}></textarea>
                <span class="hint">Comma or newline separated.</span>
              </label>
              {#if error}
                <p class="form-error" role="alert">{error}</p>
              {/if}
              <div class="setup-actions end">
                <button class="btn btn-primary" type="submit">Continue</button>
              </div>
            </form>
          {:else}
            <h1>Choose how Pith thinks</h1>
            <p class="muted">
              Pith uses an AI coding CLI already on this computer to file notes and answer questions.
            </p>
            {#if connectors.length === 0}
              <p class="muted">{checking ? "Checking installed CLIs…" : "No connectors found."}</p>
            {:else}
              <div class="card conn-list" role="radiogroup" aria-label="Model connector">
                {#each connectors as c (c.id)}
                  <label class="conn-row radio-row" class:sel={c.id === connectorId}>
                    <input
                      type="radio"
                      name="connector"
                      value={c.id}
                      checked={c.id === connectorId}
                      disabled={busy}
                      onchange={() => (connectorId = c.id)}
                    />
                    <b>{c.display_name}</b>
                    <span class="conn-state tone-{readinessTone(c.readiness)}">{READINESS_LABEL[c.readiness]}</span>
                  </label>
                {/each}
              </div>
            {/if}
            {#if picked}
              <ConnectorHelp c={picked} />
            {/if}
            {#if error}
              <p class="form-error" role="alert">{error}</p>
            {/if}
            <div class="setup-actions">
              <button class="btn" type="button" disabled={busy} onclick={backToFolder}>Back</button>
              <button class="btn" type="button" disabled={busy || checking} onclick={() => void loadConnectors()}>
                {checking ? "Checking…" : "Check again"}
              </button>
              <button
                class="btn btn-primary"
                type="button"
                disabled={busy || !picked || !usable(picked)}
                onclick={() => void submit()}
              >
                {busy ? "Opening…" : "Open Pith"}
              </button>
            </div>
          {/if}
        </div>
      </main>
    {:else}
      <header class="topbar">
        <span class="brand"><img src="/logo.png" alt="" width="24" height="24" /><b>Pith</b></span>
        <span class="mono muted kbpath">{kbPath}</span>
        <span class="spacer"></span>
        {#if view}
          {#if view.href}
            <a class="chip chip-{view.tone}" href={view.href} title={view.title ?? undefined}>
              <span class="dot"></span>{view.text}
            </a>
          {:else}
            <span class="chip chip-{view.tone}"><span class="dot"></span>{view.text}</span>
          {/if}
        {/if}
        <span class="chip {chip.failed_count > 0 ? 'chip-warn' : 'chip-ok'}">
          Filing: {chip.queue_len} queued
        </span>
        <button class="btn btn-sm" type="button" onclick={() => void captureShow()}>Capture</button>
      </header>
      <div class="body {route === 'ask' ? 'body-ask' : ''}">
        <nav class="sidenav" aria-label="Main">
          {#each NAV as { id, label, icon } (id)}
            <a href={"#" + id} title={label} aria-current={route === id ? "page" : undefined}>
              <svg width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor"
                stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d={icon} />
              </svg>
              <span class="nav-label">{label}</span>
              {#if id === "questions" && questionCount > 0}
                <span class="chip chip-warn" title={String(questionCount)}>
                  {questionCount > 99 ? "99+" : questionCount}
                </span>
              {/if}
            </a>
          {/each}
        </nav>
        {#key kbPath}
          <div style:display={route === "ask" ? "contents" : "none"}>
            <Ask connector={chip.connector} {kbPath} {revision} visible={route === "ask"} />
          </div>
        {/key}
        {#if route === "questions"}
          <Questions {revision} reportCount={(count) => { listCount = count; chip.open_questions = count; }} />
        {:else if route === "changes"}
          <Changes {revision} />
        {:else if route === "memory"}
          <Memory {revision} />
        {:else if route === "library"}
          <Library focusNoteId={libraryNoteId} />
        {:else if route === "settings"}
          <Settings onKbPath={(path) => (kbPath = path)} />
        {/if}
      </div>
    {/if}
  </div>
{/if}
