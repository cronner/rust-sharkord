//! Light update check: asks GitHub for the newest release and compares it
//! with the running version. It never downloads or installs anything.

use serde_json::Value;

use crate::worker::UpdateCheck;

/// GitHub API endpoint for the newest published (non-draft, non-prerelease) release.
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/cronner/rust-sharkord/releases/latest";
const FALLBACK_RELEASE_PAGE: &str = "https://github.com/cronner/rust-sharkord/releases";

/// Version of this build, as written in Cargo.toml.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Strip spaces and a leading `v` from a release tag.
fn normalize_version(text: &str) -> &str {
    text.trim().trim_start_matches(['v', 'V'])
}

/// Split a version like `2026.12.3` into numbers. Pre-release and build
/// suffixes (`-beta.1`, `+abc`) are ignored.
fn version_parts(text: &str) -> Option<Vec<u64>> {
    let core = normalize_version(text).split(['-', '+']).next()?;
    if core.is_empty() {
        return None;
    }
    core.split('.').map(|part| part.parse::<u64>().ok()).collect()
}

/// True when `latest` is a newer version than `current`. Tags without a
/// numeric version (for example `nightly`) never count as newer.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (version_parts(current), version_parts(latest)) {
        (Some(cur), Some(new)) => new > cur,
        _ => false,
    }
}

/// Read `(version, page_url)` from the GitHub release JSON. `None` means the
/// repository has no release yet (GitHub answered 404).
#[cfg(test)]
pub fn parse_release(body: Option<&[u8]>) -> Result<Option<(String, String)>, String> {
    match body {
        None => Ok(None),
        Some(body) => {
            let value: Value = serde_json::from_slice(body)
                .map_err(|e| format!("ugyldigt svar fra GitHub: {e}"))?;
            parse_release_value(&value).map(Some)
        }
    }
}

/// Read `(version, page_url)` from a GitHub release JSON object.
fn parse_release_value(value: &Value) -> Result<(String, String), String> {
    let Some(tag) = value
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    else {
        let reason = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("mangler versionsnummer (tag_name)");
        return Err(format!("GitHub: {reason}"));
    };
    let url = value
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("https://github.com/cronner/rust-sharkord/"))
        .map(str::to_string)
        .unwrap_or_else(|| FALLBACK_RELEASE_PAGE.to_string());
    Ok((normalize_version(tag).to_string(), url))
}

/// Compare the running version with the parsed release.
pub fn evaluate(current: &str, release: Option<(String, String)>) -> UpdateCheck {
    match release {
        None => UpdateCheck::UpToDate {
            current: current.to_string(),
            latest: None,
        },
        Some((latest, url)) => {
            if is_newer(current, &latest) {
                UpdateCheck::Available {
                    current: current.to_string(),
                    latest,
                    url,
                }
            } else {
                UpdateCheck::UpToDate {
                    current: current.to_string(),
                    latest: Some(latest),
                }
            }
        }
    }
}

/// Ask GitHub for the newest release and compare it with this build.
pub async fn check() -> UpdateCheck {
    match sharkord_native::http::fetch_json_optional(LATEST_RELEASE_URL).await {
        Ok(None) => evaluate(CURRENT_VERSION, None),
        Ok(Some(value)) => match parse_release_value(&value) {
            Ok(release) => evaluate(CURRENT_VERSION, Some(release)),
            Err(error) => UpdateCheck::Error(error),
        },
        Err(error) => UpdateCheck::Error(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_version_numbers() {
        assert!(is_newer("2026.12.3", "2026.12.4"));
        assert!(is_newer("2026.12.3", "v2027.1.0"));
        assert!(is_newer("2026.12", "2026.12.1"));
        assert!(is_newer("2026.9.9", "2026.10.0"));
        assert!(is_newer("2026.12.3", "2026.12.4-beta.1"));
        assert!(!is_newer("2026.12.3", "2026.12.3"));
        assert!(!is_newer("2026.12.3", "v2026.12.3"));
        assert!(!is_newer("2026.12.3", "2026.12.2"));
        assert!(!is_newer("2026.12.3", "2026.04.9"));
        // Tags without a numeric version must not show up as a new release.
        assert!(!is_newer("2026.12.3", "nightly"));
        assert!(!is_newer("2026.12.3", ""));
    }

    #[test]
    fn parses_release_and_evaluates() {
        // 404: the repository has no release yet.
        assert_eq!(parse_release(None), Ok(None));
        assert_eq!(
            evaluate("2026.12.3", None),
            UpdateCheck::UpToDate {
                current: "2026.12.3".to_string(),
                latest: None,
            }
        );

        let json = br#"{"tag_name":"v2026.12.4","html_url":"https://github.com/cronner/rust-sharkord/releases/tag/v2026.12.4"}"#;
        let release = parse_release(Some(json))
            .expect("release parses")
            .expect("release exists");
        assert_eq!(
            evaluate("2026.12.3", Some(release)),
            UpdateCheck::Available {
                current: "2026.12.3".to_string(),
                latest: "2026.12.4".to_string(),
                url: "https://github.com/cronner/rust-sharkord/releases/tag/v2026.12.4".to_string(),
            }
        );

        // Same or older tag: up to date. A missing page URL falls back to the release list.
        let (latest, url) = parse_release(Some(br#"{"tag_name":"2026.12.3"}"#))
            .expect("release parses")
            .expect("release exists");
        assert_eq!(latest, "2026.12.3");
        assert_eq!(url, FALLBACK_RELEASE_PAGE);
        assert_eq!(
            evaluate("2026.12.3", Some((latest, url))),
            UpdateCheck::UpToDate {
                current: "2026.12.3".to_string(),
                latest: Some("2026.12.3".to_string()),
            }
        );

        // Only links to the project's own GitHub pages are opened; anything
        // else falls back to the release list.
        let (latest, url) = parse_release(Some(
            br#"{"tag_name":"2026.12.4","html_url":"https://example.com/file.exe"}"#,
        ))
        .expect("release parses")
        .expect("release exists");
        assert_eq!(latest, "2026.12.4");
        assert_eq!(url, FALLBACK_RELEASE_PAGE);

        // Invalid JSON or a GitHub error message is an error, not a release.
        assert!(parse_release(Some(b"not json")).is_err());
        assert!(parse_release(Some(br#"{"message":"API rate limit exceeded"}"#)).is_err());
    }
}
