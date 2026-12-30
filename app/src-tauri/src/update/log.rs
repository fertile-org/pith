use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const UPDATER_LOG: &str = "updater.log";

pub fn updater_log_path(logs_dir: &Path) -> PathBuf {
    logs_dir.join(UPDATER_LOG)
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
        .open(updater_log_path(logs_dir))
    {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn append_updater_log_writes_updater_events_under_the_app_logs_directory() {
        let dir = tempdir().unwrap();
        append_updater_log(dir.path(), "checking-for-update");
        append_updater_log(dir.path(), "error: offline");
        let body = fs::read_to_string(updater_log_path(dir.path())).unwrap();
        assert!(body.contains("checking-for-update"));
        assert!(body.contains("error: offline"));
    }
}
