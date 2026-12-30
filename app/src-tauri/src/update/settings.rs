use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const UPDATE_SETTINGS_NAME: &str = "update-settings.json";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateSettings {
    #[serde(rename = "automaticUpdates")]
    pub automatic_updates: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            automatic_updates: true,
        }
    }
}

pub fn settings_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pith")
        .join(UPDATE_SETTINGS_NAME)
}

pub fn read_update_settings(file: &Path) -> UpdateSettings {
    let Ok(text) = fs::read_to_string(file) else {
        return UpdateSettings::default();
    };
    serde_json::from_str::<UpdateSettings>(&text).unwrap_or_default()
}

pub fn write_update_settings(file: &Path, settings: &UpdateSettings) -> Result<UpdateSettings, String> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let next = UpdateSettings {
        automatic_updates: settings.automatic_updates,
    };
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, format!("{}\n", serde_json::to_string(&next).unwrap())).map_err(|err| err.to_string())?;
    fs::rename(&tmp, file).map_err(|err| err.to_string())?;
    Ok(next)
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
        assert_eq!(
            read_update_settings(&file),
            UpdateSettings { automatic_updates: false }
        );
        write_update_settings(&file, &UpdateSettings { automatic_updates: true }).unwrap();
        assert_eq!(
            read_update_settings(&file),
            UpdateSettings { automatic_updates: true }
        );
    }
}
