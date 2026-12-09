//! OAuth resource-server support for the MCP HTTP transport.
//!
//! Baton never mints tokens. It trusts one configured authorization server,
//! validates RS256 access tokens against that server's JWKS, and maps the
//! token's scope claim to the MCP scope it enforces. Discovery metadata tells
//! an MCP client where to authorize.

use anyhow::{bail, Context, Result};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::mcp::{McpScope, TokenGrant};

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 256 * 1024;
const DEFAULT_REFRESH: Duration = Duration::from_secs(60);
const LEEWAY_SECONDS: u64 = 60;
const SUPPORTED_SCOPES: [&str; 3] = ["read", "operate", "admin"];

#[derive(Clone, Debug, Deserialize)]
struct Jwk {
    kty: Option<String>,
    kid: Option<String>,
    n: Option<String>,
    e: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Debug, Deserialize)]
struct AuthorizationServerMetadata {
    issuer: Option<String>,
    jwks_uri: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Claims {
    sub: Option<String>,
    scope: Option<String>,
}

#[derive(Debug)]
pub struct OAuthValidator {
    resource: Url,
    issuers: Vec<IssuerState>,
    last_refresh: Mutex<Instant>,
    min_refresh: Duration,
    client: reqwest::Client,
}

/// One trusted authorization server and the keys currently accepted for it.
/// Each issuer keeps its own key set, so a key from one server never validates
/// a token that names another server.
#[derive(Debug)]
struct IssuerState {
    issuer: Url,
    jwks_uri: Url,
    keys: RwLock<Vec<Jwk>>,
}

impl OAuthValidator {
    /// Fetches every authorization-server metadata document and its JWKS.
    /// Fails closed: a missing or malformed document for any configured issuer
    /// stops the server from starting.
    pub fn discover(issuers: &[String], resource: &str) -> Result<Self> {
        Self::discover_with_refresh(issuers, resource, DEFAULT_REFRESH)
    }

    #[doc(hidden)]
    pub fn discover_with_refresh(
        issuers: &[String],
        resource: &str,
        min_refresh: Duration,
    ) -> Result<Self> {
        if issuers.is_empty() {
            bail!("at least one OAuth authorization server is required");
        }
        let resource = validate_url(resource, "resource")?;
        let client = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the OAuth client")?;
        let mut states = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for raw in issuers {
            let issuer = validate_url(raw, "authorization server")?;
            if resource.scheme() == "http" && !is_loopback(&resource) && !is_loopback(&issuer) {
                // A public resource behind TLS must not advertise a plain issuer.
                bail!("OAuth resource must use https unless both endpoints are loopback");
            }
            let normalized = issuer.as_str().trim_end_matches('/').to_string();
            if !seen.insert(normalized.clone()) {
                bail!("authorization server {normalized} is listed twice");
            }
            let metadata_url = authorization_server_metadata_url(&issuer);
            let metadata: AuthorizationServerMetadata =
                serde_json::from_value(blocking_json(&metadata_url)?)
                    .context("authorization server metadata did not parse")?;
            if let Some(reported) = metadata.issuer.as_deref() {
                if reported.trim_end_matches('/') != normalized {
                    bail!("authorization server metadata names a different issuer");
                }
            }
            let jwks_uri = metadata
                .jwks_uri
                .as_deref()
                .context("authorization server metadata has no jwks_uri")?;
            let jwks_uri = validate_url(jwks_uri, "jwks_uri")?;
            let keys = parse_jwks(blocking_json(&jwks_uri)?)?;
            states.push(IssuerState {
                issuer,
                jwks_uri,
                keys: RwLock::new(keys),
            });
        }
        Ok(Self {
            resource,
            issuers: states,
            last_refresh: Mutex::new(Instant::now()),
            min_refresh,
            client,
        })
    }

    /// The RFC 9728 protected-resource document. Every trusted issuer is
    /// advertised so a client can choose one.
    pub fn metadata(&self) -> Value {
        let servers: Vec<&str> = self
            .issuers
            .iter()
            .map(|issuer| issuer.issuer.as_str().trim_end_matches('/'))
            .collect();
        json!({
            "resource": self.resource.as_str(),
            "authorization_servers": servers,
            "scopes_supported": SUPPORTED_SCOPES,
            "bearer_methods_supported": ["header"],
            "resource_name": "Baton",
        })
    }

    /// Where a client fetches the metadata document. Derived from the
    /// resource origin so a proxied public URL stays consistent.
    pub fn metadata_url(&self) -> String {
        let mut url = self.resource.clone();
        url.set_path("/.well-known/oauth-protected-resource");
        url.set_query(None);
        url.set_fragment(None);
        url.to_string()
    }

    pub async fn validate(&self, token: &str) -> Result<TokenGrant> {
        let header = decode_header(token).context("access token header did not parse")?;
        if header.alg != Algorithm::RS256 {
            bail!("access token must be signed with RS256");
        }
        let attempt = self.decode_with_issuers(token, header.kid.as_deref());
        let claims = match attempt {
            Ok(claims) => claims,
            Err(_) if self.may_refresh() => {
                self.refresh_all().await;
                self.decode_with_issuers(token, header.kid.as_deref())?
            }
            Err(error) => return Err(error),
        };
        let scope = claims
            .scope
            .as_deref()
            .and_then(highest_scope)
            .context("access token carries no supported scope")?;
        Ok(TokenGrant::oauth(
            claims.sub.unwrap_or_else(|| "oauth client".to_string()),
            scope,
        ))
    }

    /// Tries every trusted issuer. The signature and the issuer claim must
    /// agree with one issuer's key set, so key material from one server cannot
    /// validate a token that names another.
    fn decode_with_issuers(&self, token: &str, kid: Option<&str>) -> Result<Claims> {
        let mut last = None;
        for issuer in &self.issuers {
            let mut validation = Validation::new(Algorithm::RS256);
            validation.set_audience(&[self.resource.as_str()]);
            validation.set_issuer(&[issuer.issuer.as_str().trim_end_matches('/')]);
            validation.leeway = LEEWAY_SECONDS;
            validation.validate_nbf = true;
            match issuer.decode_with_keys(token, kid, &validation) {
                Ok(claims) => return Ok(claims),
                Err(error) => last = Some(error),
            }
        }
        match last {
            Some(error) => Err(error),
            None => bail!("no trusted authorization server matched"),
        }
    }

    fn may_refresh(&self) -> bool {
        let mut last = self
            .last_refresh
            .lock()
            .expect("OAuth refresh lock poisoned");
        if last.elapsed() < self.min_refresh {
            return false;
        }
        *last = Instant::now();
        true
    }

    /// Refreshes every issuer's keys once. A fetch failure for one issuer
    /// leaves its current keys in place and does not block another issuer.
    async fn refresh_all(&self) {
        for issuer in &self.issuers {
            if let Ok(keys) = issuer.fetch_keys(&self.client).await {
                *issuer.keys.write().expect("OAuth key lock poisoned") = keys;
            }
        }
    }
}

impl IssuerState {
    fn decode_with_keys(
        &self,
        token: &str,
        kid: Option<&str>,
        validation: &Validation,
    ) -> Result<Claims> {
        let keys = self.keys.read().expect("OAuth key lock poisoned");
        let candidates: Vec<&Jwk> = keys
            .iter()
            .filter(|key| key.kty.as_deref() == Some("RSA"))
            .filter(|key| key.alg.as_deref().is_none_or(|alg| alg == "RS256"))
            .filter(|key| key.usage.as_deref().is_none_or(|usage| usage == "sig"))
            .filter(|key| kid.is_none_or(|kid| key.kid.as_deref() == Some(kid)))
            .collect();
        if candidates.is_empty() {
            bail!("no matching signing key");
        }
        let mut last = None;
        for key in candidates {
            let (Some(n), Some(e)) = (key.n.as_deref(), key.e.as_deref()) else {
                continue;
            };
            let Ok(decoding) = DecodingKey::from_rsa_components(n, e) else {
                continue;
            };
            match decode::<Claims>(token, &decoding, validation) {
                Ok(data) => return Ok(data.claims),
                Err(error) => last = Some(error.kind().clone()),
            }
        }
        match last {
            Some(kind) => bail!("access token signature or claims were rejected: {kind:?}"),
            None => bail!("access token signature or claims were rejected"),
        }
    }

    async fn fetch_keys(&self, client: &reqwest::Client) -> Result<Vec<Jwk>> {
        parse_jwks(fetch_json_async(client, &self.jwks_uri).await?)
    }
}

fn highest_scope(claim: &str) -> Option<McpScope> {
    claim.split_whitespace().filter_map(McpScope::parse).max()
}

fn parse_jwks(value: Value) -> Result<Vec<Jwk>> {
    let jwks: Jwks = serde_json::from_value(value).context("JWKS did not parse")?;
    let keys: Vec<Jwk> = jwks
        .keys
        .into_iter()
        .filter(|key| key.kty.as_deref() == Some("RSA"))
        .filter(|key| key.n.is_some() && key.e.is_some())
        .collect();
    if keys.is_empty() {
        bail!("JWKS holds no usable RSA key");
    }
    Ok(keys)
}

fn authorization_server_metadata_url(issuer: &Url) -> Url {
    let mut url = issuer.clone();
    let base = issuer.path().trim_end_matches('/');
    url.set_path(&format!("/.well-known/oauth-authorization-server{base}"));
    url.set_query(None);
    url.set_fragment(None);
    url
}

fn validate_url(raw: &str, label: &str) -> Result<Url> {
    let parsed = Url::parse(raw).with_context(|| format!("{label} URL is invalid"))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_loopback(&parsed) => Ok(parsed),
        _ => bail!("{label} URL must use https (http is allowed only for localhost)"),
    }
}

fn is_loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1"))
}

fn blocking_json(url: &Url) -> Result<Value> {
    use std::io::Read;
    let client = reqwest::blocking::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("cannot create the discovery client")?;
    let response = client
        .get(url.clone())
        .send()
        .with_context(|| format!("cannot reach {url}"))?;
    if !response.status().is_success() {
        bail!("{url} returned {}", response.status());
    }
    let mut body = Vec::new();
    response
        .take(MAX_BODY_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .with_context(|| format!("cannot read {url}"))?;
    if body.len() > MAX_BODY_BYTES {
        bail!("{url} response exceeded the 256 KiB limit");
    }
    serde_json::from_slice(&body).with_context(|| format!("{url} did not return JSON"))
}

async fn fetch_json_async(client: &reqwest::Client, url: &Url) -> Result<Value> {
    use futures::StreamExt;
    let response = client
        .get(url.clone())
        .send()
        .await
        .with_context(|| format!("cannot reach {url}"))?;
    if !response.status().is_success() {
        bail!("{url} returned {}", response.status());
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.with_context(|| format!("cannot read {url}"))?;
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            bail!("{url} response exceeded the 256 KiB limit");
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).with_context(|| format!("{url} did not return JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use rand::rngs::OsRng;
    use rsa::pkcs1::EncodeRsaPrivateKey;
    use rsa::traits::PublicKeyParts;
    use rsa::RsaPrivateKey;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    struct Signer {
        encoding: EncodingKey,
        jwk: Value,
    }

    fn signer(kid: &str) -> Signer {
        let mut rng = OsRng;
        let key = RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let der = key.to_pkcs1_der().unwrap();
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        Signer {
            encoding: EncodingKey::from_rsa_der(der.as_bytes()),
            jwk: json!({
                "kty": "RSA",
                "kid": kid,
                "alg": "RS256",
                "use": "sig",
                "n": engine.encode(key.n().to_bytes_be()),
                "e": engine.encode(key.e().to_bytes_be()),
            }),
        }
    }

    fn token(signer: &Signer, kid: &str, claims: Value) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.to_string());
        encode(&header, &claims, &signer.encoding).unwrap()
    }

    struct FakeIssuer {
        port: u16,
        jwks: Arc<Mutex<Value>>,
        requests: Arc<Mutex<Vec<String>>>,
    }

    fn fake_issuer(jwks: Value) -> FakeIssuer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let jwks = Arc::new(Mutex::new(jwks));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let served = jwks.clone();
        let seen = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("");
                seen.lock().unwrap().push(path.to_string());
                let body = if path.starts_with("/.well-known/oauth-authorization-server") {
                    json!({
                        "issuer": format!("http://127.0.0.1:{port}"),
                        "jwks_uri": format!("http://127.0.0.1:{port}/jwks.json"),
                    })
                    .to_string()
                } else if path == "/jwks.json" {
                    served.lock().unwrap().to_string()
                } else {
                    "{}".to_string()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        FakeIssuer {
            port,
            jwks,
            requests,
        }
    }

    fn validator(issuers: &[&FakeIssuer]) -> OAuthValidator {
        let urls: Vec<String> = issuers
            .iter()
            .map(|issuer| format!("http://127.0.0.1:{}", issuer.port))
            .collect();
        let resource = format!("http://127.0.0.1:{}/mcp", issuers[0].port);
        OAuthValidator::discover_with_refresh(&urls, &resource, Duration::ZERO).unwrap()
    }

    fn claims(issuer: &FakeIssuer, scope: &str, exp_offset: i64, aud: &str) -> Value {
        json!({
            "sub": "user-1",
            "iss": format!("http://127.0.0.1:{}", issuer.port),
            "aud": aud,
            "exp": chrono::Utc::now().timestamp() + exp_offset,
            "scope": scope,
        })
    }

    #[test]
    fn a_valid_token_maps_its_scope() {
        let signer = signer("key-1");
        let issuer = fake_issuer(json!({"keys": [signer.jwk]}));
        let validator = validator(&[&issuer]);
        let aud = format!("http://127.0.0.1:{}/mcp", issuer.port);
        let token = token(&signer, "key-1", claims(&issuer, "read operate", 300, &aud));
        let grant = runtime()
            .block_on(async { validator.validate(&token).await })
            .unwrap();
        assert_eq!(grant.scope, McpScope::Operate);
        assert_eq!(grant.label, "user-1");
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn the_metadata_document_names_the_resource_and_issuer() {
        let signer = signer("key-1");
        let issuer = fake_issuer(json!({"keys": [signer.jwk]}));
        let validator = validator(&[&issuer]);
        let metadata = validator.metadata();
        assert_eq!(
            metadata["resource"],
            format!("http://127.0.0.1:{}/mcp", issuer.port)
        );
        assert_eq!(
            metadata["authorization_servers"][0],
            format!("http://127.0.0.1:{}", issuer.port)
        );
        assert_eq!(
            metadata["scopes_supported"],
            json!(["read", "operate", "admin"])
        );
        assert!(validator
            .metadata_url()
            .ends_with("/.well-known/oauth-protected-resource"));
    }

    #[test]
    fn the_metadata_document_names_every_trusted_issuer() {
        let first = signer("key-1");
        let second = signer("key-2");
        let issuer_a = fake_issuer(json!({"keys": [first.jwk]}));
        let issuer_b = fake_issuer(json!({"keys": [second.jwk]}));
        let validator = validator(&[&issuer_a, &issuer_b]);
        let servers = validator.metadata()["authorization_servers"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(servers.len(), 2);
        assert_eq!(
            servers[0],
            json!(format!("http://127.0.0.1:{}", issuer_a.port))
        );
        assert_eq!(
            servers[1],
            json!(format!("http://127.0.0.1:{}", issuer_b.port))
        );
    }

    #[test]
    fn a_token_from_the_second_issuer_validates() {
        let first = signer("key-1");
        let second = signer("key-1");
        let issuer_a = fake_issuer(json!({"keys": [first.jwk]}));
        let issuer_b = fake_issuer(json!({"keys": [second.jwk]}));
        let validator = validator(&[&issuer_a, &issuer_b]);
        let aud = format!("http://127.0.0.1:{}/mcp", issuer_a.port);
        let token = token(&second, "key-1", claims(&issuer_b, "operate", 300, &aud));
        let grant = runtime()
            .block_on(async { validator.validate(&token).await })
            .unwrap();
        assert_eq!(grant.scope, McpScope::Operate);
    }

    #[test]
    fn a_token_from_an_unknown_issuer_is_refused() {
        let first = signer("key-1");
        let second = signer("key-1");
        let stranger = signer("key-1");
        let issuer_a = fake_issuer(json!({"keys": [first.jwk]}));
        let issuer_b = fake_issuer(json!({"keys": [second.jwk]}));
        let issuer_c = fake_issuer(json!({"keys": [stranger.jwk]}));
        let validator = validator(&[&issuer_a, &issuer_b]);
        let aud = format!("http://127.0.0.1:{}/mcp", issuer_a.port);
        let token = token(&stranger, "key-1", claims(&issuer_c, "admin", 300, &aud));
        let result = runtime().block_on(async { validator.validate(&token).await });
        assert!(result.is_err(), "an unknown issuer was accepted");
    }

    #[test]
    fn a_trusted_issuer_claim_with_another_issuers_key_is_refused() {
        let first = signer("key-1");
        let second = signer("key-1");
        let issuer_a = fake_issuer(json!({"keys": [first.jwk]}));
        let issuer_b = fake_issuer(json!({"keys": [second.jwk]}));
        let validator = validator(&[&issuer_a, &issuer_b]);
        let aud = format!("http://127.0.0.1:{}/mcp", issuer_a.port);
        let token = token(&second, "key-1", claims(&issuer_a, "admin", 300, &aud));
        let result = runtime().block_on(async { validator.validate(&token).await });
        assert!(
            result.is_err(),
            "another issuer's key validated a trusted issuer claim"
        );
    }

    #[test]
    fn the_validation_matrix_rejects_each_attack() {
        let signing_key = signer("key-1");
        let other_key = signer("key-1");
        let issuer = fake_issuer(json!({"keys": [signing_key.jwk.clone()]}));
        let validator = validator(&[&issuer]);
        let runtime = runtime();
        let aud = format!("http://127.0.0.1:{}/mcp", issuer.port);
        let good = token(&signing_key, "key-1", claims(&issuer, "read", 300, &aud));
        assert!(runtime
            .block_on(async { validator.validate(&good).await })
            .is_ok());

        let wrong_audience = token(
            &signing_key,
            "key-1",
            claims(&issuer, "read", 300, "https://other/mcp"),
        );
        assert!(runtime
            .block_on(async { validator.validate(&wrong_audience).await })
            .is_err());
        let expired = token(&signing_key, "key-1", claims(&issuer, "read", -120, &aud));
        assert!(runtime
            .block_on(async { validator.validate(&expired).await })
            .is_err());
        let mut future = claims(&issuer, "read", 300, &aud);
        future["nbf"] = json!(chrono::Utc::now().timestamp() + 600);
        let future_token = token(&signing_key, "key-1", future);
        assert!(runtime
            .block_on(async { validator.validate(&future_token).await })
            .is_err());
        let no_scope = token(
            &signing_key,
            "key-1",
            json!({
                "sub": "user-1",
                "iss": format!("http://127.0.0.1:{}", issuer.port),
                "aud": aud,
                "exp": chrono::Utc::now().timestamp() + 300,
            }),
        );
        assert!(runtime
            .block_on(async { validator.validate(&no_scope).await })
            .is_err());
        let unknown_scope = token(&signing_key, "key-1", claims(&issuer, "billing", 300, &aud));
        assert!(runtime
            .block_on(async { validator.validate(&unknown_scope).await })
            .is_err());
        let wrong_key = token(&other_key, "key-1", claims(&issuer, "read", 300, &aud));
        assert!(runtime
            .block_on(async { validator.validate(&wrong_key).await })
            .is_err());
        let mut hs = Header::new(Algorithm::HS256);
        hs.kid = Some("key-1".into());
        let secret = serde_json::to_vec(&signing_key.jwk).unwrap();
        let hs_token = encode(
            &hs,
            &claims(&issuer, "read", 300, &aud),
            &EncodingKey::from_secret(&secret),
        )
        .unwrap();
        assert!(runtime
            .block_on(async { validator.validate(&hs_token).await })
            .is_err());
    }

    #[test]
    fn an_unknown_kid_refreshes_the_jwks() {
        let first = signer("key-1");
        let second = signer("key-2");
        let issuer = fake_issuer(json!({"keys": [first.jwk]}));
        let validator = validator(&[&issuer]);
        let runtime = runtime();
        let aud = format!("http://127.0.0.1:{}/mcp", issuer.port);
        let first_token = token(&first, "key-1", claims(&issuer, "read", 300, &aud));
        assert!(runtime
            .block_on(async { validator.validate(&first_token).await })
            .is_ok());
        *issuer.jwks.lock().unwrap() = json!({"keys": [second.jwk]});
        let second_token = token(&second, "key-2", claims(&issuer, "admin", 300, &aud));
        let grant = runtime
            .block_on(async { validator.validate(&second_token).await })
            .unwrap();
        assert_eq!(grant.scope, McpScope::Admin);
        assert!(
            issuer
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|path| *path == "/jwks.json")
                .count()
                >= 2
        );
    }

    #[test]
    fn a_plain_http_issuer_is_refused_off_loopback() {
        let issuers = ["http://example.com".to_string()];
        let error = match OAuthValidator::discover(&issuers, "https://example.com/mcp") {
            Ok(_) => panic!("a plain-http issuer off loopback was accepted"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("must use https"), "{error}");
    }
}
