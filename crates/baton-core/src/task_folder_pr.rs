//! Batch pull requests for every checkout in a task folder. Each checkout has
//! its own repository, remote, base, and PR, so a batch is a sequence rather
//! than one transaction. A failure stops the sequence and later checkouts are
//! reported as not run.

use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};

use crate::git_workflow::{self, PullRequestOutcome, PullRequestPlan};

/// One checkout with a PR that can be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRepo {
    pub label: String,
    pub checkout: PathBuf,
    pub branch: String,
    pub plan: PullRequestPlan,
}

/// The PRs a batch will open and the checkouts that have nothing to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrPlan {
    pub folder: PathBuf,
    pub branch: String,
    pub repositories: Vec<PrRepo>,
    pub skipped: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrStatus {
    Created,
    Skipped,
    Failed,
    NotRun,
}

impl PrStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::NotRun => "not run",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRepoResult {
    pub label: String,
    pub checkout: PathBuf,
    pub branch: String,
    pub status: PrStatus,
    pub url: Option<String>,
    pub number: Option<u64>,
    pub error: Option<String>,
}

fn checkout_label(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Reads every checkout before opening any PR. A missing checkout, a checkout
/// on another branch, an operation in progress, or conflicts refuses the whole
/// plan. A checkout with nothing to open, an existing PR, or a branch that is
/// not pushed is skipped with its reason.
pub fn plan(folder: &Path, title: Option<&str>) -> Result<PrPlan> {
    plan_with(folder, title, &git_workflow::gh_binary())
}

pub(crate) fn plan_with(folder: &Path, title: Option<&str>, gh: &Path) -> Result<PrPlan> {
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
        let status = git_workflow::inspect(&checkout)?;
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
        match git_workflow::plan_pr_with(&checkout, title, gh) {
            Ok(plan) => repositories.push(PrRepo {
                label,
                checkout,
                branch: record.branch.clone(),
                plan,
            }),
            Err(error) => skipped.push((label, format!("{error:#}"))),
        }
    }
    if repositories.is_empty() {
        bail!("no checkout has a pull request to open");
    }
    Ok(PrPlan {
        folder: folder.to_path_buf(),
        branch: record.branch,
        repositories,
        skipped,
    })
}

/// The step a caller records after one checkout finishes.
pub struct PrStep<'a> {
    pub repo: &'a PrRepo,
    pub status: PrStatus,
    pub outcome: Option<&'a PullRequestOutcome>,
    pub error: Option<&'a str>,
}

/// Opens the planned PRs in marker order. A failed create stops the sequence;
/// later checkouts are reported `NotRun` and are never attempted.
pub fn execute<F>(plan: &PrPlan, step: F) -> Vec<PrRepoResult>
where
    F: FnMut(PrStep<'_>),
{
    execute_with(plan, &git_workflow::gh_binary(), step)
}

pub(crate) fn execute_with<F>(plan: &PrPlan, gh: &Path, mut step: F) -> Vec<PrRepoResult>
where
    F: FnMut(PrStep<'_>),
{
    let mut results = plan
        .skipped
        .iter()
        .map(|(label, reason)| PrRepoResult {
            label: label.clone(),
            checkout: PathBuf::new(),
            branch: plan.branch.clone(),
            status: PrStatus::Skipped,
            url: None,
            number: None,
            error: Some(reason.clone()),
        })
        .collect::<Vec<_>>();
    let mut stopped = false;
    for repo in &plan.repositories {
        if stopped {
            let result = PrRepoResult {
                label: repo.label.clone(),
                checkout: repo.checkout.clone(),
                branch: repo.branch.clone(),
                status: PrStatus::NotRun,
                url: None,
                number: None,
                error: None,
            };
            step(PrStep {
                repo,
                status: result.status,
                outcome: None,
                error: None,
            });
            results.push(result);
            continue;
        }
        let (result, outcome, error) = match git_workflow::create_pr_with(&repo.plan, gh) {
            Ok(outcome) => (
                PrRepoResult {
                    label: repo.label.clone(),
                    checkout: repo.checkout.clone(),
                    branch: repo.branch.clone(),
                    status: PrStatus::Created,
                    url: Some(outcome.url.clone()),
                    number: outcome.number,
                    error: None,
                },
                Some(outcome),
                None,
            ),
            Err(caught) => {
                stopped = true;
                (
                    PrRepoResult {
                        label: repo.label.clone(),
                        checkout: repo.checkout.clone(),
                        branch: repo.branch.clone(),
                        status: PrStatus::Failed,
                        url: None,
                        number: None,
                        error: Some(format!("{caught:#}")),
                    },
                    None,
                    Some(format!("{caught:#}")),
                )
            }
        };
        step(PrStep {
            repo,
            status: result.status,
            outcome: outcome.as_ref(),
            error: error.as_deref(),
        });
        results.push(result);
    }
    results
}

/// The run-level status: `failed` when any row failed, `created` when any PR
/// opened, and `skipped` when nothing was planned.
pub fn status(results: &[PrRepoResult]) -> &'static str {
    if results
        .iter()
        .any(|result| result.status == PrStatus::Failed)
    {
        "failed"
    } else if results
        .iter()
        .any(|result| result.status == PrStatus::Created)
    {
        "created"
    } else {
        "skipped"
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    fn git(cwd: &Path, args: &[&str]) -> std::process::Output {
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
        output
    }

    fn source_repository(root: &Path, name: &str) -> (PathBuf, PathBuf) {
        let repo = root.join(name);
        let bare = root.join(format!("{name}.git"));
        std::fs::create_dir_all(&repo).unwrap();
        git(root, &["init", "--bare", "-q", bare.to_str().unwrap()]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "pr@example.com"]);
        git(&repo, &["config", "user.name", "pr"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("README.md"), format!("# {name}\n")).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        (repo, bare)
    }

    fn fake_gh(root: &Path, fail_label: Option<&str>) -> PathBuf {
        let gh = root.join("fake-gh");
        let failing = fail_label.unwrap_or("__none__");
        std::fs::write(
            &gh,
            format!(
                r#"#!/bin/sh
set -eu
case "$1 $2" in
  "repo view")
    printf '%s\n' '{{"defaultBranchRef":{{"name":"main"}},"nameWithOwner":"example/repo"}}'
    exit 0
    ;;
  "pr view")
    printf 'no pull requests found for branch\n' >&2
    exit 1
    ;;
  "pr create")
    case "$PWD" in
      *{failing}*) printf 'create failed\n' >&2; exit 1 ;;
    esac
    printf 'https://github.com/example/repo/pull/42\n'
    exit 0
    ;;
esac
exit 1
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        gh
    }

    fn task_folder(root: &Path, repos: &[&Path]) -> crate::worktree::TaskFolderRecord {
        let plan = crate::worktree::plan_task_folder(
            &root.join("home"),
            "run-1",
            "PR task",
            &repos
                .iter()
                .map(|repo| repo.to_path_buf())
                .collect::<Vec<_>>(),
            None,
        )
        .unwrap();
        crate::worktree::create_task_folder(plan).unwrap()
    }

    fn push_branch(checkout: &Path, branch: &str) {
        std::fs::write(checkout.join("pr.txt"), "pr\n").unwrap();
        git(checkout, &["add", "."]);
        git(checkout, &["commit", "-q", "-m", "Add pr"]);
        git(checkout, &["push", "-q", "origin", branch]);
    }

    #[test]
    fn pr_plans_each_pushed_checkout_with_a_diff() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, _) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        for repository in &record.repositories {
            push_branch(Path::new(&repository.path), &record.branch);
        }
        let gh = fake_gh(root.path(), None);

        let plan = plan_with(Path::new(&record.path), None, &gh).unwrap();

        assert_eq!(plan.repositories.len(), 2);
        assert!(plan.skipped.is_empty());
        for repository in &plan.repositories {
            assert_eq!(repository.plan.base, "main");
        }
    }

    #[test]
    fn pr_creates_each_planned_pull_request() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, _) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        for repository in &record.repositories {
            push_branch(Path::new(&repository.path), &record.branch);
        }
        let gh = fake_gh(root.path(), None);
        let plan = plan_with(Path::new(&record.path), None, &gh).unwrap();

        let mut steps = 0;
        let results = execute_with(&plan, &gh, |_| steps += 1);

        assert_eq!(status(&results), "created");
        assert_eq!(steps, 2);
        for result in &results {
            assert_eq!(result.status, PrStatus::Created);
            assert_eq!(
                result.url.as_deref(),
                Some("https://github.com/example/repo/pull/42")
            );
        }
    }

    #[test]
    fn pr_stops_before_later_checkouts_after_a_failure() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, _) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        for repository in &record.repositories {
            push_branch(Path::new(&repository.path), &record.branch);
        }
        let gh = fake_gh(root.path(), Some("first"));
        let plan = plan_with(Path::new(&record.path), None, &gh).unwrap();

        let results = execute_with(&plan, &gh, |_| {});

        assert_eq!(status(&results), "failed");
        assert_eq!(results[0].status, PrStatus::Failed);
        assert!(results[1].status == PrStatus::NotRun);
    }

    #[test]
    fn pr_refuses_a_checkout_on_another_branch() {
        let root = tempfile::tempdir().unwrap();
        let (first, _) = source_repository(root.path(), "first");
        let (second, _) = source_repository(root.path(), "second");
        let record = task_folder(root.path(), &[&first, &second]);
        let second_checkout = PathBuf::from(&record.repositories[1].path);
        git(&second_checkout, &["checkout", "-q", "-b", "elsewhere"]);
        let gh = fake_gh(root.path(), None);

        let error = plan_with(Path::new(&record.path), None, &gh)
            .unwrap_err()
            .to_string();

        assert!(error.contains("instead of"), "{error}");
    }
}
