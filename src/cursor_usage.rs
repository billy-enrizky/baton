//! Cursor plan usage from the dashboard summary endpoint.
//!
//! Cursor keeps a session token in one of three places: the `cursor-agent`
//! auth file, the CLI keychain item, or the desktop IDE's `state.vscdb`. The
//! dashboard summary reports the billing cycle and the plan percentage.

use anyhow::{bail, Context, Result};
use base64::Engine;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::types::{NamedRateLimitWindow, RateLimitInfo, RateLimitWindow};

pub const USAGE_URL_ENV: &str = "BATON_CURSOR_USAGE_URL";
const DEFAULT_USAGE_URL: &str = "https://cursor.com/api/usage-summary";
#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "cursor-access-token";
#[cfg(target_os = "macos")]
const KEYCHAIN_ACCOUNT: &str = "cursor-user";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_AUTH_BYTES: u64 = 64 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const TOKEN_SKEW_MS: i64 = 60 * 1000;
const MONTHLY_MINS: i64 = 43_200;

#[derive(Debug, Clone)]
pub struct CursorUsageProbe {
    home: PathBuf,
    desktop_db: Option<PathBuf>,
    /// Test seam; production reads `BATON_CURSOR_USAGE_URL`.
    usage_url: Option<String>,
}

impl CursorUsageProbe {
    pub fn from_env() -> Self {
        Self::with_paths(
            crate::paths::cursor_global_home(),
            crate::paths::cursor_desktop_state_db(),
        )
    }

    pub fn new(home: PathBuf) -> Self {
        Self::with_paths(home, None)
    }

    pub fn with_paths(home: PathBuf, desktop_db: Option<PathBuf>) -> Self {
        Self {
            home,
            desktop_db,
            usage_url: None,
        }
    }

    pub fn with_usage_url(mut self, url: impl Into<String>) -> Self {
        self.usage_url = Some(url.into());
        self
    }

    pub async fn read(&self, _auth_env: &[(String, String)]) -> Result<Option<RateLimitInfo>> {
        let Some(token) = self.token()? else {
            return Ok(None);
        };
        if token
            .expires_at_ms
            .is_some_and(|expires| expires - chrono::Utc::now().timestamp_millis() <= TOKEN_SKEW_MS)
        {
            bail!("Cursor sign-in expired; run `cursor-agent login` again");
        }
        let raw = self
            .usage_url
            .clone()
            .or_else(|| std::env::var(USAGE_URL_ENV).ok())
            .unwrap_or_else(|| DEFAULT_USAGE_URL.to_string());
        let url = validate_usage_url(&raw)?;
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the Cursor usage client")?;
        let response = client
            .get(url)
            .header("cookie", session_cookie(&token))
            .header("accept", "application/json")
            .header("origin", "https://cursor.com")
            .header("referer", "https://cursor.com/dashboard")
            .send()
            .await
            .context("cannot reach the Cursor usage endpoint")?;
        if !response.status().is_success() {
            bail!("Cursor usage returned {}", response.status());
        }
        let body = bounded_body(response).await?;
        parse_summary(&body)
    }

    fn token(&self) -> Result<Option<SessionToken>> {
        if let Some(token) = read_cli_auth(&self.home)? {
            return Ok(Some(token));
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(token) = read_keychain_token()? {
                return Ok(Some(token));
            }
        }
        if let Some(db) = self.desktop_db.as_deref() {
            if let Some(token) = read_desktop_token(db)? {
                return Ok(Some(token));
            }
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionToken {
    raw: String,
    subject: String,
    expires_at_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct CliAuthFile {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

fn read_cli_auth(home: &Path) -> Result<Option<SessionToken>> {
    let path = home.join("auth.json");
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    if !metadata.is_file() || metadata.len() > MAX_AUTH_BYTES {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let Ok(file) = serde_json::from_str::<CliAuthFile>(&raw) else {
        return Ok(None);
    };
    Ok(file
        .access_token
        .as_deref()
        .and_then(parse_session_token)
        // A keychain-backed file is handled by the keychain read.
        .or(None))
}

#[cfg(target_os = "macos")]
fn read_keychain_token() -> Result<Option<SessionToken>> {
    let Some(keychain) = crate::keychain::Keychain::system() else {
        return Ok(None);
    };
    let Some(secret) = keychain
        .load_service(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
        .context("cannot read the Cursor CLI token from the login keychain")?
    else {
        return Ok(None);
    };
    if let Some(token) = parse_session_token(&secret) {
        return Ok(Some(token));
    }
    // Linux and Windows store a JSON envelope in the same item shape.
    let Ok(file) = serde_json::from_str::<CliAuthFile>(&secret) else {
        return Ok(None);
    };
    Ok(file.access_token.as_deref().and_then(parse_session_token))
}

fn read_desktop_token(path: &Path) -> Result<Option<SessionToken>> {
    if !path.is_file() {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("cannot open {}", path.display()))?;
    connection.busy_timeout(Duration::from_millis(250))?;
    let token: Option<String> = connection
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken'",
            [],
            |row| row.get(0),
        )
        .ok();
    Ok(token.as_deref().and_then(parse_session_token))
}

fn parse_session_token(raw: &str) -> Option<SessionToken> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let payload = trimmed.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(payload))
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let subject = value.get("sub")?.as_str()?.trim().to_string();
    if subject.is_empty() {
        return None;
    }
    Some(SessionToken {
        raw: trimmed.to_string(),
        subject,
        expires_at_ms: value
            .get("exp")
            .and_then(|exp| exp.as_i64())
            .map(|secs| secs * 1000),
    })
}

fn session_cookie(token: &SessionToken) -> String {
    format!(
        "WorkosCursorSessionToken={}%3A%3A{}",
        percent_encode(&token.subject),
        token.raw
    )
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[derive(Debug, Default, Deserialize)]
struct Summary {
    #[serde(rename = "billingCycleStart")]
    billing_cycle_start: Option<serde_json::Value>,
    #[serde(rename = "billingCycleEnd")]
    billing_cycle_end: Option<serde_json::Value>,
    #[serde(rename = "membershipType")]
    membership_type: Option<String>,
    #[serde(rename = "individualUsage")]
    individual_usage: Option<IndividualUsage>,
}

#[derive(Debug, Default, Deserialize)]
struct IndividualUsage {
    plan: Option<Pool>,
    overall: Option<Pool>,
    #[serde(rename = "onDemand")]
    on_demand: Option<Pool>,
}

#[derive(Debug, Default, Deserialize)]
struct Pool {
    enabled: Option<bool>,
    used: Option<serde_json::Value>,
    limit: Option<serde_json::Value>,
    #[serde(rename = "totalPercentUsed")]
    total_percent_used: Option<serde_json::Value>,
    #[serde(rename = "autoPercentUsed")]
    auto_percent_used: Option<serde_json::Value>,
    #[serde(rename = "apiPercentUsed")]
    api_percent_used: Option<serde_json::Value>,
}

fn number(value: Option<&serde_json::Value>) -> Option<f64> {
    let value = value?;
    if let Some(number) = value.as_f64() {
        return number.is_finite().then_some(number);
    }
    value.as_str()?.trim().parse::<f64>().ok()
}

fn percent(value: Option<&serde_json::Value>) -> Option<i64> {
    Some(number(value)?.round().clamp(0.0, 100.0) as i64)
}

fn timestamp_secs(value: Option<&serde_json::Value>) -> Option<i64> {
    let value = value?;
    if let Some(number) = value.as_f64() {
        if !number.is_finite() {
            return None;
        }
        return Some((number / if number > 1e12 { 1000.0 } else { 1.0 }) as i64);
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(number) = text.parse::<f64>() {
        if number.is_finite() {
            return Some((number / if number > 1e12 { 1000.0 } else { 1.0 }) as i64);
        }
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp())
}

fn pool_percent(pool: &Pool, field: fn(&Pool) -> Option<&serde_json::Value>) -> Option<i64> {
    if let (Some(used), Some(limit)) = (number(pool.used.as_ref()), number(pool.limit.as_ref())) {
        if limit > 0.0 {
            return Some(((used / limit) * 100.0).round().clamp(0.0, 100.0) as i64);
        }
    }
    percent(field(pool))
}

fn parse_summary(raw: &str) -> Result<Option<RateLimitInfo>> {
    let summary: Summary =
        serde_json::from_str(raw).context("Cursor usage response did not parse")?;
    let start = timestamp_secs(summary.billing_cycle_start.as_ref());
    let end = timestamp_secs(summary.billing_cycle_end.as_ref());
    let window_mins = match (start, end) {
        (Some(start), Some(end)) if end > start => ((end - start) / 60).max(1),
        _ => MONTHLY_MINS,
    };
    let usage = summary.individual_usage.unwrap_or_default();
    let plan = usage
        .plan
        .filter(|pool| pool.enabled != Some(false))
        .or(usage.overall.filter(|pool| pool.enabled != Some(false)));
    let mut windows = Vec::new();
    let primary = plan.as_ref().and_then(|pool| {
        pool_percent(pool, |pool| pool.total_percent_used.as_ref()).map(|used| RateLimitWindow {
            used_percent: used,
            window_duration_mins: Some(window_mins),
            resets_at: end,
        })
    });
    // The report renders named windows instead of the primary pair, so the
    // plan total is repeated as one named row and never hidden.
    if let Some(used) = primary.as_ref().map(|window| window.used_percent) {
        windows.push(NamedRateLimitWindow {
            id: "plan".to_string(),
            label: "Plan".to_string(),
            kind: "monthly".to_string(),
            used_percent: used,
            window_duration_mins: Some(window_mins),
            resets_at: end,
        });
    }
    if let Some(pool) = plan.as_ref() {
        for (id, label, field) in [
            (
                "cursor_models",
                "Cursor models",
                (|pool: &Pool| pool.auto_percent_used.as_ref())
                    as fn(&Pool) -> Option<&serde_json::Value>,
            ),
            (
                "other_models",
                "Other models",
                (|pool: &Pool| pool.api_percent_used.as_ref())
                    as fn(&Pool) -> Option<&serde_json::Value>,
            ),
        ] {
            if let Some(used) = pool_percent(pool, field) {
                windows.push(NamedRateLimitWindow {
                    id: id.to_string(),
                    label: label.to_string(),
                    kind: "monthly".to_string(),
                    used_percent: used,
                    window_duration_mins: Some(window_mins),
                    resets_at: end,
                });
            }
        }
    }
    if let Some(on_demand) = usage
        .on_demand
        .as_ref()
        .filter(|pool| pool.enabled == Some(true))
    {
        if let Some(used) = pool_percent(on_demand, |pool| pool.total_percent_used.as_ref()) {
            windows.push(NamedRateLimitWindow {
                id: "on_demand".to_string(),
                label: "On-demand".to_string(),
                kind: "monthly".to_string(),
                used_percent: used,
                window_duration_mins: Some(window_mins),
                resets_at: end,
            });
        }
    }
    if primary.is_none() && windows.is_empty() {
        return Ok(None);
    }
    Ok(Some(RateLimitInfo {
        plan_type: summary
            .membership_type
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        primary,
        secondary: None,
        credits_balance: None,
        credits_unlimited: false,
        windows,
        spend: None,
        local_usage: None,
        reset_credits: None,
        reported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }))
}

fn validate_usage_url(raw: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw).context("Cursor usage URL is invalid")?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => {
            Ok(parsed)
        }
        _ => bail!("Cursor usage URL must use https (http is allowed only for localhost)"),
    }
}

async fn bounded_body(response: reqwest::Response) -> Result<String> {
    use futures::StreamExt;
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("cannot read the Cursor usage response")?;
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            bail!("Cursor usage response exceeded the 256 KiB limit");
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).context("Cursor usage response is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(subject: &str, exp: i64) -> String {
        let payload = serde_json::json!({"sub": subject, "exp": exp});
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).unwrap());
        format!("header.{encoded}.signature")
    }

    fn auth_dir(token: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("auth.json"),
            serde_json::json!({"accessToken": token}).to_string(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn parses_the_subject_and_expiry_from_the_jwt() {
        let token = parse_session_token(&jwt("auth0|user_1", 1_893_456_000)).unwrap();
        assert_eq!(token.subject, "auth0|user_1");
        assert_eq!(token.expires_at_ms, Some(1_893_456_000_000));
        assert_eq!(
            session_cookie(&token),
            format!("WorkosCursorSessionToken=auth0%7Cuser_1%3A%3A{}", token.raw)
        );
    }

    #[test]
    fn a_token_without_a_subject_is_refused() {
        assert!(parse_session_token("header.e30.signature").is_none());
    }

    #[test]
    fn cli_auth_file_carries_the_token() {
        let dir = auth_dir(&jwt("auth0|user_2", 1_893_456_000));
        let token = read_cli_auth(dir.path()).unwrap().unwrap();
        assert_eq!(token.subject, "auth0|user_2");
    }

    #[test]
    fn a_missing_cli_auth_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_cli_auth(dir.path()).unwrap().is_none());
    }

    #[test]
    fn desktop_state_db_carries_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.vscdb");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE ItemTable (key TEXT UNIQUE, value TEXT);")
            .unwrap();
        connection
            .execute(
                "INSERT INTO ItemTable (key, value) VALUES ('cursorAuth/accessToken', ?1)",
                [jwt("auth0|user_3", 1_893_456_000)],
            )
            .unwrap();
        drop(connection);
        let token = read_desktop_token(&path).unwrap().unwrap();
        assert_eq!(token.subject, "auth0|user_3");
    }

    #[test]
    fn mapping_reads_the_plan_and_named_pools() {
        let info = parse_summary(
            r#"{"billingCycleStart":1893456000,"billingCycleEnd":1896048000,
                "membershipType":"pro",
                "individualUsage":{"plan":{"enabled":true,"totalPercentUsed":42,
                "autoPercentUsed":30,"apiPercentUsed":12},
                "onDemand":{"enabled":true,"totalPercentUsed":5}}}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(info.plan_type.as_deref(), Some("pro"));
        let primary = info.primary.unwrap();
        assert_eq!(primary.used_percent, 42);
        assert_eq!(primary.window_duration_mins, Some(43_200));
        assert_eq!(primary.resets_at, Some(1_896_048_000));
        assert_eq!(info.windows.len(), 4);
        assert_eq!(info.windows[0].label, "Plan");
        assert_eq!(info.windows[0].used_percent, 42);
        assert_eq!(info.windows[1].label, "Cursor models");
        assert_eq!(info.windows[1].used_percent, 30);
        assert_eq!(info.windows[3].label, "On-demand");
    }

    #[test]
    fn a_disabled_plan_falls_back_to_the_overall_pool() {
        let info = parse_summary(
            r#"{"individualUsage":{"plan":{"enabled":false,"totalPercentUsed":99},
                "overall":{"enabled":true,"totalPercentUsed":7}}}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(info.primary.unwrap().used_percent, 7);
    }

    #[test]
    fn an_empty_summary_reads_as_none() {
        assert!(parse_summary(r#"{"membershipType":"pro"}"#)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn reads_the_summary_with_the_dashboard_cookie() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let read = stream.read(&mut buffer).unwrap();
            sender
                .send(String::from_utf8_lossy(&buffer[..read]).to_string())
                .unwrap();
            let body = r#"{"individualUsage":{"plan":{"enabled":true,"totalPercentUsed":42}}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });
        let dir = auth_dir(&jwt("auth0|user_4", 1_893_456_000));
        let probe = CursorUsageProbe::new(dir.path().to_path_buf())
            .with_usage_url(format!("http://127.0.0.1:{port}/api/usage-summary"));
        let info = probe.read(&[]).await.unwrap().unwrap();
        assert_eq!(info.primary.unwrap().used_percent, 42);
        let request = receiver.recv().unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("cookie: workoscursorsessiontoken=auth0%7cuser_4%3a%3a"),
            "{request}"
        );
        assert!(request.contains("origin: https://cursor.com"), "{request}");
        assert!(
            request.contains("referer: https://cursor.com/dashboard"),
            "{request}"
        );
        assert!(request.starts_with("GET /api/usage-summary"), "{request}");
    }

    #[test]
    fn usage_url_refuses_a_plain_http_host() {
        let error = validate_usage_url("http://example.com/usage")
            .unwrap_err()
            .to_string();
        assert!(error.contains("must use https"), "{error}");
    }
}
