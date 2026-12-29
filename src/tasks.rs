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

/// One open pull request or merge request in the Tasks table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub draft: bool,
    pub review: String,
    pub reviewers: Vec<String>,
    pub checks: String,
    pub merge: String,
    pub updated_at: String,
}

pub struct PullRequestList {
    pub root: PathBuf,
    pub repo: String,
    pub pull_requests: Vec<PullRequest>,
}

/// Origin repository binding resolved once for both issue and pull request
/// reads. `repo` is the display slug; `cli_repo` carries the host when `gh`
/// reported one so a GitHub Enterprise origin cannot resolve on github.com.
#[derive(Debug, Clone)]
pub(crate) struct RepoIdentity {
    pub root: PathBuf,
    pub repo: String,
    pub cli_repo: String,
}

pub(crate) struct TaskLists {
    pub repo: String,
    pub issues: Result<Vec<Issue>>,
    pub pull_requests: Result<Vec<PullRequest>>,
}

pub fn plan_task(cwd: &Path, number: u64) -> Result<TaskPlan> {
    plan_task_with(cwd, number, &gh_binary())
}

pub(crate) fn plan_task_with(cwd: &Path, number: u64, gh: &Path) -> Result<TaskPlan> {
    let identity = repo_identity(cwd, gh)?;
    let issue = read_issue_with(&identity.root, &identity.cli_repo, number, gh)?;
    if !issue.state.eq_ignore_ascii_case("OPEN") {
        bail!(
            "issue #{} is {}; only open issues become tasks",
            number,
            issue.state.to_lowercase()
        );
    }
    Ok(TaskPlan {
        root: identity.root,
        repo: identity.repo,
        issue,
    })
}

pub fn list_open_issues(cwd: &Path, limit: usize) -> Result<IssueList> {
    list_open_issues_with(cwd, limit, &gh_binary())
}

pub(crate) fn list_open_issues_with(cwd: &Path, limit: usize, gh: &Path) -> Result<IssueList> {
    let identity = repo_identity(cwd, gh)?;
    let issues = list_open_issues_at_with(&identity.root, &identity.cli_repo, limit, gh)?;
    Ok(IssueList {
        root: identity.root,
        repo: identity.repo,
        issues,
    })
}

fn list_open_issues_at_with(
    root: &Path,
    repo: &str,
    limit: usize,
    gh: &Path,
) -> Result<Vec<Issue>> {
    let limit = limit.clamp(1, MAX_TASK_ISSUES).to_string();
    let output = run_gh(
        root,
        gh,
        &[
            "issue",
            "list",
            "--repo",
            repo,
            "--state",
            "open",
            "--limit",
            &limit,
            "--json",
            "number,title,url,body,state,labels",
        ],
    )?;
    parse_issues(&output)
}

pub fn list_open_pull_requests(cwd: &Path, limit: usize) -> Result<PullRequestList> {
    list_open_pull_requests_with(cwd, limit, &gh_binary())
}

pub(crate) fn list_open_pull_requests_with(
    cwd: &Path,
    limit: usize,
    gh: &Path,
) -> Result<PullRequestList> {
    let identity = repo_identity(cwd, gh)?;
    let pull_requests =
        list_open_pull_requests_at_with(&identity.root, &identity.cli_repo, limit, gh)?;
    Ok(PullRequestList {
        root: identity.root,
        repo: identity.repo,
        pull_requests,
    })
}

fn list_open_pull_requests_at_with(
    root: &Path,
    repo: &str,
    limit: usize,
    gh: &Path,
) -> Result<Vec<PullRequest>> {
    let limit = limit.clamp(1, MAX_TASK_ISSUES).to_string();
    let output = run_gh(
        root,
        gh,
        &[
            "pr",
            "list",
            "--repo",
            repo,
            "--state",
            "open",
            "--limit",
            &limit,
            "--json",
            "number,title,url,state,isDraft,reviewDecision,reviewRequests,latestReviews,mergeStateStatus,mergeable,statusCheckRollup,updatedAt",
        ],
    )?;
    parse_github_pull_requests(&output)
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
    let identity = gitlab_repo_identity(cwd, glab)?;
    let issue = read_gitlab_issue_with(&identity.root, &identity.cli_repo, iid, glab)?;
    if !issue.state.eq_ignore_ascii_case("opened") && !issue.state.eq_ignore_ascii_case("open") {
        bail!(
            "issue #{} is {}; only open issues become tasks",
            iid,
            issue.state.to_lowercase()
        );
    }
    Ok(TaskPlan {
        root: identity.root,
        repo: identity.repo,
        issue,
    })
}

pub fn list_gitlab_issues(cwd: &Path, limit: usize) -> Result<IssueList> {
    list_gitlab_issues_with(cwd, limit, &glab_binary())
}

pub(crate) fn list_gitlab_issues_with(cwd: &Path, limit: usize, glab: &Path) -> Result<IssueList> {
    let identity = gitlab_repo_identity(cwd, glab)?;
    let issues = list_gitlab_issues_at_with(&identity.root, &identity.cli_repo, limit, glab)?;
    Ok(IssueList {
        root: identity.root,
        repo: identity.repo,
        issues,
    })
}

fn list_gitlab_issues_at_with(
    root: &Path,
    repo: &str,
    limit: usize,
    glab: &Path,
) -> Result<Vec<Issue>> {
    let limit = limit.clamp(1, MAX_TASK_ISSUES).to_string();
    let output = run_glab(
        root,
        glab,
        &["issue", "list", "-R", repo, "-F", "json", "-P", &limit],
    )?;
    parse_gitlab_issues(&output)
}

pub fn list_gitlab_merge_requests(cwd: &Path, limit: usize) -> Result<PullRequestList> {
    list_gitlab_merge_requests_with(cwd, limit, &glab_binary())
}

pub(crate) fn list_gitlab_merge_requests_with(
    cwd: &Path,
    limit: usize,
    glab: &Path,
) -> Result<PullRequestList> {
    let identity = gitlab_repo_identity(cwd, glab)?;
    let pull_requests =
        list_gitlab_merge_requests_at_with(&identity.root, &identity.cli_repo, limit, glab)?;
    Ok(PullRequestList {
        root: identity.root,
        repo: identity.repo,
        pull_requests,
    })
}

fn list_gitlab_merge_requests_at_with(
    root: &Path,
    repo: &str,
    limit: usize,
    glab: &Path,
) -> Result<Vec<PullRequest>> {
    let limit = limit.clamp(1, MAX_TASK_ISSUES).to_string();
    let output = run_glab(
        root,
        glab,
        &["mr", "list", "-R", repo, "-F", "json", "-P", &limit],
    )?;
    parse_gitlab_merge_requests(&output)
}

fn gitlab_repo_identity(cwd: &Path, glab: &Path) -> Result<RepoIdentity> {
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
    Ok(RepoIdentity {
        root,
        cli_repo: repo.clone(),
        repo,
    })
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

fn parse_gitlab_merge_requests(output: &[u8]) -> Result<Vec<PullRequest>> {
    let value: serde_json::Value =
        serde_json::from_slice(output).context("glab mr list returned invalid JSON")?;
    let list = value
        .as_array()
        .context("glab mr list did not return an array")?;
    Ok(list.iter().filter_map(parse_gitlab_merge_request).collect())
}

fn parse_gitlab_merge_request(value: &serde_json::Value) -> Option<PullRequest> {
    let number = value
        .get("iid")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| value.get("number").and_then(serde_json::Value::as_u64))?;
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())?
        .to_string();
    let url = value
        .get("web_url")
        .or_else(|| value.get("url"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("opened")
        .to_string();
    let draft = value
        .get("draft")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        || value
            .get("work_in_progress")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        || title
            .get(..6)
            .map(|prefix| prefix.eq_ignore_ascii_case("draft:"))
            .unwrap_or(false)
        || title
            .get(..4)
            .map(|prefix| prefix.eq_ignore_ascii_case("wip:"))
            .unwrap_or(false);
    let review = gitlab_review(value);
    let reviewers = gitlab_reviewers(value);
    let checks = gitlab_checks(value);
    let merge = gitlab_merge(value, draft, review, checks);
    let updated_at = value
        .get("updated_at")
        .or_else(|| value.get("updatedAt"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    Some(PullRequest {
        number,
        title,
        url,
        state,
        draft,
        review: review.to_string(),
        reviewers,
        checks: checks.to_string(),
        merge: merge.to_string(),
        updated_at,
    })
}

fn gitlab_review(value: &serde_json::Value) -> &'static str {
    let detailed = value
        .get("detailed_merge_status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if detailed == "requested_changes" {
        return "changes_requested";
    }
    if value
        .get("approved")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return "approved";
    }
    if detailed == "not_approved" {
        return "review_required";
    }
    "none"
}

fn gitlab_reviewers(value: &serde_json::Value) -> Vec<String> {
    let mut reviewers = Vec::new();
    if let Some(items) = value.get("reviewers").and_then(serde_json::Value::as_array) {
        for item in items {
            let name = item
                .as_str()
                .or_else(|| item.get("name").and_then(serde_json::Value::as_str))
                .or_else(|| item.get("username").and_then(serde_json::Value::as_str))
                .or_else(|| item.get("login").and_then(serde_json::Value::as_str));
            if let Some(name) = name {
                push_unique_name(&mut reviewers, name);
            }
        }
    }
    reviewers
}

fn gitlab_checks(value: &serde_json::Value) -> &'static str {
    let pipeline = value.get("head_pipeline").or_else(|| value.get("pipeline"));
    let status = pipeline
        .and_then(|pipeline| pipeline.get("status"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            value
                .get("pipeline_status")
                .and_then(serde_json::Value::as_str)
        })
        .unwrap_or_default()
        .to_ascii_lowercase();
    if status.is_empty() {
        let detailed = value
            .get("detailed_merge_status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        return match detailed.as_str() {
            "ci_still_running" => "pending",
            "ci_must_pass"
            | "security_policy_pipeline_check"
            | "status_checks_must_pass"
            | "external_status_checks" => "required",
            _ => "none",
        };
    }
    match status.as_str() {
        "success" => "passing",
        "failed" | "action_required" => "failing",
        "canceled" | "cancelled" | "canceling" => "cancelled",
        "created"
        | "waiting_for_callback"
        | "waiting_for_resource"
        | "preparing"
        | "pending"
        | "running"
        | "scheduled" => "pending",
        "manual" => {
            let detailed = value
                .get("detailed_merge_status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let has_conflicts = value
                .get("has_conflicts")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if detailed.eq_ignore_ascii_case("mergeable") && !has_conflicts {
                "neutral"
            } else {
                "pending"
            }
        }
        "skipped" => "neutral",
        _ => "none",
    }
}

fn gitlab_merge(
    value: &serde_json::Value,
    draft: bool,
    review: &str,
    checks: &str,
) -> &'static str {
    let detailed = value
        .get("detailed_merge_status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let merge_status = value
        .get("merge_status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let has_conflicts = value
        .get("has_conflicts")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if has_conflicts
        || merge_status == "cannot_be_merged"
        || detailed.contains("conflict")
        || detailed == "broken_status"
    {
        return "conflicts";
    }
    match review {
        "changes_requested" => return "changes_requested",
        "review_required" => return "review_required",
        _ => {}
    }
    if draft || detailed == "draft_status" {
        return "draft";
    }
    match detailed.as_str() {
        "mergeable" => match checks {
            "failing" => "checks_failing",
            "action_required" => "checks_action_required",
            "pending" => "checks_pending",
            "cancelled" => "checks_cancelled",
            _ => "ready",
        },
        "ci_must_pass" | "security_policy_pipeline_check" => match checks {
            "failing" => "checks_failing",
            "action_required" => "checks_action_required",
            "pending" => "checks_pending",
            "cancelled" => "checks_cancelled",
            _ => "checks_required",
        },
        "ci_still_running" => "checks_pending",
        "not_approved" => "review_required",
        "checking" | "unchecked" | "preparing" | "approvals_syncing" => "checking",
        "discussions_not_resolved"
        | "blocked_status"
        | "merge_request_blocked"
        | "status_checks_must_pass"
        | "external_status_checks"
        | "policies_denied"
        | "security_policy_violations"
        | "locked_paths"
        | "locked_lfs_files"
        | "jira_association_missing"
        | "title_regex"
        | "not_open"
        | "commits_status"
        | "merge_time" => "blocked",
        "draft_status" => "draft",
        "behind" | "need_rebase" | "not_fast_forward" => "behind",
        _ if detailed.is_empty() && merge_status == "can_be_merged" => "ready",
        _ => "unknown",
    }
}

fn push_unique_name(names: &mut Vec<String>, name: &str) {
    let name = name.trim();
    if name.is_empty() || names.iter().any(|seen| seen.eq_ignore_ascii_case(name)) {
        return;
    }
    names.push(name.to_string());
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

fn github_repo_cli(repo: &str, url: Option<&str>) -> String {
    let Some(url) = url.map(str::trim).filter(|url| !url.is_empty()) else {
        return repo.to_string();
    };
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default().trim();
    if host.is_empty() {
        repo.to_string()
    } else {
        format!("{host}/{repo}")
    }
}

pub(crate) fn repo_identity(cwd: &Path, gh: &Path) -> Result<RepoIdentity> {
    let root = crate::worktree::repo_root(cwd).context("a task needs a git repository")?;
    let remotes = git_text(&root, &["remote"])?;
    if !remotes.lines().any(|remote| remote.trim() == "origin") {
        bail!("no origin remote; a task reads the issue from origin");
    }
    let url = remote_url_for_gh(&git_text(&root, &["remote", "get-url", "origin"])?);
    let output = run_gh(
        &root,
        gh,
        &["repo", "view", &url, "--json", "nameWithOwner,url"],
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
    let cli_repo = github_repo_cli(&repo, value.get("url").and_then(serde_json::Value::as_str));
    Ok(RepoIdentity {
        root,
        cli_repo,
        repo,
    })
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

fn task_read_result<T>(joined: std::thread::Result<Result<T>>, label: &str) -> Result<T> {
    match joined {
        Ok(result) => result,
        Err(_) => bail!("{label} panicked"),
    }
}

/// Resolve the origin once, then read issues and pull or merge requests in
/// parallel so the added listing cannot stack a second timeout behind the
/// issue read.
pub(crate) fn list_tasks_for_origin(cwd: &Path, limit: usize, gitlab: bool) -> Result<TaskLists> {
    list_tasks_for_origin_with(cwd, limit, gitlab, &gh_binary(), &glab_binary())
}

fn list_tasks_for_origin_with(
    cwd: &Path,
    limit: usize,
    gitlab: bool,
    gh: &Path,
    glab: &Path,
) -> Result<TaskLists> {
    if gitlab {
        let identity = gitlab_repo_identity(cwd, glab)?;
        let (issues, pull_requests) = std::thread::scope(|scope| {
            let issues = scope.spawn(|| {
                list_gitlab_issues_at_with(&identity.root, &identity.cli_repo, limit, glab)
            });
            let pull_requests = scope.spawn(|| {
                list_gitlab_merge_requests_at_with(&identity.root, &identity.cli_repo, limit, glab)
            });
            (issues.join(), pull_requests.join())
        });
        return Ok(TaskLists {
            repo: identity.repo,
            issues: task_read_result(issues, "GitLab issue list"),
            pull_requests: task_read_result(pull_requests, "GitLab merge request list"),
        });
    }
    let identity = repo_identity(cwd, gh)?;
    let (issues, pull_requests) = std::thread::scope(|scope| {
        let issues =
            scope.spawn(|| list_open_issues_at_with(&identity.root, &identity.cli_repo, limit, gh));
        let pull_requests = scope.spawn(|| {
            list_open_pull_requests_at_with(&identity.root, &identity.cli_repo, limit, gh)
        });
        (issues.join(), pull_requests.join())
    });
    Ok(TaskLists {
        repo: identity.repo,
        issues: task_read_result(issues, "GitHub issue list"),
        pull_requests: task_read_result(pull_requests, "GitHub pull request list"),
    })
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

fn parse_github_pull_requests(output: &[u8]) -> Result<Vec<PullRequest>> {
    let value: serde_json::Value =
        serde_json::from_slice(output).context("gh pr list returned invalid JSON")?;
    let list = value
        .as_array()
        .context("gh pr list did not return an array")?;
    Ok(list.iter().filter_map(parse_github_pull_request).collect())
}

fn parse_github_pull_request(value: &serde_json::Value) -> Option<PullRequest> {
    let number = value.get("number").and_then(serde_json::Value::as_u64)?;
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())?
        .to_string();
    let url = value
        .get("url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("OPEN")
        .to_string();
    let draft = value
        .get("isDraft")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        || state.eq_ignore_ascii_case("draft");
    let review = github_review(value);
    let reviewers = github_reviewers(value);
    let checks = github_checks(value);
    let merge = github_merge(value, draft, review, checks);
    let updated_at = value
        .get("updatedAt")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    Some(PullRequest {
        number,
        title,
        url,
        state,
        draft,
        review: review.to_string(),
        reviewers,
        checks: checks.to_string(),
        merge: merge.to_string(),
        updated_at,
    })
}

fn github_review(value: &serde_json::Value) -> &'static str {
    match value
        .get("reviewDecision")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_uppercase()
        .as_str()
    {
        "APPROVED" => "approved",
        "CHANGES_REQUESTED" => "changes_requested",
        "REVIEW_REQUIRED" => "review_required",
        _ => "none",
    }
}

fn github_reviewers(value: &serde_json::Value) -> Vec<String> {
    let mut reviewers = Vec::new();
    if let Some(requests) = value
        .get("reviewRequests")
        .and_then(serde_json::Value::as_array)
    {
        for request in requests {
            let name = request
                .get("login")
                .and_then(serde_json::Value::as_str)
                .or_else(|| request.get("name").and_then(serde_json::Value::as_str))
                .or_else(|| request.get("slug").and_then(serde_json::Value::as_str));
            if let Some(name) = name {
                push_unique_name(&mut reviewers, name);
            }
        }
    }
    if let Some(reviews) = value
        .get("latestReviews")
        .and_then(serde_json::Value::as_array)
    {
        for review in reviews {
            let author = review.get("author");
            let name = author
                .and_then(|author| author.get("login"))
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    author
                        .and_then(|author| author.get("name"))
                        .and_then(serde_json::Value::as_str)
                });
            if let Some(name) = name {
                push_unique_name(&mut reviewers, name);
            }
        }
    }
    reviewers
}

fn github_checks(value: &serde_json::Value) -> &'static str {
    let Some(items) = value
        .get("statusCheckRollup")
        .and_then(serde_json::Value::as_array)
    else {
        return "none";
    };
    if items.is_empty() {
        return "none";
    }
    let mut failing = false;
    let mut action_required = false;
    let mut pending = false;
    let mut cancelled = false;
    let mut passed = false;
    let mut neutral = false;
    for item in items {
        let conclusion = item
            .get("conclusion")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_ascii_uppercase();
        if !conclusion.is_empty() && conclusion != "NULL" {
            match conclusion.as_str() {
                "SUCCESS" | "SKIPPED" => passed = true,
                "NEUTRAL" => neutral = true,
                "CANCELLED" | "CANCELED" => cancelled = true,
                "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "ERROR" | "STALE" => {
                    failing = true
                }
                "ACTION_REQUIRED" => action_required = true,
                _ => pending = true,
            }
            continue;
        }
        let status = item
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_ascii_uppercase();
        if status == "COMPLETED" {
            neutral = true;
            continue;
        }
        let state = item
            .get("state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_ascii_uppercase();
        if !state.is_empty() && state != "NULL" {
            match state.as_str() {
                "SUCCESS" | "SKIPPED" => passed = true,
                "NEUTRAL" => neutral = true,
                "FAILURE" | "ERROR" | "STARTUP_FAILURE" | "STALE" => failing = true,
                "CANCELLED" | "CANCELED" => cancelled = true,
                "ACTION_REQUIRED" => action_required = true,
                _ => pending = true,
            }
            continue;
        }
        pending = true;
    }
    if failing {
        "failing"
    } else if action_required {
        "action_required"
    } else if pending {
        "pending"
    } else if cancelled {
        "cancelled"
    } else if passed {
        "passing"
    } else if neutral {
        "neutral"
    } else {
        "none"
    }
}

fn github_merge(
    value: &serde_json::Value,
    draft: bool,
    review: &str,
    checks: &str,
) -> &'static str {
    let mergeable = value
        .get("mergeable")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let state = value
        .get("mergeStateStatus")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_uppercase();
    if mergeable == "CONFLICTING" || state == "DIRTY" {
        return "conflicts";
    }
    match review {
        "changes_requested" => return "changes_requested",
        "review_required" => return "review_required",
        _ => {}
    }
    if draft || state == "DRAFT" {
        return "draft";
    }
    match state.as_str() {
        "BEHIND" => "behind",
        "CLEAN" | "HAS_HOOKS" | "UNSTABLE" => match checks {
            "failing" => "checks_failing",
            "action_required" => "checks_action_required",
            "pending" => "checks_pending",
            "cancelled" => "checks_cancelled",
            _ => "ready",
        },
        "BLOCKED" => match checks {
            "failing" => "checks_failing",
            "action_required" => "checks_action_required",
            "pending" => "checks_pending",
            "cancelled" => "checks_cancelled",
            _ => "blocked",
        },
        _ if mergeable == "MERGEABLE" && state.is_empty() => match checks {
            "failing" => "checks_failing",
            "action_required" => "checks_action_required",
            "pending" => "checks_pending",
            "cancelled" => "checks_cancelled",
            _ => "ready",
        },
        _ => "unknown",
    }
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
  printf '%s\n' '{"nameWithOwner":"example/repo","url":"https://github.com/example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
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
  printf '%s\n' '{"nameWithOwner":"example/repo","url":"https://github.com/example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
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
  printf '%s\n' '{"nameWithOwner":"example/repo","url":"https://github.com/example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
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
    fn github_repo_cli_keeps_the_origin_host() {
        assert_eq!(
            github_repo_cli("example/repo", Some("https://github.com/example/repo")),
            "github.com/example/repo"
        );
        assert_eq!(
            github_repo_cli("example/repo", Some("https://ghe.example.com/example/repo")),
            "ghe.example.com/example/repo"
        );
        assert_eq!(github_repo_cli("example/repo", None), "example/repo");
        assert_eq!(github_repo_cli("example/repo", Some("  ")), "example/repo");
    }

    #[cfg(unix)]
    #[test]
    fn task_lists_read_issues_and_pull_requests_concurrently_with_one_repo_lookup() {
        let repo = repo();
        let calls = repo.path().join("gh-calls");
        let issue_started = repo.path().join("issue-started");
        let pr_started = repo.path().join("pr-started");
        let gh = fake_gh(
            repo.path(),
            &format!(
                r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' "$*" >> '{calls}'
  printf '%s\n' '{{"nameWithOwner":"example/repo","url":"https://ghe.example.com/example/repo"}}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  printf '%s\n' "$*" >> '{calls}'
  case " $* " in *" --repo ghe.example.com/example/repo "*) ;; *) exit 1 ;; esac
  : > '{issue_started}'
  i=0
  while [ ! -f '{pr_started}' ]; do
    i=$((i + 1))
    [ "$i" -gt 100 ] && exit 1
    sleep 0.05
  done
  printf '%s\n' '[{{"number":3,"title":"Add docs","url":"https://ghe.example.com/example/repo/issues/3","body":"","state":"OPEN","labels":[]}}]'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  printf '%s\n' "$*" >> '{calls}'
  case " $* " in *" --repo ghe.example.com/example/repo "*) ;; *) exit 1 ;; esac
  : > '{pr_started}'
  i=0
  while [ ! -f '{issue_started}' ]; do
    i=$((i + 1))
    [ "$i" -gt 100 ] && exit 1
    sleep 0.05
  done
  printf '%s\n' '[{{"number":34,"title":"Wire PR tab","url":"https://ghe.example.com/example/repo/pull/34","state":"OPEN"}}]'
  exit 0
fi
exit 1"#,
                calls = calls.display(),
                issue_started = issue_started.display(),
                pr_started = pr_started.display(),
            ),
        );
        let lists = list_tasks_for_origin_with(repo.path(), 10, false, &gh, &gh).unwrap();
        assert_eq!(lists.repo, "example/repo");
        let issues = lists.issues.unwrap();
        let pull_requests = lists.pull_requests.unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].number, 3);
        assert_eq!(pull_requests.len(), 1);
        assert_eq!(pull_requests[0].number, 34);
        let log = std::fs::read_to_string(&calls).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.starts_with("repo view "))
                .count(),
            1,
            "{log}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("issue list --repo ghe.example.com/example/repo ")),
            "{log}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("pr list --repo ghe.example.com/example/repo ")),
            "{log}"
        );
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

    #[test]
    fn open_pull_requests_report_review_checks_and_merge_state() {
        let repo = repo();
        let gh = fake_gh(
            repo.path(),
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo","url":"https://github.com/example/repo"}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
  printf '%s\n' '[{"number":34,"title":"Wire PR tab","url":"https://example/pull/34","state":"OPEN","isDraft":false,"reviewDecision":"APPROVED","reviewRequests":[],"latestReviews":[{"author":{"login":"maya"},"state":"APPROVED"}],"mergeStateStatus":"CLEAN","mergeable":"MERGEABLE","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"},{"state":"SUCCESS"}],"updatedAt":"2026-12-25T00:00:00Z"},{"number":33,"title":"Draft parser","url":"https://example/pull/33","state":"OPEN","isDraft":true,"reviewDecision":"CHANGES_REQUESTED","reviewRequests":[{"login":"lee"}],"mergeStateStatus":"DIRTY","mergeable":"CONFLICTING","statusCheckRollup":[{"status":"COMPLETED","conclusion":"FAILURE"}],"updatedAt":"2026-12-24T23:00:00Z"},{"number":32,"title":"Minimal PR","url":"https://example/pull/32"}]'
  exit 0
fi
exit 1"#,
        );
        let list = list_open_pull_requests_with(repo.path(), 10, &gh).unwrap();
        assert_eq!(list.repo, "example/repo");
        assert_eq!(list.pull_requests.len(), 3);

        let ready = &list.pull_requests[0];
        assert_eq!(ready.number, 34);
        assert_eq!(ready.title, "Wire PR tab");
        assert!(!ready.draft);
        assert_eq!(ready.review, "approved");
        assert_eq!(ready.reviewers, vec!["maya".to_string()]);
        assert_eq!(ready.checks, "passing");
        assert_eq!(ready.merge, "ready");
        assert_eq!(ready.updated_at, "2026-12-25T00:00:00Z");

        let blocked = &list.pull_requests[1];
        assert_eq!(blocked.number, 33);
        assert!(blocked.draft);
        assert_eq!(blocked.review, "changes_requested");
        assert_eq!(blocked.reviewers, vec!["lee".to_string()]);
        assert_eq!(blocked.checks, "failing");
        assert_eq!(blocked.merge, "conflicts");

        let minimal = &list.pull_requests[2];
        assert_eq!(minimal.number, 32);
        assert_eq!(minimal.review, "none");
        assert!(minimal.reviewers.is_empty());
        assert_eq!(minimal.checks, "none");
        assert_eq!(minimal.merge, "unknown");
        assert_eq!(minimal.updated_at, "");
    }

    #[test]
    fn github_checks_and_merge_blocks_explain_why_a_pr_cannot_merge() {
        let blocked = serde_json::json!({
            "mergeStateStatus": "BLOCKED",
            "mergeable": "MERGEABLE",
            "statusCheckRollup": [
                {"status": "IN_PROGRESS", "conclusion": null},
                {"status": "COMPLETED", "conclusion": "SUCCESS"}
            ]
        });
        assert_eq!(github_checks(&blocked), "pending");
        assert_eq!(
            github_merge(&blocked, false, "review_required", "pending"),
            "review_required"
        );
        assert_eq!(
            github_merge(&blocked, false, "none", "failing"),
            "checks_failing"
        );
        let unstable = serde_json::json!({"mergeStateStatus": "UNSTABLE"});
        assert_eq!(
            github_merge(&unstable, false, "none", "failing"),
            "checks_failing"
        );
        assert_eq!(github_checks(&serde_json::json!({})), "none");

        let rollup = |items: serde_json::Value| serde_json::json!({"statusCheckRollup": items});
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "ACTION_REQUIRED"}
            ]))),
            "action_required"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "SUCCESS"},
                {"status": "COMPLETED", "conclusion": "ACTION_REQUIRED"},
                {"status": "IN_PROGRESS", "conclusion": null}
            ]))),
            "action_required"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "SUCCESS"},
                {"status": "COMPLETED", "conclusion": "CANCELLED"}
            ]))),
            "cancelled"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "SUCCESS"},
                {"status": "COMPLETED", "conclusion": "SKIPPED"}
            ]))),
            "passing"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "ACTION_REQUIRED"},
                {"status": "COMPLETED", "conclusion": "FAILURE"}
            ]))),
            "failing"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "STALE"}
            ]))),
            "failing"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "NEUTRAL"}
            ]))),
            "neutral"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": ""}
            ]))),
            "neutral"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([
                {"status": "COMPLETED", "conclusion": "CANCELLED"}
            ]))),
            "cancelled"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([{"state": "SUCCESS"}]))),
            "passing"
        );
        assert_eq!(
            github_checks(&rollup(serde_json::json!([{"state": "FAILURE"}]))),
            "failing"
        );

        let clean = serde_json::json!({"mergeStateStatus": "CLEAN", "mergeable": "MERGEABLE"});
        assert_eq!(
            github_merge(&clean, false, "approved", "pending"),
            "checks_pending"
        );
        assert_eq!(
            github_merge(&clean, false, "approved", "action_required"),
            "checks_action_required"
        );
        assert_eq!(
            github_merge(&clean, false, "approved", "cancelled"),
            "checks_cancelled"
        );
        assert_eq!(github_merge(&clean, true, "none", "passing"), "draft");
        assert_eq!(
            github_merge(&clean, false, "review_required", "passing"),
            "review_required"
        );
        assert_eq!(
            github_merge(
                &serde_json::json!({"mergeStateStatus": "DIRTY", "mergeable": "CONFLICTING"}),
                true,
                "changes_requested",
                "failing"
            ),
            "conflicts"
        );
    }

    #[test]
    fn gitlab_statuses_match_checks_review_and_merge_blockers() {
        let conflicts = serde_json::json!({
            "detailed_merge_status": "requested_changes",
            "has_conflicts": true,
            "head_pipeline": {"status": "running"},
            "reviewers": [{"name": "Rin"}]
        });
        assert_eq!(gitlab_review(&conflicts), "changes_requested");
        assert_eq!(gitlab_reviewers(&conflicts), vec!["Rin".to_string()]);
        assert_eq!(gitlab_checks(&conflicts), "pending");
        assert_eq!(
            gitlab_merge(&conflicts, false, "changes_requested", "pending"),
            "conflicts"
        );

        let manual = serde_json::json!({
            "detailed_merge_status": "mergeable",
            "head_pipeline": {"status": "manual"}
        });
        assert_eq!(gitlab_checks(&manual), "neutral");
        assert_eq!(gitlab_merge(&manual, false, "none", "neutral"), "ready");
        assert_eq!(
            gitlab_checks(&serde_json::json!({"head_pipeline": {"status": "scheduled"}})),
            "pending"
        );
        assert_eq!(
            gitlab_checks(&serde_json::json!({"head_pipeline": {"status": "canceling"}})),
            "cancelled"
        );
        assert_eq!(
            gitlab_checks(&serde_json::json!({"head_pipeline": {"status": "action_required"}})),
            "failing"
        );
        assert_eq!(
            gitlab_merge(
                &serde_json::json!({"detailed_merge_status": "discussions_not_resolved"}),
                false,
                "none",
                "passing"
            ),
            "blocked"
        );
        assert_eq!(
            gitlab_merge(
                &serde_json::json!({"detailed_merge_status": "need_rebase"}),
                false,
                "none",
                "passing"
            ),
            "behind"
        );
        assert_eq!(
            gitlab_merge(
                &serde_json::json!({"detailed_merge_status": "status_checks_must_pass"}),
                false,
                "none",
                "pending"
            ),
            "blocked"
        );
        assert_eq!(
            gitlab_merge(
                &serde_json::json!({"detailed_merge_status": "broken_status"}),
                false,
                "none",
                "passing"
            ),
            "conflicts"
        );
        assert_eq!(
            gitlab_merge(
                &serde_json::json!({"detailed_merge_status": "status_checks_must_pass"}),
                false,
                "none",
                "required"
            ),
            "blocked"
        );
        assert_eq!(
            gitlab_merge(
                &serde_json::json!({"detailed_merge_status": "checking"}),
                false,
                "none",
                "none"
            ),
            "checking"
        );
    }

    #[test]
    fn gitlab_list_rows_without_a_pipeline_do_not_claim_checks_failed() {
        let must_pass = serde_json::json!({
            "detailed_merge_status": "ci_must_pass",
            "merge_status": "can_be_merged",
            "reviewers": [{"name": "Maya"}]
        });
        assert_eq!(gitlab_checks(&must_pass), "required");
        assert_eq!(
            gitlab_merge(&must_pass, false, "none", "required"),
            "checks_required"
        );

        let running = serde_json::json!({"detailed_merge_status": "ci_still_running"});
        assert_eq!(gitlab_checks(&running), "pending");
        assert_eq!(
            gitlab_merge(&running, false, "none", "pending"),
            "checks_pending"
        );

        let status_checks = serde_json::json!({"detailed_merge_status": "status_checks_must_pass"});
        assert_eq!(gitlab_checks(&status_checks), "required");
        assert_eq!(
            gitlab_merge(&status_checks, false, "none", "required"),
            "blocked"
        );

        let failed_pipeline = serde_json::json!({
            "detailed_merge_status": "ci_must_pass",
            "head_pipeline": {"status": "failed"}
        });
        assert_eq!(gitlab_checks(&failed_pipeline), "failing");
        assert_eq!(
            gitlab_merge(&failed_pipeline, false, "none", "failing"),
            "checks_failing"
        );
    }

    #[test]
    fn pull_request_reads_can_skip_repo_identity_when_it_is_already_known() {
        let repo = repo();
        let gh = fake_gh(
            repo.path(),
            r#"if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{"number":34,"title":"Wire PR tab","url":"https://example/pull/34","state":"OPEN"}]'
  exit 0
fi
exit 1"#,
        );
        let pull_requests =
            list_open_pull_requests_at_with(repo.path(), "example/repo", 10, &gh).unwrap();
        assert_eq!(pull_requests.len(), 1);
        assert_eq!(pull_requests[0].number, 34);
    }

    #[test]
    fn gitlab_merge_requests_report_pipeline_reviewers_and_merge_state() {
        let repo = repo();
        let glab = fake_gh(
            repo.path(),
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"path_with_namespace":"group/project"}'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{"iid":41,"title":"Ship merge requests","web_url":"https://gitlab.com/group/project/-/merge_requests/41","state":"opened","draft":false,"reviewers":[{"name":"Maya"},{"username":"lee"}],"detailed_merge_status":"ci_must_pass","merge_status":"can_be_merged","head_pipeline":{"status":"failed"},"updated_at":"2026-12-25T00:00:00Z"},{"iid":42,"title":"Draft merge request","web_url":"https://gitlab.com/group/project/-/merge_requests/42","state":"opened","draft":true,"reviewers":["Rin"],"detailed_merge_status":"not_approved","has_conflicts":true,"head_pipeline":{"status":"success"},"updated_at":"2026-12-24T23:00:00Z"},{"iid":43,"title":"Minimal merge request","web_url":"https://gitlab.com/group/project/-/merge_requests/43"},{"iid":44,"title":"Need a CI run","web_url":"https://gitlab.com/group/project/-/merge_requests/44","state":"opened","draft":false,"reviewers":[{"name":"Maya"}],"detailed_merge_status":"ci_must_pass","merge_status":"can_be_merged","updated_at":"2026-12-24T22:00:00Z"}]'
  exit 0
fi
exit 1"#,
        );
        let list = list_gitlab_merge_requests_with(repo.path(), 10, &glab).unwrap();
        assert_eq!(list.repo, "group/project");
        assert_eq!(list.pull_requests.len(), 4);

        let failing = &list.pull_requests[0];
        assert_eq!(failing.number, 41);
        assert_eq!(failing.review, "none");
        assert_eq!(
            failing.reviewers,
            vec!["Maya".to_string(), "lee".to_string()]
        );
        assert_eq!(failing.checks, "failing");
        assert_eq!(failing.merge, "checks_failing");

        let conflict = &list.pull_requests[1];
        assert!(conflict.draft);
        assert_eq!(conflict.review, "review_required");
        assert_eq!(conflict.reviewers, vec!["Rin".to_string()]);
        assert_eq!(conflict.checks, "passing");
        assert_eq!(conflict.merge, "conflicts");

        let minimal = &list.pull_requests[2];
        assert_eq!(minimal.review, "none");
        assert_eq!(minimal.checks, "none");
        assert_eq!(minimal.merge, "unknown");

        let list_only = &list.pull_requests[3];
        assert_eq!(list_only.review, "none");
        assert_eq!(list_only.reviewers, vec!["Maya".to_string()]);
        assert_eq!(list_only.checks, "required");
        assert_eq!(list_only.merge, "checks_required");
    }
}
