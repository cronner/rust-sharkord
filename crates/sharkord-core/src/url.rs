/// Host part of a URL or `host[:port][/path]` input (without scheme, brackets
/// or port).
pub fn host_of(input: &str) -> &str {
    let trimmed = input.trim();
    let rest = trimmed
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(trimmed);
    let authority = rest.split('/').next().unwrap_or("");
    if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else if let Some((h, port)) = authority.rsplit_once(':') {
        if port.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            authority
        }
    } else {
        authority
    }
}

/// True for `localhost` and loopback IP addresses (127.0.0.0/8, ::1).
pub fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let trimmed = host.trim_matches(|c| c == '[' || c == ']');
    trimmed
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Add a scheme if missing and drop trailing slashes.
/// Missing schemes become `https://`, except for loopback hosts (localhost,
/// 127.0.0.1, ::1) where the local default is plain HTTP.
pub fn normalize_base_url(input: &str) -> String {
    let mut s = input.trim().to_string();
    if s.is_empty() {
        s = "http://localhost:4991".to_string();
    }
    if !s.starts_with("http://") && !s.starts_with("https://") {
        let scheme = if is_loopback_host(host_of(&s)) {
            "http"
        } else {
            "https"
        };
        s = format!("{scheme}://{s}");
    }
    while s.ends_with('/') {
        s.pop();
    }
    s
}

/// True when the address uses unencrypted `http://` to a host that is not
/// loopback. Such a login sends the password and token in clear text.
pub fn is_insecure_remote(input: &str) -> bool {
    let normalized = normalize_base_url(input);
    let Some(rest) = normalized.strip_prefix("http://") else {
        return false;
    };
    !rest.is_empty() && !is_loopback_host(host_of(&normalized))
}

/// WebSocket URL used by the tRPC client.
pub fn ws_url(base: &str) -> String {
    let ws = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{ws}/?connectionParams=1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        assert_eq!(normalize_base_url(""), "http://localhost:4991");
        assert_eq!(normalize_base_url("example.com/"), "https://example.com");
        assert_eq!(normalize_base_url("localhost:4991"), "http://localhost:4991");
        assert_eq!(normalize_base_url("127.0.0.1:4992"), "http://127.0.0.1:4992");
        assert_eq!(normalize_base_url("[::1]:4992"), "http://[::1]:4992");
        assert_eq!(normalize_base_url("127.evil.com"), "https://127.evil.com");
        assert_eq!(normalize_base_url("https://a.b//"), "https://a.b");
    }

    #[test]
    fn parses_hosts_and_loopback() {
        assert_eq!(host_of("https://chat.example:8443/x"), "chat.example");
        assert_eq!(host_of("localhost:4991"), "localhost");
        assert_eq!(host_of("[::1]:4992"), "::1");
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(!is_loopback_host("127.evil.com"));
        assert!(!is_loopback_host("chat.example"));
    }

    #[test]
    fn builds_ws_urls() {
        assert_eq!(ws_url("http://localhost:4991"), "ws://localhost:4991/?connectionParams=1");
        assert_eq!(ws_url("https://chat.example"), "wss://chat.example/?connectionParams=1");
    }

    #[test]
    fn flags_plain_http_only_for_remote_hosts() {
        assert!(is_insecure_remote("http://chat.example"));
        assert!(is_insecure_remote("http://192.168.1.10:4991"));
        assert!(!is_insecure_remote("https://chat.example"));
        assert!(!is_insecure_remote("chat.example"));
        assert!(!is_insecure_remote("http://localhost:4991"));
        assert!(!is_insecure_remote("http://127.0.0.1:4992"));
        assert!(!is_insecure_remote("[::1]:4992"));
    }
}
