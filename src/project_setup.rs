//! Trusted repository setup shared by explicit and automatic worktree creation.
//! A setup record is read from the repository identity root, so a linked
//! worktree cannot bring its own untrusted config into an automatic run.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::project_config::ProjectSetup;
use crate::shell::{self, ShellResult};
use crate::store::BatonStore;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWorktreeSetup {
    pub source_root: PathBuf,
    pub worktree: PathBuf,
}

const PENDING_SETUP_DIR: &str = "pending-worktree-setup";

fn canonical_or_original(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn pending_setup_key(worktree: &Path) -> String {
    let path = canonical_or_original(worktree);
    Sha256::digest(path.to_string_lossy().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn pending_setup_path(home: &Path, worktree: &Path) -> PathBuf {
    home.join(PENDING_SETUP_DIR)
        .join(format!("{}.json", pending_setup_key(worktree)))
}

/// Reads the durable marker for one checkout. A malformed marker or one that
/// names another checkout fails closed so a turn cannot start on a worktree
/// whose setup state is unknown.
pub fn pending_setup(home: &Path, worktree: &Path) -> Result<Option<PendingWorktreeSetup>> {
    let path = pending_setup_path(home, worktree);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    let pending: PendingWorktreeSetup = serde_json::from_slice(&bytes)
        .with_context(|| format!("cannot parse pending setup marker {}", path.display()))?;
    if canonical_or_original(&pending.worktree) != canonical_or_original(worktree) {
        anyhow::bail!(
            "pending setup marker {} names {} instead of {}",
            path.display(),
            pending.worktree.display(),
            worktree.display()
        );
    }
    Ok(Some(pending))
}

/// Collects markers for a single worktree or for the repository checkouts
/// directly below a multi-repository task folder.
pub fn pending_setups_for_root(home: &Path, root: &Path) -> Result<Vec<PendingWorktreeSetup>> {
    if !home.join(PENDING_SETUP_DIR).is_dir() {
        return Ok(Vec::new());
    }
    if let Some(pending) = pending_setup(home, root)? {
        return Ok(vec![pending]);
    }
    let mut checkouts = Vec::new();
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("cannot scan {}", root.display())),
    };
    for entry in entries.take(64) {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            checkouts.push(entry.path());
        }
    }
    checkouts.sort();
    let mut found = Vec::new();
    for checkout in checkouts {
        if let Some(pending) = pending_setup(home, &checkout)? {
            found.push(pending);
        }
    }
    Ok(found)
}

/// Records that a checkout still owes its trusted setup. The caller keeps the
/// turn usable but reports the warning when the marker cannot be written.
pub fn mark_pending(home: &Path, source_root: &Path, worktree: &Path) -> Option<String> {
    let pending = PendingWorktreeSetup {
        source_root: canonical_or_original(source_root),
        worktree: canonical_or_original(worktree),
    };
    let path = pending_setup_path(home, &pending.worktree);
    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            return Some(format!(
                "cannot create pending setup directory {}: {error}",
                parent.display()
            ));
        }
    }
    let bytes = match serde_json::to_vec(&pending) {
        Ok(bytes) => bytes,
        Err(error) => return Some(format!("cannot encode pending setup marker: {error}")),
    };
    if let Err(error) = std::fs::write(&path, bytes) {
        return Some(format!(
            "cannot write pending setup marker {}: {error}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    None
}

pub fn clear_pending(home: &Path, worktree: &Path) -> Option<String> {
    let path = pending_setup_path(home, worktree);
    match std::fs::remove_file(&path) {
        Ok(()) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(format!(
            "cannot clear pending setup marker {}: {error}",
            path.display()
        )),
    }
}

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

/// Reads the optional teardown config and returns it only when its exact
/// digest matches the project trust row. A missing section returns None.
pub fn trusted_teardown(
    store: &BatonStore,
    source_root: &Path,
) -> Result<Option<crate::project_config::ProjectTeardown>> {
    let Some(teardown) = crate::project_config::read_teardown(source_root)? else {
        return Ok(None);
    };
    let root = source_root.to_string_lossy().to_string();
    let trusted = store.project_trust_digest(&root)?;
    Ok((trusted.as_deref() == Some(teardown.sha256.as_str())).then_some(teardown))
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
    progress: F,
) -> SetupReport
where
    F: FnMut(SetupProgress),
{
    run_commands_with_cancel(
        shell_bin,
        run_dir,
        &setup.commands,
        &setup.sha256,
        cancel,
        progress,
    )
}

/// Runs a trusted teardown record in a worktree. The caller must obtain the
/// record from `trusted_teardown` for the same digest.
pub fn run_teardown<F>(
    shell_bin: &Path,
    run_dir: &Path,
    teardown: &crate::project_config::ProjectTeardown,
    progress: F,
) -> SetupReport
where
    F: FnMut(SetupProgress),
{
    run_teardown_with_cancel(shell_bin, run_dir, teardown, None, progress)
}

pub fn run_teardown_with_cancel<F>(
    shell_bin: &Path,
    run_dir: &Path,
    teardown: &crate::project_config::ProjectTeardown,
    cancel: Option<&AtomicBool>,
    progress: F,
) -> SetupReport
where
    F: FnMut(SetupProgress),
{
    run_commands_with_cancel(
        shell_bin,
        run_dir,
        &teardown.commands,
        &teardown.sha256,
        cancel,
        progress,
    )
}

fn run_commands_with_cancel<F>(
    shell_bin: &Path,
    run_dir: &Path,
    commands: &[String],
    sha256: &str,
    cancel: Option<&AtomicBool>,
    mut progress: F,
) -> SetupReport
where
    F: FnMut(SetupProgress),
{
    let mut ran = Vec::new();
    let mut was_cancelled = false;
    for (index, command) in commands.iter().enumerate() {
        if cancelled(cancel) {
            was_cancelled = true;
            break;
        }
        progress(SetupProgress::Started {
            index,
            command: command.clone(),
        });
        let result = shell::run_with_shell_cancel_mode(
            shell_bin,
            run_dir,
            command,
            std::time::Duration::from_secs(crate::project_config::SETUP_TIMEOUT_SECS),
            cancel,
            shell::ShellMode::NonLogin,
        )
        .unwrap_or_else(|error| ShellResult {
            command: crate::sanitize::sanitize_terminal_text(command).into_owned(),
            output: crate::sanitize::sanitize_terminal_text(&format!("{error:#}")).into_owned(),
            exit_code: None,
            truncated: false,
        });
        let failed = result.exit_code != Some(0);
        was_cancelled = cancelled(cancel);
        ran.push(SetupCommand {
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
        } else if ran.iter().any(|command| command.exit_code != Some(0)) {
            "failed"
        } else {
            "completed"
        },
        sha256: sha256.to_string(),
        commands: ran,
    }
}

/// One checkout in a task folder that may carry its own repository setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositorySetup {
    pub label: String,
    pub source_root: std::path::PathBuf,
    pub run_dir: std::path::PathBuf,
}

/// What one repository in a task folder did, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryOutcome {
    NoConfig,
    Untrusted {
        sha256: String,
    },
    Unavailable {
        message: String,
    },
    Trusted {
        sha256: String,
        report: SetupReport,
        audit_warning: Option<String>,
    },
    NotRun,
}

/// Runs each repository's automatic setup in its own checkout, in order. A
/// failed, cancelled, or unreadable trust decision stops the sequence, so a
/// later repository is `NotRun`; a repository with no config or an untrusted
/// config is skipped and the sequence continues. The caller owns the trust
/// read and the audit write so the CLI and the TUI share this order and stop
/// rule without sharing a store handle.
pub fn run_repositories<F, T, A>(
    shell_bin: &Path,
    targets: &[RepositorySetup],
    mut progress: F,
    mut trust: T,
    mut audit: A,
) -> Vec<(RepositorySetup, RepositoryOutcome)>
where
    F: FnMut(&RepositorySetup, SetupProgress),
    T: FnMut(&RepositorySetup) -> Result<SetupDecision>,
    A: FnMut(&RepositorySetup, &SetupReport) -> Option<String>,
{
    let mut outcomes = Vec::with_capacity(targets.len());
    let mut stopped = false;
    for target in targets {
        if stopped {
            outcomes.push((target.clone(), RepositoryOutcome::NotRun));
            continue;
        }
        let decision = match trust(target) {
            Ok(decision) => decision,
            Err(error) => {
                outcomes.push((
                    target.clone(),
                    RepositoryOutcome::Unavailable {
                        message: format!("{error:#}"),
                    },
                ));
                stopped = true;
                continue;
            }
        };
        match decision {
            SetupDecision::NoConfig => outcomes.push((target.clone(), RepositoryOutcome::NoConfig)),
            SetupDecision::Untrusted { sha256 } => {
                outcomes.push((target.clone(), RepositoryOutcome::Untrusted { sha256 }))
            }
            SetupDecision::Trusted(setup) => {
                let report = run(shell_bin, &target.run_dir, &setup, |event| {
                    progress(target, event)
                });
                stopped = report.status != "completed";
                let audit_warning = audit(target, &report);
                outcomes.push((
                    target.clone(),
                    RepositoryOutcome::Trusted {
                        sha256: setup.sha256,
                        report,
                        audit_warning,
                    },
                ));
            }
        }
    }
    outcomes
}

/// The run-level status of a repository sequence. `skipped` means no
/// repository had a trusted config, so nothing ran.
pub fn repositories_status(outcomes: &[(RepositorySetup, RepositoryOutcome)]) -> &'static str {
    let mut trusted = 0;
    for (_, outcome) in outcomes {
        match outcome {
            RepositoryOutcome::Unavailable { .. } => return "failed",
            RepositoryOutcome::Trusted { report, .. } => {
                trusted += 1;
                if report.status != "completed" {
                    return report.status;
                }
            }
            RepositoryOutcome::NoConfig
            | RepositoryOutcome::Untrusted { .. }
            | RepositoryOutcome::NotRun => {}
        }
    }
    if trusted == 0 {
        "skipped"
    } else {
        "completed"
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
    write_audit_action(
        store,
        home,
        actor,
        project_root,
        report,
        worktree,
        crate::audit::AuditAction::ProjectSetup,
    )
}

/// Writes one `project.teardown` audit row with the same payload shape as
/// setup. An audit failure is a warning because the teardown already ran.
pub fn write_teardown_audit(
    store: &BatonStore,
    home: &Path,
    actor: &str,
    project_root: &Path,
    report: &SetupReport,
    worktree: Option<&Path>,
) -> Option<String> {
    write_audit_action(
        store,
        home,
        actor,
        project_root,
        report,
        worktree,
        crate::audit::AuditAction::ProjectTeardown,
    )
}

fn write_audit_action(
    store: &BatonStore,
    home: &Path,
    actor: &str,
    project_root: &Path,
    report: &SetupReport,
    worktree: Option<&Path>,
    action: crate::audit::AuditAction,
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
        action,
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
    fn pending_setup_markers_round_trip_and_clear() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        assert!(pending_setup(home.path(), worktree.path())
            .unwrap()
            .is_none());

        assert!(mark_pending(home.path(), source.path(), worktree.path()).is_none());
        let pending = pending_setup(home.path(), worktree.path())
            .unwrap()
            .expect("marker exists");
        assert_eq!(
            pending.source_root,
            std::fs::canonicalize(source.path()).unwrap()
        );
        assert_eq!(
            pending.worktree,
            std::fs::canonicalize(worktree.path()).unwrap()
        );
        assert!(clear_pending(home.path(), worktree.path()).is_none());
        assert!(pending_setup(home.path(), worktree.path())
            .unwrap()
            .is_none());
    }

    #[test]
    fn pending_setup_scan_finds_task_folder_checkouts() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let task_folder = tempfile::tempdir().unwrap();
        let first = task_folder.path().join("first");
        let second = task_folder.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        assert!(mark_pending(home.path(), source.path(), &first).is_none());
        assert!(mark_pending(home.path(), source.path(), &second).is_none());

        let pending = pending_setups_for_root(home.path(), task_folder.path()).unwrap();
        assert_eq!(pending.len(), 2, "{pending:?}");
        assert_eq!(pending[0].worktree, std::fs::canonicalize(first).unwrap());
        assert_eq!(pending[1].worktree, std::fs::canonicalize(second).unwrap());
    }

    #[test]
    fn a_malformed_or_mismatched_pending_marker_fails_closed() {
        let home = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        let path = pending_setup_path(home.path(), worktree.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not json").unwrap();
        assert!(pending_setup(home.path(), worktree.path()).is_err());

        let other = tempfile::tempdir().unwrap();
        let mismatched = PendingWorktreeSetup {
            source_root: other.path().to_path_buf(),
            worktree: other.path().to_path_buf(),
        };
        std::fs::write(&path, serde_json::to_vec(&mismatched).unwrap()).unwrap();
        assert!(pending_setup(home.path(), worktree.path()).is_err());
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

    #[test]
    fn teardown_is_optional_and_requires_the_trusted_digest() {
        let project = tempfile::tempdir().unwrap();
        let config = project.path().join(crate::project_config::CONFIG_FILE);
        std::fs::write(&config, r#"{"worktree":{"setup":["echo setup"]}}"#).unwrap();
        let store = BatonStore::memory().unwrap();
        assert!(trusted_teardown(&store, project.path()).unwrap().is_none());

        std::fs::write(
            &config,
            r#"{"worktree":{"setup":["echo setup"],"teardown":["echo cleanup"]}}"#,
        )
        .unwrap();
        let setup = crate::project_config::read(project.path()).unwrap();
        let teardown = crate::project_config::read_teardown(project.path())
            .unwrap()
            .unwrap();
        assert!(trusted_teardown(&store, project.path()).unwrap().is_none());
        trust(&store, project.path(), &setup);
        assert_eq!(
            trusted_teardown(&store, project.path()).unwrap(),
            Some(teardown)
        );

        std::fs::write(
            &config,
            r#"{"worktree":{"setup":["echo setup"],"teardown":["echo changed"]}}"#,
        )
        .unwrap();
        assert!(trusted_teardown(&store, project.path()).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_trusted_teardown_runs_in_the_worktree_and_writes_one_audit_row() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(crate::project_config::CONFIG_FILE),
            r#"{"worktree":{"setup":["echo setup"],"teardown":["printf cleaned > cleanup.txt"]}}"#,
        )
        .unwrap();
        let setup = crate::project_config::read(project.path()).unwrap();
        let teardown = crate::project_config::read_teardown(project.path())
            .unwrap()
            .unwrap();
        let store = BatonStore::memory().unwrap();
        trust(&store, project.path(), &setup);
        let worktree = tempfile::tempdir().unwrap();
        let report = run_teardown(Path::new("/bin/sh"), worktree.path(), &teardown, |_| {});
        assert_eq!(report.status, "completed");
        assert_eq!(report.commands.len(), 1);
        assert_eq!(
            std::fs::read_to_string(worktree.path().join("cleanup.txt")).unwrap(),
            "cleaned"
        );
        assert!(write_teardown_audit(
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
            event.action == "project.teardown"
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

    #[cfg(unix)]
    fn repository_target(root: &Path, checkout: &Path, label: &str) -> RepositorySetup {
        RepositorySetup {
            label: label.to_string(),
            source_root: root.to_path_buf(),
            run_dir: checkout.to_path_buf(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn repository_setup_runs_each_trusted_checkout_in_order() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for (root, name) in [(first.path(), "first"), (second.path(), "second")] {
            std::fs::write(
                root.join(crate::project_config::CONFIG_FILE),
                format!(r#"{{"worktree":{{"setup":["printf {name} > setup.txt"]}}}}"#),
            )
            .unwrap();
        }
        let first_setup = crate::project_config::read(first.path()).unwrap();
        let second_setup = crate::project_config::read(second.path()).unwrap();
        let store = BatonStore::memory().unwrap();
        trust(&store, first.path(), &first_setup);
        trust(&store, second.path(), &second_setup);
        let first_checkout = tempfile::tempdir().unwrap();
        let second_checkout = tempfile::tempdir().unwrap();
        let targets = [
            repository_target(first.path(), first_checkout.path(), "first"),
            repository_target(second.path(), second_checkout.path(), "second"),
        ];
        let mut audits = Vec::new();

        let outcomes = run_repositories(
            Path::new("/bin/sh"),
            &targets,
            |_, _| {},
            |target| trusted_setup(&store, &target.source_root),
            |target, report| {
                audits.push((target.label.clone(), report.status.to_string()));
                None
            },
        );

        assert_eq!(
            std::fs::read_to_string(first_checkout.path().join("setup.txt")).unwrap(),
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(second_checkout.path().join("setup.txt")).unwrap(),
            "second"
        );
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0].0, "first");
        assert_eq!(audits[1].0, "second");
        assert!(outcomes
            .iter()
            .all(|(_, outcome)| matches!(outcome, RepositoryOutcome::Trusted { .. })));
        assert_eq!(repositories_status(&outcomes), "completed");
    }

    #[cfg(unix)]
    #[test]
    fn repository_setup_stops_after_a_failed_checkout() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(
            first.path().join(crate::project_config::CONFIG_FILE),
            r#"{"worktree":{"setup":["exit 7"]}}"#,
        )
        .unwrap();
        std::fs::write(
            second.path().join(crate::project_config::CONFIG_FILE),
            r#"{"worktree":{"setup":["printf second > setup.txt"]}}"#,
        )
        .unwrap();
        let first_setup = crate::project_config::read(first.path()).unwrap();
        let second_setup = crate::project_config::read(second.path()).unwrap();
        let store = BatonStore::memory().unwrap();
        trust(&store, first.path(), &first_setup);
        trust(&store, second.path(), &second_setup);
        let first_checkout = tempfile::tempdir().unwrap();
        let second_checkout = tempfile::tempdir().unwrap();
        let targets = [
            repository_target(first.path(), first_checkout.path(), "first"),
            repository_target(second.path(), second_checkout.path(), "second"),
        ];

        let outcomes = run_repositories(
            Path::new("/bin/sh"),
            &targets,
            |_, _| {},
            |target| trusted_setup(&store, &target.source_root),
            |_, _| None,
        );

        assert_eq!(repositories_status(&outcomes), "failed");
        assert!(matches!(&outcomes[1].1, RepositoryOutcome::NotRun));
        assert!(!second_checkout.path().join("setup.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn repository_setup_skips_an_untrusted_config_and_continues() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(
            first.path().join(crate::project_config::CONFIG_FILE),
            r#"{"worktree":{"setup":["printf first > setup.txt"]}}"#,
        )
        .unwrap();
        std::fs::write(
            second.path().join(crate::project_config::CONFIG_FILE),
            r#"{"worktree":{"setup":["printf second > setup.txt"]}}"#,
        )
        .unwrap();
        let second_setup = crate::project_config::read(second.path()).unwrap();
        let store = BatonStore::memory().unwrap();
        trust(&store, second.path(), &second_setup);
        let first_checkout = tempfile::tempdir().unwrap();
        let second_checkout = tempfile::tempdir().unwrap();
        let targets = [
            repository_target(first.path(), first_checkout.path(), "first"),
            repository_target(second.path(), second_checkout.path(), "second"),
        ];

        let outcomes = run_repositories(
            Path::new("/bin/sh"),
            &targets,
            |_, _| {},
            |target| trusted_setup(&store, &target.source_root),
            |_, _| None,
        );

        assert!(matches!(outcomes[0].1, RepositoryOutcome::Untrusted { .. }));
        assert!(matches!(outcomes[1].1, RepositoryOutcome::Trusted { .. }));
        assert!(!first_checkout.path().join("setup.txt").exists());
        assert_eq!(
            std::fs::read_to_string(second_checkout.path().join("setup.txt")).unwrap(),
            "second"
        );
        assert_eq!(repositories_status(&outcomes), "completed");
    }

    #[cfg(unix)]
    #[test]
    fn repository_setup_stops_when_a_trust_read_fails() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_checkout = tempfile::tempdir().unwrap();
        let second_checkout = tempfile::tempdir().unwrap();
        let targets = [
            repository_target(first.path(), first_checkout.path(), "first"),
            repository_target(second.path(), second_checkout.path(), "second"),
        ];
        let mut seen = 0;

        let outcomes = run_repositories(
            Path::new("/bin/sh"),
            &targets,
            |_, _| {},
            |_| {
                seen += 1;
                Err(anyhow::anyhow!("store unavailable"))
            },
            |_, _| None,
        );

        assert_eq!(seen, 1, "the trust read must stop the sequence");
        assert!(matches!(
            outcomes[0].1,
            RepositoryOutcome::Unavailable { .. }
        ));
        assert!(matches!(outcomes[1].1, RepositoryOutcome::NotRun));
        assert_eq!(repositories_status(&outcomes), "failed");
    }
}
