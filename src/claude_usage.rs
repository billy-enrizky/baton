//! Claude subscription usage from the OAuth usage endpoint.
//!
//! Claude Code keeps OAuth credentials in `$CLAUDE_CONFIG_DIR/.credentials.json`
//! on Linux and Windows, and in the login keychain on macOS. The usage endpoint
//! reports the five-hour and seven-day windows the subscription UI shows.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::types::{RateLimitInfo, RateLimitWindow};

pub const USAGE_URL_ENV: &str = "BATON_CLAUDE_USAGE_URL";
const DEFAULT_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const OAUTH_BETA: &str = "oauth-2025-04-20";
const USER_AGENT: &str = "claude-code/2.1.0";
#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CREDENTIAL_BYTES: u64 = 64 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const FIVE_HOUR_MINS: i64 = 300;
const SEVEN_DAY_MINS: i64 = 10_080;

#[derive(Debug, Clone)]
pub struct ClaudeUsageProbe {
    config_dir: PathBuf,
    /// Read by the macOS keychain path; the credentials file covers other hosts.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    explicit_config_dir: bool,
    /// Test seam; production falls back to `BATON_CLAUDE_USAGE_URL`.
    usage_url: Option<String>,
}

impl ClaudeUsageProbe {
    pub fn from_env() -> Self {
        Self {
            config_dir: crate::paths::claude_global_settings_dir(),
            explicit_config_dir: std::env::var_os("CLAUDE_CONFIG_DIR").is_some(),
            usage_url: None,
        }
    }

    pub fn new(config_dir: PathBuf, explicit_config_dir: bool) -> Self {
        Self {
            config_dir,
            explicit_config_dir,
            usage_url: None,
        }
    }

    pub fn with_usage_url(mut self, url: impl Into<String>) -> Self {
        self.usage_url = Some(url.into());
        self
    }

    /// Reads the subscription windows for the signed-in account. API-key
    /// billing has no subscription quota, so it returns no snapshot.
    pub async fn read(&self, auth_env: &[(String, String)]) -> Result<Option<RateLimitInfo>> {
        if auth_env
            .iter()
            .any(|(key, value)| key == "ANTHROPIC_API_KEY" && !value.trim().is_empty())
        {
            return Ok(None);
        }
        let credentials = self.credentials(auth_env)?;
        let Some(credentials) = credentials else {
            return Ok(None);
        };
        let Some(token) = credentials.token else {
            return Ok(None);
        };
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
            .context("cannot create the Claude usage client")?;
        let response = client
            .get(url)
            .header("authorization", format!("Bearer {token}"))
            .header("anthropic-beta", OAUTH_BETA)
            .header("user-agent", USER_AGENT)
            .send()
            .await
            .context("cannot reach the Claude usage endpoint")?;
        if !response.status().is_success() {
            bail!("Claude usage returned {}", response.status());
        }
        let body = bounded_body(response).await?;
        parse_usage(&body, credentials.plan_type.as_deref())
    }

    fn credentials(&self, auth_env: &[(String, String)]) -> Result<Option<Credentials>> {
        if let Some(token) = env_value(auth_env, "CLAUDE_CODE_OAUTH_TOKEN") {
            return Ok(Some(Credentials {
                token: Some(token),
                plan_type: None,
            }));
        }
        if let Some(credentials) = read_credentials_file(&self.config_dir)? {
            if credentials.token.is_some() {
                return Ok(Some(credentials));
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(credentials) = self.read_keychain_credentials()? {
                if credentials.token.is_some() {
                    return Ok(Some(credentials));
                }
            }
        }
        Ok(None)
    }

    #[cfg(target_os = "macos")]
    fn read_keychain_credentials(&self) -> Result<Option<Credentials>> {
        let Some(keychain) = crate::keychain::Keychain::system() else {
            return Ok(None);
        };
        let account = keychain_account();
        let service = if self.explicit_config_dir {
            scoped_keychain_service(&self.config_dir)
        } else {
            KEYCHAIN_SERVICE.to_string()
        };
        let Some(raw) = keychain
            .load_service(&service, &account)
            .context("cannot read Claude Code credentials from the login keychain")?
        else {
            return Ok(None);
        };
        Ok(Some(parse_credentials(&raw)))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Credentials {
    token: Option<String>,
    plan_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CredentialsFile {
    #[serde(rename = "claudeAiOauth")]
    claude_ai_oauth: Option<OAuthCredentials>,
}

#[derive(Debug, Deserialize)]
struct OAuthCredentials {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    #[serde(rename = "subscriptionType")]
    subscription_type: Option<String>,
    #[serde(rename = "rateLimitTier")]
    rate_limit_tier: Option<String>,
}

fn parse_credentials(raw: &str) -> Credentials {
    let Ok(file) = serde_json::from_str::<CredentialsFile>(raw) else {
        return Credentials::default();
    };
    let Some(oauth) = file.claude_ai_oauth else {
        return Credentials::default();
    };
    Credentials {
        token: oauth
            .access_token
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty()),
        plan_type: plan_type(
            oauth.subscription_type.as_deref(),
            oauth.rate_limit_tier.as_deref(),
        ),
    }
}

fn plan_type(subscription: Option<&str>, tier: Option<&str>) -> Option<String> {
    let plan = subscription?.trim();
    if plan.is_empty() {
        return None;
    }
    let multiplier = tier.and_then(|tier| {
        let digits = tier.trim().strip_suffix('x')?;
        let digits = digits.rsplit('_').next()?;
        digits.chars().all(|c| c.is_ascii_digit()).then_some(digits)
    });
    match (plan.to_ascii_lowercase().as_str(), multiplier) {
        ("max", Some(multiplier)) => Some(format!("max_{multiplier}x")),
        (_, _) => Some(plan.to_string()),
    }
}

fn read_credentials_file(config_dir: &Path) -> Result<Option<Credentials>> {
    let path = config_dir.join(".credentials.json");
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    if metadata.len() > MAX_CREDENTIAL_BYTES {
        bail!("{} is larger than 64 KiB", path.display());
    }
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some(parse_credentials(&raw)))
}

#[cfg(target_os = "macos")]
fn keychain_account() -> String {
    let candidate = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default();
    let valid = !candidate.is_empty()
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if valid {
        candidate
    } else {
        "claude-code-user".to_string()
    }
}

#[cfg(target_os = "macos")]
fn scoped_keychain_service(config_dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(config_dir.to_string_lossy().as_bytes());
    let suffix = format!("{:x}", hasher.finalize());
    format!("{KEYCHAIN_SERVICE}-{}", &suffix[..8])
}

fn env_value(auth_env: &[(String, String)], key: &str) -> Option<String> {
    auth_env
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn validate_usage_url(raw: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw).context("Claude usage URL is invalid")?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => {
            Ok(parsed)
        }
        _ => bail!("Claude usage URL must use https (http is allowed only for localhost)"),
    }
}

async fn bounded_body(response: reqwest::Response) -> Result<String> {
    use futures::StreamExt;
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("cannot read the Claude usage response")?;
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            bail!("Claude usage response exceeded the 256 KiB limit");
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).context("Claude usage response is not UTF-8")
}

#[derive(Debug, Deserialize)]
struct UsageResponse {
    five_hour: Option<UsageWindowInput>,
    seven_day: Option<UsageWindowInput>,
}

#[derive(Debug, Deserialize)]
struct UsageWindowInput {
    utilization: Option<f64>,
    used_percentage: Option<f64>,
    resets_at: Option<serde_json::Value>,
}

fn parse_usage(raw: &str, plan: Option<&str>) -> Result<Option<RateLimitInfo>> {
    let data: UsageResponse =
        serde_json::from_str(raw).context("Claude usage response did not parse")?;
    let primary = window(&data.five_hour, FIVE_HOUR_MINS);
    let secondary = window(&data.seven_day, SEVEN_DAY_MINS);
    if primary.is_none() && secondary.is_none() {
        return Ok(None);
    }
    Ok(Some(RateLimitInfo {
        plan_type: plan.map(str::to_string),
        primary,
        secondary,
        credits_balance: None,
        credits_unlimited: false,
        windows: Vec::new(),
        spend: None,
        local_usage: None,
        reset_credits: None,
        reported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }))
}

fn window(input: &Option<UsageWindowInput>, minutes: i64) -> Option<RateLimitWindow> {
    let input = input.as_ref()?;
    let used = input.utilization.or(input.used_percentage)?;
    if !used.is_finite() {
        return None;
    }
    Some(RateLimitWindow {
        used_percent: used.round().clamp(0.0, 100.0) as i64,
        window_duration_mins: Some(minutes),
        resets_at: input.resets_at.as_ref().and_then(reset_seconds),
    })
}

/// Accepts epoch seconds, epoch milliseconds, or an RFC 3339 string.
fn reset_seconds(value: &serde_json::Value) -> Option<i64> {
    if let Some(number) = value.as_f64() {
        if !number.is_finite() {
            return None;
        }
        return Some((number / if number > 1e10 { 1000.0 } else { 1.0 }) as i64);
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(number) = text.parse::<f64>() {
        if number.is_finite() {
            return Some((number / if number > 1e10 { 1000.0 } else { 1.0 }) as i64);
        }
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials_dir(raw: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".credentials.json"), raw).unwrap();
        dir
    }

    #[test]
    fn parses_five_hour_and_seven_day_windows() {
        let info = parse_usage(
            r#"{"five_hour":{"utilization":42.4,"resets_at":"2030-01-01T00:00:00Z"},
                "seven_day":{"used_percentage":17,"resets_at":1893456000}}"#,
            Some("max_20x"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(info.plan_type.as_deref(), Some("max_20x"));
        let primary = info.primary.unwrap();
        assert_eq!(primary.used_percent, 42);
        assert_eq!(primary.window_duration_mins, Some(300));
        assert_eq!(primary.resets_at, Some(1_893_456_000));
        let secondary = info.secondary.unwrap();
        assert_eq!(secondary.used_percent, 17);
        assert_eq!(secondary.window_duration_mins, Some(10_080));
        assert_eq!(secondary.resets_at, Some(1_893_456_000));
    }

    #[test]
    fn reset_timestamps_accept_seconds_milliseconds_and_text() {
        assert_eq!(
            reset_seconds(&serde_json::json!(1_893_456_000)),
            Some(1_893_456_000)
        );
        assert_eq!(
            reset_seconds(&serde_json::json!(1_893_456_000_000u64)),
            Some(1_893_456_000)
        );
        assert_eq!(
            reset_seconds(&serde_json::json!("1893456000")),
            Some(1_893_456_000)
        );
        assert_eq!(reset_seconds(&serde_json::json!("not a time")), None);
    }

    #[test]
    fn credentials_file_carries_the_token_and_plan() {
        let dir = credentials_dir(
            r#"{"claudeAiOauth":{"accessToken":"fixture-access-token",
                "subscriptionType":"max","rateLimitTier":"default_claude_max_20x"}}"#,
        );
        let credentials = read_credentials_file(dir.path()).unwrap().unwrap();
        assert_eq!(credentials.token.as_deref(), Some("fixture-access-token"));
        assert_eq!(credentials.plan_type.as_deref(), Some("max_20x"));
    }

    #[test]
    fn malformed_credentials_read_as_empty() {
        let dir = credentials_dir("{not json");
        let credentials = read_credentials_file(dir.path()).unwrap().unwrap();
        assert_eq!(credentials, Credentials::default());
    }

    #[test]
    fn a_missing_credentials_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_credentials_file(dir.path()).unwrap().is_none());
    }

    #[test]
    fn an_auth_env_token_wins_over_the_file() {
        let dir = credentials_dir(
            r#"{"claudeAiOauth":{"accessToken":"file-token","subscriptionType":"pro"}}"#,
        );
        let probe = ClaudeUsageProbe::new(dir.path().to_path_buf(), true);
        let credentials = probe
            .credentials(&[(
                "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                "env-token".to_string(),
            )])
            .unwrap()
            .unwrap();
        assert_eq!(credentials.token.as_deref(), Some("env-token"));
    }

    #[tokio::test]
    async fn an_api_key_has_no_subscription_windows() {
        let dir = credentials_dir(r#"{"claudeAiOauth":{"accessToken":"token"}}"#);
        let probe = ClaudeUsageProbe::new(dir.path().to_path_buf(), true);
        let info = probe
            .read(&[("ANTHROPIC_API_KEY".to_string(), "sk-ant-api".to_string())])
            .await
            .unwrap();
        assert!(info.is_none());
    }

    #[tokio::test]
    async fn reads_usage_from_the_endpoint() {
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
            let body = r#"{"five_hour":{"utilization":42},"seven_day":{"utilization":17}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });
        let dir = credentials_dir(
            r#"{"claudeAiOauth":{"accessToken":"endpoint-token","subscriptionType":"pro"}}"#,
        );
        let probe = ClaudeUsageProbe::new(dir.path().to_path_buf(), true)
            .with_usage_url(format!("http://127.0.0.1:{port}/usage"));
        let info = probe.read(&[]).await.unwrap().unwrap();
        assert_eq!(info.primary.unwrap().used_percent, 42);
        assert_eq!(info.secondary.unwrap().used_percent, 17);
        assert_eq!(info.plan_type.as_deref(), Some("pro"));
        let request = receiver.recv().unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer endpoint-token"),
            "{request}"
        );
        assert!(request.contains("oauth-2025-04-20"), "{request}");
    }

    #[test]
    fn usage_url_refuses_a_plain_http_host() {
        let error = validate_usage_url("http://example.com/usage")
            .unwrap_err()
            .to_string();
        assert!(error.contains("must use https"), "{error}");
    }
}
