//! Banner and Settings check mapping. Port of Coppice updatePlan.mjs, with
//! Windows using the same in-place states as signed macOS.

use super::endpoints::DOWNLOAD_PAGE_URL;
use serde::Serialize;

pub const UPDATE_INTERVAL_MS: u64 = 4 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Banner {
    #[serde(rename = "download")]
    Download {
        version: String,
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "ready")]
    Ready { version: String },
    #[serde(rename = "move")]
    Move { version: String },
    #[serde(rename = "linux")]
    Linux { version: String },
}

#[derive(Clone, Debug, Default)]
pub struct Availability {
    pub version: String,
    #[allow(dead_code)]
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadPhase {
    Downloading,
    Downloaded,
    Failed,
}

#[derive(Clone, Debug)]
pub struct DownloadState {
    pub phase: DownloadPhase,
    pub version: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LatestCheck {
    pub status: LatestStatus,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LatestStatus {
    Available,
    UpToDate,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum CheckResult {
    Available { version: String },
    Downloading { version: String },
    Ready { version: String },
    Failed { reason: String },
    #[serde(rename = "up-to-date")]
    UpToDate,
    Error,
}

fn download_banner(version: &str, reason: Option<&str>) -> Banner {
    let reason = reason.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    Banner::Download {
        version: version.to_string(),
        url: DOWNLOAD_PAGE_URL.to_string(),
        reason,
    }
}

fn in_place_platform(platform: &str) -> bool {
    platform == "darwin" || platform == "windows"
}

pub fn banner_for_update(
    platform: &str,
    in_place_updates: bool,
    availability: Option<&Availability>,
    download: Option<&DownloadState>,
    linux_installed: Option<&str>,
    install_blocked: bool,
    in_place_unavailable_reason: Option<&str>,
) -> Option<Banner> {
    if platform == "linux" {
        if let Some(version) = linux_installed {
            return Some(Banner::Ready { version: version.to_string() });
        }
    }
    if platform == "darwin" && install_blocked {
        if let Some(availability) = availability {
            return Some(Banner::Move { version: availability.version.clone() });
        }
    }
    if in_place_platform(platform) && in_place_updates {
        if let Some(download) = download {
            if download.phase == DownloadPhase::Downloaded && !download.version.is_empty() {
                return Some(Banner::Ready { version: download.version.clone() });
            }
            if download.phase == DownloadPhase::Failed {
                if let Some(availability) = availability {
                    return Some(download_banner(
                        &availability.version,
                        download.reason.as_deref().or(Some("Update download failed.")),
                    ));
                }
            }
        }
        return None;
    }
    let availability = availability?;
    if platform == "linux" {
        return Some(Banner::Linux { version: availability.version.clone() });
    }
    if in_place_platform(platform) {
        return Some(download_banner(&availability.version, in_place_unavailable_reason));
    }
    None
}

pub fn in_place_check_result(
    download: Option<&DownloadState>,
    install_blocked: bool,
    latest: &LatestCheck,
) -> CheckResult {
    if install_blocked && (download.is_some() || latest.status == LatestStatus::Available) {
        return CheckResult::Failed {
            reason: "Move Pith to the Applications folder to update in place.".into(),
        };
    }
    if let Some(download) = download {
        if download.phase == DownloadPhase::Downloaded && !download.version.is_empty() {
            return CheckResult::Ready { version: download.version.clone() };
        }
        if download.phase == DownloadPhase::Downloading && !download.version.is_empty() {
            return CheckResult::Downloading { version: download.version.clone() };
        }
        if download.phase == DownloadPhase::Failed {
            return CheckResult::Failed {
                reason: download
                    .reason
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Update download failed.".into()),
            };
        }
    }
    if latest.status == LatestStatus::Available {
        if let Some(version) = &latest.version {
            return CheckResult::Available { version: version.clone() };
        }
    }
    if latest.status == LatestStatus::UpToDate {
        return CheckResult::UpToDate;
    }
    CheckResult::Error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available() -> Availability {
        Availability {
            version: "1.4.0-rc.2".into(),
            url: "https://example/rc".into(),
        }
    }

    #[test]
    fn banner_covers_linux_mac_windows_download_ready_failed_move_and_quiet_paths() {
        let available = available();
        assert_eq!(
            banner_for_update("linux", false, Some(&available), None, None, false, None),
            Some(Banner::Linux { version: "1.4.0-rc.2".into() })
        );
        assert_eq!(
            banner_for_update("linux", false, Some(&available), None, Some("1.4.0-rc.2"), false, None),
            Some(Banner::Ready { version: "1.4.0-rc.2".into() })
        );
        assert_eq!(
            banner_for_update("darwin", false, Some(&available), None, None, false, None),
            Some(Banner::Download {
                version: "1.4.0-rc.2".into(),
                url: DOWNLOAD_PAGE_URL.into(),
                reason: None,
            })
        );
        assert_eq!(
            banner_for_update(
                "darwin",
                false,
                Some(&available),
                None,
                None,
                false,
                Some("The updater failed to load."),
            ),
            Some(Banner::Download {
                version: "1.4.0-rc.2".into(),
                url: DOWNLOAD_PAGE_URL.into(),
                reason: Some("The updater failed to load.".into()),
            })
        );
        assert_eq!(
            banner_for_update(
                "darwin",
                true,
                Some(&available),
                Some(&DownloadState {
                    phase: DownloadPhase::Downloading,
                    version: "1.4.0-rc.2".into(),
                    reason: None,
                }),
                None,
                false,
                None,
            ),
            None
        );
        assert_eq!(
            banner_for_update(
                "darwin",
                true,
                Some(&available),
                Some(&DownloadState {
                    phase: DownloadPhase::Downloaded,
                    version: "1.4.0-rc.2".into(),
                    reason: None,
                }),
                None,
                false,
                None,
            ),
            Some(Banner::Ready { version: "1.4.0-rc.2".into() })
        );
        assert_eq!(
            banner_for_update(
                "windows",
                true,
                Some(&available),
                Some(&DownloadState {
                    phase: DownloadPhase::Failed,
                    version: "1.4.0-rc.2".into(),
                    reason: Some("offline".into()),
                }),
                None,
                false,
                None,
            ),
            Some(Banner::Download {
                version: "1.4.0-rc.2".into(),
                url: DOWNLOAD_PAGE_URL.into(),
                reason: Some("offline".into()),
            })
        );
        assert_eq!(
            banner_for_update("darwin", true, Some(&available), None, None, true, None),
            Some(Banner::Move { version: "1.4.0-rc.2".into() })
        );
        assert_eq!(banner_for_update("linux", false, None, None, None, false, None), None);
        assert_eq!(
            banner_for_update("windows", false, Some(&available), None, None, false, None),
            Some(Banner::Download {
                version: "1.4.0-rc.2".into(),
                url: DOWNLOAD_PAGE_URL.into(),
                reason: None,
            })
        );
    }

    #[test]
    fn in_place_check_result_reports_downloading_ready_and_failed_outcomes() {
        let latest = LatestCheck {
            status: LatestStatus::Available,
            version: Some("1.2.0".into()),
        };
        assert_eq!(
            in_place_check_result(
                Some(&DownloadState {
                    phase: DownloadPhase::Downloading,
                    version: "1.2.0".into(),
                    reason: None,
                }),
                false,
                &latest,
            ),
            CheckResult::Downloading { version: "1.2.0".into() }
        );
        assert_eq!(
            in_place_check_result(
                Some(&DownloadState {
                    phase: DownloadPhase::Downloaded,
                    version: "1.2.0".into(),
                    reason: None,
                }),
                false,
                &latest,
            ),
            CheckResult::Ready { version: "1.2.0".into() }
        );
        assert_eq!(
            in_place_check_result(
                Some(&DownloadState {
                    phase: DownloadPhase::Failed,
                    version: "1.2.0".into(),
                    reason: Some("network down".into()),
                }),
                false,
                &latest,
            ),
            CheckResult::Failed { reason: "network down".into() }
        );
        assert_eq!(
            in_place_check_result(None, true, &latest),
            CheckResult::Failed {
                reason: "Move Pith to the Applications folder to update in place.".into(),
            }
        );
    }
}
