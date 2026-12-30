<script lang="ts">
  import { onMount } from "svelte";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import {
    checkForUpdates,
    moveToApplications,
    openUpdateUrl,
    restartToUpdate,
    updateAppInfo,
    updateInfo,
    updateSettingsGet,
    updateSettingsSet,
  } from "./commands";
  import {
    LINUX_GUIDE_TEXT,
    LINUX_UPGRADE_COMMAND,
    automaticInstallUnavailableText,
    checkText,
    updateHelperText,
    type UpdateBanner,
    type UpdateCheck,
  } from "./updatesView";

  type CheckState =
    | { kind: "idle" }
    | { kind: "checking" }
    | { kind: "up-to-date" }
    | { kind: "available"; version: string }
    | { kind: "downloading"; version: string }
    | { kind: "ready"; version: string }
    | { kind: "failed"; reason: string }
    | { kind: "error" };

  let version = $state<string | null>(null);
  let platform = $state("");
  let helper = $state<string | null>(null);
  let automatic = $state(true);
  let ready = $state(false);
  let check = $state<CheckState>({ kind: "idle" });
  let update = $state<UpdateBanner | null>(null);
  let copied = $state(false);
  let lastInfo: UpdateBanner | null = null;

  const status = $derived(checkText(check));
  const linuxAvailable = $derived(update?.kind === "linux");
  const linuxReady = $derived(update?.kind === "ready" && platform === "linux");
  const inPlaceReady = $derived(update?.kind === "ready" && platform !== "linux");
  const download = $derived(update?.kind === "download" ? update : null);
  const move = $derived(update?.kind === "move");
  const inPlaceReason = $derived(download ? automaticInstallUnavailableText(download.reason) : null);

  function apply(info: UpdateBanner | null) {
    const prev = lastInfo;
    lastInfo = info;
    update = info;
    if (check.kind === "checking") return;
    if (info == null) {
      if (prev != null && (check.kind === "available" || check.kind === "downloading" || check.kind === "failed")) {
        check = { kind: "idle" };
      }
      return;
    }
    if (info.kind === "ready") {
      if (check.kind === "available" || check.kind === "downloading") check = { kind: "idle" };
      return;
    }
    check = { kind: "available", version: info.version };
  }

  async function checkNow() {
    check = { kind: "checking" };
    try {
      const result: UpdateCheck = await checkForUpdates();
      if (lastInfo?.kind === "ready" && result.status !== "ready") {
        check = { kind: "idle" };
        return;
      }
      if (result.status === "available") check = { kind: "available", version: result.version };
      else if (result.status === "downloading") check = { kind: "downloading", version: result.version };
      else if (result.status === "ready") check = { kind: "ready", version: result.version };
      else if (result.status === "failed") check = { kind: "failed", reason: result.reason };
      else if (result.status === "up-to-date") check = { kind: "up-to-date" };
      else check = { kind: "error" };
    } catch {
      check = lastInfo?.kind === "ready" ? { kind: "idle" } : { kind: "error" };
    }
  }

  async function toggle() {
    const next = !automatic;
    automatic = next;
    try {
      const saved = await updateSettingsSet(next);
      automatic = saved.automaticUpdates;
    } catch {
      automatic = !next;
    }
  }

  async function copyCommand() {
    try {
      await navigator.clipboard.writeText(LINUX_UPGRADE_COMMAND);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch {
      /* the command stays selectable */
    }
  }

  onMount(() => {
    let stop: UnlistenFn | undefined;
    let dead = false;
    let seenBroadcast = false;
    void Promise.all([updateAppInfo(), updateSettingsGet()])
      .then(([info, settings]) => {
        if (dead) return;
        version = info.version;
        platform = info.platform;
        helper = updateHelperText(info);
        automatic = settings.automaticUpdates;
        ready = true;
      })
      .catch(() => {
        /* The page shows nothing to change. */
      });
    void listen<UpdateBanner | null>("update-info", (event) => {
      seenBroadcast = true;
      apply(event.payload);
    }).then((unlisten) => {
      if (dead) unlisten();
      else stop = unlisten;
    });
    void updateInfo()
      .then((info) => {
        if (!seenBroadcast) apply(info);
      })
      .catch(() => {
        /* update checks are best-effort */
      });
    return () => {
      dead = true;
      stop?.();
    };
  });
</script>

{#if ready && version != null && helper != null}
  <section id="updates" class="settings-section" aria-label="Updates">
    <p>Version {version}</p>
    <div class="row">
      <button
        class="switch"
        type="button"
        role="switch"
        aria-checked={automatic}
        aria-label="Automatic updates"
        onclick={() => void toggle()}
      ></button>
      <span>Automatic updates</span>
    </div>
    <p class="hint">{helper}</p>
    <div class="row">
      <button class="btn" type="button" disabled={check.kind === "checking"} onclick={() => void checkNow()}>
        Check for updates
      </button>
      {#if status}
        <p role="status">{status}</p>
      {/if}
    </div>
    {#if update && (linuxAvailable || linuxReady || inPlaceReady || download || move)}
      <section class="card settings-card update-guide">
        <h2>Update to Pith {update.version}</h2>
        {#if linuxAvailable}
          <p class="hint">{LINUX_GUIDE_TEXT}</p>
          <div class="linux-command">
            <pre class="mono"><code><span class="muted">$ </span>{LINUX_UPGRADE_COMMAND}</code></pre>
            <button class="btn btn-sm" type="button" onclick={() => void copyCommand()}>
              {copied ? "Copied" : "Copy command"}
            </button>
          </div>
        {/if}
        {#if linuxReady}
          <p>Pith {update.version} is installed. Restart to start using it. Your notes and settings stay.</p>
          <button class="btn btn-primary" type="button" onclick={() => void restartToUpdate()}>Restart Pith</button>
        {/if}
        {#if inPlaceReady}
          <button class="btn btn-primary" type="button" onclick={() => void restartToUpdate()}>Restart to update</button>
        {/if}
        {#if download}
          {#if inPlaceReason}
            <p class="hint">{inPlaceReason}</p>
          {/if}
          <button class="btn" type="button" onclick={() => void openUpdateUrl(download.url)}>Download update</button>
        {/if}
        {#if move}
          <p class="hint">
            In-place updates need Pith in the Applications folder. Running from a DMG or another folder blocks them.
          </p>
          <button class="btn" type="button" onclick={() => void moveToApplications()}>Move to Applications</button>
        {/if}
      </section>
    {/if}
  </section>
{/if}
