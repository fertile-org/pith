<script lang="ts">
  import { approveEdits, suggestEdits, type Edits, type Question } from "./commands";
  let { question, disabled, onApproved }: {
    question: Question;
    disabled: boolean;
    onApproved: () => void;
  } = $props();

  let open = $state(false);
  let instruction = $state("");
  let edits = $state<Edits | null>(null);
  let busy = $state(false);
  let error = $state("");

  async function submit() {
    if (busy || disabled || !instruction.trim()) return;
    error = "";
    busy = true;
    try {
      if (edits) {
        await approveEdits(question, edits);
        open = false;
        onApproved();
      } else {
        edits = await suggestEdits(question.prompt, instruction.trim());
      }
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
  }
</script>

{#if open}
  <form class="correction" onsubmit={(e) => { e.preventDefault(); void submit(); }}>
    <label>What should change?
      <textarea class="field" rows="2" bind:value={instruction} disabled={busy}
        placeholder="For example, the status is blocked and the due date is Friday."
        oninput={() => { edits = null; error = ""; }}></textarea>
    </label>
    {#if edits}
      <p>Review these changes. All other fields stay the same.</p>
      {#each Object.entries(edits) as [field, value]}
        <div><strong>{field === "when" ? "Event date" : field}</strong> · {value}</div>
      {/each}
    {/if}
    {#if error}<p class="form-error" role="alert">{error}</p>{/if}
    <div class="row">
      <button class="btn btn-sm btn-primary" disabled={disabled || busy || !instruction.trim()}>
        {busy ? "Working…" : edits ? "Approve changes" : "Preview changes"}
      </button>
      <button class="btn btn-sm" type="button" disabled={busy} onclick={() => { open = false; error = ""; edits = null; }}>Cancel</button>
    </div>
  </form>
{:else}
  <button type="button" class="btn btn-sm" {disabled} onclick={() => (open = true)}>Correct & approve…</button>
{/if}
