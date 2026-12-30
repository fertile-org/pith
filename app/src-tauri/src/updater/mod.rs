//! Desktop auto-update: Coppice's state machine with Tauri's updater on
//! macOS and Windows, and apt + dpkg on Linux.

mod check;
mod endpoints;
mod linux;
mod plan;
mod support;

use check::{check_for_update, CheckStatus};
use endpoints::{tauri_update_feed, update_base};
use linux::{watch_linux_install, LinuxWatch};
use plan::{
    banner_for_update, in_place_check_result, Availability, Banner, CheckResult, DownloadPhase,
    DownloadState, LatestCheck, LatestStatus, UPDATE_INTERVAL_MS,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{
    append_updater_log, mac_install_blocked, macos_app_bundle, macos_in_applications,
    read_update_settings, read_updater_mode, write_update_settings, UpdateSettings,
    UPDATE_SETTINGS_NAME,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::UpdaterExt;

pub const IN_PLACE_NOT_AVAILABLE_REASON: &str =
    "Update feed has no newer build for this app (tauri.json may lag latest.json).";
pub const UPDATER_LOAD_ERROR: &str = "The Tauri updater failed to load.";

#[derive(Clone)]
pub struct UpdaterState {
    inner: Arc<Mutex<Inner>>,
    generation: Arc<AtomicU64>,
}

struct Inner {
    packaged: bool,
    platform: String,
    version: String,
    in_place_ready: bool,
    in_place_unavailable_reason: Option<String>,
    plugin_loaded: bool,
    update_base: String,
    availability: Option<Availability>,
    download: Option<DownloadState>,
    linux_installed: Option<String>,
    linux_watch: Option<LinuxWatch>,
    banner: Option<Banner>,
    pending: Option<(tauri_plugin_updater::Update, Vec<u8>)>,
    loop_running: bool,
    installing: bool,
    logs_dir: PathBuf,
    settings_path: PathBuf,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    version: String,
    platform: String,
    arch: String,
    mac_in_place_updates: bool,
    in_place_updates: bool,
}

impl UpdaterState {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                packaged: false,
                platform: current_platform(),
                version: env!("CARGO_PKG_VERSION").into(),
                in_place_ready: false,
                in_place_unavailable_reason: None,
                plugin_loaded: false,
                update_base: endpoints::DEFAULT_UPDATE_BASE.into(),
                availability: None,
                download: None,
                linux_installed: None,
                linux_watch: None,
                banner: None,
                pending: None,
                loop_running: false,
                installing: false,
                logs_dir: PathBuf::new(),
                settings_path: PathBuf::new(),
            })),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }
}

fn current_platform() -> String {
    if cfg!(target_os = "macos") {
        "darwin".into()
    } else if cfg!(target_os = "windows") {
        "windows".into()
    } else if cfg!(target_os = "linux") {
        "linux".into()
    } else {
        std::env::consts::OS.into()
    }
}

fn current_arch() -> String {
    match std::env::consts::ARCH {
        "aarch64" => "arm64".into(),
        "x86_64" => "x64".into(),
        other => other.into(),
    }
}

fn log_updater(inner: &Inner, message: &str) {
    append_updater_log(&inner.logs_dir, message);
}

fn packaged_mode(app: &AppHandle) -> support::UpdaterMode {
    let mut candidates = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join("updater-mode.json"));
    }
    candidates.push(PathBuf::from("updater-mode.json"));
    candidates.push(PathBuf::from("app/src-tauri/updater-mode.json"));
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(path) {
            return read_updater_mode(&text);
        }
    }
    support::UpdaterMode::default()
}

fn current_mac_install_blocked(inner: &Inner) -> bool {
    if inner.platform != "darwin" || !inner.packaged {
        return false;
    }
    let exec = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    mac_install_blocked(&exec, Some(macos_in_applications(&exec)))
}

fn publish_banner(app: &AppHandle, inner: &mut Inner) {
    inner.banner = banner_for_update(
        &inner.platform,
        inner.in_place_ready,
        inner.availability.as_ref(),
        inner.download.as_ref(),
        inner.linux_installed.as_deref(),
        current_mac_install_blocked(inner),
        inner.in_place_unavailable_reason.as_deref(),
    );
    let _ = app.emit("update-info", inner.banner.clone());
}

fn mark_in_place_failed(app: &AppHandle, inner: &mut Inner, reason: &str) {
    let version = inner
        .download
        .as_ref()
        .map(|d| d.version.clone())
        .or_else(|| inner.availability.as_ref().map(|a| a.version.clone()))
        .unwrap_or_default();
    let reason = if reason.trim().is_empty() {
        "Update download failed.".to_string()
    } else {
        reason.to_string()
    };
    inner.download = Some(DownloadState {
        phase: DownloadPhase::Failed,
        version,
        reason: Some(reason.clone()),
    });
    inner.pending = None;
    log_updater(inner, &format!("in-place failed: {reason}"));
    publish_banner(app, inner);
}

fn automatic_updates_enabled(inner: &Inner) -> bool {
    read_update_settings(&inner.settings_path).automatic_updates
}

fn stop_linux_watch(inner: &mut Inner) {
    if let Some(watch) = inner.linux_watch.take() {
        watch.stop();
    }
}

fn sync_linux_install_watch(app: &AppHandle, state: &UpdaterState) {
    let mut inner = state.inner.lock().expect("updater");
    if inner.platform != "linux" || !inner.packaged {
        return;
    }
    let want = inner.availability.is_some() && inner.linux_installed.is_none();
    if want && inner.linux_watch.is_none() {
        let app = app.clone();
        let state = state.clone();
        let version = inner.version.clone();
        inner.linux_watch = Some(watch_linux_install(version, move |installed| {
            let mut inner = state.inner.lock().expect("updater");
            inner.linux_watch = None;
            inner.linux_installed = Some(installed);
            publish_banner(&app, &mut inner);
        }));
    } else if !want {
        stop_linux_watch(&mut inner);
    }
}

async fn start_in_place_download(app: AppHandle, state: UpdaterState, version: String, await_check: bool) {
    {
        let mut inner = state.inner.lock().expect("updater");
        if !inner.plugin_loaded {
            let reason = inner
                .in_place_unavailable_reason
                .clone()
                .unwrap_or_else(|| "The in-place updater is not available.".into());
            mark_in_place_failed(&app, &mut inner, &reason);
            return;
        }
        if inner.download.as_ref().is_some_and(|d| d.phase == DownloadPhase::Downloaded && d.version == version)
        {
            return;
        }
        inner.download = Some(DownloadState {
            phase: DownloadPhase::Downloading,
            version: version.clone(),
            reason: None,
        });
        log_updater(&inner, "checking-for-update");
    }

    let feed = {
        let inner = state.inner.lock().expect("updater");
        tauri_update_feed(Some(&inner.update_base)).unwrap_or_else(|_| {
            format!("{}/updates/tauri.json", endpoints::DEFAULT_UPDATE_BASE)
        })
    };

    let work_app = app.clone();
    let work_state = state.clone();
    let work = async move {
        let url = url::Url::parse(&feed).map_err(|e| e.to_string())?;
        let updater = work_app
            .updater_builder()
            .endpoints(vec![url])
            .map_err(|e| e.to_string())?
            .build()
            .map_err(|e| e.to_string())?;
        match updater.check().await {
            Ok(Some(update)) => {
                {
                    let inner = work_state.inner.lock().expect("updater");
                    log_updater(&inner, &format!("update-available: {}", update.version));
                }
                let bytes = update
                    .download(|_, _| {}, || {})
                    .await
                    .map_err(|e| e.to_string())?;
                Ok((update, bytes))
            }
            Ok(None) => Err(IN_PLACE_NOT_AVAILABLE_REASON.to_string()),
            Err(err) => Err(err.to_string()),
        }
    };

    if await_check {
        match work.await {
            Ok(update) => finish_download(&app, &state, update),
            Err(reason) => {
                let mut inner = state.inner.lock().expect("updater");
                if inner.download.as_ref().is_some_and(|d| d.phase == DownloadPhase::Downloading) {
                    mark_in_place_failed(&app, &mut inner, &reason);
                } else {
                    log_updater(&inner, &format!("updater error: {reason}"));
                }
            }
        }
    } else {
        let app2 = app.clone();
        let state2 = state.clone();
        tauri::async_runtime::spawn(async move {
            match work.await {
                Ok(update) => finish_download(&app2, &state2, update),
                Err(reason) => {
                    let mut inner = state2.inner.lock().expect("updater");
                    if inner.download.as_ref().is_some_and(|d| d.phase == DownloadPhase::Downloading) {
                        mark_in_place_failed(&app2, &mut inner, &reason);
                    } else {
                        log_updater(&inner, &format!("updater error: {reason}"));
                    }
                }
            }
        });
    }
}

fn finish_download(
    app: &AppHandle,
    state: &UpdaterState,
    pending: (tauri_plugin_updater::Update, Vec<u8>),
) {
    let mut inner = state.inner.lock().expect("updater");
    let version = pending.0.version.clone();
    inner.pending = Some(pending);
    inner.download = Some(DownloadState {
        phase: DownloadPhase::Downloaded,
        version: version.clone(),
        reason: None,
    });
    log_updater(&inner, &format!("update-downloaded: {version}"));
    log_updater(&inner, &format!("ready to install: {version}"));
    publish_banner(app, &mut inner);
}

async fn run_update_check(app: AppHandle, state: UpdaterState, manual: bool) -> CheckStatus {
    let generation = state.generation.load(Ordering::SeqCst);
    let (current_version, update_base) = {
        let inner = state.inner.lock().expect("updater");
        (inner.version.clone(), inner.update_base.clone())
    };
    let result = check_for_update(&current_version, Some(&update_base)).await;
    if !manual && generation != state.generation.load(Ordering::SeqCst) {
        return result;
    }
    match &result {
        CheckStatus::Available { version, url } => {
            let (blocked, in_place, plugin) = {
                let mut inner = state.inner.lock().expect("updater");
                inner.availability = Some(Availability {
                    version: version.clone(),
                    url: url.clone(),
                });
                let blocked = current_mac_install_blocked(&inner);
                if blocked {
                    log_updater(&inner, &format!("install blocked; skipping in-place update for {version}"));
                    if inner.download.as_ref().is_some_and(|d| d.phase == DownloadPhase::Downloading) {
                        inner.download = None;
                    }
                }
                publish_banner(&app, &mut inner);
                (blocked, inner.in_place_ready, inner.plugin_loaded)
            };
            if in_place && plugin && !blocked {
                start_in_place_download(app.clone(), state.clone(), version.clone(), manual).await;
            } else if in_place && !plugin && !blocked {
                let mut inner = state.inner.lock().expect("updater");
                let reason = inner
                    .in_place_unavailable_reason
                    .clone()
                    .unwrap_or_else(|| UPDATER_LOAD_ERROR.into());
                mark_in_place_failed(&app, &mut inner, &reason);
            }
        }
        CheckStatus::UpToDate => {
            let mut inner = state.inner.lock().expect("updater");
            if inner.download.as_ref().is_none_or(|d| d.phase != DownloadPhase::Downloaded) {
                inner.availability = None;
                inner.download = None;
                inner.pending = None;
                publish_banner(&app, &mut inner);
            }
        }
        CheckStatus::Error => {}
    }
    sync_linux_install_watch(&app, &state);
    result
}

fn start_update_loop(app: AppHandle, state: UpdaterState) {
    {
        let mut inner = state.inner.lock().expect("updater");
        if inner.loop_running || !automatic_updates_enabled(&inner) {
            return;
        }
        inner.loop_running = true;
    }
    tauri::async_runtime::spawn(async move {
        loop {
            {
                let inner = state.inner.lock().expect("updater");
                if !inner.loop_running {
                    break;
                }
            }
            let _ = run_update_check(app.clone(), state.clone(), false).await;
            tokio_sleep(Duration::from_millis(UPDATE_INTERVAL_MS)).await;
        }
    });
}

async fn tokio_sleep(duration: Duration) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(duration)).await;
}

fn stop_update_loop(state: &UpdaterState) {
    let mut inner = state.inner.lock().expect("updater");
    inner.loop_running = false;
    state.generation.fetch_add(1, Ordering::SeqCst);
    stop_linux_watch(&mut inner);
}

pub fn setup(app: &AppHandle, state: &UpdaterState) {
    let packaged = !cfg!(debug_assertions);
    let mode = packaged_mode(app);
    let update_base = update_base(mode.update_base.as_deref()).unwrap_or_else(|_| endpoints::DEFAULT_UPDATE_BASE.into());
    let logs_dir = app.path().app_log_dir().unwrap_or_else(|_| PathBuf::from("."));
    let settings_path = app
        .path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(UPDATE_SETTINGS_NAME);
    let version = app.package_info().version.to_string();
    let platform = current_platform();
    let signed_in_place = match platform.as_str() {
        "darwin" => packaged && mode.mac_in_place_updates,
        "windows" => packaged && mode.windows_in_place_updates,
        _ => false,
    };

    let mut plugin_loaded = false;
    let mut load_error = None;
    if signed_in_place {
        match app.plugin(tauri_plugin_updater::Builder::new().build()) {
            Ok(()) => plugin_loaded = true,
            Err(err) => {
                load_error = Some(format!("{UPDATER_LOAD_ERROR} {err}"));
            }
        }
    }

    {
        let mut inner = state.inner.lock().expect("updater");
        inner.packaged = packaged;
        inner.platform = platform;
        inner.version = version;
        inner.in_place_ready = signed_in_place && plugin_loaded;
        inner.in_place_unavailable_reason = if signed_in_place && !plugin_loaded {
            load_error.clone()
        } else {
            None
        };
        inner.plugin_loaded = plugin_loaded;
        inner.update_base = update_base;
        inner.logs_dir = logs_dir;
        inner.settings_path = settings_path;
        if let Some(reason) = &load_error {
            log_updater(&inner, &format!("updater load failed: {reason}"));
            inner.in_place_ready = false;
        }
        log_updater(
            &inner,
            &format!(
                "updater start packaged={} inPlace={} base={}",
                inner.packaged, inner.in_place_ready, inner.update_base
            ),
        );
    }

    start_update_loop(app.clone(), state.clone());
}

pub fn install_on_quit(app: &AppHandle, state: &UpdaterState) {
    let pending = {
        let inner = state.inner.lock().expect("updater");
        if inner.installing {
            return;
        }
        let downloaded = inner.download.as_ref().is_some_and(|d| d.phase == DownloadPhase::Downloaded);
        if downloaded && automatic_updates_enabled(&inner) {
            inner.pending.clone()
        } else {
            None
        }
    };
    if let Some((update, bytes)) = pending {
        let mut inner = state.inner.lock().expect("updater");
        inner.installing = true;
        log_updater(&inner, "installing downloaded update on quit");
        drop(inner);
        let _ = update.install(bytes);
        let _ = app;
    }
}

#[tauri::command]
pub fn update_app_info(state: State<'_, UpdaterState>) -> AppInfo {
    let inner = state.inner.lock().expect("updater");
    AppInfo {
        version: inner.version.clone(),
        platform: inner.platform.clone(),
        arch: current_arch(),
        mac_in_place_updates: inner.platform == "darwin" && inner.in_place_ready,
        in_place_updates: inner.in_place_ready,
    }
}

#[tauri::command]
pub fn update_info(state: State<'_, UpdaterState>) -> Option<Banner> {
    state.inner.lock().expect("updater").banner.clone()
}

#[tauri::command]
pub fn update_settings_get(state: State<'_, UpdaterState>) -> UpdateSettings {
    let inner = state.inner.lock().expect("updater");
    read_update_settings(&inner.settings_path)
}

#[tauri::command]
pub fn update_settings_set(
    app: AppHandle,
    state: State<'_, UpdaterState>,
    automatic_updates: bool,
) -> UpdateSettings {
    let saved = {
        let inner = state.inner.lock().expect("updater");
        write_update_settings(
            &inner.settings_path,
            &UpdateSettings { automatic_updates },
        )
        .unwrap_or(UpdateSettings { automatic_updates })
    };
    if saved.automatic_updates {
        start_update_loop(app, (*state).clone());
    } else {
        stop_update_loop(&state);
        let mut inner = state.inner.lock().expect("updater");
        inner.banner = None;
        let _ = app.emit("update-info", Option::<Banner>::None);
    }
    saved
}

#[tauri::command]
pub async fn check_for_updates(app: AppHandle, state: State<'_, UpdaterState>) -> Result<CheckResult, String> {
    let handle = (*state).clone();
    let result = run_update_check(app.clone(), handle, true).await;
    let inner = state.inner.lock().expect("updater");
    if inner.in_place_ready {
        let latest = match &result {
            CheckStatus::Available { version, .. } => LatestCheck {
                status: LatestStatus::Available,
                version: Some(version.clone()),
            },
            CheckStatus::UpToDate => LatestCheck {
                status: LatestStatus::UpToDate,
                version: None,
            },
            CheckStatus::Error => LatestCheck {
                status: LatestStatus::Error,
                version: None,
            },
        };
        return Ok(in_place_check_result(
            inner.download.as_ref(),
            current_mac_install_blocked(&inner),
            &latest,
        ));
    }
    if let CheckStatus::Available { .. } = result {
        if let Some(reason) = &inner.in_place_unavailable_reason {
            return Ok(CheckResult::Failed { reason: reason.clone() });
        }
    }
    Ok(match result {
        CheckStatus::Available { version, .. } => CheckResult::Available { version },
        CheckStatus::UpToDate => CheckResult::UpToDate,
        CheckStatus::Error => CheckResult::Error,
    })
}

#[tauri::command]
pub fn move_to_applications(app: AppHandle, state: State<'_, UpdaterState>) -> Result<MoveResult, String> {
    {
        let inner = state.inner.lock().expect("updater");
        log_updater(&inner, "move-to-applications requested");
    }
    if !cfg!(target_os = "macos") {
        return Ok(MoveResult { moved: false });
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let Some(bundle) = macos_app_bundle(&exe) else {
        return Ok(MoveResult { moved: false });
    };
    let dest = PathBuf::from("/Applications/Pith.app");
    if bundle == dest {
        return Ok(MoveResult { moved: true });
    }
    let status = std::process::Command::new("ditto")
        .arg(&bundle)
        .arg(&dest)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Ok(MoveResult { moved: false });
    }
    let _ = std::process::Command::new("open").arg(&dest).status();
    app.exit(0);
    Ok(MoveResult { moved: true })
}

#[derive(Serialize)]
pub struct MoveResult {
    moved: bool,
}

#[tauri::command]
pub fn restart_to_update(app: AppHandle, state: State<'_, UpdaterState>) -> Result<(), String> {
    let mut inner = state.inner.lock().expect("updater");
    if inner.platform == "linux" {
        if inner.linux_installed.is_none() {
            return Ok(());
        }
        drop(inner);
        app.restart();
    }
    if inner.download.as_ref().is_none_or(|d| d.phase != DownloadPhase::Downloaded) {
        return Ok(());
    }
    let Some((update, bytes)) = inner.pending.take() else {
        return Ok(());
    };
    inner.installing = true;
    log_updater(&inner, "restart to update");
    drop(inner);
    stop_update_loop(&state);
    update.install(bytes).map_err(|e| e.to_string())?;
    app.restart();
}

#[tauri::command]
pub fn open_update_url(url: String) -> Result<(), String> {
    let parsed = url::Url::parse(&url).map_err(|e| e.to_string())?;
    if parsed.scheme() != "https" {
        return Err("update links must be https".into());
    }
    open_in_browser(parsed.as_str())
}

fn open_in_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.status().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod engine_tests {
    use super::*;

    #[test]
    fn feed_lag_reason_names_the_tauri_manifest() {
        assert!(IN_PLACE_NOT_AVAILABLE_REASON.contains("tauri.json"));
        assert!(IN_PLACE_NOT_AVAILABLE_REASON.contains("latest.json"));
    }

    #[test]
    fn linux_does_not_use_the_tauri_updater_feed() {
        assert_eq!(linux::DEB_PACKAGE, "pith");
    }
}
