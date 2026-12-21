<script lang="ts">
  import { onDestroy } from "svelte";
  import Correction from "./Correction.svelte";
  let { revision, reportCount }: { revision: number; reportCount: (count: number) => void } = $props();
  import { questionsAnswer, questionsList, type Question } from "./commands";
  import { groupQuestions } from "./questionGroups";

  let items = $state<Question[]>([]);
  let loading = $state(true);
  let error = $state("");
  let answering = $state<string | null>(null);

  const groups = $derived(groupQuestions(items));

  function message(err: unknown): string {
    if (typeof err === "string") return err;
    if (err instanceof Error) return err.message;
    return "Something went wrong";
  }

  let request = 0;
  let fetching = false;
  onDestroy(() => { request++; });
  async function load() {
    fetching = true;
    const current = ++request;
    try {
      const result = await questionsList();
      if (current !== request) return;
      items = result;
      reportCount(items.length);
      error = "";
    } catch (err) {
      if (current === request) error = message(err);
    } finally {
      if (current === request) {
        fetching = false;
        loading = false;
      }
    }
  }

  async function answer(q: Question, optionIndex: number) {
    if (answering) return;
    answering = q.id;
    error = "";
    try {
      await questionsAnswer(q.id, optionIndex);
      await load();
    } catch (err) {
      const text = message(err);
      if (text.includes("gone") || text.includes("reload")) {
        await load();
      } else {
        error = text;
      }
    } finally {
      answering = null;
    }
  }

  $effect(() => {
    void revision;
    if (!fetching) void load();
  });
</script>

<main class="main">
  <h1>Questions</h1>

  {#if loading}
    <div class="card ask-state" aria-busy="true">
      <p class="muted">Loading questions…</p>
      <div class="skeleton" style="width:60%"></div>
      <br />
      <div class="skeleton"></div>
    </div>
  {:else if error}
    <div class="err" role="alert">
      <b>Couldn't load questions.</b>
      {error}
      <button class="btn btn-sm" type="button" onclick={() => void load()}>Retry</button>
    </div>
  {:else if items.length === 0}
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
            <div class="row">
              {#each q.options as opt, i (i)}
                <button
                  class="btn btn-sm {i === 0 ? 'btn-primary' : ''}"
                  type="button"
                  disabled={answering !== null}
                  onclick={() => void answer(q, i)}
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
