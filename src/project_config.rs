//! Repository-owned project setup actions. The file is read only for an
//! explicit trust or setup command; nothing here runs automatically.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const CONFIG_FILE: &str = "baton.json";
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
pub const MAX_SETUP_COMMANDS: usize = 20;
pub const MAX_SETUP_COMMAND_CHARS: usize = 4096;
pub const SETUP_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, Default, Deserialize)]
struct ProjectConfigFile {
    #[serde(default)]
    worktree: WorktreeSection,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct WorktreeSection {
    #[serde(default)]
    setup: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSetup {
    pub path: PathBuf,
    pub commands: Vec<String>,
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
    let path = config_path(project_dir);
    let metadata = std::fs::symlink_metadata(&path)
        .with_context(|| format!("no setup config at {}", path.display()))?;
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
    let file: ProjectConfigFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not valid project JSON", path.display()))?;
    let mut commands = Vec::new();
    for raw in file.worktree.setup {
        let command = raw.trim();
        if command.is_empty() {
            bail!("setup commands cannot be empty");
        }
        if command.chars().count() > MAX_SETUP_COMMAND_CHARS {
            bail!("setup command is longer than {MAX_SETUP_COMMAND_CHARS} characters");
        }
        commands.push(command.to_string());
    }
    if commands.is_empty() {
        bail!("setup must contain at least one command");
    }
    if commands.len() > MAX_SETUP_COMMANDS {
        bail!("setup has more than {MAX_SETUP_COMMANDS} commands");
    }
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(ProjectSetup {
        path,
        commands,
        sha256,
    })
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
