//! Grok subscription usage from the Grok CLI billing proxy.
//!
//! `grok` keeps its OAuth session in `$GROK_HOME/auth.json`. Baton only reads
//! that file; the CLI owns login and refresh. The billing endpoint is the one
//! the CLI calls, and it reports a weekly credit percentage and an optional
//! monthly money budget.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::types::{RateLimitInfo, RateLimitWindow};

const DEFAULT_BILLING_BASE: &str = "https://cli-chat-proxy.grok.com/v1";
pub const BILLING_BASE_ENV: &str = "GROK_CLI_CHAT_PROXY_BASE_URL";
const CLI_AUTH_HEADER: &str = "xai-grok-cli";
const PREFERRED_ISSUER: &str = "https://auth.x.ai";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_AUTH_BYTES: u64 = 64 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const TOKEN_SKEW_MS: i64 = 60 * 1000;
const WEEKLY_MINS: i64 = 10_080;
const MONTHLY_MINS: i64 = 43_200;

#[derive(Debug, Clone)]
pub struct GrokUsageProbe {
    home: PathBuf,
    /// Test seam; production reads `GROK_CLI_CHAT_PROXY_BASE_URL`.
    billing_base: Option<String>,
}

impl GrokUsageProbe {
    pub fn from_env() -> Self {
        Self {
            home: crate::paths::grok_global_home(),
            billing_base: None,
        }
    }

    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            billing_base: None,
        }
    }

    pub fn with_billing_base(mut self, base: impl Into<String>) -> Self {
        self.billing_base = Some(base.into());
        self
    }

    pub async fn read(&self, _auth_env: &[(String, String)]) -> Result<Option<RateLimitInfo>> {
        let Some(session) = read_auth_session(&self.home)? else {
            return Ok(None);
        };
        if !is_fresh(&session) {
            bail!("Grok sign-in expired; run grok to refresh it");
        }
        let base = self
            .billing_base
            .clone()
            .or_else(|| std::env::var(BILLING_BASE_ENV).ok())
            .unwrap_or_else(|| DEFAULT_BILLING_BASE.to_string());
        let base = validate_billing_base(&base)?;
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the Grok usage client")?;
        let credits_url = billing_url(&base, "format=credits");
        let credits = fetch_config(&client, &credits_url, &session).await?;
        let Some(mut config) = resolve_config(&credits) else {
            return Ok(None);
        };
        let mut weekly = weekly_window(&config);
        let mut monthly = monthly_window(&config);
        if weekly.is_none() && monthly.is_none() {
            let default = fetch_config(&client, &billing_url(&base, ""), &session).await?;
            config = resolve_config(&default).unwrap_or(config);
            weekly = weekly_window(&config);
            monthly = monthly_window(&config);
        }
        if weekly.is_none() && monthly.is_none() {
            return Ok(None);
        }
        Ok(Some(RateLimitInfo {
            plan_type: config
                .subscription_tier
                .as_deref()
                .map(str::trim)
                .filter(|tier| !tier.is_empty())
                .map(str::to_string),
            primary: weekly,
            secondary: monthly,
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            local_usage: None,
            reset_credits: None,
            reported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthSession {
    token: String,
    user_id: Option<String>,
    expires_at_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct AuthEntry {
    key: Option<String>,
    user_id: Option<String>,
    expires_at: Option<String>,
}

fn read_auth_session(home: &Path) -> Result<Option<AuthSession>> {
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
    Ok(select_session(&raw))
}

fn select_session(raw: &str) -> Option<AuthSession> {
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    let object = parsed.as_object()?;
    let mut preferred_seen = false;
    let mut expired_preferred: Option<AuthSession> = None;
    let mut fallback: Option<AuthSession> = None;
    for (issuer, value) in object {
        let preferred = issuer == PREFERRED_ISSUER || issuer.starts_with("https://auth.x.ai::");
        preferred_seen |= preferred;
        let Ok(entry) = serde_json::from_value::<AuthEntry>(value.clone()) else {
            continue;
        };
        let Some(token) = entry.key.map(|key| key.trim().to_string()) else {
            continue;
        };
        if token.is_empty() {
            continue;
        }
        let session = AuthSession {
            token,
            user_id: entry.user_id,
            expires_at_ms: entry
                .expires_at
                .as_deref()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|time| time.timestamp_millis()),
        };
        if preferred {
            if is_fresh(&session) {
                return Some(session);
            }
            expired_preferred.get_or_insert(session);
        } else if fallback.is_none() {
            fallback = Some(session);
        }
    }
    expired_preferred.or(if preferred_seen { None } else { fallback })
}

fn is_fresh(session: &AuthSession) -> bool {
    let Some(expires) = session.expires_at_ms else {
        return true;
    };
    expires - chrono::Utc::now().timestamp_millis() > TOKEN_SKEW_MS
}

#[derive(Debug, Clone, Default, Deserialize)]
struct BillingConfig {
    #[serde(rename = "creditUsagePercent")]
    credit_usage_percent: Option<f64>,
    #[serde(rename = "subscriptionTier")]
    subscription_tier: Option<String>,
    #[serde(rename = "billingPeriodEnd")]
    billing_period_end: Option<String>,
    #[serde(rename = "monthlyLimit")]
    monthly_limit: Option<Money>,
    used: Option<Money>,
    #[serde(rename = "currentPeriod")]
    current_period: Option<UsagePeriod>,
}

#[derive(Debug, Clone, Deserialize)]
struct Money {
    val: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct UsagePeriod {
    end: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BillingResponse {
    config: Option<BillingConfig>,
    #[serde(flatten)]
    flat: BillingConfig,
}

fn resolve_config(response: &BillingResponse) -> Option<BillingConfig> {
    if response.config.is_some() {
        return response.config.clone();
    }
    let flat = &response.flat;
    if flat.credit_usage_percent.is_some()
        || flat.subscription_tier.is_some()
        || flat.monthly_limit.is_some()
        || flat.used.is_some()
        || flat.current_period.is_some()
    {
        return Some(BillingConfig {
            credit_usage_percent: flat.credit_usage_percent,
            subscription_tier: flat.subscription_tier.clone(),
            billing_period_end: flat.billing_period_end.clone(),
            monthly_limit: flat.monthly_limit.clone(),
            used: flat.used.clone(),
            current_period: flat.current_period.clone(),
        });
    }
    None
}

fn weekly_window(config: &BillingConfig) -> Option<RateLimitWindow> {
    let used = config.credit_usage_percent?;
    if !used.is_finite() {
        return None;
    }
    Some(RateLimitWindow {
        used_percent: used.round().clamp(0.0, 100.0) as i64,
        window_duration_mins: Some(WEEKLY_MINS),
        resets_at: period_end(config),
    })
}

fn monthly_window(config: &BillingConfig) -> Option<RateLimitWindow> {
    let limit = money(config.monthly_limit.as_ref())?;
    let used = money(config.used.as_ref())?;
    if limit <= 0.0 || !limit.is_finite() || !used.is_finite() {
        return None;
    }
    Some(RateLimitWindow {
        used_percent: ((used / limit) * 100.0).round().clamp(0.0, 100.0) as i64,
        window_duration_mins: Some(MONTHLY_MINS),
        resets_at: period_end(config),
    })
}

fn money(value: Option<&Money>) -> Option<f64> {
    let raw = value?.val.as_ref()?;
    if let Some(number) = raw.as_f64() {
        return Some(number);
    }
    raw.as_str()?.trim().parse::<f64>().ok()
}

fn period_end(config: &BillingConfig) -> Option<i64> {
    let text = config
        .current_period
        .as_ref()
        .and_then(|period| period.end.as_deref())
        .or(config.billing_period_end.as_deref())?;
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp())
}

fn billing_url(base: &reqwest::Url, query: &str) -> reqwest::Url {
    let mut url = base.clone();
    let base_path = base.path().trim_end_matches('/').to_string();
    url.set_path(&format!("{base_path}/billing"));
    url.set_query((!query.is_empty()).then_some(query));
    url
}

fn validate_billing_base(raw: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw).context("Grok billing URL is invalid")?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => {
            Ok(parsed)
        }
        _ => bail!("Grok billing URL must use https (http is allowed only for localhost)"),
    }
}

async fn fetch_config(
    client: &reqwest::Client,
    url: &reqwest::Url,
    session: &AuthSession,
) -> Result<BillingResponse> {
    use futures::StreamExt;
    let mut request = client
        .get(url.clone())
        .header("authorization", format!("Bearer {}", session.token))
        .header("x-xai-token-auth", CLI_AUTH_HEADER)
        .header("accept", "application/json");
    if let Some(user_id) = &session.user_id {
        request = request.header("x-userid", user_id);
    }
    let response = request
        .send()
        .await
        .context("cannot reach the Grok billing endpoint")?;
    if !response.status().is_success() {
        bail!("Grok billing returned {}", response.status());
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("cannot read the Grok billing response")?;
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            bail!("Grok billing response exceeded the 256 KiB limit");
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).context("Grok billing response did not parse")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_raw(entries: &str) -> String {
        entries.to_string()
    }

    fn auth_dir(raw: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("auth.json"), raw).unwrap();
        dir
    }

    #[test]
    fn auth_prefers_a_fresh_xai_entry_over_an_expired_one() {
        let raw = session_raw(
            r#"{
                "https://auth.x.ai::old": {"key":"old","expires_at":"2000-01-01T00:00:00Z"},
                "https://auth.x.ai::new": {"key":"new","user_id":"u1","expires_at":"2999-01-01T00:00:00Z"},
                "https://other.example": {"key":"other"}
            }"#,
        );
        let session = select_session(&raw).unwrap();
        assert_eq!(session.token, "new");
        assert_eq!(session.user_id.as_deref(), Some("u1"));
    }

    #[test]
    fn an_expired_preferred_entry_wins_over_a_fallback() {
        let raw = session_raw(
            r#"{
                "https://auth.x.ai": {"key":"expired","expires_at":"2000-01-01T00:00:00Z"},
                "https://other.example": {"key":"other"}
            }"#,
        );
        let session = select_session(&raw).unwrap();
        assert_eq!(session.token, "expired");
        assert!(!is_fresh(&session));
    }

    #[test]
    fn an_alternate_issuer_is_used_when_no_preferred_entry_exists() {
        let raw = session_raw(r#"{"https://other.example": {"key":"other"}}"#);
        assert_eq!(select_session(&raw).unwrap().token, "other");
    }

    #[test]
    fn a_token_without_an_expiry_is_conclusive_enough_to_try() {
        let raw = session_raw(r#"{"https://auth.x.ai": {"key":"key"}}"#);
        let session = select_session(&raw).unwrap();
        assert_eq!(session.token, "key");
        assert!(is_fresh(&session));
    }

    #[test]
    fn mapping_reads_the_weekly_percent_and_monthly_money() {
        let response: BillingResponse = serde_json::from_str(
            r#"{"config":{"creditUsagePercent":63,"subscriptionTier":"grok-pro",
                "billingPeriodEnd":"2030-01-01T00:00:00Z",
                "monthlyLimit":{"val":"100"},"used":{"val":"25"}}}"#,
        )
        .unwrap();
        let config = resolve_config(&response).unwrap();
        let weekly = weekly_window(&config).unwrap();
        assert_eq!(weekly.used_percent, 63);
        assert_eq!(weekly.window_duration_mins, Some(WEEKLY_MINS));
        assert_eq!(weekly.resets_at, Some(1_893_456_000));
        let monthly = monthly_window(&config).unwrap();
        assert_eq!(monthly.used_percent, 25);
        assert_eq!(monthly.window_duration_mins, Some(MONTHLY_MINS));
    }

    #[test]
    fn mapping_accepts_a_flat_response() {
        let response: BillingResponse =
            serde_json::from_str(r#"{"creditUsagePercent":10}"#).unwrap();
        let config = resolve_config(&response).unwrap();
        assert_eq!(weekly_window(&config).unwrap().used_percent, 10);
        assert!(monthly_window(&config).is_none());
    }

    #[tokio::test]
    async fn reads_the_billing_endpoint_with_the_cli_headers() {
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
            let body = r#"{"config":{"creditUsagePercent":42,"subscriptionTier":"pro"}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });
        let dir = auth_dir(r#"{"https://auth.x.ai":{"key":"grok-token","user_id":"u7"}}"#);
        let probe = GrokUsageProbe::new(dir.path().to_path_buf())
            .with_billing_base(format!("http://127.0.0.1:{port}/v1"));
        let info = probe.read(&[]).await.unwrap().unwrap();
        assert_eq!(info.plan_type.as_deref(), Some("pro"));
        assert_eq!(info.primary.unwrap().used_percent, 42);
        let request = receiver.recv().unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer grok-token"),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("x-xai-token-auth: xai-grok-cli"),
            "{request}"
        );
        assert!(
            request.to_ascii_lowercase().contains("x-userid: u7"),
            "{request}"
        );
        assert!(
            request.starts_with("GET /v1/billing?format=credits"),
            "{request}"
        );
    }

    #[test]
    fn a_missing_auth_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_auth_session(dir.path()).unwrap().is_none());
    }

    #[test]
    fn billing_base_refuses_a_plain_http_host() {
        let error = validate_billing_base("http://example.com/v1")
            .unwrap_err()
            .to_string();
        assert!(error.contains("must use https"), "{error}");
    }
}
