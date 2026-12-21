<script lang="ts">
  import { chooseTheme, preference, themes } from "./theme";

  const labels = { system: "System", light: "Light", dark: "Dark" };
  let saved = $state(true);
</script>

<section class="settings-section" aria-labelledby="theme-heading">
  <h2 id="theme-heading">Theme</h2>
  <p class="muted">System follows your device’s appearance. Changes apply immediately to Pith and Quick Capture.</p>
  <div class="options" role="radiogroup" aria-labelledby="theme-heading">
    {#each themes as theme}
      <label class="option" class:selected={$preference === theme}>
        <span class="preview" aria-hidden="true">
          {#each theme === "system" ? ["light", "dark"] : [theme] as palette}
            <span class="window" data-theme={palette} class:split={theme === "system" && palette === "dark"}>
              <span class="bar"><i></i><i></i><i></i></span>
              <span class="nav"><i></i><i></i><i></i></span>
              <span class="content"><strong>Aa</strong><i></i><i></i></span>
            </span>
          {/each}
        </span>
        <span class="caption">
          <input type="radio" name="appearance" value={theme} checked={$preference === theme}
            onchange={() => saved = chooseTheme(theme)} />
          {labels[theme]}
        </span>
      </label>
    {/each}
  </div>
  {#if !saved}
    <p class="form-error" role="alert">Theme applied for this session. Pith couldn’t save it on this device.</p>
  {/if}
</section>

<style>
  .options { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 14px; margin-top: 8px; }
  .options .option { gap: 12px; padding: 8px 8px 12px; cursor: pointer; background: var(--surface); border: 1px solid var(--line); border-radius: 14px; }
  .option:hover { border-color: var(--accent); }
  .option.selected { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .option:focus-within { outline: 2px solid var(--accent); outline-offset: 4px; }
  .caption, .bar { display: flex; align-items: center; }
  .caption { gap: 8px; font-weight: 600; padding: 0 4px; }
  input { margin: 0; width: 16px; height: 16px; accent-color: var(--accent); }
  .preview { position: relative; height: 105px; overflow: hidden; border-radius: 8px; }
  .window { position: absolute; inset: 0; display: grid; grid-template-columns: 28% 1fr; grid-template-rows: 20px 1fr; background: var(--bg); color: var(--ink); border: 1px solid var(--line); border-radius: inherit; }
  .split { clip-path: polygon(64% 0, 100% 0, 100% 100%, 46% 100%); }
  .bar { grid-column: span 2; background: var(--surface); border-bottom: 1px solid var(--line); gap: 4px; padding-left: 8px; }
  i { display: block; height: 4px; background: var(--muted); opacity: .4; border-radius: 3px; }
  .bar i { width: 4px; }
  .nav { display: grid; align-content: start; gap: 9px; padding: 12px 15%; background: var(--surface-sunk); border-right: 1px solid var(--line); }
  .nav i:first-child { height: 8px; background: var(--accent); opacity: 1; }
  .content { display: grid; align-content: center; gap: 8px; padding: 0 14%; }
  .content strong { font-size: 22px; letter-spacing: -.04em; }
  .content i:last-child { width: 68%; }
  @media (max-width: 500px) {
    .options { gap: 8px; }
    .caption { padding: 0; gap: 4px; }
    .preview { height: 86px; }
  }
</style>
