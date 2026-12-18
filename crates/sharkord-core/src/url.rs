/// Add a scheme if missing and drop trailing slashes.
pub fn normalize_base_url(input: &str) -> String {
    let mut s = input.trim().to_string();
    if s.is_empty() {
        s = "http://localhost:4991".to_string();
    }
    if !s.starts_with("http://") && !s.starts_with("https://") {
        s = format!("http://{s}");
    }
    while s.ends_with('/') {
        s.pop();
    }
    s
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
        assert_eq!(normalize_base_url("example.com/"), "http://example.com");
        assert_eq!(normalize_base_url("https://a.b//"), "https://a.b");
    }

    #[test]
    fn builds_ws_urls() {
        assert_eq!(ws_url("http://localhost:4991"), "ws://localhost:4991/?connectionParams=1");
        assert_eq!(ws_url("https://chat.example"), "wss://chat.example/?connectionParams=1");
    }
}
