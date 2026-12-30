<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import {
    configGet,
    restartApp,
    configSave,
    connectorsList,
    connectorModels,
    connectorTest,
    kbOpen,
    ownerAddAliases,
    ownerGet,
    semanticDefer,
    semanticDisable,
    semanticDownload,
    semanticPause,
    semanticRemove,
    semanticRetry,
    semanticStatus,
    splitAliases,
    externalRevoke,
    externalStatus,
    summariesClearCache,
    summariesDisable,
    summariesEnable,
    summariesPause,
    summariesRebuild,
    summariesResume,
    summariesStatus,
    discoveriesDisable,
    discoveriesEnable,
    discoveriesPause,
    discoveriesResume,
    discoveriesSelectProjects,
    discoveriesSetQuiet,
    discoveriesStatus,
    libraryEntities,
    type Config,
    type DiscoveryStatus,
    type EntityLists,
    type ConnectorInfo,
    type OwnerInfo,
    type Provider,
    type SemanticStatus,
    type SummaryControl,
    type ExternalStatus,
  } from "./commands";
  import Appearance from "./Appearance.svelte";
  import Hotkey from "./Hotkey.svelte";
  import Updates from "./Updates.svelte";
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

  type Tab = "connectors" | "kb" | "filing" | "embeddings" | "summaries" | "discoveries" | "external" | "you" | "appearance" | "updates";
  const TABS: [Tab, string][] = [
    ["connectors", "Connectors"],
    ["kb", "Knowledge base"],
    ["filing", "Filing"],
    ["embeddings", "Embeddings"],
    ["summaries", "Summaries"],
    ["discoveries", "Discoveries"],
    ["external", "External access"],
    ["you", "You & hotkey"],
    ["appearance", "Appearance"],
    ["updates", "Updates"],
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
  let captureHotkey = $state("");
  let kbPath = $state("");

  let connectors = $state<ConnectorInfo[]>([]);
  let models = $state<string[]>([]);
  let fetchingModels = $state(false);
  $effect(() => {
    const id = connectorId;
    if (loading || checking || tab !== "connectors") return;
    let stale = false;
    models = [];
    fetchingModels = true;
    void connectorModels(id).then((list) => {
      if (!stale) models = [...new Set(list)];
    }).catch(() => {
      if (!stale) models = [];
    }).finally(() => {
      if (!stale) fetchingModels = false;
    });
    return () => { stale = true; };
  });

  const selected = $derived(connectors.find((c) => c.id === connectorId) ?? null);
  const opened = $derived(connectors.find((c) => c.id === openId) ?? null);
  const counts = $derived(filterCounts(connectors));

  let owner = $state<OwnerInfo | null>(null);
  let aliasDraft = $state("");
  let ownerBusy = $state(false);
  let semantic = $state<SemanticStatus | null>(null);
  let semanticBusy = $state(false);
  let summaries = $state<SummaryControl | null>(null);
  let summariesBusy = $state(false);
  let external = $state<ExternalStatus | null>(null);
  let externalBusy = $state(false);
  let discoveries = $state<DiscoveryStatus | null>(null);
  let discoveriesBusy = $state(false);
  let discoveryProjects = $state<EntityLists | null>(null);
  let quietStart = $state("22:00");
  let quietEnd = $state("08:00");

  function formatBytes(n: number): string {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  }

  async function refreshSemantic() {
    semantic = await semanticStatus();
  }

  async function refreshSummaries() {
    summaries = await summariesStatus();
  }

  async function refreshExternal() {
    external = await externalStatus();
  }

  function minutesToTime(minute: number): string {
    const hour = Math.floor(minute / 60).toString().padStart(2, "0");
    const min = (minute % 60).toString().padStart(2, "0");
    return `${hour}:${min}`;
  }

  function timeToMinutes(value: string): number {
    const [hour, min] = value.split(":").map((part) => Number(part));
    return (hour || 0) * 60 + (min || 0);
  }

  async function refreshDiscoveries() {
    discoveries = await discoveriesStatus();
    quietStart = minutesToTime(discoveries.quiet_start);
    quietEnd = minutesToTime(discoveries.quiet_end);
    try {
      discoveryProjects = await libraryEntities();
    } catch {
      discoveryProjects = { people: [], projects: [], items: [] };
    }
  }

  async function runDiscoveries(action: () => Promise<DiscoveryStatus>) {
    discoveriesBusy = true;
    error = "";
    notice = "";
    try {
      discoveries = await action();
      quietStart = minutesToTime(discoveries.quiet_start);
      quietEnd = minutesToTime(discoveries.quiet_end);
    } catch (err) {
      error = message(err);
      try {
        await refreshDiscoveries();
      } catch {
        /* keep the action error */
      }
    } finally {
      discoveriesBusy = false;
    }
  }

  async function revokeExternal() {
    externalBusy = true;
    error = "";
    try {
      external = await externalRevoke();
    } catch (err) {
      error = message(err);
    } finally {
      externalBusy = false;
    }
  }

  async function runSummaries(action: () => Promise<SummaryControl>) {
    summariesBusy = true;
    error = "";
    notice = "";
    try {
      summaries = await action();
    } catch (err) {
      error = message(err);
      try {
        await refreshSummaries();
      } catch {
        /* keep the action error */
      }
    } finally {
      summariesBusy = false;
    }
  }

  async function runSemantic(action: () => Promise<SemanticStatus>) {
    semanticBusy = true;
    error = "";
    notice = "";
    try {
      semantic = await action();
    } catch (err) {
      error = message(err);
      try {
        await refreshSemantic();
      } catch {
        /* keep the action error */
      }
    } finally {
      semanticBusy = false;
    }
  }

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
      await refreshSemantic();
      try {
        await refreshSummaries();
      } catch {
        summaries = { enabled: false, paused: false, generation: false, pending: 0 };
      }
      try {
        await refreshExternal();
      } catch {
        external = {
          available: false,
          transport_enabled: false,
          binding_available: false,
          feature_enabled: false,
          sessions: [],
          approved_fields: [],
          recipient: null,
        };
      }
      try {
        await refreshDiscoveries();
      } catch {
        discoveries = {
          enabled: false, paused: false, device: "", selected_device: null, epoch: 0,
          quiet_start: 22 * 60, quiet_end: 8 * 60, timezone: "UTC", projects: [],
          pending: 0, shown_today: 0, last_decision: null,
        };
      }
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

    {#if restartNote || kbRestartNote}
      <div class="row">
        <button class="btn btn-sm" type="button" disabled={saving}
          onclick={() => void restartApp().catch((err) => (error = message(err)))}>Restart Pith</button>
      </div>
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
            Connector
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
            <span class="hint">Choose the CLI for Ask and filing. Switching saves immediately.</span>
          </label>
          <label class="conn-model">
            Model
            <select class="field" bind:value={connectorModel} disabled={fetchingModels || saving}>
              <option value="">Connector default</option>
              {#if connectorModel && !models.includes(connectorModel)}
                <option value={connectorModel}>{connectorModel} (saved)</option>
              {/if}
              {#each models as model (model)}
                <option value={model}>{model}</option>
              {/each}
            </select>
            <span class="hint" aria-live="polite">
              {fetchingModels ? "Loading models…" : models.length ? "Use the CLI default or select a model and save." : "No models found. Use the default or try Check again."}
            </span>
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
    {:else if tab === "updates"}
      <Updates />
    {:else if tab === "appearance"}
      <Appearance />
    {:else if tab === "kb"}
      <section id="kb" class="settings-section">
        <div class="card settings-card">
          <div>
            <b>Folder</b>
            <p class="hint">Switch to another knowledge base to see its notes and chats.</p>
            <div class="mono muted">{kbPath || "—"}</div>
          </div>
          <button class="btn" type="button" onclick={() => void changeKb()}>Change</button>
        </div>
      </section>
    {:else if tab === "embeddings"}
      <section id="embeddings" class="settings-section">
        <h2>Local embeddings</h2>
        <p class="muted">
          Search stays lexical until you opt in. Download starts only after you choose Download.
          Nothing is sent to a cloud embedding service.
        </p>
        {#if semantic}
          <div class="card settings-card">
            <div>
              <b>Download size</b>
              <div class="muted">{formatBytes(semantic.download_bytes)}</div>
            </div>
          </div>
          <div class="card settings-card">
            <div>
              <b>License</b>
              <div class="muted">{semantic.license}</div>
            </div>
          </div>
          <div class="card settings-card">
            <div>
              <b>Local storage estimate</b>
              <div class="muted">{formatBytes(semantic.storage_bytes)}</div>
            </div>
          </div>
          <div class="card settings-card">
            <div>
              <b>Provider</b>
              <div class="muted">{semantic.provider}</div>
            </div>
          </div>
          <div class="card settings-card">
            <div>
              <b>Progress</b>
              <div class="muted">
                {formatBytes(semantic.progress_bytes)} / {formatBytes(semantic.progress_total)}
                {#if semantic.downloaded} · verified locally{/if}
                {#if semantic.paused} · paused{/if}
                {#if semantic.deferred} · deferred{/if}
                {#if semantic.disabled} · disabled{/if}
              </div>
              {#if semantic.error}
                <p class="form-error" role="alert">{semantic.error}</p>
              {/if}
            </div>
          </div>
          <div class="row">
            <button class="btn btn-primary" type="button" disabled={semanticBusy || semantic.disabled}
              onclick={() => void runSemantic(semanticDownload)}>Download</button>
            <button class="btn" type="button" disabled={semanticBusy}
              onclick={() => void runSemantic(semanticPause)}>Pause</button>
            <button class="btn" type="button" disabled={semanticBusy || semantic.disabled}
              onclick={() => void runSemantic(semanticRetry)}>Retry</button>
            <button class="btn" type="button" disabled={semanticBusy}
              onclick={() => void runSemantic(semanticDefer)}>Defer</button>
            <button class="btn" type="button" disabled={semanticBusy}
              onclick={() => void runSemantic(semanticDisable)}>Disable</button>
            <button class="btn" type="button" disabled={semanticBusy}
              onclick={() => void runSemantic(semanticRemove)}>Remove</button>
          </div>
        {:else}
          <p class="muted">Loading embedding status…</p>
        {/if}
      </section>
    {:else if tab === "summaries"}
      <section id="summaries" class="settings-section">
        <h2>Evidence-backed summaries</h2>
        <p class="muted">
          Summaries stay off until you enable them. They are disposable local cache, never sources.
          Clearing the cache does not delete notes or facts.
        </p>
        {#if summaries}
          <div class="card settings-card">
            <div>
              <b>Status</b>
              <div class="muted">
                {summaries.enabled ? "Enabled" : "Off"}
                {#if summaries.paused} · paused{/if}
                · {summaries.pending} pending
              </div>
            </div>
          </div>
          <div class="row">
            <button class="btn btn-primary" type="button" disabled={summariesBusy || summaries.enabled}
              onclick={() => void runSummaries(summariesEnable)}>Enable</button>
            <button class="btn" type="button" disabled={summariesBusy || !summaries.enabled || summaries.paused}
              onclick={() => void runSummaries(summariesPause)}>Pause</button>
            <button class="btn" type="button" disabled={summariesBusy || !summaries.enabled || !summaries.paused}
              onclick={() => void runSummaries(summariesResume)}>Resume</button>
            <button class="btn" type="button" disabled={summariesBusy || !summaries.enabled}
              onclick={() => void runSummaries(summariesRebuild)}>Rebuild</button>
            <button class="btn" type="button" disabled={summariesBusy}
              onclick={() => void runSummaries(summariesClearCache)}>Clear local cache</button>
            <button class="btn" type="button" disabled={summariesBusy || !summaries.enabled}
              onclick={() => void runSummaries(summariesDisable)}>Disable</button>
          </div>
        {:else}
          <p class="muted">Loading summary status…</p>
        {/if}
      </section>
    {:else if tab === "discoveries"}
      <section id="discoveries" class="settings-section">
        <h2>In-app follow-ups</h2>
        <p class="muted">
          Discoveries stay off per knowledge base and per device until you opt in.
          The first pilot is in-app only: one selected device, one card per local day,
          and no operating-system notification.
        </p>
        {#if discoveries}
          <div class="card settings-card">
            <div>
              <b>Status</b>
              <div class="muted">
                {discoveries.enabled ? "Enabled on this device" : "Off"}
                {#if discoveries.paused} · paused{/if}
                · {discoveries.pending} queued
                · zone {discoveries.timezone}
              </div>
            </div>
          </div>
          <div class="row">
            <button class="btn btn-primary" type="button" disabled={discoveriesBusy || discoveries.enabled}
              onclick={() => void runDiscoveries(discoveriesEnable)}>Opt in</button>
            <button class="btn" type="button" disabled={discoveriesBusy || !discoveries.enabled || discoveries.paused}
              onclick={() => void runDiscoveries(discoveriesPause)}>Pause</button>
            <button class="btn" type="button" disabled={discoveriesBusy || !discoveries.enabled || !discoveries.paused}
              onclick={() => void runDiscoveries(discoveriesResume)}>Resume</button>
            <button class="btn" type="button" disabled={discoveriesBusy || !discoveries.enabled}
              onclick={() => void runDiscoveries(discoveriesDisable)}>Disable</button>
          </div>
          <label class="lbl">
            Quiet hours start
            <input class="field" type="time" bind:value={quietStart} />
          </label>
          <label class="lbl">
            Quiet hours end
            <input class="field" type="time" bind:value={quietEnd} />
          </label>
          <div class="row">
            <button class="btn" type="button" disabled={discoveriesBusy}
              onclick={() => void runDiscoveries(() => discoveriesSetQuiet(timeToMinutes(quietStart), timeToMinutes(quietEnd)))}>
              Save quiet hours
            </button>
          </div>
          {#if discoveryProjects}
            <fieldset>
              <legend>Owner-selected projects</legend>
              {#each discoveryProjects.projects as project (project.id)}
                <label class="check">
                  <input
                    type="checkbox"
                    checked={discoveries.projects.includes(project.id)}
                    disabled={discoveriesBusy}
                    onchange={(event) => {
                      const checked = (event.currentTarget as HTMLInputElement).checked;
                      const next = checked
                        ? [...discoveries!.projects, project.id]
                        : discoveries!.projects.filter((id) => id !== project.id);
                      void runDiscoveries(() => discoveriesSelectProjects(next));
                    }}
                  />
                  <span>{project.name}</span>
                </label>
              {/each}
            </fieldset>
          {/if}
        {:else}
          <p class="muted">Loading discovery status…</p>
        {/if}
      </section>
    {:else if tab === "external"}
      <section id="external" class="settings-section">
        <h2>External access</h2>
        <p class="muted">
          External reads stay off unless a device-local grant exists. Transport is disabled.
          A client display name is not identity.
        </p>
        {#if !external || !external.available}
          <p class="muted">Unavailable. No grant is active.</p>
        {:else}
          <div class="card settings-card">
            <div>
              <b>Recipient</b>
              <div class="muted">{external.recipient || "—"}</div>
            </div>
          </div>
          <div class="card settings-card">
            <div>
              <b>Approved fields</b>
              <div class="muted">
                {external.approved_fields.length ? external.approved_fields.join(", ") : "—"}
              </div>
            </div>
          </div>
          <div class="card settings-card">
            <div>
              <b>Active sessions</b>
              {#if external.sessions.length === 0}
                <div class="muted">None</div>
              {:else}
                {#each external.sessions as session (session.recipient + session.expires)}
                  <div class="muted">
                    {session.recipient}
                    · fields {session.fields.join(", ")}
                    · expires {session.expires}
                  </div>
                {/each}
              {/if}
            </div>
          </div>
          <div class="row">
            <button class="btn" type="button" disabled={externalBusy} onclick={() => void revokeExternal()}>
              Revoke
            </button>
          </div>
        {/if}
      </section>
    {:else if tab === "filing"}
      <section id="filing" class="settings-section">
        <label>
          Batch window (seconds)
          <input class="field" type="number" min="1" max="86400" bind:value={batchWindow} />
          <span class="hint">How long the oldest note waits before filing starts. A full batch starts sooner.</span>
        </label>
        <label>
          Batch max notes
          <input class="field" type="number" min="1" bind:value={batchMax} />
          <span class="hint">The most notes to file together. Set this to 1 to file each note as it arrives.</span>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={dayFirst} />
          <span>Read dates day first<br /><span class="hint">With this on, 03/04 means 3 April. With it off, it means March 4.</span></span>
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
          <span class="hint">Add nicknames or spellings that refer to you in notes. Separate them with commas or new lines.</span>
        </label>
        <div class="row">
          <button class="btn" type="button" disabled={ownerBusy || !aliasDraft.trim()} onclick={() => void addAliases()}>
            Add aliases
          </button>
        </div>
      </section>

      <Hotkey disabled={saving} onSaved={(value) => { captureHotkey = value; notice = ""; }} />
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
