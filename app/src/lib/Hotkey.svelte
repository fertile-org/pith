<script lang="ts">
  import { onMount } from "svelte";
  import { hotkeyStatus, setCaptureHotkey, type HotkeyStatus } from "./commands";
  import { keyLabels, recordShortcut } from "./hotkey";

  let { onSaved, disabled }: { onSaved: (value: string) => void; disabled: boolean } = $props();
  const mac = navigator.platform.startsWith("Mac");
  let status = $state<HotkeyStatus>();
  let recording = $state(false);
  let applying = $state(false);
  let error = $state("");
  let message = $state("");

  async function refresh() {
    try {
      status = await hotkeyStatus();
    } catch (err) {
      error = String(err);
    }
  }
  onMount(() => { void refresh(); });

  async function apply(value: string) {
    if (applying || disabled) return;
    recording = false;
    applying = true;
    error = message = "";
    try {
      await setCaptureHotkey(value);
      onSaved(value);
      if (status) status = { ...status, active: value, issue: null };
      message = "Shortcut active. Press it now to try Capture.";
    } catch (err) {
      error = String(err);
      await refresh();
    } finally {
      applying = false;
    }
  }

  function keydown(event: KeyboardEvent) {
    if (!recording) return;
    if (event.code === "Tab") {
      recording = false;
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat) return;
    if (event.code === "Escape") {
      recording = false;
      error = "";
      return;
    }
    try {
      const value = recordShortcut(event);
      if (value) void apply(value);
    } catch (err) {
      error = (err as Error).message;
    }
  }
</script>

<section id="hotkey" class="settings-section">
  <h2>Capture shortcut</h2>
  <p class="muted">Open Capture from any app while Pith is running. Changes take effect immediately.</p>
  {#if status}
    <div class="card settings-card">
      <div class="keys" aria-live="polite">
        {#if recording}
          Press a shortcut…
        {:else if applying}
          Applying…
        {:else if status.active}
          {#each keyLabels(status.active, mac) as key}
            <kbd>{key}</kbd>
          {/each}
        {:else}
          No active shortcut
        {/if}
      </div>
      <button class="btn" class:recording disabled={disabled || applying}
        aria-pressed={recording} onkeydown={keydown} onblur={() => (recording = false)}
        onclick={(event) => {
          event.currentTarget.focus();
          recording = !recording;
          error = message = "";
        }}>{recording ? "Cancel" : "Record shortcut"}</button>
      <button class="btn btn-sm" disabled={disabled || applying || (status.active === status.default && !status.issue)}
        title={keyLabels(status.default, mac).join(" + ")}
        onclick={() => status && void apply(status.default)}>Use default</button>
    </div>
    {#if recording}
      <p class="hint">Hold {mac ? "Control, Option or Command" : "Control, Alt or Super"} and press another key. Esc cancels. If nothing happens, another app or the system may be using that combination.</p>
    {:else}
      <p class="hint">Default shortcut · {keyLabels(status.default, mac).join(" + ")}</p>
      {#if status.issue}<p class="form-error">{status.issue}</p>{/if}
    {/if}
  {/if}
  {#if error}<p class="form-error" role="alert">{error}</p>{/if}
  {#if message}<p class="settings-ok" role="status">{message}</p>{/if}
</section>

<style>
  .keys { display: flex; gap: 5px; flex-wrap: wrap; align-items: center; }
  .keys kbd { background: var(--surface-sunk); border: 1px solid var(--line); border-bottom-width: 2px; border-radius: 6px; padding: 6px 9px; font: 500 13px var(--sans); }
  .recording { border-color: var(--accent); color: var(--accent-ink); background: var(--accent-soft); }
</style>
