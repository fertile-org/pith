<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import Correction from "./Correction.svelte";
  let { revision, reportCount }: { revision: number; reportCount: (count: number) => void } = $props();
  import {
    memoryIdentityPreview, questionsAnswer, questionsLinkPreview, questionsLinkSave, questionsList,
    type IdentityImpact, type LinkQuestion, type Question, type QuestionOption,
  } from "./commands";
  import { errorMessage, identityChanges, needsRefresh, partition } from "./memory";
  import { groupQuestions } from "./questionGroups";

  let items = $state<Question[]>([]);
  let loading = $state(true);
  let error = $state("");
  let answering = $state<string | null>(null);
  let selected = $state<Record<string, string[]>>({});
  let review = $state<
    | { kind: "links"; question: Question; link: LinkQuestion; picked: string[]; dismiss: boolean }
    | { kind: "merge"; question: Question; optionIndex: number; impact: IdentityImpact }
    | null
  >(null);
  let dialog: HTMLDialogElement;
  let heading: HTMLHeadingElement;
  let pageHeading: HTMLHeadingElement;
  let opener: HTMLElement | null = null;
  let dialogError = $state("");
  let stale = $state(false);
  let notice = $state("");

  const groups = $derived(groupQuestions(items));

  let request = 0;
  onDestroy(() => { request++; });
  async function load() {
    const current = ++request;
    try {
      const result = await questionsList();
      if (current !== request) return;
      items = result;
      selected = Object.fromEntries(result.flatMap(q => {
        const available = q.link?.candidate_ids;
        if (!available || !selected[q.id]) return [];
        return [[q.id, selected[q.id].filter(id => available.includes(id))]];
      }));
      reportCount(items.length);
      error = "";
    } catch (err) {
      if (current === request) error = errorMessage(err);
    } finally {
      if (current === request) {
        loading = false;
      }
    }
  }

  async function answer(q: Question, optionIndex: number, option: QuestionOption) {
    if (q.link) {
      await previewLinks(q, option.picked ?? [], option.dismiss ?? false);
      return;
    }
    if (answering) return;
    opener = document.activeElement as HTMLElement | null;
    answering = q.id;
    error = "";
    try {
      if (option.merge_into && q.entity) {
        const impact = await memoryIdentityPreview(q.entity, option.merge_into);
        review = { kind: "merge", question: q, optionIndex, impact };
        await openReview();
      } else {
        await questionsAnswer(q.id, optionIndex);
        await load();
      }
    } catch (err) {
      const text = errorMessage(err);
      if (needsRefresh(text)) await load();
      error = text;
    } finally {
      answering = null;
    }
  }

  function select(q: Question, id: string, checked: boolean) {
    const picked = selected[q.id] ?? [];
    selected[q.id] = checked ? [...picked, id] : picked.filter(existing => existing !== id);
  }

  async function openReview() {
    dialogError = "";
    stale = false;
    answering = null;
    await tick();
    if (!dialog?.isConnected) return;
    dialog.showModal();
    heading.focus();
  }

  async function previewLinks(q: Question, picked: string[], dismiss = false) {
    if (answering || !q.link) return;
    opener = document.activeElement as HTMLElement | null;
    answering = q.id;
    error = "";
    try {
      const link = await questionsLinkPreview(q.id, q.link);
      partition(link.candidate_ids, picked);
      review = { kind: "links", question: q, link, picked: [...picked], dismiss };
      await openReview();
    } catch (err) {
      const text = errorMessage(err);
      if (needsRefresh(text)) await load();
      error = text;
    } finally {
      answering = null;
    }
  }

  async function saveReview() {
    if (!review || answering || stale) return;
    const current = review;
    answering = current.question.id;
    dialogError = "";
    try {
      if (current.kind === "links") {
        await questionsLinkSave(current.question.id, current.link, current.picked, current.dismiss);
      } else {
        if (!current.impact.compatible || current.impact.cycle_risk) return;
        const { from, into, revision } = current.impact;
        await questionsAnswer(current.question.id, current.optionIndex, { from, into, revision });
      }
      dialog.close();
      notice = "Answer saved.";
      await load();
      pageHeading?.focus();
    } catch (err) {
      dialogError = errorMessage(err);
      stale = needsRefresh(dialogError);
      if (stale) await load();
    } finally {
      answering = null;
    }
  }

  $effect(() => {
    void revision;
    void load();
  });
</script>

<main class="main">
  <h1 tabindex="-1" bind:this={pageHeading}>Questions</h1>
  {#if notice}<p class="muted" role="status">{notice}</p>{/if}
  {#if error}
    <div class="err" role="alert">
      {error}
      <button class="btn btn-sm" type="button" onclick={() => void load()}>Refresh questions</button>
    </div>
  {/if}

  {#if loading}
    <div class="card ask-state" aria-busy="true">
      <p class="muted">Loading questions…</p>
      <div class="skeleton" style="width:60%"></div>
      <br />
      <div class="skeleton"></div>
    </div>
  {:else if items.length === 0 && !error}
    <div class="card ask-state">
      <h2>Nothing needs you</h2>
      <p class="muted">
        When filing leaves a guess, it shows up here. Capture a note or
        <a href="#ask">ask your notes</a> in the meantime.
      </p>
    </div>
  {:else}
    {#each groups as group (group.key)}
      <section class="q-group">
        <h2>{group.label}</h2>
        {#each group.questions as q (q.id)}
          <div class="q">
            <b>{q.prompt}</b>
            {#if q.facts.length > 1}
              <span class="muted" style="font-size:13px">Affects {q.facts.length} facts</span>
            {/if}
            {#if q.link}
              <fieldset disabled={answering !== null}>
                <legend>Choose the links to keep</legend>
                {#each q.link.candidates as candidate (candidate.assertion)}
                  <label class="link-choice">
                    <input type="checkbox" checked={selected[q.id]?.includes(candidate.assertion) ?? false}
                      onchange={(event) => select(q, candidate.assertion, event.currentTarget.checked)} />
                    <span><b>{candidate.child_name}</b> → {candidate.parent_name}
                      {#each candidate.excerpts as excerpt}
                        <small class="muted">{#if excerpt.historical}<span class="muted">Historical:</span> {/if}“{excerpt.quote}”</small>
                      {/each}
                    </span>
                  </label>
                {/each}
                <button class="btn btn-sm btn-primary" type="button"
                  onclick={() => void previewLinks(q, selected[q.id] ?? [])}>Preview selection</button>
              </fieldset>
            {/if}
            <div class="row">
              {#each q.options as opt, i (i)}
                <button
                  class="btn btn-sm {i === 0 && !q.link ? 'btn-primary' : ''}"
                  type="button"
                  disabled={answering !== null}
                  onclick={() => void answer(q, i, opt)}
                >
                  {opt.label}
                </button>
              {/each}
              {#if q.editable}
                {#key q.prompt}
                  <Correction question={q} disabled={answering !== null} onApproved={() => void load()} />
                {/key}
              {/if}
            </div>
          </div>
        {/each}
      </section>
    {/each}
  {/if}
</main>

<dialog class="owner-review" bind:this={dialog} aria-labelledby="question-review"
  oncancel={(event) => { if (answering) event.preventDefault(); }}
  onclose={(event) => {
    if (event.currentTarget.open) return;
    review = null;
    if (!answering) opener?.focus();
  }}>
  <h2 id="question-review" tabindex="-1" bind:this={heading}>
    {review?.kind === "merge" ? "Review identity merge" : "Review link decisions"}
  </h2>
  {#if review?.kind === "links"}
    {@const decision = partition(review.link.candidate_ids, review.picked)}
    {#if review.dismiss}
      <p>These suggestions will be dismissed without rejecting the links:</p>
    {/if}
    <ul>
      {#each review.link.candidates as candidate (candidate.assertion)}
        <li>
          <strong>{review.dismiss ? "Dismiss" : decision.reject.includes(candidate.assertion) ? "Reject" : "Confirm"}:</strong>
          {candidate.child_name} → {candidate.parent_name}
        </li>
      {/each}
    </ul>
    <p class="muted">Only the proposed links change. The tasks and their source notes stay intact.</p>
  {:else if review?.kind === "merge"}
    <p>Merge <strong>{review.impact.from_name}</strong> into <strong>{review.impact.into_name}</strong>.</p>
    <ul>{#each identityChanges(review.impact) as line}<li>{line}</li>{/each}</ul>
    {#each review.impact.warnings as warning}<p class="form-error">{warning}</p>{/each}
    <p class="muted">This can be undone in Changes. Source notes and Git history stay intact.</p>
  {/if}
  {#if dialogError}<p class="form-error" role="alert">{dialogError}</p>{/if}
  <div class="row">
    <button class="btn" type="button" disabled={answering !== null} onclick={() => dialog.close()}>Cancel</button>
    <button class="btn btn-primary" type="button" onclick={() => void saveReview()}
      disabled={answering !== null || stale || (review?.kind === "merge" && (!review.impact.compatible || review.impact.cycle_risk))}>
      {answering ? "Saving…" : "Save"}
    </button>
  </div>
</dialog>

<style>
  fieldset { min-width: 0; border: 1px solid var(--line); border-radius: 8px; padding: 10px; }
  legend { color: var(--muted); padding-inline: 4px; }
  .link-choice { display: flex; align-items: start; gap: 8px; padding: 6px 0; overflow-wrap: anywhere; }
  .link-choice small { display: block; margin-top: 3px; }
  fieldset .btn { margin-top: 6px; }
</style>
