use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use sharkord_core::protocol;
use sharkord_core::url::normalize_base_url;

use crate::error::NetError;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub logo: Option<Value>,
    #[serde(default)]
    pub allow_new_users: bool,
    #[serde(default)]
    pub oidc_enabled: bool,
    #[serde(default)]
    pub oidc_disable_local_login: bool,
}

/// One shared client per timeout class so connection pooling and TLS sessions
/// are reused across image loads and API calls.
fn shared_client(
    slot: &'static std::sync::OnceLock<reqwest::Client>,
    timeout: Duration,
) -> Result<reqwest::Client, NetError> {
    if let Some(client) = slot.get() {
        return Ok(client.clone());
    }
    let built = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| NetError::Http(e.to_string()))?;
    Ok(slot.get_or_init(|| built).clone())
}

static API_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
static DOWNLOAD_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
static FETCH_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
static UPLOAD_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();

fn client() -> Result<reqwest::Client, NetError> {
    shared_client(&API_CLIENT, Duration::from_secs(15))
}

pub async fn fetch_info(base: &str) -> Result<ServerInfo, NetError> {
    let base = normalize_base_url(base);
    let res = client()?
        .get(format!("{base}/info"))
        .send()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    if !res.status().is_success() {
        return Err(NetError::Http(format!("GET /info: HTTP {}", res.status())));
    }
    let info: ServerInfo = res
        .json()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    Ok(info)
}

/// Log in (or register, when the server allows it) and return the token and
/// any recovery code issued to a newly created account.
pub async fn login_full(
    base: &str,
    identity: &str,
    password: &str,
    invite: Option<&str>,
) -> Result<protocol::AuthSuccess, NetError> {
    let base = normalize_base_url(base);
    let body = protocol::login_body(identity, password, invite);

    let res = client()?
        .post(format!("{base}/login"))
        .json(&body)
        .send()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;

    let status = res.status().as_u16();
    let text = res
        .text()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;

    protocol::parse_login_result(status, &text).map_err(NetError::Login)
}

/// Log in (or register, when the server allows it) and return the JWT token.
pub async fn login(
    base: &str,
    identity: &str,
    password: &str,
    invite: Option<&str>,
) -> Result<String, NetError> {
    Ok(login_full(base, identity, password, invite).await?.token)
}

/// Reset a forgotten password with a recovery code or a code from an admin.
/// Returns a fresh token and any new recovery code from the server.
pub async fn reset_password(
    base: &str,
    identity: &str,
    code: &str,
    password: &str,
) -> Result<protocol::AuthSuccess, NetError> {
    let base = normalize_base_url(base);
    let body = protocol::reset_password_body(identity, code, password);

    let res = client()?
        .post(format!("{base}/reset-password"))
        .json(&body)
        .send()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;

    let status = res.status().as_u16();
    let text = res
        .text()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;

    protocol::parse_reset_password_result(status, &text).map_err(NetError::ResetPassword)
}

/// Upper limit for files fetched into memory (images, registry JSON, ...).
const MAX_FETCH_BYTES: usize = 16 * 1024 * 1024;
/// Upper limit for a file downloaded to disk (attachments).
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Download a file (for example an attachment from `/public/<name>`) to `dest`.
/// The size is capped and the data is written streamed to a temporary file
/// that is moved into place only when the download completes.
pub async fn download_to(url: &str, dest: &std::path::Path) -> Result<(), NetError> {
    use std::io::Write as _;
    let mut res = shared_client(&DOWNLOAD_CLIENT, Duration::from_secs(600))?
        .get(url)
        .send()
        .await
        .map_err(|e| NetError::Http(e.without_url().to_string()))?;
    if !res.status().is_success() {
        return Err(NetError::Http(format!(
            "GET {}: HTTP {}",
            redact_url(url),
            res.status()
        )));
    }
    if res.content_length().is_some_and(|n| n > MAX_DOWNLOAD_BYTES) {
        return Err(NetError::Http("filen er for stor".to_string()));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| NetError::Http(e.to_string()))?;
    }
    static PART_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = PART_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.{}.{}.part",
        dest.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download".to_string()),
        std::process::id(),
        seq
    );
    let tmp = dest.with_file_name(tmp_name);
    let mut file = std::fs::File::create(&tmp).map_err(|e| NetError::Http(e.to_string()))?;
    let mut total: u64 = 0;
    loop {
        match res.chunk().await {
            Ok(Some(chunk)) => {
                total += chunk.len() as u64;
                if total > MAX_DOWNLOAD_BYTES {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(NetError::Http("filen er for stor".to_string()));
                }
                if let Err(e) = file.write_all(&chunk) {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(NetError::Http(e.to_string()));
                }
            }
            Ok(None) => break,
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
                return Err(NetError::Http(e.without_url().to_string()));
            }
        }
    }
    drop(file);
    // `rename` replaces an existing file on Windows (MoveFileEx with
    // MOVEFILE_REPLACE_EXISTING), so a complete old file stays intact if the
    // move itself fails.
    if let Err(e) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(NetError::Http(e.to_string()));
    }
    Ok(())
}

/// Percent-encode a file name the way the web client does (`encodeURIComponent`).
fn encode_file_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.trim().as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~'
            | b'*' | b'\'' | b'(' | b')' => out.push(*b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Upper limit for files uploaded to the server (avatar, banner, emoji, plugin).
const MAX_UPLOAD_BYTES: u64 = 128 * 1024 * 1024;

fn ensure_upload_size(len: u64) -> Result<(), NetError> {
    if len > MAX_UPLOAD_BYTES {
        return Err(NetError::Http(format!(
            "filen er for stor (maks. {} MB)",
            MAX_UPLOAD_BYTES / (1024 * 1024)
        )));
    }
    Ok(())
}

/// Read an upload file into memory, refusing files above the size limit so a
/// very large file cannot exhaust memory.
fn read_upload_file(path: &std::path::Path) -> Result<Vec<u8>, NetError> {
    let read_err =
        |e: std::io::Error| NetError::Http(format!("kunne ikke læse {}: {e}", path.display()));
    let meta = std::fs::metadata(path).map_err(read_err)?;
    ensure_upload_size(meta.len())?;
    std::fs::read(path).map_err(read_err)
}

/// Strip the query string and fragment (which can carry an access token) from
/// a URL before it is shown in an error message.
fn redact_url(url: &str) -> &str {
    url.split(|c| c == '?' || c == '#').next().unwrap_or(url)
}

fn mime_for(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else {
        "application/octet-stream"
    }
}

/// Upload a local file to `POST /upload` and return the temporary file record
/// (`id`, `originalName`, `size`, `extension`). `purpose` is `profile-image`
/// or `message` (the server's `UploadPurpose`).
pub async fn upload_file(
    base: &str,
    token: &str,
    path: &std::path::Path,
    purpose: &str,
) -> Result<Value, NetError> {
    let base = normalize_base_url(base);
    let bytes = read_upload_file(path)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| NetError::Http("ugyldigt filnavn".to_string()))?
        .to_string();
    let res = shared_client(&UPLOAD_CLIENT, Duration::from_secs(300))?
        .post(format!("{base}/upload"))
        .header("Content-Type", "application/octet-stream")
        .header("x-file-type", mime_for(&name))
        .header("x-file-name", encode_file_name(&name))
        .header("x-token", token)
        .header("x-upload-purpose", purpose)
        .body(bytes)
        .send()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    let status = res.status();
    let text = res
        .text()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or(text);
        return Err(NetError::Http(format!("upload: HTTP {status}: {detail}")));
    }
    serde_json::from_str(&text).map_err(|e| NetError::Http(format!("upload-svar: {e}")))
}

/// Extract the temporary file id from a `POST /upload` reply. `messages.send`
/// expects file ids as strings in its `files` list.
pub fn uploaded_file_id(temp: &Value) -> Option<String> {
    match temp.get("id")? {
        Value::String(id) => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

/// Fetch raw bytes from an absolute URL (images, marketplace registry, ...).
/// Stops reading as soon as the response passes the size limit.
pub async fn fetch_bytes(url: &str) -> Result<Vec<u8>, NetError> {
    let mut res = shared_client(&FETCH_CLIENT, Duration::from_secs(30))?
        .get(url)
        .send()
        .await
        .map_err(|e| NetError::Http(e.without_url().to_string()))?;
    if !res.status().is_success() {
        return Err(NetError::Http(format!(
            "GET {}: HTTP {}",
            redact_url(url),
            res.status()
        )));
    }
    if res
        .content_length()
        .is_some_and(|n| n > MAX_FETCH_BYTES as u64)
    {
        return Err(NetError::Http("filen er for stor".to_string()));
    }
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        match res.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > MAX_FETCH_BYTES {
                    return Err(NetError::Http("filen er for stor".to_string()));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => return Err(NetError::Http(e.without_url().to_string())),
        }
    }
    Ok(bytes)
}

/// Fetch a JSON document from an absolute URL (for example the GitHub API).
/// Returns `Ok(None)` when the server answers 404, which the GitHub API uses
/// for repositories without releases.
pub async fn fetch_json_optional(url: &str) -> Result<Option<Value>, NetError> {
    let res = shared_client(&FETCH_CLIENT, Duration::from_secs(30))?
        .get(url)
        .header(reqwest::header::USER_AGENT, "rust-sharkord")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| NetError::Http(e.without_url().to_string()))?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(NetError::Http(format!(
            "GET {}: HTTP {}",
            redact_url(url),
            res.status()
        )));
    }
    if res
        .content_length()
        .is_some_and(|n| n > MAX_FETCH_BYTES as u64)
    {
        return Err(NetError::Http("filen er for stor".to_string()));
    }
    let value: Value = res
        .json()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    Ok(Some(value))
}

/// Build the public URL for a server file object (`{ name, _accessToken?, _accessTokenExpiresAt? }`).
pub fn public_file_url(base: &str, file: &Value) -> Option<String> {
    let name = file.get("name").and_then(Value::as_str)?;
    if name.is_empty() {
        return None;
    }
    let base = normalize_base_url(base);
    let mut url = format!("{base}/public/{}", encode_file_name(name));
    if let Some(token) = file.get("_accessToken").and_then(Value::as_str) {
        url.push_str("?accessToken=");
        url.push_str(&encode_file_name(token));
        if let Some(expires) = file.get("_accessTokenExpiresAt").and_then(Value::as_i64) {
            url.push_str(&format!("&expires={expires}"));
        }
    }
    Some(url)
}

/// Fetch `/info` as raw JSON (used to refresh the server logo).
pub async fn fetch_info_json(base: &str) -> Result<Value, NetError> {
    let base = normalize_base_url(base);
    let res = client()?
        .get(format!("{base}/info"))
        .send()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    if !res.status().is_success() {
        return Err(NetError::Http(format!("GET /info: HTTP {}", res.status())));
    }
    res.json().await.map_err(|e| NetError::Http(e.to_string()))
}

/// Upload a plugin archive (`.tar`, `.tar.gz`, `.tgz`) to `POST /plugin-upload`.
pub async fn upload_plugin(
    base: &str,
    token: &str,
    path: &std::path::Path,
) -> Result<Value, NetError> {
    let base = normalize_base_url(base);
    let bytes = read_upload_file(path)?;
    let res = shared_client(&UPLOAD_CLIENT, Duration::from_secs(300))?
        .post(format!("{base}/plugin-upload"))
        .header("Content-Type", "application/octet-stream")
        .header("x-token", token)
        .body(bytes)
        .send()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    let status = res.status();
    let text = res
        .text()
        .await
        .map_err(|e| NetError::Http(e.to_string()))?;
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or(text);
        return Err(NetError::Http(format!("plugin-upload: HTTP {status}: {detail}")));
    }
    serde_json::from_str(&text).map_err(|e| NetError::Http(format!("plugin-upload svar: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_urls_drop_tokens() {
        assert_eq!(
            redact_url("https://x.example/public/a.png?accessToken=secret&expires=1"),
            "https://x.example/public/a.png"
        );
        assert_eq!(
            redact_url("https://x.example/public/a.png#frag"),
            "https://x.example/public/a.png"
        );
        assert_eq!(
            redact_url("https://x.example/public/a.png"),
            "https://x.example/public/a.png"
        );
    }

    #[test]
    fn upload_size_limit_is_enforced() {
        assert!(ensure_upload_size(0).is_ok());
        assert!(ensure_upload_size(MAX_UPLOAD_BYTES).is_ok());
        let err = ensure_upload_size(MAX_UPLOAD_BYTES + 1).unwrap_err().to_string();
        assert!(err.contains("for stor"), "unexpected error: {err}");
    }

    #[test]
    fn upload_ids_are_strings() {
        use serde_json::json;
        assert_eq!(
            uploaded_file_id(&json!({ "id": "abc" })),
            Some("abc".to_string())
        );
        assert_eq!(uploaded_file_id(&json!({ "id": 7 })), Some("7".to_string()));
        assert_eq!(uploaded_file_id(&json!({})), None);
    }
}
