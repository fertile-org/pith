/// True when this macOS install cannot receive an in-place update
/// (DMG / App Translocation / outside Applications).
pub fn mac_install_blocked(exec_path: &str, is_in_applications_folder: Option<bool>) -> bool {
    if exec_path.contains("/AppTranslocation/") {
        return true;
    }
    if exec_path.starts_with("/Volumes/") {
        return true;
    }
    if is_in_applications_folder == Some(false) {
        return true;
    }
    false
}

pub fn is_in_applications_folder(exec_path: &str) -> bool {
    exec_path.starts_with("/Applications/")
        || exec_path.contains("/Applications/Pith.app/")
        || home_applications(exec_path)
}

fn home_applications(exec_path: &str) -> bool {
    if let Some(home) = dirs::home_dir() {
        let prefix = home.join("Applications");
        return exec_path.starts_with(&*prefix.to_string_lossy());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_install_blocked_detects_translocation_dmg_volumes_and_outside_applications() {
        assert!(mac_install_blocked(
            "/private/var/folders/xx/AppTranslocation/ABC/d/Pith.app/Contents/MacOS/Pith",
            Some(false)
        ));
        assert!(mac_install_blocked(
            "/Volumes/Pith 0.1.12/Pith.app/Contents/MacOS/Pith",
            Some(false)
        ));
        assert!(mac_install_blocked(
            "/Users/me/Downloads/Pith.app/Contents/MacOS/Pith",
            Some(false)
        ));
        assert!(!mac_install_blocked(
            "/Applications/Pith.app/Contents/MacOS/Pith",
            Some(true)
        ));
    }
}
