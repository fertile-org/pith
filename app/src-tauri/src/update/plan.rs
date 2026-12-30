use super::endpoints::DOWNLOAD_PAGE_URL;
use serde::Serialize;

pub const UPDATE_INTERVAL_MS: u64 = 4 * 60 * 60 * 1000;
pub const IN_PLACE_NOT_AVAILABLE_REASON: &str =
    "Update feed has no newer build for this app (the updater feed may lag latest.json).";
pub const MOVE_TO_APPLICATIONS_REASON: &str =
    "Move Pith to the Applications folder to update in place.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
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
    #[serde(rename = "linux")]
    Linux { version: String },
    #[serde(rename = "move")]
    Move { version: String },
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
    pub status: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckResult {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn download_banner(version: &str, reason: Option<&str>) -> Banner {
    let reason = reason
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    Banner::Download {
        version: version.to_string(),
        url: DOWNLOAD_PAGE_URL.to_string(),
        reason,
    }
}

fn in_place_platform(platform: &str) -> bool {
    matches!(platform, "darwin" | "macos" | "win32" | "windows")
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
            return Some(Banner::Ready {
                version: version.to_string(),
            });
        }
    }
    if (platform == "darwin" || platform == "macos") && install_blocked {
        if let Some(available) = availability {
            return Some(Banner::Move {
                version: available.version.clone(),
            });
        }
    }
    if in_place_platform(platform) && in_place_updates {
        if let Some(download) = download {
            if download.phase == DownloadPhase::Downloaded && !download.version.is_empty() {
                return Some(Banner::Ready {
                    version: download.version.clone(),
                });
            }
            if download.phase == DownloadPhase::Failed {
                if let Some(available) = availability {
                    return Some(download_banner(
                        &available.version,
                        download.reason.as_deref().or(Some("Update download failed.")),
                    ));
                }
            }
        }
        return None;
    }
    let available = availability?;
    if available.version.is_empty() {
        return None;
    }
    if platform == "linux" {
        return Some(Banner::Linux {
            version: available.version.clone(),
        });
    }
    if in_place_platform(platform) {
        return Some(download_banner(
            &available.version,
            in_place_unavailable_reason,
        ));
    }
    None
}

pub fn in_place_check_result(
    download: Option<&DownloadState>,
    install_blocked: bool,
    latest: Option<&LatestCheck>,
    platform: &str,
) -> CheckResult {
    if (platform == "darwin" || platform == "macos")
        && install_blocked
        && (download.is_some() || latest.map(|item| item.status.as_str()) == Some("available"))
    {
        return CheckResult {
            status: "failed".into(),
            version: None,
            reason: Some(MOVE_TO_APPLICATIONS_REASON.into()),
        };
    }
    if let Some(download) = download {
        if download.phase == DownloadPhase::Downloaded && !download.version.is_empty() {
            return CheckResult {
                status: "ready".into(),
                version: Some(download.version.clone()),
                reason: None,
            };
        }
        if download.phase == DownloadPhase::Downloading && !download.version.is_empty() {
            return CheckResult {
                status: "downloading".into(),
                version: Some(download.version.clone()),
                reason: None,
            };
        }
        if download.phase == DownloadPhase::Failed {
            return CheckResult {
                status: "failed".into(),
                version: None,
                reason: Some(
                    download
                        .reason
                        .clone()
                        .unwrap_or_else(|| "Update download failed.".into()),
                ),
            };
        }
    }
    if let Some(latest) = latest {
        if latest.status == "available" {
            return CheckResult {
                status: "available".into(),
                version: latest.version.clone(),
                reason: None,
            };
        }
        if latest.status == "up-to-date" {
            return CheckResult {
                status: "up-to-date".into(),
                version: None,
                reason: None,
            };
        }
    }
    CheckResult {
        status: "error".into(),
        version: None,
        reason: None,
    }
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
    fn banner_covers_linux_mac_download_ready_failed_move_and_quiet_paths() {
        let available = available();
        assert_eq!(
            banner_for_update("linux", false, Some(&available), None, None, false, None),
            Some(Banner::Linux {
                version: "1.4.0-rc.2".into()
            })
        );
        assert_eq!(
            banner_for_update(
                "linux",
                false,
                Some(&available),
                None,
                Some("1.4.0-rc.2"),
                false,
                None
            ),
            Some(Banner::Ready {
                version: "1.4.0-rc.2".into()
            })
        );
        assert_eq!(
            banner_for_update("darwin", false, Some(&available), None, None, false, None),
            Some(Banner::Download {
                version: "1.4.0-rc.2".into(),
                url: DOWNLOAD_PAGE_URL.into(),
                reason: None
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
                    reason: None
                }),
                None,
                false,
                None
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
                    reason: None
                }),
                None,
                false,
                None
            ),
            Some(Banner::Ready {
                version: "1.4.0-rc.2".into()
            })
        );
        assert_eq!(
            banner_for_update(
                "darwin",
                true,
                Some(&available),
                Some(&DownloadState {
                    phase: DownloadPhase::Failed,
                    version: "1.4.0-rc.2".into(),
                    reason: Some("offline".into())
                }),
                None,
                false,
                None
            ),
            Some(Banner::Download {
                version: "1.4.0-rc.2".into(),
                url: DOWNLOAD_PAGE_URL.into(),
                reason: Some("offline".into())
            })
        );
        assert_eq!(
            banner_for_update("darwin", true, Some(&available), None, None, true, None),
            Some(Banner::Move {
                version: "1.4.0-rc.2".into()
            })
        );
        assert_eq!(
            banner_for_update("linux", false, None, None, None, false, None),
            None
        );
        assert_eq!(
            banner_for_update(
                "windows",
                true,
                Some(&available),
                Some(&DownloadState {
                    phase: DownloadPhase::Downloaded,
                    version: "1.4.0-rc.2".into(),
                    reason: None
                }),
                None,
                false,
                None
            ),
            Some(Banner::Ready {
                version: "1.4.0-rc.2".into()
            })
        );
    }

    #[test]
    fn in_place_check_result_reports_downloading_ready_and_failed() {
        assert_eq!(
            in_place_check_result(
                Some(&DownloadState {
                    phase: DownloadPhase::Downloading,
                    version: "1.2.0".into(),
                    reason: None
                }),
                false,
                Some(&LatestCheck {
                    status: "available".into(),
                    version: Some("1.2.0".into())
                }),
                "darwin"
            )
            .status,
            "downloading"
        );
        assert_eq!(
            in_place_check_result(
                None,
                true,
                Some(&LatestCheck {
                    status: "available".into(),
                    version: Some("1.2.0".into())
                }),
                "darwin"
            )
            .reason
            .as_deref(),
            Some(MOVE_TO_APPLICATIONS_REASON)
        );
    }
}
