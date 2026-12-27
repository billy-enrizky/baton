//! Structured provider failure classes and usage-limit reset parsing.

const BILLING_REFUSAL_WORDS: [&str; 11] = [
    "insufficient-credit",
    "insufficient_credit",
    "insufficient credit",
    "insufficient balance",
    "insufficient_quota",
    "insufficient quota",
    "credit limit exceeded",
    "payment required",
    "billing_error",
    "billing_not_configured",
    "deactivated_workspace",
];

/// A reset beyond this horizon is not a wait a person schedules.
const MAX_RESET_WAIT_SECS: i64 = 31 * 24 * 60 * 60;

pub const USAGE_LIMIT: &str = "usage_limit";
pub const PROVIDER_ERROR: &str = "provider_error";
pub const TRANSPORT_ERROR: &str = "transport_error";
pub const PERMISSION_ERROR: &str = "permission_error";
pub const VALIDATION_ERROR: &str = "validation_error";
pub const UNKNOWN_ERROR: &str = "unknown";

pub fn classify(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.trim().is_empty() {
        return UNKNOWN_ERROR;
    }
    if is_billing_refusal(&lower) {
        return PROVIDER_ERROR;
    }
    if usage_limit_signal(&lower) {
        return USAGE_LIMIT;
    }
    if [
        "not logged in",
        "not signed in",
        "please log in",
        "please sign in",
        "sign in again",
        "signed out",
        "authentication failed",
        "authentication error",
        "unauthorized",
        "invalid api key",
        "invalid x-api-key",
        "invalid api-key",
        "http 401",
        "status 401",
        "401 unauthorized",
        "credential",
        "auth token",
        "permission denied",
        "access denied",
        "forbidden",
        "http 403",
        "status 403",
        "not permitted",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return PERMISSION_ERROR;
    }
    if [
        "invalid request",
        "validation error",
        "validation failed",
        "bad request",
        "http 400",
        "status 400",
        "400 bad request",
        "model not found",
        "model not supported",
        "unsupported model",
        "invalid model",
        "invalid parameter",
        "unknown parameter",
        "context length",
        "context window",
        "too many tokens",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return VALIDATION_ERROR;
    }
    if [
        "connection reset",
        "connection refused",
        "connection closed",
        "connection lost",
        "connection aborted",
        "timed out",
        "timeout",
        "network error",
        "network issue",
        "failed to connect",
        "error sending request",
        "stream disconnected",
        "stream closed",
        "broken pipe",
        "unexpected eof",
        "dns error",
        "no route to host",
        "transport error",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return TRANSPORT_ERROR;
    }
    PROVIDER_ERROR
}

fn is_billing_refusal(lower: &str) -> bool {
    BILLING_REFUSAL_WORDS
        .iter()
        .any(|words| lower.contains(words))
}

fn usage_limit_signal(lower: &str) -> bool {
    contains_status_code(lower, "429")
        || [
            "usage limit",
            "usage_limit_reached",
            "rate limit",
            "rate_limit_exceeded",
            "quota",
            "too many requests",
            "resource_exhausted",
            "weekly limit",
            "you have hit your",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn contains_status_code(text: &str, code: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(relative) = text[from..].find(code) {
        let start = from + relative;
        let end = start + code.len();
        let before = start == 0 || !is_identifier_byte(bytes[start - 1]);
        let after = end == bytes.len() || !is_identifier_byte(bytes[end]);
        if before && after {
            return true;
        }
        from = end;
    }
    false
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[derive(Clone, Copy)]
enum ResetKind {
    Absolute,
    Relative,
}

fn parse_usage_limit_reset_ms(text: &str, now_ms: i64) -> Option<(i64, ResetKind)> {
    let lower = text.to_ascii_lowercase();
    if is_billing_refusal(&lower) || !usage_limit_signal(&lower) {
        return None;
    }
    if let Some(ms) = number_after(&lower, "retry-after-ms=") {
        if !ms.is_finite() || ms <= 0.0 || ms > i64::MAX as f64 {
            return None;
        }
        let deadline = now_ms.checked_add(ms.ceil() as i64)?;
        return Some((deadline, ResetKind::Relative));
    }
    if let Some(stamp_ms) = embedded_reset_at_ms(text) {
        return Some((stamp_ms, ResetKind::Absolute));
    }
    for marker in ["resets at ", "reset at "] {
        if let Some(index) = lower.find(marker) {
            let token: String = text[index + marker.len()..]
                .chars()
                .take_while(|character| {
                    !character.is_whitespace() && !matches!(*character, ')' | '(' | ';')
                })
                .collect();
            let token = token.trim_end_matches([',', '.', ')', ';']);
            if let Ok(instant) = chrono::DateTime::parse_from_rfc3339(token) {
                return Some((instant.timestamp_millis(), ResetKind::Absolute));
            }
        }
    }
    for marker in ["retry after ", "retry-after: ", "retry after: "] {
        if let Some(ms) = duration_after_ms(&lower, marker, true) {
            return now_ms
                .checked_add(ms)
                .map(|deadline| (deadline, ResetKind::Relative));
        }
    }
    for marker in [
        "resets in ",
        "reset in ",
        "resets after ",
        "retry in ",
        "try again in ",
    ] {
        if let Some(ms) = duration_after_ms(&lower, marker, false) {
            return now_ms
                .checked_add(ms)
                .map(|deadline| (deadline, ResetKind::Relative));
        }
    }
    None
}

/// The scheduling form used by limit-resume: a reachable deadline in the future.
pub fn usage_limit_reset(text: &str, now: i64) -> Option<i64> {
    let now_ms = now.checked_mul(1000)?;
    let (deadline_ms, kind) = parse_usage_limit_reset_ms(text, now_ms)?;
    let reset = match kind {
        ResetKind::Absolute => deadline_ms.div_euclid(1000),
        ResetKind::Relative => deadline_ms.saturating_add(999).div_euclid(1000),
    }
    .max(now.saturating_add(1));
    (reset - now <= MAX_RESET_WAIT_SECS).then_some(reset)
}

/// The provider-reported deadline for status output, without the scheduling horizon or clamp.
pub fn usage_limit_reset_at(text: &str, now: i64) -> Option<chrono::DateTime<chrono::Utc>> {
    let now_ms = now.checked_mul(1000)?;
    let (deadline_ms, _) = parse_usage_limit_reset_ms(text, now_ms)?;
    chrono::DateTime::from_timestamp(
        deadline_ms.div_euclid(1000),
        (deadline_ms.rem_euclid(1000) as u32) * 1_000_000,
    )
}

fn embedded_reset_at_ms(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut search_from = 0;
    while let Some(relative) = lower[search_from..].find("resets_at") {
        let index = search_from + relative;
        let end = index + "resets_at".len();
        search_from = end;
        let before = index == 0 || !is_identifier_byte(bytes[index - 1]);
        let after_key = end == bytes.len() || !is_identifier_byte(bytes[end]);
        if !before || !after_key {
            continue;
        }
        let after = text[end..].trim_start();
        let after = after.strip_prefix('"').unwrap_or(after).trim_start();
        let Some(after) = after.strip_prefix(':').or_else(|| after.strip_prefix('=')) else {
            continue;
        };
        let after = after.trim_start();
        if let Some(quoted) = after.strip_prefix('"') {
            let Some(end) = quoted.find('"') else {
                continue;
            };
            let token = &quoted[..end];
            if let Ok(instant) = chrono::DateTime::parse_from_rfc3339(token) {
                return Some(instant.timestamp_millis());
            }
            continue;
        }
        let digits: String = after
            .chars()
            .take_while(|character| {
                character.is_ascii_digit() || matches!(*character, '.' | '-' | '+')
            })
            .collect();
        let Ok(number) = digits.parse::<f64>() else {
            continue;
        };
        if !number.is_finite() || number <= 0.0 || number > i64::MAX as f64 {
            continue;
        }
        // Some gateways report epoch milliseconds; values above this line are unambiguously ms.
        let stamp_ms = if number >= 10_000_000_000.0 {
            number.floor() as i64
        } else {
            let millis = number * 1000.0;
            if millis > i64::MAX as f64 {
                continue;
            }
            millis.round() as i64
        };
        if stamp_ms > 0 {
            return Some(stamp_ms);
        }
    }
    None
}

fn number_after(text: &str, marker: &str) -> Option<f64> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let digits: String = rest
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    digits.parse().ok()
}

fn duration_after_ms(text: &str, marker: &str, default_seconds: bool) -> Option<i64> {
    let mut rest = text[text.find(marker)? + marker.len()..].trim_start();
    rest = rest.trim_start_matches('~').trim_start();
    let mut total_ms = 0.0;
    let mut parts = 0;
    while parts < 6 {
        let digits: String = rest
            .chars()
            .take_while(|character| character.is_ascii_digit() || *character == '.')
            .collect();
        if digits.is_empty() {
            break;
        }
        let Ok(value) = digits.parse::<f64>() else {
            break;
        };
        let after = rest[digits.len()..].trim_start();
        match unit_seconds(after) {
            Some((seconds, used)) => {
                total_ms += value * seconds * 1000.0;
                rest = after[used..]
                    .trim_start_matches([' ', ',', ';'])
                    .trim_start();
                if let Some(tail) = rest.strip_prefix("and ") {
                    rest = tail.trim_start();
                }
                parts += 1;
            }
            None => {
                if parts == 0
                    && default_seconds
                    && after
                        .chars()
                        .next()
                        .is_none_or(|character| !character.is_ascii_alphabetic())
                {
                    total_ms += value * 1000.0;
                    parts += 1;
                }
                break;
            }
        }
    }
    if parts == 0 || !total_ms.is_finite() || total_ms <= 0.0 || total_ms > i64::MAX as f64 {
        return None;
    }
    Some(total_ms.ceil() as i64)
}

fn unit_seconds(text: &str) -> Option<(f64, usize)> {
    let lower = text.to_ascii_lowercase();
    for (name, seconds) in [
        ("milliseconds", 0.001),
        ("millisecond", 0.001),
        ("millis", 0.001),
        ("milli", 0.001),
        ("ms", 0.001),
        ("days", 86_400.0),
        ("day", 86_400.0),
        ("d", 86_400.0),
        ("hours", 3_600.0),
        ("hour", 3_600.0),
        ("hrs", 3_600.0),
        ("hr", 3_600.0),
        ("h", 3_600.0),
        ("minutes", 60.0),
        ("minute", 60.0),
        ("mins", 60.0),
        ("min", 60.0),
        ("m", 60.0),
        ("seconds", 1.0),
        ("second", 1.0),
        ("secs", 1.0),
        ("sec", 1.0),
        ("s", 1.0),
    ] {
        if lower.starts_with(name)
            && lower[name.len()..]
                .chars()
                .next()
                .is_none_or(|character| !character.is_ascii_alphabetic())
        {
            return Some((seconds, name.len()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_each_structured_failure_kind() {
        for message in [
            "429 too many requests",
            "usage limit reached; resets in 5m",
            "rate limit exceeded",
            "RESOURCE_EXHAUSTED",
            "You've hit your weekly limit",
        ] {
            assert_eq!(classify(message), USAGE_LIMIT, "{message}");
        }
        assert_eq!(
            classify("insufficient_quota; payment required"),
            PROVIDER_ERROR
        );
        for message in [
            "connection reset by peer",
            "request timed out",
            "response stream disconnected",
        ] {
            assert_eq!(classify(message), TRANSPORT_ERROR, "{message}");
        }
        for message in ["401 Unauthorized", "permission denied", "invalid API key"] {
            assert_eq!(classify(message), PERMISSION_ERROR, "{message}");
        }
        for message in [
            "invalid request: model not supported",
            "400 Bad Request",
            "context window exceeded",
        ] {
            assert_eq!(classify(message), VALIDATION_ERROR, "{message}");
        }
        assert_eq!(classify("provider died"), PROVIDER_ERROR);
        assert_eq!(classify("   "), UNKNOWN_ERROR);
    }

    #[test]
    fn usage_limit_reset_parses_provider_forms() {
        let now = 1_800_000_000;
        assert_eq!(
            usage_limit_reset(
                "request failed (code 429): quota exceeded; retry after 30",
                now
            ),
            Some(now + 30)
        );
        assert_eq!(
            usage_limit_reset("rate limit exceeded; resets in 5m", now),
            Some(now + 300)
        );
        assert_eq!(
            usage_limit_reset("RESOURCE_EXHAUSTED retry-after-ms=1500", now),
            Some(now + 2)
        );
        assert_eq!(
            usage_limit_reset("usage limit reached; try again in 2h", now),
            Some(now + 7200)
        );
        let at = chrono::DateTime::parse_from_rfc3339("2027-01-20T00:00:00Z")
            .unwrap()
            .timestamp();
        assert_eq!(
            usage_limit_reset("quota exceeded; resets at 2027-01-20T00:00:00Z", now),
            Some(at)
        );
        assert_eq!(
            usage_limit_reset("rate limit exceeded; resets in 1h 30m", now),
            Some(now + 5_400)
        );
        assert_eq!(
            usage_limit_reset("429 please retry in 3 hours, and 5 minutes", now),
            Some(now + 11_100)
        );
        assert_eq!(
            usage_limit_reset("usage limit reached; try again in 30m0s", now),
            Some(now + 1_800)
        );
        assert_eq!(usage_limit_reset("network error", now), None);
        assert_eq!(
            usage_limit_reset("429 too many requests", now),
            None,
            "a limit without a reset cannot schedule a retry"
        );
        assert_eq!(
            usage_limit_reset("insufficient_quota; quota exceeded; retry after 30", now),
            None,
            "a billing refusal never resets on a timer"
        );
        assert_eq!(
            usage_limit_reset("rate limit exceeded; resets in 60d", now),
            None,
            "a reset beyond the horizon does not schedule a wake"
        );
        assert_eq!(
            usage_limit_reset("429 retry after 999999999999999999999 seconds", now),
            None,
            "an oversized wait must not overflow"
        );
        assert_eq!(
            usage_limit_reset("429 retry after 1 month", now),
            None,
            "an unknown unit is not bare seconds"
        );
        let fractional = chrono::DateTime::parse_from_rfc3339("2027-01-20T00:00:00.123Z")
            .unwrap()
            .timestamp();
        assert_eq!(
            usage_limit_reset("quota exceeded; resets at 2027-01-20T00:00:00.123Z", now),
            Some(fractional),
            "fractional seconds keep their timezone"
        );
        let body = r#"{"error":{"type":"usage_limit_reached","resets_at":1800000300,"resets_in_seconds":300}}"#;
        assert_eq!(usage_limit_reset(body, now), Some(1800000300));
        assert_eq!(
            usage_limit_reset(
                r#"{"error":{"type":"usage_limit_reached","resets_at":1800000300000}}"#,
                now,
            ),
            Some(1800000300)
        );
        assert_eq!(
            usage_limit_reset(
                r#"{"error":{"type":"usage_limit_reached","resets_at":"2027-01-20T00:00:00Z"}}"#,
                now,
            ),
            Some(at)
        );
        assert_eq!(
            usage_limit_reset(
                r#"{"error":{"insufficient_quota":true,"resets_at":1800000300}}"#,
                now
            ),
            None
        );
        assert_eq!(
            usage_limit_reset_at(
                "429 rate limit exceeded; resets at 2020-01-01T00:00:00Z",
                now
            )
            .map(|instant| instant.timestamp()),
            Some(
                chrono::DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
                    .unwrap()
                    .timestamp()
            )
        );
    }

    fn reset_at_text(text: &str, now: i64) -> Option<String> {
        usage_limit_reset_at(text, now)
            .map(|instant| instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    }

    #[test]
    fn usage_limit_reset_at_keeps_millisecond_precision() {
        let now = 1_800_000_000;
        assert_eq!(
            reset_at_text("quota exceeded; resets at 2030-01-02T03:04:05.123Z", now),
            Some("2030-01-02T03:04:05.123Z".to_string())
        );
        assert_eq!(
            reset_at_text(
                r#"{"error":{"type":"usage_limit_reached","resets_at":1800000300123}}"#,
                now
            ),
            Some("2027-01-15T08:05:00.123Z".to_string())
        );
        assert_eq!(
            reset_at_text(
                r#"{"error":{"type":"usage_limit_reached","resets_at":"2030-01-02T03:04:05.123Z"}}"#,
                now
            ),
            Some("2030-01-02T03:04:05.123Z".to_string())
        );
    }

    #[test]
    fn a_standalone_429_is_the_only_status_code_signal() {
        let now = 1_800_000_000;
        for message in [
            "request timed out (request_id=req_1429)",
            "request id 4291 failed",
        ] {
            assert_ne!(classify(message), USAGE_LIMIT, "{message}");
        }
        assert_eq!(
            classify("request timed out (request_id=req_1429)"),
            TRANSPORT_ERROR
        );
        assert_eq!(
            classify("request id 4291 failed; retry after 30"),
            PROVIDER_ERROR
        );
        assert_eq!(
            usage_limit_reset(
                "request timed out (request_id=req_1429); retry after 30",
                now
            ),
            None
        );
        assert_eq!(
            usage_limit_reset("request id 4291 failed; retry after 30", now),
            None
        );
        assert_eq!(classify("429 too many requests"), USAGE_LIMIT);
        assert_eq!(classify("upstream returned status 429"), USAGE_LIMIT);
    }

    #[test]
    fn an_embedded_reset_stays_inside_its_field() {
        let now = 1_800_000_000;
        assert_eq!(
            usage_limit_reset(
                r#"{"error":"rate_limit_exceeded","previous_resets_at":1700000000,"resets_at":1800000300}"#,
                now
            ),
            Some(1800000300),
            "a previous reset key must not shadow the current one"
        );
        assert_eq!(
            usage_limit_reset(
                r#"{"error":"rate_limit_exceeded","previous_resets_at":1700000000}"#,
                now
            ),
            None
        );
        assert_eq!(
            usage_limit_reset(
                r#"{"error":"rate limit","resets_at": "not-a-time", "other": "1800000300"}"#,
                now
            ),
            None
        );
        assert_eq!(
            usage_limit_reset(
                r#"{"error":"rate limit","resets_at": null, "other": 1800000300}"#,
                now
            ),
            None
        );
    }
}
