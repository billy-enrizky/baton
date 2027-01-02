//! Optional OpenBrowser setup: detection, explicit install actions, and
//! verification. The extension never runs these commands itself.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::sync::{self, McpServerConfig};

pub const STAR_URL: &str = "https://github.com/billy-enrizky/openbrowser-ai";
const INSTALL_SH: &str =
    "curl -fsSL https://raw.githubusercontent.com/billy-enrizky/openbrowser-ai/main/install.sh | sh";
const INSTALL_PS1: &str =
    "irm https://raw.githubusercontent.com/billy-enrizky/openbrowser-ai/main/install.ps1 | iex";
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

fn executable_in(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if cfg!(windows) {
        let exe = dir.join(format!("{name}.exe"));
        if exe.is_file() {
            return Some(exe);
        }
    }
    None
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        if let Some(found) = std::env::split_paths(&path).find_map(|dir| executable_in(&dir, name)) {
            return Some(found);
        }
    }
    // The official installer puts openbrowser-ai in ~/.local/bin, which a
    // native host launched by Chrome often does not have on PATH.
    executable_in(&crate::paths::user_home().join(".local/bin"), name)
}

fn command_version(path: &Path) -> Option<String> {
    let output = Command::new(path).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr).to_string()
    } else {
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    Some(line.chars().take(200).collect())
}

fn python_version() -> Option<String> {
    for candidate in ["python3.13", "python3.12", "python3", "python"] {
        let Some(path) = find_on_path(candidate) else {
            continue;
        };
        let output = Command::new(path).arg("--version").output().ok()?;
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let version = text
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string();
        let mut parts = version.split('.');
        let major = parts.next()?.parse::<u32>().ok()?;
        let minor = parts.next()?.parse::<u32>().ok()?;
        if major > 3 || (major == 3 && minor >= 12) {
            return Some(version);
        }
    }
    None
}

fn skill_roots(cwd: &Path) -> Vec<PathBuf> {
    vec![
        cwd.join(".claude/skills"),
        cwd.join(".codex/skills"),
        cwd.join(".agents/skills"),
        crate::paths::claude_global_settings_dir().join("skills"),
        crate::paths::codex_global_home().join("skills"),
    ]
}

fn skill_file_mentions_openbrowser(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut text = String::new();
    if file
        .take(MAX_OUTPUT_BYTES as u64)
        .read_to_string(&mut text)
        .is_err()
    {
        return false;
    }
    text.to_ascii_lowercase().contains("openbrowser")
}

fn detect_skills(cwd: &Path) -> bool {
    for root in skill_roots(cwd) {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            for name in ["SKILL.md", "skill.md"] {
                if skill_file_mentions_openbrowser(&path.join(name)) {
                    return true;
                }
            }
        }
    }
    false
}

fn mcp_targets(cwd: &Path) -> Vec<Value> {
    let mut targets = vec![json!({
        "target": "claude_project",
        "configured": sync::load_project_mcp_servers(cwd)
            .map(|servers| servers.contains_key("openbrowser"))
            .unwrap_or(false),
    })];
    for (target, configured) in sync::harness_mcp_server_present("openbrowser") {
        let target = if target == "claude" {
            "claude_global"
        } else {
            target
        };
        targets.push(json!({"target": target, "configured": configured}));
    }
    targets
}

pub fn status(cwd: &Path) -> Value {
    let cli = find_on_path("openbrowser-ai");
    json!({
        "cli": {
            "installed": cli.is_some(),
            "path": cli.as_ref().map(|path| path.to_string_lossy().to_string()),
            "version": cli.as_ref().and_then(|path| command_version(path)),
        },
        "installers": {
            "uv": find_on_path("uv").is_some(),
            "pipx": find_on_path("pipx").is_some(),
            "pip": find_on_path("pip").is_some() || find_on_path("pip3").is_some(),
            "python": python_version(),
            "npx": find_on_path("npx").is_some(),
        },
        "mcp": mcp_targets(cwd),
        "skills_installed": detect_skills(cwd),
        "star_url": STAR_URL,
    })
}

struct CommandOutput {
    success: bool,
    exit_code: Option<i32>,
    output: String,
}

fn run_shell(command: &str, cwd: Option<&Path>) -> anyhow::Result<CommandOutput> {
    #[cfg(windows)]
    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-Command", command])
        .current_dir(cwd.unwrap_or_else(|| Path::new(".")))
        .env("npm_config_yes", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    #[cfg(not(windows))]
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(cwd.unwrap_or_else(|| Path::new(".")))
        .env("npm_config_yes", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let started = Instant::now();
    loop {
        match child.try_wait()? {
            Some(_) => break,
            None if started.elapsed() >= COMMAND_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!(
                    "command timed out after {} seconds",
                    COMMAND_TIMEOUT.as_secs()
                );
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let output = child.wait_with_output()?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    if !output.stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    if text.len() > MAX_OUTPUT_BYTES {
        text.truncate(MAX_OUTPUT_BYTES);
        text.push_str("\n[output truncated]");
    }
    Ok(CommandOutput {
        success: output.status.success(),
        exit_code: output.status.code(),
        output: text,
    })
}

fn default_install_command() -> &'static str {
    if cfg!(windows) {
        INSTALL_PS1
    } else {
        INSTALL_SH
    }
}

pub fn install_cli(cwd: &Path) -> anyhow::Result<Value> {
    let command = std::env::var("BATON_OPENBROWSER_INSTALL_COMMAND")
        .unwrap_or_else(|_| default_install_command().to_string());
    let output = run_shell(&command, Some(cwd))?;
    let status = status(cwd);
    let installed = status["cli"]["installed"].as_bool().unwrap_or(false);
    Ok(json!({
        "kind": "cli",
        "ok": output.success && installed,
        "exit_code": output.exit_code,
        "output": output.output,
        "status": status,
    }))
}

fn openbrowser_mcp_server() -> McpServerConfig {
    let mut server = McpServerConfig::stdio("uvx");
    server.args = vec!["openbrowser-ai".to_string(), "--mcp".to_string()];
    server
}

fn global_mcp_key(target: &str) -> &str {
    if target == "claude_global" {
        "claude"
    } else {
        target
    }
}

pub fn install_mcp(cwd: &Path, target: &str) -> anyhow::Result<Value> {
    let server = openbrowser_mcp_server();
    let global_configured = sync::harness_mcp_server_present("openbrowser")
        .into_iter()
        .find(|(candidate, _)| *candidate == global_mcp_key(target))
        .map(|(_, configured)| configured)
        .unwrap_or(false);
    let mut path = None;
    let already = if target == "claude" {
        let project_configured = sync::load_project_mcp_servers(cwd)
            .map(|servers| servers.contains_key("openbrowser"))
            .unwrap_or(false);
        if !project_configured {
            path = Some(sync::add_project_mcp_server(cwd, "openbrowser", &server)?);
        }
        project_configured
    } else {
        if !global_configured {
            match target {
                "claude_global" => {
                    path = Some(sync::upsert_claude_mcp_server("openbrowser", &server)?);
                }
                "codex" => {
                    let mut registry = sync::BatonMcpRegistry::default();
                    registry.servers.insert("openbrowser".to_string(), server);
                    sync::sync_mcp_to_codex(&registry, &std::collections::BTreeSet::new())?;
                    path = Some(crate::paths::codex_global_home().join("config.toml"));
                }
                "opencode" => {
                    path = Some(sync::upsert_opencode_mcp_server("openbrowser", &server)?);
                }
                _ => anyhow::bail!("unknown MCP target {target}"),
            }
        }
        global_configured
    };
    Ok(json!({
        "kind": "mcp",
        "target": target,
        "path": path.map(|path| path.to_string_lossy().to_string()),
        "already_configured": already,
        "status": status(cwd),
    }))
}

/// MCP configs that belong to a harness rather than one project folder.
pub const ENSURE_TARGETS: [&str; 3] = ["claude_global", "codex", "opencode"];

/// Makes sure the CLI and the harness MCP entries exist, installing only what
/// is missing. Runs on extension open so the setup path needs no manual step;
/// every install still lands in the audit log from the socket handler.
pub fn ensure(cwd: &Path, targets: &[String]) -> Value {
    let before = status(cwd);
    let mut cli_action = "present";
    let mut cli_ok = true;
    let mut cli_output: Option<String> = None;
    let mut cli_installed = before["cli"]["installed"].as_bool().unwrap_or(false);
    if !cli_installed {
        match install_cli(cwd) {
            Ok(value) => {
                cli_installed = value["ok"].as_bool().unwrap_or(false);
                cli_ok = cli_installed;
                cli_action = if cli_installed { "installed" } else { "failed" };
                cli_output = value["output"].as_str().map(str::to_string);
            }
            Err(error) => {
                cli_ok = false;
                cli_action = "failed";
                cli_output = Some(error.to_string());
            }
        }
    }
    let chosen: Vec<String> = if targets.is_empty() {
        ENSURE_TARGETS.iter().map(|target| target.to_string()).collect()
    } else {
        targets.to_vec()
    };
    let mut mcp = Vec::new();
    let mut mcp_ok = true;
    for target in chosen {
        match install_mcp(cwd, &target) {
            Ok(value) => {
                let already = value["already_configured"].as_bool().unwrap_or(false);
                mcp.push(json!({
                    "target": target,
                    "action": if already { "present" } else { "configured" },
                    "ok": true,
                    "path": value["path"],
                }));
            }
            Err(error) => {
                mcp_ok = false;
                mcp.push(json!({
                    "target": target,
                    "action": "failed",
                    "ok": false,
                    "message": error.to_string(),
                }));
            }
        }
    }
    json!({
        "ok": cli_ok && mcp_ok,
        "cli": {
            "action": cli_action,
            "ok": cli_ok,
            "installed": cli_installed,
            "output": cli_output,
        },
        "mcp": mcp,
        "status": status(cwd),
    })
}

pub fn install_skills(cwd: &Path) -> anyhow::Result<Value> {
    let output = run_shell("npx skills add billy-enrizky/openbrowser-ai", Some(cwd))?;
    let verified = detect_skills(cwd);
    Ok(json!({
        "kind": "skills",
        "ok": output.success && verified,
        "exit_code": output.exit_code,
        "output": output.output,
        "verified": verified,
        "status": status(cwd),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openbrowser_mcp_server_uses_uvx() {
        let server = openbrowser_mcp_server();
        assert_eq!(server.command, "uvx");
        assert_eq!(server.args, vec!["openbrowser-ai", "--mcp"]);
    }

    #[test]
    fn claude_project_mcp_install_is_explicit_and_idempotent() {
        let cwd = tempfile::tempdir().unwrap();
        let first = install_mcp(cwd.path(), "claude").unwrap();
        assert_eq!(first["already_configured"], false);
        let path = cwd.path().join(".mcp.json");
        let contents = std::fs::read_to_string(path).unwrap();
        assert!(contents.contains("openbrowser"));
        assert!(contents.contains("openbrowser-ai"));
        let second = install_mcp(cwd.path(), "claude").unwrap();
        assert_eq!(second["already_configured"], true);
        assert_eq!(second["path"], Value::Null);
    }

    #[test]
    fn skill_detection_reads_only_openbrowser_skills() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        let previous_claude = std::env::var_os("CLAUDE_CONFIG_DIR");
        let previous_codex = std::env::var_os("CODEX_HOME");
        std::env::set_var("CLAUDE_CONFIG_DIR", claude.path());
        std::env::set_var("CODEX_HOME", codex.path());
        let skill = cwd.path().join(".claude/skills/setup");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "OpenBrowser setup").unwrap();
        let found = detect_skills(cwd.path());
        std::fs::write(skill.join("SKILL.md"), "unrelated").unwrap();
        let missing = detect_skills(cwd.path());
        match previous_claude {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        match previous_codex {
            Some(value) => std::env::set_var("CODEX_HOME", value),
            None => std::env::remove_var("CODEX_HOME"),
        }
        assert!(found);
        assert!(!missing);
    }

    #[test]
    fn unknown_mcp_target_is_refused() {
        let cwd = tempfile::tempdir().unwrap();
        assert!(install_mcp(cwd.path(), "unknown").is_err());
    }

    #[test]
    fn opencode_upsert_preserves_existing_servers() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("opencode");
        std::fs::create_dir_all(&config_dir).unwrap();
        let path = config_dir.join("opencode.json");
        std::fs::write(
            &path,
            r#"{"mcp":{"servers":{"existing":{"type":"local","command":["echo"]}}},"theme":"dark"}"#,
        )
        .unwrap();
        let previous = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", dir.path());
        let result = sync::upsert_opencode_mcp_server("openbrowser", &openbrowser_mcp_server());
        match previous {
            Some(value) => std::env::set_var("XDG_CONFIG_HOME", value),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        result.unwrap();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "dark");
        assert!(value["mcp"]["servers"]["existing"].is_object());
        assert_eq!(
            value["mcp"]["servers"]["openbrowser"]["command"],
            json!(["uvx", "openbrowser-ai", "--mcp"])
        );
    }

    #[test]
    fn install_command_defaults_are_documented() {
        assert!(INSTALL_SH.contains("openbrowser-ai/main/install.sh"));
        assert!(INSTALL_PS1.contains("openbrowser-ai/main/install.ps1"));
        assert_eq!(STAR_URL, "https://github.com/billy-enrizky/openbrowser-ai");
    }
}
