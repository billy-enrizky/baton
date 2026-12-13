//! Repository-owned project setup actions. The file is read only for an
//! explicit trust or setup command; nothing here runs automatically.

use crate::config::TerminalConfig;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const CONFIG_FILE: &str = "baton.json";
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
pub const MAX_SETUP_COMMANDS: usize = 20;
pub const MAX_SETUP_COMMAND_CHARS: usize = 4096;
pub const SETUP_TIMEOUT_SECS: u64 = 300;
pub const MAX_TERMINAL_ARGS: usize = 32;
pub const MAX_TERMINAL_ENV: usize = 32;
pub const MAX_TERMINAL_ARG_CHARS: usize = 4096;
pub const MAX_TERMINAL_ENV_VALUE_CHARS: usize = 8192;
pub const MAX_TERMINAL_COMMAND_CHARS: usize = 1024;

#[derive(Debug, Clone, Default, Deserialize)]
struct ProjectConfigFile {
    #[serde(default)]
    worktree: WorktreeSection,
    #[serde(default)]
    turn: TurnSection,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TurnSection {
    #[serde(default)]
    before: Vec<String>,
    #[serde(default)]
    after: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TerminalSection {
    shell: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// A repository-owned terminal command, read only after the project trust
/// digest matches. The command is spawned directly, never through a shell
/// unless the repository asks for one in `shell`.
#[derive(Debug, Clone)]
pub struct ProjectTerminal {
    pub path: PathBuf,
    pub config: TerminalConfig,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct WorktreeSection {
    #[serde(default)]
    setup: Vec<String>,
    #[serde(default)]
    teardown: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSetup {
    pub path: PathBuf,
    pub commands: Vec<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTeardown {
    pub path: PathBuf,
    pub commands: Vec<String>,
    pub sha256: String,
}

/// Both command sections, read for a trust prompt. Either section may be
/// empty: a config that only cleans up, or only sets up, is still trustable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTurnHooks {
    pub path: PathBuf,
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTrust {
    pub path: PathBuf,
    pub setup: Vec<String>,
    pub teardown: Vec<String>,
    pub turn_before: Vec<String>,
    pub turn_after: Vec<String>,
    pub sha256: String,
}

pub fn config_path(project_dir: &Path) -> PathBuf {
    project_dir.join(CONFIG_FILE)
}

/// Reads and validates the `worktree.setup` section of the project's
/// `baton.json`. The file must be a regular entry, not a symlink, and the byte
/// limit is checked both before and after the read. Unknown fields are ignored
/// so later sections can share the file.
pub fn read(project_dir: &Path) -> Result<ProjectSetup> {
    let Some((path, bytes)) = read_config_bytes(project_dir)? else {
        bail!("no setup config at {}", config_path(project_dir).display());
    };
    let file: ProjectConfigFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not valid project JSON", path.display()))?;
    let commands = validated_commands(file.worktree.setup, "setup")?;
    let sha256 = config_digest(&bytes);
    Ok(ProjectSetup {
        path,
        commands,
        sha256,
    })
}

/// Reads the optional `worktree.teardown` section. A missing file or section
/// returns None. The caller must compare `sha256` with the project trust row
/// before running anything.
pub fn read_teardown(project_dir: &Path) -> Result<Option<ProjectTeardown>> {
    let Some((path, bytes)) = read_config_bytes(project_dir)? else {
        return Ok(None);
    };
    let file: ProjectConfigFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not valid project JSON", path.display()))?;
    if file.worktree.teardown.is_empty() {
        return Ok(None);
    }
    let commands = validated_commands(file.worktree.teardown, "teardown")?;
    let sha256 = config_digest(&bytes);
    Ok(Some(ProjectTeardown {
        path,
        commands,
        sha256,
    }))
}

/// Reads the optional `turn.before` and `turn.after` sections. A missing file
/// or two empty sections return None. The caller must compare `sha256` with the
/// project trust row before running anything.
pub fn read_turn_hooks(project_dir: &Path) -> Result<Option<ProjectTurnHooks>> {
    let Some((path, bytes)) = read_config_bytes(project_dir)? else {
        return Ok(None);
    };
    let file: ProjectConfigFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not valid project JSON", path.display()))?;
    if file.turn.before.is_empty() && file.turn.after.is_empty() {
        return Ok(None);
    }
    let before = if file.turn.before.is_empty() {
        Vec::new()
    } else {
        validated_commands(file.turn.before, "turn.before")?
    };
    let after = if file.turn.after.is_empty() {
        Vec::new()
    } else {
        validated_commands(file.turn.after, "turn.after")?
    };
    Ok(Some(ProjectTurnHooks {
        path,
        before,
        after,
        sha256: config_digest(&bytes),
    }))
}

/// Reads both command sections for a trust prompt. A missing file returns
/// None; an empty section stays empty instead of failing the other section.
pub fn read_trust(project_dir: &Path) -> Result<Option<ProjectTrust>> {
    let Some((path, bytes)) = read_config_bytes(project_dir)? else {
        return Ok(None);
    };
    let file: ProjectConfigFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not valid project JSON", path.display()))?;
    let setup = if file.worktree.setup.is_empty() {
        Vec::new()
    } else {
        validated_commands(file.worktree.setup, "setup")?
    };
    let teardown = if file.worktree.teardown.is_empty() {
        Vec::new()
    } else {
        validated_commands(file.worktree.teardown, "teardown")?
    };
    let turn_before = if file.turn.before.is_empty() {
        Vec::new()
    } else {
        validated_commands(file.turn.before, "turn.before")?
    };
    let turn_after = if file.turn.after.is_empty() {
        Vec::new()
    } else {
        validated_commands(file.turn.after, "turn.after")?
    };
    Ok(Some(ProjectTrust {
        path,
        setup,
        teardown,
        turn_before,
        turn_after,
        sha256: config_digest(&bytes),
    }))
}

fn read_config_bytes(project_dir: &Path) -> Result<Option<(PathBuf, Vec<u8>)>> {
    let path = config_path(project_dir);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context(format!("read {}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        bail!("{} must not be a symlink", path.display());
    }
    if !metadata.file_type().is_file() {
        bail!("{} is not a regular file", path.display());
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        bail!("{} is larger than {MAX_CONFIG_BYTES} bytes", path.display());
    }
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        bail!("{} is larger than {MAX_CONFIG_BYTES} bytes", path.display());
    }
    Ok(Some((path, bytes)))
}

fn validated_commands(raw: Vec<String>, label: &str) -> Result<Vec<String>> {
    let mut commands = Vec::new();
    for raw in raw {
        let command = raw.trim();
        if command.is_empty() {
            bail!("{label} commands cannot be empty");
        }
        if command.chars().count() > MAX_SETUP_COMMAND_CHARS {
            bail!("{label} command is longer than {MAX_SETUP_COMMAND_CHARS} characters");
        }
        commands.push(command.to_string());
    }
    if commands.is_empty() {
        bail!("{label} must contain at least one command");
    }
    if commands.len() > MAX_SETUP_COMMANDS {
        bail!("{label} has more than {MAX_SETUP_COMMANDS} commands");
    }
    Ok(commands)
}

fn config_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Reads the `terminal` section of `baton.json`. A missing file or section
/// returns None. The caller must compare `sha256` with the project trust row
/// before using the command.
pub fn read_terminal(project_dir: &Path) -> Result<Option<ProjectTerminal>> {
    let path = config_path(project_dir);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context(format!("read {}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        bail!("{} must not be a symlink", path.display());
    }
    if !metadata.file_type().is_file() {
        bail!("{} is not a regular file", path.display());
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        bail!("{} is larger than {MAX_CONFIG_BYTES} bytes", path.display());
    }
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        bail!("{} is larger than {MAX_CONFIG_BYTES} bytes", path.display());
    }
    let file: serde_json::Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not valid project JSON", path.display()))?;
    if !file.is_object() {
        bail!("{} must contain a JSON object", path.display());
    }
    let Some(value) = file.get("terminal") else {
        return Ok(None);
    };
    if !value.is_object() {
        bail!("terminal must be an object");
    }
    let section: TerminalSection = serde_json::from_value(value.clone())
        .with_context(|| format!("{} has an invalid terminal section", path.display()))?;
    let shell = section
        .shell
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("terminal.shell is required"))?
        .to_string();
    if shell.chars().count() > MAX_TERMINAL_ARG_CHARS {
        bail!("terminal.shell is longer than {MAX_TERMINAL_ARG_CHARS} characters");
    }
    if shell.contains('\0') {
        bail!("terminal.shell must not contain a NUL");
    }
    if section.args.len() > MAX_TERMINAL_ARGS {
        bail!("terminal.args has more than {MAX_TERMINAL_ARGS} entries");
    }
    let mut args = Vec::new();
    for raw in section.args {
        if raw.chars().count() > MAX_TERMINAL_ARG_CHARS {
            bail!("a terminal argument is longer than {MAX_TERMINAL_ARG_CHARS} characters");
        }
        if raw.contains('\0') {
            bail!("a terminal argument must not contain a NUL");
        }
        args.push(raw);
    }
    let cwd = section.cwd.as_deref().map(str::trim).map(str::to_string);
    if cwd
        .as_deref()
        .is_some_and(|value| value.chars().count() > MAX_SETUP_COMMAND_CHARS)
    {
        bail!("terminal.cwd is too long");
    }
    if section.env.len() > MAX_TERMINAL_ENV {
        bail!("terminal.env has more than {MAX_TERMINAL_ENV} entries");
    }
    let mut env = BTreeMap::new();
    for (name, value) in section.env {
        if !crate::config::is_safe_environment_name(&name) {
            bail!("terminal.env name {name} is not a safe environment name");
        }
        if value.chars().count() > MAX_TERMINAL_ENV_VALUE_CHARS {
            bail!("terminal.env {name} is too long");
        }
        if value.contains('\0') {
            bail!("terminal.env {name} must not contain a NUL");
        }
        env.insert(name, value);
    }
    let command_chars = shell.chars().count()
        + args
            .iter()
            .map(|arg| arg.chars().count() + 1)
            .sum::<usize>();
    if command_chars > MAX_TERMINAL_COMMAND_CHARS {
        bail!("terminal command is longer than {MAX_TERMINAL_COMMAND_CHARS} characters");
    }
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Some(ProjectTerminal {
        path,
        config: TerminalConfig {
            shell: Some(shell),
            args,
            cwd,
            env,
            agents: Vec::new(),
            extra: BTreeMap::new(),
        },
        sha256,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(project: &Path, body: &str) {
        std::fs::write(project.join(CONFIG_FILE), body).unwrap();
    }

    #[test]
    fn reads_and_trims_setup_commands() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            r#"{"worktree":{"setup":["  cargo fetch  ","cargo test"]}}"#,
        );
        let setup = read(project.path()).unwrap();
        assert_eq!(setup.commands, vec!["cargo fetch", "cargo test"]);
        assert_eq!(setup.sha256.len(), 64);
        assert!(setup.path.ends_with("baton.json"));
    }

    #[test]
    fn read_trust_accepts_a_teardown_only_file() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            r#"{"worktree":{"teardown":["echo clean"]}}"#,
        );
        assert!(
            read(project.path()).is_err(),
            "setup still requires at least one command"
        );
        let trust = read_trust(project.path()).unwrap().unwrap();
        assert!(trust.setup.is_empty());
        assert_eq!(trust.teardown, vec!["echo clean"]);
        assert_eq!(trust.sha256.len(), 64);
    }

    #[test]
    fn reads_turn_hooks_and_keeps_unknown_keys() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            r#"{"turn":{"before":["  cargo fmt  "],"after":["cargo test"]},"future":{"x":1}}"#,
        );
        let hooks = read_turn_hooks(project.path()).unwrap().unwrap();
        assert_eq!(hooks.before, vec!["cargo fmt"]);
        assert_eq!(hooks.after, vec!["cargo test"]);
        assert_eq!(hooks.sha256.len(), 64);
        let trust = read_trust(project.path()).unwrap().unwrap();
        assert_eq!(trust.turn_before, vec!["cargo fmt"]);
        assert_eq!(trust.turn_after, vec!["cargo test"]);
        assert!(trust.setup.is_empty());
        assert!(trust.teardown.is_empty());
    }

    #[test]
    fn turn_hooks_are_optional_and_reject_an_empty_command() {
        let project = tempfile::tempdir().unwrap();
        write(project.path(), r#"{"worktree":{"setup":["echo setup"]}}"#);
        assert!(read_turn_hooks(project.path()).unwrap().is_none());
        write(project.path(), r#"{"turn":{"before":[""]}}"#);
        assert!(read_turn_hooks(project.path()).is_err());
    }

    #[test]
    fn reads_teardown_from_a_setup_only_file_and_teardown_only_file() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            r#"{"worktree":{"setup":["echo setup"],"teardown":["  ./cleanup.sh  ","echo done"]}}"#,
        );
        let setup = read(project.path()).unwrap();
        assert_eq!(setup.commands, vec!["echo setup"]);
        let teardown = read_teardown(project.path()).unwrap().unwrap();
        assert_eq!(teardown.commands, vec!["./cleanup.sh", "echo done"]);
        assert_eq!(teardown.sha256, setup.sha256);
        assert!(teardown.path.ends_with(CONFIG_FILE));

        write(
            project.path(),
            r#"{"worktree":{"teardown":["echo cleanup"]}}"#,
        );
        assert!(
            read(project.path()).is_err(),
            "a teardown-only file has no setup"
        );
        assert_eq!(
            read_teardown(project.path()).unwrap().unwrap().commands,
            vec!["echo cleanup"]
        );

        write(project.path(), r#"{"worktree":{"setup":["echo setup"]}}"#);
        assert!(read_teardown(project.path()).unwrap().is_none());
        write(project.path(), r#"{"worktree":{"teardown":["  "]}}"#);
        assert!(read_teardown(project.path()).is_err());
        write(project.path(), "null");
        assert!(read_teardown(project.path()).is_err());
    }

    #[test]
    fn reads_a_terminal_command_and_rejects_bad_shapes() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            r#"{"worktree":{"setup":["echo ok"]},"terminal":{"shell":"npm","args":["run","dev"],"cwd":".","env":{"NODE_ENV":"development"}}}"#,
        );
        let terminal = read_terminal(project.path()).unwrap().unwrap();
        assert_eq!(terminal.config.shell.as_deref(), Some("npm"));
        assert_eq!(terminal.config.args, vec!["run", "dev"]);
        assert_eq!(terminal.config.cwd.as_deref(), Some("."));
        assert_eq!(
            terminal.config.env.get("NODE_ENV").map(String::as_str),
            Some("development")
        );
        assert_eq!(terminal.sha256.len(), 64);
        assert!(terminal.path.ends_with(CONFIG_FILE));

        write(project.path(), r#"{"terminal":{"args":["run"]}}"#);
        assert!(read_terminal(project.path()).is_err(), "shell is required");
        write(
            project.path(),
            r#"{"terminal":{"shell":"npm","env":{"BAD-NAME":"x"}}}"#,
        );
        assert!(
            read_terminal(project.path()).is_err(),
            "unsafe env name is refused"
        );
        let long = "x".repeat(MAX_TERMINAL_COMMAND_CHARS + 1);
        write(
            project.path(),
            &format!(r#"{{"terminal":{{"shell":"sh","args":["{long}"]}}}}"#),
        );
        assert!(
            read_terminal(project.path()).is_err(),
            "an oversized command is refused"
        );
        write(project.path(), r#"{"worktree":{"setup":["echo ok"]}}"#);
        assert!(read_terminal(project.path()).unwrap().is_none());
        write(
            project.path(),
            r#"{"worktree":{"setup":["echo ok"]},"terminal":null}"#,
        );
        assert!(read_terminal(project.path()).is_err(), "null is malformed");
        let setup = read(project.path());
        assert!(
            setup.is_ok(),
            "a malformed terminal section must not break setup"
        );
    }

    #[test]
    fn a_malformed_terminal_section_does_not_break_setup() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            r#"{"worktree":{"setup":["echo ok"]},"terminal":{"shell":123}}"#,
        );
        let setup = read(project.path()).unwrap();
        assert_eq!(setup.commands, vec!["echo ok"]);
        assert!(read_terminal(project.path()).is_err());
    }

    #[test]
    fn rejects_invalid_shapes() {
        let project = tempfile::tempdir().unwrap();
        assert!(read(project.path()).is_err(), "a missing file is refused");
        write(project.path(), r#"{"worktree":{"setup":[]}}"#);
        assert!(read(project.path()).is_err(), "an empty list is refused");
        write(project.path(), r#"{"worktree":{"setup":["   "]}}"#);
        assert!(read(project.path()).is_err(), "a blank command is refused");
        write(
            project.path(),
            r#"{"other":true,"worktree":{"sharedDirectories":["node_modules"],"setup":["echo ok"]}}"#,
        );
        assert!(
            read(project.path()).is_ok(),
            "later sections and the worktree section share one file"
        );
        write(
            project.path(),
            r#"{"worktree":{"sharedDirectories":["node_modules"]}}"#,
        );
        assert!(
            read(project.path()).is_err(),
            "a config without setup is refused"
        );
    }

    #[test]
    fn enforces_command_count_and_length() {
        let project = tempfile::tempdir().unwrap();
        let many = (0..=MAX_SETUP_COMMANDS)
            .map(|index| format!("\"echo {index}\""))
            .collect::<Vec<_>>()
            .join(",");
        write(
            project.path(),
            &format!(r#"{{"worktree":{{"setup":[{many}]}}}}"#),
        );
        assert!(read(project.path()).is_err(), "too many commands");

        let long = "x".repeat(MAX_SETUP_COMMAND_CHARS + 1);
        write(
            project.path(),
            &format!(r#"{{"worktree":{{"setup":["{long}"]}}}}"#),
        );
        assert!(read(project.path()).is_err(), "an overlong command");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlinked_config() {
        use std::os::unix::fs::symlink;
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("baton.json"),
            r#"{"worktree":{"setup":["echo ok"]}}"#,
        )
        .unwrap();
        symlink(
            outside.path().join("baton.json"),
            project.path().join(CONFIG_FILE),
        )
        .unwrap();
        assert!(read(project.path()).is_err(), "a symlinked file is refused");
    }
}
