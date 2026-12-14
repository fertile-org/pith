<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import {
    apiKeyClear,
    apiKeyPresent,
    apiKeySet,
    configGet,
    configSave,
    connectorStatus,
    kbOpen,
    ownerAddAliases,
    ownerGet,
    splitAliases,
    type Config,
    type ConnectorDetail,
    type OwnerInfo,
    type Provider,
  } from "./commands";

  type Props = {
    onKbPath: (path: string) => void;
  };
  let { onKbPath }: Props = $props();

  const DEFAULT_ANTHROPIC_MODEL = "claude-sonnet-4-20250514";

  let loading = $state(true);
  let saving = $state(false);
  let error = $state("");
  let notice = $state("");
  let restartNote = $state("");
  let kbRestartNote = $state("");

  let providerKind = $state<"connector" | "anthropic">("connector");
  let connectorModel = $state("");
  let anthropicModel = $state(DEFAULT_ANTHROPIC_MODEL);
  let batchWindow = $state(120);
  let batchMax = $state(10);
  let dayFirst = $state(true);
  let bundleBudget = $state(30_000);
  let captureHotkey = $state("Ctrl+Alt+Space");
  let kbPath = $state("");

  let detail = $state<ConnectorDetail | null>(null);
  let keyPresent = $state(false);
  let keyDraft = $state("");
  let keyBusy = $state(false);

  let owner = $state<OwnerInfo | null>(null);
  let aliasDraft = $state("");
  let ownerBusy = $state(false);

  let copied = $state(false);

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  function buildProvider(): Provider {
    if (providerKind === "anthropic") {
      return { kind: "anthropic", model: anthropicModel.trim() || DEFAULT_ANTHROPIC_MODEL };
    }
    const model = connectorModel.trim();
    return {
      kind: "connector",
      id: "claude-code",
      ...(model ? { model } : {}),
    };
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
    if (cfg.provider.kind === "anthropic") {
      providerKind = "anthropic";
      anthropicModel = cfg.provider.model || DEFAULT_ANTHROPIC_MODEL;
      connectorModel = "";
    } else {
      providerKind = "connector";
      connectorModel = cfg.provider.model ?? "";
      anthropicModel = DEFAULT_ANTHROPIC_MODEL;
    }
  }

  async function refreshStatus() {
    detail = await connectorStatus();
    keyPresent = await apiKeyPresent("anthropic");
  }

  async function load() {
    loading = true;
    error = "";
    try {
      const cfg = await configGet();
      applyConfig(cfg);
      owner = await ownerGet();
      await refreshStatus();
    } catch (err) {
      error = message(err);
    } finally {
      loading = false;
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

  async function saveKey() {
    keyBusy = true;
    error = "";
    notice = "";
    try {
      await apiKeySet("anthropic", keyDraft);
      keyDraft = "";
      keyPresent = true;
      notice = "API key saved to the OS keychain. The next ask will use it.";
      await refreshStatus();
    } catch (err) {
      error = message(err);
    } finally {
      keyBusy = false;
    }
  }

  async function removeKey() {
    keyBusy = true;
    error = "";
    notice = "";
    try {
      await apiKeyClear("anthropic");
      keyPresent = false;
      notice = "API key removed from the OS keychain.";
      await refreshStatus();
    } catch (err) {
      error = message(err);
    } finally {
      keyBusy = false;
    }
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

  async function copySignIn() {
    const cmd = detail?.sign_in_command;
    if (!cmd) return;
    try {
      await navigator.clipboard.writeText(cmd);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      error = "Could not copy to the clipboard.";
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

    <section id="provider" class="settings-section">
      <h2>Provider</h2>
      <p class="muted">
        Ask reloads this on every question. Filing keeps the process-start provider until you restart
        Pith.
      </p>
      <label>
        Pith uses
        <select
          class="field"
          value={providerKind}
          onchange={(e) => {
            providerKind = e.currentTarget.value === "anthropic" ? "anthropic" : "connector";
          }}
        >
          <option value="connector">Claude Code (connector)</option>
          <option value="anthropic">Anthropic API</option>
        </select>
      </label>

      {#if providerKind === "connector"}
        <label>
          Model override <span class="muted">(optional)</span>
          <input class="field" bind:value={connectorModel} placeholder="Leave blank for connector default" />
        </label>
      {:else}
        <label>
          Anthropic model
          <input class="field" bind:value={anthropicModel} required />
        </label>
      {/if}

      {#if detail}
        <div
          class="help"
          class:help-ok={detail.readiness === "ready" || (detail.readiness === "anthropic" && keyPresent)}
        >
          <b>Status</b>
          <span>{detail.reason}</span>
          {#if detail.docs_url && detail.readiness === "not_on_path"}
            <a href={detail.docs_url} target="_blank" rel="noreferrer">Install docs</a>
          {/if}
          {#if detail.sign_in_command && detail.readiness === "found_not_signed_in"}
            <div class="cmd">
              <code class="mono">{detail.sign_in_command}</code>
              <button class="btn btn-sm" type="button" onclick={() => void copySignIn()}>
                {copied ? "Copied" : "Copy"}
              </button>
            </div>
            <span class="muted">Run that in a terminal, then save settings again to re-check.</span>
          {/if}
        </div>
      {/if}

      <div class="row">
        <button
          class="btn btn-primary"
          type="button"
          disabled={saving}
          onclick={() => void saveSettings({ providerOrBatch: true })}
        >
          Save provider
        </button>
        <button class="btn" type="button" disabled={saving} onclick={() => void refreshStatus()}>
          Re-check
        </button>
      </div>
    </section>

    <section id="api-key" class="settings-section">
      <h2>API key</h2>
      <p class="muted">
        Anthropic keys stay in the OS keychain (never in config.toml or the knowledge base). Env
        <span class="mono">ANTHROPIC_API_KEY</span> remains a fallback.
      </p>
      {#if keyPresent}
        <p class="mono muted">Key on file: sk-ant-••••••••</p>
      {:else}
        <p class="muted">No keychain key stored yet.</p>
      {/if}
      <label>
        {keyPresent ? "Replace key" : "Anthropic API key"}
        <input class="field" type="password" bind:value={keyDraft} autocomplete="off" />
      </label>
      <div class="row">
        <button
          class="btn btn-primary"
          type="button"
          disabled={keyBusy || !keyDraft.trim()}
          onclick={() => void saveKey()}
        >
          {keyPresent ? "Replace" : "Save"}
        </button>
        {#if keyPresent}
          <button class="btn" type="button" disabled={keyBusy} onclick={() => void removeKey()}>
            Remove
          </button>
        {/if}
      </div>
    </section>

    <section id="kb" class="settings-section">
      <h2>Knowledge base</h2>
      <div class="card settings-card">
        <div>
          <b>Folder</b>
          <div class="mono muted">{kbPath || "—"}</div>
        </div>
        <button class="btn" type="button" onclick={() => void changeKb()}>Change</button>
      </div>
    </section>

    <section id="filing" class="settings-section">
      <h2>Filing</h2>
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
      <button
        class="btn btn-primary"
        type="button"
        disabled={saving}
        onclick={() => void saveSettings({ providerOrBatch: true })}
      >
        Save filing
      </button>
    </section>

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
      <button class="btn" type="button" disabled={ownerBusy || !aliasDraft.trim()} onclick={() => void addAliases()}>
        Add aliases
      </button>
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
      <button class="btn btn-primary" type="button" disabled={saving} onclick={() => void saveSettings()}>
        Save hotkey
      </button>
    </section>
  {/if}
</main>
