// Stand-in for the Tauri shell while scripts/render-marketing.mjs screenshots
// the real Svelte UI. Command names and payload shapes match app/src/lib/commands.ts
// and the Rust commands in app/src-tauri/src/lib.rs. Question wording matches
// core/src/questions.rs ("New person: {name}?", options "Yes" / "Drop it").
// Fact lines match core/src/ask.rs body_text plus the date from describe().

const params = new URLSearchParams(globalThis.location?.search ?? "");
const label = params.get("window") === "capture" ? "capture" : "main";

const kb = "/home/ada/notes";

const answer = {
  summary: "Alex is on the billing refactor. Sam is on ABC-123, and that name is still unconfirmed.",
  claims: [
    {
      text: "Alex is working on the billing refactor.",
      cites: ["f_alex"],
    },
    {
      text: "Sam owns ABC-123.",
      cites: ["f_sam"],
      flag: "unconfirmed",
    },
  ],
  suggested_view: "board",
  data: {
    columns: [
      { key: "person", label: "Person" },
      { key: "item", label: "Working on" },
      { key: "status", label: "Status" },
      { key: "since", label: "Since" },
    ],
    rows: [
      {
        id: "f_alex",
        person: "Alex",
        item: "Billing refactor",
        status: "In progress",
        since: "2026-12-02",
      },
      {
        id: "f_sam",
        person: "Sam",
        item: "ABC-123",
        status: "In progress",
        since: "2026-12-14",
      },
    ],
  },
};

const bundle = {
  items: [
    {
      id: "f_alex",
      kind: "fact",
      text: "Alex picked up the billing refactor",
      quote: "Alex picked up the billing refactor",
      date: "2026-12-02",
      confirmed: true,
      facts: ["f_alex"],
    },
    {
      id: "f_sam",
      kind: "fact",
      text: "Assigned ticket ABC-123 to Sam",
      quote: "Assigned ticket ABC-123 to Sam",
      date: "2026-12-14",
      confirmed: false,
      facts: ["f_sam"],
    },
  ],
  truncated: null,
};

export function getCurrentWindow() {
  return { label };
}

export function listen() {
  return Promise.resolve(() => {});
}

export function open() {
  return Promise.resolve(null);
}

export function invoke(cmd, args) {
  switch (cmd) {
    case "hotkey_status":
      return Promise.resolve({ active: "Ctrl+Alt+Space", default: "Ctrl+Alt+Space", issue: null });
    case "config_get":
      return Promise.resolve({
        kb_path: kb,
        provider: { kind: "connector", id: "claude-code" },
        batch_window_secs: 120,
        batch_max: 10,
        day_first: true,
        bundle_budget_tokens: 30000,
        capture_hotkey: "Ctrl+Alt+Space",
      });
    case "kb_open":
      return Promise.resolve({ root: args?.path ?? kb, device: "demo" });
    case "status":
      return Promise.resolve({
        queue_len: 0,
        failed_count: 0,
        open_questions: 1,
        connector: "ready",
        worker_running: true,
        worker_error: null,
      });
    case "ask":
      return Promise.resolve({ answer, bundle });
    case "questions_list":
      return Promise.resolve([
        {
          id: "q_sam",
          kind: "new_entity",
          prompt: "New person: Sam?",
          entity: "person/sam",
          name: null,
          facts: ["f_sam"],
          options: [{ label: "Yes" }, { label: "Drop it" }],
        },
      ]);
    case "batches_list":
      return Promise.resolve([
        {
          batch: "b_7Hq2",
          at: "2026-12-14T09:41:00+07:00",
          notes: [{ id: "n_20261214094100_k3", preview: "Assigned ticket ABC-123 to Sam" }],
          facts: ["item assign ABC-123 to Sam, 2026-12-14"],
          undone: false,
          can_undo: true,
        },
      ]);
    case "failed_notes":
      return Promise.resolve([]);
    default:
      return Promise.resolve(null);
  }
}
