<script lang="ts">
  import { onMount, tick } from "svelte";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { reloadTheme } from "./theme";
  import { captureHide, noteAdd } from "./commands";

  let text = $state("");
  let error = $state("");
  let busy = $state(false);
  let area: HTMLTextAreaElement | undefined = $state();
  let clock = $state("");

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  function tickClock() {
    const now = new Date();
    clock = now.toTimeString().slice(0, 5);
  }

  async function focusInput() {
    error = "";
    await tick();
    area?.focus();
  }

  async function save() {
    if (busy) return;
    if (!text.trim()) return;
    busy = true;
    error = "";
    try {
      await noteAdd(text);
      text = "";
      await captureHide();
    } catch (err) {
      error = message(err);
    } finally {
      busy = false;
    }
  }

  async function cancel() {
    text = "";
    error = "";
    await captureHide();
  }

  function onKeydown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      void cancel();
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void save();
    }
  }

  onMount(() => {
    document.documentElement.classList.add("capture-window");
    tickClock();
    const timer = setInterval(tickClock, 30_000);
    const stops: UnlistenFn[] = [];
    let dead = false;
    void listen("capture-shown", () => {
      reloadTheme();
      void focusInput();
    }).then((unlisten) => {
      if (dead) unlisten();
      else stops.push(unlisten);
    });
    void focusInput();
    return () => {
      dead = true;
      clearInterval(timer);
      document.documentElement.classList.remove("capture-window");
      for (const stop of stops) stop();
    };
  });
</script>

<form
  class="capture"
  onsubmit={(event) => {
    event.preventDefault();
    void save();
  }}
>
  <label for="cap">
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" stroke-width="2.4" aria-hidden="true"
      ><path d="M12 5v14M5 12h14" /></svg
    >
    Quick note · goes to inbox, filed by the agent
  </label>
  <textarea
    id="cap"
    rows="3"
    placeholder="What just happened?"
    autocomplete="off"
    bind:this={area}
    bind:value={text}
    onkeydown={onKeydown}
    disabled={busy}
  ></textarea>
  {#if error}
    <p class="capture-error" role="alert">{error}</p>
  {/if}
  <div class="capture-foot">
    <span><kbd>Enter</kbd> save &amp; close</span>
    <span><kbd>Shift Enter</kbd> new line</span>
    <span><kbd>Esc</kbd> cancel</span>
    <span class="spacer"></span>
    <span class="mono">{clock}</span>
  </div>
</form>
