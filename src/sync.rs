use anyhow::{bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

use crate::types::ProviderId;

fn mcp_enabled_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// A stdio server runs this command. Empty when `url` names a remote
    /// server.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// A remote HTTP MCP server. Exactly one of `command` or `url` is set.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "mcp_enabled_default")]
    pub enabled: bool,
}

impl McpServerConfig {
    pub fn stdio(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            enabled: true,
        }
    }

    pub fn remote(url: impl Into<String>) -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.into()),
            headers: BTreeMap::new(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BatonMcpRegistry {
    #[serde(default, flatten)]
    pub servers: BTreeMap<String, McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedMcpServer {
    pub name: String,
    pub reason: String,
    /// A missing variable or unsafe old entry must not erase a working entry
    /// already written into a harness config. A disabled server is removed.
    pub keep_existing: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpSyncPlan {
    pub servers: BTreeMap<String, McpServerConfig>,
    pub skipped: Vec<SkippedMcpServer>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpSyncReport {
    pub harnesses: Vec<(String, Vec<String>)>,
    pub skipped: Vec<SkippedMcpServer>,
}

/// The harness configs an explicit MCP sync can write into.
pub const MCP_SYNC_HARNESSES: [&str; 6] = [
    "antigravity",
    "claude",
    "codex",
    "cursor",
    "grok",
    "opencode",
];

/// One harness config's result from an explicit MCP sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HarnessMcpSync {
    pub harness: String,
    pub path: String,
    pub servers: Vec<String>,
    pub changed: bool,
    pub backup: Option<String>,
    pub error: Option<String>,
}

/// The result of syncing the Baton registry into the requested harnesses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpSyncOutcome {
    pub servers: Vec<String>,
    pub harnesses: Vec<HarnessMcpSync>,
    pub skipped: Vec<SkippedMcpServer>,
}

/// A server name becomes a JSON object key and a TOML path segment. Keep it to
/// the same safe shape a person can type in `/mcp add`.
pub fn validate_mcp_server_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        bail!("server name cannot be empty");
    };
    if !first.is_ascii_lowercase() {
        bail!("server name must start with a lowercase ASCII letter");
    }
    if name.len() > 48 {
        bail!("server name must be at most 48 characters");
    }
    if !name.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    }) {
        bail!("server name may use only lowercase ASCII letters, digits, '-' and '_'");
    }
    Ok(())
}

fn valid_environment_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn expand_mcp_value<F>(value: &str, lookup: &F) -> std::result::Result<String, String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut output = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            output.push_str(&rest[start..]);
            return Ok(output);
        };
        let expression = &after[..end];
        if let Some(secret) = expression.strip_prefix("secret:") {
            let secret = secret.trim();
            if !crate::mcp_secret::valid_name(secret) {
                return Err(format!("invalid secret reference ${{{expression}}}"));
            }
            output.push_str(&format!("${{secret:{secret}}}"));
            rest = &after[end + 1..];
            continue;
        }
        let (name, default) = if let Some(name) = expression.strip_prefix("env:") {
            (name, None)
        } else if let Some((name, default)) = expression.split_once(":-") {
            (name, Some(default))
        } else {
            (expression, None)
        };
        if !valid_environment_name(name) {
            return Err(format!("invalid environment reference ${{{expression}}}"));
        }
        match (lookup(name), default) {
            (Some(value), Some(default)) if value.is_empty() => output.push_str(default),
            (Some(value), _) => output.push_str(&value),
            (None, Some(default)) => output.push_str(default),
            (None, None) => {
                return Err(format!("missing environment variable {name}"));
            }
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    Ok(output)
}

fn expand_mcp_secrets<F>(value: &str, lookup: &F) -> std::result::Result<String, String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut output = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${secret:") {
        output.push_str(&rest[..start]);
        let after = &rest[start + "${secret:".len()..];
        let Some(end) = after.find('}') else {
            return Err("unterminated secret reference".to_string());
        };
        let name = after[..end].trim();
        if !crate::mcp_secret::valid_name(name) {
            return Err(format!("invalid secret reference ${{secret:{name}}}"));
        }
        match lookup(name).filter(|secret| !secret.is_empty()) {
            Some(secret) => output.push_str(&secret),
            None => {
                return Err(format!(
                    "missing MCP secret {name}; set it with /mcp secret set {name}"
                ))
            }
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    Ok(output)
}

fn expand_value<F, S>(value: &str, lookup: &F, secrets: &S) -> std::result::Result<String, String>
where
    F: Fn(&str) -> Option<String>,
    S: Fn(&str) -> Option<String>,
{
    let expanded = expand_mcp_value(value, lookup)?;
    expand_mcp_secrets(&expanded, secrets)
}

pub(crate) fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

pub(crate) fn validate_remote_url(url: &str) -> std::result::Result<(), String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("url must start with http:// or https://".to_string());
    };
    if scheme != "http" && scheme != "https" {
        return Err("url must start with http:// or https://".to_string());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err("url must name a host".to_string());
    }
    Ok(())
}

fn resolve_mcp_registry_with<F, S>(
    registry: &BatonMcpRegistry,
    lookup: F,
    secrets: S,
) -> McpSyncPlan
where
    F: Fn(&str) -> Option<String>,
    S: Fn(&str) -> Option<String>,
{
    let mut servers = BTreeMap::new();
    let mut skipped = Vec::new();
    for (name, server) in &registry.servers {
        if !server.enabled {
            skipped.push(SkippedMcpServer {
                name: name.clone(),
                reason: "disabled".to_string(),
                keep_existing: false,
            });
            continue;
        }
        if let Err(error) = validate_mcp_server_name(name) {
            skipped.push(SkippedMcpServer {
                name: name.clone(),
                reason: error.to_string(),
                keep_existing: true,
            });
            continue;
        }
        let expanded = (|| -> std::result::Result<McpServerConfig, String> {
            let command = expand_value(&server.command, &lookup, &secrets)?;
            let url = match &server.url {
                Some(url) => Some(expand_value(url, &lookup, &secrets)?),
                None => None,
            };
            let has_command = !command.trim().is_empty();
            let has_url = url.as_deref().is_some_and(|value| !value.trim().is_empty());
            match (has_command, has_url) {
                (true, true) => Err("set command or url, not both".to_string()),
                (false, false) => {
                    Err("command or url is required after environment expansion".to_string())
                }
                (true, false) => {
                    if server.url.is_some() {
                        return Err("url is empty after environment expansion".to_string());
                    }
                    if !server.headers.is_empty() {
                        return Err("headers require url".to_string());
                    }
                    let mut args = Vec::with_capacity(server.args.len());
                    for arg in &server.args {
                        args.push(expand_value(arg, &lookup, &secrets)?);
                    }
                    let mut env = BTreeMap::new();
                    for (key, value) in &server.env {
                        env.insert(key.clone(), expand_value(value, &lookup, &secrets)?);
                    }
                    Ok(McpServerConfig {
                        command,
                        args,
                        env,
                        url: None,
                        headers: BTreeMap::new(),
                        enabled: true,
                    })
                }
                (false, true) => {
                    if !server.args.is_empty() || !server.env.is_empty() {
                        return Err("args and env require command".to_string());
                    }
                    let url = url.unwrap_or_default();
                    validate_remote_url(&url)?;
                    let mut headers = BTreeMap::new();
                    for (key, value) in &server.headers {
                        if !valid_header_name(key) {
                            return Err(format!("invalid header name {key}"));
                        }
                        headers.insert(key.clone(), expand_value(value, &lookup, &secrets)?);
                    }
                    Ok(McpServerConfig {
                        command: String::new(),
                        args: Vec::new(),
                        env: BTreeMap::new(),
                        url: Some(url),
                        headers,
                        enabled: true,
                    })
                }
            }
        })();
        match expanded {
            Ok(server) => {
                servers.insert(name.clone(), server);
            }
            Err(reason) => skipped.push(SkippedMcpServer {
                name: name.clone(),
                reason,
                keep_existing: true,
            }),
        }
    }
    McpSyncPlan { servers, skipped }
}

/// Expands `${NAME}`, `${NAME:-default}`, and `${env:NAME}` in command, args,
/// env, url, and header values. A disabled, unsafe, ambiguous, or incomplete
/// server is left out and named in `skipped`.
pub fn resolve_mcp_registry(registry: &BatonMcpRegistry) -> McpSyncPlan {
    resolve_mcp_registry_with(
        registry,
        |name| std::env::var(name).ok(),
        crate::mcp_secret::load,
    )
}

pub fn mcp_registry_path(home: &Path) -> PathBuf {
    home.join("mcp.json")
}

/// Serializes in-process MCP registry load-modify-save pairs. Adoption runs in
/// a background import thread while `/mcp` edits run in the TUI thread, so a
/// stale snapshot must not overwrite a user edit. Hold this guard across the
/// whole load, edit, and save.
static MCP_REGISTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn lock_mcp_registry() -> std::sync::MutexGuard<'static, ()> {
    MCP_REGISTRY_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn load_mcp_registry(home: &Path) -> Result<BatonMcpRegistry> {
    let path = mcp_registry_path(home);
    if !path.exists() {
        return Ok(BatonMcpRegistry::default());
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&contents)
        .with_context(|| format!("{} is not a valid MCP registry", path.display()))
}

/// The local harness files Baton reads when adopting MCP servers. Paths derive
/// from the user home above the Baton home, so a test home never reads the
/// developer's real configs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessMcpSources {
    pub claude_state: PathBuf,
    pub codex_config: PathBuf,
    pub antigravity_mcp: PathBuf,
    pub gemini_settings: PathBuf,
    pub opencode_config: PathBuf,
    pub cursor_mcp: PathBuf,
    pub grok_config: PathBuf,
}

impl HarnessMcpSources {
    /// Resolves each harness's documented home, including its environment
    /// override. A custom `BATON_HOME` must not hide the user's real harness
    /// configs.
    pub fn from_environment() -> Self {
        let gemini_home = crate::paths::gemini_global_home();
        Self {
            claude_state: claude_global_state_path(),
            codex_config: crate::paths::codex_global_home().join("config.toml"),
            antigravity_mcp: gemini_home.join("config/mcp_config.json"),
            gemini_settings: gemini_home.join("settings.json"),
            opencode_config: opencode_config_path(),
            cursor_mcp: crate::paths::cursor_global_home().join("mcp.json"),
            grok_config: crate::paths::grok_global_home().join("config.toml"),
        }
    }

    /// Resolves harness homes relative to a test Baton home. Tests use this
    /// instead of the process environment so a probe never reads the user's
    /// real configs.
    pub fn from_baton_home(baton_home: &Path) -> Self {
        let user_home = baton_home.parent().unwrap_or(baton_home);
        Self {
            claude_state: user_home.join(".claude.json"),
            codex_config: user_home.join(".codex/config.toml"),
            antigravity_mcp: user_home.join(".gemini/config/mcp_config.json"),
            gemini_settings: user_home.join(".gemini/settings.json"),
            opencode_config: user_home.join(".config/opencode/opencode.json"),
            cursor_mcp: user_home.join(".cursor/mcp.json"),
            grok_config: user_home.join(".grok/config.toml"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpAdoptionReport {
    pub adopted: Vec<(String, String)>,
    pub skipped: Vec<(String, String)>,
}

impl McpAdoptionReport {
    pub fn notice(&self) -> Option<String> {
        if self.adopted.is_empty() {
            return None;
        }
        let count = self.adopted.len();
        Some(format!(
            "imported {count} MCP {} from local harnesses",
            if count == 1 { "server" } else { "servers" }
        ))
    }
}

/// Imports every MCP server the local harness configs name and the Baton
/// registry does not already own. Existing Baton entries always win, so a
/// harness edit cannot rewrite a server the user configured here.
pub fn adopt_harness_mcp_servers(baton_home: &Path) -> Result<McpAdoptionReport> {
    adopt_harness_mcp_servers_at(baton_home, &HarnessMcpSources::from_environment())
}

pub fn adopt_harness_mcp_servers_at(
    baton_home: &Path,
    sources: &HarnessMcpSources,
) -> Result<McpAdoptionReport> {
    let _registry_lock = lock_mcp_registry();
    let mut registry = load_mcp_registry(baton_home)?;
    let mut report = McpAdoptionReport::default();
    let discovered = [
        ("Codex", read_codex_mcp_servers(&sources.codex_config)),
        (
            "Claude Code",
            read_json_mcp_servers(&sources.claude_state, "mcpServers"),
        ),
        (
            "Antigravity",
            read_json_mcp_servers(&sources.antigravity_mcp, "mcpServers"),
        ),
        (
            "Gemini",
            read_json_mcp_servers(&sources.gemini_settings, "mcpServers"),
        ),
        (
            "Cursor",
            read_json_mcp_servers(&sources.cursor_mcp, "mcpServers"),
        ),
        (
            "OpenCode",
            read_opencode_mcp_servers(&sources.opencode_config),
        ),
        ("Grok", read_grok_mcp_servers(&sources.grok_config)),
    ];
    for (source, servers) in discovered {
        for (name, server) in servers {
            if registry.servers.contains_key(&name) {
                continue;
            }
            if let Err(error) = validate_mcp_server_name(&name) {
                report.skipped.push((name, error.to_string()));
                continue;
            }
            registry.servers.insert(name.clone(), server);
            report.adopted.push((name, source.to_string()));
        }
    }
    if !report.adopted.is_empty() {
        save_mcp_registry(baton_home, &registry)?;
    }
    Ok(report)
}

const HARNESS_MCP_FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// Reads one harness config without following a symlink or reading an
/// unbounded file. A malformed or oversized file is treated as absent so one
/// harness cannot block adoption from the others.
fn read_harness_mcp_file(path: &Path) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > HARNESS_MCP_FILE_MAX_BYTES
    {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn read_json_file(path: &Path) -> Option<Value> {
    read_harness_mcp_file(path).and_then(|contents| serde_json::from_str(&contents).ok())
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|value| (key.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn json_mcp_server(value: &Value) -> Option<McpServerConfig> {
    let enabled = value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if let Some(url) = value
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        return Some(McpServerConfig {
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.to_string()),
            headers: string_map(value.get("headers")),
            enabled,
        });
    }
    let command = value
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if command.is_empty() {
        return None;
    }
    let args = value
        .get("args")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(McpServerConfig {
        command: command.to_string(),
        args,
        env: string_map(value.get("env")),
        url: None,
        headers: BTreeMap::new(),
        enabled,
    })
}

fn read_json_mcp_servers(path: &Path, key: &str) -> Vec<(String, McpServerConfig)> {
    let Some(value) = read_json_file(path) else {
        return Vec::new();
    };
    let Some(servers) = value.get(key).and_then(Value::as_object) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, value)| json_mcp_server(value).map(|server| (name.clone(), server)))
        .collect()
}

fn read_opencode_mcp_servers(path: &Path) -> Vec<(String, McpServerConfig)> {
    let Some(value) = read_json_file(path) else {
        return Vec::new();
    };
    let Some(servers) = value.get("mcp").and_then(Value::as_object) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, value)| opencode_mcp_server(value).map(|server| (name.clone(), server)))
        .collect()
}

fn opencode_mcp_server(value: &Value) -> Option<McpServerConfig> {
    let enabled = value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind == "remote" || value.get("url").is_some() {
        let url = value.get("url").and_then(Value::as_str)?.trim();
        if url.is_empty() {
            return None;
        }
        return Some(McpServerConfig {
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.to_string()),
            headers: string_map(value.get("headers")),
            enabled,
        });
    }
    let command_value = value.get("command")?;
    let (command, args) = if let Some(array) = command_value.as_array() {
        let mut parts = array.iter().filter_map(Value::as_str);
        (
            parts.next()?.to_string(),
            parts.map(str::to_string).collect(),
        )
    } else {
        (command_value.as_str()?.to_string(), Vec::new())
    };
    if command.trim().is_empty() {
        return None;
    }
    Some(McpServerConfig {
        command,
        args,
        env: string_map(value.get("environment").or_else(|| value.get("env"))),
        url: None,
        headers: BTreeMap::new(),
        enabled,
    })
}

fn read_grok_mcp_servers(path: &Path) -> Vec<(String, McpServerConfig)> {
    let Some(value) = read_harness_mcp_file(path)
        .and_then(|contents| toml::from_str::<toml::Value>(&contents).ok())
    else {
        return Vec::new();
    };
    let Some(servers) = value.get("mcp_servers").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, value)| grok_mcp_server(value).map(|server| (name.clone(), server)))
        .collect()
}

fn grok_mcp_server(value: &toml::Value) -> Option<McpServerConfig> {
    let table = value.as_table()?;
    let enabled = table
        .get("enabled")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    if let Some(url) = table
        .get("url")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        return Some(McpServerConfig {
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.to_string()),
            headers: toml_string_map(table.get("headers")),
            enabled,
        });
    }
    let command = table.get("command").and_then(toml::Value::as_str)?.trim();
    if command.is_empty() {
        return None;
    }
    let args = table
        .get("args")
        .and_then(toml::Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(toml::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(McpServerConfig {
        command: command.to_string(),
        args,
        env: toml_string_map(table.get("env")),
        url: None,
        headers: BTreeMap::new(),
        enabled,
    })
}

fn read_codex_mcp_servers(path: &Path) -> Vec<(String, McpServerConfig)> {
    let Some(value) = read_harness_mcp_file(path)
        .and_then(|contents| toml::from_str::<toml::Value>(&contents).ok())
    else {
        return Vec::new();
    };
    let Some(servers) = value.get("mcp_servers").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, value)| codex_mcp_server(value).map(|server| (name.clone(), server)))
        .collect()
}

fn toml_string_map(value: Option<&toml::Value>) -> BTreeMap<String, String> {
    value
        .and_then(toml::Value::as_table)
        .map(|table| {
            table
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|value| (key.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn codex_mcp_server(value: &toml::Value) -> Option<McpServerConfig> {
    let table = value.as_table()?;
    let enabled = table
        .get("enabled")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    if let Some(url) = table
        .get("url")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        let mut headers = toml_string_map(table.get("http_headers"));
        if let Some(variable) = table
            .get("bearer_token_env_var")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|variable| !variable.is_empty())
        {
            headers.insert(
                "Authorization".to_string(),
                format!("Bearer ${{{variable}}}"),
            );
        }
        if let Some(variables) = table
            .get("env_http_headers")
            .and_then(toml::Value::as_table)
        {
            for (header, value) in variables {
                if let Some(variable) = value.as_str().map(str::trim).filter(|var| !var.is_empty())
                {
                    headers.insert(header.clone(), format!("${{{variable}}}"));
                }
            }
        }
        return Some(McpServerConfig {
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.to_string()),
            headers,
            enabled,
        });
    }
    let command = table.get("command").and_then(toml::Value::as_str)?.trim();
    if command.is_empty() {
        return None;
    }
    let args = table
        .get("args")
        .and_then(toml::Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(toml::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(McpServerConfig {
        command: command.to_string(),
        args,
        env: toml_string_map(table.get("env")),
        url: None,
        headers: BTreeMap::new(),
        enabled,
    })
}

/// Claude reads project-scoped MCP servers from `.mcp.json` at the project
/// root. Baton shows them so `/mcp list` is not blind to servers the harness
/// will load; the project owns the file.
pub fn project_mcp_path(cwd: &Path) -> PathBuf {
    cwd.join(".mcp.json")
}

pub fn load_project_mcp_servers(cwd: &Path) -> Result<BTreeMap<String, McpServerConfig>> {
    let path = project_mcp_path(cwd);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let value: Value = serde_json::from_str(&contents)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    let Some(servers) = value.get("mcpServers") else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_value(servers.clone())
        .with_context(|| format!("{} has an invalid mcpServers map", path.display()))
}

/// Adds one server to the project root `.mcp.json` and preserves every other
/// key and server already in the file. Baton only appends here; the project
/// owns the rest of the document.
pub fn add_project_mcp_server(cwd: &Path, name: &str, server: &McpServerConfig) -> Result<PathBuf> {
    validate_mcp_server_name(name)?;
    let path = project_mcp_path(cwd);
    let mut value: Value = if path.is_file() {
        let contents = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        serde_json::from_str(&contents)
            .with_context(|| format!("{} is not valid JSON", path.display()))?
    } else {
        serde_json::json!({})
    };
    let Some(object) = value.as_object_mut() else {
        anyhow::bail!("{} is not a JSON object", path.display());
    };
    let servers = object
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}));
    let Some(servers) = servers.as_object_mut() else {
        anyhow::bail!("{} mcpServers is not an object", path.display());
    };
    servers.insert(name.to_string(), serde_json::to_value(server)?);
    write_project_mcp_value(&path, &value)?;
    Ok(path)
}

/// Removes one server from the project root `.mcp.json` and preserves every
/// other key and server.
pub fn remove_project_mcp_server(cwd: &Path, name: &str) -> Result<PathBuf> {
    let path = project_mcp_path(cwd);
    if !path.is_file() {
        anyhow::bail!("no project MCP file at {}", path.display());
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let mut value: Value = serde_json::from_str(&contents)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    let Some(servers) = value.get_mut("mcpServers").and_then(Value::as_object_mut) else {
        anyhow::bail!("{} has no mcpServers map", path.display());
    };
    if servers.remove(name).is_none() {
        anyhow::bail!("no project MCP server named {name}");
    }
    write_project_mcp_value(&path, &value)?;
    Ok(path)
}

fn write_project_mcp_value(path: &Path, value: &Value) -> Result<()> {
    let contents = format!("{}\n", serde_json::to_string_pretty(value)?);
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(());
    }
    let temp = path.with_file_name(format!(".mcp.json.{}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        std::fs::write(&temp, &contents)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        std::fs::rename(&temp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub fn save_mcp_registry(home: &Path, registry: &BatonMcpRegistry) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(home).with_context(|| format!("cannot create {}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = mcp_registry_path(home);
    let temp = home.join(format!(".mcp.json.{}.tmp", std::process::id()));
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
        handle.write_all(format!("{}\n", serde_json::to_string_pretty(registry)?).as_bytes())?;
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

/// What a pre-edit backup did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupOutcome {
    /// The config was absent or blank, so there was nothing to keep.
    NothingToKeep,
    /// The config already holds the bytes the sync would write.
    Unchanged,
    /// The previous bytes now sit in `<name>.bak`.
    Saved,
}

/// Keeps one pre-edit copy beside an agent config before a sync replaces it.
/// A missing or blank file has nothing to keep; a config that already holds
/// the next bytes is left alone; a symlinked config or backup is refused so
/// the write never follows a link outside the intended path.
fn backup_agent_config(path: &Path, next: &[u8]) -> Result<BackupOutcome> {
    use std::io::Write;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BackupOutcome::NothingToKeep)
        }
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", path.display()))
        }
    };
    if metadata.file_type().is_symlink() {
        bail!("refusing to edit {}: it is a symlink", path.display());
    }
    if !metadata.is_file() {
        bail!(
            "refusing to edit {}: it is not a regular file",
            path.display()
        );
    }
    let current = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    if current.iter().all(u8::is_ascii_whitespace) {
        return Ok(BackupOutcome::NothingToKeep);
    }
    if current == next {
        return Ok(BackupOutcome::Unchanged);
    }
    let backup = backup_path(path);
    if let Ok(metadata) = std::fs::symlink_metadata(&backup) {
        if metadata.file_type().is_symlink() {
            bail!("refusing to replace symlinked backup {}", backup.display());
        }
    }
    let temp = backup.with_file_name(format!(
        ".{}.{}.tmp",
        backup.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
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
        handle.write_all(&current)?;
        handle.sync_all()?;
        std::fs::set_permissions(&temp, metadata.permissions())
            .with_context(|| format!("cannot set permissions on {}", temp.display()))?;
        std::fs::rename(&temp, &backup)
            .with_context(|| format!("cannot replace {}", backup.display()))?;
        #[cfg(unix)]
        if let Some(parent) = backup.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result?;
    Ok(BackupOutcome::Saved)
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    path.with_file_name(name)
}

/// What one harness restore did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HarnessMcpRestore {
    pub harness: String,
    pub path: String,
    pub restored: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct McpRestoreOutcome {
    pub harnesses: Vec<HarnessMcpRestore>,
}

/// Restores each harness config from the `<config>.bak` copy a previous sync
/// kept, then removes that backup once the bytes are back in place. A missing
/// backup, a symlinked config or backup, or a non-text backup is reported in
/// that harness row without blocking the others.
pub fn restore_mcp_backups(harnesses: &[String]) -> McpRestoreOutcome {
    let targets: Vec<(&str, PathBuf)> = harnesses
        .iter()
        .filter_map(|harness| {
            mcp_harness_config_path(harness)
                .ok()
                .map(|path| (harness.as_str(), path))
        })
        .collect();
    restore_mcp_backups_at(&targets)
}

fn restore_mcp_backups_at(targets: &[(&str, PathBuf)]) -> McpRestoreOutcome {
    let harnesses = targets
        .iter()
        .map(
            |(harness, path)| match restore_agent_config_from_backup(path) {
                Ok(()) => HarnessMcpRestore {
                    harness: (*harness).to_string(),
                    path: path.to_string_lossy().to_string(),
                    restored: true,
                    error: None,
                },
                Err(error) => HarnessMcpRestore {
                    harness: (*harness).to_string(),
                    path: path.to_string_lossy().to_string(),
                    restored: false,
                    error: Some(error.to_string()),
                },
            },
        )
        .collect();
    McpRestoreOutcome { harnesses }
}

fn restore_agent_config_from_backup(path: &Path) -> Result<()> {
    let backup = backup_path(path);
    let backup_metadata = match std::fs::symlink_metadata(&backup) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            bail!("no backup at {}", backup.display())
        }
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", backup.display()))
        }
    };
    if backup_metadata.file_type().is_symlink() {
        bail!("refusing to restore symlinked backup {}", backup.display());
    }
    if !backup_metadata.is_file() {
        bail!(
            "refusing to restore {}: it is not a regular file",
            backup.display()
        );
    }
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            bail!("refusing to edit {}: it is a symlink", path.display());
        }
        if !metadata.is_file() {
            bail!(
                "refusing to edit {}: it is not a regular file",
                path.display()
            );
        }
    }
    let bytes =
        std::fs::read(&backup).with_context(|| format!("cannot read {}", backup.display()))?;
    let text = std::str::from_utf8(&bytes)
        .with_context(|| format!("backup {} is not UTF-8 text", backup.display()))?;
    write_text_atomic(path, text)?;
    std::fs::remove_file(&backup).with_context(|| format!("cannot remove {}", backup.display()))?;
    Ok(())
}

fn write_text_atomic(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let temp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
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
        handle.write_all(contents.as_bytes())?;
        handle.sync_all()?;
        std::fs::rename(&temp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// The key Claude uses for a trusted folder: an absolute normalized path,
/// with forward slashes on Windows.
fn claude_trust_key(cwd: &Path) -> String {
    let absolute = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let rendered = absolute.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        rendered.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        rendered
    }
}

/// Marks a Claude worktree root as trusted in the global config. Returns
/// false when the entry already exists. A missing config is created; a
/// malformed config is refused and left untouched.
pub fn trust_claude_workspace(cwd: &Path) -> Result<bool> {
    trust_claude_workspace_at(&claude_global_state_path(), cwd)
}

fn trust_claude_workspace_at(config_path: &Path, cwd: &Path) -> Result<bool> {
    let mut config = match std::fs::read_to_string(config_path) {
        Ok(text) => serde_json::from_str::<Value>(&text)
            .with_context(|| format!("{} is not valid JSON", config_path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Value::Object(Default::default())
        }
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", config_path.display()))
        }
    };
    let Some(object) = config.as_object_mut() else {
        bail!("{} is not a JSON object", config_path.display());
    };
    let projects = object
        .entry("projects".to_string())
        .or_insert_with(|| Value::Object(Default::default()));
    let Some(projects) = projects.as_object_mut() else {
        bail!("{} projects is not a JSON object", config_path.display());
    };
    let key = claude_trust_key(cwd);
    let entry = projects
        .entry(key)
        .or_insert_with(|| Value::Object(Default::default()));
    let Some(entry) = entry.as_object_mut() else {
        bail!("{} trust entry is not a JSON object", config_path.display());
    };
    if entry.get("hasTrustDialogAccepted").and_then(Value::as_bool) == Some(true) {
        return Ok(false);
    }
    entry.insert("hasTrustDialogAccepted".to_string(), Value::Bool(true));
    write_json_mode_0600(config_path, &config)?;
    Ok(true)
}

fn write_json_mode_0600(path: &Path, value: &Value) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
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
        handle.write_all(format!("{}\n", serde_json::to_string_pretty(value)?).as_bytes())?;
        handle.sync_all()?;
        std::fs::rename(&temp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn claude_global_state_path() -> PathBuf {
    claude_state_path(std::env::var("CLAUDE_CONFIG_DIR").ok().as_deref())
}

/// Claude keeps its state next to the default `~/.claude` directory, but
/// inside an explicit `CLAUDE_CONFIG_DIR`.
fn claude_state_path(config_dir: Option<&str>) -> PathBuf {
    match config_dir.map(str::trim).filter(|value| !value.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(".claude.json"),
        None => dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".claude.json"),
    }
}

fn preserved_json_servers(
    existing: &Value,
    object_key: &str,
    preserve: &BTreeSet<String>,
) -> BTreeMap<String, Value> {
    let mut entries = BTreeMap::new();
    if let Some(Value::Object(map)) = existing.get(object_key) {
        for name in preserve {
            if let Some(server) = map.get(name) {
                entries.insert(name.clone(), server.clone());
            }
        }
    }
    entries
}

fn mcp_server_json(server: &McpServerConfig) -> Value {
    if let Some(url) = &server.url {
        let mut value = serde_json::json!({ "type": "http", "url": url });
        if !server.headers.is_empty() {
            value["headers"] = serde_json::json!(server.headers);
        }
        return value;
    }
    serde_json::json!({
        "command": server.command,
        "args": server.args,
        "env": server.env,
    })
}

pub fn sync_mcp_to_claude(
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_claude_at(&claude_global_state_path(), registry, preserve)
}

fn sync_mcp_to_claude_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let mut state: Value = if path.is_file() {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };
    let mut mcp_json = preserved_json_servers(&state, "mcpServers", preserve);
    for (name, server) in &registry.servers {
        mcp_json.insert(name.clone(), mcp_server_json(server));
    }
    if let Value::Object(map) = &mut state {
        map.insert("mcpServers".to_string(), serde_json::to_value(mcp_json)?);
    }
    let names = registry.servers.keys().cloned().collect::<Vec<_>>();
    let contents = format!("{}\n", serde_json::to_string_pretty(&state)?);
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(names);
    }
    write_json_mode_0600(path, &state)?;
    Ok(names)
}

/// `DocumentMut` inherits `Table::remove`, which matches one literal key, while
/// `entry` resolves a dotted path. Remove a disabled server from the
/// `mcp_servers` table by its literal name.
fn remove_toml_mcp_server(document: &mut toml_edit::DocumentMut, name: &str) {
    let Some(servers) = document.get_mut("mcp_servers") else {
        return;
    };
    if let Some(table) = servers.as_table_mut() {
        table.remove(name);
    } else if let Some(table) = servers.as_inline_table_mut() {
        table.remove(name);
    }
}

pub fn sync_mcp_to_codex(
    registry: &BatonMcpRegistry,
    disabled: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_codex_at(
        &crate::paths::codex_global_home().join("config.toml"),
        registry,
        disabled,
    )
}

fn sync_mcp_to_codex_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    disabled: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let contents = if path.is_file() {
        std::fs::read_to_string(path)?
    } else {
        String::new()
    };
    let mut document = contents
        .parse::<toml_edit::DocumentMut>()
        .unwrap_or_default();
    let server_names: Vec<String> = registry.servers.keys().cloned().collect();
    for name in disabled {
        remove_toml_mcp_server(&mut document, name);
    }
    let servers = toml_mcp_servers(&mut document, path)?;
    for (name, server) in &registry.servers {
        let table = toml_mcp_server_section(servers, name, path)?;
        if let Some(url) = &server.url {
            for key in [
                "command",
                "args",
                "env",
                "bearer_token_env_var",
                "env_http_headers",
            ] {
                table.remove(key);
            }
            table["url"] = toml_edit::value(url.clone());
            if server.headers.is_empty() {
                table.remove("http_headers");
            } else {
                let mut headers = toml_edit::Table::new();
                for (key, value) in &server.headers {
                    headers[key] = toml_edit::value(value.clone());
                }
                table["http_headers"] = toml_edit::Item::Table(headers);
            }
        } else {
            for key in [
                "url",
                "http_headers",
                "bearer_token_env_var",
                "env_http_headers",
            ] {
                table.remove(key);
            }
            table["command"] = toml_edit::value(server.command.clone());
            let args: toml_edit::Array = server.args.iter().map(|arg| arg.as_str()).collect();
            table["args"] = toml_edit::value(args);
            if server.env.is_empty() {
                table.remove("env");
            } else {
                let mut env = toml_edit::Table::new();
                for (key, value) in &server.env {
                    env[key] = toml_edit::value(value.clone());
                }
                table["env"] = toml_edit::Item::Table(env);
            }
        }
    }
    let contents = document.to_string();
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(server_names);
    }
    write_text_atomic(path, &contents)?;
    Ok(server_names)
}

/// The `mcp_servers` table Codex and Grok both read from their `config.toml`.
fn toml_mcp_servers<'a>(
    document: &'a mut toml_edit::DocumentMut,
    path: &Path,
) -> Result<&'a mut toml_edit::Table> {
    let servers_item = document
        .entry("mcp_servers")
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    if servers_item.is_inline_table() {
        let owned = servers_item.clone();
        if let Ok(table) = owned.into_table() {
            *servers_item = toml_edit::Item::Table(table);
        }
    }
    servers_item
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("mcp_servers in {} is not a table", path.display()))
}

/// One `[mcp_servers.<name>]` section, converting an inline table in place.
fn toml_mcp_server_section<'a>(
    servers: &'a mut toml_edit::Table,
    name: &str,
    path: &Path,
) -> Result<&'a mut toml_edit::Table> {
    let section = servers
        .entry(name)
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    if section.is_inline_table() {
        let owned = section.clone();
        if let Ok(table) = owned.into_table() {
            *section = toml_edit::Item::Table(table);
        }
    }
    section
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("mcp_servers.{name} in {} is not a table", path.display()))
}

pub fn sync_mcp_to_grok(
    registry: &BatonMcpRegistry,
    disabled: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_grok_at(
        &crate::paths::grok_global_home().join("config.toml"),
        registry,
        disabled,
    )
}

/// Grok reads `[mcp_servers.<name>]` from `~/.grok/config.toml`; a remote entry
/// carries `url` and `headers`, and a stdio entry carries `command`, `args`,
/// and `env`.
fn sync_mcp_to_grok_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    disabled: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let contents = if path.is_file() {
        std::fs::read_to_string(path)?
    } else {
        String::new()
    };
    let mut document = contents
        .parse::<toml_edit::DocumentMut>()
        .unwrap_or_default();
    let server_names: Vec<String> = registry.servers.keys().cloned().collect();
    for name in disabled {
        remove_toml_mcp_server(&mut document, name);
    }
    let servers = toml_mcp_servers(&mut document, path)?;
    for (name, server) in &registry.servers {
        let table = toml_mcp_server_section(servers, name, path)?;
        if let Some(url) = &server.url {
            for key in ["command", "args", "env"] {
                table.remove(key);
            }
            table["url"] = toml_edit::value(url.clone());
            if server.headers.is_empty() {
                table.remove("headers");
            } else {
                let mut headers = toml_edit::Table::new();
                for (key, value) in &server.headers {
                    headers[key] = toml_edit::value(value.clone());
                }
                table["headers"] = toml_edit::Item::Table(headers);
            }
        } else {
            for key in ["url", "headers"] {
                table.remove(key);
            }
            table["command"] = toml_edit::value(server.command.clone());
            let args: toml_edit::Array = server.args.iter().map(|arg| arg.as_str()).collect();
            table["args"] = toml_edit::value(args);
            if server.env.is_empty() {
                table.remove("env");
            } else {
                let mut env = toml_edit::Table::new();
                for (key, value) in &server.env {
                    env[key] = toml_edit::value(value.clone());
                }
                table["env"] = toml_edit::Item::Table(env);
            }
        }
    }
    let contents = document.to_string();
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(server_names);
    }
    write_text_atomic(path, &contents)?;
    Ok(server_names)
}

pub fn sync_mcp_to_cursor(
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_cursor_at(
        &crate::paths::cursor_global_home().join("mcp.json"),
        registry,
        preserve,
    )
}

/// Cursor and Antigravity read `mcpServers` from a JSON config; a remote entry
/// carries `url` and `headers`, and a stdio entry carries `command`, `args`,
/// and `env`.
fn json_mcp_servers_entry(server: &McpServerConfig) -> Value {
    if let Some(url) = &server.url {
        let mut value = serde_json::json!({ "url": url });
        if !server.headers.is_empty() {
            value["headers"] = serde_json::json!(server.headers);
        }
        return value;
    }
    serde_json::json!({
        "command": server.command,
        "args": server.args,
        "env": server.env,
    })
}

fn sync_mcp_to_json_servers_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let mut state: Value = if path.is_file() {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };
    let mut mcp_json = preserved_json_servers(&state, "mcpServers", preserve);
    for (name, server) in &registry.servers {
        mcp_json.insert(name.clone(), json_mcp_servers_entry(server));
    }
    if let Value::Object(map) = &mut state {
        map.insert("mcpServers".to_string(), serde_json::to_value(mcp_json)?);
    }
    let names = registry.servers.keys().cloned().collect::<Vec<_>>();
    let contents = format!("{}\n", serde_json::to_string_pretty(&state)?);
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(names);
    }
    write_json_mode_0600(path, &state)?;
    Ok(names)
}

fn sync_mcp_to_cursor_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_json_servers_at(path, registry, preserve)
}

pub fn sync_mcp_to_antigravity(
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_antigravity_at(
        &crate::paths::gemini_global_home().join("config/mcp_config.json"),
        registry,
        preserve,
    )
}

/// Antigravity's `agy` CLI reads `mcpServers` from `~/.gemini/config/mcp_config.json`,
/// the same file Baton adopts from and links into its isolated profile.
fn sync_mcp_to_antigravity_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_json_servers_at(path, registry, preserve)
}

pub fn harness_mcp_server_present(name: &str) -> Vec<(&'static str, bool)> {
    let claude = read_json_mcp_servers(&claude_global_state_path(), "mcpServers");
    let codex = read_codex_mcp_servers(&crate::paths::codex_global_home().join("config.toml"));
    let opencode = opencode_mcp_server_names(&opencode_config_path());
    vec![
        ("claude", claude.iter().any(|(server, _)| server == name)),
        ("codex", codex.iter().any(|(server, _)| server == name)),
        ("opencode", opencode.iter().any(|server| server == name)),
    ]
}

/// OpenCode configs written by Baton keep servers under `mcp.servers`, while
/// older files and hand edits put them directly under `mcp`. Presence checks
/// must see both shapes or an install looks missing right after it ran.
fn opencode_mcp_server_names(path: &Path) -> Vec<String> {
    let Some(value) = read_json_file(path) else {
        return Vec::new();
    };
    let Some(mcp) = value.get("mcp").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names: Vec<String> = mcp
        .iter()
        .filter(|(key, value)| key.as_str() != "servers" && opencode_mcp_server(value).is_some())
        .map(|(name, _)| name.clone())
        .collect();
    if let Some(nested) = mcp.get("servers").and_then(Value::as_object) {
        for (name, value) in nested {
            if opencode_mcp_server(value).is_some() && !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    names
}

pub fn opencode_config_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("opencode").join("opencode.json");
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("opencode")
        .join("opencode.json")
}

pub fn sync_mcp_to_opencode(
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    sync_mcp_to_opencode_at(&opencode_config_path(), registry, preserve)
}

/// Adds or replaces one server in Claude's global `~/.claude.json` mcpServers
/// map while preserving every other key and server.
pub fn upsert_claude_mcp_server(name: &str, server: &McpServerConfig) -> Result<PathBuf> {
    upsert_claude_mcp_server_at(&claude_global_state_path(), name, server)
}

fn upsert_claude_mcp_server_at(
    path: &Path,
    name: &str,
    server: &McpServerConfig,
) -> Result<PathBuf> {
    let mut state = if path.is_file() {
        let contents = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        serde_json::from_str(&contents)
            .with_context(|| format!("{} is not valid JSON", path.display()))?
    } else {
        serde_json::json!({})
    };
    let Some(object) = state.as_object_mut() else {
        anyhow::bail!("{} is not a JSON object", path.display());
    };
    let servers = object
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}));
    let Some(servers) = servers.as_object_mut() else {
        anyhow::bail!("{} mcpServers is not an object", path.display());
    };
    servers.insert(name.to_string(), mcp_server_json(server));
    let contents = format!("{}\n", serde_json::to_string_pretty(&state)?);
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(path.to_path_buf());
    }
    write_json_mode_0600(path, &state)?;
    Ok(path.to_path_buf())
}

/// Adds or replaces one OpenCode MCP server while preserving every other
/// server and top-level setting in the file.
pub fn upsert_opencode_mcp_server(name: &str, server: &McpServerConfig) -> Result<PathBuf> {
    let path = opencode_config_path();
    let mut config = read_json_file(&path).unwrap_or_else(|| serde_json::json!({}));
    if !config.is_object() {
        anyhow::bail!("{} is not a JSON object", path.display());
    }
    let mut mcp = config
        .get("mcp")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut servers = mcp
        .get("servers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    servers.insert(name.to_string(), opencode_server_json(server));
    mcp.insert("servers".to_string(), Value::Object(servers));
    config["mcp"] = Value::Object(mcp);
    let contents = format!("{}\n", serde_json::to_string_pretty(&config)?);
    if backup_agent_config(&path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(path);
    }
    write_json_mode_0600(&path, &config)?;
    Ok(path)
}

/// OpenCode reads a command as an argv array and the environment under
/// `environment`. A remote server uses type `remote` with `headers`.
fn opencode_server_json(server: &McpServerConfig) -> Value {
    match &server.url {
        Some(url) => {
            let mut value = serde_json::json!({ "type": "remote", "url": url });
            if !server.headers.is_empty() {
                value["headers"] = serde_json::json!(server.headers);
            }
            value
        }
        None => {
            let mut command = vec![server.command.clone()];
            command.extend(server.args.iter().cloned());
            let mut value = serde_json::json!({ "type": "local", "command": command });
            if !server.env.is_empty() {
                value["environment"] = serde_json::json!(server.env);
            }
            value
        }
    }
}

fn sync_mcp_to_opencode_at(
    path: &Path,
    registry: &BatonMcpRegistry,
    preserve: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let mut config: Value = if path.is_file() {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };
    let existing = config
        .get("mcp")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let mut next = serde_json::Map::new();
    if let Some(timeout) = existing.get("timeout") {
        next.insert("timeout".to_string(), timeout.clone());
    }
    // Keep the entry a skipped server already has, whichever shape it uses.
    for name in preserve {
        if let Some(entry) = existing.get(name) {
            next.insert(name.clone(), entry.clone());
        }
    }
    let mut nested = serde_json::Map::new();
    if let Some(servers) = existing.get("servers").and_then(Value::as_object) {
        for name in preserve {
            if let Some(entry) = servers.get(name) {
                nested.insert(name.clone(), entry.clone());
            }
        }
    }
    for (name, server) in &registry.servers {
        nested.insert(name.clone(), opencode_server_json(server));
    }
    if !nested.is_empty() {
        next.insert("servers".to_string(), Value::Object(nested));
    }
    if let Value::Object(map) = &mut config {
        map.insert("mcp".to_string(), Value::Object(next));
    }
    let names = registry.servers.keys().cloned().collect::<Vec<_>>();
    let contents = format!("{}\n", serde_json::to_string_pretty(&config)?);
    if backup_agent_config(path, contents.as_bytes())? == BackupOutcome::Unchanged {
        return Ok(names);
    }
    write_json_mode_0600(path, &config)?;
    Ok(names)
}

fn mcp_harness_config_path(harness: &str) -> Result<PathBuf> {
    match harness {
        "antigravity" => Ok(crate::paths::gemini_global_home().join("config/mcp_config.json")),
        "claude" => Ok(claude_global_state_path()),
        "codex" => Ok(crate::paths::codex_global_home().join("config.toml")),
        "cursor" => Ok(crate::paths::cursor_global_home().join("mcp.json")),
        "grok" => Ok(crate::paths::grok_global_home().join("config.toml")),
        "opencode" => Ok(opencode_config_path()),
        _ => bail!("unknown MCP sync harness {harness}"),
    }
}

/// Runs an explicit MCP sync into the requested harness configs and reports
/// which files changed and which backups were kept. Each harness is
/// independent: a refused config is reported in its row instead of blocking
/// the others.
pub fn sync_mcp_harnesses(registry: &BatonMcpRegistry, harnesses: &[String]) -> McpSyncOutcome {
    let targets: Vec<(&str, PathBuf)> = harnesses
        .iter()
        .filter_map(|harness| {
            mcp_harness_config_path(harness)
                .ok()
                .map(|path| (harness.as_str(), path))
        })
        .collect();
    sync_mcp_targets(registry, &targets)
}

fn sync_mcp_targets(registry: &BatonMcpRegistry, targets: &[(&str, PathBuf)]) -> McpSyncOutcome {
    let plan = resolve_mcp_registry(registry);
    let preserve: BTreeSet<String> = plan
        .skipped
        .iter()
        .filter(|server| server.keep_existing)
        .map(|server| server.name.clone())
        .collect();
    let disabled: BTreeSet<String> = plan
        .skipped
        .iter()
        .filter(|server| !server.keep_existing)
        .map(|server| server.name.clone())
        .collect();
    let servers: Vec<String> = plan.servers.keys().cloned().collect();
    let resolved = BatonMcpRegistry {
        servers: plan.servers,
    };
    let harnesses = targets
        .iter()
        .map(|(harness, path)| {
            let before = std::fs::read(path).ok();
            let result = match *harness {
                "antigravity" => sync_mcp_to_antigravity_at(path, &resolved, &preserve),
                "claude" => sync_mcp_to_claude_at(path, &resolved, &preserve),
                "codex" => sync_mcp_to_codex_at(path, &resolved, &disabled),
                "cursor" => sync_mcp_to_cursor_at(path, &resolved, &preserve),
                "grok" => sync_mcp_to_grok_at(path, &resolved, &disabled),
                "opencode" => sync_mcp_to_opencode_at(path, &resolved, &preserve),
                other => Err(anyhow::anyhow!("unknown MCP sync harness {other}")),
            };
            match result {
                Ok(names) => {
                    let after = std::fs::read(path).ok();
                    let changed = before != after;
                    let backup = (changed
                        && before
                            .as_ref()
                            .is_some_and(|bytes| !bytes.iter().all(u8::is_ascii_whitespace)))
                    .then(|| backup_path(path).to_string_lossy().to_string());
                    HarnessMcpSync {
                        harness: (*harness).to_string(),
                        path: path.to_string_lossy().to_string(),
                        servers: names,
                        changed,
                        backup,
                        error: None,
                    }
                }
                Err(error) => HarnessMcpSync {
                    harness: (*harness).to_string(),
                    path: path.to_string_lossy().to_string(),
                    servers: Vec::new(),
                    changed: false,
                    backup: None,
                    error: Some(error.to_string()),
                },
            }
        })
        .collect();
    McpSyncOutcome {
        servers,
        harnesses,
        skipped: plan.skipped,
    }
}

pub fn sync_mcp_to_all(registry: &BatonMcpRegistry) -> Result<McpSyncReport> {
    let plan = resolve_mcp_registry(registry);
    let preserve: BTreeSet<String> = plan
        .skipped
        .iter()
        .filter(|server| server.keep_existing)
        .map(|server| server.name.clone())
        .collect();
    let disabled: BTreeSet<String> = plan
        .skipped
        .iter()
        .filter(|server| !server.keep_existing)
        .map(|server| server.name.clone())
        .collect();
    let resolved = BatonMcpRegistry {
        servers: plan.servers,
    };
    let mut harnesses = Vec::new();
    match sync_mcp_to_antigravity(&resolved, &preserve) {
        Ok(names) => harnesses.push(("antigravity".to_string(), names)),
        Err(error) => harnesses.push(("antigravity".to_string(), vec![format!("error: {error}")])),
    }
    match sync_mcp_to_claude(&resolved, &preserve) {
        Ok(names) => harnesses.push(("claude".to_string(), names)),
        Err(error) => harnesses.push(("claude".to_string(), vec![format!("error: {error}")])),
    }
    match sync_mcp_to_codex(&resolved, &disabled) {
        Ok(names) => harnesses.push(("codex".to_string(), names)),
        Err(error) => harnesses.push(("codex".to_string(), vec![format!("error: {error}")])),
    }
    match sync_mcp_to_cursor(&resolved, &preserve) {
        Ok(names) => harnesses.push(("cursor".to_string(), names)),
        Err(error) => harnesses.push(("cursor".to_string(), vec![format!("error: {error}")])),
    }
    match sync_mcp_to_grok(&resolved, &disabled) {
        Ok(names) => harnesses.push(("grok".to_string(), names)),
        Err(error) => harnesses.push(("grok".to_string(), vec![format!("error: {error}")])),
    }
    match sync_mcp_to_opencode(&resolved, &preserve) {
        Ok(names) => harnesses.push(("opencode".to_string(), names)),
        Err(error) => harnesses.push(("opencode".to_string(), vec![format!("error: {error}")])),
    }
    Ok(McpSyncReport {
        harnesses,
        skipped: plan.skipped,
    })
}

#[derive(Debug)]
pub struct DiscoveredSkill {
    pub name: String,
    pub path: PathBuf,
    pub source: String,
    pub description: Option<String>,
    /// Claude's `user-invocable: false`: the skill stays in the catalog but a
    /// composer hides it and a `$name` mention stays literal.
    pub user_invocable: bool,
    /// Claude's `disable-model-invocation: true` or the `user-invocable-only`
    /// override: Claude's Skill tool refuses it, so an earlier mention needs
    /// the raw skill file path in the prompt.
    pub user_invocation_only: bool,
    /// Claude loads a skill's frontmatter `hooks` for the rest of the process
    /// when the skill runs. A `context: fork` skill's hooks end with its own
    /// agent, and a list is ignored, so neither sets this.
    pub adds_session_hooks: bool,
}

/// The instructions file inside a skill directory, for the Claude dispatch
/// fallback that names the file directly.
pub fn skill_file_path(path: &Path) -> PathBuf {
    let upper = path.join("SKILL.md");
    if upper.is_file() {
        upper
    } else {
        path.join("skill.md")
    }
}

/// True when a Claude skill is agent-only (`user-invocable: false`). T3 hides
/// such a skill from the composer and from dispatch while keeping it in the
/// provider catalog.
pub fn skill_hidden_from_user(skill: &DiscoveredSkill) -> bool {
    skill.source == "claude" && !skill.user_invocable
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDiagnostic {
    pub source: String,
    pub path: String,
    pub error: String,
}

fn is_skill_dir(path: &Path) -> bool {
    path.join("SKILL.md").is_file() || path.join("skill.md").is_file()
}

/// The frontmatter fields Baton reads from one skill file. Only the first few
/// kilobytes and the first 60 frontmatter lines are read.
#[derive(Debug, PartialEq, Eq)]
struct SkillMetadata {
    description: Option<String>,
    user_invocable: bool,
    user_invocation_only: bool,
    adds_session_hooks: bool,
}

fn skill_metadata(path: &Path) -> SkillMetadata {
    let mut metadata = SkillMetadata {
        description: None,
        user_invocable: true,
        user_invocation_only: false,
        adds_session_hooks: false,
    };
    let file = if path.join("SKILL.md").is_file() {
        path.join("SKILL.md")
    } else {
        path.join("skill.md")
    };
    let Ok(bytes) = std::fs::read(&file) else {
        return metadata;
    };
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        metadata.description = skill_body_description(text.lines());
        return metadata;
    }
    let mut front = Vec::new();
    let mut closed = false;
    for line in lines.by_ref().take(60) {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        front.push(line);
    }
    if !closed {
        return metadata;
    }
    metadata.user_invocable =
        crate::frontmatter::boolean_from_lines(&front, "user-invocable") != Some(false);
    metadata.user_invocation_only =
        crate::frontmatter::boolean_from_lines(&front, "disable-model-invocation") == Some(true);
    metadata.adds_session_hooks = crate::frontmatter::value_from_lines(&front, "context")
        .is_none_or(|context| context != "fork")
        && crate::frontmatter::mapping_from_lines(&front, "hooks");
    if let Some(value) = crate::frontmatter::value_from_lines(&front, "description") {
        let value = normalize_skill_description(&value);
        if !value.is_empty() {
            metadata.description = Some(value);
        }
    }
    if metadata.description.is_none() {
        metadata.description = skill_body_description(lines);
    }
    metadata
}

fn normalize_skill_description(value: &str) -> String {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    value.chars().take(160).collect()
}

/// A SKILL.md without a description falls back to its first paragraph outside
/// a fenced code block. A heading is skipped, so the paragraph below it is the
/// description rather than a restatement of the title.
fn skill_body_description<'a>(lines: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut in_fence = false;
    let mut paragraph = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with('#') {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if trimmed.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        paragraph.push(trimmed);
    }
    let value = normalize_skill_description(&paragraph.join(" "));
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn collect_skill_dirs(path: &Path, source: &str, depth: usize, skills: &mut Vec<DiscoveredSkill>) {
    if !path.is_dir() {
        return;
    }
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with(".baton-staging-")
                || name.starts_with(".baton-backup-")
                || name.starts_with(".baton-trash-")
        })
    {
        return;
    }
    if is_skill_dir(path) {
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            let metadata = skill_metadata(path);
            let claude = source == "claude";
            skills.push(DiscoveredSkill {
                name: name.to_string(),
                path: path.to_path_buf(),
                source: source.to_string(),
                description: metadata.description,
                user_invocable: !claude || metadata.user_invocable,
                user_invocation_only: claude && metadata.user_invocation_only,
                adds_session_hooks: claude && metadata.adds_session_hooks,
            });
        }
        return;
    }
    if depth > 0 {
        return;
    }
    if let Ok(children) = std::fs::read_dir(path) {
        for child in children.flatten() {
            collect_skill_dirs(&child.path(), source, depth + 1, skills);
        }
    }
}

const MAX_PLUGIN_JSON_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Default, Deserialize)]
struct InstalledPlugins {
    #[serde(default)]
    plugins: BTreeMap<String, Vec<InstalledPlugin>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledPlugin {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    project_path: Option<String>,
    #[serde(default)]
    install_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KnownMarketplace {
    #[serde(default)]
    source: Option<KnownMarketplaceSource>,
    #[serde(default)]
    install_location: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct KnownMarketplaceSource {
    #[serde(default)]
    source: String,
}

#[derive(Debug, Default, Deserialize)]
struct MarketplaceManifest {
    #[serde(default)]
    plugins: Vec<MarketplacePlugin>,
}

#[derive(Debug, Default, Deserialize)]
struct MarketplacePlugin {
    #[serde(default)]
    name: String,
    #[serde(default)]
    source: Option<Value>,
    #[serde(default)]
    skills: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudePluginManifest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    skills: Option<PluginSkillDirectories>,
    #[serde(default)]
    default_enabled: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PluginSkillDirectories {
    One(String),
    Many(Vec<String>),
}

impl ClaudePluginManifest {
    fn name(&self) -> Option<&str> {
        self.name.as_deref().filter(|name| !name.is_empty())
    }

    fn declared_skill_directories(&self) -> Vec<&str> {
        match self.skills.as_ref() {
            Some(PluginSkillDirectories::One(value)) => vec![value.as_str()],
            Some(PluginSkillDirectories::Many(values)) => {
                values.iter().map(String::as_str).collect()
            }
            None => Vec::new(),
        }
    }

    fn default_disabled(&self) -> bool {
        matches!(self.default_enabled, Some(Value::Bool(false)))
    }
}

#[derive(Debug, Default, Deserialize)]
struct SyncedPlugins {
    #[serde(default)]
    plugins: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncedPluginRow {
    #[serde(rename = "pluginId")]
    _plugin_id: String,
    name: String,
    #[serde(default)]
    generation: Option<serde_json::Number>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeAccountConfig {
    #[serde(default)]
    oauth_account: Option<ClaudeOauthAccount>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeOauthAccount {
    #[serde(default)]
    organization_uuid: Option<String>,
    #[serde(default)]
    account_uuid: Option<Value>,
}

fn read_plugin_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    if std::fs::metadata(path).ok()?.len() > MAX_PLUGIN_JSON_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn plugin_key_parts(key: &str) -> (&str, Option<&str>) {
    match key.rsplit_once('@') {
        Some((name, marketplace)) if !name.is_empty() && !marketplace.is_empty() => {
            (name, Some(marketplace))
        }
        _ => (key, None),
    }
}

fn absolute_lexical(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}

#[cfg(windows)]
fn path_for_comparison(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(not(windows))]
fn path_for_comparison(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn canonical_or_lexical(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path_for_comparison(&resolved)
}

fn gitfile_target(contents: &str) -> Option<&str> {
    let target = contents
        .strip_prefix("gitdir: ")?
        .trim_end_matches(['\r', '\n']);
    (!target.is_empty()).then_some(target)
}

/// The closest ancestor holding a `.git` marker, the walk Claude Code uses to
/// find the repository root.
fn enclosing_repository_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|ancestor| ancestor.join(".git").exists())
        .map(Path::to_path_buf)
}

/// A linked worktree's `.git` file names the main checkout's metadata, and
/// Claude Code shares plugin install records across the two through that
/// common repository. Follow the file only when `commondir` and the `gitdir`
/// backlink agree that this checkout is a worktree of that repository;
/// anything else keeps the checkout's own root.
fn plugin_repository_root(cwd: &Path) -> Option<PathBuf> {
    let root = enclosing_repository_root(&absolute_lexical(cwd))?;
    let git_file = std::fs::read_to_string(root.join(".git")).unwrap_or_default();
    let Some(target) = gitfile_target(&git_file) else {
        return Some(root);
    };
    let git_directory = absolute_lexical(&root.join(target));
    let common_file = std::fs::read_to_string(git_directory.join("commondir")).unwrap_or_default();
    let worktree_file = std::fs::read_to_string(git_directory.join("gitdir")).unwrap_or_default();
    let common_file = common_file.trim();
    let worktree_file = worktree_file.trim();
    if common_file.is_empty() || worktree_file.is_empty() {
        return Some(root);
    }
    let common_directory = absolute_lexical(&git_directory.join(common_file));
    if git_directory.parent() != Some(common_directory.join("worktrees").as_path()) {
        return Some(root);
    }
    let backlink = std::fs::canonicalize(git_directory.join(worktree_file)).ok();
    let worktree_git = std::fs::canonicalize(root.join(".git")).ok();
    if backlink.is_none() || backlink != worktree_git {
        return Some(root);
    }
    if common_directory.file_name() == Some(std::ffi::OsStr::new(".git")) {
        common_directory.parent().map(Path::to_path_buf)
    } else {
        Some(common_directory)
    }
}

/// The workspace a plugin install record is matched against. The working
/// directory is resolved through symlinks like the CLI's `process.cwd()`,
/// while a record's `projectPath` stays lexical.
struct PluginWorkspace {
    real: PathBuf,
    repository: Option<PathBuf>,
    projects: BTreeMap<PathBuf, Option<PathBuf>>,
}

impl PluginWorkspace {
    fn new(cwd: &Path) -> Self {
        let real = canonical_or_lexical(&absolute_lexical(cwd));
        let repository = plugin_repository_root(&real);
        Self {
            real,
            repository,
            projects: BTreeMap::new(),
        }
    }

    fn matches_project(&mut self, project: &str) -> bool {
        let project = absolute_lexical(Path::new(project));
        if path_for_comparison(&project) == path_for_comparison(&self.real) {
            return true;
        }
        let Some(repository) = self.repository.as_ref() else {
            return false;
        };
        let project_root = self
            .projects
            .entry(project.clone())
            .or_insert_with(|| plugin_repository_root(&project));
        project_root
            .as_ref()
            .is_some_and(|root| path_for_comparison(root) == path_for_comparison(repository))
    }
}

fn plugin_record_applies(
    record: &InstalledPlugin,
    workspace: Option<&mut PluginWorkspace>,
) -> bool {
    match record.scope.as_str() {
        "user" | "managed" => true,
        "project" | "local" => {
            let (Some(workspace), Some(project)) = (workspace, record.project_path.as_deref())
            else {
                return false;
            };
            workspace.matches_project(project)
        }
        _ => false,
    }
}

fn resolve_install_path(value: Option<&str>, cwd: Option<&Path>) -> Option<PathBuf> {
    let value = value?;
    if value.trim().is_empty() {
        return None;
    }
    let path = Path::new(value);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        cwd.map(|cwd| cwd.join(path))
    }
}

fn choose_plugin_record(
    records: &[InstalledPlugin],
    cwd: Option<&Path>,
    mut workspace: Option<&mut PluginWorkspace>,
) -> Option<(PathBuf, bool)> {
    let mut first = None;
    for record in records {
        if !plugin_record_applies(record, workspace.as_deref_mut()) {
            continue;
        }
        let Some(install_path) = resolve_install_path(record.install_path.as_deref(), cwd) else {
            continue;
        };
        if first.is_none() {
            first = Some(install_path.clone());
        }
        if install_path.exists() {
            return Some((install_path, true));
        }
    }
    first.map(|path| (path, false))
}

fn contained_relative_path(value: &str) -> Option<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute() {
        return None;
    }
    let mut contained = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => contained.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(contained)
}

fn marketplace_entry_skills(entry: &MarketplacePlugin) -> Option<Option<Vec<String>>> {
    // An entry with a malformed skills list drops out like the CLI's schema
    // decode, while an absent list keeps the plugin's own skill roots.
    match entry.skills.as_ref() {
        None => Some(None),
        Some(Value::String(value)) => Some(Some(vec![value.clone()])),
        Some(Value::Array(values)) => {
            let directories = values
                .iter()
                .map(|value| value.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()?;
            Some(Some(directories))
        }
        Some(_) => None,
    }
}

fn is_marketplace_root_source(source: &str) -> bool {
    source
        .split(['/', '\\'])
        .all(|segment| segment.is_empty() || segment == ".")
}

fn live_marketplace_entry(
    marketplaces: &BTreeMap<String, KnownMarketplace>,
    marketplace_name: &str,
    plugin_name: &str,
) -> Option<(PathBuf, Option<Vec<String>>)> {
    let marketplace = marketplaces.get(marketplace_name)?;
    if marketplace.source.as_ref()?.source != "directory" {
        return None;
    }
    let install_location = Path::new(marketplace.install_location.as_deref()?);
    if install_location.as_os_str().is_empty() {
        return None;
    }
    let manifest = read_plugin_json::<MarketplaceManifest>(
        &install_location
            .join(".claude-plugin")
            .join("marketplace.json"),
    )?;
    let entry = manifest
        .plugins
        .iter()
        .find(|plugin| plugin.name == plugin_name)?;
    let skills = marketplace_entry_skills(entry)?;
    let source = entry.source.as_ref()?.as_str()?;
    let relative = contained_relative_path(source)?;
    let entry_skills = is_marketplace_root_source(source)
        .then_some(skills)
        .flatten();
    Some((install_location.join(relative), entry_skills))
}

fn plugin_name_key(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

fn is_account_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

fn synced_plugin_directory_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|character| match character {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/' => '_',
            other => other,
        })
        .collect();
    replaced.trim_end_matches(['.', ' ']).to_string()
}

fn synced_plugin_generation(generation: Option<&serde_json::Number>) -> Option<u64> {
    let value = generation?.as_f64()?;
    if value.is_finite() && value.fract() == 0.0 && value >= 2.0 && value <= u64::MAX as f64 {
        Some(value as u64)
    } else {
        None
    }
}

fn read_claude_plugin_manifest(plugin_root: &Path) -> Option<ClaudePluginManifest> {
    let manifest = read_plugin_json::<ClaudePluginManifest>(
        &plugin_root.join(".claude-plugin").join("plugin.json"),
    )?;
    if manifest.name.as_deref() == Some("") {
        return None;
    }
    Some(manifest)
}

fn expand_plugin_home_path(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    #[cfg(windows)]
    if let Some(rest) = raw.strip_prefix("~\\") {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

fn claude_account_config_path(settings_dir: &Path, home: &Path) -> PathBuf {
    let config_dir = std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .filter(|value| !value.trim().is_empty());
    if config_dir.is_some() {
        return settings_dir.join(".claude.json");
    }
    if settings_dir == home.join(".claude").as_path() {
        return home.join(".claude.json");
    }
    settings_dir.join(".claude.json")
}

fn claude_settings_env_plugin_dirs(settings_dir: &Path, managed: Option<&Path>) -> Option<String> {
    let mut resolved = None;
    let mut paths = vec![(settings_dir.join("settings.json"), false)];
    if let Some(managed) = managed {
        paths.push((managed.to_path_buf(), true));
    }
    for (path, allow_root) in paths {
        let Some(layer) = crate::harness_config::read_lenient_json(&path, allow_root) else {
            continue;
        };
        let Some(env) = layer.get("env").and_then(Value::as_object) else {
            continue;
        };
        if [
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_PLUGIN_DIRS",
        ]
        .iter()
        .any(|key| env.get(*key).is_some_and(|value| !value.is_string()))
        {
            continue;
        }
        if let Some(Value::String(value)) = env.get("CLAUDE_CODE_PLUGIN_DIRS") {
            resolved = Some(value.clone());
        }
    }
    resolved
}

fn claude_launch_arg_plugin_directories(arguments: &[String]) -> Vec<String> {
    let mut directories = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let token = arguments[index].as_str();
        if token == "--" {
            break;
        }
        if let Some(value) = token.strip_prefix("--plugin-dir=") {
            if !value.is_empty() {
                directories.push(value.to_string());
            }
        } else if token == "--plugin-dir" {
            if let Some(next) = arguments.get(index + 1) {
                if !next.is_empty() && !next.starts_with("--") {
                    directories.push(next.clone());
                    index += 1;
                }
            }
        }
        index += 1;
    }
    directories
}

fn claude_launch_plugin_dirs_from_home(baton_home: &Path) -> Vec<String> {
    let Some(file) = crate::config::load_config_file(baton_home) else {
        return Vec::new();
    };
    let Some((_, leading)) = crate::config::command_override(&file, ProviderId::Claude) else {
        return Vec::new();
    };
    claude_launch_arg_plugin_directories(&leading)
}

fn attach_claude_launch_plugin_dirs(
    mut settings: ClaudeSkillSettings,
    baton_home: &Path,
) -> ClaudeSkillSettings {
    settings.launch_plugin_dirs = claude_launch_plugin_dirs_from_home(baton_home);
    settings
}

#[derive(Debug, Clone)]
struct ClaudePluginContext {
    home: PathBuf,
    account_config_path: PathBuf,
    organization_uuid: Option<String>,
    account_uuid: Option<String>,
    oauth_token_present: bool,
    plugin_dirs_env: Option<String>,
}

impl ClaudePluginContext {
    fn from_process(settings_dir: &Path) -> Self {
        let home = crate::paths::user_home();
        Self {
            account_config_path: claude_account_config_path(settings_dir, &home),
            home,
            organization_uuid: std::env::var("CLAUDE_CODE_ORGANIZATION_UUID").ok(),
            account_uuid: std::env::var("CLAUDE_CODE_ACCOUNT_UUID").ok(),
            oauth_token_present: std::env::var("CLAUDE_CODE_OAUTH_TOKEN")
                .ok()
                .is_some_and(|token| !token.is_empty()),
            plugin_dirs_env: std::env::var("CLAUDE_CODE_PLUGIN_DIRS").ok(),
        }
    }

    fn isolated(settings_dir: &Path) -> Self {
        Self {
            home: crate::paths::user_home(),
            account_config_path: settings_dir.join(".claude.json"),
            organization_uuid: None,
            account_uuid: None,
            oauth_token_present: false,
            plugin_dirs_env: None,
        }
    }
}

fn resolve_synced_plugin_bucket(context: &ClaudePluginContext) -> Option<String> {
    let account = read_plugin_json::<ClaudeAccountConfig>(&context.account_config_path)
        .and_then(|config| config.oauth_account);
    let organization = context.organization_uuid.clone().or_else(|| {
        account
            .as_ref()
            .and_then(|account| account.organization_uuid.clone())
    })?;
    if !is_account_uuid(&organization) {
        return None;
    }
    let account_id =
        if let Some(account) = account.as_ref().filter(|_| !context.oauth_token_present) {
            let value = account.account_uuid.as_ref()?.as_str()?;
            if !is_account_uuid(value) {
                return None;
            }
            value.to_string()
        } else if let Some(value) = context
            .account_uuid
            .as_deref()
            .filter(|value| is_account_uuid(value))
        {
            value.to_string()
        } else {
            "unbound".to_string()
        };
    Some(format!(
        "{}_{}",
        organization.to_ascii_lowercase(),
        account_id.to_ascii_lowercase()
    ))
}

fn inline_plugin_install_paths(directory: &Path) -> Vec<PathBuf> {
    if [".claude-plugin/plugin.json", "skills", "SKILL.md"]
        .iter()
        .any(|component| directory.join(component).exists())
    {
        return vec![directory.to_path_buf()];
    }
    let mut children = Vec::new();
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            let directory_entry = entry
                .file_type()
                .map(|kind| kind.is_dir() || kind.is_symlink())
                .unwrap_or(false)
                || path.is_dir();
            if !directory_entry {
                continue;
            }
            if path.join(".claude-plugin").join("plugin.json").exists() {
                children.push(path);
            }
        }
    }
    children.sort();
    children
}

fn contained_skill_directories(plugin_root: &Path, declared: &[&str]) -> Vec<PathBuf> {
    let Ok(root_real) = std::fs::canonicalize(plugin_root) else {
        return Vec::new();
    };
    let mut directories = Vec::new();
    for relative in declared {
        let candidate = plugin_root.join(relative);
        let Ok(candidate_real) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if candidate_real.starts_with(&root_real) && candidate_real.is_dir() {
            directories.push(candidate);
        }
    }
    directories
}

fn plugin_skill_roots(
    plugin_root: &Path,
    manifest: Option<&ClaudePluginManifest>,
    entry_skills: Option<&[String]>,
) -> Vec<PathBuf> {
    let default_directory = plugin_root.join("skills");
    if let Some(entry_skills) = entry_skills {
        let declared = entry_skills.iter().map(String::as_str).collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        let entry_directories = contained_skill_directories(plugin_root, &declared)
            .into_iter()
            .map(|directory| {
                if absolute_lexical(&directory) == absolute_lexical(plugin_root) {
                    default_directory.clone()
                } else {
                    directory
                }
            })
            .filter(|root| seen.insert(canonical_or_lexical(&absolute_lexical(root))))
            .collect::<Vec<_>>();
        if !entry_directories.is_empty() {
            return entry_directories;
        }
    }
    let has_default = default_directory.is_dir();
    let mut roots = Vec::new();
    if has_default {
        roots.push(default_directory);
    }
    if manifest
        .and_then(|manifest| manifest.skills.as_ref())
        .is_none()
        && !has_default
        && is_skill_dir(plugin_root)
    {
        roots.push(plugin_root.to_path_buf());
    }
    if let Some(manifest) = manifest {
        let declared = manifest.declared_skill_directories();
        roots.extend(contained_skill_directories(plugin_root, &declared));
    }
    let mut seen = BTreeSet::new();
    roots
        .into_iter()
        .filter(|root| seen.insert(canonical_or_lexical(&absolute_lexical(root))))
        .collect()
}

fn collect_plugin_skills(
    plugin_root: &Path,
    manifest: Option<&ClaudePluginManifest>,
    entry_skills: Option<&[String]>,
    skills: &mut Vec<DiscoveredSkill>,
    seen: &mut BTreeSet<String>,
) {
    let mut found = Vec::new();
    for root in plugin_skill_roots(plugin_root, manifest, entry_skills) {
        collect_skill_dirs(&root, "claude", 0, &mut found);
    }
    found.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.path.cmp(&right.path))
    });
    for skill in found {
        if seen.insert(skill.name.clone()) {
            skills.push(skill);
        }
    }
}

fn collect_inline_plugin_skills(
    settings: &ClaudeSkillSettings,
    environment_plugin_dirs: Option<&str>,
    cwd: Option<&Path>,
    context: &ClaudePluginContext,
    skills: &mut Vec<DiscoveredSkill>,
    seen_skills: &mut BTreeSet<String>,
) -> BTreeSet<String> {
    let mut directories = Vec::new();
    for raw in &settings.launch_plugin_dirs {
        if raw.is_empty() {
            continue;
        }
        let path = Path::new(raw);
        let resolved = if path.is_absolute() {
            Some(absolute_lexical(path))
        } else {
            cwd.map(|cwd| absolute_lexical(&cwd.join(path)))
        };
        if let Some(resolved) = resolved {
            directories.push(resolved);
        }
    }
    if let Some(environment_plugin_dirs) = environment_plugin_dirs {
        let separator = if cfg!(windows) { ';' } else { ':' };
        for entry in environment_plugin_dirs.split(separator) {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                continue;
            }
            let expanded = expand_plugin_home_path(trimmed, &context.home);
            if expanded.is_absolute() {
                directories.push(absolute_lexical(&expanded));
            }
        }
    }

    let mut names = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    for directory in directories {
        for install_path in inline_plugin_install_paths(&directory) {
            if !seen_paths.insert(absolute_lexical(&install_path)) {
                continue;
            }
            let manifest = read_claude_plugin_manifest(&install_path);
            let fallback = install_path
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("");
            let prefix = manifest
                .as_ref()
                .and_then(ClaudePluginManifest::name)
                .unwrap_or(fallback);
            if prefix.is_empty() {
                continue;
            }
            let setting = settings
                .enabled_plugins
                .get(&format!("{prefix}@inline"))
                .copied();
            let default_disabled = manifest
                .as_ref()
                .is_some_and(ClaudePluginManifest::default_disabled);
            if setting == Some(false) || (setting.is_none() && default_disabled) {
                continue;
            }
            let name = plugin_name_key(prefix);
            if settings.managed_plugin_names.contains(&name) {
                continue;
            }
            names.insert(name);
            collect_plugin_skills(&install_path, manifest.as_ref(), None, skills, seen_skills);
        }
    }
    names
}

fn disabled_synced_plugin_names(enabled_plugins: &BTreeMap<String, bool>) -> BTreeSet<String> {
    enabled_plugins
        .iter()
        .filter_map(|(key, enabled)| {
            if *enabled {
                return None;
            }
            let name = key.strip_suffix("@synced")?;
            (!name.is_empty()).then(|| plugin_name_key(name))
        })
        .collect()
}

fn plugin_skills_with_context(
    settings_dir: &Path,
    cwd: Option<&Path>,
    settings: &ClaudeSkillSettings,
    context: &ClaudePluginContext,
) -> Vec<DiscoveredSkill> {
    let mut skills = Vec::new();
    let mut seen_skills = BTreeSet::new();
    let mut claimed_plugin_names = BTreeSet::new();

    let environment_plugin_dirs = settings
        .settings_env_plugin_dirs
        .as_deref()
        .or(context.plugin_dirs_env.as_deref());
    let inline_names = collect_inline_plugin_skills(
        settings,
        environment_plugin_dirs,
        cwd,
        context,
        &mut skills,
        &mut seen_skills,
    );
    claimed_plugin_names.extend(inline_names);

    if settings.enabled_plugins.values().any(|enabled| *enabled) {
        let installed = read_plugin_json::<InstalledPlugins>(
            &settings_dir.join("plugins").join("installed_plugins.json"),
        )
        .unwrap_or_default();
        let marketplaces = read_plugin_json::<BTreeMap<String, KnownMarketplace>>(
            &settings_dir.join("plugins").join("known_marketplaces.json"),
        )
        .unwrap_or_default();

        let mut workspace = cwd.map(PluginWorkspace::new);
        for key in settings
            .enabled_plugins
            .iter()
            .filter_map(|(key, enabled)| (*enabled).then_some(key))
        {
            let Some(records) = installed.plugins.get(key) else {
                continue;
            };
            let Some((install_path, record_exists)) =
                choose_plugin_record(records, cwd, workspace.as_mut())
            else {
                continue;
            };
            let (plugin_name, marketplace_name) = plugin_key_parts(key);
            let fallback_name = key.split('@').next().unwrap_or("");
            let live_entry = marketplace_name.and_then(|marketplace| {
                live_marketplace_entry(&marketplaces, marketplace, plugin_name)
            });
            let entry_skills = live_entry.as_ref().and_then(|(_, skills)| skills.clone());
            let plugin_root = live_entry
                .map(|(path, _)| path)
                .filter(|path| path.is_dir())
                .unwrap_or(install_path);
            let manifest = read_claude_plugin_manifest(&plugin_root);
            let prefix = manifest
                .as_ref()
                .and_then(ClaudePluginManifest::name)
                .unwrap_or(fallback_name);
            if prefix.is_empty() {
                continue;
            }
            let name = plugin_name_key(prefix);
            if claimed_plugin_names.contains(&name) {
                continue;
            }
            if record_exists {
                claimed_plugin_names.insert(name);
            }
            collect_plugin_skills(
                &plugin_root,
                manifest.as_ref(),
                entry_skills.as_deref(),
                &mut skills,
                &mut seen_skills,
            );
        }
    }

    let synced_root = settings_dir.join("plugins").join("synced");
    if !settings.synced_plugins_hidden && synced_root.exists() {
        if let Some(bucket) = resolve_synced_plugin_bucket(context) {
            let marker = synced_root.join(format!(".bucket-{bucket}"));
            let bucket_path = synced_root.join(&bucket);
            if marker.exists() {
                if let Some(manifest) =
                    read_plugin_json::<SyncedPlugins>(&bucket_path.join("manifest.json"))
                {
                    let disabled = disabled_synced_plugin_names(&settings.enabled_plugins);
                    for row in manifest.plugins {
                        let Ok(row) = serde_json::from_value::<SyncedPluginRow>(row) else {
                            continue;
                        };
                        let directory_name = synced_plugin_directory_name(&row.name);
                        if directory_name.is_empty() || directory_name.starts_with('.') {
                            continue;
                        }
                        let directory = match synced_plugin_generation(row.generation.as_ref()) {
                            Some(generation) => format!("{directory_name}~g{generation}"),
                            None => directory_name.clone(),
                        };
                        let plugin_path = bucket_path.join(directory);
                        let plugin_manifest = read_claude_plugin_manifest(&plugin_path);
                        let prefix = plugin_manifest
                            .as_ref()
                            .and_then(ClaudePluginManifest::name)
                            .unwrap_or(&directory_name);
                        let name = plugin_name_key(prefix);
                        if claimed_plugin_names.contains(&name) || disabled.contains(&name) {
                            continue;
                        }
                        claimed_plugin_names.insert(name);
                        collect_plugin_skills(
                            &plugin_path,
                            plugin_manifest.as_ref(),
                            None,
                            &mut skills,
                            &mut seen_skills,
                        );
                    }
                }
            }
        }
    }

    skills.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.path.cmp(&right.path))
    });
    skills
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillOverride {
    On,
    NameOnly,
    UserInvocableOnly,
    Off,
}

fn skill_override_from_str(value: &str) -> Option<SkillOverride> {
    match value {
        "on" => Some(SkillOverride::On),
        "name-only" => Some(SkillOverride::NameOnly),
        "user-invocable-only" => Some(SkillOverride::UserInvocableOnly),
        "off" => Some(SkillOverride::Off),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct ClaudeSkillSettings {
    overrides: BTreeMap<String, SkillOverride>,
    enabled_plugins: BTreeMap<String, bool>,
    managed_plugin_names: BTreeSet<String>,
    synced_plugins_hidden: bool,
    settings_env_plugin_dirs: Option<String>,
    launch_plugin_dirs: Vec<String>,
}

/// Claude Code validates one settings file as a unit: a malformed
/// `skillOverrides` or `enabledPlugins` map drops every skill setting in that
/// file, while a non-boolean `enabledPlugins` entry deletes the lower-layer
/// value for that plugin key. Later layers win.
#[cfg(test)]
fn read_claude_skill_settings(layers: &[Value]) -> ClaudeSkillSettings {
    let layers = layers
        .iter()
        .cloned()
        .map(|layer| (layer, false, false))
        .collect::<Vec<_>>();
    read_claude_skill_settings_layers(&layers)
}

/// `managed` marks the platform policy layer, whose boolean plugin keys lock
/// inline copies of the same name. `project_shared` marks the project's shared
/// `settings.json`, where Claude ignores `syncClaudeAiPlugins: false`.
fn read_claude_skill_settings_layers(layers: &[(Value, bool, bool)]) -> ClaudeSkillSettings {
    let mut resolved = ClaudeSkillSettings::default();
    for (layer, managed, project_shared) in layers {
        if layer
            .get("enabledPlugins")
            .is_some_and(|value| !value.is_object())
        {
            continue;
        }
        let overrides = match layer.get("skillOverrides") {
            None => Some(Vec::new()),
            Some(Value::Object(entries)) => entries
                .iter()
                .map(|(name, value)| {
                    value
                        .as_str()
                        .and_then(skill_override_from_str)
                        .map(|value| (name.clone(), value))
                })
                .collect::<Option<Vec<_>>>(),
            Some(_) => None,
        };
        let Some(overrides) = overrides else {
            continue;
        };
        resolved.overrides.extend(overrides);
        if !project_shared && matches!(layer.get("syncClaudeAiPlugins"), Some(Value::Bool(false))) {
            resolved.synced_plugins_hidden = true;
        }
        if let Some(plugins) = layer.get("enabledPlugins").and_then(Value::as_object) {
            for (key, value) in plugins {
                match value.as_bool() {
                    Some(enabled) => {
                        resolved.enabled_plugins.insert(key.clone(), enabled);
                        if *managed {
                            if let Some((name, _)) = key.split_once('@') {
                                resolved.managed_plugin_names.insert(plugin_name_key(name));
                            }
                        }
                    }
                    None => {
                        resolved.enabled_plugins.remove(key);
                    }
                }
            }
        }
    }
    resolved
}

/// Claude Code settings files whose `skillOverrides` apply, lowest priority
/// first: the config dir, the project's settings and local settings, the
/// repository root's local settings when the working directory is below it,
/// then the platform managed policy file.
fn claude_skill_settings_paths(
    settings_dir: &Path,
    cwd: Option<&Path>,
    managed: Option<&Path>,
) -> Vec<(PathBuf, bool)> {
    let mut paths = vec![(settings_dir.join("settings.json"), false)];
    if let Some(cwd) = cwd {
        paths.push((cwd.join(".claude").join("settings.json"), false));
        paths.push((cwd.join(".claude").join("settings.local.json"), false));
        if let Some(root) = enclosing_repository_root(cwd) {
            if root != cwd {
                paths.push((root.join(".claude").join("settings.local.json"), false));
            }
        }
    }
    if let Some(managed) = managed {
        paths.push((managed.to_path_buf(), true));
    }
    paths
}

fn claude_skill_settings(settings_dir: &Path, cwd: Option<&Path>) -> ClaudeSkillSettings {
    claude_skill_settings_with(
        settings_dir,
        cwd,
        crate::harness_config::claude_managed_settings_path().as_deref(),
    )
}

fn claude_skill_settings_with(
    settings_dir: &Path,
    cwd: Option<&Path>,
    managed: Option<&Path>,
) -> ClaudeSkillSettings {
    let project_settings = cwd.map(|cwd| cwd.join(".claude").join("settings.json"));
    let layers = claude_skill_settings_paths(settings_dir, cwd, managed)
        .into_iter()
        .filter_map(|(path, allow_root)| {
            let value = crate::harness_config::read_lenient_json(&path, allow_root)?;
            let project_shared = project_settings.as_deref() == Some(path.as_path());
            Some((value, allow_root, project_shared))
        })
        .collect::<Vec<_>>();
    let mut settings = read_claude_skill_settings_layers(&layers);
    settings.settings_env_plugin_dirs = claude_settings_env_plugin_dirs(settings_dir, managed);
    settings
}

/// A skill is hidden and not dispatched when its settings map turns it off.
/// Plugin skills are scanned separately because Claude plugin skills ignore
/// `skillOverrides`.
fn skill_turned_off(skill: &DiscoveredSkill, overrides: &BTreeMap<String, SkillOverride>) -> bool {
    skill.source == "claude" && matches!(overrides.get(&skill.name), Some(SkillOverride::Off))
}

fn scan_skill_root(root: &Path, source: &str) -> Vec<DiscoveredSkill> {
    let mut skills = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            collect_skill_dirs(&entry.path(), source, 0, &mut skills);
        }
    }
    skills.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.path.cmp(&right.path))
    });
    skills.dedup_by(|left, right| left.name == right.name);
    skills
}

/// The global skill root for a harness, matching the roots used by the scan.
pub fn global_skill_root(harness: &str) -> Result<PathBuf> {
    match harness {
        "claude" => Ok(crate::paths::claude_global_settings_dir().join("skills")),
        "codex" => Ok(crate::paths::codex_global_home().join("skills")),
        _ => read_only_skill_root(harness)
            .ok_or_else(|| anyhow::anyhow!("unknown skill harness {harness}")),
    }
}

/// Every global skill root Baton can publish into, Claude and Codex first,
/// then the catalogued roots in scan order.
pub fn global_skill_targets() -> Vec<(String, PathBuf)> {
    global_skill_sources()
        .filter_map(|source| {
            global_skill_root(source)
                .ok()
                .map(|root| (source.to_string(), root))
        })
        .collect()
}

/// Global roots for harnesses whose skills Baton catalogs but does not install
/// into. OpenCode and Muse follow XDG config; the rest use the harness home.
pub fn read_only_skill_root(source: &str) -> Option<PathBuf> {
    let home = crate::paths::user_home();
    Some(match source {
        "opencode" => crate::paths::opencode_global_config_dir().join("skills"),
        "muse" => crate::paths::muse_global_config_dir().join("skills"),
        "cursor" => crate::paths::cursor_global_home().join("skills"),
        "grok" => crate::paths::grok_global_home().join("skills"),
        "kiro" => home.join(".kiro").join("skills"),
        "antigravity" => crate::paths::gemini_global_home()
            .join("config")
            .join("skills"),
        "gemini" => crate::paths::gemini_global_home().join("skills"),
        "droid" => home.join(".factory").join("skills"),
        "pi" => home.join(".pi").join("agent").join("skills"),
        "copilot" => home.join(".copilot").join("skills"),
        "continue" => home.join(".continue").join("skills"),
        "trae" => home.join(".trae-cn").join("skills"),
        "augment" => home.join(".augment").join("skills"),
        "zcode" => home.join(".zcode").join("skills"),
        "codebuddy" => home.join(".codebuddy").join("skills"),
        "openclaude" => crate::paths::openclaude_config_dir().join("skills"),
        "qoder" => home.join(".qoder").join("skills"),
        "omp" => home.join(".omp").join("agent").join("skills"),
        "prime" => home.join(".prime").join("agent").join("skills"),
        "hermes" => crate::paths::hermes_home().join("skills"),
        "dsh" => crate::paths::dsh_home().join("skills"),
        "qwen" => crate::paths::qwen_code_skills_dir(),
        "agents" => home.join(".agents").join("skills"),
        _ => return None,
    })
}

pub fn read_only_skill_roots() -> Vec<(PathBuf, &'static str)> {
    const SOURCES: [&str; 23] = [
        "opencode",
        "muse",
        "cursor",
        "grok",
        "kiro",
        "antigravity",
        "gemini",
        "droid",
        "pi",
        "copilot",
        "continue",
        "trae",
        "augment",
        "zcode",
        "codebuddy",
        "openclaude",
        "qoder",
        "omp",
        "prime",
        "hermes",
        "dsh",
        "qwen",
        "agents",
    ];
    SOURCES
        .into_iter()
        .filter_map(|source| read_only_skill_root(source).map(|root| (root, source)))
        .collect()
}

pub fn scan_skill_roots(claude_root: &Path, codex_root: &Path) -> Vec<DiscoveredSkill> {
    scan_skill_roots_with_extras(
        claude_root,
        codex_root,
        &[],
        &crate::paths::claude_global_settings_dir(),
        None,
    )
}

#[cfg(test)]
fn scan_skill_roots_with_settings(
    claude_root: &Path,
    codex_root: &Path,
    settings_dir: &Path,
    cwd: Option<&Path>,
) -> Vec<DiscoveredSkill> {
    let settings = claude_skill_settings_with(settings_dir, cwd, None);
    let context = ClaudePluginContext::isolated(settings_dir);
    scan_skill_roots_with_resolved_settings(
        claude_root,
        codex_root,
        &[],
        settings_dir,
        cwd,
        &settings,
        &context,
    )
}

fn scan_skill_roots_with_extras(
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &str)],
    settings_dir: &Path,
    cwd: Option<&Path>,
) -> Vec<DiscoveredSkill> {
    let settings = attach_claude_launch_plugin_dirs(
        claude_skill_settings(settings_dir, cwd),
        &crate::paths::baton_home(),
    );
    let context = ClaudePluginContext::from_process(settings_dir);
    scan_skill_roots_with_resolved_settings(
        claude_root,
        codex_root,
        extras,
        settings_dir,
        cwd,
        &settings,
        &context,
    )
}

fn scan_skill_roots_with_resolved_settings(
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &str)],
    settings_dir: &Path,
    cwd: Option<&Path>,
    settings: &ClaudeSkillSettings,
    context: &ClaudePluginContext,
) -> Vec<DiscoveredSkill> {
    let overrides = &settings.overrides;
    let mut skills = scan_skill_root(claude_root, "claude")
        .into_iter()
        .filter(|skill| !skill_turned_off(skill, overrides))
        .map(|mut skill| {
            if matches!(
                overrides.get(&skill.name),
                Some(SkillOverride::UserInvocableOnly)
            ) {
                skill.user_invocation_only = true;
            }
            skill
        })
        .collect::<Vec<_>>();
    for skill in plugin_skills_with_context(settings_dir, cwd, settings, context) {
        if !skills.iter().any(|existing| existing.name == skill.name) {
            skills.push(skill);
        }
    }
    skills.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.path.cmp(&right.path))
    });
    skills.dedup_by(|left, right| left.name == right.name);
    for skill in scan_skill_root(codex_root, "codex") {
        if !skills.iter().any(|existing| existing.name == skill.name) {
            skills.push(skill);
        }
    }
    for (root, source) in extras {
        for skill in scan_skill_root(root, source) {
            if !skills.iter().any(|existing| existing.name == skill.name) {
                skills.push(skill);
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

pub fn scan_skills() -> Vec<DiscoveredSkill> {
    scan_skill_roots_with_extras(
        &crate::paths::claude_global_settings_dir().join("skills"),
        &crate::paths::codex_global_home().join("skills"),
        &read_only_skill_roots(),
        &crate::paths::claude_global_settings_dir(),
        None,
    )
}

/// Global skills for one harness, without cross-harness deduplication. The
/// update path needs the exact source directory for a project copy.
pub fn scan_global_skills_for(harness: &str) -> Vec<DiscoveredSkill> {
    match harness {
        "claude" => scan_skill_root(
            &crate::paths::claude_global_settings_dir().join("skills"),
            "claude",
        ),
        "codex" => scan_skill_root(&crate::paths::codex_global_home().join("skills"), "codex"),
        other => match read_only_skill_root(other) {
            Some(root) => scan_skill_root(&root, other),
            None => Vec::new(),
        },
    }
}

/// Project harness folders in priority order. A skill in an earlier folder
/// wins a duplicate name, so Claude and Codex keep their established priority.
const PROJECT_SKILL_FOLDERS: [(&str, &str); 19] = [
    (".claude", "claude"),
    (".codex", "codex"),
    (".opencode", "opencode"),
    (".cursor", "cursor"),
    (".grok", "grok"),
    (".kiro", "kiro"),
    (".factory", "droid"),
    (".github", "copilot"),
    (".continue", "continue"),
    (".trae", "trae"),
    (".augment", "augment"),
    (".codebuddy", "codebuddy"),
    (".openclaude", "openclaude"),
    (".qoder", "qoder"),
    (".omp", "omp"),
    (".prime/agent", "prime"),
    (".dsh", "dsh"),
    (".qwen", "qwen"),
    (".agents", "agents"),
];

/// Every harness whose global skill root Baton can resolve, Claude and Codex
/// first, then the read-only roots in scan order.
pub fn global_skill_sources() -> impl Iterator<Item = &'static str> {
    ["claude", "codex"].into_iter().chain(
        read_only_skill_roots()
            .into_iter()
            .map(|(_, source)| source),
    )
}

/// The project skill root for a harness that has one.
pub fn project_skill_root(cwd: &Path, harness: &str) -> Option<PathBuf> {
    PROJECT_SKILL_FOLDERS
        .iter()
        .find(|(_, source)| *source == harness)
        .map(|(folder, _)| cwd.join(folder).join("skills"))
}

/// Every harness Baton can install a project skill into, with its folder.
pub fn project_skill_harnesses() -> impl Iterator<Item = (&'static str, &'static str)> {
    PROJECT_SKILL_FOLDERS.into_iter()
}

pub fn is_project_skill(cwd: &Path, path: &Path) -> bool {
    PROJECT_SKILL_FOLDERS
        .into_iter()
        .any(|(folder, _)| path.starts_with(cwd.join(folder).join("skills")))
}

/// Project skills shadow global skills with the same name. Both harness
/// spellings are read from the working directory; the source keeps the
/// harness that owns the skill so the invocation and switch hint stay right.
pub fn scan_skills_in(cwd: &Path) -> Vec<DiscoveredSkill> {
    scan_skills_in_at(cwd, &crate::paths::baton_home())
}

/// Scans an explicitly named set of skill roots. Callers use this to keep
/// discovery inside a fixture or a caller-selected home.
pub fn scan_skills_from_roots(
    cwd: &Path,
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &str)],
    settings_dir: &Path,
) -> Vec<DiscoveredSkill> {
    scan_skills_from_roots_at(cwd, claude_root, codex_root, extras, settings_dir, None)
}

pub(crate) fn scan_skills_from_roots_at(
    cwd: &Path,
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &str)],
    settings_dir: &Path,
    baton_home: Option<&Path>,
) -> Vec<DiscoveredSkill> {
    let settings = match baton_home {
        Some(baton_home) => attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings_dir, Some(cwd)),
            baton_home,
        ),
        None => claude_skill_settings(settings_dir, Some(cwd)),
    };
    let context = match baton_home {
        Some(_) => ClaudePluginContext::from_process(settings_dir),
        None => ClaudePluginContext::isolated(settings_dir),
    };
    scan_skills_with_extras_and_settings(
        cwd,
        claude_root,
        codex_root,
        extras,
        settings_dir,
        &settings,
        &context,
    )
}

fn walk_skill_dirs(path: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if !path.is_dir() {
        return;
    }
    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
        if name.starts_with(".baton-staging-")
            || name.starts_with(".baton-backup-")
            || name.starts_with(".baton-trash-")
        {
            return;
        }
    }
    if is_skill_dir(path) {
        out.push(path.to_path_buf());
        return;
    }
    if depth > 0 {
        return;
    }
    if let Ok(children) = std::fs::read_dir(path) {
        for child in children.flatten() {
            walk_skill_dirs(&child.path(), depth + 1, out);
        }
    }
}

fn diagnose_skill_dir(path: &Path, source: &str, out: &mut Vec<SkillDiagnostic>) {
    let file = if path.join("SKILL.md").exists() {
        path.join("SKILL.md")
    } else {
        path.join("skill.md")
    };
    let push = |out: &mut Vec<SkillDiagnostic>, error: &str| {
        out.push(SkillDiagnostic {
            source: source.to_string(),
            path: file.to_string_lossy().to_string(),
            error: error.to_string(),
        });
    };
    let Ok(metadata) = std::fs::symlink_metadata(&file) else {
        push(out, "skill file is missing");
        return;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        push(out, "skill file is not a regular file");
        return;
    }
    let Ok(bytes) = std::fs::read(&file) else {
        push(out, "skill file could not be read");
        return;
    };
    if bytes.is_empty() {
        push(out, "skill file is empty");
        return;
    }
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        push(out, "skill file is empty");
        return;
    };
    if first.trim() != "---" {
        return;
    }
    let mut front = Vec::new();
    let mut closed = false;
    for line in lines.by_ref().take(60) {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        front.push(line);
    }
    if !closed {
        push(out, "unclosed frontmatter");
        return;
    }
    if front.iter().any(|line| line.starts_with("description:"))
        && crate::frontmatter::value_from_lines(&front, "description").is_none()
    {
        push(out, "description has no readable scalar value");
    }
}

/// Reports malformed skill files under the same roots the scanner reads.
pub fn skill_diagnostics_from_roots(
    cwd: &Path,
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &str)],
) -> Vec<SkillDiagnostic> {
    let mut roots: Vec<(PathBuf, String)> = Vec::new();
    for (folder, source) in PROJECT_SKILL_FOLDERS {
        roots.push((cwd.join(folder).join("skills"), source.to_string()));
    }
    roots.push((claude_root.to_path_buf(), "claude".to_string()));
    roots.push((codex_root.to_path_buf(), "codex".to_string()));
    for (path, source) in extras {
        roots.push((path.clone(), (*source).to_string()));
    }
    let mut seen = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for (root, source) in roots {
        let mut dirs = Vec::new();
        walk_skill_dirs(&root, 0, &mut dirs);
        for dir in dirs {
            if seen.insert(dir.clone()) {
                diagnose_skill_dir(&dir, &source, &mut diagnostics);
            }
        }
    }
    diagnostics.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.path.cmp(&right.path))
    });
    diagnostics
}

/// Scans the project, the built-in global roots, and Baton's isolated
/// Antigravity profile. The profile can hold skills that the global scan
/// never sees, and it is read-only like the other non-Claude roots.
pub fn scan_skills_in_at(cwd: &Path, baton_home: &Path) -> Vec<DiscoveredSkill> {
    let mut extras = read_only_skill_roots();
    extras.extend(
        antigravity_profile_skill_roots(baton_home)
            .into_iter()
            .map(|root| (root, "antigravity-profile")),
    );
    let settings_dir = crate::paths::claude_global_settings_dir();
    let settings = attach_claude_launch_plugin_dirs(
        claude_skill_settings(&settings_dir, Some(cwd)),
        baton_home,
    );
    let context = ClaudePluginContext::from_process(&settings_dir);
    scan_skills_with_extras_and_settings(
        cwd,
        &settings_dir.join("skills"),
        &crate::paths::codex_global_home().join("skills"),
        &extras,
        &settings_dir,
        &settings,
        &context,
    )
}

/// The two skill folders inside Baton's isolated Antigravity profile.
pub fn antigravity_profile_skill_roots(baton_home: &Path) -> [PathBuf; 2] {
    let profile = baton_home.join("antigravity").join("gemini");
    [
        profile.join("config").join("skills"),
        profile.join("antigravity-cli").join("skills"),
    ]
}

#[cfg(test)]
fn scan_skills_with(
    cwd: &Path,
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &'static str)],
) -> Vec<DiscoveredSkill> {
    let settings_dir = crate::paths::claude_global_settings_dir();
    let settings = claude_skill_settings_with(&settings_dir, Some(cwd), None);
    let context = ClaudePluginContext::isolated(&settings_dir);
    scan_skills_with_extras_and_settings(
        cwd,
        claude_root,
        codex_root,
        extras,
        &settings_dir,
        &settings,
        &context,
    )
}

#[cfg(test)]
fn scan_skills_with_settings(
    cwd: &Path,
    claude_root: &Path,
    codex_root: &Path,
    settings_dir: &Path,
) -> Vec<DiscoveredSkill> {
    let settings = claude_skill_settings_with(settings_dir, Some(cwd), None);
    let context = ClaudePluginContext::isolated(settings_dir);
    scan_skills_with_extras_and_settings(
        cwd,
        claude_root,
        codex_root,
        &[],
        settings_dir,
        &settings,
        &context,
    )
}

fn scan_skills_with_extras_and_settings(
    cwd: &Path,
    claude_root: &Path,
    codex_root: &Path,
    extras: &[(PathBuf, &str)],
    settings_dir: &Path,
    settings: &ClaudeSkillSettings,
    context: &ClaudePluginContext,
) -> Vec<DiscoveredSkill> {
    let overrides = &settings.overrides;
    let mut skills: Vec<DiscoveredSkill> = Vec::new();
    for (folder, source) in PROJECT_SKILL_FOLDERS {
        for mut skill in scan_skill_root(&cwd.join(folder).join("skills"), source) {
            if skill_turned_off(&skill, overrides) {
                continue;
            }
            if source == "claude"
                && matches!(
                    overrides.get(&skill.name),
                    Some(SkillOverride::UserInvocableOnly)
                )
            {
                skill.user_invocation_only = true;
            }
            if !skills.iter().any(|existing| existing.name == skill.name) {
                skills.push(skill);
            }
        }
    }
    for skill in scan_skill_roots_with_resolved_settings(
        claude_root,
        codex_root,
        extras,
        settings_dir,
        Some(cwd),
        settings,
        context,
    ) {
        if !skills.iter().any(|existing| existing.name == skill.name) {
            skills.push(skill);
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

pub fn settings_for_provider(provider: ProviderId) -> Vec<(&'static str, Vec<&'static str>)> {
    match provider {
        ProviderId::Claude => vec![
            (
                "permission mode",
                vec!["default", "acceptEdits", "bypassPermissions", "plan"],
            ),
            ("api key", vec!["ANTHROPIC_API_KEY"]),
        ],
        ProviderId::Codex => vec![
            (
                "approval policy",
                vec!["untrusted", "on-request", "on-failure", "never"],
            ),
            (
                "sandbox mode",
                vec!["read-only", "workspace-write", "danger-full-access"],
            ),
            ("api key", vec!["OPENAI_API_KEY"]),
        ],
        ProviderId::Cursor => vec![
            ("mode", vec!["agent", "plan"]),
            ("api key", vec!["CURSOR_API_KEY"]),
        ],
        ProviderId::Grok => vec![
            ("permission mode", vec!["default", "auto", "always-approve"]),
            ("api key", vec!["XAI_API_KEY"]),
        ],
        ProviderId::OpenCode => vec![
            ("model slug", vec!["provider/model"]),
            ("api key", vec!["OPENCODE_API_KEY"]),
        ],
        ProviderId::Antigravity => vec![
            ("mode", vec!["default", "auto_edit", "yolo"]),
            ("api key", vec!["GEMINI_API_KEY"]),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(command: &str) -> McpServerConfig {
        McpServerConfig::stdio(command)
    }

    #[test]
    fn claude_global_mcp_upsert_preserves_other_state_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude.json");
        std::fs::write(
            &path,
            r#"{"theme":"dark","mcpServers":{"existing":{"command":"echo","args":["hi"]}}}"#,
        )
        .unwrap();
        let openbrowser = McpServerConfig {
            args: vec!["openbrowser-ai".to_string(), "--mcp".to_string()],
            ..server("uvx")
        };
        upsert_claude_mcp_server_at(&path, "openbrowser", &openbrowser).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["mcpServers"]["existing"]["command"], "echo");
        assert_eq!(
            value["mcpServers"]["openbrowser"]["args"],
            serde_json::json!(["openbrowser-ai", "--mcp"])
        );
        let before = std::fs::read_to_string(&path).unwrap();
        upsert_claude_mcp_server_at(&path, "openbrowser", &openbrowser).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn claude_global_mcp_upsert_refuses_broken_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude.json");
        std::fs::write(&path, "{not json").unwrap();
        let error = upsert_claude_mcp_server_at(&path, "openbrowser", &server("uvx")).unwrap_err();
        assert!(error.to_string().contains("not valid JSON"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
    }

    #[test]
    fn mcp_registry_expands_environment_references_in_every_field() {
        let mut registry = BatonMcpRegistry::default();
        let mut env = BTreeMap::new();
        env.insert("AUTH".to_string(), "Bearer ${TOKEN}".to_string());
        registry.servers.insert(
            "demo".to_string(),
            McpServerConfig {
                args: vec![
                    "--token".to_string(),
                    "${TOKEN}".to_string(),
                    "${MISSING:-fallback}".to_string(),
                    "${EMPTY:-empty-fallback}".to_string(),
                    "${env:ROOT}".to_string(),
                ],
                env,
                ..server("${BIN}")
            },
        );
        registry.servers.insert(
            "remote".to_string(),
            McpServerConfig {
                headers: BTreeMap::from([
                    ("Authorization".to_string(), "Bearer ${TOKEN}".to_string()),
                    ("X-Workspace".to_string(), "${ROOT}".to_string()),
                ]),
                ..McpServerConfig::remote("${ENDPOINT}")
            },
        );
        let values = BTreeMap::from([
            ("BIN".to_string(), "/usr/bin/demo".to_string()),
            ("TOKEN".to_string(), "secret".to_string()),
            ("EMPTY".to_string(), String::new()),
            ("ROOT".to_string(), "/work".to_string()),
            (
                "ENDPOINT".to_string(),
                "https://gateway.example.com/mcp".to_string(),
            ),
        ]);
        let plan = resolve_mcp_registry_with(&registry, |name| values.get(name).cloned(), |_| None);
        assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
        let server = plan.servers.get("demo").unwrap();
        assert_eq!(server.command, "/usr/bin/demo");
        assert_eq!(
            server.args,
            ["--token", "secret", "fallback", "empty-fallback", "/work"]
        );
        assert_eq!(server.env["AUTH"], "Bearer secret");
        let remote = plan.servers.get("remote").unwrap();
        assert_eq!(
            remote.url.as_deref(),
            Some("https://gateway.example.com/mcp")
        );
        assert_eq!(remote.headers["Authorization"], "Bearer secret");
        assert_eq!(remote.headers["X-Workspace"], "/work");
    }

    #[test]
    fn mcp_registry_requires_exactly_one_transport() {
        let mut registry = BatonMcpRegistry::default();
        registry.servers.insert(
            "both".to_string(),
            McpServerConfig {
                url: Some("https://example.com/mcp".to_string()),
                ..server("npx")
            },
        );
        registry.servers.insert("neither".to_string(), server(""));
        registry.servers.insert(
            "empty-url".to_string(),
            McpServerConfig {
                url: Some(String::new()),
                ..server("npx")
            },
        );
        registry.servers.insert(
            "args-with-url".to_string(),
            McpServerConfig {
                args: vec!["--flag".to_string()],
                ..McpServerConfig::remote("https://example.com/mcp")
            },
        );
        registry.servers.insert(
            "env-with-url".to_string(),
            McpServerConfig {
                env: BTreeMap::from([("K".to_string(), "V".to_string())]),
                ..McpServerConfig::remote("https://example.com/mcp")
            },
        );
        registry.servers.insert(
            "headers-with-command".to_string(),
            McpServerConfig {
                headers: BTreeMap::from([("X".to_string(), "1".to_string())]),
                ..server("npx")
            },
        );
        let plan = resolve_mcp_registry_with(&registry, |_| None, |_| None);
        assert!(plan.servers.is_empty(), "{:?}", plan.servers);
        let reasons: BTreeMap<_, _> = plan
            .skipped
            .iter()
            .map(|row| (row.name.as_str(), row.reason.as_str()))
            .collect();
        assert_eq!(reasons["both"], "set command or url, not both");
        assert_eq!(
            reasons["neither"],
            "command or url is required after environment expansion"
        );
        assert_eq!(
            reasons["empty-url"],
            "url is empty after environment expansion"
        );
        assert_eq!(reasons["args-with-url"], "args and env require command");
        assert_eq!(reasons["env-with-url"], "args and env require command");
        assert_eq!(reasons["headers-with-command"], "headers require url");
    }

    #[test]
    fn mcp_registry_validates_remote_urls_and_header_names() {
        let mut registry = BatonMcpRegistry::default();
        for (name, url) in [
            ("no-scheme", "example.com/mcp"),
            ("wrong-scheme", "ftp://example.com/mcp"),
            ("no-host", "https:///mcp"),
        ] {
            registry
                .servers
                .insert(name.to_string(), McpServerConfig::remote(url));
        }
        registry.servers.insert(
            "bad-header".to_string(),
            McpServerConfig {
                headers: BTreeMap::from([("Bad Header".to_string(), "1".to_string())]),
                ..McpServerConfig::remote("https://example.com/mcp")
            },
        );
        let plan = resolve_mcp_registry_with(&registry, |_| None, |_| None);
        assert!(plan.servers.is_empty(), "{:?}", plan.servers);
        let reasons: BTreeMap<_, _> = plan
            .skipped
            .iter()
            .map(|row| (row.name.as_str(), row.reason.as_str()))
            .collect();
        assert_eq!(
            reasons["no-scheme"],
            "url must start with http:// or https://"
        );
        assert_eq!(
            reasons["wrong-scheme"],
            "url must start with http:// or https://"
        );
        assert_eq!(reasons["no-host"], "url must name a host");
        assert_eq!(reasons["bad-header"], "invalid header name Bad Header");
    }

    #[test]
    fn mcp_registry_expands_secret_references_in_every_field() {
        let mut registry = BatonMcpRegistry::default();
        registry.servers.insert(
            "demo".to_string(),
            McpServerConfig {
                args: vec!["--token".to_string(), "${secret:ARG}".to_string()],
                env: BTreeMap::from([("AUTH".to_string(), "Bearer ${secret:TOKEN}".to_string())]),
                ..server("${secret:BIN}")
            },
        );
        registry.servers.insert(
            "remote".to_string(),
            McpServerConfig {
                headers: BTreeMap::from([(
                    "Authorization".to_string(),
                    "Bearer ${secret:TOKEN}".to_string(),
                )]),
                ..McpServerConfig::remote("https://example.test/${secret:PATH}")
            },
        );
        let secrets = BTreeMap::from([
            ("BIN".to_string(), "/usr/bin/demo".to_string()),
            ("ARG".to_string(), "arg-secret".to_string()),
            ("TOKEN".to_string(), "sk-secret".to_string()),
            ("PATH".to_string(), "mcp".to_string()),
        ]);
        let plan =
            resolve_mcp_registry_with(&registry, |_| None, |name| secrets.get(name).cloned());
        assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
        let demo = plan.servers.get("demo").unwrap();
        assert_eq!(demo.command, "/usr/bin/demo");
        assert_eq!(demo.args, ["--token", "arg-secret"]);
        assert_eq!(demo.env["AUTH"], "Bearer sk-secret");
        let remote = plan.servers.get("remote").unwrap();
        assert_eq!(remote.url.as_deref(), Some("https://example.test/mcp"));
        assert_eq!(remote.headers["Authorization"], "Bearer sk-secret");
    }

    #[test]
    fn a_missing_secret_skips_the_server_with_its_name() {
        let mut registry = BatonMcpRegistry::default();
        registry.servers.insert(
            "remote".to_string(),
            McpServerConfig {
                headers: BTreeMap::from([(
                    "Authorization".to_string(),
                    "Bearer ${secret:MISSING}".to_string(),
                )]),
                ..McpServerConfig::remote("https://example.test/mcp")
            },
        );
        let plan = resolve_mcp_registry_with(&registry, |_| None, |_| None);
        assert!(plan.servers.is_empty());
        assert_eq!(plan.skipped.len(), 1);
        assert!(
            plan.skipped[0]
                .reason
                .contains("missing MCP secret MISSING"),
            "{:?}",
            plan.skipped
        );
    }

    #[test]
    fn a_bad_secret_name_is_skipped() {
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("demo".to_string(), server("npx ${secret:bad name}"));
        let plan = resolve_mcp_registry_with(&registry, |_| None, |_| None);
        assert!(plan.servers.is_empty());
        assert!(
            plan.skipped[0].reason.contains("invalid secret reference"),
            "{:?}",
            plan.skipped
        );
    }

    #[test]
    fn mcp_registry_skips_disabled_missing_and_unsafe_servers() {
        let mut registry = BatonMcpRegistry::default();
        let mut disabled = server("npx");
        disabled.enabled = false;
        registry.servers.insert("disabled".to_string(), disabled);
        registry
            .servers
            .insert("missing".to_string(), server("${NOT_SET}"));
        registry
            .servers
            .insert("Bad.Name".to_string(), server("npx"));
        let plan = resolve_mcp_registry_with(&registry, |_| None, |_| None);
        assert!(plan.servers.is_empty());
        assert!(plan.skipped.iter().any(|row| {
            row.name == "disabled" && row.reason == "disabled" && !row.keep_existing
        }));
        assert!(plan.skipped.iter().any(|row| {
            row.name == "missing"
                && row.reason == "missing environment variable NOT_SET"
                && row.keep_existing
        }));
        assert!(plan.skipped.iter().any(|row| {
            row.name == "Bad.Name"
                && row.reason.starts_with("server name must start")
                && row.keep_existing
        }));
    }

    #[test]
    fn mcp_sync_preserves_existing_json_entries_for_skipped_servers() {
        let existing = serde_json::json!({
            "mcpServers": {
                "keep": { "command": "old-command" },
                "disabled": { "command": "drop-command" }
            }
        });
        let preserve = BTreeSet::from(["keep".to_string()]);
        let kept = preserved_json_servers(&existing, "mcpServers", &preserve);
        assert_eq!(kept["keep"]["command"], "old-command");
        assert!(!kept.contains_key("disabled"));
    }

    #[test]
    fn mcp_sync_removes_a_disabled_codex_server_by_literal_name() {
        let mut document =
            "[mcp_servers.keep]\ncommand = \"keep\"\n\n[mcp_servers.demo]\ncommand = \"demo\"\n"
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
        remove_toml_mcp_server(&mut document, "demo");
        let rendered = document.to_string();
        assert!(rendered.contains("[mcp_servers.keep]"), "{rendered}");
        assert!(!rendered.contains("[mcp_servers.demo]"), "{rendered}");

        let mut inline =
            "mcp_servers = { keep = { command = \"keep\" }, demo = { command = \"demo\" } }\n"
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
        remove_toml_mcp_server(&mut inline, "demo");
        let rendered = inline.to_string();
        assert!(rendered.contains("keep"), "{rendered}");
        assert!(!rendered.contains("demo"), "{rendered}");
    }

    #[test]
    fn mcp_sync_json_carries_only_the_harness_fields() {
        let mut server = server("npx");
        server.args.push("demo".to_string());
        server
            .env
            .insert("TOKEN".to_string(), "expanded".to_string());
        let value = mcp_server_json(&server);
        assert_eq!(value["command"], "npx");
        assert_eq!(value["args"][0], "demo");
        assert_eq!(value["env"]["TOKEN"], "expanded");
        assert!(value.get("enabled").is_none());

        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer x".to_string());
        let value = mcp_server_json(&remote);
        assert_eq!(value["type"], "http");
        assert_eq!(value["url"], "https://example.com/mcp");
        assert_eq!(value["headers"]["Authorization"], "Bearer x");
        assert!(value.get("command").is_none());
    }

    #[test]
    fn mcp_sync_codex_writes_remote_url_and_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "mcp_servers.inline = { command = \"old-inline\" }\n\n[mcp_servers.remote]\ncommand = \"old\"\nargs = [\"--stale\"]\n",
        )
        .unwrap();
        let mut registry = BatonMcpRegistry::default();
        let mut local = server("/bin/echo");
        local.args.push("--flag".to_string());
        registry.servers.insert("local".to_string(), local);
        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer x".to_string());
        registry.servers.insert("remote".to_string(), remote);
        registry.servers.insert(
            "inline".to_string(),
            McpServerConfig::remote("https://example.com/inline"),
        );

        let names = sync_mcp_to_codex_at(&path, &registry, &BTreeSet::new()).unwrap();
        assert_eq!(names, ["inline", "local", "remote"]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[mcp_servers.local]"), "{text}");
        assert!(text.contains("command = \"/bin/echo\""), "{text}");
        assert_eq!(text.matches("[mcp_servers.remote]").count(), 1, "{text}");
        assert!(text.contains("url = \"https://example.com/mcp\""), "{text}");
        assert!(text.contains("http_headers]"), "{text}");
        assert!(text.contains("Authorization = \"Bearer x\""), "{text}");
        assert!(!text.contains("old"), "{text}");
        assert!(!text.contains("--stale"), "{text}");
        assert!(
            text.contains("url = \"https://example.com/inline\""),
            "{text}"
        );
    }

    #[test]
    fn mcp_sync_cursor_writes_mcp_servers_and_preserves_other_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        let original = r#"{"theme":"dark","mcpServers":{"keep":{"command":"old-keep"},"stale":{"command":"stale"},"inline":{"command":"old-inline"}}}"#;
        std::fs::write(&path, original).unwrap();
        let mut registry = BatonMcpRegistry::default();
        let mut local = server("/bin/echo");
        local.args.push("--flag".to_string());
        local.env.insert("TOKEN".to_string(), "value".to_string());
        registry.servers.insert("local".to_string(), local);
        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer x".to_string());
        registry.servers.insert("remote".to_string(), remote);
        registry.servers.insert(
            "inline".to_string(),
            McpServerConfig::remote("https://example.com/inline"),
        );

        let preserve = BTreeSet::from(["keep".to_string()]);
        let names = sync_mcp_to_cursor_at(&path, &registry, &preserve).unwrap();
        assert_eq!(names, ["inline", "local", "remote"]);
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["mcpServers"]["keep"]["command"], "old-keep");
        assert!(value["mcpServers"].get("stale").is_none(), "{value}");
        assert_eq!(value["mcpServers"]["local"]["command"], "/bin/echo");
        assert_eq!(value["mcpServers"]["local"]["args"][0], "--flag");
        assert_eq!(value["mcpServers"]["local"]["env"]["TOKEN"], "value");
        assert!(value["mcpServers"]["local"].get("type").is_none());
        assert_eq!(
            value["mcpServers"]["remote"]["url"],
            "https://example.com/mcp"
        );
        assert_eq!(
            value["mcpServers"]["remote"]["headers"]["Authorization"],
            "Bearer x"
        );
        assert!(value["mcpServers"]["remote"].get("type").is_none());
        assert_eq!(
            value["mcpServers"]["inline"]["url"],
            "https://example.com/inline"
        );

        let backup = dir.path().join("mcp.json.bak");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        sync_mcp_to_cursor_at(&path, &registry, &preserve).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
    }

    #[test]
    fn mcp_sync_antigravity_writes_mcp_servers_and_preserves_other_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp_config.json");
        let original = r#"{"theme":"dark","mcpServers":{"keep":{"command":"old-keep"},"stale":{"command":"stale"},"inline":{"command":"old-inline"}}}"#;
        std::fs::write(&path, original).unwrap();
        let mut registry = BatonMcpRegistry::default();
        let mut local = server("/bin/echo");
        local.args.push("--flag".to_string());
        local.env.insert("TOKEN".to_string(), "value".to_string());
        registry.servers.insert("local".to_string(), local);
        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer x".to_string());
        registry.servers.insert("remote".to_string(), remote);
        registry.servers.insert(
            "inline".to_string(),
            McpServerConfig::remote("https://example.com/inline"),
        );

        let preserve = BTreeSet::from(["keep".to_string()]);
        let names = sync_mcp_to_antigravity_at(&path, &registry, &preserve).unwrap();
        assert_eq!(names, ["inline", "local", "remote"]);
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["mcpServers"]["keep"]["command"], "old-keep");
        assert!(value["mcpServers"].get("stale").is_none(), "{value}");
        assert_eq!(value["mcpServers"]["local"]["command"], "/bin/echo");
        assert_eq!(value["mcpServers"]["local"]["args"][0], "--flag");
        assert_eq!(value["mcpServers"]["local"]["env"]["TOKEN"], "value");
        assert!(value["mcpServers"]["local"].get("type").is_none());
        assert_eq!(
            value["mcpServers"]["remote"]["url"],
            "https://example.com/mcp"
        );
        assert_eq!(
            value["mcpServers"]["remote"]["headers"]["Authorization"],
            "Bearer x"
        );
        assert!(value["mcpServers"]["remote"].get("type").is_none());
        assert_eq!(
            value["mcpServers"]["inline"]["url"],
            "https://example.com/inline"
        );

        let parsed = read_json_mcp_servers(&path, "mcpServers");
        let remote = parsed
            .iter()
            .find(|(name, _)| name == "remote")
            .expect("remote server round-trips through adoption");
        assert_eq!(remote.1.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(
            remote.1.headers.get("Authorization").map(String::as_str),
            Some("Bearer x")
        );
        let local = parsed
            .iter()
            .find(|(name, _)| name == "local")
            .expect("local server round-trips through adoption");
        assert_eq!(local.1.command, "/bin/echo");
        assert_eq!(local.1.args, ["--flag"]);
        assert_eq!(local.1.env["TOKEN"], "value");

        let backup = dir.path().join("mcp_config.json.bak");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        sync_mcp_to_antigravity_at(&path, &registry, &preserve).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "harness config holds expanded secrets");
        }
    }

    #[test]
    fn mcp_sync_grok_writes_mcp_servers_and_preserves_other_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "model = \"keep\"\n\n[mcp_servers.inline]\ncommand = \"old-inline\"\n\n[mcp_servers.drop]\ncommand = \"drop\"\n\n[mcp_servers.remote]\ncommand = \"old\"\nargs = [\"--stale\"]\n",
        )
        .unwrap();
        let mut registry = BatonMcpRegistry::default();
        let mut local = server("/bin/echo");
        local.args.push("--flag".to_string());
        local.env.insert("TOKEN".to_string(), "value".to_string());
        registry.servers.insert("local".to_string(), local);
        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer x".to_string());
        registry.servers.insert("remote".to_string(), remote);
        registry.servers.insert(
            "inline".to_string(),
            McpServerConfig::remote("https://example.com/inline"),
        );

        let disabled = BTreeSet::from(["drop".to_string()]);
        let names = sync_mcp_to_grok_at(&path, &registry, &disabled).unwrap();
        assert_eq!(names, ["inline", "local", "remote"]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = \"keep\""), "{text}");
        assert!(text.contains("[mcp_servers.local]"), "{text}");
        assert!(text.contains("command = \"/bin/echo\""), "{text}");
        assert!(text.contains("--flag"), "{text}");
        assert!(text.contains("TOKEN = \"value\""), "{text}");
        assert_eq!(text.matches("[mcp_servers.remote]").count(), 1, "{text}");
        assert!(text.contains("url = \"https://example.com/mcp\""), "{text}");
        assert!(text.contains("headers]"), "{text}");
        assert!(text.contains("Authorization = \"Bearer x\""), "{text}");
        assert!(
            text.contains("url = \"https://example.com/inline\""),
            "{text}"
        );
        assert!(!text.contains("old"), "{text}");
        assert!(!text.contains("--stale"), "{text}");
        assert!(!text.contains("drop"), "{text}");

        let parsed = read_grok_mcp_servers(&path);
        let remote = parsed
            .iter()
            .find(|(name, _)| name == "remote")
            .expect("remote server round-trips");
        assert_eq!(remote.1.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(
            remote.1.headers.get("Authorization").map(String::as_str),
            Some("Bearer x")
        );
        let local = parsed
            .iter()
            .find(|(name, _)| name == "local")
            .expect("local server round-trips");
        assert_eq!(local.1.command, "/bin/echo");
        assert_eq!(local.1.args, ["--flag"]);
        assert_eq!(local.1.env["TOKEN"], "value");
    }

    #[test]
    fn mcp_sync_harness_paths_cover_every_supported_harness() {
        for harness in MCP_SYNC_HARNESSES {
            assert!(mcp_harness_config_path(harness).is_ok(), "{harness}");
        }
        assert!(mcp_harness_config_path("nope").is_err());
        assert_eq!(
            mcp_harness_config_path("cursor").unwrap(),
            crate::paths::cursor_global_home().join("mcp.json")
        );
        assert_eq!(
            mcp_harness_config_path("grok").unwrap(),
            crate::paths::grok_global_home().join("config.toml")
        );
        assert_eq!(
            mcp_harness_config_path("antigravity").unwrap(),
            crate::paths::gemini_global_home().join("config/mcp_config.json")
        );
    }

    #[test]
    fn a_sync_keeps_one_rolling_backup_of_the_agent_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "model = \"keep\"\n";
        std::fs::write(&path, original).unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("demo".to_string(), server("/bin/echo"));
        let backup = dir.path().join("config.toml.bak");
        sync_mcp_to_codex_at(&path, &registry, &BTreeSet::new()).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(first.contains("[mcp_servers.demo]"), "{first}");
        // A no-op sync leaves the original pre-edit backup alone.
        sync_mcp_to_codex_at(&path, &registry, &BTreeSet::new()).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        // A real edit rolls the one backup to the bytes it replaced.
        registry
            .servers
            .insert("second".to_string(), server("/bin/echo"));
        sync_mcp_to_codex_at(&path, &registry, &BTreeSet::new()).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), first);
    }

    #[test]
    fn a_restore_puts_the_backup_bytes_back_and_removes_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "model = \"keep\"\n";
        let synced = "model = \"new\"\n[mcp_servers.demo]\ncommand = \"/bin/echo\"\n";
        std::fs::write(&path, synced).unwrap();
        std::fs::write(dir.path().join("config.toml.bak"), original).unwrap();
        let outcome = restore_mcp_backups_at(&[("codex", path.clone())]);
        assert!(outcome.harnesses[0].restored, "{outcome:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(
            !dir.path().join("config.toml.bak").exists(),
            "the backup is consumed"
        );
        let again = restore_mcp_backups_at(&[("codex", path)]);
        assert!(!again.harnesses[0].restored);
        assert!(again.harnesses[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("no backup"));
    }

    #[cfg(unix)]
    #[test]
    fn a_restore_refuses_a_symlinked_config_or_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        let elsewhere = dir.path().join("elsewhere.json");
        std::fs::write(&elsewhere, "{\"keep\":true}").unwrap();
        std::fs::write(dir.path().join("opencode.json.bak"), "{}").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        let outcome = restore_mcp_backups_at(&[("opencode", path.clone())]);
        assert!(!outcome.harnesses[0].restored);
        assert!(outcome.harnesses[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("symlink"));
        assert_eq!(
            std::fs::read_to_string(&elsewhere).unwrap(),
            "{\"keep\":true}"
        );
    }

    #[test]
    fn a_missing_or_blank_agent_config_keeps_no_backup() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("demo".to_string(), server("/bin/echo"));
        let missing = dir.path().join("missing.toml");
        sync_mcp_to_codex_at(&missing, &registry, &BTreeSet::new()).unwrap();
        assert!(!dir.path().join("missing.toml.bak").exists());
        let blank = dir.path().join("blank.toml");
        std::fs::write(&blank, "\n\n").unwrap();
        sync_mcp_to_codex_at(&blank, &registry, &BTreeSet::new()).unwrap();
        assert!(!dir.path().join("blank.toml.bak").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_agent_config_is_refused_before_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.toml");
        std::fs::write(&target, "keep = true\n").unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("demo".to_string(), server("/bin/echo"));
        let error = sync_mcp_to_codex_at(&link, &registry, &BTreeSet::new())
            .unwrap_err()
            .to_string();
        assert!(error.contains("symlink"), "{error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep = true\n");
        assert!(!dir.path().join("config.toml.bak").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_backup_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "keep = true\n").unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, "other\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("config.toml.bak")).unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("demo".to_string(), server("/bin/echo"));
        let error = sync_mcp_to_codex_at(&path, &registry, &BTreeSet::new())
            .unwrap_err()
            .to_string();
        assert!(error.contains("symlinked backup"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep = true\n");
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "other\n");
    }

    #[test]
    fn the_claude_and_project_syncs_keep_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("demo".to_string(), server("/bin/echo"));
        let claude = dir.path().join(".claude.json");
        let claude_original = "{\"keep\":true}\n";
        std::fs::write(&claude, claude_original).unwrap();
        sync_mcp_to_claude_at(&claude, &registry, &BTreeSet::new()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".claude.json.bak")).unwrap(),
            claude_original
        );
        let project = dir.path().join(".mcp.json");
        let project_original = "{\"mcpServers\":{}}\n";
        std::fs::write(&project, project_original).unwrap();
        write_project_mcp_value(
            &project,
            &serde_json::json!({"mcpServers": {"demo": {"command": "/bin/echo"}}}),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".mcp.json.bak")).unwrap(),
            project_original
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_atomic_text_write_preserves_the_config() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "keep = true\n").unwrap();
        let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = write_text_atomic(&path, "replaced = true\n");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep = true\n");
        assert!(std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .all(|entry| !entry.file_name().to_string_lossy().contains(".tmp")));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_atomic_json_write_preserves_the_config() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{\"keep\":true}\n").unwrap();
        let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = write_json_mode_0600(&path, &serde_json::json!({"replaced": true}));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"keep\":true}\n");
        assert!(std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .all(|entry| !entry.file_name().to_string_lossy().contains(".tmp")));
    }

    #[test]
    fn claude_state_path_follows_the_config_directory() {
        assert_eq!(
            claude_state_path(Some("/tmp/probe/.claude")),
            PathBuf::from("/tmp/probe/.claude/.claude.json")
        );
        assert_eq!(
            claude_state_path(Some("   ")),
            dirs::home_dir().unwrap().join(".claude.json")
        );
        assert_eq!(
            claude_state_path(None),
            dirs::home_dir().unwrap().join(".claude.json")
        );
    }

    #[test]
    fn claude_workspace_trust_is_added_preserved_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(".claude.json");
        let cwd = dir.path().join("worktrees/project/run");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            &config,
            r#"{"theme":"dark","projects":{"keep":{"hasTrustDialogAccepted":false}}}"#,
        )
        .unwrap();

        assert!(trust_claude_workspace_at(&config, &cwd).unwrap());
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        let key = claude_trust_key(&cwd);
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["projects"]["keep"]["hasTrustDialogAccepted"], false);
        assert_eq!(value["projects"][&key]["hasTrustDialogAccepted"], true);
        assert!(!trust_claude_workspace_at(&config, &cwd).unwrap());
    }

    #[test]
    fn claude_workspace_trust_refuses_a_malformed_config() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(".claude.json");
        let cwd = dir.path().join("worktrees/project/run");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(&config, "{not json").unwrap();

        assert!(trust_claude_workspace_at(&config, &cwd).is_err());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "{not json");
    }

    #[test]
    fn mcp_sync_opencode_writes_a_command_array_and_remote_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        std::fs::write(
            &path,
            r#"{"mcp":{"keep":{"type":"local","command":["keep"]},"stale":{"type":"local","command":["stale"]},"timeout":{"startup":5000},"servers":{"nested":{"type":"local","command":["nested"]}}}}"#,
        )
        .unwrap();
        let mut registry = BatonMcpRegistry::default();
        let mut local = server("/bin/echo");
        local.args.push("--flag".to_string());
        local.env.insert("TOKEN".to_string(), "value".to_string());
        registry.servers.insert("local".to_string(), local);
        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer x".to_string());
        registry.servers.insert("remote".to_string(), remote);
        registry.servers.insert(
            "timeout".to_string(),
            McpServerConfig::remote("https://example.com/t"),
        );

        let preserve = BTreeSet::from(["keep".to_string(), "nested".to_string()]);
        sync_mcp_to_opencode_at(&path, &registry, &preserve).unwrap();
        let config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            config["mcp"]["servers"]["local"]["command"],
            serde_json::json!(["/bin/echo", "--flag"])
        );
        assert_eq!(
            config["mcp"]["servers"]["local"]["environment"]["TOKEN"],
            "value"
        );
        assert!(config["mcp"]["servers"]["local"].get("args").is_none());
        assert!(config["mcp"]["servers"]["local"].get("env").is_none());
        assert_eq!(config["mcp"]["servers"]["remote"]["type"], "remote");
        assert_eq!(
            config["mcp"]["servers"]["remote"]["url"],
            "https://example.com/mcp"
        );
        assert_eq!(
            config["mcp"]["servers"]["remote"]["headers"]["Authorization"],
            "Bearer x"
        );
        assert_eq!(config["mcp"]["keep"]["command"][0], "keep");
        assert_eq!(config["mcp"]["servers"]["nested"]["command"][0], "nested");
        assert_eq!(
            config["mcp"]["servers"]["timeout"]["url"],
            "https://example.com/t"
        );
        assert!(config["mcp"].get("stale").is_none());
        assert_eq!(config["mcp"]["timeout"]["startup"], 5000);
    }

    #[test]
    fn mcp_registry_defaults_omitted_fields_and_round_trips_enabled() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            mcp_registry_path(home.path()),
            r#"{"alpha":{"command":"npx"},"beta":{"command":"run","enabled":false}}"#,
        )
        .unwrap();
        let registry = load_mcp_registry(home.path()).unwrap();
        assert!(registry.servers["alpha"].enabled);
        assert!(registry.servers["alpha"].args.is_empty());
        assert!(registry.servers["alpha"].env.is_empty());
        assert!(!registry.servers["beta"].enabled);
        save_mcp_registry(home.path(), &registry).unwrap();
        let saved = std::fs::read_to_string(mcp_registry_path(home.path())).unwrap();
        assert!(saved.contains("\"enabled\": false"), "{saved}");
    }

    #[test]
    fn mcp_registry_refuses_malformed_json_instead_of_loading_an_empty_registry() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(mcp_registry_path(home.path()), "{not json").unwrap();
        let error = load_mcp_registry(home.path()).unwrap_err().to_string();
        assert!(error.contains("not a valid MCP registry"), "{error}");
    }

    #[test]
    fn project_mcp_file_lists_servers_and_ignores_extra_fields() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".mcp.json"),
            r#"{"mcpServers":{"local":{"command":"npx","args":["-y","x"]},"remote":{"type":"http","url":"https://example.test/mcp","headers":{"X-Test":"1"}}}}"#,
        )
        .unwrap();
        let servers = load_project_mcp_servers(dir.path()).unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers["local"].command, "npx");
        assert_eq!(servers["local"].args, vec!["-y", "x"]);
        assert_eq!(
            servers["remote"].url.as_deref(),
            Some("https://example.test/mcp")
        );
        assert!(servers["local"].enabled);
    }

    #[test]
    fn adding_a_project_server_preserves_other_keys_and_existing_servers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".mcp.json"),
            r#"{"mcpServers":{"keep":{"command":"keep"}},"other":{"x":1}}"#,
        )
        .unwrap();
        let path =
            add_project_mcp_server(dir.path(), "new", &McpServerConfig::stdio("npx")).unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(value["mcpServers"]["keep"]["command"], "keep");
        assert_eq!(value["mcpServers"]["new"]["command"], "npx");
        assert_eq!(value["other"]["x"], 1);
    }

    #[test]
    fn removing_a_project_server_preserves_other_keys_and_servers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".mcp.json"),
            r#"{"mcpServers":{"keep":{"command":"keep"},"drop":{"command":"drop"}},"other":{"x":1}}"#,
        )
        .unwrap();
        let path = remove_project_mcp_server(dir.path(), "drop").unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(value["mcpServers"].get("drop").is_none());
        assert_eq!(value["mcpServers"]["keep"]["command"], "keep");
        assert_eq!(value["other"]["x"], 1);
        let error = remove_project_mcp_server(dir.path(), "missing")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no project MCP server named missing"),
            "{error}"
        );
    }

    #[test]
    fn adding_a_project_server_refuses_a_non_object_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".mcp.json"), "[]").unwrap();
        let error = add_project_mcp_server(dir.path(), "new", &McpServerConfig::stdio("npx"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(".mcp.json"), "{error}");
    }

    #[test]
    fn a_missing_project_mcp_file_is_empty_and_a_malformed_one_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_project_mcp_servers(dir.path()).unwrap().is_empty());
        std::fs::write(dir.path().join(".mcp.json"), "{not json").unwrap();
        let error = load_project_mcp_servers(dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains(".mcp.json"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn mcp_registry_is_saved_with_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry.servers.insert("alpha".to_string(), server("npx"));
        save_mcp_registry(home.path(), &registry).unwrap();
        let mode = std::fs::metadata(mcp_registry_path(home.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    fn skill(root: &Path, name: &str, file: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(file), "---\nname: test\n---\n").unwrap();
    }

    fn skill_with_description(root: &Path, name: &str, description: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n"),
        )
        .unwrap();
        path
    }

    fn write_json_file(path: &Path, value: Value) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    }

    fn linked_worktree_fixture(main: &Path, worktree: &Path, name: &str) -> PathBuf {
        let git_directory = main.join(".git").join("worktrees").join(name);
        std::fs::create_dir_all(&git_directory).unwrap();
        std::fs::create_dir_all(worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_directory.display()),
        )
        .unwrap();
        std::fs::write(git_directory.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            git_directory.join("gitdir"),
            worktree.join(".git").display().to_string(),
        )
        .unwrap();
        git_directory
    }

    fn scan_roots_without_plugins(claude: &Path, codex: &Path) -> Vec<DiscoveredSkill> {
        let settings = tempfile::tempdir().unwrap();
        scan_skill_roots_with_settings(claude, codex, settings.path(), None)
    }

    fn scan_project_without_plugins(
        cwd: &Path,
        claude: &Path,
        codex: &Path,
    ) -> Vec<DiscoveredSkill> {
        let settings = tempfile::tempdir().unwrap();
        scan_skills_with_settings(cwd, claude, codex, settings.path())
    }

    #[test]
    fn skill_descriptions_come_from_frontmatter() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let path = claude.path().join("described");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\nname: described\ndescription: \"Summarize a change quickly\"\n---\nbody\n",
        )
        .unwrap();
        let path = claude.path().join("plain");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), "---\nname: plain\n---\n").unwrap();
        let path = claude.path().join("no-frontmatter");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), "body only\n").unwrap();

        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        let described = skills
            .iter()
            .find(|skill| skill.name == "described")
            .unwrap();
        assert_eq!(
            described.description.as_deref(),
            Some("Summarize a change quickly")
        );
        assert!(skills
            .iter()
            .find(|skill| skill.name == "plain")
            .unwrap()
            .description
            .is_none());
        assert_eq!(
            skills
                .iter()
                .find(|skill| skill.name == "no-frontmatter")
                .unwrap()
                .description
                .as_deref(),
            Some("body only")
        );
    }

    #[test]
    fn skill_description_falls_back_to_the_first_paragraph_outside_a_fence() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let heading = claude.path().join("heading");
        std::fs::create_dir_all(&heading).unwrap();
        std::fs::write(
            heading.join("SKILL.md"),
            "# Heading\n\nFirst paragraph\nwins.\n\n```sh\nnot this\n```\n\nSecond paragraph.\n",
        )
        .unwrap();
        let fenced_first = claude.path().join("fenced-first");
        std::fs::create_dir_all(&fenced_first).unwrap();
        std::fs::write(
            fenced_first.join("SKILL.md"),
            "```sh\nnot this\n```\n\nAfter the fence.\n",
        )
        .unwrap();
        let frontmatter_no_description = claude.path().join("frontmatter-no-description");
        std::fs::create_dir_all(&frontmatter_no_description).unwrap();
        std::fs::write(
            frontmatter_no_description.join("SKILL.md"),
            "---\nname: described-elsewhere\n---\n\nBody paragraph.\n",
        )
        .unwrap();

        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        for (name, expected) in [
            ("heading", "First paragraph wins."),
            ("fenced-first", "After the fence."),
            ("frontmatter-no-description", "Body paragraph."),
        ] {
            let skill = skills.iter().find(|skill| skill.name == name).unwrap();
            assert_eq!(skill.description.as_deref(), Some(expected), "{name}");
        }
    }

    #[test]
    fn skill_description_reads_a_next_line_scalar_but_not_a_sequence() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let scalar = claude.path().join("cli-flags");
        std::fs::create_dir_all(&scalar).unwrap();
        std::fs::write(
            scalar.join("SKILL.md"),
            "---\nname: cli-flags\ndescription:\n  --strict mode validates\n  schemas.\n---\nbody\n",
        )
        .unwrap();
        let sequence = claude.path().join("listed");
        std::fs::create_dir_all(&sequence).unwrap();
        std::fs::write(
            sequence.join("SKILL.md"),
            "---\nname: listed\ndescription:\n  - item\n---\n",
        )
        .unwrap();

        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        let skill = skills
            .iter()
            .find(|skill| skill.name == "cli-flags")
            .unwrap();
        assert_eq!(
            skill.description.as_deref(),
            Some("--strict mode validates schemas.")
        );
        assert!(skills
            .iter()
            .find(|skill| skill.name == "listed")
            .unwrap()
            .description
            .is_none());
    }

    #[test]
    fn read_only_roots_join_the_scan_last() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let opencode = tempfile::tempdir().unwrap();
        let muse = tempfile::tempdir().unwrap();
        let settings = tempfile::tempdir().unwrap();
        skill(claude.path(), "shared", "SKILL.md");
        skill(opencode.path(), "shared", "SKILL.md");
        skill(opencode.path(), "oc-only", "SKILL.md");
        skill(muse.path(), "muse-only", "SKILL.md");
        let extras = vec![
            (opencode.path().to_path_buf(), "opencode"),
            (muse.path().to_path_buf(), "muse"),
        ];

        let skills = scan_skill_roots_with_extras(
            claude.path(),
            codex.path(),
            &extras,
            settings.path(),
            None,
        );

        assert!(skills
            .iter()
            .any(|skill| skill.name == "oc-only" && skill.source == "opencode"));
        assert!(skills
            .iter()
            .any(|skill| skill.name == "muse-only" && skill.source == "muse"));
        assert_eq!(
            skills
                .iter()
                .find(|skill| skill.name == "shared")
                .map(|skill| skill.source.as_str()),
            Some("claude"),
            "a read-only root never shadows an existing source"
        );
    }

    #[test]
    fn a_project_opencode_skill_is_a_project_skill() {
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(
            &cwd.path().join(".opencode").join("skills"),
            "oc-project",
            "SKILL.md",
        );

        let skills = scan_skills_with(cwd.path(), claude.path(), codex.path(), &[]);

        let found = skills
            .iter()
            .find(|skill| skill.name == "oc-project")
            .expect("the project OpenCode skill is discovered");
        assert_eq!(found.source, "opencode");
        assert!(is_project_skill(cwd.path(), &found.path));
    }

    #[test]
    fn the_antigravity_profile_skills_join_the_scan() {
        let baton_home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let roots = antigravity_profile_skill_roots(baton_home.path());
        skill(&roots[0], "profile-skill", "SKILL.md");
        skill(&roots[1], "cli-skill", "SKILL.md");

        let skills = scan_skills_in_at(cwd.path(), baton_home.path());

        for name in ["profile-skill", "cli-skill"] {
            let found = skills.iter().find(|skill| skill.name == name);
            assert!(found.is_some(), "{name} missing from {skills:?}");
            assert_eq!(found.unwrap().source, "antigravity-profile");
        }
    }

    #[test]
    fn read_only_skill_root_maps_the_harness_homes() {
        for (source, suffix) in [
            ("cursor", ".cursor/skills"),
            ("grok", ".grok/skills"),
            ("kiro", ".kiro/skills"),
            ("antigravity", ".gemini/config/skills"),
            ("gemini", ".gemini/skills"),
            ("droid", ".factory/skills"),
            ("pi", ".pi/agent/skills"),
            ("copilot", ".copilot/skills"),
            ("continue", ".continue/skills"),
            ("trae", ".trae-cn/skills"),
            ("augment", ".augment/skills"),
            ("zcode", ".zcode/skills"),
            ("codebuddy", ".codebuddy/skills"),
            ("qoder", ".qoder/skills"),
            ("omp", ".omp/agent/skills"),
            ("prime", ".prime/agent/skills"),
            ("qwen", ".qwen/skills"),
            ("agents", ".agents/skills"),
        ] {
            let root = read_only_skill_root(source).expect("known source");
            assert!(root.ends_with(suffix), "{source}: {}", root.display());
        }
        assert_eq!(
            read_only_skill_root("cursor"),
            Some(crate::paths::cursor_global_home().join("skills")),
            "the Cursor root follows CURSOR_HOME"
        );
        assert_eq!(
            read_only_skill_root("grok"),
            Some(crate::paths::grok_global_home().join("skills")),
            "the Grok root follows GROK_HOME"
        );
        assert_eq!(
            read_only_skill_root("antigravity"),
            Some(
                crate::paths::gemini_global_home()
                    .join("config")
                    .join("skills")
            ),
            "the Antigravity root follows GEMINI_HOME"
        );
        assert_eq!(
            read_only_skill_root("gemini"),
            Some(crate::paths::gemini_global_home().join("skills")),
            "the Gemini root follows GEMINI_HOME"
        );
        assert_eq!(
            read_only_skill_root("openclaude"),
            Some(crate::paths::openclaude_config_dir().join("skills"))
        );
        assert_eq!(
            read_only_skill_root("hermes"),
            Some(crate::paths::hermes_home().join("skills"))
        );
        assert_eq!(
            read_only_skill_root("dsh"),
            Some(crate::paths::dsh_home().join("skills"))
        );
        assert_eq!(
            read_only_skill_root("qwen"),
            Some(crate::paths::qwen_code_skills_dir()),
            "the Qwen root follows its own overrides"
        );
        assert_eq!(
            read_only_skill_root("agents"),
            Some(crate::paths::user_home().join(".agents").join("skills")),
            "the shared global root also resolves for publish"
        );
        let sources: Vec<&str> = read_only_skill_roots()
            .into_iter()
            .map(|(_, source)| source)
            .collect();
        for source in [
            "continue",
            "trae",
            "augment",
            "zcode",
            "codebuddy",
            "openclaude",
            "qoder",
            "omp",
            "prime",
            "hermes",
            "dsh",
            "qwen",
            "agents",
        ] {
            assert!(sources.contains(&source), "{source} missing from the scan");
        }
        assert!(read_only_skill_root("unknown-agent").is_none());
    }

    #[test]
    fn global_skill_sources_cover_every_resolved_root_once() {
        let sources: Vec<&str> = global_skill_sources().collect();
        for expected in ["claude", "codex", "opencode", "qwen", "agents"] {
            assert!(sources.contains(&expected), "{expected} missing");
        }
        let mut unique = sources.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), sources.len(), "a source repeats: {sources:?}");
        assert_eq!(
            sources.len(),
            25,
            "Claude and Codex plus 23 read-only roots"
        );
    }

    #[test]
    fn long_tail_skill_roots_honor_their_home_overrides() {
        let root = tempfile::tempdir().unwrap();
        let previous = [
            (
                "OPENCLAUDE_CONFIG_DIR",
                std::env::var_os("OPENCLAUDE_CONFIG_DIR"),
            ),
            ("HERMES_HOME", std::env::var_os("HERMES_HOME")),
            ("DSH_HOME", std::env::var_os("DSH_HOME")),
        ];
        for (name, _) in &previous {
            std::env::set_var(name, root.path());
        }
        let roots = [
            read_only_skill_root("openclaude").expect("openclaude root"),
            read_only_skill_root("hermes").expect("hermes root"),
            read_only_skill_root("dsh").expect("dsh root"),
        ];
        for (name, value) in previous {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        for path in roots {
            assert_eq!(path, root.path().join("skills"));
        }
    }

    #[test]
    fn project_harness_skill_folders_are_project_skills() {
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(
            &cwd.path().join(".cursor").join("skills"),
            "cursor-project",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".github").join("skills"),
            "copilot-project",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".continue").join("skills"),
            "continue-project",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".omp").join("skills"),
            "omp-project",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".prime").join("agent").join("skills"),
            "prime-project",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".dsh").join("skills"),
            "dsh-project",
            "SKILL.md",
        );

        let skills = scan_skills_with(cwd.path(), claude.path(), codex.path(), &[]);

        for (name, source) in [
            ("cursor-project", "cursor"),
            ("copilot-project", "copilot"),
            ("continue-project", "continue"),
            ("omp-project", "omp"),
            ("prime-project", "prime"),
            ("dsh-project", "dsh"),
        ] {
            let found = skills
                .iter()
                .find(|skill| skill.name == name)
                .unwrap_or_else(|| panic!("{name} is discovered"));
            assert_eq!(found.source, source);
            assert!(is_project_skill(cwd.path(), &found.path));
        }
    }

    #[test]
    fn skill_description_reads_a_folded_or_literal_block() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let folded = claude.path().join("folded");
        std::fs::create_dir_all(&folded).unwrap();
        std::fs::write(
            folded.join("SKILL.md"),
            "---\ndescription: >\n  Summarize a change\n  quickly\n---\nbody\n",
        )
        .unwrap();
        let literal = claude.path().join("literal");
        std::fs::create_dir_all(&literal).unwrap();
        std::fs::write(
            literal.join("SKILL.md"),
            "---\ndescription: |\n  Summarize a change\n  quickly\n---\nbody\n",
        )
        .unwrap();
        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        for name in ["folded", "literal"] {
            let skill = skills.iter().find(|skill| skill.name == name).unwrap();
            assert_eq!(
                skill.description.as_deref(),
                Some("Summarize a change quickly"),
                "{name}"
            );
        }
    }

    #[test]
    fn skill_description_strips_an_inline_comment() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let path = claude.path().join("commented");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\ndescription: Summarize a change quickly # keep it short\n---\nbody\n",
        )
        .unwrap();
        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        let commented = skills
            .iter()
            .find(|skill| skill.name == "commented")
            .unwrap();
        assert_eq!(
            commented.description.as_deref(),
            Some("Summarize a change quickly")
        );
    }

    #[test]
    fn skill_description_is_capped_and_reads_the_lowercase_file() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let path = claude.path().join("long");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("skill.md"),
            format!("---\ndescription: {}\n---\n", "x".repeat(200)),
        )
        .unwrap();
        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        let description = skills[0].description.as_ref().unwrap();
        assert_eq!(description.chars().count(), 160);
    }

    #[test]
    fn skill_roots_scan_flat_and_container_directories() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "flat", "SKILL.md");
        skill(claude.path(), "lower", "skill.md");
        skill(&claude.path().join(".system"), "nested", "SKILL.md");
        std::fs::create_dir_all(claude.path().join("empty")).unwrap();
        std::fs::create_dir_all(claude.path().join("container").join("deep")).unwrap();
        std::fs::write(
            claude
                .path()
                .join("container")
                .join("deep")
                .join("SKILL.md"),
            "---\nname: deep\n---\n",
        )
        .unwrap();

        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        let names = skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.source.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![
                ("deep", "claude"),
                ("flat", "claude"),
                ("lower", "claude"),
                ("nested", "claude"),
            ]
        );
    }

    #[test]
    fn project_skills_shadow_global_skills_and_keep_their_harness() {
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(
            &cwd.path().join(".claude").join("skills"),
            "shared",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".codex").join("skills"),
            "codex-project",
            "SKILL.md",
        );
        skill(claude.path(), "shared", "SKILL.md");
        skill(claude.path(), "global-only", "SKILL.md");

        let skills = scan_project_without_plugins(cwd.path(), claude.path(), codex.path());
        let names = skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.source.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![
                ("codex-project", "codex"),
                ("global-only", "claude"),
                ("shared", "claude"),
            ]
        );
        let shared = skills.iter().find(|skill| skill.name == "shared").unwrap();
        assert!(
            shared.path.starts_with(cwd.path()),
            "the project skill must win: {:?}",
            shared.path
        );
    }

    #[test]
    fn a_project_codex_skill_is_listed_when_no_claude_skill_exists() {
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(
            &cwd.path().join(".codex").join("skills"),
            "project",
            "SKILL.md",
        );

        let skills = scan_project_without_plugins(cwd.path(), claude.path(), codex.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "project");
        assert_eq!(skills[0].source, "codex");
    }

    #[test]
    fn global_source_scan_keeps_the_exact_harness_copy() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "shared", "SKILL.md");
        skill(codex.path(), "shared", "SKILL.md");
        assert_eq!(scan_skill_root(claude.path(), "claude").len(), 1);
        assert_eq!(scan_skill_root(codex.path(), "codex").len(), 1);
    }

    #[test]
    fn project_skill_detection_uses_the_project_roots() {
        let cwd = tempfile::tempdir().unwrap();
        assert!(is_project_skill(
            cwd.path(),
            &cwd.path().join(".claude").join("skills").join("demo")
        ));
        assert!(is_project_skill(
            cwd.path(),
            &cwd.path().join(".codex").join("skills").join("demo")
        ));
        assert!(!is_project_skill(
            cwd.path(),
            &cwd.path().join("other").join("demo")
        ));
    }

    #[test]
    fn internal_install_directories_are_hidden() {
        let root = tempfile::tempdir().unwrap();
        skill(root.path(), "demo", "SKILL.md");
        skill(root.path(), ".baton-staging-test", "SKILL.md");
        skill(root.path(), ".baton-backup-test", "SKILL.md");
        skill(root.path(), ".baton-trash-test", "SKILL.md");
        let names = scan_skill_root(root.path(), "claude")
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["demo"]);
    }

    #[test]
    fn claude_skills_win_duplicate_names_and_codex_adds_the_rest() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "shared", "SKILL.md");
        skill(codex.path(), "shared", "SKILL.md");
        skill(codex.path(), "codex-only", "SKILL.md");
        skill(&codex.path().join(".system"), "built-in", "SKILL.md");

        let skills = scan_roots_without_plugins(claude.path(), codex.path());
        let names = skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.source.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![
                ("built-in", "codex"),
                ("codex-only", "codex"),
                ("shared", "claude"),
            ]
        );
    }

    #[test]
    fn directory_marketplace_plugin_uses_the_live_folder() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let marketplace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();

        let live_plugin = marketplace.path().join("plugins").join("demo");
        let live_shared =
            skill_with_description(&live_plugin.join("skills"), "shared", "live copy");
        skill_with_description(&live_plugin.join("skills"), "live-only", "live only");
        let cached_plugin = cache.path().join("demo");
        skill_with_description(&cached_plugin.join("skills"), "shared", "stale copy");
        skill_with_description(&cached_plugin.join("skills"), "stale-only", "stale only");

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": cached_plugin.to_str().unwrap()
                    }]
                }
            }),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("known_marketplaces.json"),
            serde_json::json!({
                "market": {
                    "source": {"source": "directory"},
                    "installLocation": marketplace.path().to_str().unwrap()
                }
            }),
        );
        write_json_file(
            &marketplace
                .path()
                .join(".claude-plugin")
                .join("marketplace.json"),
            serde_json::json!({
                "plugins": [{"name": "demo", "source": "./plugins/demo"}]
            }),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["live-only", "shared"]);
        let shared = skills.iter().find(|skill| skill.name == "shared").unwrap();
        assert_eq!(shared.path, live_shared);
        assert_eq!(shared.description.as_deref(), Some("live copy"));
        assert_eq!(shared.source, "claude");
    }

    #[test]
    fn marketplace_source_that_escapes_the_install_root_falls_back_to_the_install() {
        let root = tempfile::tempdir().unwrap();
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let marketplace = root.path().join("marketplace");
        let escape = root.path().join("escape");
        let cached_plugin = root.path().join("cache").join("demo");

        skill_with_description(&escape.join("skills"), "escaped", "escaped copy");
        let cached_skill =
            skill_with_description(&cached_plugin.join("skills"), "installed", "installed copy");

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": cached_plugin.to_str().unwrap()
                    }]
                }
            }),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("known_marketplaces.json"),
            serde_json::json!({
                "market": {
                    "source": {"source": "directory"},
                    "installLocation": marketplace.to_str().unwrap()
                }
            }),
        );
        write_json_file(
            &marketplace.join(".claude-plugin").join("marketplace.json"),
            serde_json::json!({
                "plugins": [{"name": "demo", "source": "../escape"}]
            }),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "installed");
        assert_eq!(skills[0].path, cached_skill);
    }

    #[test]
    fn a_disabled_plugin_is_hidden() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        skill_with_description(&plugin.path().join("skills"), "hidden", "hidden copy");

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": false}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert!(skills.is_empty());
    }

    #[test]
    fn a_plugin_without_a_marketplace_record_lists_its_installed_skills() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        let installed_skill =
            skill_with_description(&plugin.path().join("skills"), "installed", "installed copy");

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@missing": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@missing": [{
                        "scope": "user",
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "installed");
        assert_eq!(skills[0].path, installed_skill);
    }

    #[test]
    fn a_project_plugin_record_is_only_listed_for_the_matching_workspace() {
        let settings = tempfile::tempdir().unwrap();
        let cwd_root = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize(cwd_root.path()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        let installed_skill = skill_with_description(
            &plugin.path().join("skills"),
            "project-plugin",
            "project copy",
        );

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "project",
                        "projectPath": cwd.to_str().unwrap(),
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );

        let matching =
            scan_skills_with_settings(&cwd, claude.path(), codex.path(), settings.path());
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].name, "project-plugin");
        assert_eq!(matching[0].path, installed_skill);

        let other_skills =
            scan_skills_with_settings(other.path(), claude.path(), codex.path(), settings.path());
        assert!(other_skills.is_empty());

        let global =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert!(global.is_empty());
    }

    #[test]
    fn a_project_plugin_record_matches_a_linked_worktree() {
        let root = tempfile::tempdir().unwrap();
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let worktree = root.path().join("worktree");
        linked_worktree_fixture(&main, &worktree, "fixture");
        let nested = worktree.join("packages").join("app");
        std::fs::create_dir_all(&nested).unwrap();
        let separate = root.path().join("separate");
        std::fs::create_dir_all(separate.join(".git")).unwrap();
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();

        let project_plugin = root.path().join("plugin-project");
        let user_plugin = root.path().join("plugin-user");
        let managed_plugin = root.path().join("plugin-managed");
        let project_skill = skill_with_description(
            &project_plugin.join("skills"),
            "project-copy",
            "project copy",
        );
        skill_with_description(&user_plugin.join("skills"), "user-copy", "user copy");
        skill_with_description(
            &managed_plugin.join("skills"),
            "managed-copy",
            "managed copy",
        );
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [
                        {
                            "scope": "project",
                            "projectPath": main.to_str().unwrap(),
                            "installPath": project_plugin.to_str().unwrap()
                        },
                        {"scope": "user", "installPath": user_plugin.to_str().unwrap()},
                        {"scope": "managed", "installPath": managed_plugin.to_str().unwrap()}
                    ]
                }
            }),
        );

        let skills =
            scan_skills_with_settings(&worktree, claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1, "{skills:?}");
        assert_eq!(skills[0].name, "project-copy");
        assert_eq!(skills[0].path, project_skill);

        let nested_skills =
            scan_skills_with_settings(&nested, claude.path(), codex.path(), settings.path());
        assert_eq!(nested_skills.len(), 1, "{nested_skills:?}");
        assert_eq!(nested_skills[0].path, project_skill);

        #[cfg(unix)]
        {
            let alias = root.path().join("worktree-alias");
            std::os::unix::fs::symlink(&worktree, &alias).unwrap();
            let alias_skills =
                scan_skills_with_settings(&alias, claude.path(), codex.path(), settings.path());
            assert_eq!(alias_skills.len(), 1, "{alias_skills:?}");
            assert_eq!(alias_skills[0].path, project_skill);
        }

        for cwd in [&separate, &elsewhere] {
            let fallback =
                scan_skills_with_settings(cwd, claude.path(), codex.path(), settings.path());
            assert_eq!(fallback.len(), 1, "{cwd:?}: {fallback:?}");
            assert_eq!(fallback[0].name, "user-copy");
        }
    }

    #[test]
    fn local_scope_plugin_records_follow_project_matching() {
        let root = tempfile::tempdir().unwrap();
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let worktree = root.path().join("worktree");
        linked_worktree_fixture(&main, &worktree, "fixture");
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();

        let local_plugin = root.path().join("plugin-local");
        let user_plugin = root.path().join("plugin-user");
        let invalid_plugin = root.path().join("plugin-invalid");
        let local_skill =
            skill_with_description(&local_plugin.join("skills"), "local-copy", "local copy");
        skill_with_description(&user_plugin.join("skills"), "user-copy", "user copy");
        skill_with_description(
            &invalid_plugin.join("skills"),
            "invalid-copy",
            "invalid copy",
        );
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "enabledPlugins": {"demo@market": true, "invalid@market": true}
            }),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [
                        {
                            "scope": "local",
                            "projectPath": main.to_str().unwrap(),
                            "installPath": local_plugin.to_str().unwrap()
                        },
                        {"scope": "user", "installPath": user_plugin.to_str().unwrap()}
                    ],
                    "invalid@market": [{
                        "scope": "worktree",
                        "projectPath": main.to_str().unwrap(),
                        "installPath": invalid_plugin.to_str().unwrap()
                    }]
                }
            }),
        );

        let skills =
            scan_skills_with_settings(&worktree, claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1, "{skills:?}");
        assert_eq!(skills[0].name, "local-copy");
        assert_eq!(skills[0].path, local_skill);

        let fallback =
            scan_skills_with_settings(&elsewhere, claude.path(), codex.path(), settings.path());
        assert_eq!(fallback.len(), 1, "{fallback:?}");
        assert_eq!(fallback[0].name, "user-copy");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_project_path_record_stays_lexical() {
        let root = tempfile::tempdir().unwrap();
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        let alias = root.path().join("main-alias");
        std::os::unix::fs::symlink(&main, &alias).unwrap();

        let alias_plugin = root.path().join("plugin-alias");
        let user_plugin = root.path().join("plugin-user");
        skill_with_description(&alias_plugin.join("skills"), "alias-copy", "alias copy");
        skill_with_description(&user_plugin.join("skills"), "user-copy", "user copy");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [
                        {
                            "scope": "project",
                            "projectPath": alias.to_str().unwrap(),
                            "installPath": alias_plugin.to_str().unwrap()
                        },
                        {"scope": "user", "installPath": user_plugin.to_str().unwrap()}
                    ]
                }
            }),
        );

        let skills = scan_skills_with_settings(&main, claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1, "{skills:?}");
        assert_eq!(skills[0].name, "user-copy");
    }

    #[test]
    fn plugin_repository_root_rejects_untrusted_worktree_metadata() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let good_worktree = root.path().join("good-worktree");
        let good_git_directory = linked_worktree_fixture(&main, &good_worktree, "good");
        std::fs::write(
            good_worktree.join(".git"),
            format!("gitdir: {}\r\n", good_git_directory.display()),
        )
        .unwrap();
        assert_eq!(plugin_repository_root(&good_worktree), Some(main.clone()));

        let misplaced_git_directory = main.join(".git").join("other").join("fixture");
        let misplaced_worktree = root.path().join("misplaced-worktree");
        std::fs::create_dir_all(&misplaced_git_directory).unwrap();
        std::fs::create_dir_all(&misplaced_worktree).unwrap();
        std::fs::write(
            misplaced_worktree.join(".git"),
            format!("gitdir: {}\n", misplaced_git_directory.display()),
        )
        .unwrap();
        std::fs::write(misplaced_git_directory.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            misplaced_git_directory.join("gitdir"),
            misplaced_worktree.join(".git").display().to_string(),
        )
        .unwrap();
        assert_eq!(
            plugin_repository_root(&misplaced_worktree),
            Some(misplaced_worktree.clone())
        );

        let mismatched_git_directory = main.join(".git").join("worktrees").join("mismatch");
        let mismatched_worktree = root.path().join("mismatched-worktree");
        let other_worktree = root.path().join("other-worktree");
        std::fs::create_dir_all(&mismatched_git_directory).unwrap();
        std::fs::create_dir_all(&mismatched_worktree).unwrap();
        std::fs::create_dir_all(&other_worktree).unwrap();
        std::fs::write(other_worktree.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(
            mismatched_worktree.join(".git"),
            format!("gitdir: {}\n", mismatched_git_directory.display()),
        )
        .unwrap();
        std::fs::write(mismatched_git_directory.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            mismatched_git_directory.join("gitdir"),
            other_worktree.join(".git").display().to_string(),
        )
        .unwrap();
        assert_eq!(
            plugin_repository_root(&mismatched_worktree),
            Some(mismatched_worktree.clone())
        );

        let missing_backlink_directory = main.join(".git").join("worktrees").join("missing");
        let missing_backlink_worktree = root.path().join("missing-backlink-worktree");
        std::fs::create_dir_all(&missing_backlink_directory).unwrap();
        std::fs::create_dir_all(&missing_backlink_worktree).unwrap();
        std::fs::write(
            missing_backlink_worktree.join(".git"),
            format!("gitdir: {}\n", missing_backlink_directory.display()),
        )
        .unwrap();
        std::fs::write(missing_backlink_directory.join("commondir"), "../..\n").unwrap();
        assert_eq!(
            plugin_repository_root(&missing_backlink_worktree),
            Some(missing_backlink_worktree.clone())
        );

        let bare_container = root.path().join("bare-container");
        std::fs::create_dir_all(bare_container.join(".bare")).unwrap();
        std::fs::write(bare_container.join(".git"), "gitdir: ./.bare\n").unwrap();
        assert_eq!(
            plugin_repository_root(&bare_container),
            Some(bare_container.clone())
        );

        let common_directory = root.path().join("common-directory");
        let custom_git_directory = common_directory.join("worktrees").join("fixture");
        let custom_worktree = root.path().join("custom-worktree");
        std::fs::create_dir_all(&custom_git_directory).unwrap();
        std::fs::create_dir_all(&custom_worktree).unwrap();
        std::fs::write(
            custom_worktree.join(".git"),
            "gitdir: ../common-directory/worktrees/fixture\n",
        )
        .unwrap();
        std::fs::write(custom_git_directory.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            custom_git_directory.join("gitdir"),
            custom_worktree.join(".git").display().to_string(),
        )
        .unwrap();
        assert_eq!(
            plugin_repository_root(&custom_worktree),
            Some(common_directory)
        );
    }

    #[test]
    fn relative_plugin_install_paths_resolve_against_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let cwd = root.path().join("workspace");
        let plugin = cwd.join("plugins").join("demo");
        let installed_skill =
            skill_with_description(&plugin.join("skills"), "relative-copy", "relative copy");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": "plugins/demo"
                    }]
                }
            }),
        );

        let skills = scan_skills_with_settings(&cwd, claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1, "{skills:?}");
        assert_eq!(skills[0].name, "relative-copy");
        assert_eq!(skills[0].path, installed_skill);
    }

    #[test]
    fn the_mcp_registry_lock_serializes_an_edit_with_adoption() {
        let guard = lock_mcp_registry();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _guard = lock_mcp_registry();
            sender.send(()).unwrap();
        });
        assert!(
            receiver
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err(),
            "the second load-modify-save waits for the first"
        );
        drop(guard);
        receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the lock releases after the first edit");
        worker.join().unwrap();
    }

    #[test]
    fn harness_mcp_sources_follow_the_resolved_harness_homes() {
        let sources = HarnessMcpSources::from_environment();
        assert_eq!(sources.claude_state, claude_global_state_path());
        assert_eq!(
            sources.codex_config,
            crate::paths::codex_global_home().join("config.toml")
        );
        assert_eq!(
            sources.antigravity_mcp,
            crate::paths::gemini_global_home().join("config/mcp_config.json")
        );
        assert_eq!(
            sources.gemini_settings,
            crate::paths::gemini_global_home().join("settings.json")
        );
        assert_eq!(sources.opencode_config, opencode_config_path());
        assert_eq!(
            sources.cursor_mcp,
            crate::paths::cursor_global_home().join("mcp.json")
        );
        assert_eq!(
            sources.grok_config,
            crate::paths::grok_global_home().join("config.toml")
        );
    }

    #[test]
    fn adopting_mcp_servers_reads_every_local_harness_shape() {
        let root = tempfile::tempdir().unwrap();
        let baton = root.path().join(".baton");
        for dir in [
            ".codex",
            ".gemini/config",
            ".config/opencode",
            ".cursor",
            ".grok",
        ] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        std::fs::write(
            root.path().join(".codex/config.toml"),
            r#"
[mcp_servers.codex-stdio]
command = "codex-mcp"
args = ["--serve"]
env = { TOKEN = "codex-secret" }

[mcp_servers.codex-remote]
url = "https://codex.example/mcp"
bearer_token_env_var = "CODEX_TOKEN"
env_http_headers = { "X-Key" = "CODEX_KEY" }

[mcp_servers.codex-off]
command = "sleep"
enabled = false
"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".claude.json"),
            r#"{"mcpServers":{"claude-one":{"command":"claude-mcp","args":["--x"],"env":{"TOKEN":"claude-secret"}}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".gemini/config/mcp_config.json"),
            r#"{"mcpServers":{"antigravity-one":{"command":"agy-mcp"}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".gemini/settings.json"),
            r#"{"mcpServers":{"gemini-one":{"type":"http","url":"https://gemini.example/mcp"}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".cursor/mcp.json"),
            r#"{"mcpServers":{"cursor-one":{"command":"cursor-mcp"}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".config/opencode/opencode.json"),
            r#"{"mcp":{"opencode-local":{"type":"local","command":["oc","--serve"],"environment":{"A":"B"}},"opencode-remote":{"type":"remote","url":"https://opencode.example/mcp"}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".grok/config.toml"),
            r#"
[mcp_servers.grok-local]
command = "grok-mcp"
args = ["--serve"]
env = { TOKEN = "grok-secret" }

[mcp_servers.grok-remote]
url = "https://grok.example/mcp"
headers = { "X-Key" = "grok-header" }
"#,
        )
        .unwrap();

        let report =
            adopt_harness_mcp_servers_at(&baton, &HarnessMcpSources::from_baton_home(&baton))
                .unwrap();
        assert_eq!(report.adopted.len(), 11, "{report:?}");
        let registry = load_mcp_registry(&baton).unwrap();
        assert_eq!(registry.servers["codex-stdio"].command, "codex-mcp");
        assert_eq!(registry.servers["codex-stdio"].args, vec!["--serve"]);
        assert_eq!(registry.servers["codex-stdio"].env["TOKEN"], "codex-secret");
        assert_eq!(
            registry.servers["codex-remote"].headers["Authorization"],
            "Bearer ${CODEX_TOKEN}"
        );
        assert_eq!(
            registry.servers["codex-remote"].headers["X-Key"],
            "${CODEX_KEY}"
        );
        assert!(!registry.servers["codex-off"].enabled);
        assert_eq!(registry.servers["claude-one"].command, "claude-mcp");
        assert_eq!(registry.servers["claude-one"].env["TOKEN"], "claude-secret");
        assert_eq!(registry.servers["antigravity-one"].command, "agy-mcp");
        assert_eq!(
            registry.servers["gemini-one"].url.as_deref(),
            Some("https://gemini.example/mcp")
        );
        assert_eq!(registry.servers["cursor-one"].command, "cursor-mcp");
        assert_eq!(registry.servers["opencode-local"].command, "oc");
        assert_eq!(registry.servers["opencode-local"].args, vec!["--serve"]);
        assert_eq!(registry.servers["opencode-local"].env["A"], "B");
        assert_eq!(
            registry.servers["opencode-remote"].url.as_deref(),
            Some("https://opencode.example/mcp")
        );
        assert_eq!(registry.servers["grok-local"].command, "grok-mcp");
        assert_eq!(registry.servers["grok-local"].args, vec!["--serve"]);
        assert_eq!(registry.servers["grok-local"].env["TOKEN"], "grok-secret");
        assert_eq!(
            registry.servers["grok-remote"].url.as_deref(),
            Some("https://grok.example/mcp")
        );
        assert_eq!(
            registry.servers["grok-remote"].headers["X-Key"],
            "grok-header"
        );
        assert_eq!(
            report.notice().as_deref(),
            Some("imported 11 MCP servers from local harnesses")
        );
    }

    #[test]
    fn an_existing_baton_server_wins_over_a_harness_copy() {
        let root = tempfile::tempdir().unwrap();
        let baton = root.path().join(".baton");
        std::fs::create_dir_all(root.path().join(".codex")).unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("shared".to_string(), McpServerConfig::stdio("baton-own"));
        save_mcp_registry(&baton, &registry).unwrap();
        std::fs::write(
            root.path().join(".codex/config.toml"),
            "[mcp_servers.shared]\ncommand = \"harness-copy\"\n[mcp_servers.fresh]\ncommand = \"new-mcp\"\n",
        )
        .unwrap();

        let report =
            adopt_harness_mcp_servers_at(&baton, &HarnessMcpSources::from_baton_home(&baton))
                .unwrap();
        assert_eq!(
            report.adopted,
            vec![("fresh".to_string(), "Codex".to_string())]
        );
        let registry = load_mcp_registry(&baton).unwrap();
        assert_eq!(registry.servers["shared"].command, "baton-own");
        assert_eq!(registry.servers["fresh"].command, "new-mcp");
    }

    #[test]
    fn an_unsafe_harness_name_is_skipped_and_the_safe_one_is_adopted() {
        let root = tempfile::tempdir().unwrap();
        let baton = root.path().join(".baton");
        std::fs::write(
            root.path().join(".claude.json"),
            r#"{"mcpServers":{"Bad Name":{"command":"x"},"good-one":{"command":"y"}}}"#,
        )
        .unwrap();

        let report =
            adopt_harness_mcp_servers_at(&baton, &HarnessMcpSources::from_baton_home(&baton))
                .unwrap();
        assert_eq!(
            report.adopted,
            vec![("good-one".to_string(), "Claude Code".to_string())]
        );
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].0, "Bad Name");
        assert!(report.skipped[0].1.contains("lowercase"));
    }

    #[test]
    fn a_second_adoption_adds_nothing_and_a_malformed_file_does_not_block_others() {
        let root = tempfile::tempdir().unwrap();
        let baton = root.path().join(".baton");
        std::fs::create_dir_all(root.path().join(".codex")).unwrap();
        std::fs::write(root.path().join(".claude.json"), "{not json").unwrap();
        std::fs::write(
            root.path().join(".codex/config.toml"),
            "[mcp_servers.codex-one]\ncommand = \"codex-mcp\"\n",
        )
        .unwrap();

        let first =
            adopt_harness_mcp_servers_at(&baton, &HarnessMcpSources::from_baton_home(&baton))
                .unwrap();
        assert_eq!(first.adopted.len(), 1);
        let second =
            adopt_harness_mcp_servers_at(&baton, &HarnessMcpSources::from_baton_home(&baton))
                .unwrap();
        assert!(second.adopted.is_empty());
        assert!(second.skipped.is_empty());
        assert!(second.notice().is_none());
    }

    #[test]
    fn skill_diagnostics_report_malformed_files_and_ignore_valid_ones() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let codex = root.path().join("codex");
        let cwd = root.path().join("project");
        let write_skill = |root: &Path, name: &str, body: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), body).unwrap();
        };
        write_skill(
            &claude,
            "valid",
            "---\nname: valid\ndescription: Fine\n---\nbody\n",
        );
        write_skill(&codex, "unclosed", "---\nname: unclosed\n");
        write_skill(
            &cwd.join(".claude").join("skills"),
            "mapped",
            "---\nname: mapped\ndescription:\n  key: value\n---\n",
        );
        write_skill(&codex, "empty", "");

        let diagnostics = skill_diagnostics_from_roots(&cwd, &claude, &codex, &[]);
        let errors: Vec<_> = diagnostics.iter().map(|item| item.error.as_str()).collect();
        assert!(errors.contains(&"unclosed frontmatter"), "{errors:?}");
        assert!(
            errors.contains(&"description has no readable scalar value"),
            "{errors:?}"
        );
        assert!(errors.contains(&"skill file is empty"), "{errors:?}");
        assert!(
            !diagnostics.iter().any(|item| item.path.contains("valid")),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn adopting_with_no_harness_files_writes_no_registry() {
        let root = tempfile::tempdir().unwrap();
        let baton = root.path().join(".baton");
        let report =
            adopt_harness_mcp_servers_at(&baton, &HarnessMcpSources::from_baton_home(&baton))
                .unwrap();
        assert!(report.adopted.is_empty());
        assert!(!mcp_registry_path(&baton).exists());
    }

    #[test]
    fn explicit_mcp_sync_reports_changes_backups_and_per_harness_errors() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join(".claude.json");
        let codex = dir.path().join("config.toml");
        let cursor = dir.path().join("cursor-mcp.json");
        let grok = dir.path().join("grok-config.toml");
        let antigravity = dir.path().join("antigravity-mcp.json");
        let opencode = dir.path().join("opencode.json");
        std::fs::write(
            &claude,
            "{\"mcpServers\":{\"old\":{\"command\":\"/bin/echo\"}}}\n",
        )
        .unwrap();
        std::fs::write(&codex, "model = \"keep\"\n").unwrap();
        std::fs::write(&cursor, "{\"theme\":\"dark\"}\n").unwrap();
        std::fs::write(&grok, "[cli]\ninstaller = \"internal\"\n").unwrap();
        std::fs::write(&antigravity, "{\"theme\":\"dark\"}\n").unwrap();
        std::fs::write(&opencode, "{\"model\":\"oc-keep\"}\n").unwrap();
        let mut registry = BatonMcpRegistry::default();
        registry
            .servers
            .insert("alpha".to_string(), server("/bin/echo"));
        let mut remote = McpServerConfig::remote("https://example.com/mcp");
        remote
            .headers
            .insert("Authorization".to_string(), "Bearer token".to_string());
        registry.servers.insert("beta".to_string(), remote);
        let targets = || {
            vec![
                ("antigravity", antigravity.clone()),
                ("claude", claude.clone()),
                ("codex", codex.clone()),
                ("cursor", cursor.clone()),
                ("grok", grok.clone()),
                ("opencode", opencode.clone()),
            ]
        };

        let outcome = sync_mcp_targets(&registry, &targets());
        assert_eq!(outcome.servers, ["alpha", "beta"]);
        assert!(outcome.skipped.is_empty());
        for row in &outcome.harnesses {
            assert_eq!(row.error, None, "{}", row.harness);
            assert!(row.changed, "{}", row.harness);
            assert_eq!(row.servers, ["alpha", "beta"]);
            let backup = row.backup.as_ref().expect("changed config keeps a backup");
            assert!(Path::new(backup).is_file(), "{backup}");
        }
        assert!(std::fs::read_to_string(&claude)
            .unwrap()
            .contains("\"alpha\""));
        assert!(std::fs::read_to_string(&codex)
            .unwrap()
            .contains("[mcp_servers.alpha]"));
        assert!(std::fs::read_to_string(&codex)
            .unwrap()
            .contains("model = \"keep\""));
        assert!(std::fs::read_to_string(&cursor)
            .unwrap()
            .contains("\"alpha\""));
        assert!(std::fs::read_to_string(&cursor)
            .unwrap()
            .contains("\"theme\": \"dark\""));
        assert!(std::fs::read_to_string(&grok)
            .unwrap()
            .contains("[mcp_servers.alpha]"));
        assert!(std::fs::read_to_string(&grok)
            .unwrap()
            .contains("installer = \"internal\""));
        assert!(std::fs::read_to_string(&antigravity)
            .unwrap()
            .contains("\"alpha\""));
        assert!(std::fs::read_to_string(&antigravity)
            .unwrap()
            .contains("\"theme\": \"dark\""));
        assert!(std::fs::read_to_string(&opencode)
            .unwrap()
            .contains("\"servers\""));

        let again = sync_mcp_targets(&registry, &targets());
        for row in &again.harnesses {
            assert!(!row.changed, "{}", row.harness);
            assert_eq!(row.backup, None, "{}", row.harness);
        }

        let not_a_file = dir.path().join("directory.toml");
        std::fs::create_dir_all(&not_a_file).unwrap();
        let mixed = sync_mcp_targets(
            &registry,
            &[("codex", not_a_file), ("claude", claude.clone())],
        );
        assert!(mixed.harnesses[0].error.is_some());
        assert_eq!(mixed.harnesses[1].error, None);
    }

    #[test]
    fn settings_skill_overrides_hide_a_global_skill() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "off-by-user", "SKILL.md");
        skill(claude.path(), "kept", "SKILL.md");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"skillOverrides": {"off-by-user": "off", "kept": "on"}}),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["kept"]);
    }

    #[test]
    fn skill_overrides_match_the_directory_name() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let path = claude.path().join("probe-alias");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\nname: probe-alias-frontmatter\n---\n",
        )
        .unwrap();
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"skillOverrides": {"probe-alias": "off"}}),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert!(skills.is_empty(), "{skills:?}");
    }

    #[test]
    fn project_settings_overrides_hide_project_and_global_claude_skills() {
        let settings = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "off-by-project", "SKILL.md");
        skill(claude.path(), "kept-global", "SKILL.md");
        skill(
            &cwd.path().join(".claude").join("skills"),
            "project-off",
            "SKILL.md",
        );
        skill(
            &cwd.path().join(".claude").join("skills"),
            "project-kept",
            "SKILL.md",
        );
        write_json_file(
            &cwd.path().join(".claude").join("settings.json"),
            serde_json::json!({
                "skillOverrides": {
                    "off-by-project": "off",
                    "project-off": "off",
                    "project-kept": "user-invocable-only",
                }
            }),
        );

        let skills =
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path());
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec!["kept-global", "project-kept"],
            "the off override hides both Claude roots"
        );
    }

    #[test]
    fn project_settings_re_enable_a_global_off_skill() {
        let settings = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "demo", "SKILL.md");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"skillOverrides": {"demo": "off"}}),
        );
        assert!(scan_skills_with_settings(
            cwd.path(),
            claude.path(),
            codex.path(),
            settings.path()
        )
        .is_empty());
        std::fs::create_dir_all(cwd.path().join(".claude")).unwrap();
        write_json_file(
            &cwd.path().join(".claude").join("settings.json"),
            serde_json::json!({"skillOverrides": {"demo": "on"}}),
        );

        let skills =
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "demo");
    }

    #[test]
    fn an_invalid_skill_override_drops_the_whole_file_map() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "kept-on", "SKILL.md");
        skill(claude.path(), "off-by-user", "SKILL.md");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "skillOverrides": {
                    "kept-on": "on",
                    "off-by-user": "off",
                    "invalid": "bogus",
                }
            }),
        );
        let invalid_string =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert_eq!(invalid_string.len(), 2, "{invalid_string:?}");

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"skillOverrides": {"off-by-user": false}}),
        );
        let invalid_bool =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert_eq!(invalid_bool.len(), 2, "{invalid_bool:?}");

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "skillOverrides": {"off-by-user": "off"},
                "enabledPlugins": false,
            }),
        );
        let invalid_plugins =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert_eq!(invalid_plugins.len(), 2, "{invalid_plugins:?}");
    }

    #[test]
    fn a_later_settings_layer_replaces_an_earlier_override() {
        let settings = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let managed = cwd.path().join("managed-settings.json");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "enabledPlugins": {"demo@market": true},
                "skillOverrides": {"deploy": "off"},
            }),
        );
        write_json_file(
            &cwd.path().join(".claude").join("settings.local.json"),
            serde_json::json!({
                "enabledPlugins": {"demo@market": "extended"},
                "skillOverrides": {"deploy": "off"},
            }),
        );

        let local = claude_skill_settings_with(settings.path(), Some(cwd.path()), None);
        assert_eq!(local.enabled_plugins.get("demo@market"), None);

        write_json_file(
            &managed,
            serde_json::json!({
                "enabledPlugins": {"demo@market": true},
                "skillOverrides": {"deploy": "on"},
            }),
        );

        let resolved =
            claude_skill_settings_with(settings.path(), Some(cwd.path()), Some(managed.as_path()));
        assert_eq!(resolved.overrides.get("deploy"), Some(&SkillOverride::On));
        assert_eq!(resolved.enabled_plugins.get("demo@market"), Some(&true));
    }

    #[test]
    fn enabled_plugin_entries_are_boolean_or_delete_lower_layers() {
        let resolved = read_claude_skill_settings(&[
            serde_json::json!({
                "enabledPlugins": {"a@m": true, "b@m": true, "c@m": true}
            }),
            serde_json::json!({
                "enabledPlugins": {"a@m": "extended", "b@m": false}
            }),
            serde_json::json!({
                "enabledPlugins": {"a@m": true, "b@m": {"format": "v2"}, "c@m": "yes"}
            }),
        ]);
        assert_eq!(
            resolved.enabled_plugins,
            BTreeMap::from([("a@m".to_string(), true)])
        );
    }

    #[test]
    fn a_malformed_claude_skill_settings_file_is_ignored_as_a_whole() {
        let resolved = read_claude_skill_settings(&[
            serde_json::json!({
                "enabledPlugins": {"a@m": true, "b@m": true},
                "skillOverrides": {"demo": "off", "keep": "on"},
            }),
            serde_json::json!({
                "enabledPlugins": false,
                "skillOverrides": {"demo": "on", "keep": "off"},
            }),
            serde_json::json!({
                "enabledPlugins": {"a@m": false},
                "skillOverrides": "not-a-map",
            }),
            serde_json::json!({
                "enabledPlugins": {"b@m": "extended"},
                "skillOverrides": {"invalid": "bogus"},
            }),
        ]);
        assert_eq!(
            resolved.enabled_plugins,
            BTreeMap::from([("a@m".to_string(), true), ("b@m".to_string(), true)])
        );
        assert_eq!(resolved.overrides.get("demo"), Some(&SkillOverride::Off));
        assert_eq!(resolved.overrides.get("keep"), Some(&SkillOverride::On));
        assert_eq!(resolved.overrides.get("invalid"), None);
    }

    #[test]
    fn claude_skill_settings_paths_follow_claude_precedence() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let sub = repo.join("sub");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        let settings = root.path().join("claude");
        let managed = root.path().join("managed-settings.json");

        let paths = claude_skill_settings_paths(&settings, Some(&sub), Some(&managed));
        assert_eq!(
            paths,
            vec![
                (settings.join("settings.json"), false),
                (sub.join(".claude").join("settings.json"), false),
                (sub.join(".claude").join("settings.local.json"), false),
                (repo.join(".claude").join("settings.local.json"), false),
                (managed.clone(), true),
            ]
        );
        let at_root = claude_skill_settings_paths(&settings, Some(&repo), Some(&managed));
        assert_eq!(at_root.len(), 4, "the root local file is not added twice");
    }

    #[test]
    fn repository_root_local_settings_apply_below_the_repository() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        let sub = repo.path().join("sub");
        skill(&sub.join(".claude").join("skills"), "repo-off", "SKILL.md");
        write_json_file(
            &repo.path().join(".claude").join("settings.local.json"),
            serde_json::json!({"skillOverrides": {"repo-off": "off"}}),
        );
        assert!(
            scan_skills_with_settings(&sub, claude.path(), codex.path(), settings.path())
                .is_empty()
        );

        // The repository-root local layer comes after the working directory's
        // local layer, so its off override still wins here.
        write_json_file(
            &sub.join(".claude").join("settings.local.json"),
            serde_json::json!({"skillOverrides": {"repo-off": "on"}}),
        );
        assert!(
            scan_skills_with_settings(&sub, claude.path(), codex.path(), settings.path())
                .is_empty()
        );

        std::fs::remove_file(repo.path().join(".claude").join("settings.local.json")).unwrap();
        let skills = scan_skills_with_settings(&sub, claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "repo-off");
    }

    #[test]
    fn commented_claude_settings_are_read_for_skill_overrides() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "commented", "SKILL.md");
        std::fs::write(
            settings.path().join("settings.json"),
            "{\n  // hand-edited Claude settings\n  \"skillOverrides\": {\n    \"commented\": \"off\",\n  },\n}\n",
        )
        .unwrap();

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert!(skills.is_empty(), "{skills:?}");
    }

    #[test]
    fn skill_overrides_keep_user_invocable_only_and_name_only_skills() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "user-only", "SKILL.md");
        skill(claude.path(), "named", "SKILL.md");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "skillOverrides": {
                    "user-only": "user-invocable-only",
                    "named": "name-only",
                }
            }),
        );

        let resolved = read_claude_skill_settings(&[serde_json::json!({
            "skillOverrides": {
                "user-only": "user-invocable-only",
                "named": "name-only",
            }
        })]);
        assert_eq!(
            resolved.overrides.get("user-only"),
            Some(&SkillOverride::UserInvocableOnly)
        );
        assert_eq!(
            resolved.overrides.get("named"),
            Some(&SkillOverride::NameOnly)
        );
        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["named", "user-only"]);
    }

    #[test]
    fn frontmatter_invocation_keys_set_claude_flags_only() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        for (name, content) in [
            (
                "agent-only",
                "---\nname: agent-only\nuser-invocable: false # hide\n---\n",
            ),
            (
                "manual",
                "---\nname: manual\ndisable-model-invocation: yes\n---\n",
            ),
            ("plain", "---\nname: plain\n---\n"),
        ] {
            let path = claude.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("SKILL.md"), content).unwrap();
        }
        let codex_path = codex.path().join("codex-hidden");
        std::fs::create_dir_all(&codex_path).unwrap();
        std::fs::write(
            codex_path.join("SKILL.md"),
            "---\nname: codex-hidden\nuser-invocable: false\ndisable-model-invocation: true\n---\n",
        )
        .unwrap();

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let find = |name: &str| skills.iter().find(|skill| skill.name == name).unwrap();
        assert!(!find("agent-only").user_invocable);
        assert!(!find("agent-only").user_invocation_only);
        assert!(skill_hidden_from_user(find("agent-only")));
        assert_eq!(
            skill_file_path(&find("agent-only").path),
            claude.path().join("agent-only").join("SKILL.md")
        );
        assert!(find("manual").user_invocable);
        assert!(find("manual").user_invocation_only);
        assert!(!skill_hidden_from_user(find("manual")));
        assert!(find("plain").user_invocable);
        assert!(!find("plain").user_invocation_only);
        assert!(find("codex-hidden").user_invocable);
        assert!(!find("codex-hidden").user_invocation_only);
        assert!(!skill_hidden_from_user(find("codex-hidden")));
    }

    #[test]
    fn claude_skill_session_hooks_are_read_from_frontmatter() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        for (name, frontmatter) in [
            ("plain", ""),
            (
                "guard",
                "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
            ),
            ("forked", "context: fork\nhooks:\n  PreToolUse: []\n"),
            ("listed-hooks", "hooks:\n  - matcher: Bash\n"),
            ("empty-hooks", "hooks: {}\n"),
            (
                "quoted-context",
                "context: \"fork\"\nhooks:\n  PreToolUse: []\n",
            ),
        ] {
            let path = claude.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("SKILL.md"),
                format!("---\nname: {name}\n{frontmatter}---\nBody.\n"),
            )
            .unwrap();
        }
        let codex_guard = codex.path().join("codex-guard");
        std::fs::create_dir_all(&codex_guard).unwrap();
        std::fs::write(
            codex_guard.join("SKILL.md"),
            "---\nname: codex-guard\nhooks:\n  PreToolUse: []\n---\nBody.\n",
        )
        .unwrap();

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let find = |name: &str| skills.iter().find(|skill| skill.name == name).unwrap();
        assert!(find("guard").adds_session_hooks);
        assert!(!find("plain").adds_session_hooks);
        assert!(!find("forked").adds_session_hooks);
        assert!(!find("quoted-context").adds_session_hooks);
        assert!(!find("listed-hooks").adds_session_hooks);
        assert!(!find("empty-hooks").adds_session_hooks);
        assert!(!find("codex-guard").adds_session_hooks);
    }

    #[test]
    fn quoted_frontmatter_keys_set_skill_flags() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let path = claude.path().join("quoted");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\nname: quoted\n\"description\": \"Quoted #1\"\n'user-invocable': false\n---\n",
        )
        .unwrap();
        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let skill = skills.iter().find(|skill| skill.name == "quoted").unwrap();
        assert_eq!(skill.description.as_deref(), Some("Quoted #1"));
        assert!(!skill.user_invocable);
        assert!(skill_hidden_from_user(skill));
    }

    #[test]
    fn user_invocable_only_override_marks_the_scanned_skill_user_invocation_only() {
        let settings = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        skill(claude.path(), "global-user-only", "SKILL.md");
        skill(
            &cwd.path().join(".claude").join("skills"),
            "project-user-only",
            "SKILL.md",
        );
        skill(codex.path(), "global-user-only", "SKILL.md");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"skillOverrides": {"global-user-only": "user-invocable-only"}}),
        );
        write_json_file(
            &cwd.path().join(".claude").join("settings.json"),
            serde_json::json!({
                "skillOverrides": {"project-user-only": "user-invocable-only"}
            }),
        );

        let skills =
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path());
        let find = |name: &str| skills.iter().find(|skill| skill.name == name).unwrap();
        assert!(find("global-user-only").user_invocation_only);
        assert!(find("project-user-only").user_invocation_only);
        assert!(find("global-user-only").user_invocable);

        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"skillOverrides": {"global-user-only": "name-only"}}),
        );
        let skills =
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path());
        let find = |name: &str| skills.iter().find(|skill| skill.name == name).unwrap();
        assert!(!find("global-user-only").user_invocation_only);
    }

    #[test]
    fn claude_skill_overrides_do_not_hide_codex_or_plugin_skills() {
        let settings = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        skill(codex.path(), "shared", "SKILL.md");
        skill(
            &cwd.path().join(".codex").join("skills"),
            "shared",
            "SKILL.md",
        );
        skill_with_description(&plugin.path().join("skills"), "plugin-skill", "from plugin");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "enabledPlugins": {"demo@market": true},
                "skillOverrides": {"shared": "off", "plugin-skill": "off"},
            }),
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );

        let skills =
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path());
        let names = skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.source.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(names, vec![("plugin-skill", "claude"), ("shared", "codex")]);
    }

    #[test]
    fn enabled_plugins_are_read_from_project_and_local_settings_layers() {
        let settings = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        let installed_skill = skill_with_description(
            &plugin.path().join("skills"),
            "plugin-skill",
            "from project settings",
        );
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );
        write_json_file(
            &cwd.path().join(".claude").join("settings.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );

        let skills =
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "plugin-skill");
        assert_eq!(skills[0].path, installed_skill);

        write_json_file(
            &cwd.path().join(".claude").join("settings.local.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": false}}),
        );
        assert!(scan_skills_with_settings(
            cwd.path(),
            claude.path(),
            codex.path(),
            settings.path()
        )
        .is_empty());

        write_json_file(
            &cwd.path().join(".claude").join("settings.local.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        assert_eq!(
            scan_skills_with_settings(cwd.path(), claude.path(), codex.path(), settings.path())
                .len(),
            1
        );
    }

    #[test]
    fn repository_root_local_settings_apply_to_enabled_plugins_below_the_repository() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        let sub = repo.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        skill_with_description(&plugin.path().join("skills"), "plugin-skill", "repo layer");
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );
        write_json_file(
            &repo.path().join(".claude").join("settings.local.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": true}}),
        );
        assert_eq!(
            scan_skills_with_settings(&sub, claude.path(), codex.path(), settings.path()).len(),
            1
        );

        // The repository-root local layer comes after the working directory's
        // local layer, so it keeps the plugin enabled here.
        write_json_file(
            &sub.join(".claude").join("settings.local.json"),
            serde_json::json!({"enabledPlugins": {"demo@market": false}}),
        );
        assert_eq!(
            scan_skills_with_settings(&sub, claude.path(), codex.path(), settings.path()).len(),
            1
        );

        std::fs::remove_file(repo.path().join(".claude").join("settings.local.json")).unwrap();
        assert!(
            scan_skills_with_settings(&sub, claude.path(), codex.path(), settings.path())
                .is_empty()
        );
    }

    #[test]
    fn commented_claude_settings_are_read_for_enabled_plugins() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        skill_with_description(&plugin.path().join("skills"), "plugin-skill", "commented");
        std::fs::write(
            settings.path().join("settings.json"),
            "{\n  // hand-edited Claude settings\n  \"enabledPlugins\": {\n    \"demo@market\": true,\n  },\n}\n",
        )
        .unwrap();
        write_json_file(
            &settings
                .path()
                .join("plugins")
                .join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "demo@market": [{
                        "scope": "user",
                        "installPath": plugin.path().to_str().unwrap()
                    }]
                }
            }),
        );

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "plugin-skill");
    }
    const SYNCED_ORG: &str = "11111111-2222-4333-8444-555555555555";
    const SYNCED_ACCOUNT: &str = "66666666-7777-4888-9999-aaaaaaaaaaaa";
    const SYNCED_OTHER_ACCOUNT: &str = "77777777-8888-4999-aaaa-bbbbbbbbbbbb";
    const SYNCED_GENERATED_NAME: &str = "0f6a7c9e-1111-4222-8333-444444444444";

    fn write_synced_plugin_bucket(
        settings_dir: &Path,
        organization: &str,
        account: &str,
        suffix: &str,
    ) -> PathBuf {
        let synced = settings_dir.join("plugins").join("synced");
        let bucket = synced.join(format!("{organization}_{account}"));
        let pstack = bucket.join("pstack");
        skill_with_description(
            &pstack.join("skills"),
            &format!("poteto-mode{suffix}"),
            "synced",
        );
        write_json_file(
            &pstack.join(".claude-plugin").join("plugin.json"),
            serde_json::json!({"name": "pstack"}),
        );
        let design = bucket.join(format!("{SYNCED_GENERATED_NAME}~g2"));
        skill_with_description(
            &design.join("skills"),
            &format!("design-critique{suffix}"),
            "synced",
        );
        write_json_file(
            &design.join(".claude-plugin").join("plugin.json"),
            serde_json::json!({"name": "design"}),
        );
        write_json_file(
            &bucket.join("manifest.json"),
            serde_json::json!({
                "lastUpdated": 1_761_990_000_000u64,
                "plugins": [
                    {"pluginId": "plugin_01pstack", "name": "pstack"},
                    {
                        "pluginId": "plugin_01design",
                        "name": SYNCED_GENERATED_NAME,
                        "generation": 2
                    }
                ]
            }),
        );
        std::fs::write(synced.join(format!(".bucket-{organization}_{account}")), "").unwrap();
        bucket
    }

    fn write_synced_account_config(settings_dir: &Path, organization: &str, account: &str) {
        write_json_file(
            &settings_dir.join(".claude.json"),
            serde_json::json!({
                "oauthAccount": {
                    "organizationUuid": organization,
                    "accountUuid": account
                }
            }),
        );
    }

    fn install_plugin_record(settings_dir: &Path, key: &str, plugin_root: &Path) {
        write_json_file(
            &settings_dir.join("plugins").join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    key: [{
                        "scope": "user",
                        "installPath": plugin_root.to_str().unwrap()
                    }]
                }
            }),
        );
    }

    fn inline_plugin(directory: &Path, plugin_name: Option<&str>, skill_name: &str) -> PathBuf {
        let path = skill_with_description(&directory.join("skills"), skill_name, "inline");
        if let Some(plugin_name) = plugin_name {
            write_json_file(
                &directory.join(".claude-plugin").join("plugin.json"),
                serde_json::json!({"name": plugin_name}),
            );
        }
        path
    }

    fn write_baton_plugin_dirs(baton_home: &Path, directories: &[&Path]) {
        let mut argv = vec![serde_json::json!("claude")];
        for directory in directories {
            argv.push(serde_json::json!("--plugin-dir"));
            argv.push(serde_json::json!(directory.to_str().unwrap()));
        }
        write_json_file(
            &baton_home.join("config.json"),
            serde_json::json!({"commandOverrides": {"claude": argv}}),
        );
    }

    #[test]
    fn synced_plugin_bucket_lists_the_signed_in_accounts_plugins() {
        let settings = tempfile::tempdir().unwrap();
        let bucket = write_synced_plugin_bucket(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT, "");
        let other = write_synced_plugin_bucket(
            settings.path(),
            SYNCED_ORG,
            SYNCED_OTHER_ACCOUNT,
            "-other-account",
        );
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        let context = ClaudePluginContext::isolated(settings.path());

        let skills = plugin_skills_with_context(
            settings.path(),
            None,
            &ClaudeSkillSettings::default(),
            &context,
        );
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["design-critique", "poteto-mode"]);
        assert_eq!(
            skills[0].path,
            bucket
                .join(format!("{SYNCED_GENERATED_NAME}~g2"))
                .join("skills")
                .join("design-critique")
        );
        assert_eq!(
            skills[1].path,
            bucket.join("pstack").join("skills").join("poteto-mode")
        );
        assert!(skills.iter().all(|skill| !skill.path.starts_with(&other)));
    }

    #[test]
    fn a_synced_plugin_bucket_needs_its_marker() {
        let settings = tempfile::tempdir().unwrap();
        write_synced_plugin_bucket(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT, "");
        std::fs::remove_file(
            settings
                .path()
                .join("plugins")
                .join("synced")
                .join(format!(".bucket-{SYNCED_ORG}_{SYNCED_ACCOUNT}")),
        )
        .unwrap();
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        let context = ClaudePluginContext::isolated(settings.path());
        assert!(plugin_skills_with_context(
            settings.path(),
            None,
            &ClaudeSkillSettings::default(),
            &context,
        )
        .is_empty());
    }

    #[test]
    fn another_accounts_synced_plugin_bucket_is_ignored() {
        let settings = tempfile::tempdir().unwrap();
        let other = write_synced_plugin_bucket(
            settings.path(),
            SYNCED_ORG,
            SYNCED_OTHER_ACCOUNT,
            "-other-account",
        );
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        let context = ClaudePluginContext::isolated(settings.path());
        let skills = plugin_skills_with_context(
            settings.path(),
            None,
            &ClaudeSkillSettings::default(),
            &context,
        );
        assert!(skills.is_empty());
        assert!(other.join("pstack").exists());
    }

    #[test]
    fn a_disabled_synced_plugin_is_hidden() {
        let settings = tempfile::tempdir().unwrap();
        write_synced_plugin_bucket(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT, "");
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"pstack@synced": false}}),
        );
        let resolved = claude_skill_settings_with(settings.path(), None, None);
        let context = ClaudePluginContext::isolated(settings.path());
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["design-critique"]);
    }

    #[test]
    fn sync_claude_ai_plugins_false_hides_synced_plugins() {
        let settings = tempfile::tempdir().unwrap();
        write_synced_plugin_bucket(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT, "");
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"syncClaudeAiPlugins": false}),
        );
        let resolved = claude_skill_settings_with(settings.path(), None, None);
        assert!(resolved.synced_plugins_hidden);
        let context = ClaudePluginContext::isolated(settings.path());
        assert!(plugin_skills_with_context(settings.path(), None, &resolved, &context).is_empty());

        // Claude ignores the switch in the project's shared settings file.
        std::fs::remove_file(settings.path().join("settings.json")).unwrap();
        let project = tempfile::tempdir().unwrap();
        write_json_file(
            &project.path().join(".claude").join("settings.json"),
            serde_json::json!({"syncClaudeAiPlugins": false}),
        );
        let resolved = claude_skill_settings_with(settings.path(), Some(project.path()), None);
        assert!(!resolved.synced_plugins_hidden);
        assert_eq!(
            plugin_skills_with_context(settings.path(), Some(project.path()), &resolved, &context)
                .len(),
            2
        );
    }

    #[test]
    fn an_injected_claude_oauth_token_uses_the_environment_account() {
        let settings = tempfile::tempdir().unwrap();
        write_synced_plugin_bucket(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT, "");
        write_synced_plugin_bucket(
            settings.path(),
            SYNCED_ORG,
            SYNCED_OTHER_ACCOUNT,
            "-other-account",
        );
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        let mut context = ClaudePluginContext::isolated(settings.path());
        context.oauth_token_present = true;
        context.account_uuid = Some(SYNCED_OTHER_ACCOUNT.to_string());
        let names = plugin_skills_with_context(
            settings.path(),
            None,
            &ClaudeSkillSettings::default(),
            &context,
        )
        .into_iter()
        .map(|skill| skill.name)
        .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec!["design-critique-other-account", "poteto-mode-other-account"]
        );
    }

    #[test]
    fn claude_code_organization_uuid_overrides_the_stored_organization() {
        let settings = tempfile::tempdir().unwrap();
        let other_org = "22222222-3333-4444-8555-666666666666";
        write_synced_plugin_bucket(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT, "");
        write_synced_plugin_bucket(settings.path(), other_org, SYNCED_ACCOUNT, "-other-org");
        write_synced_account_config(settings.path(), SYNCED_ORG, SYNCED_ACCOUNT);
        let mut context = ClaudePluginContext::isolated(settings.path());
        context.organization_uuid = Some(other_org.to_string());
        let names = plugin_skills_with_context(
            settings.path(),
            None,
            &ClaudeSkillSettings::default(),
            &context,
        )
        .into_iter()
        .map(|skill| skill.name)
        .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec!["design-critique-other-org", "poteto-mode-other-org"]
        );
    }

    #[test]
    fn inline_plugins_come_from_claude_launch_args() {
        let settings = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let baton_home = tempfile::tempdir().unwrap();
        let named = tempfile::tempdir().unwrap();
        let bundle = tempfile::tempdir().unwrap();
        inline_plugin(named.path(), Some("acme"), "qa");
        let local = workspace.path().join("local");
        inline_plugin(&local, None, "lint");
        let tools = bundle.path().join("tools");
        inline_plugin(&tools, Some("tools"), "fmt");
        let muted = workspace.path().join("muted");
        inline_plugin(&muted, None, "hidden");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"muted@inline": false}}),
        );
        write_baton_plugin_dirs(
            baton_home.path(),
            &[named.path(), Path::new("local"), bundle.path(), &muted],
        );

        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), Some(workspace.path())),
            baton_home.path(),
        );
        let context = ClaudePluginContext::isolated(settings.path());
        let names = plugin_skills_with_context(
            settings.path(),
            Some(workspace.path()),
            &resolved,
            &context,
        )
        .into_iter()
        .map(|skill| skill.name)
        .collect::<Vec<_>>();
        assert_eq!(names, vec!["fmt", "lint", "qa"]);

        // A relative --plugin-dir has nothing to resolve against without a cwd.
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["fmt", "qa"]);
    }

    #[test]
    fn inline_plugin_bundle_lists_manifest_bearing_children() {
        let settings = tempfile::tempdir().unwrap();
        let baton_home = tempfile::tempdir().unwrap();
        let batch = tempfile::tempdir().unwrap();
        inline_plugin(&batch.path().join("tools"), Some("tools"), "fmt");
        let plain = batch.path().join("plain");
        std::fs::create_dir_all(plain.join("skills")).unwrap();
        skill_with_description(&plain.join("skills"), "plain-skill", "no manifest");
        write_baton_plugin_dirs(baton_home.path(), &[batch.path()]);

        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        let context = ClaudePluginContext::isolated(settings.path());
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["fmt"]);
    }

    #[test]
    fn settings_env_plugin_dirs_list_inline_plugins() {
        let settings = tempfile::tempdir().unwrap();
        let directory = tempfile::tempdir().unwrap();
        inline_plugin(directory.path(), Some("envplug"), "env-skill");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({
                "env": {"CLAUDE_CODE_PLUGIN_DIRS": directory.path().to_str().unwrap()}
            }),
        );
        write_json_file(&settings.path().join(".claude.json"), serde_json::json!({}));
        let resolved = claude_skill_settings_with(settings.path(), None, None);
        assert_eq!(
            resolved.settings_env_plugin_dirs.as_deref(),
            Some(directory.path().to_str().unwrap())
        );
        let context = ClaudePluginContext::isolated(settings.path());
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["env-skill"]);
    }

    #[test]
    fn plugin_dirs_env_expands_home_and_skips_relative_entries() {
        let settings = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        inline_plugin(&home.path().join("plug"), Some("homeplug"), "home-skill");
        let mut context = ClaudePluginContext::isolated(settings.path());
        context.home = home.path().to_path_buf();
        let plugin_dirs =
            std::env::join_paths(["~/plug", "relative-plug"]).expect("join plugin dirs");
        context.plugin_dirs_env = Some(plugin_dirs.to_string_lossy().to_string());
        let names = plugin_skills_with_context(
            settings.path(),
            None,
            &ClaudeSkillSettings::default(),
            &context,
        )
        .into_iter()
        .map(|skill| skill.name)
        .collect::<Vec<_>>();
        assert_eq!(names, vec!["home-skill"]);
    }

    #[test]
    fn a_default_disabled_inline_plugin_is_hidden() {
        let settings = tempfile::tempdir().unwrap();
        let baton_home = tempfile::tempdir().unwrap();
        let disabled = tempfile::tempdir().unwrap();
        inline_plugin(disabled.path(), Some("offplug"), "off-skill");
        write_json_file(
            &disabled.path().join(".claude-plugin").join("plugin.json"),
            serde_json::json!({"name": "offplug", "defaultEnabled": false}),
        );
        write_baton_plugin_dirs(baton_home.path(), &[disabled.path()]);

        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        let context = ClaudePluginContext::isolated(settings.path());
        assert!(plugin_skills_with_context(settings.path(), None, &resolved, &context).is_empty());

        // A `<name>@inline` setting wins over the manifest default.
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"offplug@inline": true}}),
        );
        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        assert_eq!(
            plugin_skills_with_context(settings.path(), None, &resolved, &context)
                .into_iter()
                .map(|skill| skill.name)
                .collect::<Vec<_>>(),
            vec!["off-skill"]
        );
    }

    #[test]
    fn managed_plugin_name_locks_inline_plugin() {
        let settings = tempfile::tempdir().unwrap();
        let baton_home = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        inline_plugin(plugin.path(), Some("acme"), "acme-skill");
        write_baton_plugin_dirs(baton_home.path(), &[plugin.path()]);
        let managed = settings.path().join("managed-settings.json");
        write_json_file(
            &managed,
            serde_json::json!({"enabledPlugins": {"acme@market": true}}),
        );
        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings_with(settings.path(), None, Some(&managed)),
            baton_home.path(),
        );
        assert!(resolved.managed_plugin_names.contains("acme"));
        let context = ClaudePluginContext::isolated(settings.path());
        assert!(plugin_skills_with_context(settings.path(), None, &resolved, &context).is_empty());

        // The same key outside the managed layer does not lock the name.
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"acme@market": true}}),
        );
        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        assert!(!resolved.managed_plugin_names.contains("acme"));
        assert_eq!(
            plugin_skills_with_context(settings.path(), None, &resolved, &context)
                .into_iter()
                .map(|skill| skill.name)
                .collect::<Vec<_>>(),
            vec!["acme-skill"]
        );
    }

    #[test]
    fn an_inline_plugin_replaces_an_installed_plugin_of_the_same_name() {
        let settings = tempfile::tempdir().unwrap();
        let baton_home = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let inline = tempfile::tempdir().unwrap();
        skill_with_description(
            &installed.path().join("skills"),
            "installed-skill",
            "installed",
        );
        write_json_file(
            &installed.path().join(".claude-plugin").join("plugin.json"),
            serde_json::json!({"name": "shared"}),
        );
        inline_plugin(inline.path(), Some("shared"), "inline-skill");
        write_json_file(
            &settings.path().join("settings.json"),
            serde_json::json!({"enabledPlugins": {"shared@market": true}}),
        );
        install_plugin_record(settings.path(), "shared@market", installed.path());
        write_baton_plugin_dirs(baton_home.path(), &[inline.path()]);

        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        let context = ClaudePluginContext::isolated(settings.path());
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["inline-skill"]);

        // Without the inline plugin the installed one is listed again.
        std::fs::remove_file(baton_home.path().join("config.json")).unwrap();
        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["installed-skill"]);
    }

    #[test]
    fn plugin_manifest_skill_directories_stay_inside_the_plugin() {
        let settings = tempfile::tempdir().unwrap();
        let baton_home = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        skill_with_description(&outside.path().join("skills"), "outside-skill", "outside");
        let plugin_root = plugin.path().join("demo");
        std::fs::create_dir_all(&plugin_root).unwrap();
        skill_with_description(&plugin_root.join("extra"), "declared-skill", "declared");
        write_json_file(
            &plugin_root.join(".claude-plugin").join("plugin.json"),
            serde_json::json!({"name": "demo", "skills": ["./extra", "../escape"]}),
        );
        write_baton_plugin_dirs(baton_home.path(), &[&plugin_root]);

        let resolved = attach_claude_launch_plugin_dirs(
            claude_skill_settings(settings.path(), None),
            baton_home.path(),
        );
        let context = ClaudePluginContext::isolated(settings.path());
        let names = plugin_skills_with_context(settings.path(), None, &resolved, &context)
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["declared-skill"]);
    }

    fn marketplace_entry_fixture(settings: &Path, marketplace: &Path, plugin: serde_json::Value) {
        write_json_file(
            &settings.join("settings.json"),
            serde_json::json!({"enabledPlugins": {"root@market": true}}),
        );
        write_json_file(
            &settings.join("plugins").join("known_marketplaces.json"),
            serde_json::json!({
                "market": {
                    "source": {"source": "directory"},
                    "installLocation": marketplace.to_str().unwrap()
                }
            }),
        );
        write_json_file(
            &marketplace.join(".claude-plugin").join("marketplace.json"),
            serde_json::json!({"plugins": [plugin]}),
        );
        write_json_file(
            &marketplace.join(".claude-plugin").join("plugin.json"),
            serde_json::json!({"name": "root"}),
        );
    }

    fn install_cached_plugin(settings: &Path, plugin: &Path) {
        write_json_file(
            &settings.join("plugins").join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "root@market": [{
                        "scope": "user",
                        "installPath": plugin.to_str().unwrap()
                    }]
                }
            }),
        );
    }

    #[test]
    fn a_root_sourced_marketplace_entry_skills_list_replaces_the_plugin_skills() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let marketplace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        marketplace_entry_fixture(
            settings.path(),
            marketplace.path(),
            serde_json::json!({"name": "root", "source": "./", "skills": ["./custom", "./more"]}),
        );
        skill_with_description(
            &marketplace.path().join("skills"),
            "ignored-skill",
            "ignored",
        );
        skill_with_description(&marketplace.path().join("custom"), "one", "one");
        skill_with_description(&marketplace.path().join("more"), "two", "two");
        install_cached_plugin(settings.path(), cache.path());

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["one", "two"]);
    }

    #[test]
    fn a_non_root_source_marketplace_entry_skills_list_is_ignored() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let marketplace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        marketplace_entry_fixture(
            settings.path(),
            marketplace.path(),
            serde_json::json!({
                "name": "root",
                "source": "./plugins/demo",
                "skills": ["./custom"]
            }),
        );
        let live = marketplace.path().join("plugins").join("demo");
        skill_with_description(&live.join("skills"), "default-skill", "default");
        skill_with_description(&live.join("custom"), "custom-skill", "custom");
        install_cached_plugin(settings.path(), cache.path());

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["default-skill"]);
    }

    #[test]
    fn a_root_sourced_marketplace_entry_dot_skills_uses_the_default_folder() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let marketplace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        marketplace_entry_fixture(
            settings.path(),
            marketplace.path(),
            serde_json::json!({"name": "root", "source": "./", "skills": "./"}),
        );
        skill_with_description(
            &marketplace.path().join("skills"),
            "default-skill",
            "default",
        );
        skill_with_description(&marketplace.path().join("other"), "other-skill", "other");
        install_cached_plugin(settings.path(), cache.path());

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["default-skill"]);
    }

    #[test]
    fn marketplace_entry_skills_outside_the_root_fall_back_to_the_plugin() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let marketplace = root.path().join("marketplace");
        let escape = root.path().join("escape");
        let cache = tempfile::tempdir().unwrap();
        marketplace_entry_fixture(
            settings.path(),
            &marketplace,
            serde_json::json!({"name": "root", "source": "./", "skills": ["../escape"]}),
        );
        skill_with_description(&escape.join("skills"), "escaped-skill", "escaped");
        skill_with_description(&marketplace.join("skills"), "fallback", "fallback");
        install_cached_plugin(settings.path(), cache.path());

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["fallback"]);
    }

    #[test]
    fn a_malformed_marketplace_entry_skills_list_drops_the_live_folder() {
        let settings = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let marketplace = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        marketplace_entry_fixture(
            settings.path(),
            marketplace.path(),
            serde_json::json!({"name": "root", "source": "./plugins/demo", "skills": 42}),
        );
        let live = marketplace.path().join("plugins").join("demo");
        skill_with_description(&live.join("skills"), "live-skill", "live");
        skill_with_description(&cache.path().join("skills"), "cached-skill", "cached");
        install_cached_plugin(settings.path(), cache.path());

        let skills =
            scan_skill_roots_with_settings(claude.path(), codex.path(), settings.path(), None);
        let names = skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["cached-skill"]);
    }
}
