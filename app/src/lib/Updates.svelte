<script lang="ts">
  import { onMount } from "svelte";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import LinuxUpdateGuide from "./LinuxUpdateGuide.svelte";
  import {
    checkForUpdates,
    getUpdateInfo,
    getUpdateSettings,
    moveToApplications,
    openUpdateUrl,
    restartToUpdate,
    setUpdateSettings,
    updateAppInfo,
  } from "./commands";
  import {
    automaticInstallUnavailableText,
    checkText,
    LINUX_GUIDE_TEXT,
    updateHelperText,
    type CheckState,
    type DesktopUpdateInfo,
  } from "./updatesView";

  let version = $state<string | null>(null);
  let platform = $state("");
  let helper = $state<string | null>(null);
  let automatic = $state(true);
  let ready = $state(false);
  let check = $state<CheckState>({ kind: "idle" });
  let update = $state<DesktopUpdateInfo | null>(null);
  let lastInfo: DesktopUpdateInfo | null = null;

  function apply(info: DesktopUpdateInfo | null) {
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

  onMount(() => {
    let stop: UnlistenFn | undefined;
    let dead = false;
    let seenBroadcast = false;
    void Promise.all([updateAppInfo(), getUpdateSettings()])
      .then(([info, settings]) => {
        if (dead) return;
        version = info.version;
        platform = info.platform;
        helper = updateHelperText(info);
        automatic = settings.automaticUpdates;
        ready = true;
      })
      .catch(() => {});
    void listen<DesktopUpdateInfo | null>("update-info", (event) => {
      seenBroadcast = true;
      apply(event.payload);
    }).then((unlisten) => {
      if (dead) unlisten();
      else stop = unlisten;
    });
    void getUpdateInfo()
      .then((info) => {
        if (!seenBroadcast) apply(info);
      })
      .catch(() => {});
    return () => {
      dead = true;
      stop?.();
    };
  });

  async function toggle() {
    const next = !automatic;
    automatic = next;
    try {
      const saved = await setUpdateSettings(next);
      automatic = saved.automaticUpdates;
    } catch {
      automatic = !next;
    }
  }

  async function checkNow() {
    check = { kind: "checking" };
    try {
      const result = await checkForUpdates();
      if (lastInfo?.kind === "ready" && result.status !== "ready") {
        check = { kind: "idle" };
        return;
      }
      if (result.status === "available" && result.version) check = { kind: "available", version: result.version };
      else if (result.status === "downloading" && result.version) check = { kind: "downloading", version: result.version };
      else if (result.status === "ready" && result.version) check = { kind: "ready", version: result.version };
      else if (result.status === "failed") check = { kind: "failed", reason: result.reason || "Update download failed." };
      else if (result.status === "up-to-date") check = { kind: "up-to-date" };
      else check = { kind: "error" };
    } catch {
      check = lastInfo?.kind === "ready" ? { kind: "idle" } : { kind: "error" };
    }
  }

  const status = $derived(checkText(check));
  const linuxAvailable = $derived(update?.kind === "linux");
  const linuxReady = $derived(update?.kind === "ready" && platform === "linux");
  const inPlaceReady = $derived(update?.kind === "ready" && platform !== "linux");
  const download = $derived(update?.kind === "download" ? update : null);
  const move = $derived(update?.kind === "move");
  const inPlaceReason = $derived(download ? automaticInstallUnavailableText(download.reason) : null);
</script>

{#if ready && version && helper}
  <section class="settings-section" aria-label="Updates">
    <h2>Updates</h2>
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
    <p class="muted">{helper}</p>
    <div class="row">
      <button class="btn" type="button" disabled={check.kind === "checking"} onclick={() => void checkNow()}>
        Check for updates
      </button>
      {#if status}
        <p role="status">{status}</p>
      {/if}
    </div>
    {#if update && (linuxAvailable || linuxReady || inPlaceReady || download || move)}
      <div class="card settings-card update-card">
        <h3>Update to Pith {update.version}</h3>
        {#if linuxAvailable}
          <p class="muted">{LINUX_GUIDE_TEXT}</p>
          <LinuxUpdateGuide />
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
            <p class="muted">{inPlaceReason}</p>
          {/if}
          <button class="btn" type="button" onclick={() => void openUpdateUrl(download.url)}>Download update</button>
        {/if}
        {#if move}
          <p class="muted">
            In-place updates need Pith in the Applications folder. Running from a DMG or another folder blocks them.
          </p>
          <button class="btn" type="button" onclick={() => void moveToApplications()}>Move to Applications</button>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .update-card { display: flex; flex-direction: column; align-items: flex-start; gap: 10px; margin-top: 12px; }
  h3 { margin: 0; font-size: 15px; }
</style>
