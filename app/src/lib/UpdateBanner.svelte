<script lang="ts">
  import { onMount } from "svelte";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import LinuxUpdateGuide from "./LinuxUpdateGuide.svelte";
  import { getUpdateInfo, moveToApplications, openUpdateUrl, restartToUpdate, updateAppInfo } from "./commands";
  import { bannerStatusText, LINUX_GUIDE_TEXT, type DesktopUpdateInfo } from "./updatesView";

  const DISMISSED_UPDATE_KEY = "pith.dismissedUpdate";

  let update = $state<DesktopUpdateInfo | null>(null);
  let linuxDialogOpen = $state(false);
  let platform = $state("");

  function readDismissedVersion(): string | null {
    try {
      return localStorage.getItem(DISMISSED_UPDATE_KEY);
    } catch {
      return null;
    }
  }

  function apply(info: DesktopUpdateInfo | null) {
    if (!info) {
      update = null;
      return;
    }
    if (info.version === readDismissedVersion()) {
      update = null;
      return;
    }
    update = info;
  }

  onMount(() => {
    let stop: UnlistenFn | undefined;
    let dead = false;
    void updateAppInfo()
      .then((info) => {
        platform = info.platform;
      })
      .catch(() => {});
    void getUpdateInfo()
      .then(apply)
      .catch(() => {});
    void listen<DesktopUpdateInfo | null>("update-info", (event) => apply(event.payload)).then((unlisten) => {
      if (dead) unlisten();
      else stop = unlisten;
    });
    return () => {
      dead = true;
      stop?.();
    };
  });

  function dismiss() {
    if (!update) return;
    try {
      localStorage.setItem(DISMISSED_UPDATE_KEY, update.version);
    } catch {
      /* ignore quota / private mode */
    }
    update = null;
    linuxDialogOpen = false;
  }

  const downloadUrl = $derived(update?.kind === "download" ? update.url : "");
</script>

{#if update}
  <div class="banner update-banner" role="status" data-testid="desktop-update-banner">
    <span>{bannerStatusText(update)}</span>
    {#if update.kind === "ready"}
      <button class="btn btn-sm" type="button" onclick={() => void restartToUpdate()}>Restart to update</button>
    {/if}
    {#if update.kind === "linux"}
      <button class="btn btn-sm" type="button" onclick={() => (linuxDialogOpen = true)}>How to update</button>
    {/if}
    {#if update.kind === "download"}
      <button class="btn btn-sm" type="button" onclick={() => void openUpdateUrl(downloadUrl)}>Download update</button>
    {/if}
    {#if update.kind === "move"}
      <button class="btn btn-sm" type="button" onclick={() => void moveToApplications()}>Move to Applications</button>
    {/if}
    <button class="btn btn-sm" type="button" onclick={dismiss}>{update.kind === "linux" ? "Dismiss" : "Later"}</button>
  </div>
  {#if linuxDialogOpen && (update.kind === "linux" || (update.kind === "ready" && platform === "linux"))}
    <div class="scrim" role="presentation" onclick={() => (linuxDialogOpen = false)}></div>
    <div class="dialog" role="dialog" aria-modal="true" aria-label="Update to Pith {update.version}">
      <h2>Update to Pith {update.version}</h2>
      <p class="muted">{LINUX_GUIDE_TEXT}</p>
      <LinuxUpdateGuide />
      {#if update.kind === "ready"}
        <p>Pith {update.version} is installed. Restart to start using it. Your notes and settings stay.</p>
        <div class="row">
          <button class="btn" type="button" onclick={() => (linuxDialogOpen = false)}>Later</button>
          <button class="btn btn-primary" type="button" onclick={() => void restartToUpdate()}>Restart Pith</button>
        </div>
      {:else}
        <p class="muted">Once the update is installed, a Restart button appears here and in the banner.</p>
        <button class="btn btn-primary" type="button" onclick={() => (linuxDialogOpen = false)}>Done</button>
      {/if}
    </div>
  {/if}
{/if}

<style>
  .update-banner { justify-content: flex-start; }
  .dialog {
    position: fixed; z-index: 50; left: 50%; top: 20%; transform: translateX(-50%);
    width: min(520px, calc(100% - 32px)); background: var(--surface); border: 1px solid var(--line);
    border-radius: 14px; padding: 18px; display: flex; flex-direction: column; gap: 10px;
  }
</style>
