//! A managed policy loaded from a signed remote file.
//!
//! An administrator can install a small pointer policy that names a URL and
//! one or more Ed25519 public keys. Baton downloads the JWT served at the URL,
//! verifies its signature against a pinned key and its `aud` claim against the
//! URL, and applies the policy in its claims. The last usable token is kept
//! under the Baton home for the next start. A pointer with no usable download
//! and no usable saved copy refuses to load unless it sets `required: false`,
//! in which case the pointer applies and restricts nothing. A running process
//! reuses its last verified answer while the pointer and the saved token are
//! unchanged.

use anyhow::{bail, Context, Result};
use jsonwebtoken::{
    decode, decode_header, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::policy::Policy;

pub const REMOTE_POLICY_TYP: &str = "baton-managed-policy+jwt";
pub const MAX_REMOTE_POLICY_BYTES: usize = 1024 * 1024;
pub const REMOTE_POLICY_TIMEOUT: Duration = Duration::from_secs(5);
pub const CACHE_FILE_NAME: &str = "managed-policy.jwt";

/// The pointer that replaces a policy document with the one it names. `url`
/// serves a JWT signed by an Ed25519 key whose SPKI PEM is in `publicKeys`;
/// its claims are the policy document plus `aud` (the URL). Pinning two keys
/// lets one replace the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemotePolicy {
    pub url: String,
    pub public_keys: Vec<String>,
    /// `false` starts unrestricted with neither a download nor a saved copy,
    /// instead of refusing to start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

impl RemotePolicy {
    pub fn required(&self) -> bool {
        self.required.unwrap_or(true)
    }

    pub fn validate(&self) -> Result<()> {
        validate_remote_url(&self.url)?;
        if self.public_keys.is_empty() {
            bail!("policy remote.publicKeys must name at least one Ed25519 public key");
        }
        for key in &self.public_keys {
            if key.trim().is_empty() {
                bail!("policy remote.publicKeys has an empty entry");
            }
        }
        Ok(())
    }
}

/// A policy downloaded and verified from its pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRemotePolicy {
    pub source: String,
    pub fingerprint: String,
    pub policy: Policy,
    pub token: String,
}

/// What a remote pointer resolved to: the verified document, or the pointer
/// itself when it is not required and nothing usable is available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteResolution {
    Resolved(Box<ResolvedRemotePolicy>),
    Unrestricted,
}

/// A policy remote URL must be https; http is allowed only for localhost so a
/// local test server does not need a trusted certificate.
pub fn validate_remote_url(value: &str) -> Result<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        bail!("policy remote.url must be an https URL with no whitespace");
    }
    let parsed = reqwest::Url::parse(trimmed).context("policy remote.url is not a valid URL")?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http"
            if matches!(
                parsed.host_str(),
                Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
            ) =>
        {
            Ok(())
        }
        _ => bail!("policy remote.url must use https (http is allowed only for localhost)"),
    }
}

/// Download the token served at `url`. Redirects are refused, one deadline
/// covers the whole download, and the body is capped.
pub fn fetch_remote_policy(url: &str) -> Result<String> {
    fetch_remote_policy_within(url, REMOTE_POLICY_TIMEOUT)
}

/// Download the token served at `url`, returning within `timeout` however
/// slowly the server sends the body. The request runs on its own thread so
/// the deadline is absolute and a blocking client never runs on an async
/// worker.
fn fetch_remote_policy_within(url: &str, timeout: Duration) -> Result<String> {
    validate_remote_url(url)?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker_url = url.trim().to_string();
    std::thread::Builder::new()
        .name("baton-policy-download".to_string())
        .spawn(move || {
            let _ = sender.send(download_remote_policy(&worker_url, timeout));
        })
        .context("could not start the remote policy download")?;
    match receiver.recv_timeout(timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => {
            bail!("the remote policy download did not finish within {timeout:?}")
        }
        Err(RecvTimeoutError::Disconnected) => {
            bail!("the remote policy download stopped before it finished")
        }
    }
}

fn download_remote_policy(url: &str, timeout: Duration) -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("could not build the remote policy client")?;
    let response = client
        .get(url)
        .send()
        .context("the remote policy cannot be downloaded")?;
    let status = response.status();
    if !status.is_success() {
        bail!("the remote policy URL returned HTTP {}", status.as_u16());
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_REMOTE_POLICY_BYTES as u64)
    {
        bail!("the remote policy is larger than {MAX_REMOTE_POLICY_BYTES} bytes");
    }
    let mut body = Vec::new();
    response
        .take(MAX_REMOTE_POLICY_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .context("the remote policy cannot be downloaded")?;
    if body.len() > MAX_REMOTE_POLICY_BYTES {
        bail!("the remote policy is larger than {MAX_REMOTE_POLICY_BYTES} bytes");
    }
    String::from_utf8(body).context("the remote policy is not UTF-8 text")
}

/// The Ed25519 public keys among `public_keys`. A key that does not parse is
/// skipped so a typo in a newly added key does not disable the one it replaces;
/// if none parse, the pointer is refused.
fn pinned_keys(public_keys: &[String]) -> Result<Vec<DecodingKey>> {
    let keys = public_keys
        .iter()
        .filter(|key| !key.trim().is_empty())
        .filter_map(|key| DecodingKey::from_ed_pem(key.trim().as_bytes()).ok())
        .collect::<Vec<_>>();
    if keys.is_empty() {
        bail!("none of the policy remote.publicKeys is an Ed25519 PEM public key");
    }
    Ok(keys)
}

/// True when `token` is a JWT of the policy type, signed by one of
/// `public_keys`, with `aud` equal to `url`, and its claims are a policy.
pub fn verify_remote_policy(token: &str, url: &str, public_keys: &[String]) -> Result<Policy> {
    verify_with_keys(token, url, &pinned_keys(public_keys)?)
}

fn verify_with_keys(token: &str, url: &str, keys: &[DecodingKey]) -> Result<Policy> {
    let token = token.trim();
    if token.is_empty() {
        bail!("the remote policy is empty");
    }
    let header = decode_header(token).context("the remote policy is not a JWT")?;
    if header.typ.as_deref() != Some(REMOTE_POLICY_TYP) {
        bail!("the remote policy has the wrong token type");
    }
    if header.alg != Algorithm::EdDSA {
        bail!("the remote policy is not signed with Ed25519");
    }
    let url = url.trim();
    let mut verified = None;
    for decoding in keys {
        let mut validation = Validation::new(Algorithm::EdDSA);
        // `aud` must be present and equal to the pointer's URL; expiry is not
        // checked because a published policy stays valid until it is replaced.
        validation.required_spec_claims = HashSet::from(["aud".to_string()]);
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.set_audience(&[url]);
        match decode::<serde_json::Value>(token, decoding, &validation) {
            Ok(data) => {
                verified = Some(data.claims);
                break;
            }
            Err(_) => continue,
        }
    }
    let Some(claims) = verified else {
        bail!("the remote policy is not signed for this URL by a pinned key");
    };
    let mut object = match claims {
        serde_json::Value::Object(object) => object,
        _ => bail!("the remote policy claims are not a JSON object"),
    };
    object.remove("aud");
    let policy: Policy = serde_json::from_value(serde_json::Value::Object(object))
        .context("the remote policy claims are not a valid policy")?;
    crate::policy::validate(&policy)?;
    if policy.remote.is_some() {
        bail!("a remote policy cannot point at another remote policy");
    }
    Ok(policy)
}

/// Sign `policy` for the machine that serves it at `url`, with an Ed25519
/// PKCS#8 PEM private key.
pub fn sign_remote_policy(policy: &Policy, url: &str, private_key_pem: &[u8]) -> Result<String> {
    validate_remote_url(url)?;
    if policy.remote.is_some() {
        bail!("a policy that points at a remote policy cannot be signed for publishing");
    }
    crate::policy::validate(policy)?;
    let mut claims = serde_json::to_value(policy).context("could not serialize the policy")?;
    let object = claims
        .as_object_mut()
        .context("a signed policy must be a JSON object")?;
    object.insert(
        "aud".to_string(),
        serde_json::Value::String(url.trim().to_string()),
    );
    let header = Header {
        typ: Some(REMOTE_POLICY_TYP.to_string()),
        alg: Algorithm::EdDSA,
        ..Header::default()
    };
    let key = EncodingKey::from_ed_pem(private_key_pem)
        .context("the signing key is not an Ed25519 PKCS#8 PEM private key")?;
    encode(&header, &claims, &key).context("could not sign the remote policy")
}

/// The saved token for the installed policy.
pub fn cache_path() -> PathBuf {
    crate::paths::baton_home().join(CACHE_FILE_NAME)
}

/// Write the verified token for the next start. A failure to save does not
/// block this start because the policy in hand is already verified.
pub fn save_cached_token(path: &Path, token: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let (temporary, mut file) = create_cache_temporary(path)?;
    let wrote = file
        .write_all(token.as_bytes())
        .and_then(|_| file.flush())
        .with_context(|| format!("cannot write {}", temporary.display()));
    drop(file);
    if let Err(error) = wrote {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error).with_context(|| format!("cannot replace {}", path.display()));
    }
    Ok(())
}

/// A new, empty temporary file next to `path` that no other writer shares.
/// Creating it exclusively means a concurrent writer cannot rename the file
/// this write holds open.
fn create_cache_temporary(path: &Path) -> Result<(PathBuf, std::fs::File)> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let mut last_error = None;
    for _ in 0..16 {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = path.with_extension(format!("jwt-{}-{sequence}.tmp", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot create {}", temporary.display()))
            }
        }
    }
    Err(last_error
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("cannot create a temporary policy cache file"))
        .context(format!(
            "cannot create a temporary file next to {}",
            path.display()
        )))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Resolve a pointer's remote document.
///
/// `installed` distinguishes the machine policy from `baton policy check`: a
/// draft never writes or reads the saved copy, so checking a pointer reports
/// what is wrong with it without touching the installed policy's state. A
/// required pointer without a usable document is an error; a pointer that is
/// not required applies itself and restricts nothing.
pub fn resolve_remote_policy(
    remote: &RemotePolicy,
    installed: bool,
    cache: Option<&Path>,
) -> Result<RemoteResolution> {
    remote.validate()?;
    let url = remote.url.trim();
    let resolved = |token: String, policy: Policy| ResolvedRemotePolicy {
        source: url.to_string(),
        fingerprint: sha256_hex(token.as_bytes()),
        policy,
        token,
    };
    // No readable pinned key is dealt with like any other unusable download,
    // so an optional installed pointer still starts unrestricted while a draft
    // check reports the mistake.
    let download = pinned_keys(&remote.public_keys).and_then(|keys| {
        let token = fetch_remote_policy(url)?;
        let policy = verify_with_keys(&token, url, &keys)?;
        Ok(resolved(token, policy))
    });
    match download {
        Ok(resolved) => {
            if installed {
                if let Some(path) = cache {
                    let _ = save_cached_token(path, &resolved.token);
                }
            }
            Ok(RemoteResolution::Resolved(Box::new(resolved)))
        }
        Err(error) => {
            if installed {
                if let Some(path) = cache {
                    let saved = std::fs::read_to_string(path).and_then(|token| {
                        let keys = pinned_keys(&remote.public_keys)
                            .map_err(|error| std::io::Error::other(error.to_string()))?;
                        let policy = verify_with_keys(&token, url, &keys)
                            .map_err(|error| std::io::Error::other(error.to_string()))?;
                        Ok(resolved(token, policy))
                    });
                    if let Ok(saved) = saved {
                        return Ok(RemoteResolution::Resolved(Box::new(saved)));
                    }
                }
                if !remote.required() {
                    return Ok(RemoteResolution::Unrestricted);
                }
                return Err(error).context(
                    "the remote policy cannot be used and no usable earlier copy is saved",
                );
            }
            Err(error)
        }
    }
}

/// The pointer and saved-token state one cached installed resolution was
/// verified for.
#[derive(Clone, PartialEq, Eq)]
struct InstalledResolutionKey {
    remote: RemotePolicy,
    cache_path: Option<PathBuf>,
    saved: Option<String>,
}

static INSTALLED_RESOLUTION: OnceLock<Mutex<Option<(InstalledResolutionKey, RemoteResolution)>>> =
    OnceLock::new();

fn installed_resolution_cache() -> &'static Mutex<Option<(InstalledResolutionKey, RemoteResolution)>>
{
    INSTALLED_RESOLUTION.get_or_init(|| Mutex::new(None))
}

fn saved_token_key(cache: Option<&Path>) -> Option<String> {
    cache
        .and_then(|path| std::fs::read(path).ok())
        .map(|bytes| sha256_hex(&bytes))
}

/// Resolve an installed pointer, reusing the last verified answer while the
/// pointer and the saved token are unchanged. A running Baton loads its
/// policy on every turn, so an unchanged remote pointer must not download
/// again. A changed pointer or a changed saved copy is checked afresh.
pub fn resolve_installed_remote_policy(
    remote: &RemotePolicy,
    cache: Option<&Path>,
) -> Result<RemoteResolution> {
    let key = InstalledResolutionKey {
        remote: remote.clone(),
        cache_path: cache.map(Path::to_path_buf),
        saved: saved_token_key(cache),
    };
    {
        let guard = installed_resolution_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((cached, resolution)) = guard.as_ref() {
            if *cached == key {
                return Ok(resolution.clone());
            }
        }
    }
    let resolution = resolve_remote_policy(remote, true, cache)?;
    let resolved_key = InstalledResolutionKey {
        remote: remote.clone(),
        cache_path: cache.map(Path::to_path_buf),
        saved: saved_token_key(cache),
    };
    let mut guard = installed_resolution_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some((resolved_key, resolution.clone()));
    Ok(resolution)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::SettingValue;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    const URL: &str = "https://it.example.com/baton.jwt";

    /// A test-only Ed25519 key pair generated per test process, never a real
    /// credential: the private key is PKCS#8 PEM and the public key is SPKI PEM.
    fn key_pair() -> (String, String) {
        use base64::Engine;
        use ring::signature::KeyPair;
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let key = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let wrap = |label: &str, der: &[u8]| {
            format!(
                "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
                base64::engine::general_purpose::STANDARD.encode(der)
            )
        };
        // Ed25519 SubjectPublicKeyInfo: SEQUENCE { SEQUENCE { OID 1.3.101.112 }, BIT STRING }.
        let mut spki = vec![
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
        ];
        spki.extend_from_slice(key.public_key().as_ref());
        (
            wrap("PRIVATE KEY", pkcs8.as_ref()),
            wrap("PUBLIC KEY", &spki),
        )
    }

    fn admin_keys() -> &'static (String, String) {
        static KEYS: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
        KEYS.get_or_init(key_pair)
    }

    fn next_keys() -> &'static (String, String) {
        static KEYS: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
        KEYS.get_or_init(key_pair)
    }

    fn admin_private() -> &'static str {
        &admin_keys().0
    }

    fn admin_public() -> &'static str {
        &admin_keys().1
    }

    fn next_private() -> &'static str {
        &next_keys().0
    }

    fn next_public() -> &'static str {
        &next_keys().1
    }

    fn strict() -> Policy {
        let mut settings = BTreeMap::new();
        settings.insert(
            "notificationsBell".to_string(),
            crate::policy::ManagedSetting {
                value: SettingValue::Bool(true),
                locked: true,
            },
        );
        Policy {
            schema_version: 1,
            organization: "Example Corp".to_string(),
            support_url: None,
            settings: Some(settings),
            limits: Some(crate::policy::Limits {
                max_permission_mode: Some("acceptEdits".to_string()),
                allowed_providers: None,
                allow_configured_agents: None,
                allow_remote: Some(false),
                updates: None,
                keymap: None,
            }),
            remote: None,
        }
    }

    fn pointer(required: Option<bool>, keys: &[&str]) -> RemotePolicy {
        RemotePolicy {
            url: URL.to_string(),
            public_keys: keys.iter().map(|key| key.to_string()).collect(),
            required,
        }
    }

    fn sign_claims(claims: serde_json::Value, private_pem: &str, typ: Option<&str>) -> String {
        let header = Header {
            typ: typ.map(str::to_string),
            alg: Algorithm::EdDSA,
            ..Header::default()
        };
        encode(
            &header,
            &claims,
            &EncodingKey::from_ed_pem(private_pem.as_bytes()).unwrap(),
        )
        .unwrap()
    }

    /// A local HTTP server whose URL is known before the responses are
    /// written, so a token can be signed with that URL as its audience.
    struct Server {
        listener: TcpListener,
        url: String,
    }

    impl Server {
        fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            Self {
                listener,
                url: format!("http://{address}/baton.jwt"),
            }
        }

        /// Serve one connection per `(status, body)` in order, then stop.
        fn serve(self, bodies: Vec<(u16, Vec<u8>)>) -> thread::JoinHandle<()> {
            thread::spawn(move || {
                for (status, body) in bodies {
                    let (mut stream, _) = self.listener.accept().unwrap();
                    let mut request = [0u8; 2048];
                    let _ = stream.read(&mut request);
                    let reason = if status == 200 {
                        "OK"
                    } else {
                        "Service Unavailable"
                    };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                }
            })
        }
    }

    fn local_pointer(url: &str, required: Option<bool>, keys: &[&str]) -> RemotePolicy {
        RemotePolicy {
            url: url.to_string(),
            public_keys: keys.iter().map(|key| key.to_string()).collect(),
            required,
        }
    }

    #[test]
    fn a_signed_policy_verifies_only_at_its_url_and_with_a_pinned_key() {
        let policy = strict();
        let token = sign_remote_policy(&policy, URL, admin_private().as_bytes()).unwrap();

        assert_eq!(
            verify_remote_policy(&token, URL, &[admin_public().to_string()]).unwrap(),
            policy
        );
        assert_eq!(
            verify_remote_policy(
                &token,
                URL,
                &["not a key".to_string(), admin_public().to_string()]
            )
            .unwrap(),
            policy
        );

        let wrong_url = verify_remote_policy(
            &token,
            "https://it.example.com/other.jwt",
            &[admin_public().to_string()],
        )
        .unwrap_err()
        .to_string();
        assert!(wrong_url.contains("not signed for this URL"), "{wrong_url}");
        let wrong_key = verify_remote_policy(&token, URL, &[next_public().to_string()])
            .unwrap_err()
            .to_string();
        assert!(wrong_key.contains("not signed for this URL"), "{wrong_key}");
        let no_key = verify_remote_policy(&token, URL, &["not a key".to_string()])
            .unwrap_err()
            .to_string();
        assert!(
            no_key.contains("none of the policy remote.publicKeys"),
            "{no_key}"
        );
        let no_keys = verify_remote_policy(&token, URL, &[])
            .unwrap_err()
            .to_string();
        assert!(
            no_keys.contains("none of the policy remote.publicKeys"),
            "{no_keys}"
        );

        // A tampered payload no longer matches the signature.
        let mut parts = token.split('.').collect::<Vec<_>>();
        let mut payload = parts[1].as_bytes().to_vec();
        let last = payload.len() - 1;
        payload[last] = if payload[last] == b'A' { b'B' } else { b'A' };
        let tampered = format!(
            "{}.{}.{}",
            parts[0],
            String::from_utf8(payload).unwrap(),
            parts[2]
        );
        let tampered = verify_remote_policy(&tampered, URL, &[admin_public().to_string()])
            .unwrap_err()
            .to_string();
        assert!(tampered.contains("not signed for this URL"), "{tampered}");
        parts.clear();
    }

    #[test]
    fn verify_refuses_a_wrong_type_algorithm_shape_or_remote_claim() {
        let claims = serde_json::to_value(strict()).unwrap();
        let mut with_aud = claims.clone();
        with_aud["aud"] = json!(URL);

        for typ in [Some("JWT"), None] {
            let token = sign_claims(with_aud.clone(), admin_private(), typ);
            assert!(
                verify_remote_policy(&token, URL, &[admin_public().to_string()])
                    .unwrap_err()
                    .to_string()
                    .contains("wrong token type")
            );
        }

        let hs_header = Header {
            typ: Some(REMOTE_POLICY_TYP.to_string()),
            alg: Algorithm::HS256,
            ..Header::default()
        };
        let hs_token = encode(&hs_header, &with_aud, &EncodingKey::from_secret(b"secret")).unwrap();
        assert!(
            verify_remote_policy(&hs_token, URL, &[admin_public().to_string()])
                .unwrap_err()
                .to_string()
                .contains("not signed with Ed25519")
        );

        let mut unknown = with_aud.clone();
        unknown["extra"] = json!(true);
        let unknown = sign_claims(unknown, admin_private(), Some(REMOTE_POLICY_TYP));
        let error = verify_remote_policy(&unknown, URL, &[admin_public().to_string()])
            .unwrap_err()
            .to_string();
        assert!(error.contains("not a valid policy"), "{error}");

        let mut unenforceable = with_aud.clone();
        unenforceable["supportUrl"] = json!("newer");
        let unenforceable = sign_claims(unenforceable, admin_private(), Some(REMOTE_POLICY_TYP));
        let error = verify_remote_policy(&unenforceable, URL, &[admin_public().to_string()])
            .unwrap_err()
            .to_string();
        assert!(error.contains("supportUrl"), "{error}");

        let nested = sign_claims(
            json!({
                "schemaVersion": 1,
                "organization": "Example Corp",
                "remote": { "url": URL, "publicKeys": [admin_public()] },
                "aud": URL,
            }),
            admin_private(),
            Some(REMOTE_POLICY_TYP),
        );
        assert!(
            verify_remote_policy(&nested, URL, &[admin_public().to_string()])
                .unwrap_err()
                .to_string()
                .contains("cannot point at another remote policy")
        );

        let missing_aud = sign_claims(claims, admin_private(), Some(REMOTE_POLICY_TYP));
        assert!(verify_remote_policy(&missing_aud, URL, &[admin_public().to_string()]).is_err());

        let not_a_jwt = verify_remote_policy("hello", URL, &[admin_public().to_string()])
            .unwrap_err()
            .to_string();
        assert!(not_a_jwt.contains("not a JWT"), "{not_a_jwt}");
        assert!(
            verify_remote_policy("  ", URL, &[admin_public().to_string()])
                .unwrap_err()
                .to_string()
                .contains("empty")
        );
    }

    #[test]
    fn signing_refuses_a_pointer_an_insecure_url_and_a_bad_key() {
        let mut nested = strict();
        nested.remote = Some(pointer(None, &[admin_public()]));
        assert!(sign_remote_policy(&nested, URL, admin_private().as_bytes())
            .unwrap_err()
            .to_string()
            .contains("cannot be signed"));

        assert!(sign_remote_policy(
            &strict(),
            "http://it.example.com/p.jwt",
            admin_private().as_bytes()
        )
        .unwrap_err()
        .to_string()
        .contains("https"));
        assert!(sign_remote_policy(&strict(), URL, b"not a key")
            .unwrap_err()
            .to_string()
            .contains("signing key"));
        let mut invalid = strict();
        invalid.organization = " ".to_string();
        assert!(sign_remote_policy(&invalid, URL, admin_private().as_bytes()).is_err());
    }

    #[test]
    fn a_remote_url_must_be_https_except_for_localhost() {
        assert!(validate_remote_url("https://it.example.com/baton.jwt").is_ok());
        assert!(validate_remote_url("http://127.0.0.1:8080/baton.jwt").is_ok());
        assert!(validate_remote_url("http://localhost:8080/baton.jwt").is_ok());
        assert!(validate_remote_url("http://[::1]:8080/baton.jwt").is_ok());
        for bad in [
            "",
            "https://it.example.com/a b",
            "http://it.example.com/baton.jwt",
            "file:///tmp/baton.jwt",
            "not a url",
        ] {
            assert!(validate_remote_url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn fetch_reads_the_token_and_refuses_errors_redirects_and_large_bodies() {
        let server = Server::new();
        let url = server.url.clone();
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        let handle = server.serve(vec![(200, token.as_bytes().to_vec())]);
        assert_eq!(fetch_remote_policy(&url).unwrap(), token);
        handle.join().unwrap();

        let server = Server::new();
        let url = server.url.clone();
        let handle = server.serve(vec![(503, b"down".to_vec())]);
        assert!(fetch_remote_policy(&url)
            .unwrap_err()
            .to_string()
            .contains("HTTP 503"));
        handle.join().unwrap();

        let server = Server::new();
        let url = server.url.clone();
        let handle = server.serve(vec![(200, vec![b'x'; MAX_REMOTE_POLICY_BYTES + 1])]);
        assert!(fetch_remote_policy(&url)
            .unwrap_err()
            .to_string()
            .contains("larger than"));
        handle.join().unwrap();

        let server = Server::new();
        let url = server.url.clone();
        let handle = server.serve(vec![(200, vec![0xff, 0xfe])]);
        assert!(fetch_remote_policy(&url)
            .unwrap_err()
            .to_string()
            .contains("UTF-8"));
        handle.join().unwrap();
    }

    #[test]
    fn fetch_refuses_a_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request);
            let response = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response.as_bytes());
        });
        let url = format!("http://{address}/baton.jwt");
        let error = fetch_remote_policy(&url).unwrap_err().to_string();
        assert!(error.contains("302"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn an_installed_pointer_falls_back_to_the_saved_token_and_refuses_without_one() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("managed-policy.jwt");

        let server = Server::new();
        let url = server.url.clone();
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        let handle = server.serve(vec![(200, token.as_bytes().to_vec())]);
        let remote = local_pointer(&url, None, &[admin_public()]);
        let resolved = resolve_remote_policy(&remote, true, Some(&cache)).unwrap();
        let RemoteResolution::Resolved(resolved) = resolved else {
            panic!("expected the served policy");
        };
        assert_eq!(resolved.policy, strict());
        assert_eq!(resolved.source, url);
        assert_eq!(resolved.fingerprint, sha256_hex(token.as_bytes()));
        assert_eq!(std::fs::read_to_string(&cache).unwrap(), token);
        handle.join().unwrap();

        // The URL is gone now: the saved copy applies.
        let resolved = resolve_remote_policy(&remote, true, Some(&cache)).unwrap();
        let RemoteResolution::Resolved(resolved) = resolved else {
            panic!("the saved copy must apply when the URL is down");
        };
        assert_eq!(resolved.policy, strict());
        assert_eq!(resolved.fingerprint, sha256_hex(token.as_bytes()));

        // A saved copy signed by another key is ignored: required refuses, optional is unrestricted.
        let poison = sign_remote_policy(&strict(), &url, next_private().as_bytes()).unwrap();
        std::fs::write(&cache, &poison).unwrap();
        let refusal = resolve_remote_policy(&remote, true, Some(&cache)).unwrap_err();
        assert!(
            format!("{refusal:#}").contains("no usable earlier copy"),
            "{refusal:#}"
        );

        let optional = local_pointer(&url, Some(false), &[admin_public()]);
        assert_eq!(
            resolve_remote_policy(&optional, true, Some(&cache)).unwrap(),
            RemoteResolution::Unrestricted
        );

        // With no saved copy at all, a required pointer refuses and an optional one is unrestricted.
        std::fs::remove_file(&cache).unwrap();
        assert!(resolve_remote_policy(&remote, true, Some(&cache)).is_err());
        assert_eq!(
            resolve_remote_policy(&optional, true, Some(&cache)).unwrap(),
            RemoteResolution::Unrestricted
        );

        // A mistyped key leaves the others working; with none readable the pointer is refused.
        let server = Server::new();
        let url = server.url.clone();
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        let handle = server.serve(vec![(200, token.as_bytes().to_vec())]);
        let typo = local_pointer(&url, None, &["not a key", admin_public()]);
        assert!(matches!(
            resolve_remote_policy(&typo, true, Some(&cache)).unwrap(),
            RemoteResolution::Resolved(_)
        ));
        handle.join().unwrap();

        // No readable key is refused before any download, even when a good copy is saved.
        let broken = local_pointer(&url, None, &["not a key"]);
        let error = resolve_remote_policy(&broken, true, Some(&cache)).unwrap_err();
        assert!(
            format!("{error:#}").contains("none of the policy remote.publicKeys"),
            "{error:#}"
        );
        // An optional installed pointer with no readable key starts unrestricted,
        // while a draft check still reports the mistake.
        let optional_broken = local_pointer(&url, Some(false), &["not a key"]);
        assert_eq!(
            resolve_remote_policy(&optional_broken, true, Some(&cache)).unwrap(),
            RemoteResolution::Unrestricted
        );
        assert!(resolve_remote_policy(&optional_broken, false, Some(&cache)).is_err());
    }

    #[test]
    fn a_draft_check_never_reads_or_writes_the_saved_token() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("managed-policy.jwt");

        let server = Server::new();
        let url = server.url.clone();
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        let handle = server.serve(vec![(200, token.as_bytes().to_vec())]);
        let remote = local_pointer(&url, None, &[admin_public()]);
        let resolved = resolve_remote_policy(&remote, false, Some(&cache)).unwrap();
        let RemoteResolution::Resolved(resolved) = resolved else {
            panic!("a draft pointer resolves against a working URL");
        };
        assert_eq!(resolved.policy, strict());
        assert!(
            !cache.exists(),
            "a draft check must not write the installed policy's saved token"
        );
        handle.join().unwrap();

        // Even with a good saved token, a draft check reports the pointer's own failure.
        std::fs::write(&cache, &token).unwrap();
        let optional = local_pointer(&url, Some(false), &[admin_public()]);
        assert!(resolve_remote_policy(&optional, false, Some(&cache)).is_err());
        assert!(resolve_remote_policy(&remote, false, Some(&cache)).is_err());

        // And a draft with an invalid served token reports it instead of falling back.
        let server = Server::new();
        let url = server.url.clone();
        let wrong = sign_remote_policy(
            &strict(),
            "https://it.example.com/other.jwt",
            admin_private().as_bytes(),
        )
        .unwrap();
        let handle = server.serve(vec![(200, wrong.into_bytes())]);
        let remote = local_pointer(&url, Some(false), &[admin_public()]);
        assert!(resolve_remote_policy(&remote, false, Some(&cache)).is_err());
        handle.join().unwrap();
    }

    #[test]
    fn a_pointer_file_loads_through_load_from_and_load_installed_from() {
        let root = tempfile::tempdir().unwrap();
        let pointer_path = root.path().join("policy.json");
        let cache = root.path().join("managed-policy.jwt");

        let write_pointer = |url: &str, required: Option<bool>| {
            let mut remote = json!({ "url": url, "publicKeys": [admin_public()] });
            if let Some(required) = required {
                remote["required"] = json!(required);
            }
            let document = json!({
                "schemaVersion": 1,
                "organization": "Example Corp",
                "remote": remote,
            });
            std::fs::write(&pointer_path, document.to_string()).unwrap();
        };

        let server = Server::new();
        let url = server.url.clone();
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        write_pointer(&url, None);

        // `baton policy check` resolves the pointer as a draft and writes nothing.
        let handle = server.serve(vec![
            (200, token.as_bytes().to_vec()),
            (200, token.as_bytes().to_vec()),
        ]);
        let loaded = crate::policy::load_from(&pointer_path).unwrap();
        assert_eq!(loaded.organization(), "Example Corp");
        assert_eq!(loaded.source, url);
        assert_eq!(loaded.fingerprint, sha256_hex(token.as_bytes()));
        assert_eq!(
            loaded.max_permission_mode(),
            Some(crate::types::PermissionMode::AcceptEdits)
        );
        assert_eq!(loaded.locked_bool("notificationsBell"), Some(true));
        assert!(!cache.exists());

        // The installed load downloads, saves, and applies the document.
        let loaded = crate::policy::load_installed_from(&pointer_path, Some(&cache)).unwrap();
        assert_eq!(loaded.source, url);
        assert_eq!(loaded.organization(), "Example Corp");
        assert_eq!(
            loaded.max_permission_mode(),
            Some(crate::types::PermissionMode::AcceptEdits)
        );
        assert_eq!(std::fs::read_to_string(&cache).unwrap(), token);
        handle.join().unwrap();

        // With the URL gone, the saved copy keeps the same policy applied.
        let loaded = crate::policy::load_installed_from(&pointer_path, Some(&cache)).unwrap();
        assert_eq!(loaded.source, url);
        assert_eq!(loaded.fingerprint, sha256_hex(token.as_bytes()));
        assert_eq!(loaded.locked_bool("notificationsBell"), Some(true));

        // A required pointer with no usable copy refuses; an optional one applies the pointer.
        std::fs::remove_file(&cache).unwrap();
        let error = crate::policy::load_installed_from(&pointer_path, Some(&cache)).unwrap_err();
        assert!(
            format!("{error:#}").contains("no usable earlier copy is saved"),
            "{error:#}"
        );

        write_pointer(&url, Some(false));
        let loaded = crate::policy::load_installed_from(&pointer_path, Some(&cache)).unwrap();
        assert_eq!(loaded.max_permission_mode(), None);
        assert!(loaded.within_cap(crate::types::PermissionMode::BypassPermissions));
        assert_eq!(loaded.policy.settings, None);
        assert_eq!(loaded.policy.limits, None);
        // An optional pointer that cannot be reached is still an error for a draft check.
        assert!(crate::policy::load_from(&pointer_path).is_err());
    }

    #[test]
    fn a_saved_token_is_written_atomically_and_can_be_replaced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("nested").join(CACHE_FILE_NAME);
        save_cached_token(&path, "first").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        save_cached_token(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let leftovers = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn policy_with_settings_and_limits_round_trips_through_a_signed_token() {
        let policy = strict();
        let token = sign_remote_policy(&policy, URL, admin_private().as_bytes()).unwrap();
        let verified = verify_remote_policy(&token, URL, &[admin_public().to_string()]).unwrap();
        assert_eq!(
            verified.settings.as_ref().unwrap()["notificationsBell"]
                .value
                .as_bool(),
            Some(true)
        );
        let limits = verified.limits.as_ref().unwrap();
        assert_eq!(limits.max_permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(limits.allow_remote, Some(false));
        assert!(verified.remote.is_none());
    }

    #[test]
    fn a_download_past_one_deadline_gives_up_even_when_the_server_trickles() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let _server = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request);
            let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n";
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            // One byte at a time for well past the deadline. A per-read timeout
            // alone would let this trickle run for many seconds.
            for _ in 0..20 {
                if stream.write_all(b"x").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        let url = format!("http://{address}/baton.jwt");
        let started = std::time::Instant::now();
        let error = fetch_remote_policy_within(&url, Duration::from_millis(120))
            .unwrap_err()
            .to_string();
        let elapsed = started.elapsed();
        assert!(error.contains("did not finish within"), "{error}");
        assert!(
            elapsed < Duration::from_secs(1),
            "the download outlived its deadline: {elapsed:?}"
        );
    }

    #[test]
    fn concurrent_cache_writes_leave_one_complete_token_and_no_temporary_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(CACHE_FILE_NAME);
        let mut tokens = Vec::new();
        for thread in 0..8 {
            for round in 0..40 {
                let width = (thread * 31 + round * 7) % 400;
                tokens.push(format!("token-{thread}-{round}-{}", "x".repeat(width)));
            }
        }
        let tokens = std::sync::Arc::new(tokens);
        let handles = (0..8)
            .map(|thread| {
                let path = path.clone();
                let tokens = tokens.clone();
                thread::spawn(move || {
                    for round in 0..40 {
                        let index = thread * 40 + round;
                        save_cached_token(&path, &tokens[index]).unwrap();
                    }
                })
            })
            .collect::<Vec<_>>();
        for handle in handles {
            handle.join().unwrap();
        }
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            tokens.contains(&saved),
            "the cache holds a mixed token of {} bytes",
            saved.len()
        );
        let leftovers = std::fs::read_dir(root.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn an_unchanged_remote_pointer_is_not_downloaded_on_every_load() {
        let root = tempfile::tempdir().unwrap();
        let pointer_path = root.path().join("policy.json");
        let cache = root.path().join(CACHE_FILE_NAME);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("http://{address}/baton.jwt");
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        let document = json!({
            "schemaVersion": 1,
            "organization": "Example Corp",
            "remote": { "url": url, "publicKeys": [admin_public()] },
        });
        std::fs::write(&pointer_path, document.to_string()).unwrap();

        let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = {
            let connections = connections.clone();
            let stop = stop.clone();
            let token = token.clone();
            thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            connections.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let mut request = [0u8; 2048];
                            let _ = stream.read(&mut request);
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                token.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(token.as_bytes());
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            })
        };

        let first = crate::policy::load_installed_from(&pointer_path, Some(&cache)).unwrap();
        let second = crate::policy::load_installed_from(&pointer_path, Some(&cache)).unwrap();
        assert_eq!(first.organization(), "Example Corp");
        assert_eq!(second.fingerprint, first.fingerprint);
        assert_eq!(
            connections.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "an unchanged pointer must not download again"
        );
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn an_async_load_resolves_a_remote_pointer_off_the_async_worker() {
        let root = tempfile::tempdir().unwrap();
        let pointer_path = root.path().join("policy.json");
        let cache = root.path().join(CACHE_FILE_NAME);

        let server = Server::new();
        let url = server.url.clone();
        let token = sign_remote_policy(&strict(), &url, admin_private().as_bytes()).unwrap();
        let document = json!({
            "schemaVersion": 1,
            "organization": "Example Corp",
            "remote": { "url": url, "publicKeys": [admin_public()] },
        });
        std::fs::write(&pointer_path, document.to_string()).unwrap();
        let handle = server.serve(vec![(200, token.as_bytes().to_vec())]);

        let missing_platform = root.path().join("no-platform-policy.json");
        let loaded =
            crate::policy::load_with_async(missing_platform, Some(pointer_path), Some(cache))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(loaded.organization(), "Example Corp");
        assert_eq!(loaded.source, url);
        handle.join().unwrap();
    }
}
