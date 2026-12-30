use super::check::is_newer;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub const DEB_PACKAGE: &str = "pith";
pub const INSTALL_POLL_MS: u64 = 10 * 1000;

pub fn app_version_from_deb(deb_version: &str) -> Option<String> {
    let version = deb_version.trim().replace("~rc.", "-rc.");
    if regex_app_version(&version) {
        Some(version)
    } else {
        None
    }
}

fn regex_app_version(version: &str) -> bool {
    let (core, rc) = match version.split_once("-rc.") {
        Some((core, rc)) => (core, Some(rc)),
        None => (version, None),
    };
    let parts: Vec<_> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|part| part.parse::<u64>().is_err()) {
        return false;
    }
    match rc {
        Some(value) => !value.is_empty() && value.parse::<u64>().is_ok(),
        None => true,
    }
}

pub fn read_installed_version() -> Option<String> {
    let output = Command::new("dpkg-query")
        .args(["-W", "-f=${Version}", DEB_PACKAGE])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    app_version_from_deb(&String::from_utf8_lossy(&output.stdout))
}

pub struct LinuxWatch {
    stop: Arc<AtomicBool>,
}

impl LinuxWatch {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn watch_linux_install<F>(current_version: String, mut on_installed: F) -> LinuxWatch
where
    F: FnMut(String) + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    thread::spawn(move || {
        loop {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            if let Some(installed) = read_installed_version() {
                if is_newer(&installed, &current_version) {
                    if !flag.load(Ordering::SeqCst) {
                        on_installed(installed);
                    }
                    return;
                }
            }
            thread::sleep(Duration::from_millis(INSTALL_POLL_MS));
        }
    });
    LinuxWatch { stop }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deb_versions_map_back_to_app_versions() {
        assert_eq!(DEB_PACKAGE, "pith");
        assert_eq!(
            app_version_from_deb("0.1.0~rc.10\n").as_deref(),
            Some("0.1.0-rc.10")
        );
        assert_eq!(app_version_from_deb("1.2.3").as_deref(), Some("1.2.3"));
        assert_eq!(app_version_from_deb(""), None);
        assert_eq!(app_version_from_deb("1:2.0-1ubuntu1"), None);
    }
}
