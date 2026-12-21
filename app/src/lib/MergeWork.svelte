<script lang="ts">
  import type { Targets } from "./commands";
  import type { TableColumn } from "./answerView";
  import type { Candidate } from "./workEditing";
  import { mergeWorkRows } from "./workGroups";

  let { choices, targets, columns, disabled, apply }: {
    choices: Candidate[];
    targets: Targets;
    columns: TableColumn[];
    disabled: boolean;
    apply: (primary: string, secondary: string) => Promise<void>;
  } = $props();

  let dialog: HTMLDialogElement;
  let picked = $state<string[]>([]);
  let query = $state("");
  let review = $state(false);
  let saving = $state(false);
  let error = $state("");
  const pair = $derived(picked.map(id => choices.find(choice => choice.id === id)));
  const result = $derived(pair[0] && pair[1]
    ? mergeWorkRows(pair[0].row, pair[1].row, pair[0].id, pair[1].id, targets, true)
    : null);

  function open() {
    picked = [];
    query = error = "";
    review = false;
    dialog.showModal();
  }

  async function confirm() {
    if (saving || !result || disabled) return;
    saving = true;
    try {
      await apply(picked[0], picked[1]);
      dialog.close();
    } catch (err) {
      error = String(err);
    } finally {
      saving = false;
    }
  }
</script>

<button class="btn btn-sm" disabled={disabled || choices.length < 2} onclick={open}>Merge rows</button>
<dialog bind:this={dialog} aria-labelledby="merge-heading" oncancel={(e) => { if (saving) e.preventDefault(); }}>
  <h2 id="merge-heading">{review ? "Review merged row" : "Merge as same work"}</h2>
  {#if review && result}
    <p>The primary row supplies the title and wins any disagreements. Missing fields come from the other row. Both source records stay intact.</p>
    <div class="row">
      <strong>Primary · {targets[picked[0]].title}</strong>
      <button class="btn btn-sm" disabled={saving} onclick={() => picked = [picked[1], picked[0]]}>Swap primary</button>
    </div>
    <div class="comparison">
      <table>
        <thead><tr><th>Field</th><th>Primary</th><th>Other</th><th>Result</th></tr></thead>
        <tbody>
          {#each columns as col}
            {@const first = pair[0]?.row.cells[col.key]}
            {@const second = pair[1]?.row.cells[col.key]}
            {#if first != null || second != null}
              <tr class:differs={first != null && second != null && first !== second}>
                <th scope="row">{col.label}</th>
                <td>{first ?? "—"}</td><td>{second ?? "—"}</td><td>{result.cells[col.key] ?? "—"}</td>
              </tr>
            {/if}
          {/each}
        </tbody>
      </table>
    </div>
    <p>Future answers that cite both records will show one row. Undo the merge here or in Changes.</p>
  {:else}
    <p>Choose two tasks or releases that describe the same work. You can compare them before saving.</p>
    <input type="search" class="field" placeholder="Find a row…" aria-label="Find a row" bind:value={query} />
    <div class="choices">
      {#each choices as {id} (id)}
        {@const target = targets[id]}
        {@const details = [target.kind, target.values.owner, target.values.project, target.values.status, target.values.when].filter(Boolean).join(" · ")}
        {#if picked.includes(id) || (target.title + " " + details).toLowerCase().includes(query.trim().toLowerCase())}
          <label class:selected={picked.includes(id)}>
            <input type="checkbox" value={id} bind:group={picked} disabled={picked.length === 2 && !picked.includes(id)} />
            <span><strong>{target.title}</strong><small>{details}</small>{#if target.quote}<small>{target.quote}</small>{/if}</span>
          </label>
        {/if}
      {/each}
    </div>
  {/if}
  {#if error}<p role="alert" class="form-error">{error}</p>{/if}
  <footer>
    {#if review}
      <button class="btn" disabled={saving} onclick={() => { review = false; error = ""; }}>Back</button>
    {:else}
      <span>{picked.length} of 2 selected</span>
    {/if}
    <span class="spacer"></span>
    <button class="btn" disabled={saving} onclick={() => dialog.close()}>Cancel</button>
    {#if review}
      <button class="btn btn-primary" disabled={disabled || !result || saving} onclick={confirm}>
        {saving ? "Merging…" : "Merge as same work"}
      </button>
    {:else}
      <button class="btn btn-primary" disabled={!result} onclick={() => review = true}>Review merge</button>
    {/if}
  </footer>
</dialog>

<style>
  dialog { border: 1px solid var(--line); border-radius: 16px; padding: 22px; width: min(640px, 94vw); color: var(--ink); max-height: 90dvh; }
  dialog[open] { display: flex; flex-direction: column; gap: 14px; }
  dialog::backdrop { background: rgb(28 27 24 / 38%); }
  h2 { font-size: 18px; }
  p, small, footer { color: var(--muted); font-size: 13px; line-height: 1.5; }
  .choices, .comparison { overflow: auto; min-height: 96px; max-height: 48dvh; border: 1px solid var(--line); border-radius: 10px; }
  label { display: flex; gap: 10px; align-items: start; padding: 12px; overflow-wrap: anywhere; }
  label + label { border-top: 1px solid var(--line); }
  label.selected { background: var(--accent-soft); }
  input[type=checkbox] { accent-color: var(--accent); }
  small { display: block; margin-top: 3px; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th, td { text-align: left; vertical-align: top; padding: 9px; overflow-wrap: anywhere; border-bottom: 1px solid var(--line); }
  td:last-child { color: var(--accent-ink); font-weight: 600; }
  .differs { background: var(--warn-soft); }
  footer, .row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
</style>
