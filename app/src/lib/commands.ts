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
  options: QuestionOption[];
  link?: LinkQuestion | null;
};

export type QuestionOption = {
  label: string;
  picked?: string[] | null;
  dismiss?: boolean;
  merge_into?: string | null;
};

export type SourceExcerpt = { note: string; quote: string; fact: string | null; historical?: boolean };
export type LinkCandidate = {
  assertion: string;
  child: string;
  child_name: string;
  parent: string;
  parent_name: string;
  explicit: boolean;
  facts: string[];
  excerpts: SourceExcerpt[];
};
export type LinkQuestion = {
  project: string | null;
  parent: string;
  revision: string;
  candidate_ids: string[];
  candidates: LinkCandidate[];
};

export type MemoryFilter = { project?: string; kind?: string; confirmed?: boolean; search?: string };
export type MemoryEntry = {
  key: string;
  assertion: string | null;
  batch: string | null;
  kind: string;
  belief: string;
  reason: string | null;
  project: string | null;
  confirmed: boolean;
  active: boolean;
  origin: string | null;
  basis: string | null;
  excerpts: SourceExcerpt[];
  at: string;
  affected: string[];
  offer_exclusion: boolean;
};
export type MemoryList = {
  entries: MemoryEntry[];
  entities: EntityLists;
  undoable: string[];
  writable: boolean;
};
export type AssertionBody =
  | { kind: "alias" | "subtype" | "preference"; subject: string; value: string }
  | { kind: "part_of" | "related_to" | "depends_on" | "supersedes"; from: string; to: string }
  | { kind: "blocked_by"; from: string; to: string | null; reason?: string | null };
export type DecisionPreview = {
  revision: string;
  candidate_ids: string[];
  candidates: MemoryEntry[];
  offer_exclusion: boolean;
  body: AssertionBody | null;
};
export type DecisionRequest = {
  expected_revision: string;
  candidate_ids: string[];
  confirm?: string[];
  reject?: string[];
  dismiss?: string[];
  forget?: string[];
  exclude?: boolean;
};
export type RegistryAction = "confirm" | "reject" | "forget" | "exclude";
export type RegistryPreview = {
  revision: string;
  entry: MemoryEntry;
  actions: RegistryAction[];
};
type MergeRequest = { from: string; into: string; revision: string };
export type IdentityImpact = MergeRequest & {
  from_name: string;
  into_name: string;
  compatible: boolean;
  reversible: boolean;
  cycle_risk: boolean;
  aliases_added: string[];
  aliases_removed: string[];
  affected_facts: string[];
  affected_relationships: string[];
  status_before: string | null;
  status_after: string | null;
  project_before: string | null;
  project_after: string | null;
  due_before: string | { from: string; to: string } | null;
  due_after: string | { from: string; to: string } | null;
  warnings: string[];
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

export function questionsAnswer(questionId: string, optionIndex: number, merge?: MergeRequest): Promise<Batch> {
  return invoke("questions_answer", { questionId, optionIndex, merge });
}

export function questionsLinkPreview(questionId: string, link: LinkQuestion): Promise<LinkQuestion> {
  return invoke("questions_link_preview", { questionId, revision: link.revision, candidateIds: [...link.candidate_ids] });
}

export function questionsLinkSave(questionId: string, link: LinkQuestion, picked: string[], dismiss: boolean): Promise<Batch> {
  return invoke("questions_link_save", {
    questionId, revision: link.revision, candidateIds: [...link.candidate_ids], picked: [...picked], dismiss,
  });
}

export function memoryList(filter: MemoryFilter): Promise<MemoryList> {
  return invoke("memory_list", { filter });
}

export function memoryPreview(candidateIds: string[]): Promise<DecisionPreview> {
  return invoke("memory_preview", { candidateIds });
}

export function memoryDecide(request: DecisionRequest): Promise<Batch> {
  return invoke("memory_decide", { write: { action: "decide", request } });
}

export function memoryRegistryPreview(key: string): Promise<RegistryPreview> {
  return invoke("memory_registry_preview", { key });
}

export function memoryRegistryDecide(key: string, revision: string, decision: RegistryAction): Promise<Batch> {
  return invoke("memory_decide", { write: { action: "registry", key, revision, decision } });
}

export function memoryEdit(expected_revision: string, target: string, body: AssertionBody): Promise<Batch> {
  return invoke("memory_decide", { write: { action: "edit", request: { expected_revision, target, body } } });
}

export function memoryIdentityPreview(from: string, into: string): Promise<IdentityImpact> {
  return invoke("memory_identity_preview", { from, into });
}

export function memoryMerge({ from, into, revision }: MergeRequest): Promise<Batch> {
  return invoke("memory_decide", { write: { action: "merge", request: { from, into, revision } } });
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

export type UpdateAppInfo = {
  version: string;
  platform: string;
  arch: string;
  macInPlaceUpdates: boolean;
  inPlaceUpdates: boolean;
};

export type UpdateSettings = { automaticUpdates: boolean };

export type UpdateBanner =
  | { kind: "download"; version: string; url: string; reason?: string }
  | { kind: "ready"; version: string }
  | { kind: "linux"; version: string }
  | { kind: "move"; version: string };

export type UpdateCheck = {
  status: string;
  version?: string;
  reason?: string;
};

export function updateAppInfo(): Promise<UpdateAppInfo> {
  return invoke("update_app_info");
}
export function getUpdateInfo(): Promise<UpdateBanner | null> {
  return invoke("get_update_info");
}
export function getUpdateSettings(): Promise<UpdateSettings> {
  return invoke("get_update_settings");
}
export function setUpdateSettings(automaticUpdates: boolean): Promise<UpdateSettings> {
  return invoke("set_update_settings", { automaticUpdates });
}
export function checkForUpdates(): Promise<UpdateCheck> {
  return invoke("check_for_updates");
}
export function moveToApplications(): Promise<{ moved: boolean }> {
  return invoke("move_to_applications");
}
export function restartToUpdate(): Promise<void> {
  return invoke("restart_to_update");
}
export function openUpdateUrl(url: string): Promise<void> {
  return invoke("open_update_url", { url });
}

export type SemanticStatus = {
  opted_in: boolean;
  paused: boolean;
  deferred: boolean;
  disabled: boolean;
  downloaded: boolean;
  download_bytes: number;
  license: string;
  storage_bytes: number;
  provider: string;
  progress_bytes: number;
  progress_total: number;
  error: string | null;
};

export function semanticStatus(): Promise<SemanticStatus> {
  return invoke("semantic_status");
}
export function semanticDownload(): Promise<SemanticStatus> {
  return invoke("semantic_download");
}
export function semanticPause(): Promise<SemanticStatus> {
  return invoke("semantic_pause");
}
export function semanticRetry(): Promise<SemanticStatus> {
  return invoke("semantic_retry");
}
export function semanticDefer(): Promise<SemanticStatus> {
  return invoke("semantic_defer");
}
export function semanticDisable(): Promise<SemanticStatus> {
  return invoke("semantic_disable");
}
export function semanticRemove(): Promise<SemanticStatus> {
  return invoke("semantic_remove");
}

export type SummaryControl = {
  enabled: boolean;
  paused: boolean;
  generation: boolean;
  pending: number;
};

export type SummarySentence = {
  role: string;
  text: string;
  cites: string[];
  notes: string[];
  uncertain: boolean;
};

export type InspectSummary = {
  id: string;
  scope: string;
  project: string | null;
  window: [string, string];
  updated_at: string;
  uncertainty: boolean;
  sentences: SummarySentence[];
};

export function summariesStatus(): Promise<SummaryControl> {
  return invoke("summaries_status");
}
export function summariesEnable(): Promise<SummaryControl> {
  return invoke("summaries_enable");
}
export function summariesDisable(): Promise<SummaryControl> {
  return invoke("summaries_disable");
}
export function summariesPause(): Promise<SummaryControl> {
  return invoke("summaries_pause");
}
export function summariesResume(): Promise<SummaryControl> {
  return invoke("summaries_resume");
}
export function summariesRebuild(): Promise<SummaryControl> {
  return invoke("summaries_rebuild");
}
export function summariesClearCache(): Promise<SummaryControl> {
  return invoke("summaries_clear_cache");
}
export function summariesList(): Promise<InspectSummary[]> {
  return invoke("summaries_list");
}
export function summariesRegenerate(scope: string, from: string, to: string): Promise<InspectSummary[]> {
  return invoke("summaries_regenerate", { scope, from, to });
}

export type ExternalSession = {
  recipient: string;
  kb: string;
  projects: string[];
  operations: string[];
  fields: string[];
  expires: number;
  revision: string;
};

export type ExternalStatus = {
  available: boolean;
  transport_enabled: boolean;
  binding_available: boolean;
  feature_enabled: boolean;
  sessions: ExternalSession[];
  approved_fields: string[];
  recipient: string | null;
};

export function externalStatus(): Promise<ExternalStatus> {
  return invoke("external_status");
}
export function externalRevoke(): Promise<ExternalStatus> {
  return invoke("external_revoke");
}
export function externalLock(): Promise<ExternalStatus> {
  return invoke("external_lock");
}

export type CardSource = { id: string; note: string | null };
export type FollowUpCard = {
  key: string;
  trigger: string;
  target: string;
  evidence_revision: string;
  occurrence: string;
  kind: string;
  prompt: string;
  uncertain: boolean;
  sources: CardSource[];
  project: string | null;
  local_date: string;
  question_id: string | null;
};
export type OwnerDecision = {
  kind: string;
  target: string;
  key: { trigger: string; target: string; evidence_revision: string; occurrence: string } | null;
  batch: string | null;
};
export type DiscoveryStatus = {
  enabled: boolean;
  paused: boolean;
  device: string;
  selected_device: string | null;
  epoch: number;
  quiet_start: number;
  quiet_end: number;
  timezone: string;
  projects: string[];
  pending: number;
  shown_today: number;
  last_decision: OwnerDecision | null;
};

export function discoveriesStatus(): Promise<DiscoveryStatus> {
  return invoke("discoveries_status");
}
export function discoveriesEnable(): Promise<DiscoveryStatus> {
  return invoke("discoveries_enable");
}
export function discoveriesDisable(): Promise<DiscoveryStatus> {
  return invoke("discoveries_disable");
}
export function discoveriesPause(): Promise<DiscoveryStatus> {
  return invoke("discoveries_pause");
}
export function discoveriesResume(): Promise<DiscoveryStatus> {
  return invoke("discoveries_resume");
}
export function discoveriesSetQuiet(start: number, end: number): Promise<DiscoveryStatus> {
  return invoke("discoveries_set_quiet", { start, end });
}
export function discoveriesSelectProjects(projects: string[]): Promise<DiscoveryStatus> {
  return invoke("discoveries_select_projects", { projects });
}
export function discoveriesCard(): Promise<FollowUpCard | null> {
  return invoke("discoveries_card");
}
export function discoveriesDismiss(key: string): Promise<OwnerDecision> {
  return invoke("discoveries_dismiss", { key });
}
export function discoveriesSnooze(key: string, untilUtc?: number): Promise<OwnerDecision> {
  return invoke("discoveries_snooze", { key, untilUtc: untilUtc ?? null });
}
export function discoveriesStop(target: string): Promise<OwnerDecision> {
  return invoke("discoveries_stop", { target });
}
export function discoveriesExclude(questionId: string): Promise<OwnerDecision> {
  return invoke("discoveries_exclude", { questionId });
}
export function discoveriesUndo(): Promise<OwnerDecision | null> {
  return invoke("discoveries_undo");
}
export function discoveriesOpenSource(sourceId: string): Promise<string> {
  return invoke("discoveries_open_source", { sourceId });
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
