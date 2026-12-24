//! GitHub issue tasks: read an issue, then create a linked worktree.
//!
//! The forge is `gh`, bound to the `origin` repository exactly like the git
//! pull request flow, so a user-level default repository cannot redirect it.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::git_workflow::{
    gh_binary, gh_command, git_text, glab_binary, glab_command, remote_url_for_gh,
    run_command_with_timeout,
};
use crate::worktree::WorktreeInfo;

pub const MAX_TASK_BODY_CHARS: usize = 1200;
pub const MAX_TASK_ISSUES: usize = 50;
const GH_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub body: String,
    pub state: String,
    pub labels: Vec<String>,
}

impl Issue {
    /// The composer prefill. The body is bounded so a long issue does not
    /// take over the input; the URL is always present for the full text.
    pub fn prompt(&self) -> String {
        let body = self.body.trim();
        let mut prompt = format!(
            "Work on issue #{}: {}\n{}\n",
            self.number, self.title, self.url
        );
        if !body.is_empty() {
            prompt.push('\n');
            let mut taken = String::new();
            for character in body.chars().take(MAX_TASK_BODY_CHARS) {
                taken.push(if character.is_control() && character != '\n' {
                    ' '
                } else {
                    character
                });
            }
            prompt.push_str(taken.trim_end());
            if body.chars().count() > MAX_TASK_BODY_CHARS {
                prompt.push_str(&format!(
                    "\n\n[body cut at {MAX_TASK_BODY_CHARS} characters; read the rest at {}]",
                    self.url
                ));
            }
            prompt.push('\n');
        }
        prompt
    }
}

#[derive(Debug, Clone)]
pub struct TaskPlan {
    pub root: PathBuf,
    pub repo: String,
    pub issue: Issue,
}

pub struct IssueList {
    pub root: PathBuf,
    pub repo: String,
    pub issues: Vec<Issue>,
}

pub fn plan_task(cwd: &Path, number: u64) -> Result<TaskPlan> {
    plan_task_with(cwd, number, &gh_binary())
}

pub(crate) fn plan_task_with(cwd: &Path, number: u64, gh: &Path) -> Result<TaskPlan> {
    let (root, repo) = repo_identity(cwd, gh)?;
    let issue = read_issue_with(&root, &repo, number, gh)?;
    if !issue.state.eq_ignore_ascii_case("OPEN") {
        bail!(
            "issue #{} is {}; only open issues become tasks",
            number,
            issue.state.to_lowercase()
        );
    }
    Ok(TaskPlan { root, repo, issue })
}

pub fn list_open_issues(cwd: &Path, limit: usize) -> Result<IssueList> {
    list_open_issues_with(cwd, limit, &gh_binary())
}

pub(crate) fn list_open_issues_with(cwd: &Path, limit: usize, gh: &Path) -> Result<IssueList> {
    let (root, repo) = repo_identity(cwd, gh)?;
    let limit = limit.clamp(1, MAX_TASK_ISSUES).to_string();
    let output = run_gh(
        &root,
        gh,
        &[
            "issue",
            "list",
            "--repo",
            &repo,
            "--state",
            "open",
            "--limit",
            &limit,
            "--json",
            "number,title,url,body,state,labels",
        ],
    )?;
    let issues = parse_issues(&output)?;
    Ok(IssueList { root, repo, issues })
}

/// True when the origin remote points at a GitLab host, so the task page
/// picks the GitLab reader instead of GitHub for this project.
pub fn origin_is_gitlab(cwd: &Path) -> bool {
    let Ok(root) = crate::worktree::repo_root(cwd) else {
        return false;
    };
    git_text(&root, &["remote", "get-url", "origin"])
        .map(|url| url.to_ascii_lowercase().contains("gitlab"))
        .unwrap_or(false)
}

pub fn plan_gitlab_task(cwd: &Path, iid: u64) -> Result<TaskPlan> {
    plan_gitlab_task_with(cwd, iid, &glab_binary())
}

pub(crate) fn plan_gitlab_task_with(cwd: &Path, iid: u64, glab: &Path) -> Result<TaskPlan> {
    let (root, repo) = gitlab_repo_identity(cwd, glab)?;
    let issue = read_gitlab_issue_with(&root, &repo, iid, glab)?;
    if !issue.state.eq_ignore_ascii_case("opened") && !issue.state.eq_ignore_ascii_case("open") {
        bail!(
            "issue #{} is {}; only open issues become tasks",
            iid,
            issue.state.to_lowercase()
        );
    }
    Ok(TaskPlan { root, repo, issue })
}

pub fn list_gitlab_issues(cwd: &Path, limit: usize) -> Result<IssueList> {
    list_gitlab_issues_with(cwd, limit, &glab_binary())
}

pub(crate) fn list_gitlab_issues_with(cwd: &Path, limit: usize, glab: &Path) -> Result<IssueList> {
    let (root, repo) = gitlab_repo_identity(cwd, glab)?;
    let limit = limit.clamp(1, MAX_TASK_ISSUES).to_string();
    let output = run_glab(
        &root,
        glab,
        &["issue", "list", "-R", &repo, "-F", "json", "-P", &limit],
    )?;
    let issues = parse_gitlab_issues(&output)?;
    Ok(IssueList { root, repo, issues })
}

fn gitlab_repo_identity(cwd: &Path, glab: &Path) -> Result<(PathBuf, String)> {
    let root = crate::worktree::repo_root(cwd).context("a task needs a git repository")?;
    let remotes = git_text(&root, &["remote"])?;
    if !remotes.lines().any(|remote| remote.trim() == "origin") {
        bail!("no origin remote; a task reads the issue from origin");
    }
    let _ = git_text(&root, &["remote", "get-url", "origin"])?;
    let output = run_glab(&root, glab, &["repo", "view", "-F", "json"])?;
    let value: serde_json::Value =
        serde_json::from_slice(&output).context("glab repo view returned invalid JSON")?;
    let repo = value
        .get("path_with_namespace")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
        .context("glab repo view did not return a repository path")?
        .to_string();
    Ok((root, repo))
}

pub(crate) fn read_gitlab_issue_with(
    root: &Path,
    repo: &str,
    iid: u64,
    glab: &Path,
) -> Result<Issue> {
    let output = run_glab(
        root,
        glab,
        &["issue", "view", &iid.to_string(), "-R", repo, "-F", "json"],
    )?;
    let value: serde_json::Value =
        serde_json::from_slice(&output).context("glab issue view returned invalid JSON")?;
    parse_gitlab_issue(&value).context("glab issue view did not return a usable issue")
}

fn run_glab(root: &Path, glab: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let label = format!("{} {}", glab.display(), args.join(" "));
    let output = run_command_with_timeout(glab_command(root, glab, args), &label, GH_TIMEOUT)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    bail!(
        "glab {} failed: {}",
        args.first().copied().unwrap_or("command"),
        if stderr.is_empty() {
            "no error output"
        } else {
            &stderr
        }
    )
}

fn parse_gitlab_issues(output: &[u8]) -> Result<Vec<Issue>> {
    let value: serde_json::Value =
        serde_json::from_slice(output).context("glab issue list returned invalid JSON")?;
    let list = value
        .as_array()
        .context("glab issue list did not return an array")?;
    Ok(list.iter().filter_map(parse_gitlab_issue).collect())
}

fn parse_gitlab_issue(value: &serde_json::Value) -> Option<Issue> {
    let number = value
        .get("iid")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| value.get("number").and_then(serde_json::Value::as_u64))?;
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())?;
    let url = value
        .get("web_url")
        .or_else(|| value.get("url"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let body = value
        .get("description")
        .or_else(|| value.get("body"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("opened")
        .to_string();
    let labels = value
        .get("labels")
        .and_then(serde_json::Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| {
                    label.as_str().map(str::to_string).or_else(|| {
                        label
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Issue {
        number,
        title: title.to_string(),
        url,
        body,
        state,
        labels,
    })
}

/// The origin URL, normalized for display. Empty when origin is absent.
pub fn origin_url(root: &Path) -> String {
    git_text(root, &["remote", "get-url", "origin"])
        .map(|url| remote_url_for_gh(&url))
        .unwrap_or_default()
}

pub fn create_worktree(home: &Path, plan: &TaskPlan) -> Result<WorktreeInfo> {
    create_branch_worktree(home, &plan.root, &format!("issue-{}", plan.issue.number))
}

pub fn create_branch_worktree(home: &Path, root: &Path, branch: &str) -> Result<WorktreeInfo> {
    let run_id = uuid::Uuid::new_v4().to_string();
    crate::worktree::create(home, root, &run_id, branch)
}

pub(crate) fn repo_identity(cwd: &Path, gh: &Path) -> Result<(PathBuf, String)> {
    let root = crate::worktree::repo_root(cwd).context("a task needs a git repository")?;
    let remotes = git_text(&root, &["remote"])?;
    if !remotes.lines().any(|remote| remote.trim() == "origin") {
        bail!("no origin remote; a task reads the issue from origin");
    }
    let url = remote_url_for_gh(&git_text(&root, &["remote", "get-url", "origin"])?);
    let output = run_gh(
        &root,
        gh,
        &["repo", "view", &url, "--json", "nameWithOwner"],
    )?;
    let value: serde_json::Value =
        serde_json::from_slice(&output).context("gh repo view returned invalid JSON")?;
    let repo = value
        .get("nameWithOwner")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
        .context("gh repo view did not return a repository name")?
        .to_string();
    Ok((root, repo))
}

pub(crate) fn read_issue_with(root: &Path, repo: &str, number: u64, gh: &Path) -> Result<Issue> {
    let output = run_gh(
        root,
        gh,
        &[
            "issue",
            "view",
            &number.to_string(),
            "--repo",
            repo,
            "--json",
            "number,title,url,body,state,labels",
        ],
    )?;
    let value: serde_json::Value =
        serde_json::from_slice(&output).context("gh issue view returned invalid JSON")?;
    parse_issue(&value).context("gh issue view did not return a usable issue")
}

fn run_gh(root: &Path, gh: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let label = format!("{} {}", gh.display(), args.join(" "));
    let output = run_command_with_timeout(gh_command(root, gh, args), &label, GH_TIMEOUT)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    bail!(
        "gh {} failed: {}",
        args.first().copied().unwrap_or("command"),
        if stderr.is_empty() {
            "no error output"
        } else {
            &stderr
        }
    )
}

fn parse_issues(output: &[u8]) -> Result<Vec<Issue>> {
    let value: serde_json::Value =
        serde_json::from_slice(output).context("gh issue list returned invalid JSON")?;
    let list = value
        .as_array()
        .context("gh issue list did not return an array")?;
    Ok(list.iter().filter_map(parse_issue).collect())
}

fn parse_issue(value: &serde_json::Value) -> Option<Issue> {
    let number = value.get("number").and_then(serde_json::Value::as_u64)?;
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())?;
    let url = value
        .get("url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let body = value
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("OPEN")
        .to_string();
    let labels = value
        .get("labels")
        .and_then(serde_json::Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| label.get("name").and_then(serde_json::Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(Issue {
        number,
        title: title.to_string(),
        url,
        body,
        state,
        labels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_gh(root: &Path, body: &str) -> PathBuf {
        let path = root.join("fake-gh-task");
        std::fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn repo() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(root.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "task@example.com"]);
        git(&["config", "user.name", "task"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(root.path().join("README.md"), "# task\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        let origin = root.path().to_string_lossy().to_string();
        git(&["remote", "add", "origin", &origin]);
        root
    }

    fn open_issue_gh(root: &Path) -> PathBuf {
        fake_gh(
            root,
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":12,"title":"Fix the parser","url":"https://github.com/example/repo/issues/12","body":"The parser drops tokens.","state":"OPEN","labels":[{"name":"bug"}]}'
  exit 0
fi
exit 1"#,
        )
    }

    #[test]
    fn a_task_reads_an_open_issue_bound_to_origin() {
        let repo = repo();
        let gh = open_issue_gh(repo.path());
        let plan = plan_task_with(repo.path(), 12, &gh).unwrap();
        assert_eq!(plan.repo, "example/repo");
        assert_eq!(plan.issue.number, 12);
        assert_eq!(plan.issue.title, "Fix the parser");
        assert_eq!(plan.issue.labels, vec!["bug".to_string()]);
        let prompt = plan.issue.prompt();
        assert!(
            prompt.contains("Work on issue #12: Fix the parser"),
            "{prompt}"
        );
        assert!(
            prompt.contains("https://github.com/example/repo/issues/12"),
            "{prompt}"
        );
        assert!(prompt.contains("The parser drops tokens."), "{prompt}");
    }

    #[test]
    fn a_closed_issue_and_a_missing_origin_are_refused() {
        let repo = repo();
        let closed = fake_gh(
            repo.path(),
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":12,"title":"Done","url":"u","body":"","state":"CLOSED","labels":[]}'
  exit 0
fi
exit 1"#,
        );
        let error = plan_task_with(repo.path(), 12, &closed).unwrap_err();
        assert!(error.to_string().contains("only open issues"), "{error}");

        let gh = open_issue_gh(repo.path());
        let status = std::process::Command::new("git")
            .args(["remote", "remove", "origin"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        let error = plan_task_with(repo.path(), 12, &gh).unwrap_err();
        assert!(error.to_string().contains("no origin"), "{error}");
    }

    #[test]
    fn the_prompt_bounds_a_long_body_and_marks_the_cut() {
        let issue = Issue {
            number: 7,
            title: "Long".to_string(),
            url: "https://example/7".to_string(),
            body: "z".repeat(MAX_TASK_BODY_CHARS + 50),
            state: "OPEN".to_string(),
            labels: Vec::new(),
        };
        let prompt = issue.prompt();
        assert!(prompt.contains("body cut at"), "{prompt}");
        assert_eq!(prompt.matches('z').count(), MAX_TASK_BODY_CHARS);
    }

    #[test]
    fn open_issues_are_listed_from_the_origin_repository() {
        let repo = repo();
        let gh = fake_gh(
            repo.path(),
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{"number":3,"title":"Add docs","url":"https://example/3","body":"","state":"OPEN","labels":[]},{"number":4,"title":"Fix bug","url":"https://example/4","body":"","state":"OPEN","labels":[{"name":"p1"}]}]'
  exit 0
fi
exit 1"#,
        );
        let list = list_open_issues_with(repo.path(), 10, &gh).unwrap();
        assert_eq!(list.issues.len(), 2);
        assert_eq!(list.issues[0].number, 3);
        assert_eq!(list.issues[1].labels, vec!["p1".to_string()]);
    }

    #[test]
    fn a_task_worktree_is_created_under_baton_home() {
        let repo = repo();
        let gh = open_issue_gh(repo.path());
        let plan = plan_task_with(repo.path(), 12, &gh).unwrap();
        let home = tempfile::tempdir().unwrap();
        let worktree = create_worktree(home.path(), &plan).unwrap();
        assert!(worktree.path.is_dir());
        assert_eq!(
            worktree.repo_root,
            repo.path().canonicalize().unwrap(),
            "the worktree records the canonical repository root"
        );
        assert!(worktree.branch.contains("issue-12"), "{}", worktree.branch);
        assert!(worktree.path.starts_with(home.path()));
        crate::worktree::remove(&worktree).unwrap();
    }

    fn gitlab_gh(repo: &Path, issue_state: &str) -> PathBuf {
        fake_gh(
            repo,
            &format!(
                r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"path_with_namespace":"group/project"}}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{{"iid":21,"title":"Fix the uploader","web_url":"https://gitlab.com/group/project/-/issues/21","description":"uploader drops bytes","state":"{issue_state}","labels":["bug","backend"]}}]'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"iid":21,"title":"Fix the uploader","web_url":"https://gitlab.com/group/project/-/issues/21","description":"uploader drops bytes","state":"{issue_state}","labels":["bug","backend"]}}'
  exit 0
fi
exit 1"#
            ),
        )
    }

    #[test]
    fn a_gitlab_task_lists_and_reads_an_opened_issue() {
        let repo = repo();
        let glab = gitlab_gh(repo.path(), "opened");
        let listed = list_gitlab_issues_with(repo.path(), 10, &glab).unwrap();
        assert_eq!(listed.repo, "group/project");
        assert_eq!(listed.issues.len(), 1);
        assert_eq!(listed.issues[0].number, 21);
        assert_eq!(listed.issues[0].title, "Fix the uploader");
        assert_eq!(
            listed.issues[0].url,
            "https://gitlab.com/group/project/-/issues/21"
        );
        assert_eq!(
            listed.issues[0].labels,
            vec!["bug".to_string(), "backend".to_string()]
        );
        let plan = plan_gitlab_task_with(repo.path(), 21, &glab).unwrap();
        let prompt = plan.issue.prompt();
        assert!(
            prompt.contains("Work on issue #21: Fix the uploader"),
            "{prompt}"
        );
        assert!(prompt.contains("uploader drops bytes"), "{prompt}");
    }

    #[test]
    fn a_closed_gitlab_issue_is_refused() {
        let repo = repo();
        let glab = gitlab_gh(repo.path(), "closed");
        let error = plan_gitlab_task_with(repo.path(), 21, &glab).unwrap_err();
        assert!(error.to_string().contains("only open issues"), "{error}");
    }
}
