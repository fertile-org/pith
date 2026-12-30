//! Update host validation and feed URLs. Same rules as Coppice's updateEndpoints.mjs.

pub const DEFAULT_UPDATE_BASE: &str = "https://apt.pith.getcoppice.app";
pub const DOWNLOAD_PAGE_URL: &str = "https://github.com/fertile-org/pith/releases/latest";
pub const RELEASE_REPO: &str = "fertile-org/pith";
pub const UPDATE_BASE_VAR: &str = "PITH_UPDATE_BASE";

fn reject_update_base(detail: &str) -> String {
    format!("{UPDATE_BASE_VAR} must be an https origin with no path: {detail}")
}

fn raw_path(candidate: &str) -> &str {
    let rest = match candidate.find(':') {
        Some(idx) if candidate[..idx].chars().next().is_some_and(|c| c.is_ascii_alphabetic()) => {
            let after = &candidate[idx + 1..];
            after.strip_prefix("//").unwrap_or(after)
        }
        _ => candidate,
    };
    let rest = match rest.rfind('@') {
        Some(at) => &rest[at + 1..],
        None => rest,
    };
    match rest.find(['/', '?', '#']) {
        Some(cut) => &rest[cut..],
        None => "",
    }
}

pub fn update_base(value: Option<&str>) -> Result<String, String> {
    let raw = value.unwrap_or("").trim();
    let candidate = if raw.is_empty() { DEFAULT_UPDATE_BASE } else { raw };
    if candidate.contains('\\') {
        return Err(reject_update_base("it must not include a backslash"));
    }
    let url = url::Url::parse(candidate).map_err(|_| reject_update_base(&format!("{candidate:?}")))?;
    if url.scheme() != "https" {
        return Err(reject_update_base("it must start with https://"));
    }
    if url.host_str().unwrap_or("").is_empty() {
        return Err(reject_update_base("it needs a host"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(reject_update_base("it must not include credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(reject_update_base("it must not include a query or fragment"));
    }
    let path = raw_path(candidate);
    if !path.is_empty() && !path.chars().all(|c| c == '/') {
        return Err(reject_update_base(&format!("it must not include a path ({path})")));
    }
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap()),
        None => url.host_str().unwrap().to_string(),
    };
    Ok(format!("https://{host}"))
}

pub fn tauri_update_feed(value: Option<&str>) -> Result<String, String> {
    Ok(format!("{}/updates/tauri.json", update_base(value)?))
}

pub fn latest_manifest_url(update_base: &str) -> String {
    format!("{}/updates/latest.json", update_base.trim_end_matches('/'))
}

#[cfg(test)]
pub fn pages_cname(value: Option<&str>) -> Result<String, String> {
    let base = update_base(value)?;
    let url = url::Url::parse(&base).map_err(|e| e.to_string())?;
    Ok(url.host_str().unwrap_or("").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_base_accepts_an_https_origin_and_strips_trailing_slashes() {
        assert_eq!(update_base(None).unwrap(), DEFAULT_UPDATE_BASE);
        assert_eq!(DEFAULT_UPDATE_BASE, "https://apt.pith.getcoppice.app");
        assert_eq!(update_base(Some("https://apt.pith.getcoppice.app")).unwrap(), DEFAULT_UPDATE_BASE);
        assert_eq!(update_base(Some("")).unwrap(), DEFAULT_UPDATE_BASE);
        assert_eq!(update_base(Some("   ")).unwrap(), DEFAULT_UPDATE_BASE);
        assert_eq!(update_base(Some("https://apt.example.com")).unwrap(), "https://apt.example.com");
        assert_eq!(update_base(Some("https://apt.example.com/")).unwrap(), "https://apt.example.com");
        assert_eq!(update_base(Some("https://apt.example.com///")).unwrap(), "https://apt.example.com");
        assert_eq!(update_base(Some("HTTPS://Apt.Example.com/")).unwrap(), "https://apt.example.com");
        assert_eq!(pages_cname(Some("https://apt.example.com/")).unwrap(), "apt.example.com");
        assert_eq!(
            tauri_update_feed(Some("https://apt.example.com/")).unwrap(),
            "https://apt.example.com/updates/tauri.json"
        );
    }

    #[test]
    fn update_base_rejects_a_bad_pith_update_base() {
        for value in [
            "http://apt.example.com",
            "https://apt.example.com/repo",
            "https://apt.example.com/repo/",
            "https://apt.example.com/foo/../",
            "https://apt.example.com/./",
            "https://apt.example.com//updates",
            "https://user:pass@apt.example.com",
            "https://apt.example.com?x=1",
            "https://apt.example.com#frag",
            "not a url",
            "apt.example.com",
            "https://evil.com\\@x.com",
            "https://a\\b",
            "https://apt.example.com\\",
            "https://apt.example.com\\updates",
        ] {
            let err = update_base(Some(value)).unwrap_err();
            assert!(err.contains("PITH_UPDATE_BASE"), "{value}: {err}");
        }
    }

    #[test]
    fn update_base_output_is_always_a_bare_https_origin() {
        for value in [
            "https://apt.example.com",
            "https://apt.example.com:8443/",
            "https://xn--bcher-kva.example/",
        ] {
            let base = update_base(Some(value)).unwrap();
            let url = url::Url::parse(&base).unwrap();
            let host = match url.port() {
                Some(port) => format!("{}:{port}", url.host_str().unwrap()),
                None => url.host_str().unwrap().to_string(),
            };
            assert_eq!(base, format!("https://{host}"), "{value}");
            assert_eq!(url.path(), "/");
            assert!(url.query().is_none() && url.fragment().is_none());
            assert!(url.username().is_empty() && url.password().is_none());
        }
    }
}
