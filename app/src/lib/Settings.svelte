<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import {
    configGet,
    configSave,
    connectorsList,
    connectorTest,
    kbOpen,
    ownerAddAliases,
    ownerGet,
    splitAliases,
    type Config,
    type ConnectorInfo,
    type OwnerInfo,
    type Provider,
  } from "./commands";
  import ConnectorHelp from "./ConnectorHelp.svelte";
  import {
    READINESS_LABEL,
    filterCounts,
    matchesFilter,
    readinessTone,
    usable,
    type ConnectorFilter,
  } from "./connectorsView";

  type Props = {
    onKbPath: (path: string) => void;
  };
  let { onKbPath }: Props = $props();

  type Tab = "connectors" | "kb" | "filing" | "you";
  const TABS: [Tab, string][] = [
    ["connectors", "Connectors"],
    ["kb", "Knowledge base"],
    ["filing", "Filing"],
    ["you", "You & hotkey"],
  ];
  const FILTERS: [ConnectorFilter, string][] = [
    ["all", "All"],
    ["ready", "Ready"],
    ["attention", "Needs attention"],
  ];

  let tab = $state<Tab>("connectors");
  let filter = $state<ConnectorFilter>("all");
  let openId = $state<string | null>(null);
  let checking = $state(false);
  let testing = $state(false);
  let testResult = $state<{ id: string; ok: boolean; text: string } | null>(null);

  let loading = $state(true);
  let saving = $state(false);
  let error = $state("");
  let notice = $state("");
  let restartNote = $state("");
  let kbRestartNote = $state("");

  let connectorId = $state("claude-code");
  let connectorModel = $state("");
  let batchWindow = $state(120);
  let batchMax = $state(10);
  let dayFirst = $state(true);
  let bundleBudget = $state(30_000);
  let captureHotkey = $state("Ctrl+Alt+Space");
  let kbPath = $state("");

  let connectors = $state<ConnectorInfo[]>([]);
  const selected = $derived(connectors.find((c) => c.id === connectorId) ?? null);
  const opened = $derived(connectors.find((c) => c.id === openId) ?? null);
  const counts = $derived(filterCounts(connectors));

  let owner = $state<OwnerInfo | null>(null);
  let aliasDraft = $state("");
  let ownerBusy = $state(false);

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  function buildProvider(): Provider {
    const model = connectorModel.trim();
    return { kind: "connector", id: connectorId, ...(model ? { model } : {}) };
  }

  function buildConfig(): Config {
    return {
      kb_path: kbPath || null,
      provider: buildProvider(),
      batch_window_secs: Number(batchWindow),
      batch_max: Number(batchMax),
      day_first: dayFirst,
      bundle_budget_tokens: bundleBudget,
      capture_hotkey: captureHotkey.trim(),
    };
  }

  function applyConfig(cfg: Config) {
    kbPath = cfg.kb_path ?? "";
    batchWindow = cfg.batch_window_secs;
    batchMax = cfg.batch_max;
    dayFirst = cfg.day_first;
    bundleBudget = cfg.bundle_budget_tokens;
    captureHotkey = cfg.capture_hotkey;
    connectorId = cfg.provider.id;
    connectorModel = cfg.provider.model ?? "";
  }

  async function refreshStatus() {
    checking = true;
    try {
      connectors = await connectorsList();
    } finally {
      checking = false;
    }
  }

  async function load() {
    loading = true;
    error = "";
    try {
      const cfg = await configGet();
      applyConfig(cfg);
      owner = await ownerGet();
    } catch (err) {
      error = message(err);
    } finally {
      loading = false;
    }
    // Probing nine CLIs can take seconds; do not hold the page for it.
    try {
      await refreshStatus();
    } catch (err) {
      error = message(err);
    }
  }

  async function saveSettings(opts?: { providerOrBatch?: boolean }) {
    saving = true;
    error = "";
    notice = "";
    try {
      await configSave(buildConfig());
      notice = "Settings saved.";
      if (opts?.providerOrBatch) {
        restartNote =
          "Filing still uses the provider and batch settings from when Pith started. Quit and reopen for filing to pick up these changes. Ask uses the new settings on the next question.";
      }
      await refreshStatus();
    } catch (err) {
      error = message(err);
    } finally {
      saving = false;
    }
  }

  /** Switch the connector Pith uses and save right away. */
  async function useConnector(id: string) {
    if (id === connectorId) return;
    connectorId = id;
    // A model name belongs to one connector; do not carry it to another.
    connectorModel = "";
    await saveSettings({ providerOrBatch: true });
  }

  async function recheck() {
    error = "";
    try {
      await refreshStatus();
    } catch (err) {
      error = message(err);
    }
  }

  /** One real prompt on the user's plan. Explicit click only; one at a time. */
  async function testConnector(c: ConnectorInfo) {
    if (testing) return;
    testing = true;
    testResult = null;
    try {
      // The Model field belongs to the connector in use, not to every row.
      const model = c.id === connectorId ? connectorModel : undefined;
      testResult = { id: c.id, ok: true, text: await connectorTest(c.id, model) };
    } catch (err) {
      testResult = { id: c.id, ok: false, text: message(err) };
    } finally {
      testing = false;
    }
  }

  function closeDrawer() {
    openId = null;
    testResult = null;
  }

  async function changeKb() {
    error = "";
    const picked = await open({
      directory: true,
      multiple: false,
      title: "Knowledge base folder",
    });
    if (typeof picked !== "string") return;
    try {
      let info;
      try {
        info = await kbOpen(picked);
      } catch (err) {
        const text = message(err);
        if (!text.includes("not a knowledge base")) throw err;
        error =
          "That folder is not a knowledge base yet. Open it from the startup screen (owner name is required to create one), or pick an existing KB.";
        return;
      }
      kbPath = info.root;
      onKbPath(info.root);
      owner = await ownerGet();
      kbRestartNote =
        "Ask and Library use this folder now. Filing still runs against the previous folder until you quit and reopen Pith.";
      notice = "Knowledge base folder updated.";
    } catch (err) {
      error = message(err);
    }
  }

  async function addAliases() {
    ownerBusy = true;
    error = "";
    notice = "";
    try {
      owner = await ownerAddAliases(splitAliases(aliasDraft));
      aliasDraft = "";
      notice = "Aliases saved.";
    } catch (err) {
      error = message(err);
    } finally {
      ownerBusy = false;
    }
  }

  onMount(() => {
    void load();
  });
</script>

<main class="main settings">
  <h1>Settings</h1>

  {#if loading}
    <p class="muted">Loading settings…</p>
  {:else}
    {#if error}
      <p class="form-error" role="alert">{error}</p>
    {/if}
    {#if notice}
      <p class="settings-ok" role="status">{notice}</p>
    {/if}
    {#if restartNote}
      <div class="help" role="status">{restartNote}</div>
    {/if}
    {#if kbRestartNote}
      <div class="help" role="status">{kbRestartNote}</div>
    {/if}

    <div class="tabs" role="tablist" aria-label="Settings sections">
      {#each TABS as [id, label] (id)}
        <button
          type="button"
          role="tab"
          aria-selected={tab === id}
          onclick={() => (tab = id)}
        >
          {label}
        </button>
      {/each}
    </div>

    {#if tab === "connectors"}
      <section id="provider" class="settings-section">
        <div class="card settings-card conn-use">
          <label class="conn-pick">
            Pith uses
            <select
              class="field"
              value={connectorId}
              disabled={saving || connectors.length === 0}
              onchange={(e) => void useConnector(e.currentTarget.value)}
            >
              {#each connectors as c (c.id)}
                <option value={c.id}>{c.display_name} — {READINESS_LABEL[c.readiness]}</option>
              {:else}
                <option value={connectorId}>{connectorId}</option>
              {/each}
            </select>
          </label>
          <label class="conn-model">
            Model <span class="muted">(optional)</span>
            <input class="field" bind:value={connectorModel} placeholder="Connector default" />
          </label>
          <button
            class="btn btn-primary"
            type="button"
            disabled={saving}
            onclick={() => void saveSettings({ providerOrBatch: true })}
          >
            Save
          </button>
          <p class="hint conn-note">
            Ask picks this up on the next question. Filing picks it up after you restart Pith.
          </p>
        </div>

        {#if selected}
          <ConnectorHelp c={selected} />
        {/if}

        <div class="row" role="group" aria-label="Filter connectors">
          {#each FILTERS as [id, label] (id)}
            <button class="pill" type="button" aria-pressed={filter === id} onclick={() => (filter = id)}>
              {label}
              {counts[id]}
            </button>
          {/each}
          <button class="btn btn-sm" type="button" disabled={checking} onclick={() => void recheck()}>
            {checking ? "Checking…" : "Check again"}
          </button>
        </div>

        {#if connectors.length === 0}
          <p class="muted">{checking ? "Checking installed CLIs…" : "No connectors found."}</p>
        {:else}
          <ul class="card conn-list">
            {#each connectors.filter((c) => matchesFilter(c, filter)) as c (c.id)}
              <li class="conn-row" class:sel={c.id === connectorId}>
                <button
                  class="conn-open"
                  type="button"
                  onclick={() => {
                    openId = c.id;
                    testResult = null;
                  }}
                >
                  <span class="conn-text">
                    <b>{c.display_name}</b>
                    <span class="mono muted conn-id">{c.id}</span>
                    <span class="conn-state tone-{readinessTone(c.readiness)}">
                      {READINESS_LABEL[c.readiness]}{c.version ? ` · ${c.version}` : ""}
                    </span>
                  </span>
                  {#if c.id === connectorId}
                    <span class="hint">In use</span>
                  {/if}
                </button>
                <button
                  class="switch"
                  type="button"
                  role="switch"
                  aria-checked={c.id === connectorId}
                  aria-label="Use {c.display_name}"
                  disabled={saving || c.id === connectorId}
                  onclick={() => void useConnector(c.id)}
                ></button>
              </li>
            {/each}
          </ul>
          <p class="hint">
            The switch marks the connector Pith uses. Pith runs one at a time, so turning another on moves it.
          </p>
        {/if}
      </section>
    {:else if tab === "kb"}
      <section id="kb" class="settings-section">
        <div class="card settings-card">
          <div>
            <b>Folder</b>
            <div class="mono muted">{kbPath || "—"}</div>
          </div>
          <button class="btn" type="button" onclick={() => void changeKb()}>Change</button>
        </div>
      </section>
    {:else if tab === "filing"}
      <section id="filing" class="settings-section">
        <label>
          Batch window (seconds)
          <input class="field" type="number" min="1" max="86400" bind:value={batchWindow} />
        </label>
        <label>
          Batch max notes
          <input class="field" type="number" min="1" bind:value={batchMax} />
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={dayFirst} />
          Day-first dates (DD/MM vs MM/DD)
        </label>
        <div class="row">
          <button
            class="btn btn-primary"
            type="button"
            disabled={saving}
            onclick={() => void saveSettings({ providerOrBatch: true })}
          >
            Save filing
          </button>
        </div>
      </section>
    {:else}
      <section id="owner" class="settings-section">
        <h2>Owner</h2>
        <p class="muted">Name was set when the KB was created and cannot be renamed here.</p>
        {#if owner}
          <div class="card settings-card">
            <div>
              <b>{owner.name}</b>
              <div class="muted">
                {#if owner.aliases.length}
                  Aliases: {owner.aliases.join(", ")}
                {:else}
                  No extra aliases yet.
                {/if}
              </div>
            </div>
          </div>
        {/if}
        <label>
          Add aliases
          <textarea class="field" rows="2" bind:value={aliasDraft} placeholder="Comma or newline separated"></textarea>
        </label>
        <div class="row">
          <button class="btn" type="button" disabled={ownerBusy || !aliasDraft.trim()} onclick={() => void addAliases()}>
            Add aliases
          </button>
        </div>
      </section>

      <section id="hotkey" class="settings-section">
        <h2>Capture hotkey</h2>
        <p class="muted">
          Accelerator form for the global shortcut (for example <span class="mono">Ctrl+Alt+Space</span>).
          Tray Capture still works if registration fails.
        </p>
        <label>
          Hotkey
          <input class="field" bind:value={captureHotkey} />
        </label>
        <div class="row">
          <button class="btn btn-primary" type="button" disabled={saving} onclick={() => void saveSettings()}>
            Save hotkey
          </button>
        </div>
      </section>
    {/if}
  {/if}
</main>

{#if opened}
  <div class="scrim" role="presentation" onclick={closeDrawer}></div>
  <div class="drawer" role="dialog" aria-modal="true" aria-label={opened.display_name}>
    <div class="drawer-head">
      <b>{opened.display_name}</b>
      <button class="btn btn-sm" type="button" aria-label="Close" onclick={closeDrawer}>Close</button>
    </div>
    <div class="drawer-body">
      <dl class="dl">
        <div>
          <dt>CLI</dt>
          <dd>
            <span class="tone-{readinessTone(opened.readiness)}">{READINESS_LABEL[opened.readiness]}</span>
            {#if opened.binary_path}
              <span class="mono conn-path">{opened.binary_path}</span>
            {/if}
          </dd>
        </div>
        {#if opened.version}
          <div>
            <dt>Version</dt>
            <dd class="mono">{opened.version}</dd>
          </div>
        {/if}
        <div>
          <dt>Id</dt>
          <dd class="mono">{opened.id}</dd>
        </div>
      </dl>
      <ConnectorHelp c={opened} />
      <div class="row">
        <button class="btn btn-sm" type="button" disabled={checking} onclick={() => void recheck()}>
          {checking ? "Checking…" : "Check again"}
        </button>
        <button
          class="btn btn-sm"
          type="button"
          disabled={testing || !usable(opened)}
          onclick={() => void testConnector(opened)}
        >
          {testing ? "Testing…" : "Test connection"}
        </button>
        {#if opened.id !== connectorId}
          <button
            class="btn btn-sm btn-primary"
            type="button"
            disabled={saving || !usable(opened)}
            onclick={() => void useConnector(opened.id)}
          >
            Use for Pith
          </button>
        {/if}
      </div>
      <p class="hint">Sends one tiny prompt using your plan.</p>
      {#if testResult && testResult.id === opened.id}
        <p class={testResult.ok ? "settings-ok" : "form-error"} role="status">
          {testResult.ok ? testResult.text : `Test failed: ${testResult.text}`}
        </p>
      {/if}
    </div>
  </div>
{/if}
