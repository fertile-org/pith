pub const DEFAULT_UPDATE_BASE: &str = "https://apt.pith.getcoppice.app";
pub const DOWNLOAD_PAGE_URL: &str = "https://github.com/fertile-org/pith/releases/latest";
pub const RELEASE_REPO: &str = "fertile-org/pith";

fn reject_update_base(detail: &str) -> Result<String, String> {
    Err(format!(
        "PITH_UPDATE_BASE must be an https origin with no path: {detail}"
    ))
}

fn raw_path(candidate: &str) -> &str {
    let rest = if let Some(idx) = candidate.find(':') {
        let after = &candidate[idx + 1..];
        after.strip_prefix("//").unwrap_or(after)
    } else {
        candidate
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
    let candidate = if raw.is_empty() {
        DEFAULT_UPDATE_BASE
    } else {
        raw
    };
    if candidate.contains('\\') {
        return reject_update_base("it must not include a backslash");
    }
    let url = match url::Url::parse(candidate) {
        Ok(url) => url,
        Err(_) => return reject_update_base(&format!("{candidate:?}")),
    };
    if url.scheme() != "https" {
        return reject_update_base("it must start with https://");
    }
    if url.host_str().unwrap_or("").is_empty() {
        return reject_update_base("it needs a host");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return reject_update_base("it must not include credentials");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return reject_update_base("it must not include a query or fragment");
    }
    let path = raw_path(candidate);
    if !path.is_empty() && !path.chars().all(|c| c == '/') {
        return reject_update_base(&format!("it must not include a path ({path})"));
    }
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap()),
        None => url.host_str().unwrap().to_string(),
    };
    Ok(format!("https://{host}"))
}

pub fn latest_manifest_url(update_base: &str) -> String {
    format!("{}/updates/latest.json", update_base.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_base_accepts_an_https_origin_and_strips_trailing_slashes() {
        assert_eq!(update_base(None).unwrap(), DEFAULT_UPDATE_BASE);
        assert_eq!(update_base(Some("")).unwrap(), DEFAULT_UPDATE_BASE);
        assert_eq!(
            update_base(Some("https://apt.example.com/")).unwrap(),
            "https://apt.example.com"
        );
        assert_eq!(
            latest_manifest_url("https://apt.example.com"),
            "https://apt.example.com/updates/latest.json"
        );
    }

    #[test]
    fn update_base_rejects_a_bad_origin() {
        for value in [
            "http://apt.example.com",
            "https://apt.example.com/repo",
            "https://user:pass@apt.example.com",
            "https://evil.com\\@x.com",
            "https://apt.example.com?x=1",
        ] {
            assert!(update_base(Some(value)).is_err(), "{value}");
        }
    }
}
