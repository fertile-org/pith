<script lang="ts">
  import { onMount } from "svelte";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import {
    moveToApplications,
    openUpdateUrl,
    restartToUpdate,
    updateInfo,
  } from "./commands";
  import {
    DISMISSED_UPDATE_KEY,
    LINUX_GUIDE_TEXT,
    LINUX_UPGRADE_COMMAND,
    bannerStatusText,
    type UpdateBanner,
  } from "./updatesView";

  let update = $state<UpdateBanner | null>(null);
  let linuxDialogOpen = $state(false);
  let copied = $state(false);
  const downloadUrl = $derived(update?.kind === "download" ? update.url : "");

  function readDismissedVersion(): string | null {
    try {
      return localStorage.getItem(DISMISSED_UPDATE_KEY);
    } catch {
      return null;
    }
  }

  function apply(info: UpdateBanner | null) {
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
    void updateInfo()
      .then((info) => {
        if (!dead) apply(info);
      })
      .catch(() => {
        /* update checks are best-effort */
      });
    void listen<UpdateBanner | null>("update-info", (event) => {
      apply(event.payload);
    }).then((unlisten) => {
      if (dead) unlisten();
      else stop = unlisten;
    });
    return () => {
      dead = true;
      stop?.();
    };
  });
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
    <button class="btn btn-sm" type="button" onclick={dismiss}>
      {update.kind === "linux" ? "Dismiss" : "Later"}
    </button>
  </div>
  {#if linuxDialogOpen && (update.kind === "linux" || update.kind === "ready")}
    <div class="scrim" role="presentation" onclick={() => (linuxDialogOpen = false)}></div>
    <div class="drawer" role="dialog" aria-modal="true" aria-label="Update to Pith {update.version}">
      <div class="drawer-head">
        <b>Update to Pith {update.version}</b>
        <button class="btn btn-sm" type="button" aria-label="Close" onclick={() => (linuxDialogOpen = false)}>Close</button>
      </div>
      <div class="drawer-body">
        <p>{LINUX_GUIDE_TEXT}</p>
        <div class="linux-command">
          <pre class="mono"><code><span class="muted">$ </span>{LINUX_UPGRADE_COMMAND}</code></pre>
          <button class="btn btn-sm" type="button" onclick={() => void copyCommand()}>
            {copied ? "Copied" : "Copy command"}
          </button>
        </div>
        {#if update.kind === "ready"}
          <p>Pith {update.version} is installed. Restart to start using it. Your notes and settings stay.</p>
          <div class="row">
            <button class="btn" type="button" onclick={() => (linuxDialogOpen = false)}>Later</button>
            <button class="btn btn-primary" type="button" onclick={() => void restartToUpdate()}>Restart Pith</button>
          </div>
        {:else}
          <p class="hint">Once the update is installed, a Restart button appears here and in the banner.</p>
          <button class="btn" type="button" onclick={() => (linuxDialogOpen = false)}>Done</button>
        {/if}
      </div>
    </div>
  {/if}
{/if}
