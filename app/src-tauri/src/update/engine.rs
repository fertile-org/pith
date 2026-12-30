use super::check::{check_for_update, CheckOutcome};
use super::endpoints::RELEASE_REPO;
use super::linux::{watch_linux_install, LinuxWatch};
use super::log::append_updater_log;
use super::mac_location::{is_in_applications_folder, mac_install_blocked};
use super::mode::{packaged_in_place_updates, packaged_mode_text, packaged_update_base};
use super::plan::{
    banner_for_update, in_place_check_result, Availability, Banner, CheckResult, DownloadPhase,
    DownloadState, LatestCheck, IN_PLACE_NOT_AVAILABLE_REASON, UPDATE_INTERVAL_MS,
};
use super::settings::{read_update_settings, settings_path, write_update_settings, UpdateSettings};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

#[derive(Clone)]
pub struct UpdateState {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    banner: Option<Banner>,
    availability: Option<Availability>,
    download: Option<DownloadState>,
    linux_installed: Option<String>,
    in_place_ready: bool,
    in_place_unavailable_reason: Option<String>,
    packaged: bool,
    platform: String,
    current_version: String,
    update_base: String,
    logs_dir: PathBuf,
    loop_running: bool,
    check_generation: u64,
    linux_watch: Option<LinuxWatch>,
    pending_bytes: Option<Vec<u8>>,
}

#[derive(Serialize)]
pub struct AppInfo {
    version: String,
    platform: String,
    arch: String,
    #[serde(rename = "macInPlaceUpdates")]
    mac_in_place_updates: bool,
    #[serde(rename = "inPlaceUpdates")]
    in_place_updates: bool,
}

fn platform_name() -> String {
    if cfg!(target_os = "macos") {
        "darwin".into()
    } else if cfg!(target_os = "windows") {
        "win32".into()
    } else {
        "linux".into()
    }
}

fn log(inner: &Inner, message: &str) {
    append_updater_log(&inner.logs_dir, message);
}

fn current_mac_install_blocked(inner: &Inner) -> bool {
    if inner.platform != "darwin" || !inner.packaged {
        return false;
    }
    let exec = std::env::current_exe()
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    mac_install_blocked(&exec, Some(is_in_applications_folder(&exec)))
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
        .map(|download| download.version.clone())
        .or_else(|| inner.availability.as_ref().map(|item| item.version.clone()))
        .unwrap_or_default();
    inner.download = Some(DownloadState {
        phase: DownloadPhase::Failed,
        version,
        reason: Some(if reason.trim().is_empty() {
            "Update download failed.".into()
        } else {
            reason.to_string()
        }),
    });
    inner.pending_bytes = None;
    log(
        inner,
        &format!(
            "in-place failed: {}",
            inner
                .download
                .as_ref()
                .and_then(|download| download.reason.clone())
                .unwrap_or_default()
        ),
    );
    publish_banner(app, inner);
}

fn automatic_updates_enabled() -> bool {
    read_update_settings(&settings_path()).automatic_updates
}

fn packaged_flag() -> bool {
    !cfg!(debug_assertions)
}

impl UpdateState {
    pub fn new(app: &AppHandle) -> Self {
        let packaged = packaged_flag();
        let resource_dir = app.path().resource_dir().ok();
        let mode_text = packaged_mode_text(resource_dir.as_deref());
        let platform = platform_name();
        let logs_dir = app
            .path()
            .app_log_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("pith-logs"));
        let version = app.package_info().version.to_string();
        Self {
            inner: Arc::new(Mutex::new(Inner {
                banner: None,
                availability: None,
                download: None,
                linux_installed: None,
                in_place_ready: packaged_in_place_updates(&mode_text, packaged, &platform),
                in_place_unavailable_reason: None,
                packaged,
                platform,
                current_version: version,
                update_base: packaged_update_base(&mode_text),
                logs_dir,
                loop_running: false,
                check_generation: 0,
                linux_watch: None,
                pending_bytes: None,
            })),
        }
    }
}

fn sync_linux_watch(app: &AppHandle, state: &UpdateState) {
    let mut inner = state.inner.lock().unwrap();
    if inner.platform != "linux" || !inner.packaged {
        return;
    }
    let want = inner.availability.is_some() && inner.linux_installed.is_none();
    if want && inner.linux_watch.is_none() {
        let current = inner.current_version.clone();
        let handle = app.clone();
        let watch_state = state.clone();
        inner.linux_watch = Some(watch_linux_install(current, move |version| {
            let mut inner = watch_state.inner.lock().unwrap();
            inner.linux_watch = None;
            inner.linux_installed = Some(version);
            publish_banner(&handle, &mut inner);
        }));
    } else if !want {
        if let Some(watch) = inner.linux_watch.take() {
            watch.stop();
        }
    }
}

async fn start_in_place_download(app: AppHandle, state: UpdateState, version: &str, await_check: bool) {
    {
        let inner = state.inner.lock().unwrap();
        if inner.download.as_ref().map(|download| {
            download.phase == DownloadPhase::Downloaded && download.version == version
        }) == Some(true)
        {
            return;
        }
        if !inner.in_place_ready {
            drop(inner);
            let mut inner = state.inner.lock().unwrap();
            let reason = inner
                .in_place_unavailable_reason
                .clone()
                .unwrap_or_else(|| "The in-place updater is not available.".into());
            mark_in_place_failed(&app, &mut inner, &reason);
            return;
        }
    }
    {
        let mut inner = state.inner.lock().unwrap();
        inner.download = Some(DownloadState {
            phase: DownloadPhase::Downloading,
            version: version.to_string(),
            reason: None,
        });
        log(&inner, "checking-for-update");
    }

    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(error) => {
            let mut inner = state.inner.lock().unwrap();
            inner.in_place_ready = false;
            inner.in_place_unavailable_reason = Some(error.to_string());
            log(
                &inner,
                &format!("updater load failed: {error}"),
            );
            mark_in_place_failed(&app, &mut inner, &error.to_string());
            return;
        }
    };

    let pending_app = app.clone();
    let pending_state = state.clone();
    let pending = async move {
        let app = pending_app;
        let state = pending_state;
        match updater.check().await {
            Ok(Some(update)) => {
                {
                    let inner = state.inner.lock().unwrap();
                    log(&inner, &format!("update-available: {}", update.version));
                }
                match update.download(|_, _| {}, || {}).await {
                    Ok(bytes) => {
                        let mut inner = state.inner.lock().unwrap();
                        inner.pending_bytes = Some(bytes);
                        inner.download = Some(DownloadState {
                            phase: DownloadPhase::Downloaded,
                            version: update.version.clone(),
                            reason: None,
                        });
                        log(&inner, &format!("ready to install: {}", update.version));
                        log(&inner, &format!("update-downloaded: {}", update.version));
                        publish_banner(&app, &mut inner);
                        Ok(update)
                    }
                    Err(error) => Err(error.to_string()),
                }
            }
            Ok(None) => {
                let mut inner = state.inner.lock().unwrap();
                log(&inner, "update-not-available");
                if inner.download.as_ref().map(|download| download.phase == DownloadPhase::Downloading)
                    == Some(true)
                {
                    mark_in_place_failed(&app, &mut inner, IN_PLACE_NOT_AVAILABLE_REASON);
                }
                Err(IN_PLACE_NOT_AVAILABLE_REASON.to_string())
            }
            Err(error) => Err(error.to_string()),
        }
    };

    if await_check {
        if let Err(error) = pending.await {
            let mut inner = state.inner.lock().unwrap();
            if inner.download.as_ref().map(|d| d.phase != DownloadPhase::Failed) != Some(false)
                && inner.download.as_ref().map(|d| d.phase == DownloadPhase::Downloaded) != Some(true)
            {
                mark_in_place_failed(&app, &mut inner, &error);
            }
        }
    } else {
        tauri::async_runtime::spawn(async move {
            if let Err(error) = pending.await {
                let mut inner = state.inner.lock().unwrap();
                if inner.download.as_ref().map(|d| d.phase == DownloadPhase::Downloaded) != Some(true)
                    && inner.download.as_ref().map(|d| d.phase == DownloadPhase::Failed) != Some(true)
                {
                    mark_in_place_failed(&app, &mut inner, &error);
                }
            }
        });
    }
}

async fn run_update_check(app: &AppHandle, state: &UpdateState, manual: bool) -> CheckOutcome {
    let generation = {
        let inner = state.inner.lock().unwrap();
        inner.check_generation
    };
    let (repo_version, base) = {
        let inner = state.inner.lock().unwrap();
        (inner.current_version.clone(), inner.update_base.clone())
    };
    let result = tauri::async_runtime::spawn_blocking({
        let repo_version = repo_version.clone();
        let base = base.clone();
        move || check_for_update(RELEASE_REPO, &repo_version, Some(&base))
    })
    .await
    .unwrap_or(CheckOutcome {
        status: "error".into(),
        version: None,
        url: None,
    });

    if !manual {
        let inner = state.inner.lock().unwrap();
        if generation != inner.check_generation {
            return result;
        }
    }

    if result.status == "available" {
        let version = result.version.clone().unwrap_or_default();
        let url = result.url.clone().unwrap_or_default();
        let (in_place, blocked) = {
            let mut inner = state.inner.lock().unwrap();
            inner.availability = Some(Availability {
                version: version.clone(),
                url,
            });
            (inner.in_place_ready, current_mac_install_blocked(&inner))
        };
        if in_place && !blocked {
            start_in_place_download(app.clone(), state.clone(), &version, manual).await;
        } else if blocked {
            let mut inner = state.inner.lock().unwrap();
            log(
                &inner,
                &format!("install blocked; skipping in-place update for {version}"),
            );
            if inner.download.as_ref().map(|d| d.phase == DownloadPhase::Downloading) == Some(true) {
                inner.download = None;
            }
        }
        let mut inner = state.inner.lock().unwrap();
        publish_banner(app, &mut inner);
    } else if result.status == "up-to-date" {
        let mut inner = state.inner.lock().unwrap();
        if inner.download.as_ref().map(|d| d.phase != DownloadPhase::Downloaded) != Some(false) {
            inner.availability = None;
            inner.download = None;
            inner.pending_bytes = None;
            publish_banner(app, &mut inner);
        }
    }
    sync_linux_watch(app, state);
    result
}

fn start_update_checks(app: AppHandle, state: UpdateState) {
    {
        let mut inner = state.inner.lock().unwrap();
        if inner.loop_running || !automatic_updates_enabled() {
            return;
        }
        inner.loop_running = true;
        log(&inner, "automatic updates on");
    }
    tauri::async_runtime::spawn(async move {
        loop {
            {
                let inner = state.inner.lock().unwrap();
                if !inner.loop_running {
                    break;
                }
            }
            let _ = run_update_check(&app, &state, false).await;
            tokio_sleep(UPDATE_INTERVAL_MS).await;
        }
    });
}

async fn tokio_sleep(ms: u64) {
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(Duration::from_millis(ms));
    })
    .await
    .ok();
}

fn stop_update_checks(state: &UpdateState) {
    let mut inner = state.inner.lock().unwrap();
    inner.loop_running = false;
    inner.check_generation = inner.check_generation.wrapping_add(1);
    if let Some(watch) = inner.linux_watch.take() {
        watch.stop();
    }
}

pub fn setup(app: &AppHandle) {
    let state = UpdateState::new(app);
    app.manage(state.clone());
    if automatic_updates_enabled() {
        start_update_checks(app.clone(), state);
    }
}

#[tauri::command]
pub fn update_app_info(state: tauri::State<UpdateState>) -> AppInfo {
    let inner = state.inner.lock().unwrap();
    AppInfo {
        version: inner.current_version.clone(),
        platform: inner.platform.clone(),
        arch: std::env::consts::ARCH.into(),
        mac_in_place_updates: inner.in_place_ready && inner.platform == "darwin",
        in_place_updates: inner.in_place_ready,
    }
}

#[tauri::command]
pub fn get_update_info(state: tauri::State<UpdateState>) -> Option<Banner> {
    state.inner.lock().unwrap().banner.clone()
}

#[tauri::command]
pub fn get_update_settings() -> UpdateSettings {
    read_update_settings(&settings_path())
}

#[tauri::command]
pub fn set_update_settings(
    app: AppHandle,
    state: tauri::State<UpdateState>,
    automatic_updates: bool,
) -> Result<UpdateSettings, String> {
    let saved = write_update_settings(
        &settings_path(),
        &UpdateSettings { automatic_updates },
    )?;
    if saved.automatic_updates {
        start_update_checks(app, state.inner_clone());
    } else {
        stop_update_checks(&state);
        let mut inner = state.inner.lock().unwrap();
        inner.banner = None;
        let _ = app.emit("update-info", Option::<Banner>::None);
    }
    Ok(saved)
}

impl UpdateState {
    fn inner_clone(&self) -> UpdateState {
        self.clone()
    }
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: tauri::State<'_, UpdateState>,
) -> Result<CheckResult, String> {
    let owned = state.inner.clone();
    let wrapper = UpdateState { inner: owned };
    let result = run_update_check(&app, &wrapper, true).await;
    let inner = wrapper.inner.lock().unwrap();
    if inner.in_place_ready {
        return Ok(in_place_check_result(
            inner.download.as_ref(),
            current_mac_install_blocked(&inner),
            Some(&LatestCheck {
                status: result.status.clone(),
                version: result.version.clone(),
            }),
            &inner.platform,
        ));
    }
    if result.status == "available" {
        if let Some(reason) = inner.in_place_unavailable_reason.clone() {
            return Ok(CheckResult {
                status: "failed".into(),
                version: None,
                reason: Some(reason),
            });
        }
        return Ok(CheckResult {
            status: "available".into(),
            version: result.version,
            reason: None,
        });
    }
    if result.status == "up-to-date" {
        return Ok(CheckResult {
            status: "up-to-date".into(),
            version: None,
            reason: None,
        });
    }
    Ok(CheckResult {
        status: "error".into(),
        version: None,
        reason: None,
    })
}

#[tauri::command]
pub fn move_to_applications(state: tauri::State<UpdateState>) -> Result<serde_json::Value, String> {
    let inner = state.inner.lock().unwrap();
    log(&inner, "move-to-applications requested");
    drop(inner);
    #[cfg(target_os = "macos")]
    {
        move_macos_app_to_applications()?;
        return Ok(serde_json::json!({ "moved": true }));
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(serde_json::json!({ "moved": false }))
    }
}

#[cfg(target_os = "macos")]
fn move_macos_app_to_applications() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| err.to_string())?;
    let bundle = exe
        .ancestors()
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .ok_or_else(|| "Pith is not running from an app bundle.".to_string())?
        .to_path_buf();
    let dest = PathBuf::from("/Applications/Pith.app");
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|err| err.to_string())?;
    }
    copy_dir(&bundle, &dest)?;
    std::process::Command::new("open")
        .arg(&dest)
        .spawn()
        .map_err(|err| err.to_string())?;
    std::process::exit(0);
}

#[cfg(target_os = "macos")]
fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|err| err.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let dest = to.join(entry.file_name());
        if entry.file_type().map_err(|err| err.to_string())?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            std::fs::copy(entry.path(), dest).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn restart_to_update(
    app: AppHandle,
    state: tauri::State<'_, UpdateState>,
) -> Result<(), String> {
    let platform = { state.inner.lock().unwrap().platform.clone() };
    if platform == "linux" {
        let installed = state.inner.lock().unwrap().linux_installed.clone();
        if installed.is_none() {
            return Ok(());
        }
        app.restart();
    }
    let bytes = {
        let inner = state.inner.lock().unwrap();
        if inner.download.as_ref().map(|d| d.phase == DownloadPhase::Downloaded) != Some(true) {
            return Ok(());
        }
        inner.pending_bytes.clone()
    };
    let Some(bytes) = bytes else {
        return Ok(());
    };
    stop_update_checks(&state);
    let updater = app.updater().map_err(|err| err.to_string())?;
    let update = updater
        .check()
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| IN_PLACE_NOT_AVAILABLE_REASON.to_string())?;
    update.install(bytes).map_err(|err| err.to_string())?;
    app.restart();
}

#[tauri::command]
pub fn open_update_url(url: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("update URL must be https".into());
    }
    open_url(&url)
}

fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|err| err.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map_err(|err| err.to_string())?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|err| err.to_string())?;
        Ok(())
    }
}
