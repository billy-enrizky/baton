//! Local-network remote access bridge.
//!
//! A user explicitly turns remote access on from the local extension or TUI.
//! The running host then binds one LAN HTTP listener for pairing and for the
//! existing newline-JSON command protocol. Pairing is a one-time 8-character
//! code delivered only in a QR payload; the bridge stores its SHA-256 while
//! pending, enforces a five-minute TTL, and exchanges it for an ordinary
//! revocable grant with `read`, `operate`, and `approve` scopes.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::grants::{GrantRequest, Scope};
use crate::pty_host::PtyRegistry;
use crate::serve::EnginePool;
use crate::store::{BatonStore, GrantSummary};

pub const DEFAULT_REMOTE_PORT: u16 = 7788;
pub const PAIRING_CODE_TTL: Duration = Duration::from_secs(300);
pub const PAIR_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(600);
pub const PAIR_RATE_LIMIT_MAX: usize = 5;
pub const MOBILE_LABEL_PREFIX: &str = "mobile: ";
pub const EVENTS_DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);
pub const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
pub const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
pub const MAX_HTTP_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_CONCURRENT_CONNECTIONS: usize = 32;
const PAIRING_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const PAIRING_CODE_LENGTH: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
struct SavedRemote {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    preferred_port: Option<u16>,
    #[serde(default)]
    bind: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingCode {
    hash: [u8; 32],
    expires_at: Instant,
    expires_at_iso: String,
}

struct RemoteState {
    enabled: bool,
    bind: String,
    port: Option<u16>,
    urls: Vec<String>,
    pending: Option<PendingCode>,
    shutdown: Option<Arc<AtomicBool>>,
    last_seen: HashMap<String, String>,
    attempts: HashMap<IpAddr, Vec<Instant>>,
}

struct RemoteShared {
    store: Arc<Mutex<BatonStore>>,
    home: PathBuf,
    engine: Option<EnginePool>,
    pty: PtyRegistry,
    state: Mutex<RemoteState>,
}

impl RemoteShared {
    fn note_seen(&self, grant_id: &str) {
        self.state
            .lock()
            .unwrap()
            .last_seen
            .insert(grant_id.to_string(), crate::store::now_iso());
    }

    pub fn verify_grant(&self, grant_id: &str, secret: &str) -> Result<GrantSummary, PairError> {
        let store = self.store.lock().unwrap();
        crate::grants::verify(&store, grant_id, secret).map_err(|error| {
            if let Some(refusal) = error.downcast_ref::<crate::grants::GrantRefusal>() {
                PairError::Refused(refusal.code(), refusal.to_string())
            } else {
                PairError::Internal(error.to_string())
            }
        })
    }

    pub fn pair(&self, peer: IpAddr, code: &str, device: &str) -> Result<PairOutcome, PairError> {
        let Some(normalized) = normalize_pair_code(code) else {
            self.record_attempt(peer)?;
            return Err(PairError::BadCode);
        };
        let device = sanitize_device(device);
        let digest = Sha256::digest(normalized.as_bytes());
        let mut digest_bytes = [0u8; 32];
        digest_bytes.copy_from_slice(&digest);
        let now = Instant::now();
        {
            let mut state = self.state.lock().unwrap();
            if !state.enabled {
                return Err(PairError::Disabled);
            }
            {
                let attempts = state.attempts.entry(peer).or_default();
                attempts.retain(|attempt| now.duration_since(*attempt) < PAIR_RATE_LIMIT_WINDOW);
                if attempts.len() >= PAIR_RATE_LIMIT_MAX {
                    return Err(PairError::TooManyAttempts);
                }
            }
            enum Decision {
                Bad,
                Expired,
                Matched,
            }
            let decision = match state.pending.as_ref() {
                None => Decision::Bad,
                Some(pending) if now >= pending.expires_at => Decision::Expired,
                Some(pending) if !constant_time_eq(&pending.hash, &digest_bytes) => Decision::Bad,
                Some(_) => Decision::Matched,
            };
            match decision {
                Decision::Bad => {
                    state.attempts.entry(peer).or_default().push(now);
                    return Err(PairError::BadCode);
                }
                Decision::Expired => {
                    state.pending = None;
                    state.attempts.entry(peer).or_default().push(now);
                    return Err(PairError::Expired);
                }
                // Consume the code before minting so two concurrent requests
                // cannot both exchange the same code.
                Decision::Matched => {
                    state.pending = None;
                    state.attempts.remove(&peer);
                }
            }
        }
        let request = GrantRequest {
            label: Some(format!("{MOBILE_LABEL_PREFIX}{device}")),
            ..GrantRequest::new(vec![Scope::Read, Scope::Operate, Scope::Approve])
        };
        let environment =
            crate::claim::installation_id(&self.home).unwrap_or_else(|| "unclaimed".to_string());
        let store = self.store.lock().unwrap();
        let minted = crate::grants::mint(&store, &self.home, &request)
            .map_err(|error| PairError::Internal(error.to_string()))?;
        let audit = crate::audit::event(
            crate::audit::REMOTE_ACTOR,
            &environment,
            Some(&minted.summary.grant_id),
            None,
            crate::audit::AuditAction::RemotePair,
            &json!({
                "grant_id": minted.summary.grant_id,
                "device": device,
                "scopes": minted.summary.scopes,
                "expires_at": minted.summary.expires_at,
            }),
        )
        .map_err(|error| PairError::Internal(error.to_string()))?;
        if let Err(error) = store.append_audit_event(&audit) {
            return Err(PairError::Internal(error.to_string()));
        }
        Ok(PairOutcome {
            grant_id: minted.summary.grant_id.clone(),
            secret: minted.secret,
            device,
            expires_at: minted.summary.expires_at,
        })
    }

    fn record_attempt(&self, peer: IpAddr) -> Result<(), PairError> {
        let mut state = self.state.lock().unwrap();
        if !state.enabled {
            return Err(PairError::Disabled);
        }
        let now = Instant::now();
        let attempts = state.attempts.entry(peer).or_default();
        attempts.retain(|attempt| now.duration_since(*attempt) < PAIR_RATE_LIMIT_WINDOW);
        if attempts.len() >= PAIR_RATE_LIMIT_MAX {
            return Err(PairError::TooManyAttempts);
        }
        attempts.push(now);
        Ok(())
    }
}

/// A cheap cloneable handle to the host's LAN bridge. The same handle is used
/// by socket commands, the TUI local-host client, and the HTTP listener.
#[derive(Clone)]
pub struct RemoteHub {
    shared: Arc<RemoteShared>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairOutcome {
    pub grant_id: String,
    pub secret: String,
    pub device: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    Disabled,
    TooManyAttempts,
    BadCode,
    Expired,
    Refused(&'static str, String),
    Internal(String),
}

impl PairError {
    pub fn code(&self) -> &'static str {
        match self {
            PairError::Disabled => "remote_disabled",
            PairError::TooManyAttempts => "too_many_attempts",
            PairError::BadCode => "bad_code",
            PairError::Expired => "code_expired",
            PairError::Refused(code, _) => code,
            PairError::Internal(_) => "internal",
        }
    }

    pub fn message(&self) -> String {
        match self {
            PairError::Disabled => "Remote access is off. Turn it on on your computer.".to_string(),
            PairError::TooManyAttempts => {
                "Too many tries. Wait a few minutes and try again.".to_string()
            }
            PairError::BadCode => {
                "That code does not match. Show a new code on your computer.".to_string()
            }
            PairError::Expired => {
                "That code has expired. Show a new code on your computer.".to_string()
            }
            PairError::Refused(_, message) => message.clone(),
            PairError::Internal(message) => message.clone(),
        }
    }

    pub fn http_status(&self) -> &'static str {
        match self {
            PairError::Disabled => "403 Forbidden",
            PairError::TooManyAttempts => "429 Too Many Requests",
            PairError::BadCode | PairError::Expired | PairError::Refused(_, _) => {
                "401 Unauthorized"
            }
            PairError::Internal(_) => "500 Internal Server Error",
        }
    }
}

impl RemoteHub {
    /// Exchanges a one-time pairing code for a mobile grant. The HTTP bridge
    /// calls `RemoteShared::pair` directly; local commands and tests use this.
    pub fn pair(&self, peer: IpAddr, code: &str, device: &str) -> Result<PairOutcome, PairError> {
        self.shared.pair(peer, code, device)
    }

    /// Verifies a device credential and returns its grant summary.
    pub fn verify_grant(&self, grant_id: &str, secret: &str) -> Result<GrantSummary, PairError> {
        self.shared.verify_grant(grant_id, secret)
    }

    pub fn new(
        store: Arc<Mutex<BatonStore>>,
        home: PathBuf,
        engine: Option<EnginePool>,
        pty: PtyRegistry,
    ) -> RemoteHub {
        RemoteHub {
            shared: Arc::new(RemoteShared {
                store,
                home,
                engine,
                pty,
                state: Mutex::new(RemoteState {
                    enabled: false,
                    bind: "0.0.0.0".to_string(),
                    port: None,
                    urls: Vec::new(),
                    pending: None,
                    shutdown: None,
                    last_seen: HashMap::new(),
                    attempts: HashMap::new(),
                }),
            }),
        }
    }

    /// Restarts a bridge that was enabled before the host stopped.
    pub fn restore(&self) {
        let saved = read_saved(&self.shared.home).unwrap_or_default();
        if !saved.enabled {
            return;
        }
        if let Err(error) = self.enable(None, None) {
            eprintln!("baton: remote access could not restart: {error}");
        }
    }

    /// Stops listener threads without changing the saved on/off preference.
    pub fn shutdown(&self) {
        let mut state = self.shared.state.lock().unwrap();
        if let Some(flag) = state.shutdown.take() {
            flag.store(true, Ordering::SeqCst);
        }
        state.enabled = false;
        state.pending = None;
        state.port = None;
        state.urls.clear();
    }

    pub fn enabled(&self) -> bool {
        self.shared.state.lock().unwrap().enabled
    }

    pub fn last_seen(&self, grant_id: &str) -> Option<String> {
        self.shared
            .state
            .lock()
            .unwrap()
            .last_seen
            .get(grant_id)
            .cloned()
    }

    pub fn note_seen(&self, grant_id: &str) {
        self.shared.note_seen(grant_id);
    }

    pub fn forget_seen(&self, grant_id: &str) {
        self.shared.state.lock().unwrap().last_seen.remove(grant_id);
    }

    pub fn enable(&self, bind: Option<&str>, port: Option<u16>) -> Result<Value> {
        let saved = read_saved(&self.shared.home).unwrap_or_default();
        let bind_text = bind
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var("BATON_REMOTE_BIND")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| saved.bind.clone())
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let bind_ip: IpAddr = bind_text
            .parse()
            .with_context(|| format!("bind must be an IP address, not {bind_text}"))?;
        let requested_port = port
            .or_else(|| {
                std::env::var("BATON_REMOTE_PORT")
                    .ok()
                    .and_then(|value| value.trim().parse::<u16>().ok())
            })
            .or(saved.preferred_port)
            .unwrap_or(DEFAULT_REMOTE_PORT);
        let (listener, actual_port) = bind_listener(bind_ip, requested_port)?;
        let urls = urls_for_bind(bind_ip, actual_port);
        write_saved(
            &self.shared.home,
            &SavedRemote {
                enabled: true,
                preferred_port: Some(actual_port),
                bind: Some(bind_text.clone()),
            },
        )?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let shared = self.shared.clone();
        let thread_shutdown = shutdown.clone();
        std::thread::Builder::new()
            .name("baton-remote".to_string())
            .spawn(move || remote_accept_loop(listener, shared, thread_shutdown))
            .context("start the remote access listener")?;
        let mut state = self.shared.state.lock().unwrap();
        if let Some(old) = state.shutdown.take() {
            old.store(true, Ordering::SeqCst);
        }
        state.enabled = true;
        state.bind = bind_text;
        state.port = Some(actual_port);
        state.urls = urls;
        state.shutdown = Some(shutdown);
        let (code, expires_at, payload) = match issue_code_locked(&mut state) {
            Some(issued) => issued,
            None => return Err(anyhow::anyhow!("remote access did not stay enabled")),
        };
        drop(state);
        let mut value = self.status_without_devices();
        value["code"] = json!(code);
        value["code_expires_at"] = json!(expires_at);
        value["pairing_url"] = json!(payload);
        Ok(value)
    }

    pub fn disable(&self) -> Result<Value> {
        let mut state = self.shared.state.lock().unwrap();
        if let Some(flag) = state.shutdown.take() {
            flag.store(true, Ordering::SeqCst);
        }
        state.enabled = false;
        state.pending = None;
        state.port = None;
        state.urls.clear();
        drop(state);
        write_saved(&self.shared.home, &SavedRemote::default())?;
        Ok(self.status_without_devices())
    }

    pub fn status_without_devices(&self) -> Value {
        let state = self.shared.state.lock().unwrap();
        json!({
            "enabled": state.enabled,
            "bind": state.bind,
            "port": state.port,
            "urls": state.urls,
            "host": host_name(),
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": crate::serve::PROTOCOL_VERSION,
            "commit": crate::version::COMMIT,
            "code_expires_at": state.pending.as_ref().map(|pending| pending.expires_at_iso.clone()),
            "pairing_url": Value::Null,
            "code": Value::Null,
        })
    }

    pub fn issue_pair_code(&self) -> Result<Value> {
        let mut state = self.shared.state.lock().unwrap();
        let Some((code, expires_at, payload)) = issue_code_locked(&mut state) else {
            return Err(anyhow::anyhow!(
                "Remote access is off. Turn it on before showing a pairing code."
            ));
        };
        let mut value = self.status_without_devices_locked(&state);
        value["code"] = json!(code);
        value["code_expires_at"] = json!(expires_at);
        value["pairing_url"] = json!(payload);
        Ok(value)
    }

    fn status_without_devices_locked(&self, state: &RemoteState) -> Value {
        json!({
            "enabled": state.enabled,
            "bind": state.bind,
            "port": state.port,
            "urls": state.urls,
            "host": host_name(),
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": crate::serve::PROTOCOL_VERSION,
            "commit": crate::version::COMMIT,
            "code_expires_at": state.pending.as_ref().map(|pending| pending.expires_at_iso.clone()),
            "pairing_url": Value::Null,
            "code": Value::Null,
        })
    }

    /// Mobile-labelled grants, newest first, with last-used time when known.
    pub fn devices(&self, store: &BatonStore) -> Vec<Value> {
        let mut audit_seen: HashMap<String, String> = HashMap::new();
        if let Ok(events) = store.list_audit_events(2000) {
            for event in events {
                audit_seen.entry(event.actor).or_insert(event.created_at);
            }
        }
        let state = self.shared.state.lock().unwrap();
        let mut devices: Vec<Value> = store
            .list_grant_rows()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                if row.revoked_at.is_some() {
                    return None;
                }
                let label = row.label.clone()?;
                if !label.starts_with("mobile:") {
                    return None;
                }
                let summary = row.summary();
                let device = label
                    .strip_prefix("mobile:")
                    .unwrap_or(&label)
                    .trim()
                    .to_string();
                let last_seen = state
                    .last_seen
                    .get(&summary.grant_id)
                    .cloned()
                    .or_else(|| audit_seen.get(&summary.grant_id).cloned());
                Some(json!({
                    "id": summary.grant_id,
                    "device": device,
                    "label": label,
                    "state": crate::grants::state(&summary),
                    "scopes": summary.scopes,
                    "issued_at": summary.issued_at,
                    "expires_at": summary.expires_at,
                    "revoked_at": summary.revoked_at,
                    "last_seen_at": last_seen,
                }))
            })
            .collect();
        devices.reverse();
        devices
    }

    pub fn status_with_devices(&self, store: &BatonStore) -> Value {
        let mut value = self.status_without_devices();
        value["devices"] = json!(self.devices(store));
        value
    }

    pub fn pairing_with_devices(&self, store: &BatonStore) -> Result<Value> {
        let mut value = self.issue_pair_code()?;
        value["devices"] = json!(self.devices(store));
        Ok(value)
    }
}

/// The status payload when no bridge handle exists, such as a stdio host.
pub fn disabled_status(_store: &BatonStore) -> Value {
    json!({
        "enabled": false,
        "bind": "0.0.0.0",
        "port": Value::Null,
        "urls": Vec::<String>::new(),
        "host": host_name(),
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": crate::serve::PROTOCOL_VERSION,
        "commit": crate::version::COMMIT,
        "code_expires_at": Value::Null,
        "pairing_url": Value::Null,
        "code": Value::Null,
        "devices": Vec::<Value>::new(),
    })
}

fn issue_code_locked(state: &mut RemoteState) -> Option<(String, String, String)> {
    if !state.enabled {
        return None;
    }
    let code = new_pairing_code();
    let expires_at = Instant::now() + PAIRING_CODE_TTL;
    let expires_at_iso = (chrono::Utc::now()
        + chrono::Duration::from_std(PAIRING_CODE_TTL)
            .unwrap_or_else(|_| chrono::Duration::zero()))
    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let digest = Sha256::digest(code.as_bytes());
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&digest);
    state.pending = Some(PendingCode {
        hash,
        expires_at,
        expires_at_iso: expires_at_iso.clone(),
    });
    let url = state.urls.first().cloned().unwrap_or_else(|| {
        format!(
            "http://127.0.0.1:{}",
            state.port.unwrap_or(DEFAULT_REMOTE_PORT)
        )
    });
    Some((code.clone(), expires_at_iso, pairing_payload(&url, &code)))
}

fn new_pairing_code() -> String {
    let mut code = String::with_capacity(PAIRING_CODE_LENGTH);
    let mut pool: Vec<u8> = Vec::new();
    while code.len() < PAIRING_CODE_LENGTH {
        if pool.is_empty() {
            pool.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        }
        let byte = pool.remove(0);
        // 31 * 8 = 248; bytes at or above 248 would bias modulo.
        if (byte as usize) < 248 {
            code.push(PAIRING_ALPHABET[(byte as usize) % PAIRING_ALPHABET.len()] as char);
        }
    }
    code
}

pub fn normalize_pair_code(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_uppercase();
    if normalized.len() != PAIRING_CODE_LENGTH {
        return None;
    }
    if !normalized
        .bytes()
        .all(|byte| PAIRING_ALPHABET.contains(&byte))
    {
        return None;
    }
    Some(normalized)
}

fn constant_time_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

pub fn sanitize_device(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "Phone".to_string()
    } else {
        cleaned
    }
}

pub fn pairing_payload(url: &str, code: &str) -> String {
    format!(
        "baton://connect?url={}&code={}",
        percent_encode(url),
        percent_encode(code)
    )
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode_query_value(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16);
                let low = (bytes[index + 2] as char).to_digit(16);
                if let (Some(high), Some(low)) = (high, low) {
                    out.push((high * 16 + low) as u8);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        values.insert(decode_query_value(key), decode_query_value(value));
    }
    values
}

fn host_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "Baton host".to_string());
    let cleaned: String = name
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Baton host".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn saved_path(home: &Path) -> PathBuf {
    home.join("remote.json")
}

fn read_saved(home: &Path) -> Result<SavedRemote> {
    let path = saved_path(home);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            anyhow::bail!("{} is not a regular file", path.display());
        }
        Ok(metadata) if metadata.len() > 16 * 1024 => {
            anyhow::bail!("{} is too large", path.display());
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SavedRemote::default()),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    }
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))
}

fn write_saved(home: &Path, saved: &SavedRemote) -> Result<()> {
    crate::claim::create_private_dir(home)?;
    let path = saved_path(home);
    let temp = home.join(format!(
        ".remote.json.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .with_context(|| format!("write {}", temp.display()))?;
        file.write_all(serde_json::to_string_pretty(saved)?.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        #[cfg(windows)]
        {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
        }
        std::fs::rename(&temp, &path).with_context(|| format!("replace {}", path.display()))?;
        #[cfg(unix)]
        {
            let _ = std::fs::File::open(home).and_then(|directory| directory.sync_all());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn bind_listener(bind_ip: IpAddr, requested_port: u16) -> Result<(TcpListener, u16)> {
    let listener = match TcpListener::bind(SocketAddr::new(bind_ip, requested_port)) {
        Ok(listener) => listener,
        Err(error) if requested_port != 0 && error.kind() == io::ErrorKind::AddrInUse => {
            TcpListener::bind(SocketAddr::new(bind_ip, 0))
                .with_context(|| format!("bind {bind_ip}: an ephemeral port"))?
        }
        Err(error) => {
            return Err(error).with_context(|| format!("bind {bind_ip}:{requested_port}"))
        }
    };
    let port =
        first_port(&listener).ok_or_else(|| anyhow::anyhow!("listener has no local port"))?;
    listener.set_nonblocking(true)?;
    Ok((listener, port))
}

fn first_port(listener: &TcpListener) -> Option<u16> {
    listener.local_addr().ok().map(|address| address.port())
}

fn urls_for_bind(bind_ip: IpAddr, port: u16) -> Vec<String> {
    if bind_ip.is_unspecified() {
        let discovered = discover_lan_ipv4s();
        if discovered.is_empty() {
            return vec![format!("http://127.0.0.1:{port}")];
        }
        return discovered
            .into_iter()
            .map(|ip| format!("http://{ip}:{port}"))
            .collect();
    }
    vec![format!("http://{}:{port}", host_for_url(bind_ip))]
}

fn host_for_url(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    }
}

/// Every non-loopback IPv4 address this host can offer for scanning. A local
/// route probe covers Windows and VPN interfaces; Unix also enumerates every
/// interface. The result is deterministic even when interfaces change order.
pub fn discover_lan_ipv4s() -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    #[cfg(unix)]
    {
        ips.extend(interface_ipv4s());
    }
    if let Some(route) = route_probe_ipv4() {
        ips.push(route);
    }
    if ips.is_empty() {
        if let Ok(host) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
            if let Ok(addresses) = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 0u16))
            {
                for address in addresses {
                    if let IpAddr::V4(ip) = address.ip() {
                        ips.push(ip);
                    }
                }
            }
        }
    }
    normalize_lan_ipv4s(ips, route_probe_ipv4())
}

fn normalize_lan_ipv4s(candidates: Vec<Ipv4Addr>, route: Option<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = candidates
        .into_iter()
        .filter(|ip| {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_link_local()
                && !ip.is_broadcast()
                && !ip.is_multicast()
        })
        .collect();
    if let Some(route) = route {
        if !route.is_loopback()
            && !route.is_unspecified()
            && !route.is_link_local()
            && !route.is_broadcast()
            && !route.is_multicast()
            && !ips.contains(&route)
        {
            ips.push(route);
        }
    }
    ips.sort_by_key(|ip| (!ip.is_private(), u32::from(*ip)));
    ips.dedup();
    ips
}

#[cfg(unix)]
fn interface_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut interfaces: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs initializes a linked list that is freed below with
    // the same pointer; each ifa_addr is checked for null and family first.
    unsafe {
        if libc::getifaddrs(&mut interfaces) != 0 {
            return out;
        }
        let mut cursor = interfaces;
        while !cursor.is_null() {
            let interface = &*cursor;
            if !interface.ifa_addr.is_null()
                && (*interface.ifa_addr).sa_family as i32 == libc::AF_INET
                && interface.ifa_flags & (libc::IFF_UP as u32) != 0
                && interface.ifa_flags & (libc::IFF_LOOPBACK as u32) == 0
            {
                let address = &*(interface.ifa_addr as *const libc::sockaddr_in);
                out.push(Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes()));
            }
            cursor = interface.ifa_next;
        }
        libc::freeifaddrs(interfaces);
    }
    out
}

fn route_probe_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    for target in [
        "192.0.2.1:9",
        "10.255.255.255:9",
        "172.16.0.1:9",
        "8.8.8.8:53",
    ] {
        if socket.connect(target).is_err() {
            continue;
        }
        if let Ok(SocketAddr::V4(local)) = socket.local_addr() {
            if !local.ip().is_loopback() && !local.ip().is_unspecified() {
                return Some(*local.ip());
            }
        }
    }
    None
}

fn remote_accept_loop(listener: TcpListener, shared: Arc<RemoteShared>, shutdown: Arc<AtomicBool>) {
    let active = Arc::new(AtomicUsize::new(0));
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, address)) => {
                if active.load(Ordering::SeqCst) >= MAX_CONCURRENT_CONNECTIONS {
                    let _ = write_json(
                        &mut stream.try_clone().unwrap_or(stream),
                        "503 Service Unavailable",
                        &json!({"ok": false, "error": {"code": "busy", "message": "The host is busy. Try again."}}),
                    );
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let shared = shared.clone();
                let active = active.clone();
                std::thread::spawn(move || {
                    let guard = ActiveGuard(active);
                    let _ = serve_client(stream, address.ip(), shared);
                    drop(guard);
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(_) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    target: String,
    authorization: Option<String>,
    content_length: Option<usize>,
    expect_continue: bool,
}

enum ReadRequestError {
    TooLarge,
    Bad(&'static str),
    Io(io::Error),
}

fn serve_client(mut stream: TcpStream, peer: IpAddr, shared: Arc<RemoteShared>) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(35)));
    let reader_stream = stream.try_clone()?;
    let mut reader = BufReader::new(reader_stream);
    let request = match read_request(&mut reader) {
        Ok(Some(request)) => request,
        Ok(None) => return Ok(()),
        Err(ReadRequestError::TooLarge) => {
            return write_json(
                &mut stream,
                "431 Request Header Fields Too Large",
                &json!({"ok": false, "error": {"code": "headers_too_large", "message": "Request is too large."}}),
            );
        }
        Err(ReadRequestError::Bad(message)) => {
            return write_json(
                &mut stream,
                "400 Bad Request",
                &json!({"ok": false, "error": {"code": "bad_request", "message": message}}),
            );
        }
        Err(ReadRequestError::Io(error)) => return Err(error),
    };
    if request.method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", b"")?;
        return Ok(());
    }
    let (path, query) = request
        .target
        .split_once('?')
        .map(|(path, query)| (path, parse_query(query)))
        .unwrap_or((request.target.as_str(), HashMap::new()));
    match (request.method.as_str(), path) {
        ("GET", "/v1/ping") => {
            let body = json!({
                "app": "baton",
                "host": host_name(),
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": crate::serve::PROTOCOL_VERSION,
                "commit": crate::version::COMMIT,
                "paired": false,
            });
            write_json(&mut stream, "200 OK", &body)
        }
        ("POST", "/v1/pair") => {
            let Some(body) = read_json_body(&mut reader, &mut stream, &request)? else {
                return Ok(());
            };
            let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
            let device = body
                .get("device")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match shared.pair(peer, code, device) {
                Ok(outcome) => write_json(
                    &mut stream,
                    "200 OK",
                    &json!({
                        "ok": true,
                        "grantId": outcome.grant_id,
                        "secret": outcome.secret,
                        "device": outcome.device,
                        "host": host_name(),
                        "version": env!("CARGO_PKG_VERSION"),
                        "protocol": crate::serve::PROTOCOL_VERSION,
                        "expiresAt": outcome.expires_at,
                    }),
                ),
                Err(error) => write_json(
                    &mut stream,
                    error.http_status(),
                    &json!({"ok": false, "error": {"code": error.code(), "message": error.message()}}),
                ),
            }
        }
        ("POST", "/v1/rpc") => {
            let Some(body) = read_json_body(&mut reader, &mut stream, &request)? else {
                return Ok(());
            };
            let mut envelope = match body {
                Value::Object(object) => Value::Object(object),
                _ => {
                    return write_json(
                        &mut stream,
                        "400 Bad Request",
                        &json!({"ok": false, "error": {"code": "bad_request", "message": "Body must be a JSON object."}}),
                    );
                }
            };
            let credential = request
                .authorization
                .as_deref()
                .and_then(bearer_credential)
                .or_else(|| body_credential(&envelope));
            let Some((grant_id, secret)) = credential else {
                return write_json(
                    &mut stream,
                    "401 Unauthorized",
                    &crate::serve::error_response(
                        Value::Null,
                        "unauthenticated",
                        "Pair a device first.",
                    ),
                );
            };
            let command = envelope["command"].as_str().unwrap_or_default().to_string();
            if remote_command_blocked(&command) {
                return write_json(
                    &mut stream,
                    "403 Forbidden",
                    &crate::serve::error_response(
                        envelope["id"].clone(),
                        "not_permitted",
                        "That command is only available on this computer.",
                    ),
                );
            }
            if envelope.get("v").is_none() {
                envelope["v"] = json!(crate::serve::PROTOCOL_VERSION);
            }
            if envelope.get("kind").is_none() {
                envelope["kind"] = json!("request");
            }
            envelope["grant_id"] = json!(grant_id);
            envelope["secret"] = json!(secret);
            let line = envelope.to_string();
            let response = crate::serve::remote_dispatch_rpc(
                &shared.store,
                &shared.home,
                &line,
                shared.engine.as_ref(),
                &shared.pty,
            );
            let auth_refusal = matches!(
                response["error"]["code"].as_str(),
                Some("unauthenticated" | "not_found" | "revoked" | "expired" | "bad_secret")
            );
            if !auth_refusal {
                shared.note_seen(&grant_id);
            }
            let payload = if serialized_len(&response) > MAX_HTTP_RESPONSE_BYTES {
                crate::serve::error_response(
                    response["id"].clone(),
                    "response_too_large",
                    "The response is larger than 1 MB.",
                )
            } else {
                response
            };
            write_json(
                &mut stream,
                if auth_refusal {
                    "401 Unauthorized"
                } else {
                    "200 OK"
                },
                &payload,
            )
        }
        ("GET", "/v1/events") => {
            let Some((grant_id, secret)) =
                request.authorization.as_deref().and_then(bearer_credential)
            else {
                return write_json(
                    &mut stream,
                    "401 Unauthorized",
                    &json!({"ok": false, "error": {"code": "unauthenticated", "message": "Pair a device first."}}),
                );
            };
            let grant = match shared.verify_grant(&grant_id, &secret) {
                Ok(grant) => grant,
                Err(error) => {
                    return write_json(
                        &mut stream,
                        "401 Unauthorized",
                        &json!({"ok": false, "error": {"code": error.code(), "message": error.message()}}),
                    );
                }
            };
            if !grant.scopes.iter().any(|scope| scope == "read") {
                return write_json(
                    &mut stream,
                    "403 Forbidden",
                    &json!({"ok": false, "error": {"code": "not_permitted", "message": "This device cannot read this host."}}),
                );
            }
            let timeout_ms = query
                .get("timeout_ms")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(EVENTS_DEFAULT_TIMEOUT.as_millis() as u64)
                .min(EVENTS_DEFAULT_TIMEOUT.as_millis() as u64);
            let thread = query
                .get("thread")
                .map(String::as_str)
                .filter(|thread| !thread.is_empty());
            let after = query
                .get("after")
                .map(String::as_str)
                .filter(|after| !after.is_empty());
            shared.note_seen(&grant_id);
            let body = crate::serve::remote_events_poll(
                &shared.store,
                shared.engine.as_ref(),
                &grant,
                thread,
                after,
                Duration::from_millis(timeout_ms),
            );
            if serialized_len(&body) > MAX_HTTP_RESPONSE_BYTES {
                return write_json(
                    &mut stream,
                    "200 OK",
                    &json!({"ok": false, "error": {"code": "response_too_large", "message": "The response is larger than 1 MB."}}),
                );
            }
            write_json(&mut stream, "200 OK", &body)
        }
        (_, _) => write_json(
            &mut stream,
            "404 Not Found",
            &json!({"ok": false, "error": {"code": "not_found", "message": "Not found."}}),
        ),
    }
}

fn remote_command_blocked(command: &str) -> bool {
    matches!(
        command,
        "native-bootstrap"
            | "grant-revoke"
            | "remote-enable"
            | "remote-disable"
            | "remote-pair-code"
            | "remote-revoke"
    ) || command.starts_with("remote-")
}

fn bearer_credential(header: &str) -> Option<(String, String)> {
    let trimmed = header.trim();
    let token = trimmed
        .strip_prefix("Bearer ")
        .or_else(|| trimmed.strip_prefix("bearer "))?
        .trim();
    let (grant_id, secret) = token.split_once(':')?;
    if !crate::grants::valid_grant_id(grant_id) || secret.is_empty() {
        return None;
    }
    Some((grant_id.to_string(), secret.to_string()))
}

fn body_credential(value: &Value) -> Option<(String, String)> {
    let grant_id = value
        .get("grant_id")
        .or_else(|| value.get("grantId"))
        .and_then(Value::as_str)?;
    let secret = value.get("secret").and_then(Value::as_str)?;
    if !crate::grants::valid_grant_id(grant_id) || secret.is_empty() {
        return None;
    }
    Some((grant_id.to_string(), secret.to_string()))
}

fn serialized_len(value: &Value) -> usize {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
}

fn read_json_body(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    request: &HttpRequest,
) -> io::Result<Option<Value>> {
    let Some(length) = request.content_length else {
        write_json(
            writer,
            "411 Length Required",
            &json!({"ok": false, "error": {"code": "length_required", "message": "Content-Length is required."}}),
        )?;
        return Ok(None);
    };
    if length > MAX_HTTP_BODY_BYTES {
        write_json(
            writer,
            "413 Payload Too Large",
            &json!({"ok": false, "error": {"code": "body_too_large", "message": "The request body is larger than 1 MB."}}),
        )?;
        return Ok(None);
    }
    if request.expect_continue {
        writer.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        writer.flush()?;
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    match serde_json::from_slice::<Value>(&body) {
        Ok(value) => Ok(Some(value)),
        Err(_) => {
            write_json(
                writer,
                "400 Bad Request",
                &json!({"ok": false, "error": {"code": "bad_json", "message": "The request body is not valid JSON."}}),
            )?;
            Ok(None)
        }
    }
}

fn read_request(
    reader: &mut BufReader<TcpStream>,
) -> Result<Option<HttpRequest>, ReadRequestError> {
    let Some(request_line) = read_line_limited(reader, MAX_REQUEST_LINE_BYTES)? else {
        return Ok(None);
    };
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(ReadRequestError::Bad("Missing HTTP method."))?;
    let target = parts
        .next()
        .ok_or(ReadRequestError::Bad("Missing request target."))?;
    let version = parts
        .next()
        .ok_or(ReadRequestError::Bad("Missing HTTP version."))?;
    if !version.starts_with("HTTP/1.") {
        return Err(ReadRequestError::Bad("Only HTTP/1.1 is supported."));
    }
    let mut authorization = None;
    let mut content_length = None;
    let mut expect_continue = false;
    let mut header_bytes = 0usize;
    loop {
        let line = read_line_limited(reader, MAX_HTTP_HEADER_BYTES)?
            .ok_or(ReadRequestError::Bad("Request ended in headers."))?;
        header_bytes += line.len() + 2;
        if header_bytes > MAX_HTTP_HEADER_BYTES {
            return Err(ReadRequestError::TooLarge);
        }
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(ReadRequestError::Bad("Malformed HTTP header."));
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "authorization" => authorization = Some(value.trim().to_string()),
            "content-length" => {
                let length = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| ReadRequestError::Bad("Content-Length must be a number."))?;
                content_length = Some(length);
            }
            "expect" => {
                expect_continue = value.trim().eq_ignore_ascii_case("100-continue");
            }
            _ => {}
        }
    }
    Ok(Some(HttpRequest {
        method: method.to_string(),
        target: target.to_string(),
        authorization,
        content_length,
        expect_continue,
    }))
}

fn read_line_limited(
    reader: &mut BufReader<TcpStream>,
    limit: usize,
) -> Result<Option<String>, ReadRequestError> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().map_err(ReadRequestError::Io)?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Err(ReadRequestError::Bad("Unexpected end of request."));
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            if line.len() + position + 1 > limit {
                return Err(ReadRequestError::TooLarge);
            }
            line.extend_from_slice(&available[..=position]);
            reader.consume(position + 1);
            break;
        }
        if line.len() + available.len() > limit {
            return Err(ReadRequestError::TooLarge);
        }
        let consumed = available.len();
        line.extend_from_slice(available);
        reader.consume(consumed);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| ReadRequestError::Bad("HTTP request is not UTF-8."))
}

fn write_json(stream: &mut TcpStream, status: &str, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_response(stream, status, &body)
}

fn write_response(stream: &mut TcpStream, status: &str, body: &[u8]) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// Calls one `remote-*` command on the local host for the TUI. The TUI runs as
/// the same user as the host, so it uses a private local-control grant cached
/// under `~/.baton/remote-tui/credentials.json`, bootstrapped through the
/// local socket on first use. The LAN bridge rejects `native-bootstrap`.
pub fn local_host_rpc(home: &Path, command: &str, args: Value, timeout: Duration) -> Result<Value> {
    let path = tui_credentials_path(home);
    let cached = read_tui_credentials(&path);
    if let Some(credential) = cached {
        let value = send_credentialed_line(home, &credential, command, args.clone(), timeout)?;
        if value["ok"].as_bool() == Some(true) || !is_credential_refusal(&value) {
            return Ok(value);
        }
    }
    let credential = bootstrap_local_credential(home, timeout)?;
    write_tui_credentials(&path, &credential)?;
    send_credentialed_line(home, &credential, command, args, timeout)
}

fn tui_credentials_path(home: &Path) -> PathBuf {
    home.join("remote-tui").join("credentials.json")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct LocalCredential {
    grant_id: String,
    secret: String,
}

fn read_tui_credentials(path: &Path) -> Option<LocalCredential> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 4096 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let credential: LocalCredential = serde_json::from_slice(&bytes).ok()?;
    crate::grants::valid_grant_id(&credential.grant_id).then_some(credential)
}

fn write_tui_credentials(path: &Path, credential: &LocalCredential) -> Result<()> {
    if let Some(parent) = path.parent() {
        crate::claim::create_private_dir(parent)?;
    }
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .with_context(|| format!("write {}", temp.display()))?;
        file.write_all(serde_json::to_string(credential)?.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(windows)]
        {
            if path.exists() {
                let _ = std::fs::remove_file(path);
            }
        }
        std::fs::rename(&temp, path).with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn is_credential_refusal(value: &Value) -> bool {
    matches!(
        value["error"]["code"].as_str(),
        Some(
            "unauthenticated"
                | "not_found"
                | "revoked"
                | "expired"
                | "bad_secret"
                | "not_permitted"
        )
    )
}

fn bootstrap_local_credential(home: &Path, timeout: Duration) -> Result<LocalCredential> {
    let line = json!({
        "v": crate::serve::PROTOCOL_VERSION,
        "kind": "request",
        "id": 1,
        "command": "native-bootstrap",
        "args": {"label": "Baton TUI control"},
    });
    let response = send_local_line(home, &line, timeout)?;
    if response["ok"].as_bool() != Some(true) {
        let message = response["error"]["message"]
            .as_str()
            .unwrap_or("the host did not answer the local control request");
        anyhow::bail!("{message}");
    }
    let grant_id = response["result"]["grant_id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("the host returned no local control grant"))?;
    let secret = response["result"]["secret"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("the host returned no local control secret"))?;
    Ok(LocalCredential {
        grant_id: grant_id.to_string(),
        secret: secret.to_string(),
    })
}

fn send_credentialed_line(
    home: &Path,
    credential: &LocalCredential,
    command: &str,
    args: Value,
    timeout: Duration,
) -> Result<Value> {
    let line = json!({
        "v": crate::serve::PROTOCOL_VERSION,
        "kind": "request",
        "id": 2,
        "command": command,
        "args": args,
        "grant_id": credential.grant_id,
        "secret": credential.secret,
    });
    send_local_line(home, &line, timeout)
}

#[cfg(unix)]
fn send_local_line(home: &Path, line: &Value, timeout: Duration) -> Result<Value> {
    use std::os::unix::net::UnixStream;
    let path = crate::serve::socket_path(home);
    let mut stream = UnixStream::connect(&path).with_context(|| {
        format!(
            "connect to {}; start the host with baton serve",
            path.display()
        )
    })?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut text = serde_json::to_string(line)?;
    text.push('\n');
    stream.write_all(text.as_bytes())?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    parse_local_response(&response)
}

#[cfg(windows)]
fn send_local_line(home: &Path, line: &Value, timeout: Duration) -> Result<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::windows::named_pipe::ClientOptions;
    let pipe = crate::serve::socket_path(home);
    let mut text = serde_json::to_string(line)?;
    text.push('\n');
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("start the local control runtime")?;
    runtime.block_on(async move {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut stream = loop {
            match ClientOptions::new().open(&pipe) {
                Ok(stream) => break stream,
                Err(_) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "connect to {}; start the host with baton serve",
                            pipe.display()
                        )
                    });
                }
            }
        };
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::timeout(remaining, async move {
            stream.write_all(text.as_bytes()).await?;
            stream.flush().await?;
            let mut reader = BufReader::new(stream);
            let mut response = String::new();
            reader.read_line(&mut response).await?;
            parse_local_response(&response)
        })
        .await
        .map_err(|_| anyhow::anyhow!("the local control request timed out"))?
    })
}

#[cfg(not(any(unix, windows)))]
fn send_local_line(_home: &Path, _line: &Value, _timeout: Duration) -> Result<Value> {
    anyhow::bail!("local host control is not supported on this platform")
}

fn parse_local_response(response: &str) -> Result<Value> {
    if response.trim().is_empty() {
        anyhow::bail!("the host closed the connection without a response");
    }
    serde_json::from_str(response).context("the host response is not JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_hub() -> (tempfile::TempDir, Arc<Mutex<BatonStore>>, RemoteHub) {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let hub = RemoteHub::new(
            store.clone(),
            home.path().to_path_buf(),
            None,
            PtyRegistry::default(),
        );
        (home, store, hub)
    }

    fn http(
        hub: &RemoteHub,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (u16, Value) {
        let port = hub
            .status_without_devices()
            .get("port")
            .and_then(Value::as_u64)
            .expect("port") as u16;
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let payload = body.map(|body| body.to_string()).unwrap_or_default();
        let mut request =
            format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if body.is_some() {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        request.push_str("\r\n");
        request.push_str(&payload);
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let parsed = serde_json::from_str(body).unwrap_or(Value::Null);
        (status, parsed)
    }

    fn pairing_code(hub: &RemoteHub) -> (String, String) {
        let value = hub.issue_pair_code().unwrap();
        (
            value["code"].as_str().unwrap().to_string(),
            value["pairing_url"].as_str().unwrap().to_string(),
        )
    }

    #[test]
    fn pairing_codes_use_the_lookalike_free_alphabet() {
        for _ in 0..64 {
            let code = new_pairing_code();
            assert_eq!(code.len(), 8);
            assert!(code.bytes().all(|byte| PAIRING_ALPHABET.contains(&byte)));
            assert!(
                !code.contains('0')
                    && !code.contains('O')
                    && !code.contains('1')
                    && !code.contains('I')
            );
        }
        assert_eq!(
            normalize_pair_code(" abcd2345 ").as_deref(),
            Some("ABCD2345")
        );
        assert!(normalize_pair_code("ABC").is_none());
        assert!(normalize_pair_code("ABCD2340").is_none());
    }

    #[test]
    fn pairing_payload_percent_encodes_the_endpoint() {
        assert_eq!(
            pairing_payload("http://192.168.1.20:7788", "ABCD2345"),
            "baton://connect?url=http%3A%2F%2F192.168.1.20%3A7788&code=ABCD2345"
        );
    }

    #[test]
    fn lan_addresses_are_private_first_and_deduplicated() {
        let ips = normalize_lan_ipv4s(
            vec![
                Ipv4Addr::new(8, 8, 8, 8),
                Ipv4Addr::new(192, 168, 1, 4),
                Ipv4Addr::new(192, 168, 1, 4),
                Ipv4Addr::new(127, 0, 0, 1),
                Ipv4Addr::new(169, 254, 1, 2),
            ],
            Some(Ipv4Addr::new(10, 0, 0, 7)),
        );
        assert_eq!(
            ips,
            vec![
                Ipv4Addr::new(10, 0, 0, 7),
                Ipv4Addr::new(192, 168, 1, 4),
                Ipv4Addr::new(8, 8, 8, 8),
            ]
        );
    }

    #[test]
    fn ping_pair_rpc_and_events_work_over_http() {
        let (_home, store, hub) = test_hub();
        let _ = store;
        hub.enable(Some("127.0.0.1"), Some(0)).unwrap();
        let (status, body) = http(&hub, "GET", "/v1/ping", &[], None);
        assert_eq!(status, 200);
        assert_eq!(body["app"], "baton");
        assert_eq!(body["protocol"], 1);

        let (code, payload) = pairing_code(&hub);
        assert!(payload.contains(&code));

        let (status, paired) = http(
            &hub,
            "POST",
            "/v1/pair",
            &[],
            Some(&json!({"code": code, "device": "Test Phone"})),
        );
        assert_eq!(status, 200, "{paired}");
        let grant_id = paired["grantId"].as_str().unwrap().to_string();
        let secret = paired["secret"].as_str().unwrap().to_string();
        let auth = format!("Bearer {grant_id}:{secret}");

        let (status, reused) = http(
            &hub,
            "POST",
            "/v1/pair",
            &[],
            Some(&json!({"code": code, "device": "Second Phone"})),
        );
        assert_eq!(status, 401, "{reused}");
        assert_eq!(reused["error"]["code"], "bad_code");

        let (status, unauthenticated) = http(
            &hub,
            "POST",
            "/v1/rpc",
            &[],
            Some(&json!({"v": 1, "id": 1, "command": "threads", "args": {}})),
        );
        assert_eq!(status, 401, "{unauthenticated}");

        let (status, listed) = http(
            &hub,
            "POST",
            "/v1/rpc",
            &[("Authorization", &auth)],
            Some(&json!({"v": 1, "id": 1, "command": "threads", "args": {}})),
        );
        assert_eq!(status, 200, "{listed}");
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["result"]["threads"], json!([]));

        let (status, blocked) = http(
            &hub,
            "POST",
            "/v1/rpc",
            &[("Authorization", &auth)],
            Some(&json!({"v": 1, "id": 2, "command": "remote-disable", "args": {}})),
        );
        assert_eq!(status, 403, "{blocked}");
        assert_eq!(blocked["ok"], false);

        let (status, events) = http(
            &hub,
            "GET",
            "/v1/events?timeout_ms=0",
            &[("Authorization", &auth)],
            None,
        );
        assert_eq!(status, 200, "{events}");
        assert_eq!(events["ok"], true);
        assert_eq!(events["changed"], true);

        hub.shutdown();
    }

    #[test]
    fn pairing_is_rate_limited_and_expiry_is_reported() {
        let (_home, _store, hub) = test_hub();
        hub.enable(Some("127.0.0.1"), Some(0)).unwrap();
        let (code, _payload) = pairing_code(&hub);
        for _ in 0..PAIR_RATE_LIMIT_MAX {
            let (status, body) = http(
                &hub,
                "POST",
                "/v1/pair",
                &[],
                Some(&json!({"code": "ABCD2345", "device": "Phone"})),
            );
            assert_eq!(status, 401, "{body}");
        }
        let (status, body) = http(
            &hub,
            "POST",
            "/v1/pair",
            &[],
            Some(&json!({"code": code, "device": "Phone"})),
        );
        assert_eq!(status, 429, "{body}");
        assert_eq!(body["error"]["code"], "too_many_attempts");
        hub.shutdown();
    }

    #[test]
    fn an_expired_pairing_code_is_refused() {
        let (_home, _store, hub) = test_hub();
        hub.enable(Some("127.0.0.1"), Some(0)).unwrap();
        let (code, _payload) = pairing_code(&hub);
        {
            let mut state = hub.shared.state.lock().unwrap();
            state.pending.as_mut().unwrap().expires_at = Instant::now() - Duration::from_secs(1);
        }
        let (status, body) = http(
            &hub,
            "POST",
            "/v1/pair",
            &[],
            Some(&json!({"code": code, "device": "Phone"})),
        );
        assert_eq!(status, 401, "{body}");
        assert_eq!(body["error"]["code"], "code_expired");
        hub.shutdown();
    }

    #[test]
    fn disable_stops_the_listener_and_persists_off() {
        let (home, _store, hub) = test_hub();
        hub.enable(Some("127.0.0.1"), Some(0)).unwrap();
        let value = hub.disable().unwrap();
        assert_eq!(value["enabled"], false);
        let saved: SavedRemote =
            serde_json::from_slice(&std::fs::read(saved_path(home.path())).unwrap()).unwrap();
        assert!(!saved.enabled);
    }
}
