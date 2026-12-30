use super::endpoints::latest_manifest_url;
use serde_json::Value;
use std::time::Duration;

const RELEASES_PER_PAGE: u32 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedVersion {
    core: [u64; 3],
    rc: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckOutcome {
    pub status: String,
    pub version: Option<String>,
    pub url: Option<String>,
}

fn parse(version: &str) -> Option<ParsedVersion> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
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
    Some(ParsedVersion {
        core: [major, minor, patch],
        rc,
    })
}

pub fn is_newer(latest_tag: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (parse(latest_tag), parse(current)) else {
        return false;
    };
    for i in 0..3 {
        if a.core[i] != b.core[i] {
            return a.core[i] > b.core[i];
        }
    }
    if a.rc == b.rc {
        return false;
    }
    match (a.rc, b.rc) {
        (None, _) => true,
        (_, None) => false,
        (Some(left), Some(right)) => left > right,
    }
}

pub fn version_from_tag(tag: &str) -> String {
    tag.strip_prefix('v').unwrap_or(tag).to_string()
}

pub fn select_newer_release(releases: &Value, current_version: &str) -> Option<(String, String)> {
    let list = releases.as_array()?;
    let mut best: Option<(String, String)> = None;
    for release in list {
        if release.get("draft").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let tag = release.get("tag_name").and_then(Value::as_str)?;
        let url = release.get("html_url").and_then(Value::as_str)?;
        if !is_newer(tag, current_version) {
            continue;
        }
        if best
            .as_ref()
            .map(|(best_tag, _)| is_newer(tag, best_tag))
            .unwrap_or(true)
        {
            best = Some((tag.to_string(), url.to_string()));
        }
    }
    best.map(|(tag, url)| (version_from_tag(&tag), url))
}

pub fn read_latest_manifest(body: &Value) -> Option<(String, String)> {
    let tag = body.get("tag")?.as_str()?;
    let url = body.get("url")?.as_str()?;
    parse(tag)?;
    if !url.starts_with("https://") {
        return None;
    }
    Some((tag.to_string(), url.to_string()))
}

fn compare(tag: &str, url: &str, current_version: &str) -> CheckOutcome {
    if !is_newer(tag, current_version) {
        return CheckOutcome {
            status: "up-to-date".into(),
            version: None,
            url: None,
        };
    }
    CheckOutcome {
        status: "available".into(),
        version: Some(version_from_tag(tag)),
        url: Some(url.to_string()),
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent("pith")
        .build()
}

fn from_manifest(update_base: &str, current_version: &str) -> Option<CheckOutcome> {
    let response = agent()
        .get(&latest_manifest_url(update_base))
        .set("Accept", "application/json")
        .call()
        .ok()?;
    if !(200..300).contains(&response.status()) {
        return None;
    }
    let body: Value = response.into_json().ok()?;
    let (tag, url) = read_latest_manifest(&body)?;
    Some(compare(&tag, &url, current_version))
}

fn from_release_list(repo: &str, current_version: &str) -> CheckOutcome {
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page={RELEASES_PER_PAGE}");
    let response = match agent()
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => response,
        Err(_) => {
            return CheckOutcome {
                status: "error".into(),
                version: None,
                url: None,
            }
        }
    };
    if !(200..300).contains(&response.status()) {
        return CheckOutcome {
            status: "error".into(),
            version: None,
            url: None,
        };
    }
    let body: Value = match response.into_json() {
        Ok(body) => body,
        Err(_) => {
            return CheckOutcome {
                status: "error".into(),
                version: None,
                url: None,
            }
        }
    };
    match select_newer_release(&body, current_version) {
        Some((version, url)) => CheckOutcome {
            status: "available".into(),
            version: Some(version),
            url: Some(url),
        },
        None => CheckOutcome {
            status: "up-to-date".into(),
            version: None,
            url: None,
        },
    }
}

pub fn check_for_update(repo: &str, current_version: &str, update_base: Option<&str>) -> CheckOutcome {
    if let Some(base) = update_base {
        if let Some(result) = from_manifest(base, current_version) {
            return result;
        }
    }
    from_release_list(repo, current_version)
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
        let releases = json!([
            { "tag_name": "v1.0.0", "html_url": "https://example/stable", "draft": false },
            { "tag_name": "v1.2.0-rc.1", "html_url": "https://example/rc1", "draft": false },
            { "tag_name": "v1.2.0-rc.2", "html_url": "https://example/rc2", "draft": false },
            { "tag_name": "v9.0.0", "html_url": "https://example/draft", "draft": true }
        ]);
        assert_eq!(
            select_newer_release(&releases, "1.0.0"),
            Some(("1.2.0-rc.2".into(), "https://example/rc2".into()))
        );
    }

    #[test]
    fn read_latest_manifest_accepts_tauri_fields_and_rejects_plain_http() {
        let body = json!({
            "tag": "v1.4.0",
            "url": "https://github.com/fertile-org/pith/releases/tag/v1.4.0",
            "platforms": { "darwin-aarch64": { "signature": "s", "url": "https://example" } }
        });
        assert_eq!(
            read_latest_manifest(&body),
            Some((
                "v1.4.0".into(),
                "https://github.com/fertile-org/pith/releases/tag/v1.4.0".into()
            ))
        );
        assert_eq!(
            read_latest_manifest(&json!({ "tag": "v9.0.0", "url": "http://plain" })),
            None
        );
    }
}
