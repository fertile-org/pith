import { invoke } from "@tauri-apps/api/core";

export type KbInfo = { root: string; device: string };

export type Connector = "ready" | "not_found" | "signed_out" | "unsupported";

export type Status = {
  queue_len: number;
  failed_count: number;
  open_questions: number;
  connector: Connector;
  worker_running: boolean;
  worker_error: string | null;
};

export type Provider =
  | { kind: "connector"; id: string; model?: string }
  | { kind: "anthropic"; model: string };

export type Config = {
  kb_path: string | null;
  provider: Provider;
  batch_window_secs: number;
  batch_max: number;
  day_first: boolean;
  bundle_budget_tokens: number;
  /** Accelerator for tauri-plugin-global-shortcut, e.g. Ctrl+Alt+Space. */
  capture_hotkey: string;
};

export type Flag = "unconfirmed" | "unsupported";

export type Claim = {
  text: string;
  cites?: string[];
  flag?: Flag | null;
};

export type Answer = {
  summary: string;
  summary_flag?: Flag | null;
  claims: Claim[];
  suggested_view?: string;
  data?: unknown;
};

export type BundleItem = {
  id: string;
  kind: string;
  text: string;
  quote: string | null;
  date: string | null;
  confirmed: boolean;
  facts: string[];
};

export type Bundle = {
  items: BundleItem[];
  truncated: string | null;
};

export type DoubtKind =
  | "new_entity"
  | "ambiguous_entity"
  | "relative_date"
  | "conflict"
  | "model_unsure";

export type Question = {
  id: string;
  kind: DoubtKind;
  prompt: string;
  entity: string | null;
  name: string | null;
  facts: string[];
  options: { label: string }[];
};

export type Batch = { batch: string };

export type NotePreview = {
  id: string;
  preview: string;
};

export type BatchSummary = {
  batch: string;
  at: string;
  notes: NotePreview[];
  facts: string[];
  undone: boolean;
  can_undo: boolean;
};

export type FailedNote = {
  note: string;
  reason: string;
  attempts: number;
  failed_at: string;
  next_retry_at: string;
};

export function splitAliases(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
}

export function kbInit(path: string, owner: string, aliases: string[]): Promise<KbInfo> {
  return invoke("kb_init", { path, owner, aliases });
}

export function kbOpen(path: string): Promise<KbInfo> {
  return invoke("kb_open", { path });
}

export function noteAdd(text: string): Promise<{ id: string }> {
  return invoke("note_add", { text });
}

export function captureShow(): Promise<void> {
  return invoke("capture_show");
}

export function captureHide(): Promise<void> {
  return invoke("capture_hide");
}

export function status(): Promise<Status> {
  return invoke("status");
}

export function ask(question: string): Promise<{ answer: Answer; bundle: Bundle }> {
  return invoke("ask", { question });
}

export function questionsList(): Promise<Question[]> {
  return invoke("questions_list");
}

export function questionsAnswer(questionId: string, optionIndex: number): Promise<Batch> {
  return invoke("questions_answer", { questionId, optionIndex });
}

export function factRetract(factId: string): Promise<Batch> {
  return invoke("fact_retract", { factId });
}

export function factReplace(factId: string, field: string, value: string): Promise<Batch> {
  return invoke("fact_replace", { factId, field, value });
}

export function undoBatch(batchId: string): Promise<Batch> {
  return invoke("undo_batch", { batchId });
}

export function batchesList(): Promise<BatchSummary[]> {
  return invoke("batches_list");
}

export function failedNotes(): Promise<FailedNote[]> {
  return invoke("failed_notes");
}

export function configGet(): Promise<Config> {
  return invoke("config_get");
}

export function configSave(config: Config): Promise<void> {
  return invoke("config_save", { config });
}
