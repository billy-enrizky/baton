use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::harness_config::{read_harness_config, HarnessConfigHomes};
use crate::types::{PermissionMode, ProviderId};

pub use crate::types::AuthMode;

/// Where an API-mode credential comes from. The `/auth` source picker writes
/// one of these so the banner, doctor, and the picker agree on the recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiSource {
    Direct,
    Bedrock,
    Vertex,
    Vercel,
    Azure,
    ThirdParty,
}

impl ApiSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Bedrock => "bedrock",
            Self::Vertex => "vertex",
            Self::Vercel => "vercel",
            Self::Azure => "azure",
            Self::ThirdParty => "third-party",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "direct API key",
            Self::Bedrock => "Amazon Bedrock",
            Self::Vertex => "Google Vertex AI",
            Self::Vercel => "Vercel AI Gateway",
            Self::Azure => "Azure OpenAI",
            Self::ThirdParty => "third-party endpoint",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "direct" => Some(Self::Direct),
            "bedrock" => Some(Self::Bedrock),
            "vertex" | "vertex-ai" | "vertexai" => Some(Self::Vertex),
            "vercel" => Some(Self::Vercel),
            "azure" => Some(Self::Azure),
            "third-party" | "third_party" | "thirdparty" => Some(Self::ThirdParty),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct ProviderAuthFile {
    pub mode: Option<AuthMode>,
    pub api_key: Option<String>,
    /// The OS keychain account that holds this entry's API key. When present,
    /// it wins the inline key and the config file carries no secret.
    #[serde(
        default,
        rename = "apiKeyKeychain",
        alias = "api_key_keychain",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_key_keychain: Option<String>,
    /// Where baton reads the key. The child still receives the harness-native
    /// variable, for example `GEMINI_API_KEY` for Antigravity.
    #[serde(default, alias = "apiKeyEnv", alias = "api_key_env")]
    pub api_key_env: Option<String>,
    /// Endpoint root for harnesses that accept a custom base URL.
    #[serde(default, alias = "apiBaseUrl", alias = "api_base_url")]
    pub api_base_url: Option<String>,
    /// Where the API-mode credential comes from. Unknown values are ignored so
    /// an older binary can read a newer file.
    #[serde(default, rename = "apiSource", alias = "api_source")]
    pub api_source: Option<String>,
    /// Extra environment variables the harness receives in API mode. Gateway
    /// recipes such as Bedrock and Azure fill this.
    #[serde(
        default,
        rename = "apiEnv",
        alias = "api_env",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub api_env: BTreeMap<String, String>,
    /// A direct argv command that prints the API key on stdout. It runs only
    /// when no earlier key source is present and only when a turn needs the
    /// key or `baton secret check` asks for it.
    #[serde(
        default,
        rename = "apiKeyCommand",
        alias = "api_key_command",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub api_key_command: Vec<String>,
    /// Native Codex profile name (`$CODEX_HOME/<name>.config.toml`) bound to
    /// this entry. Codex only; a non-Codex entry that sets it is a config error.
    /// Trimmed on deserialize; an empty value means absent.
    #[serde(
        default,
        rename = "codexProfile",
        alias = "codex_profile",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_codex_profile"
    )]
    pub codex_profile: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn deserialize_codex_profile<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty()))
}

impl std::fmt::Debug for ProviderAuthFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderAuthFile")
            .field("mode", &self.mode)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("api_key_keychain", &self.api_key_keychain)
            .field("api_key_env", &self.api_key_env)
            .field("api_base_url", &self.api_base_url)
            .field("api_source", &self.api_source)
            .field("api_env", &redacted_env(&self.api_env))
            .field("codex_profile", &self.codex_profile)
            .field("extra", &self.extra)
            .finish()
    }
}

/// Debug output for a variable map that may hold gateway secrets. The names
/// stay readable; every value is masked.
fn redacted_env(env: &BTreeMap<String, String>) -> BTreeMap<String, &'static str> {
    env.keys().map(|key| (key.clone(), "[redacted]")).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NotificationsConfig {
    /// Ring the terminal on turn end. Missing means the user has not chosen;
    /// an explicit false still overrides an unlocked policy default.
    #[serde(default)]
    pub bell: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl NotificationsConfig {
    pub fn bell_enabled(&self) -> bool {
        self.bell.unwrap_or(false)
    }
}

/// Schedules that come due while no host is running. A missing or unknown
/// value means `coalesce`, the behavior before the policy existed.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScheduleConfig {
    #[serde(default, rename = "missedRun")]
    pub missed_run: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissedRunPolicy {
    /// Run once when the host returns, then resume the normal cadence.
    #[default]
    Coalesce,
    /// Advance past the missed tick without a run.
    Skip,
}

impl MissedRunPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            MissedRunPolicy::Coalesce => "coalesce",
            MissedRunPolicy::Skip => "skip",
        }
    }

    pub fn parse(value: &str) -> Option<MissedRunPolicy> {
        match value.trim() {
            "coalesce" => Some(MissedRunPolicy::Coalesce),
            "skip" => Some(MissedRunPolicy::Skip),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TerminalAgent {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// Working directory for this agent. A relative path resolves against the
    /// project directory.
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TerminalConfig {
    /// Program opened by a bare `/term`. Falls back to `$SHELL`.
    #[serde(default)]
    pub shell: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory for the configured shell, relative to the project or
    /// absolute.
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Launchable terminal programs addressed by id, for example `/term lazygit`.
    #[serde(default)]
    pub agents: Vec<TerminalAgent>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Agent ids address an entry from `/term` and from the completion list, so
/// they stay short and ASCII.
pub fn is_safe_terminal_agent_id(id: &str) -> bool {
    let mut characters = id.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

/// A profile name addresses `profiles.<provider>.<name>` and keeps the same
/// short ASCII shape as a terminal agent id. `default` is reserved for the
/// provider entry.
pub fn is_safe_profile_name(name: &str) -> bool {
    is_safe_terminal_agent_id(name) && name != "default"
}

/// Native Codex profile names cap at 64 bytes, matching the safe-name shape.
pub const MAX_CODEX_PROFILE_NAME_BYTES: usize = 64;
/// Internal marker pair that carries a native Codex profile from
/// `provider_auth_env` to the Codex spawn and resume builders.
pub const BATON_INTERNAL_CODEX_PROFILE_ENV: &str = "BATON_INTERNAL_CODEX_PROFILE";
pub const BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV: &str = "BATON_INTERNAL_CODEX_PROFILE_DIGEST";
const CODEX_PROFILE_FILE_LIMIT: u64 = 64 * 1024;
const CODEX_PROFILE_VALUE_LIMIT: usize = 4096;
const CODEX_PROFILE_ARGV_LIMIT: usize = 16 * 1024;

/// Non-secret Codex settings a native profile may set. Anything else,
/// including provider tables and secrets, is refused.
// `approval_policy` and `sandbox_mode` are refused: every `turn/start` sends
// explicit `approvalPolicy` and `sandboxPolicy` from Baton's permission mode,
// so a profile value would be accepted and then silently overridden.
const CODEX_PROFILE_STRING_KEYS: [&str; 9] = [
    "model",
    "model_provider",
    "model_reasoning_effort",
    "model_reasoning_summary",
    "model_verbosity",
    "review_model",
    "service_tier",
    "personality",
    "model_catalog_json",
];
const CODEX_PROFILE_INTEGER_KEYS: [&str; 3] = [
    "model_context_window",
    "model_auto_compact_token_limit",
    "project_doc_max_bytes",
];
const CODEX_PROFILE_ARRAY_KEYS: [&str; 1] = ["project_doc_fallback_filenames"];

/// The allowlisted native Codex profile settings converted to `-c` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexProfile {
    /// The profile's `model`, trimmed and non-empty when present.
    pub model: Option<String>,
    /// Resolved `model_catalog_json` path when the profile declares one.
    pub model_catalog_json: Option<PathBuf>,
    /// Sorted `key=value` arguments ready for repeated `-c` flags.
    pub args: Vec<String>,
}

/// A single-line, display-safe profile name. Unsafe, empty, or over-long
/// names return `None` so TUI and host descriptions never paint them.
pub fn display_codex_profile(name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    if name.is_empty() || !is_safe_profile_name(name) || name.len() > MAX_CODEX_PROFILE_NAME_BYTES {
        return None;
    }
    Some(crate::sanitize::sanitize_terminal_text(name).into_owned())
}

/// True when a Codex `apiEnv` key collides with a name Baton owns. Windows
/// environment names are case-insensitive, so compare case-insensitively
/// there. `CODEX_HOME` is reserved only when a native profile is bound.
pub fn is_reserved_codex_api_env_name(name: &str, codex_profile_set: bool) -> bool {
    let key = name.trim();
    let matches = |reserved: &str| {
        if cfg!(windows) {
            key.eq_ignore_ascii_case(reserved)
        } else {
            key == reserved
        }
    };
    matches(BATON_INTERNAL_CODEX_PROFILE_ENV)
        || matches(BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV)
        || matches(BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV)
        || (codex_profile_set && matches("CODEX_HOME"))
}

/// The parent launch snapshot passed to an orchestration child; the child
/// checks it once and scrubs it before spawning a provider so a nested Baton
/// turn cannot inherit a stale guard.
pub const BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV: &str =
    "BATON_COORDINATOR_CODEX_PROFILE_DIGEST";

fn codex_profile_error_key(key: &str) -> String {
    let sanitized: String = key
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.') {
                character
            } else {
                '?'
            }
        })
        .take(64)
        .collect();
    if sanitized.is_empty() {
        "?".to_string()
    } else {
        sanitized
    }
}

fn codex_profile_toml_error(
    profile: &str,
    path: &Path,
    text: &str,
    span: Option<std::ops::Range<usize>>,
) -> String {
    let suffix = match span {
        Some(span) => {
            let (line, column) = codex_profile_line_column(text, span.start);
            format!(" (line {line}, column {column})")
        }
        None => String::new(),
    };
    format!(
        "codex profile {profile} at {} is not valid TOML{suffix}",
        path.display()
    )
}

fn codex_profile_line_column(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let column = text[line_start..offset].chars().count() + 1;
    (line, column)
}

/// Reads one native Codex profile file and converts its allowlisted settings.
/// `codex_home` must be absolute and `profile` must be a safe name of at most
/// 64 bytes before any path is built.
pub fn codex_profile_values(codex_home: &Path, profile: &str) -> Result<CodexProfile> {
    if !codex_home.is_absolute() {
        anyhow::bail!(
            "codex home {} is not an absolute path",
            codex_home.display()
        );
    }
    if !is_safe_profile_name(profile) || profile.len() > MAX_CODEX_PROFILE_NAME_BYTES {
        anyhow::bail!(
            "codex profile {} is not a safe profile name: use ASCII letters, digits, `_`, and `-`, start with a letter or digit, avoid `default`, and keep it within {} bytes",
            codex_profile_error_key(profile),
            MAX_CODEX_PROFILE_NAME_BYTES
        );
    }
    let path = codex_home.join(format!("{profile}.config.toml"));
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Refuse a symlink atomically instead of checking and reopening a
        // different file, and keep a FIFO from blocking the open.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!(
                "codex profile {profile} at {} does not exist",
                path.display()
            )
        }
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            anyhow::bail!(
                "codex profile {profile} at {} is not a regular file",
                path.display()
            )
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!("cannot read codex profile {profile} at {}", path.display())
            })
        }
    };
    #[cfg(not(unix))]
    if let Ok(metadata) = std::fs::symlink_metadata(&path) {
        if !metadata.file_type().is_file() {
            anyhow::bail!(
                "codex profile {profile} at {} is not a regular file",
                path.display()
            );
        }
    }
    let metadata = file.metadata().with_context(|| {
        format!(
            "cannot inspect codex profile {profile} at {}",
            path.display()
        )
    })?;
    if !metadata.file_type().is_file() {
        anyhow::bail!(
            "codex profile {profile} at {} is not a regular file",
            path.display()
        );
    }
    if metadata.len() > CODEX_PROFILE_FILE_LIMIT {
        anyhow::bail!(
            "codex profile {profile} at {} is larger than 64 KiB",
            path.display()
        );
    }
    let mut bytes = Vec::new();
    {
        use std::io::Read as _;
        file.take(CODEX_PROFILE_FILE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .with_context(|| {
                format!("cannot read codex profile {profile} at {}", path.display())
            })?;
    }
    if bytes.len() as u64 > CODEX_PROFILE_FILE_LIMIT {
        anyhow::bail!(
            "codex profile {profile} at {} is larger than 64 KiB",
            path.display()
        );
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "codex profile {profile} at {} is not valid UTF-8",
            path.display()
        )
    })?;
    let value: toml::Value = toml::from_str(&text).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            codex_profile_toml_error(profile, &path, &text, error.span())
        )
    })?;
    codex_profile_values_from_value(profile, &path, codex_home, &value)
}

fn codex_profile_string(
    profile: &str,
    path: &Path,
    key: &str,
    value: &toml::Value,
) -> Result<String> {
    let sanitized = codex_profile_error_key(key);
    let Some(text) = value.as_str() else {
        anyhow::bail!(
            "codex profile {profile} at {} key {sanitized} must be a string",
            path.display()
        );
    };
    if text.len() > CODEX_PROFILE_VALUE_LIMIT {
        anyhow::bail!(
            "codex profile {profile} at {} key {sanitized} is longer than 4 KiB",
            path.display()
        );
    }
    Ok(text.to_string())
}

fn codex_profile_values_from_value(
    profile: &str,
    path: &Path,
    codex_home: &Path,
    value: &toml::Value,
) -> Result<CodexProfile> {
    let Some(table) = value.as_table() else {
        anyhow::bail!(
            "codex profile {profile} at {} must be a TOML table",
            path.display()
        );
    };
    let mut args = Vec::new();
    let mut model = None;
    let mut model_catalog_json = None;
    for (key, entry) in table {
        let sanitized = codex_profile_error_key(key);
        if CODEX_PROFILE_STRING_KEYS.contains(&key.as_str()) {
            let mut text = codex_profile_string(profile, path, key, entry)?;
            if key == "model" {
                let trimmed = text.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                text = trimmed;
                model = Some(text.clone());
            }
            if key == "model_catalog_json" {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resolved = if Path::new(trimmed).is_relative() {
                    // A native profile resolves its catalog path against
                    // CODEX_HOME; CLI overrides resolve against the thread cwd.
                    codex_home.join(trimmed)
                } else {
                    PathBuf::from(trimmed)
                };
                text = resolved.to_string_lossy().into_owned();
                model_catalog_json = Some(resolved);
            }
            args.push(format!("{key}={}", toml::Value::String(text)));
            continue;
        }
        if CODEX_PROFILE_INTEGER_KEYS.contains(&key.as_str()) {
            let Some(number) = entry.as_integer() else {
                anyhow::bail!(
                    "codex profile {profile} at {} key {sanitized} must be an integer",
                    path.display()
                );
            };
            args.push(format!("{key}={number}"));
            continue;
        }
        if CODEX_PROFILE_ARRAY_KEYS.contains(&key.as_str()) {
            let Some(items) = entry.as_array() else {
                anyhow::bail!(
                    "codex profile {profile} at {} key {sanitized} must be an array of strings",
                    path.display()
                );
            };
            let mut strings = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    anyhow::bail!(
                        "codex profile {profile} at {} key {sanitized} must be an array of strings",
                        path.display()
                    );
                };
                if text.len() > CODEX_PROFILE_VALUE_LIMIT {
                    anyhow::bail!(
                        "codex profile {profile} at {} key {sanitized} has an item longer than 4 KiB",
                        path.display()
                    );
                }
                strings.push(text.to_string());
            }
            args.push(format!(
                "{key}={}",
                toml::Value::Array(strings.into_iter().map(toml::Value::String).collect())
            ));
            continue;
        }
        if key == "projects" {
            // Codex CLI writes `[projects."<path>"] trust_level = ...` for
            // trusted folders. A `-c` override splits its key on `.`, so a
            // filesystem path cannot round-trip through it; accept and skip
            // the table instead of failing every turn that carries one.
            if entry.as_table().is_none() {
                anyhow::bail!(
                    "codex profile {profile} at {} key projects must be a table of project entries",
                    path.display()
                );
            }
            continue;
        }
        if key == "features" {
            let Some(features) = entry.as_table() else {
                anyhow::bail!(
                    "codex profile {profile} at {} key features must be a table of booleans",
                    path.display()
                );
            };
            for (feature, flag) in features {
                let valid = !feature.is_empty()
                    && feature.chars().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
                    });
                if !valid {
                    anyhow::bail!(
                        "codex profile {profile} at {} has an invalid feature key {}",
                        path.display(),
                        codex_profile_error_key(feature)
                    );
                }
                let Some(enabled) = flag.as_bool() else {
                    anyhow::bail!(
                        "codex profile {profile} at {} key features.{} must be a boolean",
                        path.display(),
                        codex_profile_error_key(feature)
                    );
                };
                args.push(format!("features.{feature}={enabled}"));
            }
            continue;
        }
        anyhow::bail!(
            "codex profile {profile} at {} has unsupported key {sanitized}; expected a string, integer, string array, boolean features table, or projects table",
            path.display()
        );
    }
    args.sort();
    codex_profile_check_arg_budget(profile, &args)?;
    Ok(CodexProfile {
        model,
        model_catalog_json,
        args,
    })
}

/// Resolves `model_catalog_json` for either a named native Codex profile or
/// the default `~/.codex/config.toml`. Returns `None` when absent, unreadable,
/// or unsafe.
pub fn codex_model_catalog_path(codex_home: &Path, codex_profile: Option<&str>) -> Option<PathBuf> {
    if let Some(profile) = codex_profile {
        return codex_profile_values(codex_home, profile)
            .ok()?
            .model_catalog_json;
    }
    let path = codex_home.join("config.toml");
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > 256 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let value: toml::Value = toml::from_str(&text).ok()?;
    let raw = value
        .as_table()?
        .get("model_catalog_json")?
        .as_str()?
        .trim();
    if raw.is_empty() || raw.len() > CODEX_PROFILE_VALUE_LIMIT {
        return None;
    }
    let candidate = Path::new(raw);
    Some(if candidate.is_relative() {
        codex_home.join(candidate)
    } else {
        candidate.to_path_buf()
    })
}

fn codex_profile_check_arg_budget(profile: &str, args: &[String]) -> Result<()> {
    let mut bytes = 0usize;
    for arg in args {
        // Each pair is `-c` plus the argument, each with a NUL terminator.
        bytes += "-c".len() + 1;
        bytes += arg.len() + 1;
    }
    if bytes > CODEX_PROFILE_ARGV_LIMIT {
        anyhow::bail!(
            "codex profile {profile} flags use {bytes} bytes, over the 16 KiB profile argv budget"
        );
    }
    Ok(())
}

/// The sorted `key=value` profile arguments, validated from the file.
pub fn codex_profile_args(codex_home: &Path, profile: &str) -> Result<Vec<String>> {
    Ok(codex_profile_values(codex_home, profile)?.args)
}

/// FNV-1a 64-bit over length-prefixed argument bytes, 16 lowercase hex.
/// Change detection, not a security boundary: a 64-bit collision is possible.
pub fn codex_profile_digest(args: &[String]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for arg in args {
        for byte in (arg.len() as u64).to_be_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        for byte in arg.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("{hash:016x}")
}

/// The internal marker pairs for a resolved effective config. Empty when no
/// native Codex profile is bound.
pub fn codex_profile_markers(auth: &EffectiveProviderConfig) -> Vec<(String, String)> {
    match (
        auth.provider,
        auth.codex_profile.as_deref(),
        auth.codex_profile_digest.as_deref(),
    ) {
        (ProviderId::Codex, Some(name), Some(digest)) => vec![
            (
                BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
                name.to_string(),
            ),
            (
                BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV.to_string(),
                digest.to_string(),
            ),
        ],
        _ => Vec::new(),
    }
}

fn codex_profile_marker_value<'a>(
    auth_env: &'a [(String, String)],
    name: &str,
) -> Result<Option<&'a str>> {
    let mut found: Option<&str> = None;
    for (key, value) in auth_env {
        let key = key.trim();
        let matches = if cfg!(windows) {
            key.eq_ignore_ascii_case(name)
        } else {
            key == name
        };
        if !matches {
            continue;
        }
        if found.is_some() {
            anyhow::bail!("duplicate {name} in the Codex environment");
        }
        found = Some(value.as_str());
    }
    Ok(found)
}

/// Expands the internal profile markers into `-c key=value` flags, failing
/// instead of falling back when the markers are inconsistent or the profile
/// changed since resolution.
pub fn codex_profile_spawn_flags_for(
    codex_home: &Path,
    auth_env: &[(String, String)],
) -> Result<Vec<String>> {
    let profile = codex_profile_marker_value(auth_env, BATON_INTERNAL_CODEX_PROFILE_ENV)?;
    let digest = codex_profile_marker_value(auth_env, BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV)?;
    let (profile, digest) = match (profile, digest) {
        (None, None) => return Ok(Vec::new()),
        (Some(profile), Some(digest)) => (profile.trim(), digest),
        _ => anyhow::bail!(
            "incomplete codex profile markers: {BATON_INTERNAL_CODEX_PROFILE_ENV} and {BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV} must appear together"
        ),
    };
    if profile.is_empty()
        || !is_safe_profile_name(profile)
        || profile.len() > MAX_CODEX_PROFILE_NAME_BYTES
    {
        anyhow::bail!(
            "codex profile {} is not a safe profile name",
            codex_profile_error_key(profile)
        );
    }
    let valid_digest = digest == "invalid"
        || (digest.len() == 16
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
    if !valid_digest {
        anyhow::bail!("codex profile {profile} has an invalid digest marker");
    }
    let values = codex_profile_values(codex_home, profile);
    if digest == "invalid" {
        return match values {
            Err(error) => Err(error),
            Ok(_) => anyhow::bail!("codex profile {profile} changed after resolution"),
        };
    }
    let values = values?;
    let actual = codex_profile_digest(&values.args);
    if actual != digest {
        anyhow::bail!("codex profile {profile} changed after resolution");
    }
    let mut flags = Vec::with_capacity(values.args.len() * 2);
    for arg in &values.args {
        flags.push("-c".to_string());
        flags.push(arg.clone());
    }
    codex_profile_check_arg_budget(profile, &values.args)?;
    Ok(flags)
}

/// Spawn flags for an already resolved config, without calling
/// `provider_auth_env` (so `baton resume --print` never runs `apiKeyCommand`).
pub fn codex_profile_spawn_flags(
    codex_home: &Path,
    auth: &EffectiveProviderConfig,
) -> Result<Vec<String>> {
    codex_profile_spawn_flags_for(codex_home, &codex_profile_markers(auth))
}

/// The native Codex profile digest for one entry name (`default` is the
/// provider entry), or `None` when the entry sets no `codexProfile`. Used to
/// tag cooldown, sign-out, and rate-limit rows so a binding change makes the
/// old rows stale.
pub fn scoped_codex_profile_digest(
    file: &BatonConfigFile,
    provider: ProviderId,
    name: &str,
    codex_home: &Path,
) -> Option<String> {
    if provider != ProviderId::Codex {
        return None;
    }
    let auth = scoped_auth_entry(file, provider, name)?;
    let profile = auth.codex_profile.as_deref()?.trim();
    if profile.is_empty() {
        return None;
    }
    Some(match codex_profile_values(codex_home, profile) {
        Ok(values) => codex_profile_digest(&values.args),
        Err(_) => "invalid".to_string(),
    })
}

/// Orchestration children run under a launch snapshot: the parent passes the
/// digest it resolved so a profile edit before the child starts fails instead
/// of pairing an old model with new profile flags. The check runs where the
/// child resolves its own Codex config, not only at process startup.
pub fn check_codex_profile_digest_guard(actual: Option<&str>) -> Result<()> {
    let expected = std::env::var(BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV).ok();
    check_codex_profile_digest_guard_with(actual, expected.as_deref())
}

/// The guard value for a base Codex configuration (no native profile). It
/// cannot collide with a 16-hex digest or `"invalid"`, and it lets a child
/// reject a base-to-profile edit instead of treating an absent value as "no
/// guard".
const CODEX_PROFILE_DIGEST_BASE: &str = "base";

/// The `BATON_COORDINATOR_CODEX_PROFILE_DIGEST` value for a parent snapshot.
/// A base Codex configuration (`None`) becomes the base sentinel so the child
/// guards that state too.
pub fn codex_profile_digest_guard_value(digest: Option<&str>) -> &str {
    digest.unwrap_or(CODEX_PROFILE_DIGEST_BASE)
}

fn check_codex_profile_digest_guard_with(
    actual: Option<&str>,
    expected: Option<&str>,
) -> Result<()> {
    let Some(expected) = expected.filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    let expected = (expected != CODEX_PROFILE_DIGEST_BASE).then_some(expected);
    if actual != expected {
        anyhow::bail!(
            "the Codex profile changed before the coordinator started; rerun the command"
        );
    }
    Ok(())
}

/// The active profile entry for a provider. A name that is unsafe or missing
/// from `profiles` is ignored, so a hand-edited config still resolves to the
/// provider entry instead of failing every turn.
pub fn active_profile_entry(
    file: &BatonConfigFile,
    provider: ProviderId,
) -> Option<(&str, &ProviderAuthFile)> {
    let name = file.active_profiles.get(provider.as_str())?;
    if !is_safe_profile_name(name) {
        return None;
    }
    let auth = file.profiles.get(provider.as_str())?.get(name)?;
    Some((name.as_str(), auth))
}

/// The named profile the global choice selects for a provider. A missing,
/// unsafe, or deleted name returns None so callers fall back to the provider
/// entry, the same way the resolver does.
pub fn active_profile_name(file: &BatonConfigFile, provider: ProviderId) -> Option<String> {
    active_profile_entry(file, provider).map(|(name, _)| name.to_string())
}

/// A profile entry addressed by name, independent of the global active choice.
/// Used by a thread pin; a deleted or unsafe name returns None and the caller
/// falls back to the provider entry.
pub fn profile_entry<'a>(
    file: &'a BatonConfigFile,
    provider: ProviderId,
    name: &str,
) -> Option<(&'a str, &'a ProviderAuthFile)> {
    if !is_safe_profile_name(name) {
        return None;
    }
    let profiles = file.profiles.get(provider.as_str())?;
    let (stored_name, auth) = profiles.get_key_value(name)?;
    Some((stored_name.as_str(), auth))
}

/// The entry the scoped profile picker edits. `default` names the provider
/// entry; any other name must be a safe named profile.
pub fn scoped_auth_entry<'a>(
    file: &'a BatonConfigFile,
    provider: ProviderId,
    name: &str,
) -> Option<&'a ProviderAuthFile> {
    if name == "default" {
        file.providers.get(provider.as_str())
    } else {
        profile_entry(file, provider, name).map(|(_, auth)| auth)
    }
}

/// The writable form of `scoped_auth_entry`. A missing provider entry is
/// created for `default`; a missing named profile returns `None`.
pub fn scoped_auth_entry_mut<'a>(
    file: &'a mut BatonConfigFile,
    provider: ProviderId,
    name: &str,
) -> Option<&'a mut ProviderAuthFile> {
    if name == "default" {
        Some(
            file.providers
                .entry(provider.as_str().to_string())
                .or_default(),
        )
    } else {
        file.profiles
            .get_mut(provider.as_str())
            .and_then(|profiles| profiles.get_mut(name))
    }
}

/// Every selectable profile for a provider, in stable order. Unsafe names are
/// omitted because the picker renders them.
pub fn profile_names(file: &BatonConfigFile, provider: ProviderId) -> Vec<String> {
    file.profiles
        .get(provider.as_str())
        .map(|profiles| {
            profiles
                .keys()
                .filter(|name| is_safe_profile_name(name))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Selects a named profile or returns the provider to its default entry. The
/// profile must already exist; Baton never invents one while writing.
pub fn set_active_profile(
    file: &mut BatonConfigFile,
    provider: ProviderId,
    profile: Option<&str>,
) -> Result<()> {
    match profile {
        None => {
            file.active_profiles.remove(provider.as_str());
            Ok(())
        }
        Some(name) => {
            if name == "default" {
                anyhow::bail!("default names the provider entry; clear the profile instead");
            }
            if !is_safe_profile_name(name) {
                anyhow::bail!(
                    "profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit"
                );
            }
            let exists = file
                .profiles
                .get(provider.as_str())
                .is_some_and(|profiles| profiles.contains_key(name));
            if !exists {
                anyhow::bail!("{provider} has no profile {name}");
            }
            file.active_profiles
                .insert(provider.as_str().to_string(), name.to_string());
            Ok(())
        }
    }
}

/// Removes one named profile. When the provider's global choice pointed at
/// that profile, the choice is cleared so the next turn uses the provider
/// entry. The provider entry itself cannot be removed.
pub fn remove_profile(
    file: &mut BatonConfigFile,
    provider: ProviderId,
    name: &str,
) -> Result<bool> {
    if name == "default" {
        anyhow::bail!("default names the provider entry; it cannot be removed");
    }
    if !is_safe_profile_name(name) {
        anyhow::bail!(
            "profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit"
        );
    }
    let removed = file
        .profiles
        .get_mut(provider.as_str())
        .and_then(|profiles| profiles.remove(name));
    if removed.is_none() {
        anyhow::bail!("{provider} has no profile {name}");
    }
    if file
        .profiles
        .get(provider.as_str())
        .is_some_and(BTreeMap::is_empty)
    {
        file.profiles.remove(provider.as_str());
    }
    let was_active = file
        .active_profiles
        .get(provider.as_str())
        .is_some_and(|active| active == name);
    if was_active {
        file.active_profiles.remove(provider.as_str());
    }
    let profile_model_key = format!("{}/{name}", provider.as_str());
    if let Some(models) = file.default_models.as_mut() {
        models.remove(&profile_model_key);
    }
    if file.default_models.as_ref().is_some_and(BTreeMap::is_empty) {
        file.default_models = None;
    }
    Ok(was_active)
}

/// Renames one named profile and carries its global choice, profile model,
/// and active selection to the new name. Both names must be safe, the old
/// name must exist, and the new name must be unused.
pub fn rename_profile(
    file: &mut BatonConfigFile,
    provider: ProviderId,
    from: &str,
    to: &str,
) -> Result<()> {
    if from == "default" || to == "default" {
        anyhow::bail!("default names the provider entry; it cannot be renamed");
    }
    if !is_safe_profile_name(from) || !is_safe_profile_name(to) {
        anyhow::bail!(
            "profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit"
        );
    }
    if from == to {
        anyhow::bail!("the new profile name is the same as the old name");
    }
    let profiles = file
        .profiles
        .get_mut(provider.as_str())
        .ok_or_else(|| anyhow::anyhow!("{provider} has no profile {from}"))?;
    if !profiles.contains_key(from) {
        anyhow::bail!("{provider} has no profile {from}");
    }
    if profiles.contains_key(to) {
        anyhow::bail!("{provider} already has a profile named {to}");
    }
    let from_model_key = format!("{}/{from}", provider.as_str());
    let to_model_key = format!("{}/{to}", provider.as_str());
    if file
        .default_models
        .as_ref()
        .is_some_and(|models| models.contains_key(&to_model_key))
    {
        anyhow::bail!("{provider} already has a default model for profile {to}");
    }
    let entry = profiles
        .remove(from)
        .ok_or_else(|| anyhow::anyhow!("{provider} has no profile {from}"))?;
    profiles.insert(to.to_string(), entry);
    if file
        .active_profiles
        .get(provider.as_str())
        .is_some_and(|active| active == from)
    {
        file.active_profiles
            .insert(provider.as_str().to_string(), to.to_string());
    }
    if let Some(models) = file.default_models.as_mut() {
        if let Some(model) = models.remove(&from_model_key) {
            models.insert(to_model_key, model);
        }
    }
    Ok(())
}

/// The provider entry a writer targets: the active profile when one applies,
/// otherwise the provider entry. This keeps `/auth` and `baton auth` from
/// changing a mode the active profile never reads.
pub fn provider_auth_entry_mut(
    file: &mut BatonConfigFile,
    provider: ProviderId,
) -> &mut ProviderAuthFile {
    if let Some(name) = active_profile_entry(file, provider).map(|(name, _)| name.to_string()) {
        if let Some(entry) = file
            .profiles
            .get_mut(provider.as_str())
            .and_then(|profiles| profiles.get_mut(&name))
        {
            return entry;
        }
    }
    file.providers
        .entry(provider.as_str().to_string())
        .or_default()
}

/// Writes a billing mode to the entry the resolver will read.
pub fn set_provider_mode(file: &mut BatonConfigFile, provider: ProviderId, mode: AuthMode) {
    provider_auth_entry_mut(file, provider).mode = Some(mode);
}

/// Writes a billing mode for a thread pin. `None` keeps the global active
/// entry, `Some("")` targets the provider entry, and `Some(name)` targets that
/// profile. A deleted profile falls back to the provider entry.
pub fn set_provider_mode_for_profile(
    file: &mut BatonConfigFile,
    provider: ProviderId,
    profile: Option<&str>,
    mode: AuthMode,
) {
    match profile {
        None => set_provider_mode(file, provider, mode),
        Some("") => {
            file.providers
                .entry(provider.as_str().to_string())
                .or_default()
                .mode = Some(mode);
        }
        Some(name) => {
            let entry = file
                .profiles
                .get_mut(provider.as_str())
                .and_then(|profiles| profiles.get_mut(name));
            match entry {
                Some(entry) => entry.mode = Some(mode),
                None => {
                    file.providers
                        .entry(provider.as_str().to_string())
                        .or_default()
                        .mode = Some(mode);
                }
            }
        }
    }
}

/// A program and its fixed arguments are executed directly, never through a
/// shell, so control characters and empty values are the only refusals.
pub fn is_safe_terminal_command(command: &str) -> bool {
    !command.trim().is_empty() && !command.chars().any(char::is_control)
}

/// Environment names go straight into the child, so they keep the POSIX shape.
pub fn is_safe_environment_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

pub fn is_safe_environment_value(value: &str) -> bool {
    !value.contains('\0')
}

/// Trims a key variable override. An empty value clears it and falls back to
/// the harness-native variable.
pub fn normalize_key_variable(value: &str) -> Result<Option<String>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if !is_safe_environment_name(value) {
        anyhow::bail!(
            "key variables use ASCII letters, digits, and `_`, and start with a letter or `_`"
        );
    }
    Ok(Some(value.to_string()))
}

/// Trims an inline key. Callers mask it and never print it.
pub fn normalize_inline_api_key(value: &str) -> Result<Option<String>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        anyhow::bail!("the key must not contain spaces or control characters");
    }
    Ok(Some(value.to_string()))
}

/// Accepts an absolute HTTP or HTTPS base URL. An empty value clears it.
pub fn normalize_custom_endpoint(value: &str) -> Result<Option<String>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let parsed = reqwest::Url::parse(value)
        .map_err(|_| anyhow::anyhow!("enter an absolute http or https URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("the endpoint must start with http:// or https://");
    }
    if parsed.host_str().is_none() {
        anyhow::bail!("the endpoint must name a host");
    }
    Ok(Some(value.to_string()))
}

pub fn is_safe_terminal_cwd(cwd: &str) -> bool {
    !cwd.trim().is_empty() && !cwd.chars().any(char::is_control)
}

/// Keeps only the entries a child may receive. A bad name or a value with a
/// NUL is dropped rather than failing the launch.
pub fn filtered_environment(env: &BTreeMap<String, String>) -> Vec<(String, String)> {
    env.iter()
        .filter(|(name, value)| is_safe_environment_name(name) && is_safe_environment_value(value))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// Resolves a configured working directory against the project directory. A
/// relative path is project-scoped, an absolute one is used as given, and the
/// result must already be a directory.
pub fn resolve_terminal_directory(cwd: Option<&str>, project: &Path) -> Result<PathBuf> {
    let Some(cwd) = cwd else {
        return Ok(project.to_path_buf());
    };
    if !is_safe_terminal_cwd(cwd) {
        anyhow::bail!("working directory is not a usable path");
    }
    let path = if Path::new(cwd).is_absolute() {
        PathBuf::from(cwd)
    } else {
        project.join(cwd)
    };
    if !path.is_dir() {
        anyhow::bail!("{} is not a directory", path.display());
    }
    Ok(path)
}

impl TerminalAgent {
    pub fn environment(&self) -> Vec<(String, String)> {
        filtered_environment(&self.env)
    }

    pub fn working_directory(&self, project: &Path) -> Result<PathBuf> {
        resolve_terminal_directory(self.cwd.as_deref(), project)
    }
}

impl TerminalConfig {
    pub fn environment(&self) -> Vec<(String, String)> {
        filtered_environment(&self.env)
    }

    pub fn working_directory(&self, project: &Path) -> Result<PathBuf> {
        resolve_terminal_directory(self.cwd.as_deref(), project)
    }

    pub fn configured_shell(&self) -> Option<(String, Vec<String>)> {
        let shell = self.shell.as_deref()?;
        if !is_safe_terminal_command(shell) {
            return None;
        }
        Some((shell.to_string(), self.args.clone()))
    }

    pub fn agent(&self, id: &str) -> Option<&TerminalAgent> {
        self.agents.iter().find(|agent| {
            agent.id == id
                && is_safe_terminal_agent_id(&agent.id)
                && is_safe_terminal_command(&agent.command)
        })
    }
}

/// One configured agent, as written in the config file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfiguredAgentFile {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// A configured agent that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredAgent {
    pub key: crate::types::ProviderKey,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub model: Option<String>,
}

const MAX_AGENT_ARGS: usize = 32;
const MAX_AGENT_ARG_BYTES: usize = 512;

/// A configured command is spawned directly, never through a shell, so a
/// metacharacter has no job here and is refused rather than escaped.
pub fn is_safe_agent_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    !trimmed.chars().any(|ch| {
        matches!(
            ch,
            ';' | '&' | '|' | '$' | '`' | '<' | '>' | '"' | '\'' | '\n'
        )
    })
}

/// Validates one configured agent entry and returns its key and normalized
/// model. `configured_agents` and the add flow share this rule set.
fn validate_configured_agent_entry(
    name: &str,
    entry: &ConfiguredAgentFile,
) -> anyhow::Result<(crate::types::ProviderKey, Option<String>)> {
    let key = crate::types::ProviderKey::parse(name).ok_or_else(|| {
        anyhow::anyhow!(
            "agent {name:?} has an invalid name; use letters, digits, '-', '_', '.', or '/'"
        )
    })?;
    if key.builtin().is_some() {
        anyhow::bail!("agent {name} shadows a built-in harness; choose another name");
    }
    if !is_safe_agent_command(&entry.command) {
        anyhow::bail!("agent {name} has an unsafe command; give a path or a bare program name");
    }
    if entry.args.len() > MAX_AGENT_ARGS {
        anyhow::bail!("agent {name} has more than {MAX_AGENT_ARGS} arguments");
    }
    for arg in &entry.args {
        if arg.len() > MAX_AGENT_ARG_BYTES || arg.contains('\0') {
            anyhow::bail!("agent {name} has an argument that is too long or contains NUL");
        }
    }
    for (variable, value) in &entry.env {
        if !is_safe_environment_name(variable) {
            anyhow::bail!("agent {name} has an invalid environment name {variable:?}");
        }
        if !is_safe_environment_value(value) {
            anyhow::bail!("agent {name} has an invalid value for {variable}");
        }
    }
    if let Some(model) = entry.model.as_deref() {
        let model = model.trim();
        if model.is_empty()
            || model.len() > 200
            || !model
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/' | ':'))
        {
            anyhow::bail!("agent {name} has an invalid model name");
        }
    }
    let model = entry
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string);
    Ok((key, model))
}

/// Reads and validates every configured agent in this home's config file.
pub fn configured_agents(
    home: &Path,
) -> anyhow::Result<BTreeMap<crate::types::ProviderKey, ConfiguredAgent>> {
    let Some(file) = load_config_file(home) else {
        return Ok(BTreeMap::new());
    };
    let mut agents = BTreeMap::new();
    for (name, entry) in file.agents {
        let (key, model) = validate_configured_agent_entry(&name, &entry)?;
        agents.insert(
            key.clone(),
            ConfiguredAgent {
                key,
                command: entry.command.trim().to_string(),
                args: entry.args,
                env: entry.env,
                model,
            },
        );
    }
    Ok(agents)
}

/// Adds one configured ACP agent to `config.json` under the config lease.
/// The add is normalized and validated with the same rules the reader uses.
pub fn add_configured_agent(
    home: &Path,
    name: &str,
    command: &str,
    args: Vec<String>,
    model: Option<String>,
) -> anyhow::Result<()> {
    add_configured_agent_with_env(home, name, command, args, BTreeMap::new(), model)
}

/// Adds a configured ACP agent with an environment recipe. The registry
/// importer uses this path so its environment reaches the child exactly once.
pub fn add_configured_agent_with_env(
    home: &Path,
    name: &str,
    command: &str,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    model: Option<String>,
) -> anyhow::Result<()> {
    let name = name.trim().to_string();
    let entry = ConfiguredAgentFile {
        command: command.trim().to_string(),
        args,
        env,
        model: model
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty()),
    };
    validate_configured_agent_entry(&name, &entry)?;
    update_config_file(home, true, |file| {
        if file.agents.contains_key(&name) {
            anyhow::bail!("agent {name} already exists");
        }
        file.agents.insert(name.clone(), entry);
        Ok(())
    })?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpConfig {
    /// Accepted orchestration starts allowed per UTC day. Missing or zero
    /// leaves the server unlimited.
    #[serde(
        default,
        rename = "maxStartsPerDay",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_starts_per_day: Option<u32>,
    /// Unknown keys survive a save so a misspelled budget is visible and not
    /// silently dropped.
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LinearConfig {
    /// The environment variable that holds the Linear API key.
    #[serde(
        default,
        rename = "apiKeyEnv",
        alias = "api_key_env",
        skip_serializing_if = "Option::is_none"
    )]
    pub api_key_env: Option<String>,
    /// A command that prints the Linear API key when the variable is absent.
    #[serde(
        default,
        rename = "apiKeyCommand",
        alias = "api_key_command",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub api_key_command: Vec<String>,
    /// The GraphQL endpoint; HTTPS, or HTTP on loopback for tests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

impl LinearConfig {
    fn is_empty(&self) -> bool {
        self.api_key_env.is_none() && self.api_key_command.is_empty() && self.endpoint.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BatonConfigFile {
    /// The palette choice: `auto` follows the terminal background reported at
    /// startup, and `light` or `dark` forces one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Which key sends a composer prompt: `enter`, `ctrl-enter`, `shift-enter`,
    /// or `ctrl-enter-multiline`. An absent or unknown value uses `enter`.
    #[serde(
        default,
        rename = "sendShortcut",
        skip_serializing_if = "Option::is_none"
    )]
    pub send_shortcut: Option<String>,
    #[serde(default)]
    pub notifications: NotificationsConfig,
    #[serde(default)]
    pub terminal: TerminalConfig,
    #[serde(default)]
    pub schedule: ScheduleConfig,
    #[serde(default)]
    pub mcp: McpConfig,
    /// A local `KEY=VALUE` file read after the environment variable. The path
    /// must be absolute or start with `~/`, and the file must be owner-only.
    #[serde(default, rename = "envFile", skip_serializing_if = "Option::is_none")]
    pub env_file: Option<String>,
    #[serde(default, skip_serializing_if = "LinearConfig::is_empty")]
    pub linear: LinearConfig,
    /// Global key overrides, `action -> ctrl+<letter>`. Unknown actions are
    /// ignored; an invalid spec falls back to the defaults in `keymap.rs`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keymap: BTreeMap<String, String>,
    /// Alternate auth entries addressed by `/profile`. The outer key is the
    /// provider and the inner key is the profile name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, BTreeMap<String, ProviderAuthFile>>,
    /// The profile each provider uses. A missing name means the provider entry.
    #[serde(
        default,
        rename = "activeProfiles",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub active_profiles: BTreeMap<String, String>,
    #[serde(default, flatten)]
    pub providers: BTreeMap<String, ProviderAuthFile>,
    /// Agents that speak ACP under a user-chosen name. The key is the stored
    /// provider name and may not shadow a built-in harness.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, ConfiguredAgentFile>,
    #[serde(default, rename = "defaultModels")]
    pub default_models: Option<BTreeMap<String, String>>,
    #[serde(default, rename = "defaultProvider")]
    pub default_provider: Option<String>,
    #[serde(default, rename = "defaultMode")]
    pub default_mode: Option<String>,
    /// Exact context windows for harnesses that do not report one. The outer
    /// key is the provider and the inner key is the model id.
    #[serde(
        default,
        rename = "contextWindows",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub context_windows: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// A direct argv replacement for a built-in harness launch. The key is the
    /// provider name and the array is the program plus its leading arguments;
    /// the harness's own arguments follow. Nothing runs through a shell.
    #[serde(
        default,
        rename = "commandOverrides",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub command_overrides: BTreeMap<String, Vec<String>>,
    /// Whether a completed turn asks the harness for a predicted next prompt,
    /// offered in an empty composer. Off unless set.
    #[serde(
        default,
        rename = "promptSuggestions",
        skip_serializing_if = "Option::is_none"
    )]
    pub prompt_suggestions: Option<bool>,
    /// Modal Vim composer editing: Escape leaves insert mode for normal-mode
    /// motions and edits. Off unless set; `/settings` writes it.
    #[serde(default, rename = "vimMode", skip_serializing_if = "Option::is_none")]
    pub vim_mode: Option<bool>,
    /// Permanently delete old tool calls and reasoning from idle threads once
    /// the database is over 1 GiB. Off unless set.
    #[serde(
        default,
        rename = "deleteOldToolCalls",
        skip_serializing_if = "Option::is_none"
    )]
    pub delete_old_tool_calls: Option<bool>,
}

pub const MAX_CONTEXT_WINDOW: i64 = 100_000_000;

/// The configured MCP orchestration start budget. A malformed config is an
/// error so a start cannot silently ignore a budget the user tried to set.
pub fn mcp_max_starts_per_day(home: &Path) -> Result<Option<u32>> {
    let Some(file) = load_config_file_strict(home)? else {
        return Ok(None);
    };
    match file.mcp.max_starts_per_day {
        None | Some(0) => Ok(None),
        Some(cap) if cap <= 1000 => Ok(Some(cap)),
        Some(cap) => anyhow::bail!(
            "mcp.maxStartsPerDay must be between 1 and 1000, or 0 for no limit; got {cap}"
        ),
    }
}

/// Reads a configured context window. A non-positive or oversized value is
/// ignored instead of being trusted as a percentage denominator.
pub fn context_window_override(
    file: &BatonConfigFile,
    provider: ProviderId,
    model: &str,
) -> Option<i64> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    file.context_windows
        .get(provider.as_str())
        .and_then(|models| models.get(model))
        .and_then(serde_json::Value::as_i64)
        .filter(|value| *value > 0 && *value <= MAX_CONTEXT_WINDOW)
}

/// The validated command override for a provider. A missing provider, an
/// empty argv, or an unsafe program name returns None so the caller keeps the
/// built-in command. Every entry is spawned directly, never through a shell.
pub fn command_override(
    file: &BatonConfigFile,
    provider: ProviderId,
) -> Option<(String, Vec<String>)> {
    let argv = file.command_overrides.get(provider.as_str())?;
    let (program, leading) = argv.split_first()?;
    let program = program.trim();
    if !is_safe_agent_command(program)
        || leading.len() > MAX_AGENT_ARGS
        || leading
            .iter()
            .any(|argument| argument.len() > MAX_AGENT_ARG_BYTES || argument.contains('\0'))
    {
        return None;
    }
    Some((program.to_string(), leading.to_vec()))
}

/// The validated command override for a provider, read from the active Baton
/// home. A missing or malformed config file returns None, so the caller keeps
/// the built-in command.
pub fn configured_command_override(provider: ProviderId) -> Option<(String, Vec<String>)> {
    load_config_file(&crate::paths::baton_home()).and_then(|file| command_override(&file, provider))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSource {
    BatonConfig,
    Harness(String),
    Fallback,
}

impl ModelSource {
    pub fn harness_model(&self) -> Option<&str> {
        match self {
            ModelSource::Harness(model) => Some(model),
            ModelSource::BatonConfig | ModelSource::Fallback => None,
        }
    }
}

#[derive(Clone)]
pub struct EffectiveProviderConfig {
    pub provider: ProviderId,
    /// The named profile that supplied this entry, if any.
    pub profile: Option<String>,
    pub mode: AuthMode,
    pub api_key: Option<String>,
    /// Source variable name for the key, which may be a provider-neutral name
    /// such as `CODEX_API_KEY`.
    pub api_key_env_name: String,
    /// The configured lazy key command, carried so a turn can run it only
    /// when it needs the key.
    pub api_key_command: Vec<String>,
    pub api_base_url: Option<String>,
    /// The recipe the source picker stored, when one was chosen.
    pub api_source: Option<ApiSource>,
    /// Extra environment variables passed to the harness in API mode.
    pub api_env: BTreeMap<String, String>,
    pub model: String,
    pub model_source: ModelSource,
    pub permission_mode: PermissionMode,
    /// The trimmed raw Codex profile name, kept even when it is unsafe or its
    /// file is invalid so spawn and resume can report the error.
    pub codex_profile: Option<String>,
    /// The profile's args digest, or `"invalid"` when the profile could not be
    /// loaded. `None` means no native profile (the base Codex configuration).
    pub codex_profile_digest: Option<String>,
}

impl std::fmt::Debug for EffectiveProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectiveProviderConfig")
            .field("provider", &self.provider)
            .field("profile", &self.profile)
            .field("mode", &self.mode)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("api_key_env_name", &self.api_key_env_name)
            .field("api_base_url", &self.api_base_url)
            .field("api_source", &self.api_source)
            .field("api_env", &redacted_env(&self.api_env))
            .field("model", &self.model)
            .field("model_source", &self.model_source)
            .field("permission_mode", &self.permission_mode)
            .field("codex_profile", &self.codex_profile)
            .field("codex_profile_digest", &self.codex_profile_digest)
            .finish()
    }
}

impl EffectiveProviderConfig {
    /// The cache tag that separates model catalogs belonging to different
    /// native Codex profiles on the same Baton profile.
    pub fn model_cache_tag(&self) -> Option<&str> {
        if self.provider == ProviderId::Codex && self.codex_profile.is_some() {
            self.codex_profile_digest.as_deref()
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
pub struct EffectiveConfig {
    pub providers: BTreeMap<ProviderId, EffectiveProviderConfig>,
}

/// Which source supplied the API key that the resolver chose. The resolver
/// checks the keychain, the Baton config file, the harness's own config, the
/// environment, and finally the configured `envFile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeySource {
    ConfigFile,
    /// A key stored in the OS keychain and named by `apiKeyKeychain`.
    Keychain,
    HarnessConfig,
    Environment,
    /// A key read from the configured `envFile`.
    EnvFile,
    /// A key printed by the configured `apiKeyCommand`.
    Command,
    /// A key supplied by the saved API recipe's `apiEnv` map.
    Recipe,
    Missing,
}

impl ApiKeySource {
    pub fn as_str(self) -> &'static str {
        match self {
            ApiKeySource::ConfigFile => "config-file",
            ApiKeySource::Keychain => "keychain",
            ApiKeySource::HarnessConfig => "harness-config",
            ApiKeySource::Environment => "environment",
            ApiKeySource::EnvFile => "env-file",
            ApiKeySource::Command => "command",
            ApiKeySource::Recipe => "recipe",
            ApiKeySource::Missing => "missing",
        }
    }
}

/// The credential facts a caller may print. The key itself is reduced to a
/// boolean so a report cannot leak it.
#[derive(Debug, Clone)]
pub struct ProviderSecret {
    pub provider: ProviderId,
    /// The named profile that supplied this entry, if any.
    pub profile: Option<String>,
    pub mode: AuthMode,
    pub key_source: ApiKeySource,
    pub key_variable: String,
    pub key_present: bool,
    pub base_url_present: bool,
    /// The saved recipe, when the config names one.
    pub recipe: Option<ApiSource>,
    /// True when the recipe or a literal key can start an API turn.
    pub recipe_ready: bool,
    /// A configured env file that exists but cannot be used. The reason never
    /// contains a value.
    pub env_file_warning: Option<String>,
    /// A configured key command that failed, timed out, or printed an unusable
    /// value. The reason never contains a value.
    pub command_warning: Option<String>,
}

pub fn default_models() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("claude".to_string(), "claude-sonnet-4-5".to_string()),
        ("codex".to_string(), "gpt-6.3-astra".to_string()),
    ])
}

/// The schedule section's missed-run policy. An unreadable file or an unknown
/// value falls back to coalescing instead of rejecting the config.
pub fn configured_missed_run_policy(home: &Path) -> Option<MissedRunPolicy> {
    load_config_file(home)
        .and_then(|file| file.schedule.missed_run)
        .and_then(|value| value.as_str().and_then(MissedRunPolicy::parse))
}

pub fn missed_run_policy(home: &Path) -> MissedRunPolicy {
    missed_run_policy_with(home, None)
}

/// Locked policy value, then the user's config, then an unlocked policy
/// default, then the historical coalesce behavior.
pub fn missed_run_policy_with(
    home: &Path,
    managed: Option<&crate::policy::LoadedPolicy>,
) -> MissedRunPolicy {
    if let Some(locked) = managed
        .and_then(|policy| policy.locked_string(crate::policy::SETTING_SCHEDULE_MISSED_RUN))
        .and_then(MissedRunPolicy::parse)
    {
        return locked;
    }
    if let Some(configured) = configured_missed_run_policy(home) {
        return configured;
    }
    managed
        .and_then(|policy| policy.setting_string(crate::policy::SETTING_SCHEDULE_MISSED_RUN))
        .and_then(MissedRunPolicy::parse)
        .unwrap_or_default()
}

/// The palette choice recorded in the config file. `Auto` follows the
/// background the terminal reports at startup; the other values force one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeChoice {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// An unreadable file or an unknown value falls back to `auto` instead of
/// rejecting the config.
pub fn theme_choice(home: &Path) -> ThemeChoice {
    load_config_file(home)
        .and_then(|file| file.theme)
        .and_then(|value| ThemeChoice::parse(&value))
        .unwrap_or_default()
}

/// Which key sends a composer prompt. `Enter` sends on Enter and keeps
/// Shift+Enter and Alt+Enter for newlines; `CtrlEnter` and `ShiftEnter` send on
/// that chord and make plain Enter a newline; `CtrlEnterMultiline` also sends
/// on Enter while the draft is one line and requires the chord once it holds a
/// newline. The upstream `mod-enter` spellings are accepted as aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SendShortcut {
    #[default]
    Enter,
    CtrlEnter,
    ShiftEnter,
    CtrlEnterMultiline,
}

impl SendShortcut {
    pub const VALUES: [&'static str; 4] =
        ["enter", "ctrl-enter", "shift-enter", "ctrl-enter-multiline"];

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "enter" => Some(Self::Enter),
            "ctrl-enter" | "mod-enter" => Some(Self::CtrlEnter),
            "shift-enter" => Some(Self::ShiftEnter),
            "ctrl-enter-multiline" | "mod-enter-multiline" => Some(Self::CtrlEnterMultiline),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::CtrlEnter => "ctrl-enter",
            Self::ShiftEnter => "shift-enter",
            Self::CtrlEnterMultiline => "ctrl-enter-multiline",
        }
    }
}

/// An unreadable file or an unknown value falls back to `enter` instead of
/// rejecting the config.
pub fn send_shortcut(home: &Path) -> SendShortcut {
    load_config_file(home)
        .and_then(|file| file.send_shortcut)
        .and_then(|value| SendShortcut::parse(&value))
        .unwrap_or_default()
}

/// Whether a completed turn asks the harness for a predicted next prompt.
/// Off unless `promptSuggestions` is true.
pub fn prompt_suggestions(home: &Path) -> bool {
    load_config_file(home)
        .and_then(|file| file.prompt_suggestions)
        .unwrap_or(false)
}

/// Whether the composer uses modal Vim editing. Off unless `vimMode` is true.
pub fn vim_mode(home: &Path) -> bool {
    load_config_file(home)
        .and_then(|file| file.vim_mode)
        .unwrap_or(false)
}

pub fn notifications(home: &Path) -> NotificationsConfig {
    load_config_file(home)
        .map(|file| file.notifications)
        .unwrap_or_default()
}

/// Locked policy value, then the user's explicit bell choice, then an unlocked
/// policy default, then off.
pub fn bell_enabled_with(home: &Path, managed: Option<&crate::policy::LoadedPolicy>) -> bool {
    if let Some(locked) =
        managed.and_then(|policy| policy.locked_bool(crate::policy::SETTING_NOTIFICATIONS_BELL))
    {
        return locked;
    }
    if let Some(configured) = notifications(home).bell {
        return configured;
    }
    managed
        .and_then(|policy| policy.setting_bool(crate::policy::SETTING_NOTIFICATIONS_BELL))
        .unwrap_or(false)
}

/// Locked policy value, then the user's explicit choice, then an unlocked
/// policy default, then off.
pub fn delete_old_tool_calls_with(
    home: &Path,
    managed: Option<&crate::policy::LoadedPolicy>,
) -> bool {
    if let Some(locked) =
        managed.and_then(|policy| policy.locked_bool(crate::policy::SETTING_DELETE_OLD_TOOL_CALLS))
    {
        return locked;
    }
    if let Some(configured) = load_config_file(home).and_then(|file| file.delete_old_tool_calls) {
        return configured;
    }
    managed
        .and_then(|policy| policy.setting_bool(crate::policy::SETTING_DELETE_OLD_TOOL_CALLS))
        .unwrap_or(false)
}

/// The terminal section of the user config. A missing or unreadable file is an
/// empty section rather than an error, because `/term` still has to open a
/// shell without one.
pub fn load_terminal_config(home: &Path) -> TerminalConfig {
    load_config_file(home)
        .map(|file| file.terminal)
        .unwrap_or_default()
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join("config.json")
}

/// The model the user pinned for a provider in this home's config file.
/// Unlike `resolve_config`, this never reads a harness's own config, so a
/// caller that must answer the same way on every machine can use it.
pub fn user_default_model(home: &Path, provider: ProviderId) -> Option<String> {
    load_config_file(home)?
        .default_models?
        .get(provider.as_str())
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty())
}

pub fn load_config_file(home: &Path) -> Option<BatonConfigFile> {
    let path = config_path(home);
    if !path.is_file() {
        return None;
    }
    let contents = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

/// Reads config for a writer. A malformed file is an error, not an empty config
/// to overwrite, because it may contain hand-edited provider keys.
pub fn load_config_file_strict(home: &Path) -> Result<Option<BatonConfigFile>> {
    let path = config_path(home);
    if !path.is_file() {
        return Ok(None);
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let file = serde_json::from_str(&contents)
        .with_context(|| format!("cannot parse {}", path.display()))?;
    Ok(Some(file))
}

fn validate_codex_profile_entry(
    provider: ProviderId,
    label: &str,
    auth: &ProviderAuthFile,
) -> Result<()> {
    let codex_profile = auth
        .codex_profile
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let Some(name) = codex_profile {
        if provider != ProviderId::Codex {
            anyhow::bail!(
                "{label} sets codexProfile, but only Codex supports native Codex profiles"
            );
        }
        if !is_safe_profile_name(name) || name.len() > MAX_CODEX_PROFILE_NAME_BYTES {
            anyhow::bail!(
                "{label} codexProfile is not a safe profile name: use ASCII letters, digits, `_`, and `-`, start with a letter or digit, avoid `default`, and keep it within {} bytes",
                MAX_CODEX_PROFILE_NAME_BYTES
            );
        }
    }
    if provider == ProviderId::Codex {
        let codex_profile_set = codex_profile.is_some();
        let reserved = auth
            .api_env
            .keys()
            .filter(|key| is_reserved_codex_api_env_name(key, codex_profile_set))
            .map(|key| codex_profile_error_key(key))
            .collect::<Vec<_>>();
        if !reserved.is_empty() {
            let keys = reserved.join(", ");
            if reserved.len() == 1 {
                anyhow::bail!("{label} apiEnv sets reserved Codex variable {keys}; remove it");
            }
            anyhow::bail!("{label} apiEnv sets reserved Codex variables {keys}; remove them");
        }
    }
    Ok(())
}

/// Rejects provider overrides the harness cannot honor before a turn starts.
pub fn validate_provider_overrides(home: &Path) -> Result<()> {
    let Some(file) = load_config_file(home) else {
        return Ok(());
    };
    for (name, auth) in &file.providers {
        let Some(provider) = ProviderId::parse(name) else {
            continue;
        };
        if !auth.api_key_command.is_empty() {
            crate::secret_command::validate(&auth.api_key_command)
                .with_context(|| format!("{} apiKeyCommand", provider))?;
        }
        validate_codex_profile_entry(provider, &provider.to_string(), auth)?;
        if auth.api_base_url.is_some() && !crate::models::capabilities(provider).custom_base_url {
            match provider {
                ProviderId::Cursor => anyhow::bail!(
                    "Cursor does not support a custom endpoint; remove the cursor apiBaseUrl and run `cursor-agent login`"
                ),
                _ => anyhow::bail!(
                    "{} does not support a custom endpoint; remove its apiBaseUrl",
                    provider
                ),
            }
        }
    }
    for (name, profiles) in &file.profiles {
        let Some(provider) = ProviderId::parse(name) else {
            continue;
        };
        for (profile, auth) in profiles {
            if !auth.api_key_command.is_empty() {
                crate::secret_command::validate(&auth.api_key_command)
                    .with_context(|| format!("{} profile {profile} apiKeyCommand", provider))?;
            }
            validate_codex_profile_entry(
                provider,
                &format!("{} profile {profile}", provider),
                auth,
            )?;
        }
        if crate::models::capabilities(provider).custom_base_url {
            continue;
        }
        if let Some((profile, _)) = profiles
            .iter()
            .find(|(_, auth)| auth.api_base_url.is_some())
        {
            match provider {
                ProviderId::Cursor => anyhow::bail!(
                    "Cursor profile {profile} sets apiBaseUrl, but Cursor does not support a custom endpoint; remove it and run `cursor-agent login`"
                ),
                _ => anyhow::bail!(
                    "{} profile {profile} sets apiBaseUrl, but {} does not support a custom endpoint; remove it",
                    provider,
                    provider
                ),
            }
        }
    }
    Ok(())
}

/// Holds the config lease. A writer that loads, changes, and saves one file
/// must keep this guard across all three steps, or another process can replace
/// the file between the load and the save.
pub struct ConfigLease {
    _lock: Option<crate::claim::WriteLock>,
}

fn acquire_config_lease(home: &Path) -> Result<ConfigLease> {
    match crate::claim::acquire_config_lock(home, crate::claim::LOCK_WAIT)? {
        crate::claim::LockAttempt::Acquired(lock) => Ok(ConfigLease { _lock: Some(lock) }),
        crate::claim::LockAttempt::Busy => {
            anyhow::bail!("config_lock_busy: another Baton process is updating the config")
        }
        crate::claim::LockAttempt::Unsupported => Ok(ConfigLease { _lock: None }),
    }
}

/// A leased read and write of `config.json` for a flow that must also change
/// store rows between the load and the save. Call `commit` last.
pub struct ConfigTransaction {
    _lease: ConfigLease,
    home: std::path::PathBuf,
    file: BatonConfigFile,
}

impl ConfigTransaction {
    pub fn begin(home: &Path, strict: bool) -> Result<ConfigTransaction> {
        let lease = acquire_config_lease(home)?;
        let file = if strict {
            load_config_file_strict(home)?.unwrap_or_default()
        } else {
            load_config_file(home).unwrap_or_default()
        };
        Ok(ConfigTransaction {
            _lease: lease,
            home: home.to_path_buf(),
            file,
        })
    }

    pub fn file(&self) -> &BatonConfigFile {
        &self.file
    }

    pub fn file_mut(&mut self) -> &mut BatonConfigFile {
        &mut self.file
    }

    pub fn commit(self) -> Result<BatonConfigFile> {
        let ConfigTransaction { _lease, home, file } = self;
        save_config_file_unlocked(&home, &file)?;
        Ok(file)
    }
}

/// Runs one load, change, and save under the config lease. Prefer this over a
/// separate load and `save_config_file` whenever the change depends on the
/// loaded file. When `strict` is true, a malformed file is an error and is
/// never overwritten.
pub fn update_config_file<F>(home: &Path, strict: bool, mutate: F) -> Result<BatonConfigFile>
where
    F: FnOnce(&mut BatonConfigFile) -> Result<()>,
{
    let _lease = acquire_config_lease(home)?;
    let mut file = if strict {
        load_config_file_strict(home)?.unwrap_or_default()
    } else {
        load_config_file(home).unwrap_or_default()
    };
    mutate(&mut file)?;
    save_config_file_unlocked(home, &file)?;
    Ok(file)
}

pub fn save_config_file(home: &Path, file: &BatonConfigFile) -> Result<()> {
    let _lease = acquire_config_lease(home)?;
    save_config_file_unlocked(home, file)
}

fn save_config_file_unlocked(home: &Path, file: &BatonConfigFile) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("cannot create {}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = config_path(home);
    let temp = home.join(format!(".config.json.{}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options
            .open(&temp)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        handle.write_all(format!("{}\n", serde_json::to_string_pretty(file)?).as_bytes())?;
        handle.sync_all()?;
        std::fs::rename(&temp, &path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        #[cfg(unix)]
        std::fs::File::open(home)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn resolve_effective_model(
    file_model: Option<String>,
    harness_model: Option<String>,
    fallback_model: String,
) -> (String, ModelSource) {
    match (file_model, harness_model) {
        (Some(model), _) => (model, ModelSource::BatonConfig),
        (None, Some(model)) => (model.clone(), ModelSource::Harness(model)),
        (None, None) => (fallback_model, ModelSource::Fallback),
    }
}

pub fn resolve_provider_config(
    provider: ProviderId,
    home: &Path,
    cwd: &Path,
    claude_dir: Option<&Path>,
    codex_home: Option<&Path>,
    opencode_dir: Option<&Path>,
) -> EffectiveProviderConfig {
    resolve_provider_config_with_source(provider, home, cwd, claude_dir, codex_home, opencode_dir).0
}

/// Resolves one provider with an explicit profile pin. `Some("")` forces the
/// provider entry, `Some(name)` forces that profile, and `None` keeps the
/// global active profile.
pub fn resolve_provider_config_pinned(
    provider: ProviderId,
    home: &Path,
    cwd: &Path,
    claude_dir: Option<&Path>,
    codex_home: Option<&Path>,
    opencode_dir: Option<&Path>,
    profile: Option<&str>,
) -> EffectiveProviderConfig {
    resolve_provider_config_with_source_and_profile(
        provider,
        home,
        cwd,
        claude_dir,
        codex_home,
        opencode_dir,
        profile,
    )
    .0
}

pub fn provider_secret(provider: ProviderId, home: &Path, cwd: &Path) -> ProviderSecret {
    provider_secret_with_homes(provider, home, cwd, HarnessConfigHomes::default())
}

fn provider_secret_with_homes(
    provider: ProviderId,
    home: &Path,
    cwd: &Path,
    homes: HarnessConfigHomes<'_>,
) -> ProviderSecret {
    let (config, key_source) = resolve_provider_config_with_homes(provider, home, cwd, homes, None);
    let env_key_present = api_env_key_present(provider, &config.api_env);
    let env_endpoint_present = api_endpoint_present(&config);
    let eager_key = config.api_key.is_some() || (config.mode == AuthMode::Api && env_key_present);
    let (key_source, key_present, command_warning) = if eager_key {
        let source = if config.mode == AuthMode::Api && env_key_present {
            ApiKeySource::Recipe
        } else {
            key_source
        };
        (source, true, None)
    } else if config.mode == AuthMode::Api && !config.api_key_command.is_empty() {
        match crate::secret_command::run_cached(
            &config.api_key_command,
            provider.as_str(),
            &config.api_key_env_name,
        ) {
            Ok(_) => (ApiKeySource::Command, true, None),
            Err(error) => (ApiKeySource::Missing, false, Some(format!("{error:#}"))),
        }
    } else {
        (key_source, false, None)
    };
    let recipe_ready = api_recipe_ready(&config);
    let env_file_warning = load_config_file(home)
        .and_then(|file| file.env_file)
        .and_then(|path| {
            crate::env_file::resolve(home, &path, &config.api_key_env_name)
                .err()
                .map(|error| format!("{error:#}"))
        });
    ProviderSecret {
        provider,
        profile: config.profile.clone(),
        mode: config.mode,
        key_source,
        key_variable: config.api_key_env_name,
        key_present,
        base_url_present: config.api_base_url.is_some() || env_endpoint_present,
        recipe: config.api_source,
        recipe_ready,
        env_file_warning,
        command_warning,
    }
}

fn resolve_provider_config_with_source(
    provider: ProviderId,
    home: &Path,
    cwd: &Path,
    claude_dir: Option<&Path>,
    codex_home: Option<&Path>,
    opencode_dir: Option<&Path>,
) -> (EffectiveProviderConfig, ApiKeySource) {
    resolve_provider_config_with_source_and_profile(
        provider,
        home,
        cwd,
        claude_dir,
        codex_home,
        opencode_dir,
        None,
    )
}

fn resolve_provider_config_with_source_and_profile(
    provider: ProviderId,
    home: &Path,
    cwd: &Path,
    claude_dir: Option<&Path>,
    codex_home: Option<&Path>,
    opencode_dir: Option<&Path>,
    profile_override: Option<&str>,
) -> (EffectiveProviderConfig, ApiKeySource) {
    resolve_provider_config_with_homes(
        provider,
        home,
        cwd,
        HarnessConfigHomes {
            claude: claude_dir,
            codex: codex_home,
            opencode: opencode_dir,
            ..HarnessConfigHomes::default()
        },
        profile_override,
    )
}

fn resolve_provider_config_with_homes(
    provider: ProviderId,
    home: &Path,
    cwd: &Path,
    homes: HarnessConfigHomes<'_>,
    profile_override: Option<&str>,
) -> (EffectiveProviderConfig, ApiKeySource) {
    let file = load_config_file(home);
    let harness = read_harness_config(provider, Some(cwd), homes);
    let active = match profile_override {
        Some("") => None,
        Some(name) => file
            .as_ref()
            .and_then(|file| profile_entry(file, provider, name)),
        None => file
            .as_ref()
            .and_then(|file| active_profile_entry(file, provider)),
    };
    let file_provider = active.map(|(_, auth)| auth.clone()).or_else(|| {
        file.as_ref()
            .and_then(|file| file.providers.get(provider.as_str()))
            .cloned()
    });
    let codex_home_path = homes
        .codex
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::paths::codex_global_home);
    let codex_profile = if provider == ProviderId::Codex {
        file_provider
            .as_ref()
            .and_then(|auth| auth.codex_profile.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    } else {
        None
    };
    let codex_profile_snapshot = codex_profile
        .as_deref()
        .map(|name| codex_profile_values(&codex_home_path, name));
    let codex_profile_digest = match &codex_profile_snapshot {
        Some(Ok(values)) => Some(codex_profile_digest(&values.args)),
        Some(Err(_)) => Some("invalid".to_string()),
        None => None,
    };
    let native_profile_model = codex_profile_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.as_ref().ok())
        .and_then(|values| values.model.clone());
    let env_key_name = file_provider
        .as_ref()
        .and_then(|auth| auth.api_key_env.clone())
        .filter(|name| !name.trim().is_empty())
        .or_else(|| harness.api_key_env_name.clone())
        .unwrap_or_else(|| crate::models::api_key_env(provider).to_string());
    let profile_file_model = active
        .map(|(name, _)| format!("{}/{}", provider.as_str(), name))
        .and_then(|key| {
            file.as_ref()
                .and_then(|file| file.default_models.as_ref())
                .and_then(|models| models.get(&key))
                .cloned()
        })
        .filter(|model| !model.trim().is_empty());
    let provider_file_model = file
        .as_ref()
        .and_then(|file| file.default_models.as_ref())
        .and_then(|models| models.get(provider.as_str()))
        .cloned()
        .filter(|model| !model.trim().is_empty());

    let ambient_key = std::env::var(&env_key_name)
        .ok()
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    let mode = file_provider
        .as_ref()
        .and_then(|auth| auth.mode)
        .or(harness.auth_mode)
        .or(if ambient_key {
            Some(AuthMode::Api)
        } else {
            None
        })
        .unwrap_or(AuthMode::Subscription);

    let keychain_key = file_provider
        .as_ref()
        .and_then(|auth| auth.api_key_keychain.as_deref())
        .and_then(crate::keychain::load_cached)
        .filter(|key| !key.trim().is_empty());
    let file_key = file_provider
        .as_ref()
        .and_then(|auth| auth.api_key.clone())
        .filter(|key| !key.trim().is_empty());
    let harness_key = harness.api_key.clone().filter(|key| !key.trim().is_empty());
    let env_key = std::env::var(&env_key_name)
        .ok()
        .filter(|key| !key.trim().is_empty());
    let env_file_key = file
        .as_ref()
        .and_then(|file| file.env_file.as_deref())
        .and_then(|path| {
            crate::env_file::resolve(home, path, &env_key_name)
                .ok()
                .flatten()
        });
    let (api_key, key_source) = if keychain_key.is_some() {
        (keychain_key, ApiKeySource::Keychain)
    } else if file_key.is_some() {
        (file_key, ApiKeySource::ConfigFile)
    } else if harness_key.is_some() {
        (harness_key, ApiKeySource::HarnessConfig)
    } else if env_key.is_some() {
        (env_key, ApiKeySource::Environment)
    } else if env_file_key.is_some() {
        (env_file_key, ApiKeySource::EnvFile)
    } else {
        (None, ApiKeySource::Missing)
    };

    // agy serves one model catalog per auth mode: a subscription profile
    // reports the Gemini 4 families, while the Gemini API serves the 3.x
    // flash names. The fallback follows the catalog that belongs to the mode.
    let fallback_model = match (provider, mode) {
        (ProviderId::Antigravity, AuthMode::Api) => "gemini-3.7-flash".to_string(),
        _ => crate::models::default_model(provider).to_string(),
    };

    let (model, model_source) = if let Some(model) = profile_file_model {
        (model, ModelSource::BatonConfig)
    } else if let Some(model) = native_profile_model {
        (model.clone(), ModelSource::Harness(model))
    } else {
        resolve_effective_model(provider_file_model, harness.model, fallback_model)
    };
    let effective = EffectiveProviderConfig {
        provider,
        profile: active.map(|(name, _)| name.to_string()),
        mode,
        api_key,
        api_key_env_name: env_key_name,
        api_key_command: file_provider
            .as_ref()
            .map(|auth| auth.api_key_command.clone())
            .unwrap_or_default(),
        api_base_url: file_provider
            .as_ref()
            .and_then(|auth| auth.api_base_url.clone())
            .filter(|base| !base.trim().is_empty()),
        api_source: file_provider
            .as_ref()
            .and_then(|auth| auth.api_source.as_deref())
            .and_then(ApiSource::parse),
        api_env: file_provider
            .as_ref()
            .map(|auth| auth.api_env.clone())
            .unwrap_or_default(),
        model,
        model_source,
        permission_mode: harness.permission_mode.unwrap_or(PermissionMode::Default),
        codex_profile,
        codex_profile_digest,
    };
    (effective, key_source)
}

/// New sessions orchestrate by default. A harness is still used as the
/// coordinator, but the prompt is split into worker tasks and each worker can
/// run a different provider. Set `defaultMode` to `single` to opt out.
pub fn configured_session_mode(home: &Path) -> Option<crate::types::SessionMode> {
    load_config_file(home)
        .and_then(|file| file.default_mode)
        .and_then(|value| crate::types::SessionMode::parse(&value))
}

pub fn get_default_session_mode(home: &Path) -> crate::types::SessionMode {
    default_session_mode_with(home, None)
}

/// Locked policy value, then the user's config, then an unlocked policy
/// default, then orchestrate. Explicit per-action modes are handled by their
/// callers.
pub fn default_session_mode_with(
    home: &Path,
    managed: Option<&crate::policy::LoadedPolicy>,
) -> crate::types::SessionMode {
    if let Some(locked) = managed
        .and_then(|policy| policy.locked_string(crate::policy::SETTING_DEFAULT_MODE))
        .and_then(crate::types::SessionMode::parse)
    {
        return locked;
    }
    if let Some(configured) = configured_session_mode(home) {
        return configured;
    }
    managed
        .and_then(|policy| policy.setting_string(crate::policy::SETTING_DEFAULT_MODE))
        .and_then(crate::types::SessionMode::parse)
        .unwrap_or(crate::types::SessionMode::Orchestrate)
}

/// Chooses the harness a new thread starts on. An explicit config choice wins,
/// then an installed harness with API auth, then the first installed harness.
/// Claude remains the last resort so the missing-harness hint can explain it.
pub fn pick_default_provider(
    configured: Option<ProviderId>,
    installed: &[ProviderId],
    api: &[ProviderId],
) -> ProviderId {
    if let Some(provider) = configured {
        return provider;
    }
    let order = ProviderId::all();
    order
        .iter()
        .copied()
        .find(|provider| installed.contains(provider) && api.contains(provider))
        .or_else(|| {
            order
                .iter()
                .copied()
                .find(|provider| installed.contains(provider))
        })
        .unwrap_or(ProviderId::Claude)
}

pub fn get_default_provider(home: &Path) -> Option<ProviderId> {
    let file = load_config_file(home)?;
    file.default_provider.as_deref().and_then(ProviderId::parse)
}

pub fn resolve_config(home: &Path, cwd: &Path) -> EffectiveConfig {
    resolve_config_in(home, cwd, None, None, None)
}

pub fn resolve_config_in(
    home: &Path,
    cwd: &Path,
    claude_dir: Option<&Path>,
    codex_home: Option<&Path>,
    opencode_dir: Option<&Path>,
) -> EffectiveConfig {
    let mut providers = BTreeMap::new();
    for provider in ProviderId::all() {
        providers.insert(
            *provider,
            resolve_provider_config(*provider, home, cwd, claude_dir, codex_home, opencode_dir),
        );
    }
    EffectiveConfig { providers }
}

impl EffectiveConfig {
    pub fn for_provider(&self, provider: ProviderId) -> &EffectiveProviderConfig {
        self.providers
            .get(&provider)
            .unwrap_or_else(|| panic!("missing config for {provider}"))
    }
}

pub fn provider_auth_env(auth: &EffectiveProviderConfig) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if auth.mode == AuthMode::Api {
        let native = crate::models::native_api_key_env(auth.provider);
        let key = auth
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var(&auth.api_key_env_name)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| {
                if auth.api_key_command.is_empty() {
                    return None;
                }
                crate::secret_command::run_cached(
                    &auth.api_key_command,
                    auth.provider.as_str(),
                    &auth.api_key_env_name,
                )
                .ok()
            });
        if let Some(key) = key.as_deref() {
            // The child expects the harness-native variable even when the key
            // was read from a provider-neutral one such as CODEX_API_KEY.
            env.push((native.to_string(), key.to_string()));
        }
        if let Some(base) = auth
            .api_base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            for name in crate::models::base_url_envs(auth.provider) {
                env.push((name.to_string(), base.to_string()));
            }
        }
        // A recipe is the most specific override, so it is applied last and
        // wins a collision with the resolved key or endpoint.
        for (name, value) in &auth.api_env {
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() || value.is_empty() {
                continue;
            }
            if let Some(existing) = env.iter_mut().find(|(existing, _)| existing == name) {
                existing.1 = value.to_string();
            } else {
                env.push((name.to_string(), value.to_string()));
            }
        }
        // A configured key variable distinct from the native one names the
        // credential variable itself. The resolved key wins there, even over
        // an `apiEnv` entry of the same name, so every launch and every
        // coordinator child resolves the same credential.
        let env_name = auth.api_key_env_name.trim();
        if let Some(key) = key.as_deref() {
            if !env_name.is_empty() && env_name != native {
                match env.iter_mut().find(|(existing, _)| existing == env_name) {
                    Some(existing) => existing.1 = key.to_string(),
                    None => env.push((env_name.to_string(), key.to_string())),
                }
            }
        }
    }
    if auth.provider == ProviderId::Codex {
        // Names Baton owns never come from user `apiEnv`, with or without a
        // bound profile, so a stale pair cannot impersonate Baton's markers.
        let codex_profile_set = auth.codex_profile.is_some();
        env.retain(|(name, _)| !is_reserved_codex_api_env_name(name, codex_profile_set));
        for (name, value) in codex_profile_markers(auth) {
            env.retain(|(existing, _)| existing != &name);
            env.push((name, value));
        }
    }
    env
}

/// Every inline API key in the config file, across provider entries and every
/// named profile, trimmed and de-duplicated. A named profile that is not the
/// global active one still holds a credential a pinned thread can use, so
/// redaction must include it.
pub fn configured_api_keys(file: &BatonConfigFile) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for auth in file.providers.values().chain(
        file.profiles
            .values()
            .flat_map(|profiles| profiles.values()),
    ) {
        if let Some(key) = auth
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
        {
            if !keys.iter().any(|known| known == key) {
                keys.push(key.to_string());
            }
        }
    }
    keys
}

fn same_env_name(left: &str, right: &str) -> bool {
    let left = left.trim();
    let right = right.trim();
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

fn looks_like_credential_env_name(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    [
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "API_KEY",
        "APIKEY",
        "ACCESS_KEY",
        "PRIVATE_KEY",
    ]
    .iter()
    .any(|marker| upper.contains(marker))
        || upper.ends_with("_KEY")
        || upper == "KEY"
}

fn push_unique_redaction_key(keys: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if !value.is_empty() && !keys.iter().any(|known| known == value) {
        keys.push(value.to_string());
    }
}

fn push_api_env_redaction_keys(
    keys: &mut Vec<String>,
    api_env: &BTreeMap<String, String>,
    api_key_env: Option<&str>,
) {
    for (name, value) in api_env {
        let names_configured_key =
            api_key_env.is_some_and(|configured| same_env_name(name, configured));
        if names_configured_key || looks_like_credential_env_name(name) {
            push_unique_redaction_key(keys, value);
        }
    }
}

fn push_auth_redaction_keys(keys: &mut Vec<String>, auth: &ProviderAuthFile) {
    if let Some(key) = auth.api_key.as_deref() {
        push_unique_redaction_key(keys, key);
    }
    push_api_env_redaction_keys(keys, &auth.api_env, auth.api_key_env.as_deref());
}

/// The resolved keys and recipe credentials for every provider plus every
/// inline key and recipe credential in `home/config.json`, for redacting
/// handoff text and host events. Recipe `apiEnv` values are included only when
/// the variable names the credential source or looks credential-shaped, so a
/// base URL or feature flag is not scrubbed from normal prose.
pub fn redaction_keys(home: &Path, resolved: &EffectiveConfig) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for provider in resolved.providers.values() {
        if let Some(key) = provider.api_key.as_deref() {
            push_unique_redaction_key(&mut keys, key);
        }
        let key_env = (!provider.api_key_env_name.trim().is_empty())
            .then_some(provider.api_key_env_name.as_str());
        push_api_env_redaction_keys(&mut keys, &provider.api_env, key_env);
    }
    if let Some(file) = load_config_file(home) {
        for auth in file.providers.values().chain(
            file.profiles
                .values()
                .flat_map(|profiles| profiles.values()),
        ) {
            push_auth_redaction_keys(&mut keys, auth);
        }
    }
    keys
}

/// The sources the API picker offers, in display order.
pub const API_SOURCES: [ApiSource; 6] = [
    ApiSource::Direct,
    ApiSource::Bedrock,
    ApiSource::Vertex,
    ApiSource::Vercel,
    ApiSource::Azure,
    ApiSource::ThirdParty,
];

/// Variables a recipe owns. Rotating a recipe removes only these, so unrelated
/// gateway settings such as custom headers survive.
pub fn recipe_env_names(provider: ProviderId) -> Vec<&'static str> {
    let mut names = vec![
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "ANTHROPIC_VERTEX_PROJECT_ID",
        "CLOUD_ML_REGION",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_CLOUD_LOCATION",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "AWS_REGION",
        "AWS_PROFILE",
        "AZURE_OPENAI_ENDPOINT",
    ];
    names.extend(api_endpoint_env(provider));
    names.extend(crate::models::base_url_envs(provider));
    names
}

/// Whether a source applies to a harness. An error names the reason so the
/// picker can explain a disabled row instead of hiding it.
pub fn api_source_available(provider: ProviderId, source: ApiSource) -> Result<(), &'static str> {
    match (source, provider) {
        (ApiSource::Direct, _) => Ok(()),
        (ApiSource::Bedrock, ProviderId::Claude) => Ok(()),
        (ApiSource::Bedrock, _) => Err("Bedrock is a Claude deployment only"),
        (ApiSource::Vertex, ProviderId::Claude | ProviderId::Antigravity) => Ok(()),
        (ApiSource::Vertex, _) => Err("Vertex AI needs Claude Code or Antigravity"),
        (ApiSource::Vercel, ProviderId::Claude | ProviderId::Codex) => Ok(()),
        (ApiSource::Vercel, _) => Err("Vercel needs Claude Code or Codex"),
        (ApiSource::Azure, ProviderId::Codex) => Ok(()),
        (ApiSource::Azure, _) => Err("Azure OpenAI is wired for Codex only"),
        (ApiSource::ThirdParty, ProviderId::Cursor | ProviderId::OpenCode) => {
            Err("this harness has no custom endpoint mode")
        }
        (ApiSource::ThirdParty, _) => Ok(()),
    }
}

/// The variable a harness reads for an OpenAI or Anthropic compatible
/// endpoint when Baton cannot use the shared base-URL field.
pub fn api_endpoint_env(provider: ProviderId) -> Option<&'static str> {
    match provider {
        ProviderId::Claude => Some("ANTHROPIC_BASE_URL"),
        ProviderId::Codex => Some("OPENAI_BASE_URL"),
        _ => None,
    }
}

/// The endpoint a gateway recipe proposes. The user may edit it before saving.
pub fn api_source_default_endpoint(provider: ProviderId, source: ApiSource) -> &'static str {
    match (source, provider) {
        (ApiSource::Vercel, ProviderId::Claude) => "https://ai-gateway.vercel.sh",
        (ApiSource::Vercel, _) => "https://ai-gateway.vercel.sh/v1",
        _ => "",
    }
}

/// True when the API mode has something to run with: an inline key, a key in
/// the resolved variable, or the Bedrock recipe that relies on the AWS chain.
fn api_env_value_present(env: &BTreeMap<String, String>, name: &str) -> bool {
    env.get(name).is_some_and(|value| !value.trim().is_empty())
}

/// A key supplied by the recipe's `apiEnv` map. Azure names a second variable,
/// and only Codex reads it.
fn api_env_key_present(provider: ProviderId, env: &BTreeMap<String, String>) -> bool {
    api_env_value_present(env, crate::models::native_api_key_env(provider))
        || (provider == ProviderId::Codex && api_env_value_present(env, "AZURE_OPENAI_API_KEY"))
}

fn vertex_recipe_present(auth: &EffectiveProviderConfig) -> bool {
    if auth.api_source != Some(ApiSource::Vertex)
        || api_source_available(auth.provider, ApiSource::Vertex).is_err()
    {
        return false;
    }
    let (use_flag, project, region) = match auth.provider {
        ProviderId::Claude => (
            "CLAUDE_CODE_USE_VERTEX",
            "ANTHROPIC_VERTEX_PROJECT_ID",
            "CLOUD_ML_REGION",
        ),
        ProviderId::Antigravity => (
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
        ),
        _ => return false,
    };
    auth.api_env
        .get(use_flag)
        .is_some_and(|value| value.trim() == "1")
        && api_env_value_present(&auth.api_env, project)
        && api_env_value_present(&auth.api_env, region)
}

/// True when the API mode has something to run with: an inline key, a key in
/// the resolved variable, a recipe key, or the Bedrock or Vertex selector.
pub fn api_credentials_present(auth: &EffectiveProviderConfig) -> bool {
    if auth.api_source == Some(ApiSource::Bedrock)
        && api_source_available(auth.provider, ApiSource::Bedrock).is_ok()
        && auth
            .api_env
            .get("CLAUDE_CODE_USE_BEDROCK")
            .is_some_and(|value| value.trim() == "1")
    {
        return true;
    }
    if vertex_recipe_present(auth) {
        return true;
    }
    if auth.api_key.is_some()
        || std::env::var(&auth.api_key_env_name)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    {
        return true;
    }
    api_env_key_present(auth.provider, &auth.api_env)
}

/// True when an endpoint resolves from the entry, the recipe, or the
/// environment the harness inherits.
fn api_endpoint_present_with(
    auth: &EffectiveProviderConfig,
    ambient: impl Fn(&str) -> Option<String>,
) -> bool {
    if auth
        .api_base_url
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        return true;
    }
    let names = api_endpoint_env(auth.provider)
        .into_iter()
        .chain(crate::models::base_url_envs(auth.provider).iter().copied())
        .chain((auth.provider == ProviderId::Codex).then_some("AZURE_OPENAI_ENDPOINT"));
    names.into_iter().any(|name| {
        api_env_value_present(&auth.api_env, name)
            || ambient(name).is_some_and(|value| !value.trim().is_empty())
    })
}

pub fn api_endpoint_present(auth: &EffectiveProviderConfig) -> bool {
    api_endpoint_present_with(auth, |name| std::env::var(name).ok())
}

/// True when the saved recipe can start a turn: credentials exist and every
/// endpoint-requiring source has an endpoint the harness will read.
fn api_recipe_ready_with(
    auth: &EffectiveProviderConfig,
    ambient: impl Fn(&str) -> Option<String>,
) -> bool {
    if !api_credentials_present(auth) {
        return false;
    }
    if !matches!(
        auth.api_source,
        Some(ApiSource::Vercel | ApiSource::Azure | ApiSource::ThirdParty)
    ) {
        return true;
    }
    api_endpoint_present_with(auth, ambient)
}

pub fn api_recipe_ready(auth: &EffectiveProviderConfig) -> bool {
    api_recipe_ready_with(auth, |name| std::env::var(name).ok())
}

pub fn auth_signature(env_additions: &[(String, String)]) -> String {
    let mut entries: Vec<String> = env_additions
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    entries.sort();
    entries.join(";")
}

/// Host-facing description that names the active profile when one applies.
pub fn describe_auth_with_profile(auth: &EffectiveProviderConfig) -> String {
    let base = match auth.profile.as_deref() {
        Some(name) => format!("{} [profile {name}]", describe_auth(auth)),
        None => describe_auth(auth),
    };
    match display_codex_profile(auth.codex_profile.as_deref()) {
        Some(name) => format!("{base} (codex: {name})"),
        None => base,
    }
}

pub fn describe_auth(auth: &EffectiveProviderConfig) -> String {
    match auth.mode {
        AuthMode::Subscription => "subscription (harness login)".to_string(),
        AuthMode::Api => {
            let has_key = api_credentials_present(auth);
            let ready = api_recipe_ready(auth);
            match (has_key, ready, auth.api_source) {
                (true, true, Some(source)) => format!("api ({})", source.label()),
                (true, true, None) => format!("api ({})", auth.api_key_env_name),
                (true, false, Some(source)) => {
                    format!("api ({}, endpoint missing)", source.label())
                }
                (true, false, None) => format!("api ({})", auth.api_key_env_name),
                (false, _, _) if !auth.api_key_command.is_empty() => {
                    format!("api (command {})", auth.api_key_env_name)
                }
                (false, _, _) => format!("api (MISSING {})", auth.api_key_env_name),
            }
        }
    }
}

/// Reads a small config file for cloud CLI detection. Missing, unreadable,
/// or oversized files are ignored because this only informs picker defaults.
fn read_cloud_config(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn aws_profile_names(config: Option<&str>, credentials: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) || name.len() > 128 {
            return;
        }
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    };
    if let Some(config) = config {
        for line in config.lines() {
            let line = line.trim();
            let Some(inner) = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
            else {
                continue;
            };
            let inner = inner.trim();
            if inner == "default" {
                add("default");
            } else if let Some(profile) = inner.strip_prefix("profile") {
                if profile.starts_with(char::is_whitespace) {
                    add(profile);
                }
            }
        }
    }
    if let Some(credentials) = credentials {
        for line in credentials.lines() {
            let line = line.trim();
            let Some(inner) = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
            else {
                continue;
            };
            add(inner);
        }
    }
    names
}

/// AWS profile names found in the local AWS config and credentials files,
/// read-only and without running the AWS CLI.
pub fn detect_aws_profiles() -> Vec<String> {
    let home = crate::paths::user_home();
    let config = std::env::var_os("AWS_CONFIG_FILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".aws").join("config"));
    let credentials = std::env::var_os("AWS_SHARED_CREDENTIALS_FILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".aws").join("credentials"));
    aws_profile_names(
        read_cloud_config(&config).as_deref(),
        read_cloud_config(&credentials).as_deref(),
    )
}

fn first_nonempty_env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn gcloud_adc_paths() -> Vec<PathBuf> {
    let mut paths = vec![crate::paths::user_home()
        .join(".config")
        .join("gcloud")
        .join("application_default_credentials.json")];
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(appdata)
            .join("gcloud")
            .join("application_default_credentials.json");
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

fn gcloud_defaults_from(project: Option<String>, adc_paths: &[PathBuf]) -> (Option<String>, bool) {
    (
        project.filter(|value| !value.trim().is_empty()),
        adc_paths.iter().any(|path| path.is_file()),
    )
}

/// The detected Google Cloud project and whether default application
/// credentials exist, using environment variables and file presence only.
pub fn detect_gcloud_defaults() -> (Option<String>, bool) {
    let project = first_nonempty_env(&[
        "GOOGLE_CLOUD_PROJECT",
        "GCLOUD_PROJECT",
        "CLOUDSDK_CORE_PROJECT",
    ]);
    gcloud_defaults_from(project, &gcloud_adc_paths())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct IsolatedHomes {
        claude: PathBuf,
        codex: PathBuf,
        opencode: PathBuf,
        cursor: PathBuf,
        grok: PathBuf,
        gemini: PathBuf,
    }

    impl IsolatedHomes {
        fn new(root: &Path) -> Self {
            let base = root.join("isolated-harness-homes");
            let homes = Self {
                claude: base.join("claude"),
                codex: base.join("codex"),
                opencode: base.join("opencode"),
                cursor: base.join("cursor"),
                grok: base.join("grok"),
                gemini: base.join("gemini"),
            };
            for path in [
                &homes.claude,
                &homes.codex,
                &homes.opencode,
                &homes.cursor,
                &homes.grok,
                &homes.gemini,
            ] {
                std::fs::create_dir_all(path).unwrap();
            }
            homes
        }

        fn borrow(&self) -> HarnessConfigHomes<'_> {
            HarnessConfigHomes {
                claude: Some(&self.claude),
                codex: Some(&self.codex),
                opencode: Some(&self.opencode),
                cursor: Some(&self.cursor),
                grok: Some(&self.grok),
                gemini: Some(&self.gemini),
            }
        }
    }

    fn provider_secret_isolated(provider: ProviderId, home: &Path, cwd: &Path) -> ProviderSecret {
        let homes = IsolatedHomes::new(home);
        provider_secret_with_homes(provider, home, cwd, homes.borrow())
    }

    #[test]
    fn an_opencode_harness_model_is_the_first_turn_model() {
        let home = tempfile::tempdir().unwrap();
        let opencode = home.path().join("opencode");
        std::fs::create_dir_all(&opencode).unwrap();
        std::fs::write(
            opencode.join("opencode.json"),
            r#"{"model":"myprovider/fast"}"#,
        )
        .unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let config = resolve_provider_config(
            ProviderId::OpenCode,
            home.path(),
            &cwd,
            None,
            None,
            Some(&opencode),
        );
        assert_eq!(config.model, "myprovider/fast");
        assert_eq!(
            config.model_source,
            ModelSource::Harness("myprovider/fast".to_string())
        );
    }

    #[test]
    fn a_baton_default_model_wins_over_the_opencode_config() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"defaultModels":{"opencode":"baton/custom"}}"#,
        )
        .unwrap();
        let opencode = home.path().join("opencode");
        std::fs::create_dir_all(&opencode).unwrap();
        std::fs::write(
            opencode.join("opencode.json"),
            r#"{"model":"myprovider/fast"}"#,
        )
        .unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let config = resolve_provider_config(
            ProviderId::OpenCode,
            home.path(),
            &cwd,
            None,
            None,
            Some(&opencode),
        );
        assert_eq!(config.model, "baton/custom");
        assert_eq!(config.model_source, ModelSource::BatonConfig);
    }

    #[test]
    fn effective_model_source_distinguishes_baton_harness_and_fallback() {
        let (model, source) = resolve_effective_model(
            Some("gemini-4-carbon".to_string()),
            Some("gemini-4-neon-xhigh".to_string()),
            "gemini-4-neon".to_string(),
        );
        assert_eq!(model, "gemini-4-carbon");
        assert_eq!(source, ModelSource::BatonConfig);
        assert_eq!(source.harness_model(), None);

        let (model, source) = resolve_effective_model(
            None,
            Some("gemini-4-neon-xhigh".to_string()),
            "gemini-4-neon".to_string(),
        );
        assert_eq!(model, "gemini-4-neon-xhigh");
        assert_eq!(
            source,
            ModelSource::Harness("gemini-4-neon-xhigh".to_string())
        );
        assert_eq!(source.harness_model(), Some("gemini-4-neon-xhigh"));

        let (model, source) = resolve_effective_model(None, None, "gemini-4-neon".to_string());
        assert_eq!(model, "gemini-4-neon");
        assert_eq!(source, ModelSource::Fallback);
        assert_eq!(source.harness_model(), None);
    }

    #[test]
    fn save_preserves_extra_fields_and_private_permissions() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"notifications":{"bell":false,"desktop":true},"defaultModels":{"claude":"custom"},"claude":{"apiKeyEnv":"KEY_A","api_key":"secret","future":7},"contextWindows":{"opencode":{"qwen":131072}},"schedule":{"missedRun":"skip","future":true}}"#,
        )
        .unwrap();

        let mut file = load_config_file_strict(home.path()).unwrap().unwrap();
        file.notifications.bell = Some(true);
        save_config_file(home.path(), &file).unwrap();

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(config_path(home.path())).unwrap())
                .unwrap();
        assert_eq!(value["notifications"]["desktop"], true);
        assert_eq!(value["notifications"]["bell"], true);
        assert_eq!(value["claude"]["future"], 7);
        assert_eq!(value["claude"]["api_key"], "secret");
        assert_eq!(value["defaultModels"]["claude"], "custom");
        assert_eq!(value["contextWindows"]["opencode"]["qwen"], 131072);
        assert_eq!(value["schedule"]["missedRun"], "skip");
        assert_eq!(value["schedule"]["future"], true);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(config_path(home.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let home_mode = std::fs::metadata(home.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            assert_eq!(home_mode, 0o700);
        }
    }

    #[test]
    fn concurrent_config_updates_keep_both_changes() {
        let home = tempfile::tempdir().unwrap();
        let first = home.path().to_path_buf();
        let second = home.path().to_path_buf();
        let first = std::thread::spawn(move || {
            update_config_file(&first, true, |file| {
                file.default_provider = Some("codex".into());
                std::thread::sleep(std::time::Duration::from_millis(150));
                Ok(())
            })
            .unwrap();
        });
        let second = std::thread::spawn(move || {
            update_config_file(&second, true, |file| {
                file.notifications.bell = Some(false);
                std::thread::sleep(std::time::Duration::from_millis(150));
                Ok(())
            })
            .unwrap();
        });
        first.join().unwrap();
        second.join().unwrap();

        let file = load_config_file(home.path()).unwrap();
        assert_eq!(file.default_provider.as_deref(), Some("codex"));
        assert_eq!(file.notifications.bell, Some(false));
    }

    #[test]
    fn a_stale_save_still_loses_a_change_without_the_load_lease() {
        let home = tempfile::tempdir().unwrap();
        let mut first = load_config_file(home.path()).unwrap_or_default();
        let mut second = load_config_file(home.path()).unwrap_or_default();
        first.default_provider = Some("codex".into());
        second.notifications.bell = Some(false);
        save_config_file(home.path(), &first).unwrap();
        save_config_file(home.path(), &second).unwrap();

        let file = load_config_file(home.path()).unwrap();
        assert!(file.default_provider.is_none());
        assert_eq!(file.notifications.bell, Some(false));
    }

    #[test]
    fn a_strict_update_refuses_a_malformed_config_without_overwriting_it() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(config_path(home.path()), "{not json").unwrap();
        let error = update_config_file(home.path(), true, |file| {
            file.default_provider = Some("codex".into());
            Ok(())
        })
        .expect_err("malformed config");
        assert!(error.to_string().contains("cannot parse"), "{error}");
        assert_eq!(
            std::fs::read_to_string(config_path(home.path())).unwrap(),
            "{not json"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_config_update_uses_a_private_lock_file() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        update_config_file(home.path(), true, |_| Ok(())).unwrap();
        let mode = std::fs::metadata(home.path().join("config.lock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn theme_choice_reads_the_config_and_falls_back_to_auto() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(theme_choice(home.path()), ThemeChoice::Auto);
        std::fs::write(config_path(home.path()), r#"{"theme":"light"}"#).unwrap();
        assert_eq!(theme_choice(home.path()), ThemeChoice::Light);
        std::fs::write(config_path(home.path()), r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(theme_choice(home.path()), ThemeChoice::Dark);
        std::fs::write(config_path(home.path()), r#"{"theme":"sepia"}"#).unwrap();
        assert_eq!(theme_choice(home.path()), ThemeChoice::Auto);
        std::fs::write(config_path(home.path()), "{not json").unwrap();
        assert_eq!(theme_choice(home.path()), ThemeChoice::Auto);
    }

    #[test]
    fn send_shortcut_reads_the_config_and_falls_back_to_enter() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::Enter);
        std::fs::write(config_path(home.path()), r#"{"sendShortcut":"ctrl-enter"}"#).unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::CtrlEnter);
        std::fs::write(
            config_path(home.path()),
            r#"{"sendShortcut":"shift-enter"}"#,
        )
        .unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::ShiftEnter);
        std::fs::write(
            config_path(home.path()),
            r#"{"sendShortcut":"ctrl-enter-multiline"}"#,
        )
        .unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::CtrlEnterMultiline);
        std::fs::write(config_path(home.path()), r#"{"sendShortcut":"mod-enter"}"#).unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::CtrlEnter);
        std::fs::write(config_path(home.path()), r#"{"sendShortcut":"bogus"}"#).unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::Enter);
        std::fs::write(config_path(home.path()), "{not json").unwrap();
        assert_eq!(send_shortcut(home.path()), SendShortcut::Enter);
    }

    #[test]
    fn vim_mode_reads_the_config_and_defaults_off() {
        let home = tempfile::tempdir().unwrap();
        assert!(!vim_mode(home.path()));
        std::fs::write(config_path(home.path()), r#"{"vimMode":true}"#).unwrap();
        assert!(vim_mode(home.path()));
        std::fs::write(config_path(home.path()), r#"{"vimMode":false}"#).unwrap();
        assert!(!vim_mode(home.path()));
        std::fs::write(config_path(home.path()), r#"{"vimMode":"yes"}"#).unwrap();
        assert!(!vim_mode(home.path()));
        std::fs::write(config_path(home.path()), "{not json").unwrap();
        assert!(!vim_mode(home.path()));
    }

    #[test]
    fn schedule_missed_run_policy_parses_and_falls_back() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(missed_run_policy(home.path()), MissedRunPolicy::Coalesce);
        std::fs::write(
            config_path(home.path()),
            r#"{"schedule":{"missedRun":"skip"}}"#,
        )
        .unwrap();
        assert_eq!(missed_run_policy(home.path()), MissedRunPolicy::Skip);
        std::fs::write(
            config_path(home.path()),
            r#"{"schedule":{"missedRun":"later"}}"#,
        )
        .unwrap();
        assert_eq!(missed_run_policy(home.path()), MissedRunPolicy::Coalesce);
        std::fs::write(config_path(home.path()), "{not json").unwrap();
        assert_eq!(missed_run_policy(home.path()), MissedRunPolicy::Coalesce);
        std::fs::write(
            config_path(home.path()),
            r#"{"codex":{"api_key":"secret"},"schedule":{"missedRun":false}}"#,
        )
        .unwrap();
        assert!(load_config_file(home.path()).is_some());
        assert!(load_config_file_strict(home.path()).unwrap().is_some());
        assert_eq!(missed_run_policy(home.path()), MissedRunPolicy::Coalesce);
        assert_eq!(MissedRunPolicy::parse(" skip ").unwrap().as_str(), "skip");
    }

    #[test]
    fn policy_defaults_apply_until_the_user_config_exists() {
        let home = tempfile::tempdir().unwrap();
        let policy_root = tempfile::tempdir().unwrap();
        let policy_path = policy_root.path().join("defaults.json");
        std::fs::write(
            &policy_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":false},"notificationsBell":{"value":true,"locked":false},"scheduleMissedRun":{"value":"skip","locked":false}},"limits":{}}"#,
        )
        .unwrap();
        let defaults = crate::policy::load_from(&policy_path).unwrap();
        assert_eq!(
            default_session_mode_with(home.path(), Some(&defaults)),
            crate::types::SessionMode::Single
        );
        assert!(bell_enabled_with(home.path(), Some(&defaults)));
        assert_eq!(
            missed_run_policy_with(home.path(), Some(&defaults)),
            MissedRunPolicy::Skip
        );

        std::fs::write(
            config_path(home.path()),
            r#"{"defaultMode":"orchestrate","notifications":{"bell":false},"schedule":{"missedRun":"coalesce"}}"#,
        )
        .unwrap();
        assert_eq!(
            default_session_mode_with(home.path(), Some(&defaults)),
            crate::types::SessionMode::Orchestrate
        );
        assert!(!bell_enabled_with(home.path(), Some(&defaults)));
        assert_eq!(
            missed_run_policy_with(home.path(), Some(&defaults)),
            MissedRunPolicy::Coalesce
        );

        let locked_path = policy_root.path().join("locked.json");
        std::fs::write(
            &locked_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":true},"notificationsBell":{"value":true,"locked":true},"scheduleMissedRun":{"value":"skip","locked":true}},"limits":{}}"#,
        )
        .unwrap();
        let locked = crate::policy::load_from(&locked_path).unwrap();
        assert_eq!(
            default_session_mode_with(home.path(), Some(&locked)),
            crate::types::SessionMode::Single
        );
        assert!(bell_enabled_with(home.path(), Some(&locked)));
        assert_eq!(
            missed_run_policy_with(home.path(), Some(&locked)),
            MissedRunPolicy::Skip
        );
    }

    #[test]
    fn delete_old_tool_calls_follows_policy_lock_then_config_then_default() {
        let home = tempfile::tempdir().unwrap();
        let policy_root = tempfile::tempdir().unwrap();
        assert!(!delete_old_tool_calls_with(home.path(), None));
        let defaults_path = policy_root.path().join("defaults.json");
        std::fs::write(
            &defaults_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"deleteOldToolCalls":{"value":true,"locked":false}},"limits":{}}"#,
        )
        .unwrap();
        let defaults = crate::policy::load_from(&defaults_path).unwrap();
        assert!(delete_old_tool_calls_with(home.path(), Some(&defaults)));
        std::fs::write(config_path(home.path()), r#"{"deleteOldToolCalls":false}"#).unwrap();
        assert!(!delete_old_tool_calls_with(home.path(), Some(&defaults)));
        std::fs::write(config_path(home.path()), r#"{"deleteOldToolCalls":true}"#).unwrap();
        let locked_path = policy_root.path().join("locked.json");
        std::fs::write(
            &locked_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"deleteOldToolCalls":{"value":false,"locked":true}},"limits":{}}"#,
        )
        .unwrap();
        let locked = crate::policy::load_from(&locked_path).unwrap();
        assert!(!delete_old_tool_calls_with(home.path(), Some(&locked)));
    }

    #[test]
    fn command_overrides_replace_a_builtin_program_and_keep_leading_args() {
        let file: BatonConfigFile = serde_json::from_str(
            r#"{"commandOverrides":{"antigravity":["/opt/wrap","--profile","work"]}}"#,
        )
        .unwrap();
        assert_eq!(
            command_override(&file, ProviderId::Antigravity),
            Some((
                "/opt/wrap".to_string(),
                vec!["--profile".to_string(), "work".to_string()]
            ))
        );
        assert_eq!(command_override(&file, ProviderId::Codex), None);
    }

    #[test]
    fn command_overrides_ignore_an_empty_or_unsafe_entry() {
        for json in [
            r#"{"commandOverrides":{"antigravity":[]}}"#,
            r#"{"commandOverrides":{"antigravity":[""]}}"#,
            r#"{"commandOverrides":{"antigravity":["/bin/sh; rm -rf /"]}}"#,
            r#"{"commandOverrides":{"antigravity":["/opt/wrap","bad\u0000arg"]}}"#,
        ] {
            let file: BatonConfigFile = serde_json::from_str(json).unwrap();
            assert_eq!(
                command_override(&file, ProviderId::Antigravity),
                None,
                "{json}"
            );
        }
    }

    #[test]
    fn context_window_overrides_require_a_positive_bounded_value() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"codex":{"apiKeyEnv":"K"},"contextWindows":{"opencode":{"qwen":131072,"bad":"131072","zero":0,"huge":100000001},"grok":{"grok-4":256000}}}"#,
        )
        .unwrap();
        let file = load_config_file(home.path()).unwrap();
        assert_eq!(
            file.providers["codex"].api_key_env.as_deref(),
            Some("K"),
            "a malformed window entry does not cost unrelated config"
        );
        assert!(load_config_file_strict(home.path()).is_ok());
        assert_eq!(
            context_window_override(&file, ProviderId::OpenCode, "qwen"),
            Some(131072)
        );
        assert_eq!(
            context_window_override(&file, ProviderId::Grok, "grok-4"),
            Some(256000)
        );
        assert_eq!(
            context_window_override(&file, ProviderId::OpenCode, "zero"),
            None
        );
        assert_eq!(
            context_window_override(&file, ProviderId::OpenCode, "bad"),
            None
        );
        assert_eq!(
            context_window_override(&file, ProviderId::OpenCode, "huge"),
            None
        );
        assert_eq!(
            context_window_override(&file, ProviderId::Cursor, "qwen"),
            None
        );
        assert_eq!(
            context_window_override(&file, ProviderId::OpenCode, "  qwen  "),
            Some(131072)
        );
    }

    #[test]
    fn explicit_default_wins_even_when_missing() {
        assert_eq!(
            pick_default_provider(Some(ProviderId::Cursor), &[], &[]),
            ProviderId::Cursor
        );
    }

    #[test]
    fn installed_api_provider_beats_subscription_provider() {
        assert_eq!(
            pick_default_provider(
                None,
                &[ProviderId::Claude, ProviderId::Codex],
                &[ProviderId::Codex]
            ),
            ProviderId::Codex
        );
    }

    #[test]
    fn falls_back_to_the_first_installed_provider() {
        assert_eq!(
            pick_default_provider(None, &[ProviderId::OpenCode], &[]),
            ProviderId::OpenCode
        );
    }

    #[test]
    fn falls_back_to_claude_when_nothing_is_installed() {
        assert_eq!(pick_default_provider(None, &[], &[]), ProviderId::Claude);
    }

    #[test]
    fn provider_secret_reports_the_winning_source_without_the_key() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.json");
        std::fs::write(
            &path,
            r#"{"codex":{"mode":"api","api_key":"config-secret-value","api_key_env":"BATON_TEST_SECRET_CONFIG_KEY"}}"#,
        )
        .unwrap();

        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::ConfigFile);
        assert_eq!(secret.profile, None);
        assert!(secret.key_present);
        assert_eq!(secret.key_variable, "BATON_TEST_SECRET_CONFIG_KEY");
        assert!(!format!("{secret:?}").contains("config-secret-value"));

        std::fs::write(
            &path,
            r#"{"cursor":{"mode":"api","apiKeyEnv":"BATON_TEST_SECRET_SOURCE_KEY"}}"#,
        )
        .unwrap();
        std::env::set_var("BATON_TEST_SECRET_SOURCE_KEY", "environment-secret-value");
        let secret = provider_secret_isolated(ProviderId::Cursor, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Environment);
        assert!(secret.key_present);
        assert_eq!(secret.key_variable, "BATON_TEST_SECRET_SOURCE_KEY");
        assert!(!format!("{secret:?}").contains("environment-secret-value"));

        std::env::remove_var("BATON_TEST_SECRET_SOURCE_KEY");
        let secret = provider_secret_isolated(ProviderId::Cursor, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Missing);
        assert!(!secret.key_present);
    }

    #[test]
    fn an_env_file_supplies_a_key_after_the_environment() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join("env");
        std::fs::write(&env_path, "BATON_TEST_ENV_FILE_KEY=file-secret-value\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        std::fs::write(
            config_path(home.path()),
            format!(
                r#"{{"envFile":"{}","codex":{{"mode":"api","apiKeyEnv":"BATON_TEST_ENV_FILE_KEY"}}}}"#,
                env_path.display()
            ),
        )
        .unwrap();
        std::env::remove_var("BATON_TEST_ENV_FILE_KEY");

        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::EnvFile);
        assert!(secret.key_present);
        assert!(secret.env_file_warning.is_none());
        assert!(!format!("{secret:?}").contains("file-secret-value"));

        std::env::set_var("BATON_TEST_ENV_FILE_KEY", "environment-secret-value");
        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Environment);
        assert!(!format!("{secret:?}").contains("environment-secret-value"));
        std::env::remove_var("BATON_TEST_ENV_FILE_KEY");
    }

    #[test]
    fn an_unusable_env_file_is_reported_without_a_value() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join("env");
        std::fs::write(&env_path, "BATON_TEST_ENV_FILE_BAD_KEY=file-secret-value\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        std::fs::write(
            config_path(home.path()),
            format!(
                r#"{{"envFile":"{}","grok":{{"mode":"api","apiKeyEnv":"BATON_TEST_ENV_FILE_BAD_KEY"}}}}"#,
                env_path.display()
            ),
        )
        .unwrap();
        std::env::remove_var("BATON_TEST_ENV_FILE_BAD_KEY");

        let secret = provider_secret_isolated(ProviderId::Grok, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Missing);
        assert!(!secret.key_present);
        let warning = secret.env_file_warning.unwrap_or_default();
        #[cfg(unix)]
        assert!(warning.contains("readable by other users"), "{warning}");
        #[cfg(not(unix))]
        assert!(warning.is_empty(), "{warning}");
        assert!(!warning.contains("file-secret-value"));
    }

    #[test]
    fn env_file_is_a_top_level_key_not_a_provider_entry() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"envFile":"/tmp/baton-test-env","codex":{"mode":"api"}}"#,
        )
        .unwrap();
        let file = load_config_file_strict(home.path()).unwrap().unwrap();
        assert_eq!(file.env_file.as_deref(), Some("/tmp/baton-test-env"));
        assert!(!file.providers.contains_key("envFile"));
        assert!(file.providers.contains_key("codex"));
    }

    #[cfg(unix)]
    #[test]
    fn a_key_command_supplies_the_api_key_lazily() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"codex":{"mode":"api","apiKeyEnv":"BATON_TEST_COMMAND_KEY","apiKeyCommand":["sh","-c","printf command-secret-value"]}}"#,
        )
        .unwrap();
        std::env::remove_var("BATON_TEST_COMMAND_KEY");
        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Command);
        assert!(secret.key_present);
        assert!(secret.command_warning.is_none());
        assert!(!format!("{secret:?}").contains("command-secret-value"));
        let auth = resolve_provider_config_pinned(
            ProviderId::Codex,
            home.path(),
            home.path(),
            None,
            None,
            None,
            None,
        );
        assert!(describe_auth(&auth).contains("command"));
        let env = provider_auth_env(&auth);
        assert!(env.contains(&(
            crate::models::native_api_key_env(ProviderId::Codex).to_string(),
            "command-secret-value".to_string()
        )));
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_key_command_reports_without_the_output() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"grok":{"mode":"api","apiKeyEnv":"BATON_TEST_COMMAND_BAD_KEY","apiKeyCommand":["sh","-c","printf command-secret-value; exit 7"]}}"#,
        )
        .unwrap();
        std::env::remove_var("BATON_TEST_COMMAND_BAD_KEY");
        let secret = provider_secret_isolated(ProviderId::Grok, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Missing);
        assert!(!secret.key_present);
        let warning = secret.command_warning.unwrap_or_default();
        assert!(warning.contains("exited 7"), "{warning}");
        assert!(!warning.contains("command-secret-value"));
    }

    #[cfg(unix)]
    #[test]
    fn an_environment_key_skips_the_key_command() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("command-ran");
        std::fs::write(
            config_path(home.path()),
            format!(
                r#"{{"cursor":{{"mode":"api","apiKeyEnv":"BATON_TEST_COMMAND_SKIP_KEY","apiKeyCommand":["sh","-c","printf x >> {}; printf command-secret"]}}}}"#,
                log.display()
            ),
        )
        .unwrap();
        std::env::set_var("BATON_TEST_COMMAND_SKIP_KEY", "environment-value");
        let secret = provider_secret_isolated(ProviderId::Cursor, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Environment);
        assert!(
            !log.exists(),
            "the command must not run when the environment has the key"
        );
        std::env::remove_var("BATON_TEST_COMMAND_SKIP_KEY");
    }

    #[cfg(unix)]
    #[test]
    fn an_invalid_key_command_is_refused_before_a_turn() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"codex":{"mode":"api","apiKeyCommand":[""]}}"#,
        )
        .unwrap();
        let error = validate_provider_overrides(home.path()).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("apiKeyCommand"), "{text}");
        assert!(text.contains("empty program"), "{text}");
    }

    #[test]
    fn a_keychain_account_wins_the_inline_key_and_reports_its_source() {
        let home = tempfile::tempdir().unwrap();
        let account = "codex-keychain-test";
        crate::keychain::remember_for_test(account, Some("keychain-secret-value"));
        std::fs::write(
            config_path(home.path()),
            format!(
                r#"{{"codex":{{"mode":"api","apiKeyKeychain":"{account}","api_key":"inline-secret-value"}}}}"#
            ),
        )
        .unwrap();

        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Keychain);
        assert!(secret.key_present);
        assert!(!format!("{secret:?}").contains("keychain-secret-value"));
        assert!(!format!("{secret:?}").contains("inline-secret-value"));
        crate::keychain::forget_for_test(account);
    }

    #[test]
    fn a_missing_keychain_account_reports_no_key() {
        let home = tempfile::tempdir().unwrap();
        let account = "codex-keychain-missing-test";
        crate::keychain::remember_for_test(account, None);
        std::fs::write(
            config_path(home.path()),
            format!(
                r#"{{"codex":{{"mode":"api","apiKeyKeychain":"{account}","apiKeyEnv":"BATON_TEST_ABSENT_KEYCHAIN_KEY"}}}}"#
            ),
        )
        .unwrap();

        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Missing);
        assert!(!secret.key_present);
        crate::keychain::forget_for_test(account);
    }

    #[test]
    fn an_active_profile_supplies_the_effective_provider_entry() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{
                "codex": {"mode": "subscription", "apiKeyEnv": "BASE_KEY"},
                "activeProfiles": {"codex": "work"},
                "profiles": {"codex": {"work": {"mode": "api", "api_key": "profile-key", "apiKeyEnv": "PROFILE_KEY"}}}
            }"#,
        )
        .unwrap();
        for name in ["claude-empty", "codex-empty", "opencode-empty"] {
            std::fs::create_dir_all(home.path().join(name)).unwrap();
        }
        let resolved = resolve_config_in(
            home.path(),
            home.path(),
            Some(&home.path().join("claude-empty")),
            Some(&home.path().join("codex-empty")),
            Some(&home.path().join("opencode-empty")),
        );
        let config = resolved.for_provider(ProviderId::Codex);
        assert_eq!(config.profile.as_deref(), Some("work"));
        assert_eq!(config.mode, AuthMode::Api);
        assert_eq!(config.api_key.as_deref(), Some("profile-key"));
        assert_eq!(config.api_key_env_name, "PROFILE_KEY");
        assert_eq!(
            describe_auth_with_profile(config),
            "api (PROFILE_KEY) [profile work]"
        );
    }

    #[test]
    fn a_pinned_profile_overrides_the_global_choice() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{
                "codex": {"mode": "subscription", "api_key": "base-key"},
                "activeProfiles": {"codex": "personal"},
                "profiles": {"codex": {
                    "work": {"mode": "api", "api_key": "work-key", "apiKeyEnv": "WORK_KEY"},
                    "personal": {"mode": "api", "api_key": "personal-key", "apiKeyEnv": "PERSONAL_KEY"}
                }}
            }"#,
        )
        .unwrap();
        for name in ["claude-empty", "codex-empty", "opencode-empty"] {
            std::fs::create_dir_all(home.path().join(name)).unwrap();
        }
        let resolve = |profile: Option<&str>| {
            resolve_provider_config_pinned(
                ProviderId::Codex,
                home.path(),
                home.path(),
                Some(&home.path().join("claude-empty")),
                Some(&home.path().join("codex-empty")),
                Some(&home.path().join("opencode-empty")),
                profile,
            )
        };

        let work = resolve(Some("work"));
        assert_eq!(work.profile.as_deref(), Some("work"));
        assert_eq!(work.api_key.as_deref(), Some("work-key"));
        assert_eq!(work.api_key_env_name, "WORK_KEY");

        let personal = resolve(None);
        assert_eq!(personal.profile.as_deref(), Some("personal"));
        assert_eq!(personal.api_key.as_deref(), Some("personal-key"));

        let default = resolve(Some(""));
        assert_eq!(default.profile, None);
        assert_eq!(default.mode, AuthMode::Subscription);
        assert_eq!(default.api_key.as_deref(), Some("base-key"));

        let missing = resolve(Some("ghost"));
        assert_eq!(missing.profile, None);
        assert_eq!(missing.mode, AuthMode::Subscription);
    }

    #[test]
    fn a_profile_model_overrides_the_provider_default() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{
                "defaultModels": {
                    "codex": "provider-model",
                    "codex/work": "work-model",
                    "codex/blank": "   "
                },
                "activeProfiles": {"codex": "personal"},
                "profiles": {"codex": {
                    "work": {"mode": "subscription"},
                    "personal": {"mode": "subscription"},
                    "blank": {"mode": "subscription"}
                }}
            }"#,
        )
        .unwrap();
        for name in ["claude-empty", "codex-empty", "opencode-empty"] {
            std::fs::create_dir_all(home.path().join(name)).unwrap();
        }
        let resolve = |profile: Option<&str>| {
            resolve_provider_config_pinned(
                ProviderId::Codex,
                home.path(),
                home.path(),
                Some(&home.path().join("claude-empty")),
                Some(&home.path().join("codex-empty")),
                Some(&home.path().join("opencode-empty")),
                profile,
            )
        };

        assert_eq!(resolve(None).model, "provider-model");
        assert_eq!(resolve(Some("work")).model, "work-model");
        assert_eq!(
            resolve(Some("blank")).model,
            "provider-model",
            "a blank profile model falls back to the provider default"
        );
        assert_eq!(resolve(Some("")).model, "provider-model");
    }

    #[test]
    fn antigravity_defaults_follow_the_auth_mode_catalog() {
        let home = tempfile::tempdir().unwrap();
        let homes = IsolatedHomes::new(home.path());
        std::fs::write(
            config_path(home.path()),
            r#"{
                "antigravity": {"mode": "subscription"},
                "profiles": {"antigravity": {
                    "api": {"mode": "api", "api_key": "gateway-key"}
                }}
            }"#,
        )
        .unwrap();
        let resolve = |profile: Option<&str>| {
            resolve_provider_config_with_homes(
                ProviderId::Antigravity,
                home.path(),
                home.path(),
                homes.borrow(),
                profile,
            )
            .0
        };

        assert_eq!(
            resolve(None).model,
            "gemini-4-neon",
            "a subscription profile serves the ACP families"
        );
        assert_eq!(
            resolve(Some("api")).model,
            "gemini-3.7-flash",
            "an API profile serves the Gemini API names"
        );

        std::fs::write(
            config_path(home.path()),
            r#"{
                "antigravity": {"mode": "subscription"},
                "defaultModels": {"antigravity": "chosen-family"},
                "profiles": {"antigravity": {
                    "api": {"mode": "api", "api_key": "gateway-key"}
                }}
            }"#,
        )
        .unwrap();
        assert_eq!(resolve(None).model, "chosen-family");
        assert_eq!(resolve(Some("api")).model, "chosen-family");
    }

    #[test]
    fn explicit_harness_homes_do_not_read_another_gemini_home() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"antigravity":{"mode":"subscription"}}"#,
        )
        .unwrap();
        let developer_gemini = home.path().join("developer-gemini");
        std::fs::create_dir_all(developer_gemini.join("antigravity-cli")).unwrap();
        std::fs::write(
            developer_gemini.join("antigravity-cli/settings.json"),
            r#"{"model":"Claude Opus 5.5"}"#,
        )
        .unwrap();
        let isolated = IsolatedHomes::new(home.path());

        let hidden = resolve_provider_config_with_homes(
            ProviderId::Antigravity,
            home.path(),
            home.path(),
            isolated.borrow(),
            None,
        )
        .0;
        assert_eq!(hidden.model, "gemini-4-neon");
        assert_eq!(hidden.model_source, ModelSource::Fallback);

        let exposed = resolve_provider_config_with_homes(
            ProviderId::Antigravity,
            home.path(),
            home.path(),
            HarnessConfigHomes {
                gemini: Some(&developer_gemini),
                ..isolated.borrow()
            },
            None,
        )
        .0;
        assert_eq!(exposed.model, "claude-opus-5-5");
        assert_eq!(
            exposed.model_source,
            ModelSource::Harness("claude-opus-5-5".to_string())
        );
    }

    #[test]
    fn a_missing_or_unsafe_active_profile_falls_back_to_the_provider_entry() {
        let home = tempfile::tempdir().unwrap();
        for active in ["ghost", "../work", ""] {
            std::fs::write(
                config_path(home.path()),
                format!(
                    r#"{{
                        "codex": {{"mode": "subscription", "api_key": "base-key"}},
                        "activeProfiles": {{"codex": "{active}"}},
                        "profiles": {{"codex": {{"work": {{"mode": "api", "api_key": "profile-key"}}}}}}
                    }}"#
                ),
            )
            .unwrap();
            let resolved = resolve_config_in(home.path(), home.path(), None, None, None);
            let config = resolved.for_provider(ProviderId::Codex);
            assert_eq!(config.profile, None, "{active:?} must not apply");
            assert_eq!(config.mode, AuthMode::Subscription);
            assert_eq!(config.api_key.as_deref(), Some("base-key"));
        }
    }

    #[test]
    fn a_profile_switch_moves_the_auth_write_target_and_survives_a_save() {
        let mut file: BatonConfigFile = serde_json::from_str(
            r#"{
                "codex": {"mode": "api", "api_key": "base-key"},
                "profiles": {"codex": {"work": {"mode": "subscription"}}}
            }"#,
        )
        .unwrap();
        set_active_profile(&mut file, ProviderId::Codex, Some("work")).unwrap();
        set_provider_mode(&mut file, ProviderId::Codex, AuthMode::Subscription);
        assert_eq!(file.providers["codex"].mode, Some(AuthMode::Api));
        assert_eq!(
            file.profiles["codex"]["work"].mode,
            Some(AuthMode::Subscription)
        );

        let home = tempfile::tempdir().unwrap();
        save_config_file(home.path(), &file).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(config_path(home.path())).unwrap())
                .unwrap();
        assert_eq!(saved["activeProfiles"]["codex"], "work");
        assert_eq!(saved["profiles"]["codex"]["work"]["mode"], "subscription");

        set_active_profile(&mut file, ProviderId::Codex, None).unwrap();
        set_provider_mode(&mut file, ProviderId::Codex, AuthMode::Subscription);
        assert_eq!(file.providers["codex"].mode, Some(AuthMode::Subscription));
        assert!(!file.active_profiles.contains_key("codex"));
    }

    #[test]
    fn set_active_profile_requires_a_defined_safe_profile() {
        let mut file: BatonConfigFile =
            serde_json::from_str(r#"{"profiles": {"codex": {"work": {"mode": "api"}}}}"#).unwrap();
        let unsafe_name = set_active_profile(&mut file, ProviderId::Codex, Some("../work"))
            .unwrap_err()
            .to_string();
        assert!(unsafe_name.contains("profile names use"), "{unsafe_name}");
        let missing = set_active_profile(&mut file, ProviderId::Codex, Some("ghost"))
            .unwrap_err()
            .to_string();
        assert!(missing.contains("has no profile ghost"), "{missing}");
        set_active_profile(&mut file, ProviderId::Codex, Some("work")).unwrap();
        assert_eq!(file.active_profiles["codex"], "work");
        assert_eq!(
            profile_names(&file, ProviderId::Codex),
            vec!["work".to_string()]
        );
    }

    #[test]
    fn remove_profile_clears_the_active_choice_and_prunes_the_provider() {
        let mut file: BatonConfigFile = serde_json::from_str(
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"mode":"api"},"personal":{"mode":"subscription"}},"claude":{"lab":{"mode":"api"}}},"defaultModels":{"codex/work":"gateway-model","codex":"base-model","claude/lab":"lab-model"}}"#,
        )
        .unwrap();
        assert!(remove_profile(&mut file, ProviderId::Codex, "work").unwrap());
        assert!(!file.active_profiles.contains_key("codex"));
        assert_eq!(
            profile_names(&file, ProviderId::Codex),
            vec!["personal".to_string()]
        );
        let models = file.default_models.as_ref().unwrap();
        assert!(!models.contains_key("codex/work"));
        assert_eq!(models.get("codex").map(String::as_str), Some("base-model"));
        assert_eq!(
            models.get("claude/lab").map(String::as_str),
            Some("lab-model")
        );
        assert_eq!(
            profile_names(&file, ProviderId::Claude),
            vec!["lab".to_string()],
            "another provider's profiles are untouched"
        );
        let missing = remove_profile(&mut file, ProviderId::Codex, "work")
            .unwrap_err()
            .to_string();
        assert!(missing.contains("has no profile work"), "{missing}");
        assert!(!remove_profile(&mut file, ProviderId::Codex, "personal").unwrap());
        assert!(
            !file.profiles.contains_key("codex"),
            "an empty provider map is pruned"
        );
        let reserved = remove_profile(&mut file, ProviderId::Codex, "default")
            .unwrap_err()
            .to_string();
        assert!(
            reserved.contains("default names the provider entry"),
            "{reserved}"
        );
    }

    #[test]
    fn rename_profile_moves_the_entry_active_choice_and_default_model() {
        let mut file: BatonConfigFile = serde_json::from_str(
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"mode":"api","apiKeyEnv":"WORK_KEY"},"personal":{"mode":"subscription"}}},"defaultModels":{"codex/work":"gateway-model","codex":"base-model"}}"#,
        )
        .unwrap();
        rename_profile(&mut file, ProviderId::Codex, "work", "office").unwrap();
        assert!(!file.profiles["codex"].contains_key("work"));
        assert_eq!(
            file.profiles["codex"]["office"].api_key_env.as_deref(),
            Some("WORK_KEY")
        );
        assert!(file.profiles["codex"].contains_key("personal"));
        assert_eq!(file.active_profiles["codex"], "office");
        let models = file.default_models.as_ref().unwrap();
        assert!(!models.contains_key("codex/work"));
        assert_eq!(
            models.get("codex/office").map(String::as_str),
            Some("gateway-model")
        );
        assert_eq!(models.get("codex").map(String::as_str), Some("base-model"));

        let duplicate = rename_profile(&mut file, ProviderId::Codex, "office", "personal")
            .unwrap_err()
            .to_string();
        assert!(
            duplicate.contains("already has a profile named personal"),
            "{duplicate}"
        );
        let same = rename_profile(&mut file, ProviderId::Codex, "office", "office")
            .unwrap_err()
            .to_string();
        assert!(same.contains("same as the old name"), "{same}");
        let unsafe_name = rename_profile(&mut file, ProviderId::Codex, "office", "../escape")
            .unwrap_err()
            .to_string();
        assert!(unsafe_name.contains("profile names use"), "{unsafe_name}");
        let reserved = rename_profile(&mut file, ProviderId::Codex, "office", "default")
            .unwrap_err()
            .to_string();
        assert!(
            reserved.contains("default names the provider entry"),
            "{reserved}"
        );
        let missing = rename_profile(&mut file, ProviderId::Codex, "missing", "other")
            .unwrap_err()
            .to_string();
        assert!(missing.contains("has no profile missing"), "{missing}");
    }

    #[test]
    fn scoped_auth_entry_targets_the_provider_entry_and_named_profiles() {
        let mut file: BatonConfigFile = serde_json::from_str(
            r#"{"codex":{"mode":"api","apiKeyEnv":"BASE_KEY"},"profiles":{"codex":{"work":{"mode":"api","apiKeyEnv":"WORK_KEY"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            scoped_auth_entry(&file, ProviderId::Codex, "default")
                .and_then(|auth| auth.api_key_env.as_deref()),
            Some("BASE_KEY")
        );
        assert_eq!(
            scoped_auth_entry(&file, ProviderId::Codex, "work")
                .and_then(|auth| auth.api_key_env.as_deref()),
            Some("WORK_KEY")
        );
        assert!(scoped_auth_entry(&file, ProviderId::Codex, "ghost").is_none());
        assert!(scoped_auth_entry(&file, ProviderId::Codex, "../work").is_none());

        scoped_auth_entry_mut(&mut file, ProviderId::Codex, "work")
            .unwrap()
            .api_key_env = Some("NEXT_KEY".into());
        assert_eq!(
            file.profiles["codex"]["work"].api_key_env.as_deref(),
            Some("NEXT_KEY")
        );
        scoped_auth_entry_mut(&mut file, ProviderId::Codex, "default")
            .unwrap()
            .api_key_env = Some("NEXT_BASE".into());
        assert_eq!(
            file.providers["codex"].api_key_env.as_deref(),
            Some("NEXT_BASE")
        );
        assert!(scoped_auth_entry_mut(&mut file, ProviderId::Codex, "ghost").is_none());

        let mut empty = BatonConfigFile::default();
        scoped_auth_entry_mut(&mut empty, ProviderId::Grok, "default")
            .unwrap()
            .api_base_url = Some("https://gateway.test".into());
        assert_eq!(
            empty.providers["grok"].api_base_url.as_deref(),
            Some("https://gateway.test")
        );
    }

    #[test]
    fn key_variable_inline_key_and_endpoint_normalizers_reject_bad_values() {
        assert_eq!(
            normalize_key_variable("  WORK_KEY  ").unwrap().as_deref(),
            Some("WORK_KEY")
        );
        assert_eq!(normalize_key_variable("   ").unwrap(), None);
        let error = normalize_key_variable("9BAD").unwrap_err().to_string();
        assert!(error.contains("key variables use"), "{error}");

        assert_eq!(
            normalize_inline_api_key(" sk-test_123\n ")
                .unwrap()
                .as_deref(),
            Some("sk-test_123")
        );
        assert_eq!(normalize_inline_api_key(" ").unwrap(), None);
        let error = normalize_inline_api_key("two words")
            .unwrap_err()
            .to_string();
        assert!(error.contains("spaces or control"), "{error}");
        let error = normalize_inline_api_key("line\nbreak")
            .unwrap_err()
            .to_string();
        assert!(error.contains("spaces or control"), "{error}");

        assert_eq!(
            normalize_custom_endpoint(" https://gateway.test/v1 ")
                .unwrap()
                .as_deref(),
            Some("https://gateway.test/v1")
        );
        assert_eq!(normalize_custom_endpoint("").unwrap(), None);
        let error = normalize_custom_endpoint("gateway.test")
            .unwrap_err()
            .to_string();
        assert!(error.contains("absolute http or https URL"), "{error}");
        let error = normalize_custom_endpoint("ftp://gateway.test")
            .unwrap_err()
            .to_string();
        assert!(error.contains("start with http"), "{error}");
    }

    #[test]
    fn default_is_reserved_for_the_provider_entry() {
        let mut file: BatonConfigFile = serde_json::from_str(
            r#"{"activeProfiles":{"codex":"default"},"profiles":{"codex":{"default":{"mode":"api"}}}}"#,
        )
        .unwrap();
        assert!(active_profile_entry(&file, ProviderId::Codex).is_none());
        assert!(profile_names(&file, ProviderId::Codex).is_empty());
        let error = set_active_profile(&mut file, ProviderId::Codex, Some("default"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("default names the provider entry"),
            "{error}"
        );
    }

    #[test]
    fn profile_endpoints_follow_the_harness_capability() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"profiles": {"cursor": {"work": {"apiBaseUrl": "https://example.test"}}}}"#,
        )
        .unwrap();
        let error = validate_provider_overrides(home.path()).unwrap_err();
        assert!(error.to_string().contains("Cursor profile work"), "{error}");

        std::fs::write(
            config_path(home.path()),
            r#"{"profiles": {"grok": {"work": {"apiBaseUrl": "https://example.test"}}}}"#,
        )
        .unwrap();
        assert!(validate_provider_overrides(home.path()).is_ok());
    }

    #[test]
    fn debug_output_redacts_provider_keys() {
        let mut providers = BTreeMap::new();
        providers.insert(
            "codex".to_string(),
            ProviderAuthFile {
                mode: Some(AuthMode::Api),
                api_key: Some("sk-debug-secret-123456".to_string()),
                ..Default::default()
            },
        );
        let file = BatonConfigFile {
            providers,
            ..Default::default()
        };
        let text = format!("{file:?}");
        assert!(!text.contains("sk-debug-secret-123456"), "{text}");
        assert!(text.contains("[redacted]"), "{text}");

        let effective = EffectiveProviderConfig {
            provider: ProviderId::Codex,
            profile: None,
            mode: AuthMode::Api,
            api_key: Some("sk-debug-secret-123456".to_string()),
            api_key_env_name: "OPENAI_API_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: None,
            api_env: Default::default(),
            model: "gpt-6.1-sol".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        let text = format!("{effective:?}");
        assert!(!text.contains("sk-debug-secret-123456"), "{text}");
        assert!(text.contains("[redacted]"), "{text}");
    }

    #[test]
    fn api_env_round_trips_and_debug_masks_every_value() {
        let file: BatonConfigFile = serde_json::from_str(
            r#"{"claude":{"mode":"api","apiSource":"bedrock","apiEnv":{"CLAUDE_CODE_USE_BEDROCK":"1","AWS_REGION":"us-east-1"}}}"#,
        )
        .unwrap();
        let entry = &file.providers["claude"];
        assert_eq!(entry.api_source.as_deref(), Some("bedrock"));
        assert_eq!(
            entry.api_env.get("AWS_REGION").map(String::as_str),
            Some("us-east-1")
        );
        let text = format!("{entry:?}");
        assert!(!text.contains("us-east-1"), "{text}");
        assert!(text.contains("AWS_REGION"), "{text}");
        let written = serde_json::to_string(&file).unwrap();
        assert!(written.contains("\"apiEnv\""), "{written}");
        assert!(written.contains("us-east-1"), "{written}");
    }

    #[test]
    fn api_env_reaches_the_child_and_wins_a_collision() {
        let mut api_env = BTreeMap::new();
        api_env.insert(
            "OPENAI_BASE_URL".to_string(),
            "https://gw.test/v1".to_string(),
        );
        api_env.insert("OPENAI_API_KEY".to_string(), "gateway-key".to_string());
        let auth = EffectiveProviderConfig {
            provider: ProviderId::Codex,
            profile: None,
            mode: AuthMode::Api,
            api_key: Some("inline-key".to_string()),
            api_key_env_name: "OPENAI_API_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: Some(ApiSource::ThirdParty),
            api_env,
            model: "gpt-6.2-sol".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        let env = provider_auth_env(&auth);
        assert!(env.contains(&(
            "OPENAI_BASE_URL".to_string(),
            "https://gw.test/v1".to_string()
        )));
        let key = env
            .iter()
            .rev()
            .find(|(name, _)| name == "OPENAI_API_KEY")
            .unwrap();
        assert_eq!(key.1, "gateway-key");
        assert_eq!(
            env.iter()
                .filter(|(name, _)| name == "OPENAI_API_KEY")
                .count(),
            1
        );
    }

    #[test]
    fn provider_auth_env_keeps_the_resolved_key_under_a_distinct_api_key_env() {
        let mut api_env = BTreeMap::new();
        api_env.insert("LITELLM_API_KEY".to_string(), "recipe-shadow".to_string());
        api_env.insert(
            "OPENAI_BASE_URL".to_string(),
            "https://gw.test/v1".to_string(),
        );
        let mut auth = codex_auth(AuthMode::Api, api_env, None, None);
        auth.api_key_env_name = "LITELLM_API_KEY".to_string();
        let env = provider_auth_env(&auth);
        assert!(
            env.contains(&("OPENAI_API_KEY".to_string(), "resolved-key".to_string())),
            "{env:?}"
        );
        assert!(
            env.contains(&("LITELLM_API_KEY".to_string(), "resolved-key".to_string())),
            "the resolved key stays authoritative for a distinct key variable: {env:?}"
        );
        assert_eq!(
            env.iter()
                .filter(|(name, _)| name == "LITELLM_API_KEY")
                .count(),
            1
        );
        assert!(
            env.contains(&(
                "OPENAI_BASE_URL".to_string(),
                "https://gw.test/v1".to_string()
            )),
            "other recipe entries still reach the child: {env:?}"
        );
        // A recipe still wins when it collides with the native key variable.
        let mut native_recipe = BTreeMap::new();
        native_recipe.insert("OPENAI_API_KEY".to_string(), "gateway-key".to_string());
        let native = provider_auth_env(&codex_auth(AuthMode::Api, native_recipe, None, None));
        assert!(native.contains(&("OPENAI_API_KEY".to_string(), "gateway-key".to_string())));
    }

    #[test]
    fn redaction_keys_include_inactive_named_profiles() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        write_config_json(
            home.path(),
            r#"{"activeProfiles":{"codex":"work","grok":"active"},"profiles":{"codex":{"work":{"mode":"subscription"},"personal":{"mode":"api","api_key":"personal-secret-key"}},"grok":{"active":{"mode":"api","api_key":"grok-active-key"}}},"grok":{"mode":"api","api_key":"grok-entry-secret-key"}}"#,
        );
        let resolved = resolve_config(home.path(), &cwd);
        let keys = redaction_keys(home.path(), &resolved);
        assert!(keys.iter().any(|key| key == "grok-active-key"), "{keys:?}");
        assert!(
            keys.iter().any(|key| key == "personal-secret-key"),
            "an inactive named profile key must be redacted: {keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "grok-entry-secret-key"),
            "a provider entry shadowed by an active profile must be redacted: {keys:?}"
        );
    }

    #[test]
    fn redaction_keys_include_recipe_api_env_credentials() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        write_config_json(
            home.path(),
            r#"{
                "activeProfiles":{"codex":"active","claude":"work"},
                "profiles":{
                    "codex":{
                        "active":{"mode":"api","apiKeyEnv":"OPENAI_API_KEY","apiEnv":{"OPENAI_API_KEY":"active-openai-secret","OPENAI_BASE_URL":"https://gateway.example/v1"}},
                        "inactive":{"mode":"api","apiKeyEnv":"CUSTOM_CREDENTIAL","apiEnv":{"LITELLM_API_KEY":"inactive-litellm-secret","CUSTOM_CREDENTIAL":"inactive-custom-secret","FEATURE_FLAG":"non-secret-value-long-enough"}}
                    },
                    "claude":{
                        "work":{"mode":"api","apiEnv":{"ANTHROPIC_AUTH_TOKEN":"claude-auth-token-secret","FEATURE_FLAG":"1"}}
                    }
                },
                "grok":{"mode":"api","apiKeyEnv":"GROK_API_KEY","apiEnv":{"GROK_API_KEY":"entry-grok-secret","GROK_MODELS_BASE_URL":"https://models.example/v1"}}
            }"#,
        );
        let resolved = resolve_config(home.path(), &cwd);
        let keys = redaction_keys(home.path(), &resolved);
        for expected in [
            "active-openai-secret",
            "inactive-litellm-secret",
            "inactive-custom-secret",
            "claude-auth-token-secret",
            "entry-grok-secret",
        ] {
            assert!(
                keys.iter().any(|key| key == expected),
                "missing {expected}: {keys:?}"
            );
        }
        for non_secret in [
            "https://gateway.example/v1",
            "https://models.example/v1",
            "non-secret-value-long-enough",
        ] {
            assert!(
                !keys.iter().any(|key| key == non_secret),
                "non-secret apiEnv value must not be redacted: {keys:?}"
            );
        }
    }

    #[test]
    fn api_env_is_absent_in_subscription_mode() {
        let mut api_env = BTreeMap::new();
        api_env.insert("CLAUDE_CODE_USE_BEDROCK".to_string(), "1".to_string());
        let auth = EffectiveProviderConfig {
            provider: ProviderId::Claude,
            profile: None,
            mode: AuthMode::Subscription,
            api_key: None,
            api_key_env_name: "ANTHROPIC_API_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: Some(ApiSource::Bedrock),
            api_env,
            model: "claude-sonnet-5-5".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        assert!(provider_auth_env(&auth).is_empty());
    }

    #[test]
    fn bedrock_counts_as_a_configured_api_source() {
        let mut api_env = BTreeMap::new();
        api_env.insert("AWS_REGION".to_string(), "us-east-1".to_string());
        api_env.insert("CLAUDE_CODE_USE_BEDROCK".to_string(), "1".to_string());
        let mut auth = EffectiveProviderConfig {
            provider: ProviderId::Claude,
            profile: None,
            mode: AuthMode::Api,
            api_key: None,
            api_key_env_name: "BATON_TEST_ABSENT_CLAUDE_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: Some(ApiSource::Bedrock),
            api_env,
            model: "claude-sonnet-5-5".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        assert!(api_credentials_present(&auth));
        assert_eq!(describe_auth(&auth), "api (Amazon Bedrock)");
        auth.api_source = Some(ApiSource::Direct);
        auth.api_env.clear();
        assert!(!api_credentials_present(&auth));
        assert_eq!(
            describe_auth(&auth),
            "api (MISSING BATON_TEST_ABSENT_CLAUDE_KEY)"
        );
        auth.provider = ProviderId::Codex;
        auth.api_key_env_name = "BATON_TEST_ABSENT_CODEX_KEY".to_string();
        auth.api_source = Some(ApiSource::Bedrock);
        auth.api_env
            .insert("AWS_REGION".to_string(), "us-east-1".to_string());
        assert!(!api_credentials_present(&auth));
    }

    #[test]
    fn a_recipe_key_source_wins_an_inline_key() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"mode":"api","api_key":"inline-key","apiKeyEnv":"BATON_TEST_ABSENT_CODEX_KEY","apiEnv":{"OPENAI_API_KEY":"recipe-key"}}}"#,
        )
        .unwrap();
        let secret = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert_eq!(secret.key_source, ApiKeySource::Recipe);
        assert!(secret.key_present);
        let config = resolve_provider_config_pinned(
            ProviderId::Codex,
            home.path(),
            home.path(),
            None,
            None,
            None,
            None,
        );
        let env = provider_auth_env(&config);
        let key = env
            .iter()
            .rev()
            .find(|(name, _)| name == "OPENAI_API_KEY")
            .unwrap();
        assert_eq!(key.1, "recipe-key");
    }

    #[test]
    fn secret_check_reports_recipe_readiness() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{
                "claude": {"mode":"api","apiSource":"bedrock","apiKeyEnv":"BATON_TEST_ABSENT_CLAUDE_KEY","apiEnv":{"CLAUDE_CODE_USE_BEDROCK":"1","AWS_REGION":"us-east-1"}},
                "codex": {"mode":"api","apiSource":"third-party","apiKeyEnv":"BATON_TEST_ABSENT_CODEX_KEY","apiEnv":{"OPENAI_API_KEY":"env-key","OPENAI_BASE_URL":"https://gw.test/v1"}}
            }"#,
        )
        .unwrap();
        let claude = provider_secret_isolated(ProviderId::Claude, home.path(), home.path());
        assert!(!claude.key_present);
        if std::env::var("ANTHROPIC_BASE_URL")
            .map(|value| value.trim().is_empty())
            .unwrap_or(true)
        {
            assert!(!claude.base_url_present);
        }
        assert_eq!(claude.recipe, Some(ApiSource::Bedrock));
        assert!(claude.recipe_ready);
        let codex = provider_secret_isolated(ProviderId::Codex, home.path(), home.path());
        assert!(codex.key_present);
        assert!(codex.base_url_present);
        assert_eq!(codex.key_source, ApiKeySource::Recipe);
        assert_eq!(codex.recipe, Some(ApiSource::ThirdParty));
        assert!(codex.recipe_ready);
    }

    #[test]
    fn a_recipe_key_in_api_env_counts_as_configured() {
        let mut api_env = BTreeMap::new();
        api_env.insert("OPENAI_API_KEY".to_string(), "env-key".to_string());
        api_env.insert(
            "OPENAI_BASE_URL".to_string(),
            "https://gw.test/v1".to_string(),
        );
        let auth = EffectiveProviderConfig {
            provider: ProviderId::Codex,
            profile: None,
            mode: AuthMode::Api,
            api_key: None,
            api_key_env_name: "BATON_TEST_ABSENT_OPENAI_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: Some(ApiSource::ThirdParty),
            api_env,
            model: "gpt-6.2-sol".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        assert!(api_credentials_present(&auth));
        assert_eq!(describe_auth(&auth), "api (third-party endpoint)");
    }

    #[test]
    fn an_endpoint_recipe_without_an_endpoint_is_not_ready() {
        let mut api_env = BTreeMap::new();
        api_env.insert("OPENAI_API_KEY".to_string(), "env-key".to_string());
        let auth = EffectiveProviderConfig {
            provider: ProviderId::Codex,
            profile: None,
            mode: AuthMode::Api,
            api_key: None,
            api_key_env_name: "BATON_TEST_ABSENT_OPENAI_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: Some(ApiSource::Vercel),
            api_env,
            model: "gpt-6.2-sol".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        assert!(api_credentials_present(&auth));
        assert!(!api_endpoint_present_with(&auth, |_| None));
        assert!(!api_recipe_ready_with(&auth, |_| None));
    }

    #[test]
    fn api_sources_name_the_harnesses_they_cannot_serve() {
        assert!(api_source_available(ProviderId::Claude, ApiSource::Bedrock).is_ok());
        assert!(api_source_available(ProviderId::Codex, ApiSource::Bedrock).is_err());
        assert!(api_source_available(ProviderId::Codex, ApiSource::Azure).is_ok());
        assert!(api_source_available(ProviderId::Cursor, ApiSource::Azure).is_err());
        assert!(api_source_available(ProviderId::Cursor, ApiSource::ThirdParty).is_err());
        assert!(api_source_available(ProviderId::Grok, ApiSource::ThirdParty).is_ok());
        assert!(api_source_available(ProviderId::Codex, ApiSource::Vercel).is_ok());
        assert!(api_source_available(ProviderId::Antigravity, ApiSource::Vercel).is_err());
        assert!(api_source_available(ProviderId::Claude, ApiSource::Vertex).is_ok());
        assert!(api_source_available(ProviderId::Antigravity, ApiSource::Vertex).is_ok());
        assert!(api_source_available(ProviderId::Codex, ApiSource::Vertex).is_err());
        assert_eq!(ApiSource::parse("vertex-ai"), Some(ApiSource::Vertex));
        assert_eq!(ApiSource::parse("vertexai"), Some(ApiSource::Vertex));
        assert_eq!(ApiSource::Vertex.label(), "Google Vertex AI");
        assert_eq!(API_SOURCES.len(), 6);
        assert_eq!(api_endpoint_env(ProviderId::Codex), Some("OPENAI_BASE_URL"));
        assert_eq!(
            api_source_default_endpoint(ProviderId::Claude, ApiSource::Vercel),
            "https://ai-gateway.vercel.sh"
        );
    }

    #[test]
    fn configuration_reference_lists_every_top_level_key() {
        use serde_json::json;
        use std::collections::BTreeSet;

        // A fully named literal: a new field breaks this test at compile time,
        // so the doc cannot fall behind the struct without a visible failure.
        let sample = BatonConfigFile {
            theme: None,
            send_shortcut: Some("ctrl-enter".into()),
            notifications: NotificationsConfig {
                bell: Some(true),
                extra: BTreeMap::new(),
            },
            terminal: TerminalConfig {
                shell: Some("sh".into()),
                args: Vec::new(),
                cwd: None,
                env: BTreeMap::new(),
                agents: Vec::new(),
                extra: BTreeMap::new(),
            },
            schedule: ScheduleConfig {
                missed_run: Some(json!("coalesce")),
                extra: BTreeMap::new(),
            },
            mcp: McpConfig {
                max_starts_per_day: Some(50),
                extra: BTreeMap::new(),
            },
            env_file: Some("/tmp/baton-test-env".into()),
            linear: LinearConfig {
                api_key_env: Some("LINEAR_API_KEY".into()),
                ..Default::default()
            },
            keymap: BTreeMap::from([("expand_diffs".to_string(), "ctrl+t".to_string())]),
            profiles: BTreeMap::from([(
                "codex".to_string(),
                BTreeMap::from([("work".to_string(), ProviderAuthFile::default())]),
            )]),
            active_profiles: BTreeMap::from([("codex".to_string(), "work".to_string())]),
            providers: BTreeMap::from([("claude".to_string(), ProviderAuthFile::default())]),
            agents: BTreeMap::from([(
                "my-agent".to_string(),
                ConfiguredAgentFile {
                    command: "true".into(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    model: None,
                },
            )]),
            default_models: Some(BTreeMap::new()),
            default_provider: Some("claude".into()),
            default_mode: Some("single".into()),
            context_windows: BTreeMap::from([(
                "opencode".to_string(),
                BTreeMap::from([("qwen".to_string(), json!(131_072))]),
            )]),
            command_overrides: BTreeMap::from([(
                "antigravity".to_string(),
                vec!["/opt/wrap".to_string(), "--profile".to_string()],
            )]),
            prompt_suggestions: Some(true),
            vim_mode: Some(true),
            delete_old_tool_calls: Some(true),
        };
        let value = serde_json::to_value(&sample).unwrap();
        let mut registered: BTreeSet<String> = value.as_object().unwrap().keys().cloned().collect();
        // The flattened provider map contributes one key per provider, and the
        // doc spells those rows <provider>.<field> instead of naming one.
        registered.remove("claude");

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("docs-site/reference/configuration.mdx");
        let doc = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let section = doc
            .split("## config.json")
            .nth(1)
            .and_then(|rest| rest.split("\n## ").next())
            .expect("the configuration reference has a config.json section");
        let mut documented = BTreeSet::new();
        for line in section.lines() {
            let Some(cell) = line.strip_prefix("| `") else {
                continue;
            };
            let key = cell.split('`').next().unwrap_or(cell);
            let top = key.split('.').next().unwrap_or(key).trim();
            if top == "<provider>" {
                continue;
            }
            documented.insert(top.to_string());
        }
        assert_eq!(
            registered, documented,
            "docs-site/reference/configuration.mdx must list every top-level config key and nothing else"
        );
    }

    #[test]
    fn mcp_start_budget_bounds_and_extra_keys() {
        let home = tempfile::tempdir().unwrap();
        let write = |value: serde_json::Value| {
            std::fs::write(config_path(home.path()), value.to_string()).unwrap();
        };
        write(serde_json::json!({"mcp":{"maxStartsPerDay":5,"future":true}}));
        assert_eq!(mcp_max_starts_per_day(home.path()).unwrap(), Some(5));
        let file = load_config_file_strict(home.path()).unwrap().unwrap();
        let text = serde_json::to_string(&file).unwrap();
        assert!(text.contains("\"future\":true"), "{text}");
        write(serde_json::json!({"mcp":{"maxStartsPerDay":0}}));
        assert_eq!(mcp_max_starts_per_day(home.path()).unwrap(), None);
        write(serde_json::json!({"mcp":{"maxStartsPerDay":1001}}));
        assert!(mcp_max_starts_per_day(home.path())
            .unwrap_err()
            .to_string()
            .contains("between 1 and 1000"));
        write(serde_json::json!({"mcp":{"maxStartsPerDay":"five"}}));
        assert!(mcp_max_starts_per_day(home.path()).is_err());
    }

    #[test]
    fn configured_agents_parse_and_validate() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"agents":{"gemini-cli":{"command":"/usr/local/bin/gemini","args":["--acp"],"env":{"GEMINI_API_KEY":"k"},"model":"gemini-3"}}}"#,
        )
        .unwrap();
        let agents = configured_agents(home.path()).unwrap();
        let agent = agents
            .get(&crate::types::ProviderKey::parse("gemini-cli").unwrap())
            .expect("the configured agent");
        assert_eq!(agent.command, "/usr/local/bin/gemini");
        assert_eq!(agent.args, vec!["--acp".to_string()]);
        assert_eq!(
            agent.env.get("GEMINI_API_KEY").map(String::as_str),
            Some("k")
        );
        assert_eq!(agent.model.as_deref(), Some("gemini-3"));
    }

    #[test]
    fn add_configured_agent_with_env_saves_the_recipe_and_refuses_bad_names() {
        let home = tempfile::tempdir().unwrap();
        let mut env = BTreeMap::new();
        env.insert("ALPHA_TOKEN".to_string(), "secret-value".to_string());
        add_configured_agent_with_env(
            home.path(),
            "alpha-acp",
            "npx",
            vec!["-y".into(), "alpha@1.2.3".into()],
            env,
            None,
        )
        .unwrap();
        let agents = configured_agents(home.path()).unwrap();
        let agent = agents
            .get(&crate::types::ProviderKey::parse("alpha-acp").unwrap())
            .unwrap();
        assert_eq!(agent.command, "npx");
        assert_eq!(agent.args, vec!["-y", "alpha@1.2.3"]);
        assert_eq!(
            agent.env.get("ALPHA_TOKEN").map(String::as_str),
            Some("secret-value")
        );

        let mut unsafe_env = BTreeMap::new();
        unsafe_env.insert("BAD-NAME".to_string(), "value".to_string());
        assert!(add_configured_agent_with_env(
            home.path(),
            "beta-acp",
            "npx",
            vec!["-y".into(), "beta@1.0.0".into()],
            unsafe_env,
            None,
        )
        .is_err());
    }

    #[test]
    fn add_configured_agent_validates_and_saves() {
        let home = tempfile::tempdir().unwrap();
        add_configured_agent(
            home.path(),
            "my-agent",
            "/usr/local/bin/my-agent",
            vec!["--acp".to_string()],
            Some("fast-1".to_string()),
        )
        .unwrap();
        let agents = configured_agents(home.path()).unwrap();
        let key = crate::types::ProviderKey::parse("my-agent").unwrap();
        let agent = agents.get(&key).expect("the saved agent reads back");
        assert_eq!(agent.command, "/usr/local/bin/my-agent");
        assert_eq!(agent.args, vec!["--acp"]);
        assert_eq!(agent.model.as_deref(), Some("fast-1"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(config_path(home.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(
            add_configured_agent(home.path(), "my-agent", "/bin/cat", vec![], None).is_err(),
            "a duplicate name is refused"
        );
        assert!(
            add_configured_agent(home.path(), "codex", "/bin/cat", vec![], None).is_err(),
            "a built-in name is refused"
        );
        assert!(
            add_configured_agent(home.path(), "bad agent", "/bin/cat", vec![], None).is_err(),
            "an invalid name is refused"
        );
        assert!(
            add_configured_agent(home.path(), "bad-agent", "cmd;rm", vec![], None).is_err(),
            "an unsafe command is refused"
        );
        assert!(
            add_configured_agent(
                home.path(),
                "bad-agent",
                "/bin/cat",
                vec!["a".repeat(513)],
                None
            )
            .is_err(),
            "an overlong argument is refused"
        );
    }

    #[test]
    fn configured_agents_refuse_a_builtin_name_and_unsafe_values() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_path(home.path()),
            r#"{"agents":{"codex":{"command":"/usr/local/bin/codex"}}}"#,
        )
        .unwrap();
        let error = configured_agents(home.path()).unwrap_err().to_string();
        assert!(error.contains("shadows a built-in harness"), "{error}");

        std::fs::write(
            config_path(home.path()),
            r#"{"agents":{"my-agent":{"command":"gemini; rm -rf /"}}}"#,
        )
        .unwrap();
        let error = configured_agents(home.path()).unwrap_err().to_string();
        assert!(error.contains("unsafe command"), "{error}");

        std::fs::write(
            config_path(home.path()),
            r#"{"agents":{"my-agent":{"command":"/bin/gemini","env":{"BAD NAME":"x"}}}}"#,
        )
        .unwrap();
        let error = configured_agents(home.path()).unwrap_err().to_string();
        assert!(error.contains("invalid environment name"), "{error}");

        std::fs::write(
            config_path(home.path()),
            r#"{"agents":{"my-agent":{"command":"/bin/gemini","model":"bad model"}}}"#,
        )
        .unwrap();
        let error = configured_agents(home.path()).unwrap_err().to_string();
        assert!(error.contains("invalid model name"), "{error}");

        std::fs::write(config_path(home.path()), r#"{"agents":{}}"#).unwrap();
        assert!(configured_agents(home.path()).unwrap().is_empty());
    }

    #[test]
    fn terminal_config_parses_a_shell_and_agents() {
        let json = r#"{"terminal":{"shell":"/bin/zsh","args":["-l"],"agents":[{"id":"lazygit","command":"lazygit","args":["--path","x"],"label":"Lazy git"}]}}"#;
        let file: BatonConfigFile = serde_json::from_str(json).unwrap();

        assert_eq!(
            file.terminal.configured_shell(),
            Some(("/bin/zsh".to_string(), vec!["-l".to_string()]))
        );
        let agent = file.terminal.agent("lazygit").unwrap();
        assert_eq!(agent.command, "lazygit");
        assert_eq!(agent.args, vec!["--path".to_string(), "x".to_string()]);
        assert_eq!(agent.label.as_deref(), Some("Lazy git"));
    }

    #[test]
    fn terminal_config_refuses_unsafe_values() {
        let json = r#"{"terminal":{"shell":"   ","agents":[
            {"id":"../evil","command":"/bin/sh"},
            {"id":"control","command":"/bin/sh\u0007"},
            {"id":"","command":"/bin/sh"},
            {"id":"ok","command":"/bin/cat"}
        ]}}"#;
        let file: BatonConfigFile = serde_json::from_str(json).unwrap();

        assert_eq!(file.terminal.configured_shell(), None);
        assert!(file.terminal.agent("../evil").is_none());
        assert!(file.terminal.agent("control").is_none());
        assert!(file.terminal.agent("").is_none());
        assert!(file.terminal.agent("ok").is_some());
    }

    #[test]
    fn terminal_config_keeps_unknown_keys() {
        let json = r#"{"terminal":{"shell":"/bin/sh","future":{"keep":true},"agents":[{"id":"a","command":"/bin/sh","note":"x"}]}}"#;
        let file: BatonConfigFile = serde_json::from_str(json).unwrap();

        let saved = serde_json::to_string(&file).unwrap();
        assert!(saved.contains("future"), "{saved}");
        assert!(saved.contains("\"note\":\"x\""), "{saved}");
    }

    #[test]
    fn load_terminal_config_defaults_without_a_file() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(load_terminal_config(home.path()).shell, None);

        std::fs::write(
            config_path(home.path()),
            r#"{"terminal":{"shell":"/bin/sh","args":["-c","true"]}}"#,
        )
        .unwrap();
        assert_eq!(
            load_terminal_config(home.path()).configured_shell(),
            Some((
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "true".to_string()]
            ))
        );
    }

    #[test]
    fn terminal_agent_reads_environment_and_working_directory() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("sub")).unwrap();
        let file: BatonConfigFile = serde_json::from_value(serde_json::json!({
            "terminal": {"agents": [{
                "id": "a",
                "command": "/bin/sh",
                "cwd": "sub",
                "env": {"FOO": "bar", "1BAD": "x", "A=B": "y", "OK_2": "z"}
            }]}
        }))
        .unwrap();
        let agent = file.terminal.agent("a").unwrap();

        assert_eq!(
            agent.environment(),
            vec![
                ("FOO".to_string(), "bar".to_string()),
                ("OK_2".to_string(), "z".to_string())
            ]
        );
        assert_eq!(
            agent.working_directory(home.path()).unwrap(),
            home.path().join("sub")
        );
    }

    #[test]
    fn terminal_agent_refuses_a_bad_working_directory() {
        let home = tempfile::tempdir().unwrap();
        let missing: BatonConfigFile = serde_json::from_value(serde_json::json!({
            "terminal": {"agents": [{"id": "a", "command": "/bin/sh", "cwd": "missing"}]}
        }))
        .unwrap();
        assert!(missing
            .terminal
            .agent("a")
            .unwrap()
            .working_directory(home.path())
            .is_err());

        let control: BatonConfigFile = serde_json::from_value(serde_json::json!({
            "terminal": {"agents": [{"id": "a", "command": "/bin/sh", "cwd": "bad\u{7}"}]}
        }))
        .unwrap();
        assert!(control
            .terminal
            .agent("a")
            .unwrap()
            .working_directory(home.path())
            .is_err());

        let absolute: BatonConfigFile = serde_json::from_value(serde_json::json!({
            "terminal": {"agents": [{"id": "a", "command": "/bin/sh", "cwd": "/tmp"}]}
        }))
        .unwrap();
        assert_eq!(
            absolute
                .terminal
                .agent("a")
                .unwrap()
                .working_directory(home.path())
                .unwrap(),
            std::path::PathBuf::from("/tmp")
        );
    }

    #[test]
    fn terminal_shell_carries_cwd_and_env() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("sub")).unwrap();
        let file: BatonConfigFile = serde_json::from_value(serde_json::json!({
            "terminal": {
                "shell": "/bin/sh",
                "cwd": "sub",
                "env": {"SHELL_ENV": "shell-env", "bad-name": "x"}
            }
        }))
        .unwrap();

        assert_eq!(
            file.terminal.environment(),
            vec![("SHELL_ENV".to_string(), "shell-env".to_string())]
        );
        assert_eq!(
            file.terminal.working_directory(home.path()).unwrap(),
            home.path().join("sub")
        );
    }

    fn codex_home_fixture() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write_codex_profile(codex_home: &Path, name: &str, body: &str) {
        std::fs::write(codex_home.join(format!("{name}.config.toml")), body).unwrap();
    }

    fn write_config_json(home: &Path, json: &str) {
        std::fs::write(home.join("config.json"), json).unwrap();
    }

    fn markers_for(name: &str, digest: &str) -> Vec<(String, String)> {
        vec![
            (
                BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
                name.to_string(),
            ),
            (
                BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV.to_string(),
                digest.to_string(),
            ),
        ]
    }

    #[test]
    fn codex_profile_normalizes_whitespace_on_deserialize() {
        let file: BatonConfigFile = serde_json::from_str(
            r#"{"codex":{"codexProfile":"  litellm-ergo  "},"claude":{"codexProfile":"   "}}"#,
        )
        .unwrap();
        assert_eq!(
            file.providers["codex"].codex_profile.as_deref(),
            Some("litellm-ergo")
        );
        assert_eq!(file.providers["claude"].codex_profile, None);
        let written = serde_json::to_value(&file).unwrap();
        assert!(written["claude"].get("codexProfile").is_none(), "{written}");
        assert_eq!(written["codex"]["codexProfile"], "litellm-ergo");
    }

    #[test]
    fn codex_profile_absolutizes_a_relative_model_catalog_path() {
        let codex_home = codex_home_fixture();
        write_codex_profile(
            codex_home.path(),
            "relative",
            "model_catalog_json = \"catalog.json\"\n",
        );
        let values = codex_profile_values(codex_home.path(), "relative").unwrap();
        let expected = codex_home.path().join("catalog.json");
        assert_eq!(
            values.args,
            vec![format!(
                "model_catalog_json={}",
                toml::Value::String(expected.to_string_lossy().into_owned())
            )]
        );
        write_codex_profile(
            codex_home.path(),
            "blank-catalog",
            "model_catalog_json = \"   \"\n",
        );
        assert!(codex_profile_values(codex_home.path(), "blank-catalog")
            .unwrap()
            .args
            .is_empty());
    }

    #[test]
    fn coordinator_digest_check_rejects_a_changed_profile() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = codex_home_fixture();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        write_codex_profile(codex_home.path(), "work", "model = \"gpt-6.4\"\n");
        write_config_json(home.path(), r#"{"codex":{"codexProfile":"work"}}"#);
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        let digest = resolved.codex_profile_digest.clone().unwrap();
        let actual = resolved.model_cache_tag();
        assert!(check_codex_profile_digest_guard_with(None, None).is_ok());
        assert!(check_codex_profile_digest_guard_with(actual, Some(&digest)).is_ok());
        assert!(check_codex_profile_digest_guard_with(actual, Some("0000000000000000")).is_err());
        assert!(check_codex_profile_digest_guard_with(None, Some(&digest)).is_err());
        assert!(check_codex_profile_digest_guard_with(None, Some("base")).is_ok());
        assert!(check_codex_profile_digest_guard_with(actual, Some("base")).is_err());
        assert_eq!(codex_profile_digest_guard_value(None), "base");
        assert_eq!(codex_profile_digest_guard_value(actual), digest);
    }

    #[test]
    fn codex_profile_round_trips_with_camel_case_and_alias() {
        let file: BatonConfigFile = serde_json::from_str(
            r#"{"codex":{"codexProfile":"litellm-ergo"},"claude":{"codex_profile":"ignored"}}"#,
        )
        .unwrap();
        assert_eq!(
            file.providers["codex"].codex_profile.as_deref(),
            Some("litellm-ergo")
        );
        assert_eq!(
            file.providers["claude"].codex_profile.as_deref(),
            Some("ignored"),
            "serde keeps the value; validate_provider_overrides rejects the non-Codex entry"
        );
        let written = serde_json::to_string(&file).unwrap();
        assert!(
            written.contains("\"codexProfile\":\"litellm-ergo\""),
            "{written}"
        );
        assert!(!written.contains("codex_profile"), "{written}");

        let longest = "a".repeat(MAX_CODEX_PROFILE_NAME_BYTES);
        let file: BatonConfigFile =
            serde_json::from_value(serde_json::json!({"codex": {"codexProfile": longest}}))
                .unwrap();
        assert_eq!(
            file.providers["codex"].codex_profile.as_deref(),
            Some(longest.as_str())
        );

        let empty: BatonConfigFile = serde_json::from_str("{}").unwrap();
        let written = serde_json::to_string(&empty).unwrap();
        assert!(!written.contains("codexProfile"), "{written}");
    }

    #[test]
    fn codex_profile_args_cover_every_allowed_key_and_expected_vectors() {
        let codex_home = codex_home_fixture();
        write_codex_profile(
            codex_home.path(),
            "every",
            r#"model = "gpt-6.4"
model_provider = "litellm"
model_reasoning_effort = "max"
model_reasoning_summary = "detailed"
model_verbosity = "high"
review_model = "gpt-6.1-sol"
service_tier = "priority"
personality = "pragmatic"
model_catalog_json = "/tmp/catalog.json"
model_context_window = 1048576
model_auto_compact_token_limit = 950000
project_doc_max_bytes = 65536
project_doc_fallback_filenames = ["AGENTS.md", "CLAUDE.md"]

[features]
multi_agent_v2 = true
"#,
        );
        let values = codex_profile_values(codex_home.path(), "every").unwrap();
        assert_eq!(values.model.as_deref(), Some("gpt-6.4"));
        let expected = vec![
            "features.multi_agent_v2=true".to_string(),
            "model=\"gpt-6.4\"".to_string(),
            "model_auto_compact_token_limit=950000".to_string(),
            "model_catalog_json=\"/tmp/catalog.json\"".to_string(),
            "model_context_window=1048576".to_string(),
            "model_provider=\"litellm\"".to_string(),
            "model_reasoning_effort=\"max\"".to_string(),
            "model_reasoning_summary=\"detailed\"".to_string(),
            "model_verbosity=\"high\"".to_string(),
            "personality=\"pragmatic\"".to_string(),
            "project_doc_fallback_filenames=[\"AGENTS.md\", \"CLAUDE.md\"]".to_string(),
            "project_doc_max_bytes=65536".to_string(),
            "review_model=\"gpt-6.1-sol\"".to_string(),
            "service_tier=\"priority\"".to_string(),
        ];
        assert_eq!(values.args, expected);
        assert_eq!(
            codex_profile_args(codex_home.path(), "every").unwrap(),
            expected
        );
        let digest = codex_profile_digest(&values.args);
        let flags =
            codex_profile_spawn_flags_for(codex_home.path(), &markers_for("every", &digest))
                .unwrap();
        let mut expected_flags = Vec::new();
        for arg in &expected {
            expected_flags.push("-c".to_string());
            expected_flags.push(arg.clone());
        }
        assert_eq!(flags, expected_flags);
        let auth = EffectiveProviderConfig {
            provider: ProviderId::Codex,
            profile: None,
            mode: AuthMode::Subscription,
            api_key: None,
            api_key_env_name: "OPENAI_API_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: None,
            api_env: Default::default(),
            model: "gpt-6.4".to_string(),
            model_source: ModelSource::Harness("gpt-6.4".to_string()),
            permission_mode: PermissionMode::Default,
            codex_profile: Some("every".to_string()),
            codex_profile_digest: Some(digest),
        };
        assert_eq!(
            codex_profile_spawn_flags(codex_home.path(), &auth).unwrap(),
            expected_flags
        );

        write_codex_profile(codex_home.path(), "empty", "");
        let empty = codex_profile_values(codex_home.path(), "empty").unwrap();
        assert_eq!(empty.model, None);
        assert!(empty.args.is_empty());
        assert!(codex_profile_spawn_flags_for(
            codex_home.path(),
            &markers_for("empty", &codex_profile_digest(&[]))
        )
        .unwrap()
        .is_empty());

        write_codex_profile(
            codex_home.path(),
            "blank-model",
            "model = \"   \"\nmodel_provider = \"litellm\"\n",
        );
        let blank = codex_profile_values(codex_home.path(), "blank-model").unwrap();
        assert_eq!(blank.model, None);
        assert_eq!(blank.args, vec!["model_provider=\"litellm\"".to_string()]);

        write_codex_profile(codex_home.path(), "padded-model", "model = \" gpt \"\n");
        let padded = codex_profile_values(codex_home.path(), "padded-model").unwrap();
        assert_eq!(padded.model.as_deref(), Some("gpt"));
        assert_eq!(padded.args, vec!["model=\"gpt\"".to_string()]);
    }

    #[test]
    fn codex_profile_refuses_the_turn_override_keys() {
        let codex_home = codex_home_fixture();
        for (key, value) in [
            ("approval_policy", "\"never\""),
            ("sandbox_mode", "\"danger-full-access\""),
        ] {
            write_codex_profile(
                codex_home.path(),
                "overridden",
                &format!("{key} = {value}\n"),
            );
            let error = codex_profile_values(codex_home.path(), "overridden")
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(key) && error.contains("has unsupported key"),
                "{key}: {error}"
            );
        }
    }

    #[test]
    fn codex_profile_serializes_escaped_values() {
        let codex_home = codex_home_fixture();
        write_codex_profile(
            codex_home.path(),
            "escaped",
            "model_review = \"x\"\nservice_tier = 'he said \"hi\" \\\\ caf\u{e9}'\nproject_doc_fallback_filenames = [\"a\\tb\", \"c\nd\", \"caf\u{e9}\"]\n",
        );
        // `model_review` is not allowlisted, so use a valid profile below.
        assert!(codex_profile_values(codex_home.path(), "escaped").is_err());

        write_codex_profile(
            codex_home.path(),
            "escaped",
            "model_verbosity = 'he said \"hi\" \\ caf\u{e9}'\nproject_doc_fallback_filenames = [\"a\\tb\", \"c\\nd\", \"caf\u{e9}\"]\nreview_model = \"quote \\\" and slash \\\\\"\n",
        );
        let values = codex_profile_values(codex_home.path(), "escaped").unwrap();
        // `toml::Value::to_string()` picks literal or multiline quoting where
        // it can; the serialized inline values stay valid TOML.
        assert_eq!(
            values.args,
            vec![
                "model_verbosity='he said \"hi\" \\ caf\u{e9}'".to_string(),
                "project_doc_fallback_filenames=[\"a\\tb\", \"\"\"\nc\nd\"\"\", \"caf\u{e9}\"]"
                    .to_string(),
                "review_model='quote \" and slash \\'".to_string(),
            ]
        );
    }

    #[test]
    fn codex_profile_args_refuse_unsupported_keys_wrong_types_and_secret_tables() {
        let codex_home = codex_home_fixture();
        let cases = [
            (
                "mcp_servers = { x = \"y\" }\n",
                "unsupported key mcp_servers",
            ),
            (
                "model_providers = { x = \"y\" }\n",
                "unsupported key model_providers",
            ),
            ("env = { KEY = \"secret\" }\n", "unsupported key env"),
            (
                "unknown_key = \"super-secret-sentinel\"\n",
                "unsupported key unknown_key",
            ),
            ("model = 5\n", "must be a string"),
            ("model_context_window = \"big\"\n", "must be an integer"),
            (
                "project_doc_fallback_filenames = \"AGENTS.md\"\n",
                "must be an array of strings",
            ),
            (
                "project_doc_fallback_filenames = [5]\n",
                "must be an array of strings",
            ),
            ("[features]\n\"bad key\" = true\n", "invalid feature key"),
            ("features = \"x\"\n", "must be a table of booleans"),
            (
                "[features]\nmulti_agent_v2 = \"yes\"\n",
                "must be a boolean",
            ),
            (
                "[features]\nmulti_agent_v2 = \"super-secret-sentinel\"\n",
                "must be a boolean",
            ),
            (
                "projects = \"super-secret-sentinel\"\n",
                "must be a table of project entries",
            ),
        ];
        for (index, (body, expected)) in cases.iter().enumerate() {
            let name = format!("case-{index}");
            write_codex_profile(codex_home.path(), &name, body);
            let error = codex_profile_values(codex_home.path(), &name).unwrap_err();
            let text = format!("{error:#}");
            assert!(text.contains(expected), "{body:?} -> {text}");
            assert!(!text.contains("super-secret-sentinel"), "{text}");
        }

        write_codex_profile(
            codex_home.path(),
            "feature-key-control",
            "[features]\n\"bad\\tkey\" = true\n",
        );
        let error = codex_profile_values(codex_home.path(), "feature-key-control").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("invalid feature key bad?key"), "{text}");
        assert!(!text.contains("bad\tkey"), "{text}");

        let long_key = format!("{}!", "k".repeat(70));
        write_codex_profile(
            codex_home.path(),
            "feature-key-long",
            &format!("[features]\n\"{long_key}\" = true\n"),
        );
        let error = codex_profile_values(codex_home.path(), "feature-key-long").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains(&"k".repeat(64)), "{text}");
        assert!(!text.contains(&long_key), "{text}");

        let error = codex_profile_values_from_value(
            "root",
            Path::new("/tmp/root.config.toml"),
            Path::new("/tmp/codex-home"),
            &toml::Value::String("not a table".to_string()),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("must be a TOML table"),
            "{error:#}"
        );

        write_codex_profile(
            codex_home.path(),
            "malformed-secret",
            "model = \"super-secret-sentinel\nbroken = [\n",
        );
        let error = codex_profile_values(codex_home.path(), "malformed-secret").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("is not valid TOML"), "{text}");
        assert!(!text.contains("super-secret-sentinel"), "{text}");
        assert!(!text.contains("broken"), "{text}");
    }

    #[test]
    fn codex_profile_args_skip_the_projects_trust_table() {
        let codex_home = codex_home_fixture();
        write_codex_profile(
            codex_home.path(),
            "with-projects",
            r#"model = "gpt-6.4"

[projects."/Users/example/empty-three"]
trust_level = "trusted"
"#,
        );
        let values = codex_profile_values(codex_home.path(), "with-projects").unwrap();
        assert_eq!(values.model.as_deref(), Some("gpt-6.4"));
        assert_eq!(values.args, vec!["model=\"gpt-6.4\"".to_string()]);
    }

    #[test]
    fn codex_profile_args_refuse_symlink_missing_directory_oversized_invalid_utf8_relative_home_unsafe_long_name_and_over_budget(
    ) {
        let codex_home = codex_home_fixture();
        let missing = codex_profile_values(codex_home.path(), "missing").unwrap_err();
        assert!(
            format!("{missing:#}").contains("does not exist"),
            "{missing:#}"
        );

        let directory = codex_home.path().join("folder.config.toml");
        std::fs::create_dir_all(&directory).unwrap();
        let error = codex_profile_values(codex_home.path(), "folder").unwrap_err();
        assert!(
            format!("{error:#}").contains("not a regular file"),
            "{error:#}"
        );

        #[cfg(unix)]
        {
            let fifo = codex_home.path().join("pipe.config.toml");
            let fifo_c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
            let created = unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) };
            assert_eq!(
                created,
                0,
                "mkfifo failed: {}",
                std::io::Error::last_os_error()
            );
            let home = codex_home.path().to_path_buf();
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let result = codex_profile_values(&home, "pipe")
                    .map(|_| ())
                    .map_err(|error| format!("{error:#}"));
                let _ = sender.send(result);
            });
            let error = receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("a fifo profile must be refused without blocking")
                .unwrap_err();
            assert!(error.contains("not a regular file"), "{error}");
        }

        write_codex_profile(codex_home.path(), "plain", "model = \"gpt-6.4\"\n");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                codex_home.path().join("plain.config.toml"),
                codex_home.path().join("linked.config.toml"),
            )
            .unwrap();
            let error = codex_profile_values(codex_home.path(), "linked").unwrap_err();
            assert!(
                format!("{error:#}").contains("not a regular file"),
                "{error:#}"
            );
        }

        let oversized = format!("{}\n", "#".repeat(CODEX_PROFILE_FILE_LIMIT as usize));
        write_codex_profile(codex_home.path(), "big", &oversized);
        let error = codex_profile_values(codex_home.path(), "big").unwrap_err();
        assert!(
            format!("{error:#}").contains("larger than 64 KiB"),
            "{error:#}"
        );

        // Exactly 64 KiB inclusive is accepted.
        let header = "model = \"gpt-6.4\"\n";
        let pad_len = CODEX_PROFILE_FILE_LIMIT as usize - header.len() - 1;
        let exact = format!("{header}#{pad}\n", pad = "x".repeat(pad_len - 1));
        assert_eq!(exact.len() as u64, CODEX_PROFILE_FILE_LIMIT);
        write_codex_profile(codex_home.path(), "exact", &exact);
        assert!(codex_profile_values(codex_home.path(), "exact").is_ok());

        std::fs::write(
            codex_home.path().join("binary.config.toml"),
            [0xff, 0xfe, 0x00],
        )
        .unwrap();
        let error = codex_profile_values(codex_home.path(), "binary").unwrap_err();
        assert!(
            format!("{error:#}").contains("not valid UTF-8"),
            "{error:#}"
        );

        let error = codex_profile_values(Path::new("relative"), "plain").unwrap_err();
        assert!(
            format!("{error:#}").contains("not an absolute path"),
            "{error:#}"
        );

        for unsafe_name in ["default", "../escape", "has space", "with\nnewline"] {
            let error = codex_profile_values(codex_home.path(), unsafe_name).unwrap_err();
            assert!(
                format!("{error:#}").contains("not a safe profile name"),
                "{unsafe_name:?} -> {error:#}"
            );
        }
        let long_name = "a".repeat(MAX_CODEX_PROFILE_NAME_BYTES + 1);
        write_codex_profile(codex_home.path(), &long_name, "model = \"gpt-6.4\"\n");
        let error = codex_profile_values(codex_home.path(), &long_name).unwrap_err();
        assert!(
            format!("{error:#}").contains("not a safe profile name"),
            "{error:#}"
        );

        let longest_name = "a".repeat(MAX_CODEX_PROFILE_NAME_BYTES);
        write_codex_profile(codex_home.path(), &longest_name, "model = \"gpt-6.4\"\n");
        assert!(codex_profile_values(codex_home.path(), &longest_name).is_ok());

        // 4 KiB inclusive string value accepted, 4 KiB plus one refused.
        let long_value = "v".repeat(CODEX_PROFILE_VALUE_LIMIT);
        write_codex_profile(
            codex_home.path(),
            "long-value",
            &format!("model_catalog_json = \"{long_value}\"\n"),
        );
        assert!(codex_profile_values(codex_home.path(), "long-value").is_ok());
        let too_long = "v".repeat(CODEX_PROFILE_VALUE_LIMIT + 1);
        write_codex_profile(
            codex_home.path(),
            "too-long-value",
            &format!("model_catalog_json = \"{too_long}\"\n"),
        );
        let error = codex_profile_values(codex_home.path(), "too-long-value").unwrap_err();
        assert!(
            format!("{error:#}").contains("longer than 4 KiB"),
            "{error:#}"
        );

        // Argv budget: exact 16 KiB accepted, one byte more refused.
        let exact_arg_len = CODEX_PROFILE_ARGV_LIMIT - 4;
        assert!(codex_profile_check_arg_budget("budget", &["a".repeat(exact_arg_len)]).is_ok());
        let error =
            codex_profile_check_arg_budget("budget", &["a".repeat(exact_arg_len + 1)]).unwrap_err();
        assert!(format!("{error:#}").contains("16 KiB"), "{error:#}");

        let item = "i".repeat(CODEX_PROFILE_VALUE_LIMIT);
        write_codex_profile(
            codex_home.path(),
            "over-budget",
            &format!(
                "project_doc_fallback_filenames = [\"{item}\", \"{item}\", \"{item}\", \"{item}\"]\n"
            ),
        );
        let error = codex_profile_values(codex_home.path(), "over-budget").unwrap_err();
        assert!(format!("{error:#}").contains("16 KiB"), "{error:#}");
    }

    #[test]
    fn codex_profile_malformed_toml_reports_line_and_column_without_source_text() {
        let codex_home = codex_home_fixture();
        write_codex_profile(
            codex_home.path(),
            "malformed",
            "model = \"ok\"\nbroken = [\n",
        );
        let error = codex_profile_values(codex_home.path(), "malformed").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("is not valid TOML (line "), "{text}");
        assert!(text.contains(", column "), "{text}");
        assert!(!text.contains("broken"), "{text}");

        let path = Path::new("/tmp/root.config.toml");
        let with_span = codex_profile_toml_error("work", path, "a\nbv\n", Some(2..3));
        assert_eq!(
            with_span,
            "codex profile work at /tmp/root.config.toml is not valid TOML (line 2, column 1)"
        );
        let without_span = codex_profile_toml_error("work", path, "", None);
        assert_eq!(
            without_span,
            "codex profile work at /tmp/root.config.toml is not valid TOML"
        );
    }

    #[test]
    fn codex_profile_validation_is_structural_only() {
        let home = tempfile::tempdir().unwrap();
        write_config_json(home.path(), r#"{"claude":{"codexProfile":"work"}}"#);
        let error = validate_provider_overrides(home.path()).unwrap_err();
        assert!(format!("{error:#}").contains("only Codex"), "{error:#}");

        write_config_json(home.path(), r#"{"codex":{"codexProfile":"default"}}"#);
        let error = validate_provider_overrides(home.path()).unwrap_err();
        assert!(
            format!("{error:#}").contains("not a safe profile name"),
            "{error:#}"
        );

        let long_name = "a".repeat(MAX_CODEX_PROFILE_NAME_BYTES + 1);
        write_config_json(
            home.path(),
            &format!(r#"{{"codex":{{"codexProfile":"{long_name}"}}}}"#),
        );
        let error = validate_provider_overrides(home.path()).unwrap_err();
        assert!(
            format!("{error:#}").contains("not a safe profile name"),
            "{error:#}"
        );

        // Reserved names in Codex apiEnv: internal markers always, CODEX_HOME
        // only when a profile is bound.
        for (json, expected) in [
            (
                r#"{"codex":{"apiEnv":{"BATON_INTERNAL_CODEX_PROFILE":"x"}}}"#,
                BATON_INTERNAL_CODEX_PROFILE_ENV,
            ),
            (
                r#"{"codex":{"apiEnv":{"BATON_INTERNAL_CODEX_PROFILE_DIGEST":"x"}}}"#,
                BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV,
            ),
            (
                r#"{"codex":{"codexProfile":"work","apiEnv":{"CODEX_HOME":"/tmp/x"}}}"#,
                "CODEX_HOME",
            ),
            (
                r#"{"profiles":{"codex":{"work":{"codexProfile":"work","apiEnv":{"BATON_INTERNAL_CODEX_PROFILE":"x"}}}}}"#,
                BATON_INTERNAL_CODEX_PROFILE_ENV,
            ),
        ] {
            write_config_json(home.path(), json);
            let error = validate_provider_overrides(home.path()).unwrap_err();
            assert!(
                format!("{error:#}").contains(expected),
                "{json} -> {error:#}"
            );
        }
        let json = r#"{"codex":{"apiEnv":{"BATON_INTERNAL_CODEX_PROFILE":"x","BATON_COORDINATOR_CODEX_PROFILE_DIGEST":"y"}}}"#;
        write_config_json(home.path(), json);
        let error = format!(
            "{:#}",
            validate_provider_overrides(home.path()).unwrap_err()
        );
        assert!(error.contains(BATON_INTERNAL_CODEX_PROFILE_ENV), "{error}");
        assert!(
            error.contains(BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV),
            "{error}"
        );

        write_config_json(
            home.path(),
            r#"{"codex":{"apiEnv":{"BATON_CODEX_PROFILE":"work","CODEX_HOME":"/tmp/x"}}}"#,
        );
        assert!(validate_provider_overrides(home.path()).is_ok());
        write_config_json(
            home.path(),
            r#"{"codex":{"codexProfile":"   "},"claude":{"codexProfile":""}}"#,
        );
        assert!(validate_provider_overrides(home.path()).is_ok());

        // Validation is structural only: a missing or malformed profile file
        // never blocks startup. Resolution keeps the raw name, records the
        // invalid digest, and falls back to the base model tiers.
        write_config_json(
            home.path(),
            r#"{"codex":{"codexProfile":"missing"},"profiles":{"codex":{"work":{"codexProfile":"also-missing"}}}}"#,
        );
        assert!(validate_provider_overrides(home.path()).is_ok());

        let codex_home = codex_home_fixture();
        write_codex_profile(codex_home.path(), "broken", "model = [\n");
        write_config_json(home.path(), r#"{"codex":{"codexProfile":"broken"}}"#);
        assert!(validate_provider_overrides(home.path()).is_ok());
        let resolved = resolve_config_in(
            home.path(),
            home.path(),
            None,
            Some(codex_home.path()),
            None,
        );
        let codex = resolved.for_provider(ProviderId::Codex);
        assert_eq!(codex.codex_profile.as_deref(), Some("broken"));
        assert_eq!(codex.codex_profile_digest.as_deref(), Some("invalid"));
        assert_ne!(codex.model, "gpt-6.4");
    }

    #[test]
    fn codex_profile_api_env_reserved_names_follow_the_platform() {
        assert!(is_reserved_codex_api_env_name(
            BATON_INTERNAL_CODEX_PROFILE_ENV,
            false
        ));
        assert!(is_reserved_codex_api_env_name(
            " BATON_INTERNAL_CODEX_PROFILE ",
            false
        ));
        assert!(is_reserved_codex_api_env_name(
            BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV,
            false
        ));
        assert!(!is_reserved_codex_api_env_name("CODEX_HOME", false));
        assert!(is_reserved_codex_api_env_name("CODEX_HOME", true));
        assert!(!is_reserved_codex_api_env_name("LITELLM_API_KEY", true));
        let lowercase = "codex_home";
        assert_eq!(
            is_reserved_codex_api_env_name(lowercase, true),
            cfg!(windows),
            "Windows environment names are case-insensitive"
        );
    }

    fn codex_auth(
        mode: AuthMode,
        api_env: BTreeMap<String, String>,
        codex_profile: Option<&str>,
        digest: Option<&str>,
    ) -> EffectiveProviderConfig {
        EffectiveProviderConfig {
            provider: ProviderId::Codex,
            profile: None,
            mode,
            api_key: Some("resolved-key".to_string()),
            api_key_env_name: "OPENAI_API_KEY".to_string(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: None,
            api_env,
            model: "gpt-6.4".to_string(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: codex_profile.map(str::to_string),
            codex_profile_digest: digest.map(str::to_string),
        }
    }

    #[test]
    fn provider_auth_env_adds_one_marker_pair_in_api_and_subscription_modes() {
        let digest = "b90a7eabd017798e";
        let api = provider_auth_env(&codex_auth(
            AuthMode::Api,
            BTreeMap::new(),
            Some("litellm-ergo"),
            Some(digest),
        ));
        assert!(api.contains(&("OPENAI_API_KEY".to_string(), "resolved-key".to_string())));
        for name in [
            BATON_INTERNAL_CODEX_PROFILE_ENV,
            BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV,
        ] {
            assert_eq!(
                api.iter().filter(|(key, _)| key == name).count(),
                1,
                "{name} must appear once"
            );
        }
        assert!(api.contains(&(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "litellm-ergo".to_string()
        )));

        let subscription = provider_auth_env(&codex_auth(
            AuthMode::Subscription,
            BTreeMap::new(),
            Some("litellm-ergo"),
            Some(digest),
        ));
        assert_eq!(
            subscription,
            markers_for("litellm-ergo", digest),
            "subscription mode carries only the profile markers"
        );

        let base = provider_auth_env(&codex_auth(AuthMode::Api, BTreeMap::new(), None, None));
        assert!(base
            .iter()
            .all(|(key, _)| !key.starts_with("BATON_INTERNAL")));
    }

    #[test]
    fn provider_auth_env_preserves_api_env_without_codex_profile() {
        let codex_home = codex_home_fixture();
        let mut api_env = BTreeMap::new();
        api_env.insert(
            "BATON_CODEX_PROFILE".to_string(),
            "litellm-ergo".to_string(),
        );
        api_env.insert(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "injected".to_string(),
        );
        api_env.insert(
            BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV.to_string(),
            "injected".to_string(),
        );
        api_env.insert("LITELLM_API_KEY".to_string(), "ambient".to_string());
        api_env.insert("CODEX_HOME".to_string(), "/tmp/other".to_string());
        let env = provider_auth_env(&codex_auth(AuthMode::Api, api_env, None, None));
        assert!(env.contains(&(
            "BATON_CODEX_PROFILE".to_string(),
            "litellm-ergo".to_string()
        )));
        assert!(env.contains(&("LITELLM_API_KEY".to_string(), "ambient".to_string())));
        assert!(env.contains(&("CODEX_HOME".to_string(), "/tmp/other".to_string())));
        assert!(env
            .iter()
            .all(|(key, _)| !key.starts_with("BATON_INTERNAL")));
        assert!(codex_profile_spawn_flags_for(codex_home.path(), &env)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn provider_auth_env_strips_reserved_names_with_codex_profile() {
        let mut api_env = BTreeMap::new();
        api_env.insert("CODEX_HOME".to_string(), "/tmp/other".to_string());
        api_env.insert(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "injected".to_string(),
        );
        api_env.insert("LITELLM_API_KEY".to_string(), "ambient".to_string());
        api_env.insert(
            "OPENAI_BASE_URL".to_string(),
            "https://gw.test/v1".to_string(),
        );
        let env = provider_auth_env(&codex_auth(
            AuthMode::Api,
            api_env,
            Some("litellm-ergo"),
            Some("invalid"),
        ));
        assert!(env.iter().all(|(key, _)| key != "CODEX_HOME"));
        assert_eq!(
            env.iter()
                .filter(|(key, _)| key == BATON_INTERNAL_CODEX_PROFILE_ENV)
                .count(),
            1
        );
        assert!(env.contains(&(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "litellm-ergo".to_string()
        )));
        assert!(env.contains(&("LITELLM_API_KEY".to_string(), "ambient".to_string())));
        assert!(env.contains(&(
            "OPENAI_BASE_URL".to_string(),
            "https://gw.test/v1".to_string()
        )));
    }

    #[test]
    fn codex_profile_digest_has_fixed_vectors_and_changes_with_the_file() {
        assert_eq!(codex_profile_digest(&[]), "cbf29ce484222325");
        assert_eq!(
            codex_profile_digest(&["model_provider=\"litellm\"".to_string()]),
            "b90a7eabd017798e"
        );
        assert_ne!(
            codex_profile_digest(&["a\nb".to_string(), "c".to_string()]),
            codex_profile_digest(&["a".to_string(), "b\nc".to_string()]),
            "argument framing must distinguish newline boundaries"
        );

        let home = tempfile::tempdir().unwrap();
        let codex_home = codex_home_fixture();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        write_config_json(
            home.path(),
            r#"{"codex":{"mode":"api","apiKeyEnv":"BATON_TEST_ABSENT_CODEX_KEY","codexProfile":"work"}}"#,
        );
        write_codex_profile(codex_home.path(), "work", "model_provider = \"litellm\"\n");
        let first = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(
            first.codex_profile_digest.as_deref(),
            Some("b90a7eabd017798e")
        );
        let first_signature = auth_signature(&provider_auth_env(&first));

        write_codex_profile(
            codex_home.path(),
            "work",
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        );
        let second = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_ne!(first.codex_profile_digest, second.codex_profile_digest);
        assert_ne!(first_signature, auth_signature(&provider_auth_env(&second)));

        write_config_json(
            home.path(),
            r#"{"codex":{"mode":"api","codexProfile":"missing"}}"#,
        );
        let missing = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(missing.codex_profile_digest.as_deref(), Some("invalid"));
        assert_eq!(missing.codex_profile.as_deref(), Some("missing"));
    }

    #[test]
    fn codex_profile_model_precedence_covers_named_and_provider_entries() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = codex_home_fixture();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(codex_home.path().join("config.toml")).unwrap();
        // Start with a base Codex config model.
        std::fs::remove_dir_all(codex_home.path().join("config.toml")).unwrap();
        std::fs::write(
            codex_home.path().join("config.toml"),
            "model = \"base-codex-model\"\n",
        )
        .unwrap();
        write_codex_profile(codex_home.path(), "work", "model = \"native-model\"\n");
        write_config_json(
            home.path(),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex":"baton-default"},"profiles":{"codex":{"work":{"codexProfile":"work"}}}}"#,
        );
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "native-model");
        assert_eq!(
            resolved.model_source,
            ModelSource::Harness("native-model".to_string())
        );
        assert_eq!(resolved.profile.as_deref(), Some("work"));
        assert_eq!(resolved.codex_profile.as_deref(), Some("work"));

        // Tier 2 wins over the native profile, even when the file is malformed.
        write_config_json(
            home.path(),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex":"baton-default","codex/work":"profile-default"},"profiles":{"codex":{"work":{"codexProfile":"work"}}}}"#,
        );
        write_codex_profile(codex_home.path(), "work", "model = 5\n");
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "profile-default");
        assert_eq!(resolved.model_source, ModelSource::BatonConfig);
        assert_eq!(resolved.codex_profile_digest.as_deref(), Some("invalid"));

        // Without tier 2, an invalid native profile falls through to tier 4.
        write_config_json(
            home.path(),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex":"baton-default"},"profiles":{"codex":{"work":{"codexProfile":"work"}}}}"#,
        );
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "baton-default");
        assert_eq!(resolved.model_source, ModelSource::BatonConfig);

        // Without tier 4, the base Codex config model wins.
        write_config_json(
            home.path(),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"codexProfile":"work"}}}}"#,
        );
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "base-codex-model");
        assert_eq!(
            resolved.model_source,
            ModelSource::Harness("base-codex-model".to_string())
        );

        // Without a base config model, the Baton fallback wins.
        std::fs::remove_file(codex_home.path().join("config.toml")).unwrap();
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(
            resolved.model,
            crate::models::default_model(ProviderId::Codex)
        );
        assert_eq!(resolved.model_source, ModelSource::Fallback);

        // A provider-entry codexProfile competes directly with defaultModels[codex].
        write_config_json(
            home.path(),
            r#"{"defaultModels":{"codex":"baton-default"},"codex":{"codexProfile":"work"}}"#,
        );
        write_codex_profile(codex_home.path(), "work", "model = \"native-model\"\n");
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "native-model");
        assert_eq!(resolved.profile, None);

        // Error classes skip tier 3 only and keep the raw profile name.
        type ErrorCase = (&'static str, Box<dyn Fn(&Path)>);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut error_cases: Vec<ErrorCase> = vec![
            ("missing", Box::new(|_| {})),
            (
                "malformed",
                Box::new(|home| write_codex_profile(home, "work", "model = [\n")),
            ),
            (
                "invalid-utf8",
                Box::new(|home| {
                    std::fs::write(home.join("work.config.toml"), [0xff, 0xfe]).unwrap()
                }),
            ),
            (
                "directory",
                Box::new(|home| {
                    std::fs::create_dir_all(home.join("work.config.toml")).unwrap();
                }),
            ),
            (
                "unsupported-key",
                Box::new(|home| write_codex_profile(home, "work", "mcp_servers = { x = 1 }\n")),
            ),
            (
                "wrong-type",
                Box::new(|home| write_codex_profile(home, "work", "model = 5\n")),
            ),
            (
                "invalid-features",
                Box::new(|home| write_codex_profile(home, "work", "[features]\nbad key = true\n")),
            ),
            (
                "over-budget",
                Box::new(|home| {
                    let item = "i".repeat(CODEX_PROFILE_VALUE_LIMIT);
                    write_codex_profile(
                        home,
                        "work",
                        &format!(
                            "project_doc_fallback_filenames = [\"{item}\", \"{item}\", \"{item}\", \"{item}\"]\n"
                        ),
                    );
                }),
            ),
        ];
        #[cfg(unix)]
        error_cases.push((
            "symlink",
            Box::new(|home| {
                write_codex_profile(home, "target", "model = \"native\"\n");
                std::os::unix::fs::symlink(
                    home.join("target.config.toml"),
                    home.join("work.config.toml"),
                )
                .unwrap();
            }),
        ));
        for (label, prepare) in error_cases {
            let case_home = tempfile::tempdir().unwrap();
            let case_codex_home = codex_home_fixture();
            let case_cwd = case_home.path().join("repo");
            std::fs::create_dir_all(&case_cwd).unwrap();
            write_config_json(
                case_home.path(),
                r#"{"codex":{"codexProfile":"work"},"defaultModels":{"codex":"baton-default"}}"#,
            );
            prepare(case_codex_home.path());
            let resolved = resolve_provider_config(
                ProviderId::Codex,
                case_home.path(),
                &case_cwd,
                None,
                Some(case_codex_home.path()),
                None,
            );
            assert_eq!(resolved.model, "baton-default", "{label}");
            assert_eq!(
                resolved.codex_profile_digest.as_deref(),
                Some("invalid"),
                "{label}"
            );
            assert_eq!(
                resolved.codex_profile.as_deref(),
                Some("work"),
                "{label} keeps the raw name for spawn"
            );
        }

        // A relative codex home is an error for tier 3 as well.
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(Path::new("relative")),
            None,
        );
        assert_eq!(resolved.codex_profile_digest.as_deref(), Some("invalid"));

        // An unsafe active name keeps the raw value and skips tier 3.
        write_config_json(
            home.path(),
            r#"{"codex":{"codexProfile":"../escape"},"defaultModels":{"codex":"baton-default"}}"#,
        );
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "baton-default");
        assert_eq!(resolved.codex_profile.as_deref(), Some("../escape"));
        assert_eq!(resolved.codex_profile_digest.as_deref(), Some("invalid"));

        let long_name = "a".repeat(MAX_CODEX_PROFILE_NAME_BYTES + 1);
        write_config_json(
            home.path(),
            &format!(
                r#"{{"codex":{{"codexProfile":"{long_name}"}},"defaultModels":{{"codex":"baton-default"}}}}"#
            ),
        );
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "baton-default");
        assert_eq!(resolved.codex_profile_digest.as_deref(), Some("invalid"));
        assert_eq!(resolved.codex_profile.as_deref(), Some(long_name.as_str()));

        // A whitespace-only native model is ignored.
        write_codex_profile(codex_home.path(), "work", "model = \"   \"\n");
        write_config_json(
            home.path(),
            r#"{"codex":{"codexProfile":"work"},"defaultModels":{"codex":"baton-default"}}"#,
        );
        let resolved = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(resolved.model, "baton-default");
    }

    #[test]
    fn codex_profile_non_openai_provider_key_sources() {
        let mut api_env = BTreeMap::new();
        api_env.insert("LITELLM_API_KEY".to_string(), "gateway-env".to_string());
        let mut auth = codex_auth(AuthMode::Api, api_env, Some("work"), Some("invalid"));
        auth.api_key = None;
        auth.api_key_env_name = "BATON_TEST_ABSENT_CODEX_KEY".to_string();
        assert!(
            !api_credentials_present(&auth),
            "LITELLM_API_KEY in apiEnv is not a Baton key source"
        );
        let env = provider_auth_env(&auth);
        assert!(env.contains(&("LITELLM_API_KEY".to_string(), "gateway-env".to_string())));
        assert!(env.contains(&(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "work".to_string()
        )));

        // An inline/config or apiKeyEnv key exports OPENAI_API_KEY plus the
        // internal markers in API mode.
        let inline = codex_auth(
            AuthMode::Api,
            BTreeMap::new(),
            Some("work"),
            Some("invalid"),
        );
        let env = provider_auth_env(&inline);
        assert!(env.contains(&("OPENAI_API_KEY".to_string(), "resolved-key".to_string())));
        assert!(env.contains(&(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "work".to_string()
        )));

        // Subscription mode exports only the marker pair, never a key or a
        // recipe variable.
        let mut subscription_env = BTreeMap::new();
        subscription_env.insert("OPENAI_BASE_URL".to_string(), "https://gateway".to_string());
        let subscription = codex_auth(
            AuthMode::Subscription,
            subscription_env,
            Some("work"),
            Some("invalid"),
        );
        let env = provider_auth_env(&subscription);
        assert!(
            !env.iter()
                .any(|(name, _)| name == "OPENAI_API_KEY" || name == "OPENAI_BASE_URL"),
            "{env:?}"
        );
        assert!(env.contains(&(
            BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
            "work".to_string()
        )));

        let mut recipe = BTreeMap::new();
        recipe.insert("OPENAI_API_KEY".to_string(), "recipe-key".to_string());
        let auth = codex_auth(AuthMode::Api, recipe, Some("work"), Some("invalid"));
        let mut auth = EffectiveProviderConfig {
            api_key: None,
            api_key_env_name: "BATON_TEST_ABSENT_CODEX_KEY".to_string(),
            ..auth
        };
        assert!(api_credentials_present(&auth));
        let env = provider_auth_env(&auth);
        assert!(env.contains(&("OPENAI_API_KEY".to_string(), "recipe-key".to_string())));

        let mut azure = BTreeMap::new();
        azure.insert("AZURE_OPENAI_API_KEY".to_string(), "azure-key".to_string());
        auth.api_env = azure;
        assert!(api_credentials_present(&auth));

        // The lazy apiKeyCommand source stays supported and carries markers.
        #[cfg(unix)]
        {
            let mut with_command = codex_auth(
                AuthMode::Api,
                BTreeMap::new(),
                Some("work"),
                Some("invalid"),
            );
            with_command.api_key = None;
            with_command.api_key_env_name =
                format!("BATON_TEST_ABSENT_COMMAND_KEY_{}", std::process::id());
            with_command.api_key_command = vec![
                "sh".to_string(),
                "-c".to_string(),
                "printf command-key".to_string(),
            ];
            let env = provider_auth_env(&with_command);
            assert!(env.contains(&("OPENAI_API_KEY".to_string(), "command-key".to_string())));
            assert!(env.contains(&(
                BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
                "work".to_string()
            )));
        }
    }

    #[test]
    fn describe_auth_with_profile_appends_the_codex_profile() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = codex_home_fixture();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        write_codex_profile(codex_home.path(), "litellm-ergo", "model = \"gpt-6.4\"\n");
        write_config_json(
            home.path(),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"mode":"api","apiKeyEnv":"PROFILE_KEY","api_key":"inline-key","codexProfile":"litellm-ergo"}}}}"#,
        );
        let named = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(
            describe_auth_with_profile(&named),
            "api (PROFILE_KEY) [profile work] (codex: litellm-ergo)"
        );

        write_config_json(
            home.path(),
            r#"{"codex":{"mode":"api","apiKeyEnv":"PROFILE_KEY","api_key":"inline-key","codexProfile":"litellm-ergo"}}"#,
        );
        let provider_entry = resolve_provider_config(
            ProviderId::Codex,
            home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(
            describe_auth_with_profile(&provider_entry),
            "api (PROFILE_KEY) (codex: litellm-ergo)"
        );

        let mut invalid = provider_entry.clone();
        invalid.codex_profile = Some("bad\nname".to_string());
        assert_eq!(
            describe_auth_with_profile(&invalid),
            "api (PROFILE_KEY)",
            "an unsafe name produces no suffix"
        );
        invalid.codex_profile = Some("a".repeat(MAX_CODEX_PROFILE_NAME_BYTES + 1));
        assert_eq!(describe_auth_with_profile(&invalid), "api (PROFILE_KEY)");

        assert_eq!(
            display_codex_profile(Some("litellm-ergo")).as_deref(),
            Some("litellm-ergo")
        );
        assert_eq!(display_codex_profile(Some("bad\nname")), None);
        assert_eq!(display_codex_profile(Some("")), None);
        assert_eq!(display_codex_profile(None), None);
    }

    #[test]
    fn vertex_recipe_credentials_need_the_source_fields() {
        let mut auth = EffectiveProviderConfig {
            provider: ProviderId::Claude,
            profile: None,
            mode: AuthMode::Api,
            api_key: None,
            api_key_env_name: "BATON_TEST_ABSENT_VERTEX_KEY".into(),
            api_key_command: Vec::new(),
            api_base_url: None,
            api_source: Some(ApiSource::Vertex),
            api_env: BTreeMap::from([
                ("CLAUDE_CODE_USE_VERTEX".into(), "1".into()),
                ("ANTHROPIC_VERTEX_PROJECT_ID".into(), "proj".into()),
                ("CLOUD_ML_REGION".into(), "us-east5".into()),
            ]),
            model: "claude".into(),
            model_source: ModelSource::Fallback,
            permission_mode: PermissionMode::Default,
            codex_profile: None,
            codex_profile_digest: None,
        };
        assert!(api_credentials_present(&auth));
        auth.api_env.remove("CLOUD_ML_REGION");
        assert!(!api_credentials_present(&auth));
        let mut antigravity = auth.clone();
        antigravity.provider = ProviderId::Antigravity;
        antigravity.api_env = BTreeMap::from([
            ("GOOGLE_GENAI_USE_VERTEXAI".into(), "1".into()),
            ("GOOGLE_CLOUD_PROJECT".into(), "proj".into()),
            ("GOOGLE_CLOUD_LOCATION".into(), "us-central1".into()),
        ]);
        assert!(api_credentials_present(&antigravity));
        antigravity.api_env.remove("GOOGLE_CLOUD_PROJECT");
        assert!(!api_credentials_present(&antigravity));
    }

    #[test]
    fn aws_profile_detection_reads_config_and_credentials_without_cli() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let credentials = dir.path().join("credentials");
        std::fs::write(
            &config,
            "[default]\nregion=us-east-1\n[profile work]\nregion=us-west-2\n[sso-session demo]\n[profile prod]\n",
        )
        .unwrap();
        std::fs::write(
            &credentials,
            "[default]\naws_access_key_id=x\n[personal]\naws_access_key_id=y\n[work]\n",
        )
        .unwrap();
        let names = aws_profile_names(
            Some(&std::fs::read_to_string(&config).unwrap()),
            Some(&std::fs::read_to_string(&credentials).unwrap()),
        );
        assert_eq!(names, vec!["default", "work", "prod", "personal"]);
        let empty = dir.path().join("missing");
        assert!(aws_profile_names(None, Some("")).is_empty());
        assert!(read_cloud_config(&empty).is_none());
    }

    #[test]
    fn gcloud_defaults_use_a_project_and_an_existing_adc_file() {
        let dir = tempfile::tempdir().unwrap();
        let adc = dir.path().join("application_default_credentials.json");
        let (project, present) =
            gcloud_defaults_from(Some("demo-project".into()), std::slice::from_ref(&adc));
        assert_eq!(project.as_deref(), Some("demo-project"));
        assert!(!present);
        std::fs::write(&adc, "{}").unwrap();
        let (project, present) = gcloud_defaults_from(Some("  ".into()), &[adc]);
        assert_eq!(project, None);
        assert!(present);
    }

    #[test]
    fn recipe_env_names_cover_vertex_and_bedrock_and_respect_provider() {
        let claude = recipe_env_names(ProviderId::Claude);
        for name in [
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "ANTHROPIC_VERTEX_PROJECT_ID",
            "CLOUD_ML_REGION",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "ANTHROPIC_BASE_URL",
        ] {
            assert!(claude.contains(&name), "missing {name}");
        }
        assert!(recipe_env_names(ProviderId::Grok).contains(&"GROK_XAI_API_BASE_URL"));
    }
}
