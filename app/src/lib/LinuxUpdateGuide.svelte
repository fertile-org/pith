<script lang="ts">
  import { LINUX_UPGRADE_COMMAND } from "./updatesView";

  let copied = $state(false);

  async function copy() {
    try {
      await navigator.clipboard.writeText(LINUX_UPGRADE_COMMAND);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch {
      /* the command stays selectable */
    }
  }
</script>

<div class="guide">
  <pre><code><span class="prompt">$ </span>{LINUX_UPGRADE_COMMAND}</code></pre>
  <button class="btn btn-sm" type="button" aria-label={copied ? "Copied" : "Copy command"} onclick={() => void copy()}>
    {copied ? "Copied" : "Copy"}
  </button>
</div>

<style>
  .guide { display: flex; align-items: flex-start; gap: 8px; margin-top: 12px; padding: 10px 12px; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  pre { margin: 0; flex: 1; min-width: 0; overflow-x: auto; white-space: pre-wrap; word-break: break-all; font-family: var(--mono); font-size: 13px; }
  .prompt { color: var(--muted); user-select: none; }
</style>
