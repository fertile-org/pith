<script lang="ts">
  import { onMount } from "svelte";
  import {
    libraryEntities,
    libraryEntityFacts,
    libraryLedger,
    libraryNoteFacts,
    libraryResolveCite,
    librarySearch,
    libraryStatePage,
    type EntityLists,
    type EntityRow,
    type FactLine,
    type LedgerDay,
    type SearchHit,
  } from "./commands";
  import {
    formatNoteTime,
    inboxPathLooksLike,
    noteIdFromSearchHit,
    renderMarkdown,
    resolveKbPath,
    statusChip,
  } from "./libraryHelpers";

  type Props = { focusNoteId?: string | null };
  let { focusNoteId = null }: Props = $props();

  const SHARED_PAGES = [
    { path: "index.md", label: "index.md" },
    { path: "state/decisions.md", label: "decisions" },
    { path: "state/metrics.md", label: "metrics" },
    { path: "state/ideas.md", label: "ideas" },
  ] as const;

  let days = $state<LedgerDay[]>([]);
  let entities = $state<EntityLists | null>(null);
  let loading = $state(true);
  let error = $state("");
  let query = $state("");
  let hits = $state<SearchHit[]>([]);
  let searching = $state(false);
  let searchError = $state("");
  let expanded = $state<Set<string>>(new Set());
  let factCache = $state<Record<string, FactLine[]>>({});
  let factLoading = $state<string | null>(null);
  let selectedNote = $state<string | null>(null);

  let previewPath = $state<string | null>(null);
  let previewTitle = $state("");
  let previewMd = $state("");
  let previewHtml = $state("");
  let previewFacts = $state<FactLine[]>([]);
  let previewEmpty = $state("");
  let previewBusy = $state(false);
  let previewError = $state("");

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  async function load() {
    loading = true;
    error = "";
    try {
      const [ledger, ents] = await Promise.all([libraryLedger(), libraryEntities()]);
      days = ledger;
      entities = ents;
    } catch (err) {
      error = message(err);
    } finally {
      loading = false;
    }
  }

  async function runSearch() {
    const q = query.trim();
    searchError = "";
    if (!q) {
      hits = [];
      return;
    }
    searching = true;
    try {
      hits = await librarySearch(q, 40);
    } catch (err) {
      searchError = message(err);
      hits = [];
    } finally {
      searching = false;
    }
  }

  async function toggleNote(id: string) {
    const next = new Set(expanded);
    if (next.has(id)) {
      next.delete(id);
      expanded = next;
      return;
    }
    next.add(id);
    expanded = next;
    selectedNote = id;
    if (!factCache[id]) {
      factLoading = id;
      try {
        factCache = { ...factCache, [id]: await libraryNoteFacts(id) };
      } catch (err) {
        error = message(err);
      } finally {
        factLoading = null;
      }
    }
  }

  async function focusNote(id: string) {
    selectedNote = id;
    const next = new Set(expanded);
    next.add(id);
    expanded = next;
    if (!factCache[id]) {
      try {
        factCache = { ...factCache, [id]: await libraryNoteFacts(id) };
      } catch {
        /* ledger still usable */
      }
    }
    requestAnimationFrame(() => {
      document.getElementById(`note-${id}`)?.scrollIntoView({ block: "center", behavior: "smooth" });
    });
  }

  async function openStatePath(path: string, title?: string) {
    previewBusy = true;
    previewError = "";
    previewEmpty = "";
    previewFacts = [];
    previewPath = path;
    previewTitle = title ?? path;
    previewMd = "";
    previewHtml = "";
    try {
      const md = await libraryStatePage(path);
      previewMd = md;
      previewHtml = renderMarkdown(md);
    } catch (err) {
      const text = message(err);
      if (text.includes("not found") || text.includes("No such file")) {
        previewEmpty = "No generated state page for this path yet. Run rebuild / wait for filing.";
      } else {
        previewError = text;
      }
    } finally {
      previewBusy = false;
    }
  }

  async function openEntity(row: EntityRow) {
    previewBusy = true;
    previewError = "";
    previewEmpty = "";
    previewFacts = [];
    previewPath = row.state_path;
    previewTitle = row.name;
    previewMd = "";
    previewHtml = "";
    try {
      if (row.state_path) {
        try {
          const md = await libraryStatePage(row.state_path);
          previewMd = md;
          previewHtml = renderMarkdown(md);
          return;
        } catch (err) {
          const text = message(err);
          if (!(text.includes("not found") || text.includes("No such file"))) {
            previewError = text;
            return;
          }
        }
      }
      previewFacts = await libraryEntityFacts(row.id);
      if (row.kind === "project") {
        previewEmpty =
          previewFacts.length === 0
            ? "No generated state page for projects, and no facts name this project yet."
            : "No generated state page for projects. Showing facts that name this project.";
      } else {
        previewEmpty =
          previewFacts.length === 0
            ? "No generated state page yet, and no facts name this entity."
            : "No generated state page yet. Showing related facts.";
      }
    } catch (err) {
      previewError = message(err);
    } finally {
      previewBusy = false;
    }
  }

  function onPreviewClick(event: MouseEvent) {
    const t = event.target;
    if (!(t instanceof HTMLElement)) return;
    const a = t.closest("a[data-md-path]");
    if (!(a instanceof HTMLAnchorElement)) return;
    event.preventDefault();
    const href = a.getAttribute("data-md-path");
    if (!href || !previewPath) return;
    const resolved = resolveKbPath(previewPath, href);
    if (!resolved) return;
    if (inboxPathLooksLike(resolved)) {
      // Inbox day files are not individual notes — leave a clear no-op message.
      previewError = "Inbox day files open in the ledger by note; use a citation or search to jump to a note.";
      return;
    }
    void openStatePath(resolved);
  }

  async function onHit(hit: SearchHit) {
    const noteId = noteIdFromSearchHit(hit);
    if (noteId) {
      await focusNote(noteId);
      return;
    }
    if (hit.kind === "fact") {
      try {
        const { note_id } = await libraryResolveCite(hit.id);
        await focusNote(note_id);
      } catch (err) {
        searchError = message(err);
      }
    }
  }

  onMount(() => {
    void load().then(() => {
      if (focusNoteId) void focusNote(focusNoteId);
    });
  });

  $effect(() => {
    if (focusNoteId && !loading && days.length > 0) {
      void focusNote(focusNoteId);
    }
  });
</script>

<div class="library">
  <section class="library-main" aria-label="Inbox ledger">
    <div class="library-head">
      <h1>Library</h1>
      <label class="sr-only" for="library-search">Search notes</label>
      <input
        id="library-search"
        class="field library-search"
        type="search"
        placeholder="Search notes and facts…"
        bind:value={query}
        oninput={() => void runSearch()}
      />
    </div>

    <div class="readonly-banner muted" role="note">
      Notes are append-only. The agent files them into state; it never edits or deletes raw notes.
    </div>

    {#if loading}
      <div class="card ask-state" aria-busy="true">
        <p class="muted">Loading library…</p>
        <div class="skeleton" style="width:55%"></div>
        <br />
        <div class="skeleton"></div>
      </div>
    {:else if error}
      <div class="err" role="alert">
        <b>Couldn't load the library.</b>
        {error}
        <button class="btn btn-sm" type="button" onclick={() => void load()}>Retry</button>
      </div>
    {:else}
      {#if query.trim()}
        <div class="search-hits card">
          {#if searching}
            <p class="muted">Searching…</p>
          {:else if searchError}
            <p class="form-error" role="alert">{searchError}</p>
          {:else if hits.length === 0}
            <p class="muted">No matches.</p>
          {:else}
            <ul class="hit-list">
              {#each hits as hit (hit.kind + hit.id)}
                <li>
                  <button class="hit" type="button" onclick={() => void onHit(hit)}>
                    <span class="mono muted">{hit.kind}</span>
                    <span class="mono">{hit.id}</span>
                    <span>{hit.snippet}</span>
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}

      {#if days.length === 0}
        <div class="card ask-state">
          <h2>No notes yet</h2>
          <p class="muted">Capture something and it will show up here by day.</p>
        </div>
      {:else}
        {#each days as day (day.date)}
          <section class="ledger-day">
            <h2>{day.label}</h2>
            <div class="card ledger-card">
              {#each day.notes as note (note.id)}
                {@const chip = statusChip(note.status)}
                <div
                  class="ledger-row"
                  class:selected={selectedNote === note.id}
                  id={"note-" + note.id}
                >
                  <button class="ledger-toggle" type="button" onclick={() => void toggleNote(note.id)}>
                    <time datetime={note.captured_at}>{formatNoteTime(note.captured_at)}</time>
                    <div class="ledger-body">
                      <div class="text">{note.text}</div>
                      <div class="tags">
                        <span class="chip chip-{chip.tone}">{chip.label}</span>
                        <span class="mono muted" style="font-size:11px">{note.device}</span>
                      </div>
                    </div>
                  </button>
                  {#if expanded.has(note.id)}
                    <div class="ledger-facts">
                      {#if factLoading === note.id}
                        <p class="muted">Loading facts…</p>
                      {:else if (factCache[note.id] ?? []).length === 0}
                        <p class="muted">No facts from this note.</p>
                      {:else}
                        <ul class="fact-lines">
                          {#each factCache[note.id] as line (line.id)}
                            <li>{line.text}</li>
                          {/each}
                        </ul>
                      {/if}
                    </div>
                  {/if}
                </div>
              {/each}
            </div>
          </section>
        {/each}
      {/if}
    {/if}
  </section>

  <aside class="library-preview" aria-label="State preview">
    <div class="preview-nav">
      <span class="eyebrow">Pages</span>
      <div class="preview-links">
        {#each SHARED_PAGES as page (page.path)}
          <button class="btn btn-sm" type="button" onclick={() => void openStatePath(page.path, page.label)}>
            {page.label}
          </button>
        {/each}
      </div>
      {#if entities}
        <span class="eyebrow">People</span>
        <div class="entity-list">
          {#each entities.people as row (row.id)}
            <button class="entity-btn" type="button" onclick={() => void openEntity(row)}>{row.name}</button>
          {:else}
            <span class="muted">None yet</span>
          {/each}
        </div>
        <span class="eyebrow">Projects</span>
        <div class="entity-list">
          {#each entities.projects as row (row.id)}
            <button class="entity-btn" type="button" onclick={() => void openEntity(row)}>{row.name}</button>
          {:else}
            <span class="muted">None yet</span>
          {/each}
        </div>
        <span class="eyebrow">Items</span>
        <div class="entity-list">
          {#each entities.items as row (row.id)}
            <button class="entity-btn" type="button" onclick={() => void openEntity(row)}>{row.name}</button>
          {:else}
            <span class="muted">None yet</span>
          {/each}
        </div>
      {/if}
    </div>

    <div class="preview-pane">
      {#if previewBusy}
        <p class="muted">Loading…</p>
      {:else if previewError}
        <div class="err" role="alert">{previewError}</div>
      {:else if previewHtml}
        <span class="mono muted" style="font-size:12px">{previewPath}</span>
        <div class="md" role="presentation" onclick={onPreviewClick}>{@html previewHtml}</div>
      {:else if previewEmpty || previewFacts.length}
        <span class="mono muted" style="font-size:12px">{previewTitle}</span>
        {#if previewEmpty}
          <p class="muted">{previewEmpty}</p>
        {/if}
        {#if previewFacts.length}
          <ul class="fact-lines">
            {#each previewFacts as line (line.id)}
              <li>{line.text}</li>
            {/each}
          </ul>
        {/if}
      {:else}
        <p class="muted">Open a person, item, or shared page to preview generated Markdown.</p>
      {/if}
    </div>
  </aside>
</div>
