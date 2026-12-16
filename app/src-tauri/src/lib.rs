mod worker;

use crate::worker::launch_worker;
use anyhow::{Context, Result};
use coppice_connectors::probe::{self, ProbeEnv};
use coppice_connectors::sign_in::{self, Readiness};
use pith_core::ask::{Answer, Bundle};
use pith_core::config::{Config, Provider};
use pith_core::entities::Registry;
use pith_core::ids::{BatchId, EntityId, FactId, NoteId};
use pith_core::index::Hit;
use pith_core::kb::Kb;
use pith_core::library::{
    self, EntityLists, EntityRow, FactLine, LedgerDay, NoteStatus,
};
use pith_core::llm::secret;
use pith_core::records::Doubt;
use pith_core::{filer, inbox, questions, state, store};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{
    AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

#[derive(Clone)]
struct AppState {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    kb: Option<Kb>,
    worker_attempted: bool,
    worker_running: bool,
    worker_error: Option<String>,
    connector: ConnectorStatus,
    probe_inflight: bool,
    /// Another kick arrived while a probe was running; run again when it finishes.
    probe_queued: bool,
    last: StatusPayload,
    /// Currently registered capture accelerator (plugin form), if any.
    registered_hotkey: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConnectorStatus {
    Ready,
    NotFound,
    SignedOut,
    Unsupported,
}

#[derive(Clone, Serialize)]
struct StatusPayload {
    queue_len: usize,
    failed_count: usize,
    open_questions: usize,
    connector: ConnectorStatus,
    worker_running: bool,
    worker_error: Option<String>,
}

#[derive(Serialize)]
struct KbInfo {
    root: String,
    device: String,
}

#[derive(Serialize)]
struct NoteOut {
    id: String,
}

#[derive(Serialize)]
struct BatchOut {
    batch: String,
}

#[derive(Serialize)]
struct AskOut {
    answer: Answer,
    bundle: Bundle,
}

#[derive(Serialize)]
struct OptionOut {
    label: String,
}

#[derive(Serialize)]
struct QuestionOut {
    id: String,
    kind: Doubt,
    prompt: String,
    entity: Option<EntityId>,
    name: Option<String>,
    facts: Vec<FactId>,
    options: Vec<OptionOut>,
}

#[derive(Serialize)]
struct NotePreviewOut {
    id: String,
    preview: String,
}

#[derive(Serialize)]
struct BatchSummaryOut {
    batch: String,
    at: String,
    notes: Vec<NotePreviewOut>,
    facts: Vec<String>,
    undone: bool,
    can_undo: bool,
}

#[derive(Serialize)]
struct FailedNoteOut {
    note: String,
    reason: String,
    attempts: u32,
    failed_at: String,
    next_retry_at: String,
}

#[derive(Serialize)]
struct LedgerNoteOut {
    id: String,
    device: String,
    captured_at: String,
    text: String,
    status: NoteStatus,
}

#[derive(Serialize)]
struct LedgerDayOut {
    date: String,
    label: String,
    notes: Vec<LedgerNoteOut>,
}

#[derive(Serialize)]
struct FactLineOut {
    id: String,
    text: String,
}

#[derive(Serialize)]
struct EntityRowOut {
    id: String,
    kind: String,
    name: String,
    confirmed: bool,
    state_path: Option<String>,
}

#[derive(Serialize)]
struct EntityListsOut {
    people: Vec<EntityRowOut>,
    projects: Vec<EntityRowOut>,
    items: Vec<EntityRowOut>,
}

#[derive(Serialize)]
struct HitOut {
    kind: String,
    id: String,
    snippet: String,
}

#[derive(Serialize)]
struct CiteOut {
    note_id: String,
}

#[derive(Serialize)]
struct OwnerOut {
    name: String,
    aliases: Vec<String>,
}

#[derive(Serialize)]
struct ConnectorDetailOut {
    /// `not_on_path` | `ready` | `found_not_signed_in` | `found` | `anthropic`
    readiness: String,
    reason: String,
    docs_url: Option<String>,
    sign_in_command: Option<String>,
}

fn entity_row_out(row: EntityRow) -> EntityRowOut {
    EntityRowOut {
        id: row.id.to_string(),
        kind: match row.kind {
            pith_core::entities::EntityKind::Person => "person".into(),
            pith_core::entities::EntityKind::Project => "project".into(),
            pith_core::entities::EntityKind::Item => "item".into(),
        },
        name: row.name,
        confirmed: row.confirmed,
        state_path: row.state_path,
    }
}

fn entity_lists_out(lists: EntityLists) -> EntityListsOut {
    EntityListsOut {
        people: lists.people.into_iter().map(entity_row_out).collect(),
        projects: lists.projects.into_iter().map(entity_row_out).collect(),
        items: lists.items.into_iter().map(entity_row_out).collect(),
    }
}

fn ledger_out(days: Vec<LedgerDay>) -> Vec<LedgerDayOut> {
    days.into_iter()
        .map(|day| LedgerDayOut {
            date: day.date,
            label: day.label,
            notes: day
                .notes
                .into_iter()
                .map(|n| LedgerNoteOut {
                    id: n.id.to_string(),
                    device: n.device,
                    captured_at: n.captured_at,
                    text: n.text,
                    status: n.status,
                })
                .collect(),
        })
        .collect()
}

fn fact_lines_out(lines: Vec<FactLine>) -> Vec<FactLineOut> {
    lines
        .into_iter()
        .map(|l| FactLineOut {
            id: l.id.to_string(),
            text: l.text,
        })
        .collect()
}

fn hits_out(hits: Vec<Hit>) -> Vec<HitOut> {
    hits.into_iter()
        .map(|h| HitOut {
            kind: h.kind,
            id: h.id,
            snippet: h.snippet,
        })
        .collect()
}

impl AppState {
    fn new() -> Self {
        let last = StatusPayload {
            queue_len: 0,
            failed_count: 0,
            open_questions: 0,
            connector: ConnectorStatus::NotFound,
            worker_running: false,
            worker_error: None,
        };
        Self {
            inner: Arc::new(Mutex::new(Inner {
                kb: None,
                worker_attempted: false,
                worker_running: false,
                worker_error: None,
                connector: ConnectorStatus::NotFound,
                probe_inflight: false,
                probe_queued: false,
                last,
                registered_hotkey: None,
            })),
        }
    }
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn show_capture(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("capture") {
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit("capture-shown", ());
    }
}

fn hide_capture(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("capture") {
        let _ = window.hide();
    }
}

fn hotkey_failure_message(hotkey: &str, err: &str) -> String {
    format!(
        "Could not register the global capture shortcut ({hotkey}). Use the tray Capture item instead. ({err})"
    )
}

fn register_capture_shortcut(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    app.global_shortcut()
        .on_shortcut(hotkey, |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                show_capture(app);
            }
        })
        .map_err(|err| err.to_string())
}

fn apply_capture_hotkey(app: &AppHandle, state: &AppState, hotkey: &str) -> Result<(), String> {
    let previous = state
        .inner
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?
        .registered_hotkey
        .clone();
    if previous.as_deref() == Some(hotkey) && app.global_shortcut().is_registered(hotkey) {
        return Ok(());
    }
    if let Some(old) = &previous {
        let _ = app.global_shortcut().unregister(old.as_str());
    }
    {
        let mut guard = state
            .inner
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        guard.registered_hotkey = None;
    }
    if let Err(err) = register_capture_shortcut(app, hotkey) {
        // Restore the previous accelerator so a bad UI 6 edit does not leave capture dead.
        if let Some(old) = previous {
            if register_capture_shortcut(app, &old).is_ok() {
                state
                    .inner
                    .lock()
                    .map_err(|_| "state lock poisoned".to_string())?
                    .registered_hotkey = Some(old);
            }
        }
        return Err(err);
    }
    state
        .inner
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?
        .registered_hotkey = Some(hotkey.to_string());
    Ok(())
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Pith", true, None::<&str>)?;
    let capture = MenuItem::with_id(app, "capture", "Capture", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &capture, &quit])?;
    // Thicker-stroke variant: the window icon's thin rings blur at tray size.
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    TrayIconBuilder::new()
        .icon(icon)
        .menu(&menu)
        .tooltip("Pith")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "capture" => show_capture(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;
    Ok(())
}

fn setup_capture_window(app: &AppHandle) -> tauri::Result<()> {
    let _ = WebviewWindowBuilder::new(app, "capture", WebviewUrl::App("index.html".into()))
        .title("Quick capture")
        .inner_size(600.0, 220.0)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .decorations(false)
        .visible(false)
        .build()?;
    Ok(())
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn with_probe_env<R>(f: impl FnOnce(ProbeEnv<'_>) -> R) -> R {
    let home = home_dir();
    let current = std::env::var_os("PATH").unwrap_or_default();
    let path = probe::augment_path(&home, &current);
    let lookup = |key: &str| std::env::var(key).ok();
    let env = ProbeEnv {
        home: &home,
        path: &path,
        command_override: None,
        env_lookup: &lookup,
    };
    f(env)
}

fn probe_connector(cfg: &Config) -> ConnectorStatus {
    let Provider::Connector { id, .. } = &cfg.provider else {
        return ConnectorStatus::Ready;
    };
    let Some(desc) = coppice_connectors::get(id) else {
        return ConnectorStatus::Unsupported;
    };
    // Same readiness evidence as Settings (`sign_in::assess`), not coarse auth_ok.
    with_probe_env(|env| {
        let report = probe::probe(desc, &env, Duration::from_secs(10));
        match sign_in::assess(desc, &env, report.binary.as_deref(), Duration::from_secs(10)) {
            Readiness::NotOnPath => ConnectorStatus::NotFound,
            Readiness::FoundNotSignedIn => ConnectorStatus::SignedOut,
            Readiness::Ready | Readiness::Found => ConnectorStatus::Ready,
        }
    })
}

fn connector_detail_for(cfg: &Config) -> ConnectorDetailOut {
    match &cfg.provider {
        Provider::Anthropic { .. } => {
            let keychain = secret::anthropic_present();
            let env = std::env::var("ANTHROPIC_API_KEY")
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false);
            let (readiness, reason) = if keychain {
                (
                    "anthropic".into(),
                    "Anthropic API key is saved in the OS keychain.".into(),
                )
            } else if env {
                (
                    "anthropic".into(),
                    "Using ANTHROPIC_API_KEY from the environment (no keychain key yet).".into(),
                )
            } else {
                (
                    "anthropic".into(),
                    "No Anthropic API key: save one below, or set ANTHROPIC_API_KEY.".into(),
                )
            };
            ConnectorDetailOut {
                readiness,
                reason,
                docs_url: Some("https://docs.anthropic.com/en/api/getting-started".into()),
                sign_in_command: None,
            }
        }
        Provider::Connector { id, .. } => {
            let Some(desc) = coppice_connectors::get(id) else {
                return ConnectorDetailOut {
                    readiness: "not_on_path".into(),
                    reason: format!("Unsupported connector `{id}`."),
                    docs_url: None,
                    sign_in_command: None,
                };
            };
            with_probe_env(|env| {
                let report = probe::probe(desc, &env, Duration::from_secs(10));
                let readiness = sign_in::assess(desc, &env, report.binary.as_deref(), Duration::from_secs(10));
                let (label, reason) = match readiness {
                    Readiness::NotOnPath => (
                        "not_on_path",
                        format!(
                            "{} is not installed (binary `{}` not on PATH).",
                            desc.display_name, desc.binary
                        ),
                    ),
                    Readiness::FoundNotSignedIn => (
                        "found_not_signed_in",
                        format!("{} is installed but not signed in.", desc.display_name),
                    ),
                    Readiness::Ready => (
                        "ready",
                        format!("{} is ready.", desc.display_name),
                    ),
                    Readiness::Found => (
                        "found",
                        format!(
                            "{} was found; sign-in was not verified with a free check.",
                            desc.display_name
                        ),
                    ),
                };
                let docs = desc.install.docs_url;
                ConnectorDetailOut {
                    readiness: label.into(),
                    reason,
                    docs_url: if docs.is_empty() {
                        None
                    } else {
                        Some(docs.into())
                    },
                    sign_in_command: desc.install.sign_in_command.map(str::to_string),
                }
            })
        }
    }
}

fn read_counts(kb: &Kb) -> Result<(usize, usize, usize)> {
    let notes = inbox::read_all(kb)?;
    let knowledge = store::load(kb)?;
    let pending = filer::pending(kb, &knowledge, &notes);
    let failed = filer::failed_reasons(&knowledge, &pending);
    let registry = Registry::from_knowledge(&knowledge);
    let computed = state::compute(&knowledge, &notes, &registry);
    let open = questions::derive(&knowledge, &registry, &computed).len();
    Ok((pending.len(), failed.len(), open))
}

/// Disk failure keeps the previous payload. Counts are the same ones `pith status` prints.
fn snapshot(inner: &Arc<Mutex<Inner>>) -> StatusPayload {
    let kb = inner.lock().expect("state").kb.clone();
    let counts = kb.as_ref().and_then(|kb| read_counts(kb).ok());
    let mut guard = inner.lock().expect("state");
    if let Some((queue_len, failed_count, open_questions)) = counts {
        guard.last = StatusPayload {
            queue_len,
            failed_count,
            open_questions,
            connector: guard.connector,
            worker_running: guard.worker_running,
            worker_error: guard.worker_error.clone(),
        };
    }
    guard.last.clone()
}

fn emit_status(app: &AppHandle, inner: &Arc<Mutex<Inner>>) {
    if inner.lock().expect("state").kb.is_none() {
        return;
    }
    let _ = app.emit("status", snapshot(inner));
}

fn kick_probe(app: AppHandle, inner: Arc<Mutex<Inner>>) {
    {
        let mut guard = inner.lock().expect("state");
        if guard.kb.is_none() {
            return;
        }
        if guard.probe_inflight {
            guard.probe_queued = true;
            return;
        }
        guard.probe_inflight = true;
        guard.probe_queued = false;
    }
    std::thread::spawn(move || {
        loop {
            let next = Config::load_from(&Config::path())
                .ok()
                .map(|cfg| probe_connector(&cfg));
            let again = {
                let mut guard = inner.lock().expect("state");
                if let Some(status) = next {
                    guard.connector = status;
                    guard.last.connector = status;
                }
                let queued = std::mem::take(&mut guard.probe_queued);
                if !queued {
                    guard.probe_inflight = false;
                }
                queued
            };
            emit_status(&app, &inner);
            if !again {
                break;
            }
        }
    });
}

fn set_connector_status(inner: &Arc<Mutex<Inner>>, status: ConnectorStatus) {
    let mut guard = inner.lock().expect("state");
    guard.connector = status;
    guard.last.connector = status;
}

fn ensure_worker(inner: &Arc<Mutex<Inner>>, kb: &Kb) {
    {
        let mut guard = inner.lock().expect("state");
        if guard.worker_attempted {
            return;
        }
        guard.worker_attempted = true;
    }
    let (running, error) = launch_worker(kb);
    if let Some(message) = &error {
        eprintln!("pith worker: {message}");
    }
    let mut guard = inner.lock().expect("state");
    guard.worker_running = running;
    guard.worker_error = error.clone();
    guard.last.worker_running = running;
    guard.last.worker_error = error;
}

fn save_kb_path(root: &Path) -> Result<()> {
    let path = Config::path();
    let mut cfg = Config::load_from(&path)?;
    cfg.kb_path = Some(root.to_path_buf());
    cfg.save_to(&path)
}

fn open_kb(state: &AppState) -> Result<Kb, String> {
    state
        .inner
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?
        .kb
        .clone()
        .ok_or_else(|| "no knowledge base is open".to_string())
}

async fn block<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T, String> {
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(format!("{err:#}")),
        Err(err) => Err(err.to_string()),
    }
}

async fn opened(state: &AppState, app: &AppHandle, kb: Kb) -> Result<KbInfo, String> {
    let root = kb.root.clone();
    let device = kb.device.clone();
    block(move || save_kb_path(&root)).await?;
    {
        let mut guard = state.inner.lock().map_err(|_| "state lock poisoned".to_string())?;
        guard.kb = Some(kb.clone());
    }
    let inner = Arc::clone(&state.inner);
    let worker_kb = kb.clone();
    block(move || {
        ensure_worker(&inner, &worker_kb);
        Ok(())
    })
    .await?;
    kick_probe(app.clone(), Arc::clone(&state.inner));
    emit_status(app, &state.inner);
    Ok(KbInfo { root: kb.root.display().to_string(), device })
}

#[tauri::command]
async fn kb_init(
    state: State<'_, AppState>,
    app: AppHandle,
    path: String,
    owner: String,
    aliases: Vec<String>,
) -> Result<KbInfo, String> {
    let kb = block(move || Kb::init(Path::new(&path), &owner, &aliases)).await?;
    opened(&state, &app, kb).await
}

#[tauri::command]
async fn kb_open(state: State<'_, AppState>, app: AppHandle, path: String) -> Result<KbInfo, String> {
    let kb = block(move || Kb::open(Path::new(&path))).await?;
    opened(&state, &app, kb).await
}

#[tauri::command]
async fn note_add(state: State<'_, AppState>, text: String) -> Result<NoteOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let note = inbox::append(&kb, &text, chrono::Local::now().fixed_offset())?;
        Ok(NoteOut { id: note.id.to_string() })
    })
    .await
}

#[tauri::command]
async fn status(state: State<'_, AppState>) -> Result<StatusPayload, String> {
    let inner = Arc::clone(&state.inner);
    block(move || Ok(snapshot(&inner))).await
}

#[tauri::command]
async fn ask(state: State<'_, AppState>, question: String) -> Result<AskOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let cfg = Config::load_from(&Config::path())?;
        let model = pith_core::llm::model_from_config(&cfg)?;
        let (answer, bundle) = pith_core::ask::ask(
            &kb,
            model.as_ref(),
            &cfg,
            &question,
            chrono::Local::now().fixed_offset(),
        )?;
        Ok(AskOut { answer, bundle })
    })
    .await
}

#[tauri::command]
async fn questions_list(state: State<'_, AppState>) -> Result<Vec<QuestionOut>, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let notes = inbox::read_all(&kb)?;
        let knowledge = store::load(&kb)?;
        let registry = Registry::from_knowledge(&knowledge);
        let computed = state::compute(&knowledge, &notes, &registry);
        let listed = questions::derive(&knowledge, &registry, &computed);
        let out = listed
            .into_iter()
            .map(|question| QuestionOut {
                id: question.id,
                kind: question.kind,
                prompt: question.prompt,
                entity: question.entity,
                name: question.name,
                facts: question.facts,
                options: question
                    .options
                    .iter()
                    .map(|option| OptionOut { label: option.label(&registry) })
                    .collect(),
            })
            .collect();
        Ok(out)
    })
    .await
}

#[tauri::command]
async fn questions_answer(
    state: State<'_, AppState>,
    question_id: String,
    option_index: usize,
) -> Result<BatchOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let notes = inbox::read_all(&kb)?;
        let knowledge = store::load(&kb)?;
        let registry = Registry::from_knowledge(&knowledge);
        let computed = state::compute(&knowledge, &notes, &registry);
        let listed = questions::derive(&knowledge, &registry, &computed);
        let question = listed
            .iter()
            .find(|question| question.id == question_id)
            .context("that question is gone; reload the list")?;
        let choice = question
            .options
            .get(option_index)
            .context("that option is gone; reload the list")?;
        let batch = questions::answer(&kb, question, choice, chrono::Local::now().fixed_offset())?;
        Ok(BatchOut { batch: batch.to_string() })
    })
    .await
}

#[tauri::command]
async fn fact_retract(state: State<'_, AppState>, fact_id: String) -> Result<BatchOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let batch = questions::retract(&kb, &FactId::new(fact_id), chrono::Local::now().fixed_offset())?;
        Ok(BatchOut { batch: batch.to_string() })
    })
    .await
}

#[tauri::command]
async fn fact_replace(
    state: State<'_, AppState>,
    fact_id: String,
    field: String,
    value: String,
) -> Result<BatchOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let batch = questions::replace_field(
            &kb,
            &FactId::new(fact_id),
            &field,
            &value,
            chrono::Local::now().fixed_offset(),
        )?;
        Ok(BatchOut { batch: batch.to_string() })
    })
    .await
}

#[tauri::command]
async fn undo_batch(state: State<'_, AppState>, batch_id: String) -> Result<BatchOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let batch = questions::undo_batch(&kb, &BatchId::new(batch_id), chrono::Local::now().fixed_offset())?;
        Ok(BatchOut { batch: batch.to_string() })
    })
    .await
}

#[tauri::command]
async fn batches_list(state: State<'_, AppState>) -> Result<Vec<BatchSummaryOut>, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let notes = inbox::read_all(&kb)?;
        let knowledge = store::load(&kb)?;
        let registry = Registry::from_knowledge(&knowledge);
        let computed = state::compute(&knowledge, &notes, &registry);
        let listed = questions::list_batches(&knowledge, &notes, &registry, &computed);
        let out = listed
            .into_iter()
            .map(|b| BatchSummaryOut {
                batch: b.batch.to_string(),
                at: b.at.to_rfc3339(),
                notes: b
                    .notes
                    .into_iter()
                    .map(|n| NotePreviewOut {
                        id: n.id.to_string(),
                        preview: n.preview,
                    })
                    .collect(),
                facts: b.facts,
                undone: b.undone,
                can_undo: b.can_undo,
            })
            .collect();
        Ok(out)
    })
    .await
}

#[tauri::command]
async fn failed_notes(state: State<'_, AppState>) -> Result<Vec<FailedNoteOut>, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let now = chrono::Local::now().fixed_offset();
        let notes = inbox::read_all(&kb)?;
        let knowledge = store::load(&kb)?;
        let pending = filer::pending(&kb, &knowledge, &notes);
        let out = filer::failed_details(&knowledge, &pending, now)
            .into_iter()
            .map(|d| FailedNoteOut {
                note: d.note.to_string(),
                reason: d.reason,
                attempts: d.attempts,
                failed_at: d.failed_at.to_rfc3339(),
                next_retry_at: d.next_retry_at.to_rfc3339(),
            })
            .collect();
        Ok(out)
    })
    .await
}

#[tauri::command]
async fn library_ledger(state: State<'_, AppState>) -> Result<Vec<LedgerDayOut>, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let (notes, knowledge, registry, computed) = library::load_world(&kb)?;
        Ok(ledger_out(library::list_ledger(
            &knowledge, &notes, &registry, &computed,
        )))
    })
    .await
}

#[tauri::command]
async fn library_note_facts(
    state: State<'_, AppState>,
    note_id: String,
) -> Result<Vec<FactLineOut>, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let (_notes, _knowledge, registry, computed) = library::load_world(&kb)?;
        Ok(fact_lines_out(library::facts_for_note(
            &NoteId::new(note_id),
            &registry,
            &computed,
        )))
    })
    .await
}

#[tauri::command]
async fn library_entities(state: State<'_, AppState>) -> Result<EntityListsOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let (_notes, _knowledge, registry, computed) = library::load_world(&kb)?;
        Ok(entity_lists_out(library::list_entities(&registry, &computed)))
    })
    .await
}

#[tauri::command]
async fn library_state_page(state: State<'_, AppState>, path: String) -> Result<String, String> {
    let kb = open_kb(&state)?;
    block(move || library::state_page(&kb, &path)).await
}

#[tauri::command]
async fn library_search(
    state: State<'_, AppState>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<HitOut>, String> {
    let kb = open_kb(&state)?;
    let lim = limit.unwrap_or(40);
    block(move || Ok(hits_out(library::search_notes(&kb, &query, lim)?))).await
}

#[tauri::command]
async fn library_resolve_cite(
    state: State<'_, AppState>,
    cite_id: String,
    linked_facts: Option<Vec<String>>,
) -> Result<CiteOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let (_notes, knowledge, _registry, computed) = library::load_world(&kb)?;
        let facts: Vec<FactId> = linked_facts
            .unwrap_or_default()
            .into_iter()
            .map(FactId::new)
            .collect();
        let note_id = library::note_id_for_cite(&cite_id, &computed, &knowledge, &facts)?;
        Ok(CiteOut {
            note_id: note_id.to_string(),
        })
    })
    .await
}

#[tauri::command]
async fn library_entity_facts(
    state: State<'_, AppState>,
    entity_id: String,
) -> Result<Vec<FactLineOut>, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let (_notes, _knowledge, registry, computed) = library::load_world(&kb)?;
        Ok(fact_lines_out(library::facts_for_entity(
            &EntityId::new(entity_id),
            &registry,
            &computed,
        )))
    })
    .await
}

#[tauri::command]
async fn config_get() -> Result<Config, String> {
    block(|| Config::load_from(&Config::path())).await
}

#[tauri::command]
async fn config_save(app: AppHandle, state: State<'_, AppState>, config: Config) -> Result<(), String> {
    let hotkey = config.capture_hotkey.clone();
    let anthropic = matches!(config.provider, Provider::Anthropic { .. });
    block(move || config.save_to(&Config::path())).await?;
    if let Err(err) = apply_capture_hotkey(&app, state.inner(), &hotkey) {
        let _ = app.emit("hotkey-error", hotkey_failure_message(&hotkey, &err));
    }
    // Anthropic does not need a CLI probe — unblock Ask/chip immediately.
    if anthropic {
        set_connector_status(&state.inner, ConnectorStatus::Ready);
        emit_status(&app, &state.inner);
    }
    // Connector path: probe finishes then emits (do not emit stale pre-probe status).
    kick_probe(app.clone(), Arc::clone(&state.inner));
    Ok(())
}

#[tauri::command]
async fn connector_status() -> Result<ConnectorDetailOut, String> {
    block(|| {
        let cfg = Config::load_from(&Config::path())?;
        Ok(connector_detail_for(&cfg))
    })
    .await
}

#[tauri::command]
async fn api_key_set(provider: String, key: String) -> Result<(), String> {
    block(move || {
        if provider != "anthropic" {
            anyhow::bail!("unsupported provider `{provider}`");
        }
        secret::set_anthropic(&key)?;
        Ok(())
    })
    .await
}

#[tauri::command]
async fn api_key_clear(provider: String) -> Result<(), String> {
    block(move || {
        if provider != "anthropic" {
            anyhow::bail!("unsupported provider `{provider}`");
        }
        secret::clear_anthropic()?;
        Ok(())
    })
    .await
}

#[tauri::command]
async fn api_key_present(provider: String) -> Result<bool, String> {
    block(move || {
        if provider != "anthropic" {
            anyhow::bail!("unsupported provider `{provider}`");
        }
        Ok(secret::anthropic_present())
    })
    .await
}

#[tauri::command]
async fn owner_get(state: State<'_, AppState>) -> Result<OwnerOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        let info = kb.owner_info()?;
        Ok(OwnerOut {
            name: info.name,
            aliases: info.aliases,
        })
    })
    .await
}

#[tauri::command]
async fn owner_add_aliases(state: State<'_, AppState>, aliases: Vec<String>) -> Result<OwnerOut, String> {
    let kb = open_kb(&state)?;
    block(move || {
        kb.add_owner_aliases(&aliases)?;
        let info = kb.owner_info()?;
        Ok(OwnerOut {
            name: info.name,
            aliases: info.aliases,
        })
    })
    .await
}

#[tauri::command]
async fn capture_show(app: AppHandle) -> Result<(), String> {
    show_capture(&app);
    Ok(())
}

#[tauri::command]
async fn capture_hide(app: AppHandle) -> Result<(), String> {
    hide_capture(&app);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let state = AppState::new();
    let tick_state = Arc::clone(&state.inner);
    let probe_state = Arc::clone(&state.inner);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(state)
        .setup(move |app| {
            setup_capture_window(app.handle())?;
            setup_tray(app.handle())?;

            let hotkey = Config::load_from(&Config::path())
                .map(|cfg| cfg.capture_hotkey)
                .unwrap_or_else(|_| Config::default().capture_hotkey);
            if let Err(err) = apply_capture_hotkey(app.handle(), app.state::<AppState>().inner(), &hotkey)
            {
                let message = hotkey_failure_message(&hotkey, &err);
                eprintln!("pith hotkey: {message}");
                let handle = app.handle().clone();
                // Main webview may not be ready yet; emit shortly after.
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(800));
                    let _ = handle.emit("hotkey-error", message);
                });
            }

            let handle = app.handle().clone();
            let inner = tick_state;
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(2));
                    emit_status(&handle, &inner);
                }
            });
            let probe_handle = app.handle().clone();
            let inner = probe_state;
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(60));
                    kick_probe(probe_handle.clone(), Arc::clone(&inner));
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Keep main and capture alive for tray/hotkey reopen; Quit exits the process.
            if matches!(window.label(), "main" | "capture") {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            kb_init,
            kb_open,
            note_add,
            status,
            ask,
            questions_list,
            questions_answer,
            fact_retract,
            fact_replace,
            undo_batch,
            batches_list,
            failed_notes,
            library_ledger,
            library_note_facts,
            library_entities,
            library_state_page,
            library_search,
            library_resolve_cite,
            library_entity_facts,
            config_get,
            config_save,
            connector_status,
            api_key_set,
            api_key_clear,
            api_key_present,
            owner_get,
            owner_add_aliases,
            capture_show,
            capture_hide,
        ])
        .run(tauri::generate_context!())
        .expect("error while running pith");
}
