use super::endpoints::update_base;
use serde_json::Value;
use std::fs;
use std::path::Path;

pub fn read_updater_mode(json_text: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<Value>(json_text) else {
        return false;
    };
    parsed.get("inPlaceUpdates").and_then(Value::as_bool) == Some(true)
        || parsed.get("macInPlaceUpdates").and_then(Value::as_bool) == Some(true)
}

pub fn read_update_base(json_text: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(json_text).ok()?;
    let value = parsed.get("updateBase")?.as_str()?.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

pub fn packaged_mode_text(resource_dir: Option<&Path>) -> String {
    let candidates = [
        resource_dir.map(|dir| dir.join("updater-mode.json")),
        Some(Path::new("updater-mode.json").to_path_buf()),
        Some(Path::new("app/src-tauri/updater-mode.json").to_path_buf()),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Ok(text) = fs::read_to_string(candidate) {
            return text;
        }
    }
    String::new()
}

pub fn packaged_in_place_updates(mode_text: &str, packaged: bool, platform: &str) -> bool {
    if !packaged {
        return false;
    }
    if platform == "linux" {
        return false;
    }
    read_updater_mode(mode_text)
}

pub fn packaged_update_base(mode_text: &str) -> String {
    update_base(read_update_base(mode_text).as_deref()).unwrap_or_else(|_| {
        super::endpoints::DEFAULT_UPDATE_BASE.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_mode_and_packaged_update_base_come_from_updater_mode_json() {
        assert!(read_updater_mode("{\"inPlaceUpdates\":true}\n"));
        assert!(read_updater_mode("{\"macInPlaceUpdates\":true}\n"));
        assert!(!read_updater_mode("{\"inPlaceUpdates\":false}\n"));
        assert!(!read_updater_mode(""));
        assert!(!read_updater_mode("{"));
        assert_eq!(
            read_update_base("{\"updateBase\":\"https://apt.example.com\"}").as_deref(),
            Some("https://apt.example.com")
        );
        assert_eq!(read_update_base("{\"updateBase\":\"  \"}"), None);
        assert!(!packaged_in_place_updates("{\"inPlaceUpdates\":true}", false, "darwin"));
        assert!(!packaged_in_place_updates("{\"inPlaceUpdates\":true}", true, "linux"));
        assert!(packaged_in_place_updates("{\"inPlaceUpdates\":true}", true, "darwin"));
    }
}
