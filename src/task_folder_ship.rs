//! Batch commit and push for every checkout in a task folder. Each checkout
//! keeps its own repository history, so a ship is a sequence over repositories
//! rather than one transaction. A failure stops the sequence and later
//! checkouts stay unchanged.

use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};

use crate::git_workflow::{self, CommitMode, CommitPlan};

/// One checkout the ship will commit or push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipRepo {
    pub label: String,
    pub checkout: PathBuf,
    pub branch: String,
    pub remote: String,
    pub commit: Option<CommitPlan>,
}

/// The checkouts a ship will touch and the ones it will leave alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipPlan {
    pub folder: PathBuf,
    pub branch: String,
    pub repositories: Vec<ShipRepo>,
    pub skipped: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShipStatus {
    CommittedAndPushed,
    Pushed,
    Skipped,
    Failed,
    NotRun,
}

impl ShipStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CommittedAndPushed => "committed and pushed",
            Self::Pushed => "pushed",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::NotRun => "not run",
        }
    }
}

/// What one repository did, in marker order. A failed row carries its error;
/// a later row is `NotRun` because the sequence stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipRepoResult {
    pub label: String,
    pub checkout: PathBuf,
    pub branch: String,
    pub status: ShipStatus,
    pub commit_sha: Option<String>,
    pub head: Option<String>,
    pub remote: Option<String>,
    pub error: Option<String>,
}

fn head_of(checkout: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(checkout)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let head = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if head.is_empty() {
        None
    } else {
        Some(head)
    }
}

fn checkout_label(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Reads every checkout before touching any of them. A missing checkout, a
/// checkout on another branch, or an in-progress operation refuses the whole
/// plan so a batch never starts halfway through a broken folder.
pub fn plan(folder: &Path) -> Result<ShipPlan> {
    let record = crate::worktree::read_task_folder(folder)
        .ok_or_else(|| anyhow!("not a task folder: {}", folder.display()))??;
    if record.state != "ready" {
        bail!("task folder is {}", record.state);
    }
    let mut repositories = Vec::new();
    let mut skipped = Vec::new();
    for repository in &record.repositories {
        let label = checkout_label(&repository.path);
        let checkout = PathBuf::from(&repository.path);
        if !checkout.is_dir() {
            bail!("{label}: checkout is missing; restore it with /worktrees r");
        }
        let status = git_workflow::inspect(&checkout).with_context(|| label.clone())?;
        if status.branch != record.branch {
            bail!(
                "{label}: checkout is on {} instead of {}",
                status.branch,
                record.branch
            );
        }
        if let Some(operation) = status.operation.as_deref() {
            bail!("{label}: {operation} is in progress");
        }
        if status.conflicts {
            bail!("{label}: unresolved conflicts");
        }
        let commit = if status.changed_files().is_empty() {
            None
        } else {
            Some(
                git_workflow::plan_commit(&checkout, CommitMode::All, None)
                    .with_context(|| label.clone())?,
            )
        };
        let targets = git_workflow::list_push_targets(&checkout).with_context(|| label.clone())?;
        let Some(target) = targets.into_iter().find(|target| target.remote == "origin") else {
            skipped.push((label, "no origin remote".to_string()));
            continue;
        };
        if commit.is_none() && target.upstream && target.ahead == 0 {
            skipped.push((label, "nothing to push".to_string()));
            continue;
        }
        repositories.push(ShipRepo {
            label,
            checkout,
            branch: record.branch.clone(),
            remote: "origin".to_string(),
            commit,
        });
    }
    if repositories.is_empty() {
        bail!("nothing to ship in this task folder");
    }
    Ok(ShipPlan {
        folder: folder.to_path_buf(),
        branch: record.branch,
        repositories,
        skipped,
    })
}

/// The step a caller records after one repository finishes.
pub struct ShipStep<'a> {
    pub repo: &'a ShipRepo,
    pub status: ShipStatus,
    pub commit_sha: Option<&'a str>,
    pub head: Option<&'a str>,
    pub pushed: bool,
    pub error: Option<&'a str>,
}

/// Runs the planned commits and pushes in marker order. A failed commit or
/// push stops the sequence; later repositories are reported `NotRun` and are
/// never touched. The callback sees every finished repository so the caller
/// can write audit rows before moving on.
pub fn execute<F>(plan: &ShipPlan, mut step: F) -> Vec<ShipRepoResult>
where
    F: FnMut(ShipStep<'_>),
{
    let mut results = plan
        .skipped
        .iter()
        .map(|(label, reason)| ShipRepoResult {
            label: label.clone(),
            checkout: PathBuf::new(),
            branch: plan.branch.clone(),
            status: ShipStatus::Skipped,
            commit_sha: None,
            head: None,
            remote: None,
            error: Some(reason.clone()),
        })
        .collect::<Vec<_>>();
    let mut stopped = false;
    for repo in &plan.repositories {
        if stopped {
            let result = ShipRepoResult {
                label: repo.label.clone(),
                checkout: repo.checkout.clone(),
                branch: repo.branch.clone(),
                status: ShipStatus::NotRun,
                commit_sha: None,
                head: None,
                remote: None,
                error: None,
            };
            step(ShipStep {
                repo,
                status: result.status,
                commit_sha: None,
                head: None,
                pushed: false,
                error: None,
            });
            results.push(result);
            continue;
        }
        let mut commit_sha = None;
        let mut error = None;
        if let Some(commit) = &repo.commit {
            match git_workflow::commit(commit) {
                Ok(outcome) => commit_sha = Some(outcome.sha),
                Err(caught) => error = Some(format!("commit: {caught}")),
            }
        }
        if error.is_none() {
            if let Err(caught) = git_workflow::plan_push(&repo.checkout, &repo.remote)
                .and_then(|plan| git_workflow::push(&plan))
            {
                error = Some(format!("push: {caught}"));
            }
        }
        let head = commit_sha.clone().or_else(|| head_of(&repo.checkout));
        let result = match error {
            Some(error) => {
                stopped = true;
                ShipRepoResult {
                    label: repo.label.clone(),
                    checkout: repo.checkout.clone(),
                    branch: repo.branch.clone(),
                    status: ShipStatus::Failed,
                    commit_sha: commit_sha.clone(),
                    head,
                    remote: None,
                    error: Some(error),
                }
            }
            None => ShipRepoResult {
                label: repo.label.clone(),
                checkout: repo.checkout.clone(),
                branch: repo.branch.clone(),
                status: if repo.commit.is_some() {
                    ShipStatus::CommittedAndPushed
                } else {
                    ShipStatus::Pushed
                },
                commit_sha: commit_sha.clone(),
                head,
                remote: Some(repo.remote.clone()),
                error: None,
            },
        };
        step(ShipStep {
            repo,
            status: result.status,
            commit_sha: commit_sha.as_deref(),
            head: result.head.as_deref(),
            pushed: result.status != ShipStatus::Failed,
            error: result.error.as_deref(),
        });
        results.push(result);
    }
    results
}

/// The run-level status: `failed` when any row failed, `shipped` when every
/// planned repository pushed, and `skipped` when nothing was planned.
pub fn status(results: &[ShipRepoResult]) -> &'static str {
    if results
        .iter()
        .any(|result| result.status == ShipStatus::Failed)
    {
        "failed"
    } else if results.iter().any(|result| {
        matches!(
            result.status,
            ShipStatus::CommittedAndPushed | ShipStatus::Pushed
        )
    }) {
        "shipped"
    } else {
        "skipped"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(cwd: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn source_repository(root: &Path, name: &str) -> (PathBuf, PathBuf) {
        let repo = root.join(name);
        let bare = root.join(format!("{name}.git"));
        std::fs::create_dir_all(&repo).unwrap();
        git(root, &["init", "--bare", "-q", bare.to_str().unwrap()]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "ship@example.com"]);
        git(&repo, &["config", "user.name", "ship"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        git(&repo, &["config", "core.hooksPath", root.to_str().unwrap()]);
        std::fs::write(repo.join("README.md"), format!("# {name}\n")).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        (repo, bare)
    }

    fn has_branch(bare: &Path, branch: &str) -> bool {
        Command::new("git")
            .args([
                "-C",
                bare.to_str().unwrap(),
                "rev-parse",
                "--verify",
                &format!("refs/heads/{branch}"),
            ])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn task_folder(root: &Path, repos: &[&Path]) -> crate::worktree::TaskFolderRecord {
        let plan = crate::worktree::plan_task_folder(
            &root.join("home"),
            "run-1",
            "Ship task",
            &repos
                .iter()
                .map(|repo| repo.to_path_buf())
                .collect::<Vec<_>>(),
            None,
        )
        .unwrap();
        crate::worktree::create_task_folder(plan).unwrap()
    }

    #[test]
    fn ship_plans_each_dirty_or_unpushed_checkout() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, _) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        let dirty = PathBuf::from(&record.repositories[0].path).join("work.txt");
        std::fs::write(&dirty, "work\n").unwrap();

        let plan = plan(Path::new(&record.path)).unwrap();

        assert_eq!(plan.repositories.len(), 2);
        assert!(plan.repositories[0].commit.is_some());
        assert!(plan.repositories[1].commit.is_none());
    }

    #[test]
    fn ship_commits_and_pushes_each_checkout() {
        let root = tempfile::tempdir().unwrap();
        let (first, first_bare) = source_repository(root.path(), "first");
        let (second, second_bare) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        let first_checkout = PathBuf::from(&record.repositories[0].path);
        std::fs::write(first_checkout.join("work.txt"), "work\n").unwrap();

        let plan = plan(Path::new(&record.path)).unwrap();
        let mut steps = 0;
        let results = execute(&plan, |_| steps += 1);

        assert_eq!(status(&results), "shipped");
        assert_eq!(steps, 2);
        for result in &results {
            assert!(matches!(
                result.status,
                ShipStatus::CommittedAndPushed | ShipStatus::Pushed
            ));
        }
        let branch = record.branch.as_str();
        assert!(has_branch(&first_bare, branch));
        let tree = Command::new("git")
            .args([
                "-C",
                first_bare.to_str().unwrap(),
                "show",
                &format!("{branch}:work.txt"),
            ])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&tree.stdout).trim(), "work");
        assert!(has_branch(&second_bare, branch));
    }

    #[test]
    fn ship_stops_before_later_checkouts_after_a_failure() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, second_bare) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        let first_checkout = PathBuf::from(&record.repositories[0].path);
        std::fs::write(first_checkout.join("work.txt"), "work\n").unwrap();
        let missing = root.path().join("missing.git");
        git(
            &first_checkout,
            &["remote", "set-url", "origin", missing.to_str().unwrap()],
        );

        let plan = plan(Path::new(&record.path)).unwrap();
        let results = execute(&plan, |_| {});

        assert_eq!(status(&results), "failed");
        assert_eq!(results[0].status, ShipStatus::Failed);
        assert!(results[1].status == ShipStatus::NotRun);
        assert!(!has_branch(&second_bare, &record.branch));
    }

    #[test]
    fn ship_refuses_a_checkout_on_another_branch() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, _) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        let second_checkout = PathBuf::from(&record.repositories[1].path);
        git(&second_checkout, &["checkout", "-q", "-b", "elsewhere"]);

        let error = plan(Path::new(&record.path)).unwrap_err().to_string();

        assert!(error.contains("instead of"), "{error}");
    }
}
