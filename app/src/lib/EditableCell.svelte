<script lang="ts">
  import type { EditTarget } from "./commands";
  import { statuses } from "./answerEdits";
  import { tick } from "svelte";

  let { target, field, label, display, disabled, pending, saved, save }: {
    target: EditTarget;
    field: string;
    label: string;
    display: string;
    disabled: boolean;
    pending: boolean;
    saved: boolean;
    save: (value: string) => void;
  } = $props();
  let editing = $state(false);
  let value = $state("");
  let input = $state<HTMLInputElement | HTMLSelectElement>();
  const current = $derived(target.values[field] ?? "");
  const date = $derived(field === "when" || field === "due");
  const accessible = $derived(`Edit ${label} for ${target.title}`);

  async function start() {
    value = current;
    editing = true;
    await tick();
    input?.focus();
    if (input instanceof HTMLInputElement && !date) input.select();
  }
  function onkeydown(event: KeyboardEvent) {
    if (event.key === "Escape" && !disabled) editing = false;
  }
  function submit() {
    if (disabled || !value.trim() || value.trim() === current) return;
    editing = false;
    save(value.trim());
  }
</script>

{#if editing}
  <form onsubmit={(e) => { e.preventDefault(); void submit(); }}>
    {#if field === "status"}
      <select class="field" aria-label={accessible} {onkeydown} bind:this={input} bind:value {disabled}>
        <option value="" disabled>Choose status</option>
        {#each statuses(target) as status}
          <option value={status}>{status.replaceAll("_", " ")}</option>
        {/each}
      </select>
    {:else if date}
      <input class="field" type="date" aria-label={accessible} {onkeydown} bind:this={input} bind:value {disabled} />
    {:else}
      <input class="field" list={"edit-" + field} aria-label={accessible} {onkeydown} bind:this={input} bind:value {disabled} />
    {/if}
    {#if current && (date || current !== display)}
      <small class="muted">Current value · {current}</small>
    {/if}
    <div class="row">
      <button class="btn btn-sm btn-primary" disabled={disabled || !value.trim() || value.trim() === current}>Save</button>
      <button type="button" class="btn btn-sm" {disabled} onclick={() => editing = false}>Cancel</button>
    </div>
  </form>
{:else}
  <button class="cell" class:pending class:saved={saved && !pending} aria-busy={pending} title={pending ? "Saving…" : accessible} aria-label={accessible + ", " + (display || "empty")} {disabled} onclick={start}>
    {#if field === "status" && display}
      <span class="status-tag" class:done={display === "done"} class:blocked={display === "blocked"}>{display.replaceAll("_", " ")}</span>
    {:else}
      {display || "—"}
    {/if}
  </button>
{/if}

<style>
  .cell { width: 100%; text-align: left; padding: 4px; margin: -4px; border-radius: 5px; color: inherit; font: inherit; background: transparent; border: 0; cursor: pointer; }
  .cell:disabled { cursor: default; }
  .cell.pending { background: var(--accent-soft); color: var(--accent-ink); cursor: progress; }
  .cell.pending::after { content: ""; display: inline-block; width: 8px; height: 8px; border: 2px solid var(--accent); border-right-color: transparent; border-radius: 50%; margin-left: 5px; }
  .cell.saved { box-shadow: inset 3px 0 var(--accent); padding-left: 8px; }
  @media (prefers-reduced-motion: no-preference) {
    .cell.pending::after { animation: spin .8s linear infinite; }
  }
  @keyframes spin { to { transform: rotate(360deg); } }
  .cell:enabled:hover, .cell:focus-visible { background: var(--accent-soft); outline: 1px solid var(--accent); }
  form { display: grid; gap: 6px; min-width: 134px; }
  select { text-transform: capitalize; }
</style>
