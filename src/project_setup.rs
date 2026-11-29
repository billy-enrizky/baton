//! Trusted repository setup shared by explicit and automatic worktree creation.
//! A setup record is read from the repository identity root, so a linked
//! worktree cannot bring its own untrusted config into an automatic run.

use anyhow::Result;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::project_config::ProjectSetup;
use crate::shell::{self, ShellResult};
use crate::store::BatonStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupDecision {
    NoConfig,
    Untrusted { sha256: String },
    Trusted(ProjectSetup),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupCommand {
    pub index: usize,
    pub exit_code: Option<i32>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupReport {
    pub status: &'static str,
    pub sha256: String,
    pub commands: Vec<SetupCommand>,
}

#[derive(Debug, Clone)]
pub enum SetupProgress {
    Started { index: usize, command: String },
    Finished { index: usize, result: ShellResult },
}

/// Reads the source repository config and compares its exact bytes with the
/// trust row. Missing or invalid automatic configs are skipped without running
/// anything. The caller still decides how to report the decision.
pub fn trusted_setup(store: &BatonStore, source_root: &Path) -> Result<SetupDecision> {
    let setup = match crate::project_config::read(source_root) {
        Ok(setup) => setup,
        Err(_) => return Ok(SetupDecision::NoConfig),
    };
    let root = source_root.to_string_lossy().to_string();
    let trusted = store.project_trust_digest(&root)?;
    if trusted.as_deref() == Some(setup.sha256.as_str()) {
        Ok(SetupDecision::Trusted(setup))
    } else {
        Ok(SetupDecision::Untrusted {
            sha256: setup.sha256,
        })
    }
}

/// Runs a trusted setup record. The caller must obtain the record from
/// `trusted_setup` or from an explicit trust confirmation for the same digest.
/// The first failure or cancellation stops the sequence.
pub fn run<F>(shell_bin: &Path, run_dir: &Path, setup: &ProjectSetup, progress: F) -> SetupReport
where
    F: FnMut(SetupProgress),
{
    run_with_cancel(shell_bin, run_dir, setup, None, progress)
}

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed))
}

/// Like `run`, but polls `cancel` while a command runs and kills the running
/// command when the flag is set. The report status becomes `cancelled`.
pub fn run_with_cancel<F>(
    shell_bin: &Path,
    run_dir: &Path,
    setup: &ProjectSetup,
    cancel: Option<&AtomicBool>,
    mut progress: F,
) -> SetupReport
where
    F: FnMut(SetupProgress),
{
    let mut commands = Vec::new();
    let mut was_cancelled = false;
    for (index, command) in setup.commands.iter().enumerate() {
        if cancelled(cancel) {
            was_cancelled = true;
            break;
        }
        progress(SetupProgress::Started {
            index,
            command: command.clone(),
        });
        let result = shell::run_with_shell_cancel(
            shell_bin,
            run_dir,
            command,
            std::time::Duration::from_secs(crate::project_config::SETUP_TIMEOUT_SECS),
            cancel,
        )
        .unwrap_or_else(|error| ShellResult {
            command: crate::sanitize::sanitize_terminal_text(command).into_owned(),
            output: crate::sanitize::sanitize_terminal_text(&format!("{error:#}")).into_owned(),
            exit_code: None,
            truncated: false,
        });
        let failed = result.exit_code != Some(0);
        was_cancelled = cancelled(cancel);
        commands.push(SetupCommand {
            index,
            exit_code: result.exit_code,
            truncated: result.truncated,
        });
        progress(SetupProgress::Finished { index, result });
        if failed || was_cancelled {
            break;
        }
    }
    SetupReport {
        status: if was_cancelled {
            "cancelled"
        } else if commands.iter().any(|command| command.exit_code != Some(0)) {
            "failed"
        } else {
            "completed"
        },
        sha256: setup.sha256.clone(),
        commands,
    }
}

/// Writes one `project.setup` audit row. The target is the repository identity
/// root; a worktree path, when present, is recorded separately. An audit
/// failure is returned as a warning because the setup already ran.
pub fn write_audit(
    store: &BatonStore,
    home: &Path,
    actor: &str,
    project_root: &Path,
    report: &SetupReport,
    worktree: Option<&Path>,
) -> Option<String> {
    let root = project_root.to_string_lossy().to_string();
    let payload = json!({
        "config_sha256": report.sha256,
        "status": report.status,
        "commands": report.commands.iter().map(|command| json!({
            "index": command.index,
            "exit_code": command.exit_code,
            "truncated": command.truncated,
        })).collect::<Vec<_>>(),
        "worktree": worktree.map(|path| path.to_string_lossy().to_string()),
    });
    let mut event = match crate::audit::event(
        actor,
        &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
        Some(&root),
        None,
        crate::audit::AuditAction::ProjectSetup,
        &payload,
    ) {
        Ok(event) => event,
        Err(error) => return Some(format!("{error}")),
    };
    event.result = report.status.to_string();
    store
        .append_audit_event(&event)
        .err()
        .map(|error| format!("{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trust(store: &BatonStore, root: &Path, setup: &ProjectSetup) {
        let event = crate::audit::event(
            crate::audit::LOCAL_CLI_ACTOR,
            "test",
            Some(&root.to_string_lossy()),
            None,
            crate::audit::AuditAction::ProjectTrust,
            &json!({ "config_sha256": setup.sha256 }),
        )
        .unwrap();
        store
            .set_project_trust(
                &root.to_string_lossy(),
                Some(&setup.sha256),
                &crate::store::now_iso(),
                &event,
            )
            .unwrap();
    }

    #[test]
    fn automatic_setup_requires_the_exact_trusted_digest() {
        let project = tempfile::tempdir().unwrap();
        let config = project.path().join(crate::project_config::CONFIG_FILE);
        std::fs::write(&config, r#"{"worktree":{"setup":["echo trusted"]}}"#).unwrap();
        let setup = crate::project_config::read(project.path()).unwrap();
        let store = BatonStore::memory().unwrap();

        assert_eq!(
            trusted_setup(&store, project.path()).unwrap(),
            SetupDecision::Untrusted {
                sha256: setup.sha256.clone()
            }
        );
        trust(&store, project.path(), &setup);
        assert_eq!(
            trusted_setup(&store, project.path()).unwrap(),
            SetupDecision::Trusted(setup)
        );

        std::fs::write(&config, r#"{"worktree":{"setup":["echo changed"]}}"#).unwrap();
        assert!(matches!(
            trusted_setup(&store, project.path()).unwrap(),
            SetupDecision::Untrusted { .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_trusted_setup_runs_in_the_worktree_and_writes_one_audit_row() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(crate::project_config::CONFIG_FILE),
            r#"{"worktree":{"setup":["printf trusted > setup.txt"]}}"#,
        )
        .unwrap();
        let setup = crate::project_config::read(project.path()).unwrap();
        let store = BatonStore::memory().unwrap();
        trust(&store, project.path(), &setup);
        let worktree = tempfile::tempdir().unwrap();
        let mut events = Vec::new();

        let report = run(Path::new("/bin/sh"), worktree.path(), &setup, |event| {
            events.push(event)
        });
        assert_eq!(report.status, "completed");
        assert_eq!(report.commands.len(), 1);
        assert_eq!(events.len(), 2);
        assert_eq!(
            std::fs::read_to_string(worktree.path().join("setup.txt")).unwrap(),
            "trusted"
        );
        assert!(write_audit(
            &store,
            project.path(),
            crate::audit::TUI_ACTOR,
            project.path(),
            &report,
            Some(worktree.path()),
        )
        .is_none());
        let audit = store.list_audit_events(10).unwrap();
        let root = project.path().to_string_lossy().to_string();
        assert!(audit.iter().any(|event| {
            event.action == "project.setup"
                && event.actor == crate::audit::TUI_ACTOR
                && event.result == "completed"
                && event.target.as_deref() == Some(root.as_str())
        }));
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_kills_the_running_setup_command_and_reports_cancelled() {
        let worktree = tempfile::tempdir().unwrap();
        let marker = worktree.path().join("started.txt");
        let setup = ProjectSetup {
            path: worktree.path().join(crate::project_config::CONFIG_FILE),
            commands: vec![format!("printf started > {}; sleep 5", marker.display())],
            sha256: "a".repeat(64),
        };
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let watched = marker.clone();
        let watcher = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                if watched.exists() {
                    signal.store(true, Ordering::Relaxed);
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        });
        let started = std::time::Instant::now();
        let report = run_with_cancel(
            Path::new("/bin/sh"),
            worktree.path(),
            &setup,
            Some(cancel.as_ref()),
            |_| {},
        );
        assert!(watcher.join().unwrap(), "the setup command never started");
        assert_eq!(report.status, "cancelled");
        assert_eq!(report.commands.len(), 1);
        assert_eq!(report.commands[0].exit_code, None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "cancellation waited for the command: {:?}",
            started.elapsed()
        );
    }
}
