//! Forwards a non-interactive exec turn or a spawn worker to a remote host
//! over the system OpenSSH client.
//!
//! The remote host owns its own store, claim, and provider children. The local
//! process starts no provider, opens no local store, and forwards only stdio
//! and the exit code. The remote shell is assumed to be POSIX.

use anyhow::{bail, Context, Result};
use std::process::Command;

/// The remote executable. A nonstandard install can set `BATON_SSH_BATON`.
pub fn remote_baton() -> String {
    remote_baton_from(std::env::var("BATON_SSH_BATON").ok())
}

/// A non-default local SSH config file, passed to the ssh client with `-F`.
pub fn ssh_config() -> Option<String> {
    std::env::var("BATON_SSH_CONFIG")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn remote_baton_from(value: Option<String>) -> String {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "baton".to_string())
}

/// The flags one `exec --ssh` turn forwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshExec {
    pub host: String,
    pub remote_baton: String,
    /// A local ssh config passed with `-F`. It is not part of the remote argv.
    pub ssh_config: Option<String>,
    pub cwd: String,
    pub thread: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub timeout: Option<u64>,
    pub yolo: bool,
    pub full_auto: bool,
    pub plan: bool,
    pub json: bool,
    pub stream_json: bool,
    pub no_review: bool,
    pub no_handoff: bool,
    pub preview_handoff: bool,
    pub yes: bool,
    pub claude_home: Option<String>,
    pub codex_home: Option<String>,
    pub prompt: String,
}

impl SshExec {
    /// Flags stay before the prompt so the remote parser never has to decide
    /// whether a prompt word is an option.
    pub fn remote_argv(&self) -> Vec<String> {
        let mut argv = vec![
            self.remote_baton.clone(),
            "exec".to_string(),
            "--cwd".to_string(),
            self.cwd.clone(),
        ];
        push_option(&mut argv, "--thread", self.thread.as_deref());
        push_option(&mut argv, "--provider", self.provider.as_deref());
        push_option(&mut argv, "--model", self.model.as_deref());
        push_option(&mut argv, "--effort", self.effort.as_deref());
        if let Some(timeout) = self.timeout {
            argv.push("--timeout".to_string());
            argv.push(timeout.to_string());
        }
        if self.yolo {
            argv.push("--yolo".to_string());
        }
        if self.full_auto {
            argv.push("--full-auto".to_string());
        }
        if self.plan {
            argv.push("--plan".to_string());
        }
        if self.json {
            argv.push("--json".to_string());
        }
        if self.stream_json {
            argv.push("--stream-json".to_string());
        }
        if self.no_review {
            argv.push("--no-review".to_string());
        }
        if self.no_handoff {
            argv.push("--no-handoff".to_string());
        }
        if self.preview_handoff {
            argv.push("--preview-handoff".to_string());
        }
        if self.yes {
            argv.push("--yes".to_string());
        }
        push_option(&mut argv, "--claude-home", self.claude_home.as_deref());
        push_option(&mut argv, "--codex-home", self.codex_home.as_deref());
        argv.push("--".to_string());
        argv.push(self.prompt.clone());
        argv
    }

    /// The single string OpenSSH hands to the remote shell.
    pub fn remote_command(&self) -> String {
        remote_command(&self.remote_argv())
    }

    /// Runs the system `ssh` client with inherited stdio. On success the code
    /// is the remote command's exit code because ssh exits with it.
    pub fn run(&self) -> Result<i32> {
        if self.cwd.trim().is_empty() {
            bail!("--ssh needs a working directory");
        }
        run_remote(
            &self.host,
            self.ssh_config.as_deref(),
            &self.remote_argv(),
            false,
        )
    }
}

/// The flags one `spawn --ssh` worker forwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshSpawn {
    pub host: String,
    pub remote_baton: String,
    pub ssh_config: Option<String>,
    pub cwd: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub yolo: bool,
    pub full_auto: bool,
    pub plan: bool,
    pub json: bool,
    pub claude_home: Option<String>,
    pub codex_home: Option<String>,
    pub prompt: String,
}

impl SshSpawn {
    pub fn remote_argv(&self) -> Vec<String> {
        let mut argv = vec![
            self.remote_baton.clone(),
            "spawn".to_string(),
            "--cwd".to_string(),
            self.cwd.clone(),
        ];
        push_option(&mut argv, "--provider", self.provider.as_deref());
        push_option(&mut argv, "--model", self.model.as_deref());
        push_option(&mut argv, "--effort", self.effort.as_deref());
        if self.yolo {
            argv.push("--yolo".to_string());
        }
        if self.full_auto {
            argv.push("--full-auto".to_string());
        }
        if self.plan {
            argv.push("--plan".to_string());
        }
        if self.json {
            argv.push("--json".to_string());
        }
        push_option(&mut argv, "--claude-home", self.claude_home.as_deref());
        push_option(&mut argv, "--codex-home", self.codex_home.as_deref());
        argv.push("--".to_string());
        argv.push(self.prompt.clone());
        argv
    }

    pub fn run(&self) -> Result<i32> {
        if self.cwd.trim().is_empty() {
            bail!("--ssh needs a working directory");
        }
        run_remote(
            &self.host,
            self.ssh_config.as_deref(),
            &self.remote_argv(),
            false,
        )
    }
}

/// The flags one `worktrees create --ssh` call forwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshWorktreeCreate {
    pub title: String,
    pub repo: Vec<String>,
    pub branch: Option<String>,
    pub json: bool,
}

/// The flags one `worktrees --ssh` call forwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshWorktreeRename {
    pub folder: String,
    pub branch: String,
    pub json: bool,
}

/// The flags one `worktrees ship --ssh` call forwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshWorktreeShip {
    pub folder: String,
    pub json: bool,
}

/// The flags one `worktrees pr --ssh` call forwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshWorktreePr {
    pub folder: String,
    pub json: bool,
}

pub struct SshWorktrees {
    pub host: String,
    pub remote_baton: String,
    pub ssh_config: Option<String>,
    pub cwd: String,
    pub create: Option<SshWorktreeCreate>,
    pub rename: Option<SshWorktreeRename>,
    pub ship: Option<SshWorktreeShip>,
    pub pr: Option<SshWorktreePr>,
    pub restore: Option<String>,
    pub clean: bool,
    pub force: bool,
    pub run: Option<String>,
    pub json: bool,
}

impl SshWorktrees {
    /// `worktrees` reads the global `--cwd`, so the working directory stays
    /// between the executable and the subcommand.
    pub fn remote_argv(&self) -> Vec<String> {
        let mut argv = vec![
            self.remote_baton.clone(),
            "--cwd".to_string(),
            self.cwd.clone(),
            "worktrees".to_string(),
        ];
        if let Some(pr) = self.pr.as_ref() {
            argv.push("pr".to_string());
            argv.push(pr.folder.clone());
            if pr.json {
                argv.push("--json".to_string());
            }
            return argv;
        }
        if let Some(ship) = self.ship.as_ref() {
            argv.push("ship".to_string());
            argv.push(ship.folder.clone());
            if ship.json {
                argv.push("--json".to_string());
            }
            return argv;
        }
        if let Some(rename) = self.rename.as_ref() {
            argv.push("rename-branch".to_string());
            argv.push(rename.folder.clone());
            argv.push(rename.branch.clone());
            if rename.json {
                argv.push("--json".to_string());
            }
            return argv;
        }
        if let Some(create) = self.create.as_ref() {
            argv.push("create".to_string());
            argv.push(create.title.clone());
            for repo in &create.repo {
                argv.push("--repo".to_string());
                argv.push(repo.clone());
            }
            push_option(&mut argv, "--branch", create.branch.as_deref());
            if create.json {
                argv.push("--json".to_string());
            }
            return argv;
        }
        if let Some(folder) = self.restore.as_ref() {
            argv.push("--restore".to_string());
            argv.push(folder.clone());
        }
        if self.clean {
            argv.push("--clean".to_string());
        }
        if self.force {
            argv.push("--force".to_string());
        }
        push_option(&mut argv, "--run", self.run.as_deref());
        if self.json {
            argv.push("--json".to_string());
        }
        argv
    }

    pub fn run(&self) -> Result<i32> {
        if self.cwd.trim().is_empty() {
            bail!("--ssh needs a working directory");
        }
        run_remote(
            &self.host,
            self.ssh_config.as_deref(),
            &self.remote_argv(),
            false,
        )
    }
}

/// The flags the full TUI forwards to a remote host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshChat {
    pub host: String,
    pub remote_baton: String,
    pub ssh_config: Option<String>,
    pub cwd: String,
    pub thread: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub yolo: bool,
    pub full_auto: bool,
    pub plan: bool,
    pub claude_home: Option<String>,
    pub codex_home: Option<String>,
    pub cursor_home: Option<String>,
    pub grok_home: Option<String>,
    pub prompt: Option<String>,
}

impl SshChat {
    pub fn remote_argv(&self) -> Vec<String> {
        let mut argv = vec![
            self.remote_baton.clone(),
            "--cwd".to_string(),
            self.cwd.clone(),
        ];
        push_option(&mut argv, "--thread", self.thread.as_deref());
        push_option(&mut argv, "--provider", self.provider.as_deref());
        push_option(&mut argv, "--model", self.model.as_deref());
        push_option(&mut argv, "--effort", self.effort.as_deref());
        push_option(&mut argv, "--mode", self.mode.as_deref());
        if self.yolo {
            argv.push("--yolo".to_string());
        }
        if self.full_auto {
            argv.push("--full-auto".to_string());
        }
        if self.plan {
            argv.push("--plan".to_string());
        }
        push_option(&mut argv, "--claude-home", self.claude_home.as_deref());
        push_option(&mut argv, "--codex-home", self.codex_home.as_deref());
        push_option(&mut argv, "--cursor-home", self.cursor_home.as_deref());
        push_option(&mut argv, "--grok-home", self.grok_home.as_deref());
        if let Some(prompt) = self.prompt.as_deref() {
            argv.push("--".to_string());
            argv.push(prompt.to_string());
        }
        argv
    }

    pub fn run(&self) -> Result<i32> {
        if self.cwd.trim().is_empty() {
            bail!("--ssh needs a working directory");
        }
        run_remote(
            &self.host,
            self.ssh_config.as_deref(),
            &self.remote_argv(),
            true,
        )
    }
}

/// The single string OpenSSH hands to the remote shell.
pub fn remote_command(argv: &[String]) -> String {
    argv.iter()
        .map(|value| crate::resume::shell_quote(value))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Keepalive options for the local OpenSSH client. A dropped network or a
/// dead remote host should fail the command instead of leaving the terminal
/// waiting forever.
const SSH_ALIVE_INTERVAL: &str = "ServerAliveInterval=15";
const SSH_ALIVE_COUNT_MAX: &str = "ServerAliveCountMax=3";

/// The local ssh client arguments, in order: tty, config, keepalive, host,
/// remote command.
fn ssh_client_args(host: &str, ssh_config: Option<&str>, command: &str, tty: bool) -> Vec<String> {
    let mut args = Vec::new();
    if tty {
        args.push("-t".to_string());
    }
    if let Some(config) = ssh_config {
        args.push("-F".to_string());
        args.push(config.to_string());
    }
    args.push("-o".to_string());
    args.push(SSH_ALIVE_INTERVAL.to_string());
    args.push("-o".to_string());
    args.push(SSH_ALIVE_COUNT_MAX.to_string());
    args.push(host.to_string());
    args.push(command.to_string());
    args
}

fn run_remote(host: &str, ssh_config: Option<&str>, argv: &[String], tty: bool) -> Result<i32> {
    validate_host(host)?;
    let command = remote_command(argv);
    let status = Command::new("ssh")
        .args(ssh_client_args(host, ssh_config, &command, tty))
        .status()
        .with_context(|| format!("cannot run ssh for host {host}"))?;
    Ok(status.code().unwrap_or(1))
}

fn push_option(argv: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(value) = value {
        argv.push(flag.to_string());
        argv.push(value.to_string());
    }
}

/// Rejects an empty host, an option-looking host, and any host with
/// whitespace or a control character. An SSH destination is one token.
pub fn validate_host(host: &str) -> Result<()> {
    if host.trim().is_empty() {
        bail!("--ssh needs a host");
    }
    if host.starts_with('-') {
        bail!("--ssh host must not start with '-': {host}");
    }
    if host.chars().any(char::is_whitespace) {
        bail!("--ssh host must be one token without whitespace");
    }
    if host.chars().any(char::is_control) {
        bail!("--ssh host contains a control character");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(prompt: &str) -> SshExec {
        SshExec {
            host: "build-host".to_string(),
            remote_baton: "baton".to_string(),
            ssh_config: None,
            cwd: "/srv/project".to_string(),
            thread: None,
            provider: None,
            model: None,
            effort: None,
            timeout: None,
            yolo: false,
            full_auto: false,
            plan: false,
            json: false,
            stream_json: false,
            no_review: false,
            no_handoff: false,
            preview_handoff: false,
            yes: false,
            claude_home: None,
            codex_home: None,
            prompt: prompt.to_string(),
        }
    }

    #[test]
    fn remote_argv_forwards_the_exec_contract() {
        let exec = SshExec {
            thread: Some("abc".to_string()),
            provider: Some("codex".to_string()),
            model: Some("gpt-6".to_string()),
            effort: Some("high".to_string()),
            timeout: Some(900),
            yolo: true,
            json: true,
            no_review: true,
            no_handoff: true,
            yes: true,
            claude_home: Some("/home/u/.claude".to_string()),
            ..exec("say hi")
        };
        assert_eq!(
            exec.remote_argv(),
            vec![
                "baton",
                "exec",
                "--cwd",
                "/srv/project",
                "--thread",
                "abc",
                "--provider",
                "codex",
                "--model",
                "gpt-6",
                "--effort",
                "high",
                "--timeout",
                "900",
                "--yolo",
                "--json",
                "--no-review",
                "--no-handoff",
                "--yes",
                "--claude-home",
                "/home/u/.claude",
                "--",
                "say hi",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn remote_command_quotes_every_argument() {
        let exec = SshExec {
            remote_baton: "remote baton".to_string(),
            cwd: "/srv/a b".to_string(),
            ..exec("say \"hi\" and 'bye'")
        };
        let command = exec.remote_command();
        let output = Command::new("sh")
            .arg("-c")
            .arg(format!("set -- {command}; printf '%s\\n' \"$@\""))
            .output()
            .unwrap();
        assert!(output.status.success());
        let lines: Vec<String> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines, exec.remote_argv());
    }

    fn spawn(prompt: &str) -> SshSpawn {
        SshSpawn {
            host: "build-host".to_string(),
            remote_baton: "baton".to_string(),
            ssh_config: None,
            cwd: "/srv/project".to_string(),
            provider: None,
            model: None,
            effort: None,
            yolo: false,
            full_auto: false,
            plan: false,
            json: false,
            claude_home: None,
            codex_home: None,
            prompt: prompt.to_string(),
        }
    }

    #[test]
    fn ssh_spawn_forwards_the_worker_contract() {
        let spawn = SshSpawn {
            provider: Some("codex".to_string()),
            model: Some("gpt-6".to_string()),
            effort: Some("high".to_string()),
            yolo: true,
            json: true,
            claude_home: Some("/home/u/.claude".to_string()),
            ..spawn("build it")
        };
        assert_eq!(
            spawn.remote_argv(),
            vec![
                "baton",
                "spawn",
                "--cwd",
                "/srv/project",
                "--provider",
                "codex",
                "--model",
                "gpt-6",
                "--effort",
                "high",
                "--yolo",
                "--json",
                "--claude-home",
                "/home/u/.claude",
                "--",
                "build it",
            ]
        );
    }

    fn worktrees() -> SshWorktrees {
        SshWorktrees {
            host: "build-host".to_string(),
            remote_baton: "baton".to_string(),
            ssh_config: None,
            cwd: "/srv/project".to_string(),
            create: None,
            rename: None,
            ship: None,
            pr: None,
            restore: None,
            clean: false,
            force: false,
            run: None,
            json: false,
        }
    }

    #[test]
    fn ssh_worktrees_create_forwards_repositories_and_branch() {
        let worktrees = SshWorktrees {
            create: Some(SshWorktreeCreate {
                title: "Ship it".to_string(),
                repo: vec!["/srv/app".to_string(), "/srv/lib".to_string()],
                branch: Some("feat/ship".to_string()),
                json: true,
            }),
            ..worktrees()
        };
        assert_eq!(
            worktrees.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "worktrees",
                "create",
                "Ship it",
                "--repo",
                "/srv/app",
                "--repo",
                "/srv/lib",
                "--branch",
                "feat/ship",
                "--json",
            ]
        );
    }

    #[test]
    fn ssh_worktrees_rename_branch_forwards_the_folder_and_branch() {
        let worktrees = SshWorktrees {
            rename: Some(SshWorktreeRename {
                folder: "/srv/task".to_string(),
                branch: "feat/new".to_string(),
                json: true,
            }),
            ..worktrees()
        };
        assert_eq!(
            worktrees.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "worktrees",
                "rename-branch",
                "/srv/task",
                "feat/new",
                "--json",
            ]
        );
    }

    #[test]
    fn ssh_worktrees_ship_forwards_the_folder() {
        let worktrees = SshWorktrees {
            ship: Some(SshWorktreeShip {
                folder: "/srv/task".to_string(),
                json: true,
            }),
            ..worktrees()
        };
        assert_eq!(
            worktrees.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "worktrees",
                "ship",
                "/srv/task",
                "--json",
            ]
        );
    }

    #[test]
    fn ssh_worktrees_pr_forwards_the_folder() {
        let worktrees = SshWorktrees {
            pr: Some(SshWorktreePr {
                folder: "/srv/task".to_string(),
                json: true,
            }),
            ..worktrees()
        };
        assert_eq!(
            worktrees.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "worktrees",
                "pr",
                "/srv/task",
                "--json",
            ]
        );
    }

    #[test]
    fn ssh_worktrees_restore_forwards_the_folder() {
        let worktrees = SshWorktrees {
            restore: Some("/srv/task".to_string()),
            json: true,
            ..worktrees()
        };
        assert_eq!(
            worktrees.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "worktrees",
                "--restore",
                "/srv/task",
                "--json",
            ]
        );
    }

    #[test]
    fn ssh_worktrees_clean_forwards_filters() {
        let worktrees = SshWorktrees {
            clean: true,
            force: true,
            run: Some("abc123".to_string()),
            json: true,
            ..worktrees()
        };
        assert_eq!(
            worktrees.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "worktrees",
                "--clean",
                "--force",
                "--run",
                "abc123",
                "--json",
            ]
        );
    }

    fn chat(prompt: Option<&str>) -> SshChat {
        SshChat {
            host: "build-host".to_string(),
            remote_baton: "baton".to_string(),
            ssh_config: None,
            cwd: "/srv/project".to_string(),
            thread: None,
            provider: None,
            model: None,
            effort: None,
            mode: None,
            yolo: false,
            full_auto: false,
            plan: false,
            claude_home: None,
            codex_home: None,
            cursor_home: None,
            grok_home: None,
            prompt: prompt.map(str::to_string),
        }
    }

    #[test]
    fn ssh_chat_forwards_the_tui_contract() {
        let chat = SshChat {
            thread: Some("abc".to_string()),
            provider: Some("codex".to_string()),
            model: Some("gpt-6".to_string()),
            effort: Some("high".to_string()),
            mode: Some("single".to_string()),
            yolo: true,
            claude_home: Some("/home/u/.claude".to_string()),
            cursor_home: Some("/home/u/.cursor".to_string()),
            grok_home: Some("/home/u/.grok".to_string()),
            ..chat(Some("say hi"))
        };
        assert_eq!(
            chat.remote_argv(),
            vec![
                "baton",
                "--cwd",
                "/srv/project",
                "--thread",
                "abc",
                "--provider",
                "codex",
                "--model",
                "gpt-6",
                "--effort",
                "high",
                "--mode",
                "single",
                "--yolo",
                "--claude-home",
                "/home/u/.claude",
                "--cursor-home",
                "/home/u/.cursor",
                "--grok-home",
                "/home/u/.grok",
                "--",
                "say hi",
            ]
        );
    }

    #[test]
    fn ssh_chat_without_a_prompt_has_no_separator() {
        assert_eq!(
            chat(None).remote_argv(),
            vec!["baton", "--cwd", "/srv/project"]
        );
    }

    #[test]
    fn ssh_client_args_keep_alive_before_the_host() {
        assert_eq!(
            ssh_client_args("build-host", Some("/tmp/probe-config"), "baton exec", true),
            vec![
                "-t",
                "-F",
                "/tmp/probe-config",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "build-host",
                "baton exec",
            ]
        );
        assert_eq!(
            ssh_client_args("build-host", None, "baton exec", false),
            vec![
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "build-host",
                "baton exec",
            ]
        );
    }

    #[test]
    fn ssh_config_stays_local() {
        let exec = SshExec {
            ssh_config: Some("/tmp/probe-config".to_string()),
            ..exec("hi")
        };
        assert!(!exec.remote_argv().iter().any(|value| value == "-F"));
        assert!(!exec.remote_command().contains("/tmp/probe-config"));
    }

    #[test]
    fn host_validation_refuses_option_like_and_whitespace() {
        assert!(validate_host("build-host").is_ok());
        assert!(validate_host("user@host").is_ok());
        assert!(validate_host("[::1]").is_ok());
        assert!(validate_host("-oProxyCommand=bad").is_err());
        assert!(validate_host("build host").is_err());
        assert!(validate_host("").is_err());
    }

    #[test]
    fn remote_baton_defaults_and_overrides() {
        assert_eq!(remote_baton_from(None), "baton");
        assert_eq!(remote_baton_from(Some("  ".to_string())), "baton");
        assert_eq!(
            remote_baton_from(Some("/opt/baton".to_string())),
            "/opt/baton"
        );
    }
}
