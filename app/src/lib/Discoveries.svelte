<script lang="ts">
  import {
    discoveriesCard,
    discoveriesDisable,
    discoveriesDismiss,
    discoveriesExclude,
    discoveriesOpenSource,
    discoveriesSnooze,
    discoveriesStatus,
    discoveriesStop,
    discoveriesUndo,
    type DiscoveryStatus,
    type FollowUpCard,
  } from "./commands";

  let { revision }: { revision: number } = $props();

  let status = $state<DiscoveryStatus | null>(null);
  let card = $state<FollowUpCard | null>(null);
  let error = $state("");
  let notice = $state("");
  let busy = $state(false);
  let request = 0;

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  async function load() {
    const version = ++request;
    try {
      const nextStatus = await discoveriesStatus();
      const nextCard = nextStatus.enabled && !nextStatus.paused ? await discoveriesCard() : null;
      if (version === request) {
        status = nextStatus;
        card = nextCard;
        error = "";
      }
    } catch (err) {
      if (version === request) {
        status = status ?? {
          enabled: false, paused: false, device: "", selected_device: null, epoch: 0,
          quiet_start: 22 * 60, quiet_end: 8 * 60, timezone: "UTC", projects: [],
          pending: 0, shown_today: 0, last_decision: null,
        };
        card = null;
        error = message(err);
      }
    }
  }

  $effect(() => {
    void revision;
    void load();
  });

  async function act(work: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = "";
    notice = "";
    try {
      await work();
      await load();
    } catch (err) {
      error = message(err);
    } finally {
      busy = false;
    }
  }

  async function openSource(sourceId: string, note: string | null) {
    const resolved = note ?? (await discoveriesOpenSource(sourceId));
    location.hash = "#library?note=" + encodeURIComponent(resolved);
  }
</script>

<section class="discoveries" aria-label="Follow-up cards">
  <h2>Follow-ups</h2>
  <p class="muted">
    In-app cards only, on this selected device, at most one per local day.
    Showing a card does not change the underlying facts.
  </p>
  {#if error}<p class="form-error" role="alert">{error}</p>{/if}
  {#if notice}<p class="muted" role="status">{notice}</p>{/if}
  {#if status && !status.enabled}
    <p class="muted">Discoveries stay off until you opt in for this knowledge base and this device.</p>
  {:else if status?.paused}
    <p class="muted">Follow-ups are paused. Capture and Ask stay available.</p>
  {:else if card}
    <div class="card discovery-card" data-card-key={card.key} tabindex="-1">
      <p class="muted">
        {card.kind === "review" ? "Conditional check-in" : card.kind === "due" ? "Confirmed deadline" : "Discovery"}
        {#if card.uncertain} · Uncertain plan{/if}
      </p>
      <p>{card.prompt}</p>
      {#if card.uncertain}
        <p class="muted">This plan is uncertain. It is not a deadline and does not restart blocked work.</p>
      {/if}
      <p class="muted">Triggered by current evidence:</p>
      <ul>
        {#each card.sources as source (source.id)}
          <li>
            <span class="mono">{source.id}</span>
            <button
              class="btn btn-sm"
              type="button"
              disabled={busy}
              onclick={() => void openSource(source.id, source.note)}
            >Open evidence</button>
          </li>
        {/each}
      </ul>
      <p class="muted">
        Dismiss hides this occurrence only. Confirming an exclusion blocks the match in this project.
        Editing the underlying fact changes memory, not just this card.
      </p>
      <div class="row">
        <button class="btn" type="button" disabled={busy} onclick={() => void act(async () => {
          await discoveriesSnooze(card!.key);
          notice = "Snoozed this occurrence.";
        })}>Snooze</button>
        <button class="btn" type="button" disabled={busy} onclick={() => void act(async () => {
          await discoveriesDismiss(card!.key);
          notice = "Dismissed this occurrence.";
        })}>Dismiss this occurrence</button>
        <button class="btn" type="button" disabled={busy} onclick={() => void act(async () => {
          await discoveriesStop(card!.target);
          notice = "Stopped suggesting this follow-up.";
        })}>Stop suggesting</button>
        {#if card.question_id}
          <button class="btn" type="button" disabled={busy} onclick={() => void act(async () => {
            await discoveriesExclude(card!.question_id!);
            notice = "Confirmed a scoped exclusion.";
          })}>Confirm exclusion</button>
        {/if}
        <a class="btn" href="#memory">Edit the underlying fact</a>
        <button class="btn" type="button" disabled={busy} onclick={() => void act(async () => {
          await discoveriesDisable();
          notice = "Discoveries disabled.";
        })}>Disable</button>
      </div>
    </div>
  {:else if status?.enabled}
    <p class="muted">No follow-up card is ready.</p>
  {/if}
  {#if status?.last_decision}
    <div class="row">
      <span role="status">Last decision: {status.last_decision.kind}</span>
      <button class="btn btn-sm" type="button" disabled={busy} onclick={() => void act(async () => {
        await discoveriesUndo();
        notice = "Undid the last owner decision.";
      })}>Undo</button>
    </div>
  {/if}
</section>
