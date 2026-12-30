//! Settings, updater.log, packaged mode, and macOS install location.

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const UPDATE_SETTINGS_NAME: &str = "update-settings.json";
pub const UPDATER_LOG: &str = "updater.log";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateSettings {
    #[serde(rename = "automaticUpdates")]
    pub automatic_updates: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { automatic_updates: true }
    }
}

pub fn read_update_settings(file: &Path) -> UpdateSettings {
    let Ok(text) = fs::read_to_string(file) else {
        return UpdateSettings::default();
    };
    serde_json::from_str::<UpdateSettings>(&text).unwrap_or_default()
}

pub fn write_update_settings(file: &Path, settings: &UpdateSettings) -> std::io::Result<UpdateSettings> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let next = UpdateSettings {
        automatic_updates: settings.automatic_updates,
    };
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, format!("{}\n", serde_json::to_string(&next).unwrap()))?;
    fs::rename(&tmp, file)?;
    Ok(next)
}

pub fn append_updater_log(logs_dir: &Path, message: &str) {
    if logs_dir.as_os_str().is_empty() {
        return;
    }
    let _ = fs::create_dir_all(logs_dir);
    let line = format!("{} {message}\n", chrono::Utc::now().to_rfc3339());
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join(UPDATER_LOG))
    {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
pub fn updater_log_path(logs_dir: &Path) -> PathBuf {
    logs_dir.join(UPDATER_LOG)
}

#[derive(Clone, Debug, Default)]
pub struct UpdaterMode {
    pub mac_in_place_updates: bool,
    pub windows_in_place_updates: bool,
    pub update_base: Option<String>,
}

pub fn read_updater_mode(json_text: &str) -> UpdaterMode {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return UpdaterMode::default();
    };
    let update_base = value
        .get("updateBase")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    UpdaterMode {
        mac_in_place_updates: value.get("macInPlaceUpdates") == Some(&serde_json::Value::Bool(true)),
        windows_in_place_updates: value.get("windowsInPlaceUpdates") == Some(&serde_json::Value::Bool(true)),
        update_base,
    }
}

pub fn mac_install_blocked(exec_path: &str, in_applications: Option<bool>) -> bool {
    if exec_path.contains("/AppTranslocation/") {
        return true;
    }
    if exec_path.starts_with("/Volumes/") {
        return true;
    }
    in_applications == Some(false)
}

pub fn macos_in_applications(exec_path: &str) -> bool {
    exec_path.starts_with("/Applications/")
        || exec_path.contains("/Applications/Pith.app/")
        || home_applications(exec_path)
}

fn home_applications(exec_path: &str) -> bool {
    let Some(home) = std::env::var_os("HOME") else { return false };
    let prefix = PathBuf::from(home).join("Applications");
    exec_path.starts_with(&*prefix.to_string_lossy())
}

pub fn macos_app_bundle(exec_path: &Path) -> Option<PathBuf> {
    let mut current = exec_path.to_path_buf();
    while let Some(parent) = current.parent() {
        if current.extension().and_then(|s| s.to_str()) == Some("app") {
            return Some(current);
        }
        current = parent.to_path_buf();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn automatic_updates_default_on_and_persist_across_reads() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("update-settings.json");
        assert_eq!(read_update_settings(&missing), UpdateSettings { automatic_updates: true });

        let broken = dir.path().join("broken.json");
        fs::write(&broken, "{").unwrap();
        assert_eq!(read_update_settings(&broken), UpdateSettings { automatic_updates: true });

        let file = dir.path().join("nested").join("update-settings.json");
        assert_eq!(
            write_update_settings(&file, &UpdateSettings { automatic_updates: false }).unwrap(),
            UpdateSettings { automatic_updates: false }
        );
        assert_eq!(read_update_settings(&file), UpdateSettings { automatic_updates: false });
        assert!(fs::read_to_string(&file).unwrap().contains("\"automaticUpdates\":false"));
    }

    #[test]
    fn append_updater_log_writes_under_the_app_logs_directory() {
        let dir = tempdir().unwrap();
        append_updater_log(dir.path(), "checking-for-update");
        append_updater_log(dir.path(), "error: offline");
        let body = fs::read_to_string(updater_log_path(dir.path())).unwrap();
        assert!(body.contains("checking-for-update"));
        assert!(body.contains("error: offline"));
    }

    #[test]
    fn updater_mode_and_packaged_update_base_come_from_updater_mode_json() {
        assert!(read_updater_mode("{\"macInPlaceUpdates\":true}\n").mac_in_place_updates);
        assert!(!read_updater_mode("{\"macInPlaceUpdates\":false}\n").mac_in_place_updates);
        assert!(!read_updater_mode("").mac_in_place_updates);
        assert!(!read_updater_mode("{").mac_in_place_updates);
        assert_eq!(
            read_updater_mode("{\"updateBase\":\"https://apt.example.com\"}").update_base.as_deref(),
            Some("https://apt.example.com")
        );
        assert_eq!(read_updater_mode("{\"updateBase\":\"  \"}").update_base, None);
    }

    #[test]
    fn mac_install_is_blocked_outside_applications() {
        assert!(mac_install_blocked("/private/var/folders/AppTranslocation/Pith.app/Contents/MacOS/pith-app", Some(true)));
        assert!(mac_install_blocked("/Volumes/Pith/Pith.app/Contents/MacOS/pith-app", Some(true)));
        assert!(mac_install_blocked("/Users/me/Downloads/Pith.app/Contents/MacOS/pith-app", Some(false)));
        assert!(!mac_install_blocked("/Applications/Pith.app/Contents/MacOS/pith-app", Some(true)));
    }
}
