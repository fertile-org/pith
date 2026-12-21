<script lang="ts">
  import { onMount } from "svelte";
  import {
    batchesList,
    failedNotes,
    undoBatch,
    type BatchSummary,
    type FailedNote,
  } from "./commands";

  let batches = $state<BatchSummary[]>([]);
  let failed = $state<FailedNote[]>([]);
  let loading = $state(true);
  let error = $state("");
  let undoing = $state(false);
  let confirmBatch = $state<BatchSummary | null>(null);

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  function formatWhen(iso: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return d.toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  }

  async function load() {
    loading = true;
    error = "";
    try {
      const [b, f] = await Promise.all([batchesList(), failedNotes()]);
      batches = b;
      failed = f;
    } catch (err) {
      error = message(err);
    } finally {
      loading = false;
    }
  }

  async function confirmUndo() {
    if (!confirmBatch || undoing) return;
    const id = confirmBatch.batch;
    undoing = true;
    error = "";
    try {
      await undoBatch(id);
      confirmBatch = null;
      await load();
    } catch (err) {
      error = message(err);
      confirmBatch = null;
    } finally {
      undoing = false;
    }
  }

  onMount(() => {
    void load();
  });
</script>

<main class="main">
  <h1>Changes</h1>

  {#if loading}
    <div class="card ask-state" aria-busy="true">
      <p class="muted">Loading changes…</p>
      <div class="skeleton" style="width:50%"></div>
      <br />
      <div class="skeleton"></div>
    </div>
  {:else if error && batches.length === 0}
    <div class="err" role="alert">
      <b>Couldn't load changes.</b>
      {error}
      <button class="btn btn-sm" type="button" onclick={() => void load()}>Retry</button>
    </div>
  {:else}
    {#if error}
      <div class="err" role="alert">{error}</div>
    {/if}

    {#if failed.length > 0}
      <section class="failed-section">
        <h2>Failed notes</h2>
        {#each failed as item (item.note)}
          <div class="card failed-card">
            <p><b>{item.reason}</b></p>
            <p class="muted">
              Note <span class="mono">{item.note}</span>
              · attempt {item.attempts}
              · retries {formatWhen(item.next_retry_at)}
            </p>
          </div>
        {/each}
      </section>
    {/if}

    {#if batches.length === 0}
      <div class="card ask-state">
        <h2>No notes filed yet</h2>
        <p class="muted">
          Capture a note and wait for filing, or open
          <a href="#ask">Ask</a> once facts land.
        </p>
      </div>
    {:else}
      <section class="batch-list">
        {#each batches as batch (batch.batch)}
          <article class="card batch-card {batch.undone ? 'batch-undone' : ''}">
            <div class="batch-head">
              <time class="mono muted" datetime={batch.at}>{formatWhen(batch.at)}</time>
              {#if batch.undone}
                <span class="chip chip-info">Undone</span>
              {/if}
              <span class="spacer"></span>
              {#if batch.can_undo}
                <button
                  class="btn btn-sm"
                  type="button"
                  disabled={undoing}
                  onclick={() => (confirmBatch = batch)}
                >
                  Undo this batch
                </button>
              {/if}
            </div>
            {#each batch.notes as note (note.id)}
              {#if note.preview}
                <p class="note-preview">{note.preview}</p>
              {:else if !batch.facts.length}
                <p class="note-preview">Filed note {note.id}</p>
              {/if}
            {/each}
            {#if batch.facts.length > 0}
              <ul class="fact-lines">
                {#each batch.facts as line, i (i)}
                  <li>{line}</li>
                {/each}
              </ul>
            {/if}
          </article>
        {/each}
      </section>
    {/if}
  {/if}
</main>

{#if confirmBatch}
  <div
    class="scrim"
    role="presentation"
    onclick={() => {
      if (!undoing) confirmBatch = null;
    }}
  ></div>
  <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="undo-title">
    <h2 id="undo-title">Undo this batch?</h2>
    <p class="muted">
      This retracts the facts and entity creates from that filing. You can undo the undo later.
    </p>
    <div class="row">
      <button class="btn" type="button" disabled={undoing} onclick={() => (confirmBatch = null)}>
        Cancel
      </button>
      <button class="btn btn-primary" type="button" disabled={undoing} onclick={() => void confirmUndo()}>
        Undo batch
      </button>
    </div>
  </div>
{/if}
