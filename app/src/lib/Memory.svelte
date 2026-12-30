<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import {
    memoryDecide, memoryEdit, memoryIdentityPreview, memoryList, memoryMerge, memoryPreview,
    memoryRegistryDecide, memoryRegistryPreview, summariesList, summariesRegenerate, undoBatch,
    type AssertionBody, type DecisionPreview, type IdentityImpact, type InspectSummary, type MemoryEntry, type MemoryFilter, type MemoryList,
    type RegistryAction, type RegistryPreview,
  } from "./commands";
  import { errorMessage, identityChanges, needsRefresh } from "./memory";
  import Discoveries from "./Discoveries.svelte";

  let { revision }: { revision: number } = $props();
  const kinds: Record<string, string> = {
    alias: "Alias", terminology: "Learned term", exclusion: "Exclusion", entity: "Inferred entity",
    hierarchy: "Parent link", relationship: "Relationship", preference: "Preference", supersession: "Supersession",
  };
  type Action = "Confirm" | "Reject" | "Forget" | "Exclude" | "Edit";
  type Review =
    | { kind: "claim"; action: Action; preview: DecisionPreview; entry: MemoryEntry }
    | { kind: "registry"; action: Action; preview: RegistryPreview; decision: RegistryAction }
    | { kind: "merge"; impact: IdentityImpact }
    | { kind: "undo"; batch: string; label: string };

  let result = $state<MemoryList | null>(null);
  let summaries = $state<InspectSummary[]>([]);
  let project = $state("");
  let kind = $state("");
  let confirmed = $state("");
  let search = $state("");
  let mergeFrom = $state("");
  let mergeInto = $state("");
  let editValue = $state("");
  let editFrom = $state("");
  let editTo = $state("");
  let editReason = $state("");
  let review = $state<Review | null>(null);
  let saved = $state<{ batch: string; label: string } | null>(null);
  let notice = $state("");
  let busy = $state(false);
  let saving = $state(false);
  let stale = $state(false);
  let excludeOnForget = $state(false);
  let error = $state("");
  let previewError = $state("");
  let dialog: HTMLDialogElement;
  let heading: HTMLHeadingElement;
  let pageHeading: HTMLHeadingElement;
  let opener: HTMLElement | null = null;
  let request = 0;
  onDestroy(() => { request++; });

  const entities = $derived(result ? [...result.entities.people, ...result.entities.projects, ...result.entities.items] : []);
  const names = $derived(new Map(entities.map(e => [e.id, e.name])));
  const name = (id: string) => names.get(id) ?? id;
  const mergeKind = $derived(entities.find(e => e.id === mergeFrom)?.kind);
  const candidateBody = $derived(review?.kind === "claim" ? review.preview.body : null);
  const editedBody = $derived.by((): AssertionBody | null => {
    const body = candidateBody;
    if (!body) return null;
    if ("value" in body) return editValue.trim() ? { ...body, value: editValue.trim() } : null;
    if (body.kind === "supersedes") {
      return editFrom.trim() && editTo.trim() && editFrom.trim() !== editTo.trim()
        ? { ...body, from: editFrom.trim(), to: editTo.trim() } : null;
    }
    if (!editFrom || editFrom === editTo) return null;
    if (body.kind === "blocked_by") {
      return editTo || editReason.trim() ? { ...body, from: editFrom, to: editTo || null, reason: editReason.trim() || null } : null;
    }
    return editTo ? { ...body, from: editFrom, to: editTo } : null;
  });

  function filter(): MemoryFilter {
    return {
      project: project || undefined,
      kind: kind || undefined,
      confirmed: confirmed === "" ? undefined : confirmed === "yes",
      search: search.trim() || undefined,
    };
  }

  function summariesForProject(rows: InspectSummary[], selected: string) {
    if (!selected) return rows;
    return rows.filter(summary => summary.project === selected || (!summary.project && summary.scope === selected));
  }

  async function load(query: MemoryFilter) {
    const version = ++request;
    try {
      const next = await memoryList(query);
      let nextSummaries: InspectSummary[] = [];
      try {
        nextSummaries = summariesForProject(await summariesList(), query.project ?? "");
      } catch {
        nextSummaries = [];
      }
      if (version === request) {
        result = next;
        summaries = nextSummaries;
        error = "";
      }
    } catch (err) {
      if (version === request) error = errorMessage(err);
    }
  }

  $effect(() => {
    void revision;
    const query = filter();
    void load(query);
  });

  async function openReview(next: Review) {
    review = next;
    stale = false;
    excludeOnForget = false;
    previewError = "";
    busy = false;
    await tick();
    if (!dialog?.isConnected) return;
    dialog.showModal();
    heading.focus();
  }

  async function regenerateSummary(summary: InspectSummary) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      summaries = summariesForProject(
        await summariesRegenerate(summary.scope, summary.window[0], summary.window[1]),
        project,
      );
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }

  async function inspect(entry: MemoryEntry, action: Action) {
    if (busy) return;
    opener = document.activeElement as HTMLElement | null;
    busy = true;
    error = "";
    try {
      if (!entry.assertion) {
        const preview = await memoryRegistryPreview(entry.key);
        const decision = preview.actions.find(candidate => candidate === action.toLowerCase());
        if (!decision) throw Error("Refresh required: that action is no longer available.");
        await openReview({ kind: "registry", action, preview, decision });
        return;
      }
      const preview = await memoryPreview([entry.assertion]);
      const candidate = preview.candidates[0];
      if (!candidate || candidate.assertion !== entry.assertion) throw Error("Refresh required: the memory item changed.");
      const body = preview.body;
      editValue = body && "value" in body ? body.value : "";
      editFrom = body && "from" in body ? body.from : "";
      editTo = body && "to" in body ? body.to ?? "" : "";
      editReason = body?.kind === "blocked_by" ? body.reason ?? "" : "";
      await openReview({ kind: "claim", action, preview, entry: candidate });
    } catch (err) {
      const text = errorMessage(err);
      if (needsRefresh(text)) await load(filter());
      error = text;
    } finally {
      busy = false;
    }
  }

  async function previewMerge() {
    if (busy || !mergeFrom || !mergeInto) return;
    opener = document.activeElement as HTMLElement | null;
    busy = true;
    error = "";
    try {
      await openReview({ kind: "merge", impact: await memoryIdentityPreview(mergeFrom, mergeInto) });
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }

  function previewUndo(batch: string, label: string) {
    opener = document.activeElement as HTMLElement | null;
    void openReview({ kind: "undo", batch, label });
  }

  async function saveReview() {
    if (saving || stale || !review) return;
    const current = review;
    saving = true;
    previewError = "";
    try {
      if (current.kind === "undo") {
        await undoBatch(current.batch);
        saved = null;
        notice = "Batch undone.";
      } else if (current.kind === "merge") {
        if (!current.impact.compatible || current.impact.cycle_risk) return;
        const { batch } = await memoryMerge(current.impact);
        saved = { batch, label: `Merge ${current.impact.from_name} into ${current.impact.into_name}` };
        mergeFrom = mergeInto = "";
      } else if (current.kind === "registry") {
        const { preview, decision } = current;
        const exclude = decision === "forget" && excludeOnForget && preview.actions.includes("exclude");
        const { batch } = await memoryRegistryDecide(preview.entry.key, preview.revision, exclude ? "exclude" : decision);
        saved = { batch, label: `${current.action}: ${preview.entry.belief}` };
      } else {
        const { preview, action, entry } = current;
        const ids = [...preview.candidate_ids];
        let batch: string;
        if (action === "Edit") {
          if (!editedBody) return;
          ({ batch } = await memoryEdit(preview.revision, ids[0], editedBody));
        } else {
          if (action === "Exclude" && !preview.offer_exclusion) return;
          ({ batch } = await memoryDecide({
            expected_revision: preview.revision, candidate_ids: ids,
            confirm: action === "Confirm" ? ids : [],
            reject: action === "Reject" || (action === "Exclude" && !entry.confirmed) ? ids : [],
            forget: action === "Forget" || (action === "Exclude" && entry.confirmed) ? ids : [],
            exclude: action === "Exclude" || (action === "Forget" && preview.offer_exclusion && excludeOnForget),
          }));
        }
        saved = { batch, label: `${action}: ${entry.belief}` };
      }
      if (current.kind !== "undo") notice = "";
      dialog.close();
      await load(filter());
      pageHeading?.focus();
    } catch (err) {
      previewError = errorMessage(err);
      stale = needsRefresh(previewError);
      if (stale) await load(filter());
    } finally {
      saving = false;
    }
  }
</script>

<main class="main memory">
  <h1 tabindex="-1" bind:this={pageHeading}>Memory</h1>
  <p class="muted">Inspect what Pith has learned. Forgetting, excluding, editing and undoing change what Pith uses;
    they do not delete source notes or remove anything from Git history.</p>
  {#if notice}<p class="muted" role="status">{notice}</p>{/if}
  <Discoveries {revision} />
  {#if summaries.length}
    <section class="card" aria-label="Current summaries">
      <h2>Current summaries</h2>
      <p class="muted">These accounts cite original notes. They disappear when their support changes.</p>
      {#each summaries as summary (summary.id)}
        <article class="belief">
          <p class="muted"><strong>Updated:</strong> {Date.parse(summary.updated_at) === 0 ? "Unknown" : new Date(summary.updated_at).toLocaleString()}</p>
          <p class="muted"><strong>Uncertainty:</strong> {summary.uncertainty ? "Some sentences are inferred or disputed" : "Observed and planned evidence only"}</p>
          {#each summary.sentences as sentence}
            <p>{sentence.text}{#if sentence.uncertain} <span class="muted">(uncertain)</span>{/if}</p>
            {#each sentence.notes as note}
              <a href={"#library?note=" + encodeURIComponent(note)}>Source note</a>
            {/each}
          {/each}
          <button class="btn btn-sm" type="button" disabled={busy} onclick={() => void regenerateSummary(summary)}>Regenerate</button>
        </article>
      {/each}
    </section>
  {/if}
  {#if saved}
    <div class="card row">
      <span role="status">Saved: {saved.label}</span>
      <button class="btn btn-sm" type="button" onclick={() => saved && previewUndo(saved.batch, saved.label)}>Undo</button>
    </div>
  {/if}
  <div class="card filters" aria-label="Memory filters" role="group">
    <label class="lbl">Project
      <select class="field" bind:value={project}>
        <option value="">All projects</option>
        {#each result?.entities.projects ?? [] as entry (entry.id)}
          <option value={entry.id}>{entry.name}</option>
        {/each}
      </select>
    </label>
    <label class="lbl">Type
      <select class="field" bind:value={kind}>
        <option value="">All types</option>
        {#each Object.entries(kinds) as [id, label]}<option value={id}>{label}</option>{/each}
      </select>
    </label>
    <label class="lbl">Confirmation
      <select class="field" bind:value={confirmed}>
        <option value="">Any confirmation</option>
        <option value="yes">Confirmed</option>
        <option value="no">Unconfirmed</option>
      </select>
    </label>
    <label class="lbl">Search memory
      <input class="field" type="search" bind:value={search} />
    </label>
  </div>
  {#if error}
    <div class="err" role="alert">{error}
      <button class="btn btn-sm" type="button" onclick={() => void load(filter())}>Refresh memory</button>
    </div>
  {/if}
  {#if !result && !error}
    <p class="muted" role="status">Loading memory…</p>
  {:else if result}
    {#if !result.writable}
      <p class="muted">This knowledge base does not use learned memory assertions. Inferred entities can still be reviewed in <a href="#questions">Questions</a>.</p>
    {/if}
    {#if entities.length > 1}
      <details class="card">
        <summary>Merge identities</summary>
        <p class="muted">Use this only when two names refer to the same person, project or item.</p>
        <div class="filters">
          <label class="lbl">Merge from
            <select class="field" bind:value={mergeFrom} onchange={() => mergeInto = ""}>
              <option value="">Choose an identity</option>
              {#each entities as e (e.id)}<option value={e.id}>{e.name} ({e.kind})</option>{/each}
            </select>
          </label>
          <label class="lbl">Keep identity
            <select class="field" bind:value={mergeInto} disabled={!mergeFrom}>
              <option value="">Choose an identity</option>
              {#each entities.filter(e => e.kind === mergeKind && e.id !== mergeFrom) as e (e.id)}
                <option value={e.id}>{e.name}</option>
              {/each}
            </select>
          </label>
        </div>
        <button class="btn btn-sm" type="button" disabled={busy || !mergeFrom || !mergeInto} onclick={() => void previewMerge()}>Preview merge</button>
      </details>
    {/if}
    {#if result.entries.length === 0}
      <p class="muted" role="status">No memory entries match these filters.</p>
    {/if}
    {#each result.entries as entry (entry.key)}
      <article class="card belief">
        <div class="row">
          <span class="chip chip-info">{kinds[entry.kind] ?? entry.kind}</span>
          <span class="chip {entry.active && entry.confirmed ? 'chip-ok' : 'chip-warn'}">
            {entry.active ? (entry.confirmed ? "Confirmed" : "Unconfirmed") : entry.confirmed ? "Confirmed · inactive" : "Inactive"}
          </span>
        </div>
        <h2>{entry.belief}</h2>
        <p class="muted"><strong>Why:</strong> {[entry.reason, entry.basis, entry.origin !== entry.basis ? entry.origin : null].filter(Boolean).join(" · ") || "No reason recorded"}</p>
        <p class="muted"><strong>Scope:</strong> {entry.project ? name(entry.project) : "No project scope"}</p>
        <p class="muted"><strong>Last change:</strong> {Date.parse(entry.at) === 0 ? "Unknown" : new Date(entry.at).toLocaleString()}</p>
        {#if entry.affected.length}
          <p class="muted"><strong>Affected:</strong> {entry.affected.map(name).join(", ")}</p>
        {/if}
        {#each entry.excerpts as excerpt}
          <blockquote class:historical={excerpt.historical}>
            {#if excerpt.historical}<span class="muted">Historical:</span> {/if}“{excerpt.quote}” <a href={"#library?note=" + encodeURIComponent(excerpt.note)}>Source note</a>
          </blockquote>
        {/each}
        <div class="row">
          {#if entry.kind === "exclusion"}
            {#if entry.batch && result.undoable.includes(entry.batch)}
              {@const batch = entry.batch}
              <button class="btn btn-sm" type="button" disabled={busy}
                onclick={() => previewUndo(batch, entry.belief)}>Undo exclusion</button>
            {/if}
          {:else if result.writable && entry.assertion}
            {#each (["Confirm", "Edit", "Reject", "Forget", "Exclude"] as const) as action}
              {#if (action !== "Exclude" || entry.offer_exclusion)
                && (action !== "Confirm" || !entry.confirmed || !entry.active)
                && (action !== "Edit" || entry.assertion)}
                <button class="btn btn-sm" type="button" disabled={busy} onclick={() => void inspect(entry, action)}>{action}</button>
              {/if}
            {/each}
          {:else if entry.kind === "entity"}
            <button class="btn btn-sm" type="button" disabled={busy} onclick={() => void inspect(entry, "Confirm")}>Confirm</button>
            <button class="btn btn-sm" type="button" disabled={busy} onclick={() => void inspect(entry, "Reject")}>Reject</button>
          {:else if entry.key.startsWith("registry-alias:")}
            <button class="btn btn-sm" type="button" disabled={busy} onclick={() => void inspect(entry, "Forget")}>Forget</button>
          {/if}
        </div>
      </article>
    {/each}
    <p class="muted">Review or undo earlier decisions in <a href="#changes">Changes</a>.</p>
  {/if}
</main>

<dialog class="owner-review" bind:this={dialog} aria-labelledby="memory-review"
  oncancel={(event) => { if (saving) event.preventDefault(); }}
  onclose={(event) => {
    if (event.currentTarget.open) return;
    review = null;
    if (!saving) opener?.focus();
  }}>
  <h2 id="memory-review" tabindex="-1" bind:this={heading}>
    {review?.kind === "claim" || review?.kind === "registry" ? `${review.action} memory` : review?.kind === "merge" ? "Review identity merge" : "Review undo"}
  </h2>
  {#if review?.kind === "claim"}
    <p>{review.entry.belief}</p>
    <p class="muted">Scope: {review.entry.project ? name(review.entry.project) : "No project scope"}</p>
    {#if review.action === "Edit" && candidateBody}
      {#if "value" in candidateBody}
        <label class="lbl">New wording <input class="field" bind:value={editValue} disabled={saving} /></label>
      {:else if candidateBody.kind === "supersedes"}
        <label class="lbl">From assertion <input class="field" bind:value={editFrom} disabled={saving} /></label>
        <label class="lbl">To assertion <input class="field" bind:value={editTo} disabled={saving} /></label>
      {:else}
        <label class="lbl">From item
          <select class="field" bind:value={editFrom} disabled={saving}>
            {#each result?.entities.items ?? [] as e (e.id)}<option value={e.id}>{e.name}</option>{/each}
          </select>
        </label>
        <label class="lbl">To item
          <select class="field" bind:value={editTo} disabled={saving}>
            {#if candidateBody.kind === "blocked_by"}<option value="">No item</option>{/if}
            {#each (result?.entities.items ?? []).filter(e => e.id !== editFrom) as e (e.id)}
              <option value={e.id}>{e.name}</option>
            {/each}
          </select>
        </label>
        {#if candidateBody.kind === "blocked_by"}
          <label class="lbl">Reason <input class="field" bind:value={editReason} disabled={saving} /></label>
        {/if}
      {/if}
      <p class="muted">The new version replaces this belief and retains its sources.</p>
    {:else if review.action === "Exclude"}
      <p>Remove this belief from use and prevent Pith from relearning it in this scope.</p>
    {:else if review.action === "Forget" || review.action === "Reject"}
      <p>{review.action === "Forget" ? "Stop using this belief" : "Mark this belief as incorrect"}.</p>
      {#if review.action === "Forget" && review.preview.offer_exclusion}
        <label><input type="checkbox" bind:checked={excludeOnForget} disabled={saving} />
          Also exclude this belief from relearning in this scope</label>
      {/if}
    {/if}
  {:else if review?.kind === "registry"}
    <p>{review.preview.entry.belief}</p>
    {#each review.preview.entry.excerpts as excerpt}
      <blockquote class:historical={excerpt.historical}>
        {#if excerpt.historical}<span class="muted">Historical:</span> {/if}“{excerpt.quote}”
      </blockquote>
    {/each}
    {#if review.decision === "confirm"}
      <p>Accept this identity without merging it with another one.</p>
    {:else if review.decision === "reject"}
      <p>Remove this inferred identity from the registry. Existing facts and notes are retained.</p>
    {:else}
      <p>Stop using this alternate name for the identity.</p>
      {#if review.preview.actions.includes("exclude")}
        <label><input type="checkbox" bind:checked={excludeOnForget} disabled={saving} />
          Also exclude this alternate name for this identity across projects</label>
      {/if}
    {/if}
  {:else if review?.kind === "merge"}
    <p>Merge <strong>{review.impact.from_name}</strong> into <strong>{review.impact.into_name}</strong>.</p>
    <ul>{#each identityChanges(review.impact, name) as line}<li>{line}</li>{/each}</ul>
    {#if review.impact.affected_facts.length || review.impact.affected_relationships.length}
      <details><summary>Affected IDs</summary>
        <p>Facts: {review.impact.affected_facts.join(", ") || "none"}</p>
        <p>Relationships: {review.impact.affected_relationships.join(", ") || "none"}</p>
      </details>
    {/if}
    {#each review.impact.warnings as warning}<p class="form-error">{warning}</p>{/each}
  {:else if review?.kind === "undo"}
    <p>{review.label}</p>
    <p>This reverses the whole owning batch. You can undo that reversal in Changes.</p>
  {/if}
  <p class="muted">Source notes and Git history are retained.</p>
  {#if previewError}<p class="form-error" role="alert">{previewError}</p>{/if}
  <div class="row">
    <button class="btn" type="button" disabled={saving} onclick={() => dialog.close()}>Cancel</button>
    <button class="btn btn-primary" type="button" onclick={() => void saveReview()}
      disabled={saving || stale
        || (review?.kind === "claim" && ((review.action === "Edit" && !editedBody) || (review.action === "Exclude" && !review.preview.offer_exclusion)))
        || (review?.kind === "merge" && (!review.impact.compatible || review.impact.cycle_risk))}>
      {saving ? "Saving…" : "Save"}
    </button>
  </div>
</dialog>

<style>
  .memory, .belief { overflow-wrap: anywhere; }
  .filters { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(150px, 100%), 1fr)); gap: 12px; }
  select { min-width: 0; }
  .belief { display: grid; gap: 8px; }
  .belief h2 { font-size: 16px; }
  blockquote { margin: 0; padding: 5px 10px; border-left: 2px solid var(--line); }
  details > :not(summary) { margin-top: 10px; }
</style>
