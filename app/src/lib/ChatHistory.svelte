<script lang="ts">
  import { tick } from "svelte";
  import { indexChats, searchChats, type SessionEntry } from "./chatHistory";

  let { chats, current, disabled, select }: {
    chats: SessionEntry[][];
    current: number;
    disabled: boolean;
    select: (index: number, turn: number) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let input: HTMLInputElement;
  let list: HTMLDivElement;
  let open = $state(false);
  let query = $state("");
  let cursor = $state(0);
  const title = $derived(chats[current]?.[0]?.question || "New chat");
  const index = $derived(open ? indexChats(chats) : []);
  const results = $derived(searchChats(index, query));
  const shortcut = navigator.platform.includes("Mac") ? "⌘K" : "Ctrl K";

  async function show() {
    if (disabled || dialog.open) return;
    query = "";
    cursor = 0;
    open = true;
    await tick();
    dialog.showModal();
    input.focus();
    list.scrollTop = 0;
  }

  function choose(position: number) {
    const result = results[position];
    if (!result || disabled) return;
    dialog.close();
    open = false;
    select(result.index, result.turn);
  }

  function shortcutKey(event: KeyboardEvent) {
    if (disabled || event.defaultPrevented || event.isComposing || event.repeat || event.altKey || event.shiftKey) return;
    if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "k") return;
    if (document.querySelector("dialog[open]")) return;
    event.preventDefault();
    void show();
  }

  function navigate(event: KeyboardEvent) {
    if (event.isComposing || !results.length) return;
    if (event.key === "Enter") {
      event.preventDefault();
      choose(cursor);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      cursor = (cursor + (event.key === "ArrowDown" ? 1 : -1) + results.length) % results.length;
      list.children[cursor]?.scrollIntoView({ block: "nearest" });
    }
  }
</script>

<svelte:window onkeydown={shortcutKey} />

{#snippet searchIcon()}
  <svg width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true">
    <circle cx="8.5" cy="8.5" r="5.8" /><path d="m13 13 4.5 4.5" stroke-linecap="round" />
  </svg>
{/snippet}

<button class="trigger btn btn-sm" type="button" {disabled} onclick={show}
  title={"Search chats (" + shortcut + ")"} aria-haspopup="dialog" aria-label={"Search chat history, current chat: " + title}>
  {@render searchIcon()}
  <span>{title}</span>
  <kbd>{shortcut}</kbd>
</button>

<dialog bind:this={dialog} aria-labelledby="history-title" onclose={() => open = dialog.open}>
  <header>
    <h2 id="history-title">Chat history</h2>
    <span class="muted" role="status">{results.length} {results.length === 1 ? "chat" : "chats"}</span>
    <button type="button" class="close" aria-label="Close chat history" onclick={() => dialog.close()}>×</button>
  </header>
  <div class="search">
    {@render searchIcon()}
    <input bind:this={input} bind:value={query} placeholder="Search questions and answers…"
      role="combobox" aria-label="Search chats" aria-expanded={open} aria-autocomplete="list"
      aria-controls="history-results" aria-activedescendant={results[cursor] ? "history-" + cursor : undefined}
      oninput={() => { cursor = 0; list.scrollTop = 0; }} onkeydown={navigate} />
    {#if query}
      <button type="button" onclick={() => { query = ""; cursor = 0; list.scrollTop = 0; input.focus(); }}>Clear</button>
    {/if}
  </div>
  <div class="results" bind:this={list} id="history-results" role="listbox" aria-label="Conversations">
    {#each results as result, i (result.index)}
      <button type="button" id={"history-" + i} role="option" aria-selected={cursor === i}
        tabindex="-1" onclick={() => choose(i)}>
        <span class="heading">
          <strong>{result.title}</strong>
          {#if result.index === current}<span class="chip chip-ok">Current</span>{/if}
          {#if result.turns > 1}<small>{result.turns} questions</small>{/if}
        </span>
        {#if result.preview}<span class="excerpt">{result.preview}</span>{/if}
      </button>
    {/each}
  </div>
  {#if !results.length}
    <p role="status">No chats found. Try another name or keyword.</p>
  {/if}
  <footer><span>↑ ↓ Navigate</span><span>Enter to open</span><span>Esc to close</span></footer>
</dialog>

<style>
  .trigger { flex: 1; min-width: 0; color: var(--muted); }
  .trigger span, strong, .excerpt { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .trigger span { flex: 1; color: var(--ink); text-align: left; font-size: 13px; }
  .trigger kbd { font-size: 11px; padding: 1px 4px; }
  svg { flex: none; }
  dialog { padding: 0; width: min(570px, 94vw); max-height: 80dvh; border: 1px solid var(--line); border-radius: 16px; color: var(--ink); background: var(--surface); box-shadow: 0 20px 65px #0003; }
  dialog[open] { display: flex; flex-direction: column; }
  dialog::backdrop { background: rgb(20 18 15 / 38%); }
  header, footer, .heading, .search { display: flex; align-items: center; gap: 10px; }
  header { padding: 14px 18px 10px; font-size: 12px; }
  h2 { font-size: 17px; }
  dialog button { color: inherit; background: transparent; border: 0; cursor: pointer; }
  .close { margin-left: auto; border-radius: 6px; width: 30px; height: 30px; font-size: 22px; color: var(--muted); }
  .close:hover { background: var(--line-soft); }
  .search { margin: 0 18px 12px; padding: 0 12px; border: 1px solid var(--line-strong); border-radius: 9px; background: var(--field); color: var(--muted); }
  .search:focus-within { border-color: var(--accent); box-shadow: 0 0 0 2px var(--accent-soft); }
  input { flex: 1; min-width: 0; height: 42px; border: none; outline: none; color: var(--ink); background: transparent; }
  .search button { font-size: 12px; color: var(--accent-ink); }
  .results { overflow-y: auto; overscroll-behavior: contain; padding: 0 10px; max-height: 48dvh; }
  .results button { width: 100%; text-align: left; display: grid; grid-template-columns: minmax(0, 1fr); gap: 5px; padding: 12px; border-radius: 9px; }
  .results button:hover { background: var(--surface-sunk); }
  .results button[aria-selected=true] { background: var(--accent-soft); box-shadow: inset 3px 0 var(--accent); }
  strong { font-weight: 600; }
  .heading small { margin-left: auto; flex: none; }
  .heading small, .excerpt, p, footer { color: var(--muted); }
  .excerpt { font-size: 13px; }
  p { padding: 28px 16px; text-align: center; }
  footer { padding: 12px 20px; margin-top: 10px; gap: 18px; border-top: 1px solid var(--line); font-size: 12px; flex-wrap: wrap; }
  @media (max-width: 560px) { .trigger kbd { display: none; } }
</style>
