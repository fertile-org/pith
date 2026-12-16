<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { open } from "@tauri-apps/plugin-dialog";
  import Capture from "./lib/Capture.svelte";
  import Ask from "./lib/Ask.svelte";
  import Questions from "./lib/Questions.svelte";
  import Changes from "./lib/Changes.svelte";
  import Library from "./lib/Library.svelte";
  import Settings from "./lib/Settings.svelte";
  import {
    captureShow,
    configGet,
    kbInit,
    kbOpen,
    splitAliases,
    status as fetchStatus,
    type Status,
  } from "./lib/commands";

  const isCapture = getCurrentWindow().label === "capture";

  const NAV = [
    ["ask", "Ask"],
    ["questions", "Questions"],
    ["changes", "Changes"],
    ["library", "Library"],
    ["settings", "Settings"],
  ] as const;

  type Route = (typeof NAV)[number][0];

  let gate = $state(true);
  let folder = $state("");
  let owner = $state("");
  let aliases = $state("");
  let error = $state("");
  let busy = $state(false);
  let kbPath = $state("");
  let route = $state<Route>("ask");
  let libraryNoteId = $state<string | null>(null);
  let hotkeyError = $state("");
  let chip = $state<Status>({
    queue_len: 0,
    failed_count: 0,
    open_questions: 0,
    connector: "not_found",
    worker_running: false,
    worker_error: null,
  });

  function applyHash() {
    const raw = location.hash.replace(/^#/, "");
    const q = raw.indexOf("?");
    const path = (q >= 0 ? raw.slice(0, q) : raw) || "ask";
    const params = new URLSearchParams(q >= 0 ? raw.slice(q + 1) : "");
    route = NAV.some((item) => item[0] === path) ? (path as Route) : "ask";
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
    }
  }

  async function pickFolder() {
    const picked = await open({
      directory: true,
      multiple: false,
      title: "Knowledge base folder",
    });
    if (typeof picked === "string") {
      folder = picked;
      error = "";
    }
  }

  async function submit() {
    error = "";
    if (!folder) {
      error = "Choose a folder.";
      return;
    }
    busy = true;
    try {
      try {
        const info = await kbOpen(folder);
        await enter(info.root);
        return;
      } catch (err) {
        const text = message(err);
        if (!text.includes("not a knowledge base")) throw err;
      }
      if (!owner.trim()) {
        error = "Owner name is required for a new folder.";
        return;
      }
      const info = await kbInit(folder, owner.trim(), splitAliases(aliases));
      await enter(info.root);
    } catch (err) {
      error = message(err);
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    if (isCapture) return;
    let stop: UnlistenFn | undefined;
    let stopHotkey: UnlistenFn | undefined;
    let dead = false;
    void listen<Status>("status", (event) => {
      chip = event.payload;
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
{:else}
  <div class="app">
    {#if hotkeyError}
      <div class="banner" role="status">
        <span>{hotkeyError}</span>
        <button class="btn btn-sm" type="button" onclick={() => (hotkeyError = "")}>Dismiss</button>
      </div>
    {/if}
    {#if gate}
      <header class="topbar">
        <span class="brand"><img src="/logo.png" alt="" width="24" height="24" /><b>Pith</b></span>
        <span class="spacer"></span>
        <button class="btn btn-sm" type="button" onclick={() => void captureShow()}>Capture</button>
      </header>
      <main class="main">
        <form
          class="gate"
          onsubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          <h1>Set up your knowledge base</h1>
          <label>
            Folder
            <input class="field" readonly value={folder} />
          </label>
          <button class="btn" type="button" onclick={() => void pickFolder()} disabled={busy}>
            Choose folder
          </button>
          <label>
            Owner
            <input class="field" bind:value={owner} autocomplete="name" />
          </label>
          <p class="muted">Required for a new folder. Ignored if this folder is already a knowledge base.</p>
          <label>
            Aliases
            <textarea class="field" rows="3" bind:value={aliases}></textarea>
          </label>
          <p class="muted">Comma or newline separated.</p>
          {#if error}
            <p class="form-error" role="alert">{error}</p>
          {/if}
          <button class="btn btn-primary" type="submit" disabled={busy}>Continue</button>
        </form>
      </main>
    {:else}
      <header class="topbar">
        <span class="brand"><img src="/logo.png" alt="" width="24" height="24" /><b>Pith</b></span>
        <span class="mono muted">{kbPath}</span>
        <span class="spacer"></span>
        {#if chip.worker_error}
          <span class="muted">{chip.worker_error}</span>
        {/if}
        <span class="chip {chip.failed_count > 0 ? 'chip-warn' : 'chip-ok'}">
          Filing: {chip.queue_len} queued
        </span>
        <button class="btn btn-sm" type="button" onclick={() => void captureShow()}>Capture</button>
      </header>
      <div class="body {route === 'ask' ? 'body-ask' : ''}">
        <nav class="sidenav" aria-label="Main">
          {#each NAV as [id, label] (id)}
            <a href={"#" + id} aria-current={route === id ? "page" : undefined}>
              {label}
              {#if id === "questions" && chip.open_questions > 0}
                <span class="chip chip-warn">{chip.open_questions}</span>
              {/if}
            </a>
          {/each}
        </nav>
        {#if route === "ask"}
          <Ask connector={chip.connector} />
        {:else if route === "questions"}
          <Questions />
        {:else if route === "changes"}
          <Changes />
        {:else if route === "library"}
          <Library focusNoteId={libraryNoteId} />
        {:else}
          <Settings onKbPath={(path) => (kbPath = path)} />
        {/if}
      </div>
    {/if}
  </div>
{/if}
