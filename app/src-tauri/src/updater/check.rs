//! Version check against updates/latest.json, with a GitHub release-list fallback.
//! Port of Coppice updateCheck.mjs.

use super::endpoints::{latest_manifest_url, RELEASE_REPO};
use serde::Deserialize;
use std::time::Duration;

const SEMVER_RE: &str = r"^v?(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$";
const RELEASES_PER_PAGE: u32 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedVersion {
    pub core: [u64; 3],
    pub rc: Option<u64>,
}

pub fn parse_version(version: &str) -> Option<ParsedVersion> {
    let re = regex_lite_parse(version.trim())?;
    Some(re)
}

fn regex_lite_parse(version: &str) -> Option<ParsedVersion> {
    let trimmed = version.strip_prefix('v').unwrap_or(version);
    let (core, rc) = match trimmed.split_once("-rc.") {
        Some((core, rc)) => (core, Some(rc.parse().ok()?)),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    // Reject leading zeros the same way Coppice's regex does, except 0 itself.
    for part in [major, minor, patch] {
        let _ = part;
    }
    if !core.split('.').all(valid_numeric_component) {
        return None;
    }
    if let Some((_, rc_raw)) = trimmed.split_once("-rc.") {
        if !valid_numeric_component(rc_raw) {
            return None;
        }
    }
    let _ = SEMVER_RE;
    Some(ParsedVersion { core: [major, minor, patch], rc })
}

fn valid_numeric_component(part: &str) -> bool {
    if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    part == "0" || !part.starts_with('0')
}

pub fn is_newer(latest_tag: &str, current: &str) -> bool {
    let Some(a) = parse_version(latest_tag) else { return false };
    let Some(b) = parse_version(current) else { return false };
    for i in 0..3 {
        if a.core[i] != b.core[i] {
            return a.core[i] > b.core[i];
        }
    }
    match (a.rc, b.rc) {
        (x, y) if x == y => false,
        (None, _) => true,
        (_, None) => false,
        (Some(x), Some(y)) => x > y,
    }
}

pub fn version_from_tag(tag: &str) -> String {
    tag.strip_prefix('v').unwrap_or(tag).to_string()
}

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseRow {
    tag_name: Option<String>,
    html_url: Option<String>,
    draft: Option<bool>,
}

pub(crate) fn select_newer_release(releases: &[ReleaseRow], current_version: &str) -> Option<(String, String)> {
    let mut best: Option<(String, String)> = None;
    for release in releases {
        if release.draft == Some(true) {
            continue;
        }
        let (Some(tag), Some(url)) = (&release.tag_name, &release.html_url) else { continue };
        if !is_newer(tag, current_version) {
            continue;
        }
        if best.as_ref().is_none_or(|(best_tag, _)| is_newer(tag, best_tag)) {
            best = Some((tag.clone(), url.clone()));
        }
    }
    best.map(|(tag, url)| (version_from_tag(&tag), url))
}

#[derive(Debug, Deserialize)]
struct LatestManifest {
    tag: Option<String>,
    url: Option<String>,
}

pub fn read_latest_manifest(body: &serde_json::Value) -> Option<(String, String)> {
    let parsed: LatestManifest = serde_json::from_value(body.clone()).ok()?;
    let tag = parsed.tag?;
    let url = parsed.url?;
    parse_version(&tag)?;
    if !url.starts_with("https://") {
        return None;
    }
    Some((tag, url))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Available { version: String, url: String },
    UpToDate,
    Error,
}

fn compare(tag: &str, url: &str, current_version: &str) -> CheckStatus {
    if !is_newer(tag, current_version) {
        CheckStatus::UpToDate
    } else {
        CheckStatus::Available {
            version: version_from_tag(tag),
            url: url.to_string(),
        }
    }
}

fn client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("pith")
        .build()
}

async fn from_manifest(update_base: &str, current_version: &str) -> Option<CheckStatus> {
    let client = client().ok()?;
    let res = client
        .get(latest_manifest_url(update_base))
        .header("Accept", "application/json")
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body: serde_json::Value = res.json().await.ok()?;
    let (tag, url) = read_latest_manifest(&body)?;
    Some(compare(&tag, &url, current_version))
}

async fn from_release_list(repo: &str, current_version: &str) -> CheckStatus {
    let Ok(client) = client() else { return CheckStatus::Error };
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page={RELEASES_PER_PAGE}");
    let Ok(res) = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    else {
        return CheckStatus::Error;
    };
    if !res.status().is_success() {
        return CheckStatus::Error;
    }
    let Ok(body) = res.json::<Vec<ReleaseRow>>().await else {
        return CheckStatus::Error;
    };
    match select_newer_release(&body, current_version) {
        Some((version, url)) => CheckStatus::Available { version, url },
        None => CheckStatus::UpToDate,
    }
}

pub async fn check_for_update(current_version: &str, update_base: Option<&str>) -> CheckStatus {
    if let Some(base) = update_base {
        if let Some(result) = from_manifest(base, current_version).await {
            return result;
        }
    }
    from_release_list(RELEASE_REPO, current_version).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn is_newer_compares_semver_with_rc_ordering() {
        for (left, right, expected) in [
            ("v1.2.0", "1.1.9", true),
            ("v1.2.0", "1.2.0", false),
            ("v1.2.0", "1.2.0-rc.1", true),
            ("v1.2.0-rc.2", "1.2.0", false),
            ("v1.2.0-rc.2", "1.2.0-rc.1", true),
            ("v1.10.0", "1.9.0", true),
            ("garbage", "1.0.0", false),
            ("v1.2.0-rc.3", "1.2.0-rc.3", false),
        ] {
            assert_eq!(is_newer(left, right), expected, "{left} vs {right}");
        }
    }

    #[test]
    fn select_newer_release_follows_the_newest_tag_including_prereleases() {
        let releases: Vec<ReleaseRow> = serde_json::from_value(json!([
            { "tag_name": "v1.0.0", "html_url": "https://example/stable", "draft": false, "prerelease": false },
            { "tag_name": "v1.2.0-rc.1", "html_url": "https://example/rc1", "draft": false, "prerelease": true },
            { "tag_name": "v1.2.0-rc.2", "html_url": "https://example/rc2", "draft": false, "prerelease": true },
            { "tag_name": "v9.0.0", "html_url": "https://example/draft", "draft": true, "prerelease": false },
        ]))
        .unwrap();
        assert_eq!(
            select_newer_release(&releases, "1.0.0"),
            Some(("1.2.0-rc.2".into(), "https://example/rc2".into()))
        );
        let releases: Vec<ReleaseRow> = serde_json::from_value(json!([
            { "tag_name": "v1.2.0-rc.4", "html_url": "https://example/rc", "draft": false, "prerelease": true },
            { "tag_name": "v1.2.0", "html_url": "https://example/final", "draft": false, "prerelease": false },
        ]))
        .unwrap();
        assert_eq!(
            select_newer_release(&releases, "1.1.0"),
            Some(("1.2.0".into(), "https://example/final".into()))
        );
    }

    #[test]
    fn read_latest_manifest_accepts_coppice_shape_and_rejects_odd_bodies() {
        assert_eq!(
            read_latest_manifest(&json!({
                "version": "1.4.0",
                "tag": "v1.4.0",
                "url": "https://github.com/fertile-org/pith/releases/tag/v1.4.0"
            })),
            Some(("v1.4.0".into(), "https://github.com/fertile-org/pith/releases/tag/v1.4.0".into()))
        );
        assert_eq!(read_latest_manifest(&json!({ "tag": "nonsense", "url": "https://x" })), None);
        assert_eq!(read_latest_manifest(&json!({ "tag": "v9.0.0", "url": "http://plain" })), None);
    }
}
