use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::types::ProviderId;

fn mcp_enabled_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "mcp_enabled_default")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BatonMcpRegistry {
    #[serde(default, flatten)]
    pub servers: BTreeMap<String, McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

fn resolve_mcp_registry_with<F>(registry: &BatonMcpRegistry, lookup: F) -> McpSyncPlan
where
    F: Fn(&str) -> Option<String>,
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
            let command = expand_mcp_value(&server.command, &lookup)?;
            if command.trim().is_empty() {
                return Err("command is empty after environment expansion".to_string());
            }
            let mut args = Vec::with_capacity(server.args.len());
            for arg in &server.args {
                args.push(expand_mcp_value(arg, &lookup)?);
            }
            let mut env = BTreeMap::new();
            for (key, value) in &server.env {
                env.insert(key.clone(), expand_mcp_value(value, &lookup)?);
            }
            Ok(McpServerConfig {
                command,
                args,
                env,
                enabled: true,
            })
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
/// and env values. A disabled, unsafe, or incomplete server is left out and
/// named in `skipped`.
pub fn resolve_mcp_registry(registry: &BatonMcpRegistry) -> McpSyncPlan {
    resolve_mcp_registry_with(registry, |name| std::env::var(name).ok())
}

pub fn mcp_registry_path(home: &Path) -> PathBuf {
    home.join("mcp.json")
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

fn claude_global_state_path() -> PathBuf {
    crate::paths::claude_global_settings_dir()
        .parent()
        .map(|parent| parent.join(".claude.json"))
        .unwrap_or_else(|| PathBuf::from(".claude.json"))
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
    let path = claude_global_state_path();
    let mut state: Value = if path.is_file() {
        std::fs::read_to_string(&path)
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
    std::fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&state)?),
    )?;
    Ok(registry.servers.keys().cloned().collect())
}

/// `DocumentMut` inherits `Table::remove`, which matches one literal key, while
/// `entry` resolves a dotted path. Remove a disabled server from the
/// `mcp_servers` table by its literal name.
fn remove_codex_server(document: &mut toml_edit::DocumentMut, name: &str) {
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
    let path = crate::paths::codex_global_home().join("config.toml");
    let contents = if path.is_file() {
        std::fs::read_to_string(&path)?
    } else {
        String::new()
    };
    let mut document = contents
        .parse::<toml_edit::DocumentMut>()
        .unwrap_or_default();
    let server_names: Vec<String> = registry.servers.keys().cloned().collect();
    for name in disabled {
        remove_codex_server(&mut document, name);
    }
    for (name, server) in &registry.servers {
        let section = document
            .entry(format!("mcp_servers.{name}").as_str())
            .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
        if let toml_edit::Item::Table(table) = section {
            table["command"] = toml_edit::value(server.command.clone());
            let args: toml_edit::Array = server.args.iter().map(|arg| arg.as_str()).collect();
            table["args"] = toml_edit::value(args);
            if !server.env.is_empty() {
                let env_table = toml_edit::Table::new();
                table["env"] = toml_edit::Item::Table(env_table);
                if let Some(toml_edit::Item::Table(env)) = table.get_mut("env") {
                    for (key, value) in &server.env {
                        env[key] = toml_edit::value(value.clone());
                    }
                }
            }
        }
    }
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    std::fs::write(&path, document.to_string())?;
    Ok(server_names)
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
    let path = opencode_config_path();
    let mut config: Value = if path.is_file() {
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };
    let mut mcp_json = preserved_json_servers(&config, "mcp", preserve);
    for (name, server) in &registry.servers {
        mcp_json.insert(
            name.clone(),
            serde_json::json!({
                "type": "local",
                "command": server.command,
                "args": server.args,
                "env": server.env,
            }),
        );
    }
    if let Value::Object(map) = &mut config {
        map.insert("mcp".to_string(), serde_json::to_value(mcp_json)?);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&config)?),
    )?;
    Ok(registry.servers.keys().cloned().collect())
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
    match sync_mcp_to_claude(&resolved, &preserve) {
        Ok(names) => harnesses.push(("claude".to_string(), names)),
        Err(error) => harnesses.push(("claude".to_string(), vec![format!("error: {error}")])),
    }
    match sync_mcp_to_codex(&resolved, &disabled) {
        Ok(names) => harnesses.push(("codex".to_string(), names)),
        Err(error) => harnesses.push(("codex".to_string(), vec![format!("error: {error}")])),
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

pub struct DiscoveredSkill {
    pub name: String,
    pub path: PathBuf,
    pub source: String,
    pub description: Option<String>,
}

fn is_skill_dir(path: &Path) -> bool {
    path.join("SKILL.md").is_file() || path.join("skill.md").is_file()
}

/// Reads the frontmatter description from a skill file. Only the first few
/// kilobytes are read, and only a single-line scalar is recognized.
fn skill_description(path: &Path) -> Option<String> {
    let file = if path.join("SKILL.md").is_file() {
        path.join("SKILL.md")
    } else {
        path.join("skill.md")
    };
    let bytes = std::fs::read(&file).ok()?;
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines.take(60) {
        let line = line.trim();
        if line == "---" {
            break;
        }
        if let Some(rest) = line.strip_prefix("description:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if value.is_empty() {
                return None;
            }
            return Some(value.chars().take(160).collect());
        }
    }
    None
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
            skills.push(DiscoveredSkill {
                name: name.to_string(),
                path: path.to_path_buf(),
                source: source.to_string(),
                description: skill_description(path),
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

pub fn scan_skill_roots(claude_root: &Path, codex_root: &Path) -> Vec<DiscoveredSkill> {
    let mut skills = scan_skill_root(claude_root, "claude");
    for skill in scan_skill_root(codex_root, "codex") {
        if !skills.iter().any(|existing| existing.name == skill.name) {
            skills.push(skill);
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

pub fn scan_skills() -> Vec<DiscoveredSkill> {
    scan_skill_roots(
        &crate::paths::claude_global_settings_dir().join("skills"),
        &crate::paths::codex_global_home().join("skills"),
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
        _ => Vec::new(),
    }
}

pub fn is_project_skill(cwd: &Path, path: &Path) -> bool {
    path.starts_with(cwd.join(".claude").join("skills"))
        || path.starts_with(cwd.join(".codex").join("skills"))
}

/// Project skills shadow global skills with the same name. Both harness
/// spellings are read from the working directory; the source keeps the
/// harness that owns the skill so the invocation and switch hint stay right.
pub fn scan_skills_in(cwd: &Path) -> Vec<DiscoveredSkill> {
    scan_skills_with(
        cwd,
        &crate::paths::claude_global_settings_dir().join("skills"),
        &crate::paths::codex_global_home().join("skills"),
    )
}

fn scan_skills_with(cwd: &Path, claude_root: &Path, codex_root: &Path) -> Vec<DiscoveredSkill> {
    let mut skills = scan_skill_root(&cwd.join(".claude").join("skills"), "claude");
    for skill in scan_skill_root(&cwd.join(".codex").join("skills"), "codex") {
        if !skills.iter().any(|existing| existing.name == skill.name) {
            skills.push(skill);
        }
    }
    for skill in scan_skill_roots(claude_root, codex_root) {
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
        McpServerConfig {
            command: command.to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            enabled: true,
        }
    }

    #[test]
    fn mcp_registry_expands_environment_references_in_every_field() {
        let mut registry = BatonMcpRegistry::default();
        let mut env = BTreeMap::new();
        env.insert("AUTH".to_string(), "Bearer ${TOKEN}".to_string());
        registry.servers.insert(
            "demo".to_string(),
            McpServerConfig {
                command: "${BIN}".to_string(),
                args: vec![
                    "--token".to_string(),
                    "${TOKEN}".to_string(),
                    "${MISSING:-fallback}".to_string(),
                    "${EMPTY:-empty-fallback}".to_string(),
                    "${env:ROOT}".to_string(),
                ],
                env,
                enabled: true,
            },
        );
        let values = BTreeMap::from([
            ("BIN".to_string(), "/usr/bin/demo".to_string()),
            ("TOKEN".to_string(), "secret".to_string()),
            ("EMPTY".to_string(), String::new()),
            ("ROOT".to_string(), "/work".to_string()),
        ]);
        let plan = resolve_mcp_registry_with(&registry, |name| values.get(name).cloned());
        assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
        let server = plan.servers.get("demo").unwrap();
        assert_eq!(server.command, "/usr/bin/demo");
        assert_eq!(
            server.args,
            ["--token", "secret", "fallback", "empty-fallback", "/work"]
        );
        assert_eq!(server.env["AUTH"], "Bearer secret");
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
        let plan = resolve_mcp_registry_with(&registry, |_| None);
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
        remove_codex_server(&mut document, "demo");
        let rendered = document.to_string();
        assert!(rendered.contains("[mcp_servers.keep]"), "{rendered}");
        assert!(!rendered.contains("[mcp_servers.demo]"), "{rendered}");

        let mut inline =
            "mcp_servers = { keep = { command = \"keep\" }, demo = { command = \"demo\" } }\n"
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
        remove_codex_server(&mut inline, "demo");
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

        let skills = scan_skill_roots(claude.path(), codex.path());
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
        assert!(skills
            .iter()
            .find(|skill| skill.name == "no-frontmatter")
            .unwrap()
            .description
            .is_none());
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
        let skills = scan_skill_roots(claude.path(), codex.path());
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

        let skills = scan_skill_roots(claude.path(), codex.path());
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

        let skills = scan_skills_with(cwd.path(), claude.path(), codex.path());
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

        let skills = scan_skills_with(cwd.path(), claude.path(), codex.path());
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

        let skills = scan_skill_roots(claude.path(), codex.path());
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
}
