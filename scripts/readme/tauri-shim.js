// Stand-in for the Tauri shell while scripts/render-marketing.mjs screenshots
// the real Svelte UI. Command names and payload shapes match app/src/lib/commands.ts
// and the Rust commands in app/src-tauri/src/lib.rs.
import { note, plans } from "./demo.mjs";

export const isTauri = () => false;

const params = new URLSearchParams(globalThis.location?.search ?? "");
const label = params.get("window") === "capture" ? "capture" : "main";

const kb = "/home/ada/notes";

const answer = {
  summary: "We arrive on Friday afternoon. On Saturday we’ll visit the bamboo grove and join the food tour Mia booked for 6 pm. Our train to Tokyo leaves Sunday at 2 pm.",
  claims: [],
  suggested_view: "table",
  data: {
    columns: ["Day", "Time", "Plan", "Details"].map(label => ({ key: label.toLowerCase(), label })),
    rows: plans,
  },
};

const bundle = {
  items: plans.map(({ id, day, time, plan, details }) => {
    const text = plan === "Kyoto food tour" ? note : `${day} at ${time}: ${plan}. ${details}.`;
    return { id, kind: "fact", text, quote: text, date: "2026-12-14", confirmed: true, facts: [id] };
  }),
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
        open_questions: 0,
        connector_name: "Claude Code",
        connector: "ready",
        worker_running: true,
        worker_error: null,
      });
    case "ask":
      return Promise.resolve({ answer, bundle });
    case "answer_targets":
      return Promise.resolve({});
    case "questions_list":
      return Promise.resolve([]);
    case "batches_list":
      return Promise.resolve([
        {
          batch: "b_7Hq2",
          at: "2026-12-14T09:41:00+07:00",
          notes: [{ id: "n_20261214094100_k3", preview: note }],
          facts: [note],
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
