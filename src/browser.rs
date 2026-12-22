//! Browser-surface policy shared by the host commands.
//!
//! The extension owns Chrome API calls. The host owns origin normalization,
//! grant state, snapshot bounds, and redaction so a compromised worker cannot
//! widen a browser read.

pub const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;

/// Normalizes an HTTP(S) URL to its origin. Non-web schemes are not grantable.
pub fn http_origin(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// The Chrome match pattern for one origin.
pub fn origin_pattern(origin: &str) -> String {
    format!("{origin}/*")
}

/// Redacts configured secrets and bounds the snapshot on a UTF-8 boundary.
pub fn sanitize_snapshot_text(
    text: &str,
    secrets: &[String],
    max_bytes: usize,
) -> (String, bool) {
    let redacted = crate::redact::redact(text, secrets);
    if redacted.len() <= max_bytes {
        return (redacted.into_owned(), false);
    }
    let mut end = max_bytes;
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    (redacted[..end].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_http_origins_and_rejects_other_schemes() {
        assert_eq!(
            http_origin("https://example.com/path?q=1").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            http_origin("http://localhost:8080/x").as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            http_origin("https://example.com:443/x").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(http_origin("file:///etc/passwd"), None);
        assert_eq!(http_origin("chrome://settings"), None);
        assert_eq!(http_origin("not a url"), None);
    }

    #[test]
    fn builds_a_single_origin_match_pattern() {
        assert_eq!(
            origin_pattern("https://example.com"),
            "https://example.com/*"
        );
    }

    #[test]
    fn redacts_configured_secrets_before_bounding() {
        let secrets = crate::redact::collect(["sk-test-secret-123456"]);
        let (text, truncated) =
            sanitize_snapshot_text("key sk-test-secret-123456 here", &secrets, 1024);
        assert_eq!(text, "key [redacted] here");
        assert!(!truncated);
    }

    #[test]
    fn truncates_on_a_utf8_boundary() {
        let (text, truncated) = sanitize_snapshot_text("aébc", &[], 3);
        assert_eq!(text, "aé");
        assert!(truncated);
    }
}
