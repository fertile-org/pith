<script lang="ts">
  import type { ConnectorInfo } from "./commands";

  let { c }: { c: ConnectorInfo } = $props();

  let copied = $state(false);
  let copyError = $state(false);

  async function copy(cmd: string) {
    try {
      await navigator.clipboard.writeText(cmd);
      copyError = false;
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      copyError = true;
    }
  }
</script>

{#if c.readiness === "found"}
  <p class="hint">
    Pith cannot check this sign-in without using your plan. A run will show an error if you are
    signed out.
  </p>
{:else if c.readiness === "not_on_path"}
  <div class="help" role="status">
    <span>{c.display_name} is not installed on this computer (binary not on PATH).</span>
    {#if c.docs_url}
      <a href={c.docs_url} target="_blank" rel="noreferrer">Install {c.display_name}</a>
    {/if}
    <span class="muted">Then choose Check again.</span>
  </div>
{:else if c.readiness === "found_not_signed_in"}
  <div class="help" role="status">
    <span>{c.display_name} is installed but not signed in.</span>
    {#if c.sign_in_command}
      {@const command = c.sign_in_command}
      <div class="cmd">
        <code class="mono">{command}</code>
        <button class="btn btn-sm" type="button" onclick={() => void copy(command)}>
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
      {#if copyError}
        <span class="form-error">Could not copy to the clipboard.</span>
      {/if}
    {/if}
    <span class="muted">Run that in a terminal, then choose Check again.</span>
  </div>
{/if}
