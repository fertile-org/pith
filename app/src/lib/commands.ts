import { invoke } from "@tauri-apps/api/core";

export type KbInfo = { root: string; device: string };

export type Connector = "ready" | "not_found" | "signed_out" | "unsupported";

export type Status = {
  queue_len: number;
  failed_count: number;
  open_questions: number;
  connector: Connector;
  /** Display name of the configured connector. Empty until the first probe finishes. */
  connector_name: string;
  worker_running: boolean;
  worker_error: string | null;
};

/** The only provider kind. A saved `anthropic` provider is migrated to the default connector on load. */
export type Provider = { kind: "connector"; id: string; model?: string };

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
  fields?: Record<string, string | null>;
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
  editable?: boolean;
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

export type NoteStatus =
  | { kind: "queued" }
  | { kind: "failed"; reason?: string | null }
  | { kind: "needs_yes_no" }
  | { kind: "filed"; fact_count: number };

export type LedgerNote = {
  id: string;
  device: string;
  captured_at: string;
  text: string;
  status: NoteStatus;
};

export type LedgerDay = {
  date: string;
  label: string;
  notes: LedgerNote[];
};

export type FactLine = {
  id: string;
  text: string;
};

export type EntityRow = {
  id: string;
  kind: "person" | "project" | "item";
  name: string;
  confirmed: boolean;
  state_path: string | null;
};

export type EntityLists = {
  people: EntityRow[];
  projects: EntityRow[];
  items: EntityRow[];
};

export type SearchHit = {
  kind: string;
  id: string;
  snippet: string;
};

export function libraryLedger(): Promise<LedgerDay[]> {
  return invoke("library_ledger");
}

export function libraryNoteFacts(noteId: string): Promise<FactLine[]> {
  return invoke("library_note_facts", { noteId });
}

export function libraryEntities(): Promise<EntityLists> {
  return invoke("library_entities");
}

export function libraryStatePage(path: string): Promise<string> {
  return invoke("library_state_page", { path });
}

export function librarySearch(query: string, limit?: number): Promise<SearchHit[]> {
  return invoke("library_search", { query, limit });
}

export function libraryResolveCite(
  citeId: string,
  linkedFacts?: string[],
): Promise<{ note_id: string }> {
  return invoke("library_resolve_cite", { citeId, linkedFacts });
}

export function libraryEntityFacts(entityId: string): Promise<FactLine[]> {
  return invoke("library_entity_facts", { entityId });
}

export function configGet(): Promise<Config> {
  return invoke("config_get");
}

export function configSave(config: Config): Promise<void> {
  return invoke("config_save", { config });
}

export type Readiness = "not_on_path" | "ready" | "found_not_signed_in" | "found";

/** One of the connectors Pith can drive, with live CLI status. */
export type ConnectorInfo = {
  id: string;
  display_name: string;
  readiness: Readiness;
  version: string | null;
  binary_path: string | null;
  docs_url: string | null;
  sign_in_command: string | null;
  /** True for the connector config.toml selects. */
  selected: boolean;
};

export type OwnerInfo = {
  name: string;
  aliases: string[];
};

/** Probes every connector's CLI in parallel; can take a few seconds when a CLI is slow. */
export function connectorsList(): Promise<ConnectorInfo[]> {
  return invoke("connectors_list");
}

/**
 * Sends one tiny prompt through the connector, using the user's plan. Call only
 * from an explicit click. Resolves with a short success line; rejects with the error text.
 */
export function connectorTest(id: string, model?: string): Promise<string> {
  return invoke("connector_test", { id, model: model?.trim() || null });
}

export function ownerGet(): Promise<OwnerInfo> {
  return invoke("owner_get");
}

export function ownerAddAliases(aliases: string[]): Promise<OwnerInfo> {
  return invoke("owner_add_aliases", { aliases });
}

export function connectorModels(id: string): Promise<string[]> {
  return invoke("connector_models", { id });
}

export type Edits = Record<string, string>;
export function suggestEdits(prompt: string, instruction: string): Promise<Edits> {
  return invoke("suggest_edits", { prompt, instruction });
}
export function approveEdits(q: Question, edits: Edits): Promise<Batch> {
  return invoke("approve_edits", { questionId: q.id, prompt: q.prompt, edits });
}

export type HotkeyStatus = { active: string | null; default: string; issue: string | null };
export function hotkeyStatus(): Promise<HotkeyStatus> {
  return invoke("hotkey_status");
}
export function setCaptureHotkey(shortcut: string): Promise<void> {
  return invoke("set_capture_hotkey", { shortcut });
}
export function restartApp(): Promise<void> {
  return invoke("restart_app");
}

export type WorkMerge = { primary: string; secondary: string; batch: string };

export type EditTarget = {
  note?: string;
  quote?: string;
  merge?: WorkMerge | null;
  version: string;
  fields: string[];
  kind: string;
  title: string;
  values: Edits;
};
export type Targets = Record<string, EditTarget>;
export type Followup =
  | { action: "ask" }
  | { action: "clarify"; message: string }
  | { action: "edit"; id: string; edits: Edits };

export function answerTargets(ids: string[]): Promise<Targets> {
  return invoke("answer_targets", { ids });
}

export function interpretFollowup(targets: Targets, instruction: string): Promise<Followup> {
  const rows = Object.entries(targets).map(([id, { title, kind, fields, values }]) =>
    ({ id, title, kind, fields, values }));
  return invoke("interpret_followup", { rows, instruction });
}

export function correctFacts(
  kbPath: string,
  changes: Record<string, { version: string; edits: Edits }>,
): Promise<Batch & { targets: Targets }> {
  return invoke("correct_facts", { kbPath, changes });
}

export function mergeWork(kbPath: string, primary: string, secondary: string, targets: Targets): Promise<Batch> {
  return invoke("merge_work", {
    kbPath, primary, secondary,
    primaryVersion: targets[primary].version,
    secondaryVersion: targets[secondary].version,
  });
}
