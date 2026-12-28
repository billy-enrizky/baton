//! Local git inspection and commit flow for normal threads. Push, pull
//! requests, and history rewrites are deliberately out of scope.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_MESSAGE_CHARS: usize = 200;
const MAX_PR_TITLE_CHARS: usize = 200;
const MAX_PR_BODY_CHARS: usize = 4000;
const MAX_PR_COMMITS: usize = 20;
const GH_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REVIEW_BODY_CHARS: usize = 20_000;
const GIT_REMOTE_TIMEOUT: Duration = Duration::from_secs(30);
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(20);
#[cfg(test)]
const BUSY_SPAWN_ATTEMPTS: usize = 20;
#[cfg(test)]
const BUSY_SPAWN_DELAY: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
}

impl Forge {
    /// A repository on `gitlab.com` uses the GitLab CLI. A self-hosted host
    /// that does not contain `gitlab` can set `BATON_FORGE=gitlab`.
    pub fn from_remote(url: &str) -> Self {
        if let Ok(value) = std::env::var("BATON_FORGE") {
            match value.trim().to_ascii_lowercase().as_str() {
                "gitlab" => return Self::GitLab,
                "github" => return Self::GitHub,
                _ => {}
            }
        }
        if url.to_ascii_lowercase().contains("gitlab") {
            Self::GitLab
        } else {
            Self::GitHub
        }
    }

    pub fn request_noun(self) -> &'static str {
        match self {
            Self::GitHub => "pull request",
            Self::GitLab => "merge request",
        }
    }

    pub fn request_title(self) -> &'static str {
        match self {
            Self::GitHub => "Pull request",
            Self::GitLab => "Merge request",
        }
    }

    /// A two-letter label for status lines where the full noun does not fit.
    pub fn request_short(self) -> &'static str {
        match self {
            Self::GitHub => "PR",
            Self::GitLab => "MR",
        }
    }

    pub fn checks_label(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub pull request checks",
            Self::GitLab => "GitLab merge request checks",
        }
    }

    pub fn merge_label(self) -> &'static str {
        match self {
            Self::GitHub => "Merge pull request",
            Self::GitLab => "Merge request",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStatus {
    pub root: PathBuf,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub staged: Vec<GitChange>,
    pub unstaged: Vec<GitChange>,
    pub untracked: Vec<String>,
    pub operation: Option<String>,
    pub conflicts: bool,
    pub forge: Forge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitChange {
    pub status: String,
    pub path: String,
    pub original: Option<String>,
}

struct StatusEntries {
    staged: Vec<GitChange>,
    unstaged: Vec<GitChange>,
    untracked: Vec<String>,
    conflicts: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitMode {
    All,
    Staged,
}

impl CommitMode {
    pub fn label(self) -> &'static str {
        match self {
            CommitMode::All => "all changes",
            CommitMode::Staged => "staged changes",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitPlan {
    pub root: PathBuf,
    pub branch: String,
    pub head: Option<String>,
    pub mode: CommitMode,
    pub message: String,
    pub files: Vec<String>,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOutcome {
    pub sha: String,
    pub files: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    pub remote: String,
    pub local_branch: String,
    pub remote_branch: String,
    pub remote_ref: String,
    pub upstream: bool,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchEntry {
    pub name: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub committed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranchEntry {
    pub name: String,
    pub local_name: String,
    pub committed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchList {
    pub root: PathBuf,
    pub current: Option<String>,
    pub branches: Vec<BranchEntry>,
    pub remotes: Vec<RemoteBranchEntry>,
    pub changed_files: usize,
    pub operation: Option<String>,
    pub conflicts: bool,
    pub status_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchSwitchOutcome {
    pub branch: String,
    pub previous: Option<String>,
    pub created: bool,
    pub tracking: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlan {
    pub root: PathBuf,
    pub branch: String,
    pub head: String,
    pub remote: String,
    pub remote_branch: String,
    pub remote_ref: String,
    pub upstream: bool,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    pub remote: String,
    pub remote_branch: String,
    pub upstream: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestSummary {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub mergeable: String,
    pub head_ref: String,
    pub draft: bool,
    pub forge: Forge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestCheck {
    pub name: String,
    pub state: String,
    pub bucket: String,
    pub description: String,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestChecks {
    pub pr: PullRequestSummary,
    pub checks: Vec<PullRequestCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestPlan {
    pub root: PathBuf,
    pub branch: String,
    pub head: String,
    pub base_head: String,
    pub remote: String,
    pub repo: String,
    pub base: String,
    pub title: String,
    pub body: String,
    pub commit_count: usize,
    pub commits: Vec<String>,
    pub forge: Forge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrReviewAction {
    Approve,
    RequestChanges,
    Comment,
}

impl PrReviewAction {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "approve" | "approved" | "lgtm" => Some(Self::Approve),
            "request-changes" | "request_changes" | "changes" => Some(Self::RequestChanges),
            "comment" => Some(Self::Comment),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request-changes",
            Self::Comment => "comment",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Approve => "Approve",
            Self::RequestChanges => "Request changes",
            Self::Comment => "Comment",
        }
    }

    fn gh_flag(self) -> &'static str {
        match self {
            Self::Approve => "--approve",
            Self::RequestChanges => "--request-changes",
            Self::Comment => "--comment",
        }
    }

    fn needs_body(self) -> bool {
        !matches!(self, Self::Approve)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrReviewPlan {
    pub root: PathBuf,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub action: PrReviewAction,
    pub body: Option<String>,
    pub branch: String,
    pub head_oid: String,
    pub forge: Forge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrMergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl PrMergeMethod {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "squash" => Some(Self::Squash),
            "merge" => Some(Self::Merge),
            "rebase" => Some(Self::Rebase),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }

    pub fn label_for(self, forge: Forge) -> &'static str {
        match (forge, self) {
            (Forge::GitHub, Self::Squash) => "Squash and merge",
            (Forge::GitHub, Self::Merge) => "Create a merge commit",
            (Forge::GitHub, Self::Rebase) => "Rebase and merge",
            (Forge::GitLab, Self::Squash) => "Squash",
            (Forge::GitLab, Self::Merge) => "Merge with project method",
            (Forge::GitLab, Self::Rebase) => "Rebase before merge",
        }
    }

    fn gh_flag(self) -> &'static str {
        match self {
            Self::Squash => "--squash",
            Self::Merge => "--merge",
            Self::Rebase => "--rebase",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrMergePlan {
    pub root: PathBuf,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub method: PrMergeMethod,
    pub branch: String,
    pub head_oid: String,
    pub forge: Forge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestOutcome {
    pub url: String,
    pub number: Option<u64>,
    pub forge: Forge,
}

impl GitStatus {
    pub fn changed_files(&self) -> Vec<String> {
        let mut files = self
            .staged
            .iter()
            .chain(self.unstaged.iter())
            .map(|change| change.path.clone())
            .chain(self.untracked.iter().cloned())
            .collect::<Vec<_>>();
        files.sort();
        files.dedup();
        files
    }

    pub fn staged_files(&self) -> Vec<String> {
        let mut files = self
            .staged
            .iter()
            .map(|change| change.path.clone())
            .collect::<Vec<_>>();
        files.sort();
        files.dedup();
        files
    }

    pub fn is_clean(&self) -> bool {
        self.changed_files().is_empty()
    }

    pub fn display_changes(&self) -> Vec<String> {
        let mut rows = self
            .staged
            .iter()
            .chain(self.unstaged.iter())
            .map(|change| format!("{} {}", change.status, change.path))
            .chain(self.untracked.iter().map(|path| format!("?? {path}")))
            .collect::<Vec<_>>();
        rows.sort();
        rows.dedup();
        rows
    }
}

pub fn inspect(cwd: &Path) -> Result<GitStatus> {
    let root = repo_root(cwd)?;
    let head_ref = git_text(&root, &["symbolic-ref", "--quiet", "HEAD"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| value.starts_with("refs/heads/"));
    let branch = match head_ref.as_deref() {
        Some(head_ref) => head_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(head_ref)
            .to_string(),
        None => {
            let sha = git_text(&root, &["rev-parse", "--short", "HEAD"])?;
            format!("detached at {}", sha.trim())
        }
    };
    let mut upstream = git_text(
        &root,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )
    .ok()
    .map(|value| value.trim().to_string())
    .filter(|value| !value.is_empty());
    let (ahead, behind) = match upstream.as_deref() {
        Some(name) => match revision_counts(&root, name) {
            Ok(counts) => counts,
            Err(_) => {
                upstream = None;
                (0, 0)
            }
        },
        None => (0, 0),
    };
    let operation = in_progress_operation(&root)?;
    let entries = status_entries(&root)?;
    let forge = git_text(&root, &["remote", "get-url", "origin"])
        .ok()
        .map(|url| Forge::from_remote(&url))
        .unwrap_or(Forge::GitHub);

    Ok(GitStatus {
        root,
        branch,
        upstream,
        ahead,
        behind,
        staged: entries.staged,
        unstaged: entries.unstaged,
        untracked: entries.untracked,
        operation,
        conflicts: entries.conflicts,
        forge,
    })
}

pub fn plan_commit(cwd: &Path, mode: CommitMode, message: Option<&str>) -> Result<CommitPlan> {
    let status = inspect(cwd)?;
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before committing");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before committing");
    }
    let files = match mode {
        CommitMode::All => status.changed_files(),
        CommitMode::Staged => status.staged_files(),
    };
    if files.is_empty() {
        bail!(match mode {
            CommitMode::All => "nothing to commit",
            CommitMode::Staged => "nothing staged to commit",
        });
    }
    let message = match message.map(str::trim).filter(|value| !value.is_empty()) {
        Some(message) => validate_message(message)?,
        None => generate_message(&files),
    };
    let head = head_sha(&status.root)?;
    let fingerprint = tree_fingerprint(&status.root, mode)?;
    Ok(CommitPlan {
        root: status.root,
        branch: status.branch,
        head,
        mode,
        message,
        files,
        fingerprint,
    })
}

pub fn commit(plan: &CommitPlan) -> Result<CommitOutcome> {
    let current = inspect(&plan.root)?;
    if let Some(operation) = current.operation.as_deref() {
        bail!("{operation} is in progress; finish it before committing");
    }
    if current.conflicts {
        bail!("unresolved conflicts; resolve them before committing");
    }
    if current.branch != plan.branch {
        bail!(
            "branch changed from {} to {}; review the commit again",
            plan.branch,
            current.branch
        );
    }
    if current_head(&plan.root)? != plan.head {
        bail!("HEAD moved since the confirmation; review the commit again");
    }
    let current_files = match plan.mode {
        CommitMode::All => current.changed_files(),
        CommitMode::Staged => current.staged_files(),
    };
    if current_files != plan.files {
        bail!("changes changed since the confirmation; review the commit again");
    }
    if tree_fingerprint(&plan.root, plan.mode)? != plan.fingerprint {
        bail!(
            "{} changed after the confirmation; review the commit again",
            plan.mode.label()
        );
    }
    if plan.mode == CommitMode::All {
        git_text(&plan.root, &["add", "-A", "--", "."])?;
        if tree_fingerprint(&plan.root, CommitMode::Staged)? != plan.fingerprint {
            bail!(
                "all changes changed while staging; all changes are now staged; review the commit again"
            );
        }
    }
    let before_commit = inspect(&plan.root)?;
    if before_commit.branch != plan.branch {
        bail!(
            "branch changed from {} to {}; review the commit again",
            plan.branch,
            before_commit.branch
        );
    }
    if current_head(&plan.root)? != plan.head {
        bail!("HEAD moved since the confirmation; review the commit again");
    }
    git_text(
        &plan.root,
        &["commit", "--quiet", "--message", &plan.message],
    )
    .with_context(|| {
        if plan.mode == CommitMode::All {
            format!(
                "cannot commit on {}; all changes are now staged",
                plan.branch
            )
        } else {
            format!("cannot commit on {}", plan.branch)
        }
    })?;
    let sha = git_text(&plan.root, &["rev-parse", "--short", "HEAD"])?;
    let committed_tree = git_text(&plan.root, &["rev-parse", "HEAD^{tree}"])?;
    if committed_tree.trim() != plan.fingerprint {
        bail!(
            "hooks changed the committed tree; commit {} has tree {}; review the hook and reset if needed",
            sha.trim(),
            committed_tree.trim()
        );
    }
    Ok(CommitOutcome {
        sha: sha.trim().to_string(),
        files: plan.files.len(),
        message: plan.message.clone(),
    })
}

pub fn list_push_targets(cwd: &Path) -> Result<Vec<PushTarget>> {
    let status = inspect(cwd)?;
    if status.branch.starts_with("detached at ") {
        bail!("detached HEAD; check out a branch before pushing");
    }
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before pushing");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before pushing");
    }
    let remotes = git_text(&status.root, &["remote"])?
        .lines()
        .map(str::trim)
        .filter(|remote| !remote.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if remotes.is_empty() {
        bail!("no git remote is configured");
    }
    let (upstream_remote, upstream_branch) = upstream_target(&status.root, &status.branch)
        .map(|(remote, branch)| (Some(remote), Some(branch)))
        .unwrap_or_default();
    let upstream_resolved = status.upstream.is_some();
    let mut targets = remotes
        .into_iter()
        .map(|remote| {
            let upstream = upstream_resolved
                && upstream_remote.as_deref() == Some(remote.as_str())
                && upstream_branch.is_some();
            let remote_branch = if upstream {
                upstream_branch
                    .clone()
                    .unwrap_or_else(|| status.branch.clone())
            } else {
                status.branch.clone()
            };
            let remote_ref = format!("refs/heads/{remote_branch}");
            let remote_branch = remote_ref
                .strip_prefix("refs/heads/")
                .unwrap_or(&remote_ref)
                .to_string();
            PushTarget {
                remote,
                local_branch: status.branch.clone(),
                remote_branch,
                remote_ref,
                upstream,
                ahead: if upstream { status.ahead } else { 0 },
                behind: if upstream { status.behind } else { 0 },
            }
        })
        .collect::<Vec<_>>();
    targets.sort_by(|left, right| {
        (!left.upstream, &left.remote).cmp(&(!right.upstream, &right.remote))
    });
    Ok(targets)
}

fn upstream_target(root: &Path, branch: &str) -> Option<(String, String)> {
    let remote = git_text(
        root,
        &["config", "--get", &format!("branch.{branch}.remote")],
    )
    .ok()?
    .trim()
    .to_string();
    if remote.is_empty() || remote == "." {
        return None;
    }
    let merge = git_text(
        root,
        &["config", "--get", &format!("branch.{branch}.merge")],
    )
    .ok()?;
    let merge = merge.trim();
    let branch = merge.strip_prefix("refs/heads/").unwrap_or(merge);
    if branch.is_empty() {
        return None;
    }
    Some((remote, branch.to_string()))
}

const MAX_BRANCH_NAME_CHARS: usize = 200;
const MAX_REMOTE_BRANCH_ROWS: usize = 50;

fn current_branch_name(root: &Path) -> Option<String> {
    git_text(root, &["symbolic-ref", "--quiet", "HEAD"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| value.starts_with("refs/heads/"))
        .map(|value| value.trim_start_matches("refs/heads/").to_string())
}

/// Mirrors the branch-name rules the Orca composer picker enforces, so a name
/// that the picker offers to create is either a valid git branch or refused
/// before git runs.
pub fn validate_branch_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("branch name cannot be empty");
    }
    if name.chars().count() > MAX_BRANCH_NAME_CHARS {
        bail!("branch name is too long");
    }
    if name == "@" || name == "HEAD" {
        bail!("{name} is not a branch name");
    }
    if name.starts_with('-') {
        bail!("branch name cannot start with a dash");
    }
    if name.starts_with('/') || name.ends_with('/') || name.ends_with('.') {
        bail!("branch name cannot start or end with / or end with .");
    }
    if name.contains("..") || name.contains("@{") {
        bail!("branch name cannot contain .. or at-sign braces");
    }
    if name.chars().any(|ch| {
        ch.is_control() || ch == ' ' || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        bail!("branch name contains a character git does not allow");
    }
    if name.split('/').any(|part| {
        part.is_empty() || part.trim() != part || part.starts_with('.') || part.ends_with(".lock")
    }) {
        bail!("branch name has an empty or reserved segment");
    }
    Ok(())
}

fn split_remote_ref(remotes: &[String], short: &str) -> Option<(String, String)> {
    remotes
        .iter()
        .filter(|remote| {
            short.len() > remote.len() + 1
                && short.starts_with(remote.as_str())
                && short.as_bytes().get(remote.len()) == Some(&b'/')
        })
        .max_by_key(|remote| remote.len())
        .map(|remote| {
            let branch = &short[remote.len() + 1..];
            (remote.clone(), branch.to_string())
        })
}

pub fn list_branches(cwd: &Path, query: Option<&str>) -> Result<BranchList> {
    let root = repo_root(cwd)?;
    let current = current_branch_name(&root);
    let raw = git_bytes(
        &root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)%00%(upstream:short)%00%(committerdate:unix)",
            "refs/heads",
        ],
    )?;
    let mut branches = Vec::new();
    for line in raw.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split(|byte| *byte == 0);
        let Some(name) = fields
            .next()
            .and_then(|field| std::str::from_utf8(field).ok())
        else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let upstream = fields
            .next()
            .and_then(|field| std::str::from_utf8(field).ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let committed_at = fields
            .next()
            .and_then(|field| std::str::from_utf8(field).ok())
            .and_then(|value| value.trim().parse::<i64>().ok());
        branches.push(BranchEntry {
            name: name.to_string(),
            current: current.as_deref() == Some(name),
            upstream,
            committed_at,
        });
    }
    branches.sort_by(|left, right| {
        right
            .current
            .cmp(&left.current)
            .then_with(|| right.committed_at.cmp(&left.committed_at))
            .then_with(|| left.name.cmp(&right.name))
    });

    let mut remotes = Vec::new();
    if let Some(needle) = query.map(str::trim).filter(|value| !value.is_empty()) {
        let needle = needle.to_lowercase();
        let remote_names: Vec<String> = git_text(&root, &["remote"])?
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        if !remote_names.is_empty() {
            let raw = git_bytes(
                &root,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname:short)%00%(committerdate:unix)",
                    "refs/remotes",
                ],
            )
            .unwrap_or_default();
            let mut seen = std::collections::BTreeSet::new();
            for line in raw.split(|byte| *byte == b'\n') {
                if line.is_empty() || remotes.len() >= MAX_REMOTE_BRANCH_ROWS {
                    continue;
                }
                let mut fields = line.split(|byte| *byte == 0);
                let Some(name) = fields
                    .next()
                    .and_then(|field| std::str::from_utf8(field).ok())
                else {
                    continue;
                };
                let Some((_, local_name)) = split_remote_ref(&remote_names, name) else {
                    continue;
                };
                if local_name == "HEAD"
                    || !name.to_lowercase().contains(&needle)
                    || branches.iter().any(|branch| branch.name == local_name)
                    || !seen.insert(local_name.clone())
                {
                    continue;
                }
                let committed_at = fields
                    .next()
                    .and_then(|field| std::str::from_utf8(field).ok())
                    .and_then(|value| value.trim().parse::<i64>().ok());
                remotes.push(RemoteBranchEntry {
                    name: name.to_string(),
                    local_name,
                    committed_at,
                });
            }
        }
    }
    let (changed_files, operation, conflicts, status_error) = match inspect(&root) {
        Ok(status) => (
            status.changed_files().len(),
            status.operation,
            status.conflicts,
            None,
        ),
        Err(error) => (0, None, false, Some(error.to_string())),
    };
    Ok(BranchList {
        root,
        current,
        branches,
        remotes,
        changed_files,
        operation,
        conflicts,
        status_error,
    })
}

fn dirty_branch_message(changed: usize) -> String {
    if changed == 1 {
        "Commit or discard 1 changed file before switching branches.".to_string()
    } else {
        format!("Commit or discard {changed} changed files before switching branches.")
    }
}

/// Switches the repository to an existing local branch, or creates a branch
/// from the current HEAD or a local or remote-tracking start point. Like the
/// Orca picker, it refuses checked-out switches while the worktree has changed
/// files, and still lets a new branch be created from the current HEAD.
pub fn switch_branch(
    cwd: &Path,
    branch: &str,
    create: bool,
    start_point: Option<&str>,
) -> Result<BranchSwitchOutcome> {
    validate_branch_name(branch)?;
    if let Some(start_point) = start_point {
        if !create {
            bail!("start point is only used when creating a branch");
        }
        validate_branch_name(start_point)?;
    }
    let status = inspect(cwd)?;
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before switching branches");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before switching branches");
    }
    let changed = status.changed_files().len();
    if changed > 0 && (!create || start_point.is_some()) {
        bail!("{}", dirty_branch_message(changed));
    }
    let previous = current_branch_name(&status.root);
    let mut args: Vec<String> = vec!["switch".to_string()];
    let mut tracking = None;
    if create {
        if git_bytes(
            &status.root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok()
        {
            bail!("branch {branch} already exists");
        }
        args.push("--create".to_string());
        args.push(branch.to_string());
        args.push("--no-guess".to_string());
        if let Some(start_point) = start_point {
            let remote_ref = format!("refs/remotes/{start_point}");
            let local_ref = format!("refs/heads/{start_point}");
            if git_bytes(
                &status.root,
                &["rev-parse", "--verify", "--quiet", &remote_ref],
            )
            .is_ok()
            {
                args.push("--track".to_string());
                args.push("--".to_string());
                args.push(start_point.to_string());
                tracking = Some(start_point.to_string());
            } else if git_bytes(
                &status.root,
                &["rev-parse", "--verify", "--quiet", &local_ref],
            )
            .is_ok()
            {
                args.push("--".to_string());
                args.push(start_point.to_string());
            } else {
                bail!("start point {start_point} does not exist");
            }
        }
    } else {
        if previous.as_deref() == Some(branch) {
            bail!("already on branch {branch}");
        }
        args.push("--no-guess".to_string());
        args.push("--".to_string());
        args.push(branch.to_string());
    }
    let output = Command::new("git")
        .args(&args)
        .current_dir(&status.root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .with_context(|| format!("cannot run git switch in {}", status.root.display()))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if detail.is_empty() {
            bail!("git switch failed");
        }
        bail!("{detail}");
    }
    let after = inspect(&status.root)?;
    Ok(BranchSwitchOutcome {
        branch: branch.to_string(),
        previous,
        created: create,
        tracking: tracking.or(after.upstream),
    })
}

pub fn plan_push(cwd: &Path, remote: &str) -> Result<PushPlan> {
    let targets = list_push_targets(cwd)?;
    let target = targets
        .into_iter()
        .find(|target| target.remote == remote)
        .with_context(|| format!("remote {remote} is not configured"))?;
    let root = repo_root(cwd)?;
    let head = head_sha(&root)?.context("the branch has no commits to push")?;
    if target.upstream {
        if target.behind > 0 {
            bail!(
                "upstream {} has {} commit(s) you do not; pull or merge before pushing",
                target.remote,
                target.behind
            );
        }
        if target.ahead == 0 {
            bail!("nothing to push; the branch matches its upstream");
        }
    }
    Ok(PushPlan {
        root,
        branch: target.local_branch,
        head,
        remote: target.remote,
        remote_branch: target.remote_branch,
        remote_ref: target.remote_ref,
        upstream: target.upstream,
        ahead: target.ahead,
        behind: target.behind,
    })
}

pub fn push(plan: &PushPlan) -> Result<PushOutcome> {
    let status = inspect(&plan.root)?;
    if status.branch != plan.branch {
        bail!(
            "branch changed from {} to {}; review the push again",
            plan.branch,
            status.branch
        );
    }
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before pushing");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before pushing");
    }
    if current_head(&plan.root)?.as_deref() != Some(plan.head.as_str()) {
        bail!("HEAD moved since the confirmation; review the push again");
    }
    let arguments = push_arguments(plan);
    let output = Command::new("git")
        .args(&arguments)
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(&plan.root)
        .output()
        .with_context(|| format!("cannot run git {}", arguments.join(" ")))?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            arguments.join(" "),
            std::str::from_utf8(&output.stderr)
                .unwrap_or("push failed")
                .trim()
        );
    }
    Ok(PushOutcome {
        remote: plan.remote.clone(),
        remote_branch: plan.remote_branch.clone(),
        upstream: plan.upstream,
    })
}

fn push_arguments(plan: &PushPlan) -> Vec<String> {
    vec![
        "-c".to_string(),
        "push.autoSetupRemote=false".to_string(),
        "-c".to_string(),
        "push.recurseSubmodules=check".to_string(),
        "push".to_string(),
        "--porcelain".to_string(),
        "--no-follow-tags".to_string(),
        "--".to_string(),
        plan.remote.clone(),
        format!("{}:{}", plan.head, plan.remote_ref),
    ]
}

pub fn checks(cwd: &Path) -> Result<PullRequestChecks> {
    checks_with_forge(cwd, &gh_binary(), &glab_binary())
}

pub(crate) fn gh_binary() -> PathBuf {
    std::env::var_os("BATON_GH_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("gh"))
}

pub(crate) fn glab_binary() -> PathBuf {
    std::env::var_os("BATON_GLAB_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("glab"))
}

#[cfg(test)]
fn checks_with(cwd: &Path, gh: &Path) -> Result<PullRequestChecks> {
    checks_with_forge(cwd, gh, &glab_binary())
}

fn checks_with_forge(cwd: &Path, gh: &Path, glab: &Path) -> Result<PullRequestChecks> {
    let status = inspect(cwd)?;
    match status.forge {
        Forge::GitHub => github_checks(&status.root, gh),
        Forge::GitLab => gitlab_checks(&status.root, glab, &status.branch),
    }
}

fn github_checks(root: &Path, gh: &Path) -> Result<PullRequestChecks> {
    let view = run_gh(
        root,
        gh,
        &[
            "pr",
            "view",
            "--json",
            "number,title,url,state,mergeable,headRefName,isDraft",
        ],
        false,
    )?;
    let view: Value = serde_json::from_slice(&view).context("gh pr view returned invalid JSON")?;
    let number = view
        .get("number")
        .and_then(Value::as_u64)
        .context("gh pr view did not return a pull request number")?;
    let pr = PullRequestSummary {
        number,
        title: string_field(&view, "title"),
        url: string_field(&view, "url"),
        state: string_field(&view, "state"),
        mergeable: string_field(&view, "mergeable"),
        head_ref: string_field(&view, "headRefName"),
        draft: view
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        forge: Forge::GitHub,
    };
    let checks = run_gh(
        root,
        gh,
        &[
            "pr",
            "checks",
            &number.to_string(),
            "--json",
            "name,state,bucket,description,link",
        ],
        true,
    )?;
    let checks: Vec<Value> =
        serde_json::from_slice(&checks).context("gh pr checks returned invalid JSON")?;
    let checks = checks
        .into_iter()
        .take(200)
        .filter_map(|value| {
            let name = string_field(&value, "name");
            if name.is_empty() {
                return None;
            }
            let link = string_field(&value, "link");
            Some(PullRequestCheck {
                name,
                state: string_field(&value, "state"),
                bucket: string_field(&value, "bucket"),
                description: string_field(&value, "description")
                    .chars()
                    .take(500)
                    .collect(),
                link: if link.is_empty() { None } else { Some(link) },
            })
        })
        .collect();
    Ok(PullRequestChecks { pr, checks })
}

fn gitlab_merge_request_view(root: &Path, glab: &Path, branch: &str) -> Result<Value> {
    let view = run_glab(root, glab, &["mr", "view", branch, "--output", "json"])?;
    serde_json::from_slice(&view).context("glab mr view returned invalid JSON")
}

fn gitlab_checks(root: &Path, glab: &Path, branch: &str) -> Result<PullRequestChecks> {
    let view = gitlab_merge_request_view(root, glab, branch)?;
    let number = view
        .get("iid")
        .and_then(Value::as_u64)
        .context("glab mr view did not return a merge request number")?;
    let pr = PullRequestSummary {
        number,
        title: string_field(&view, "title"),
        url: string_field(&view, "web_url"),
        state: gitlab_state(&view),
        mergeable: gitlab_mergeable(&view),
        head_ref: string_field(&view, "source_branch"),
        draft: gitlab_draft(&view),
        forge: Forge::GitLab,
    };
    let status = run_glab_allow_no_pipeline(
        root,
        glab,
        &["ci", "status", "--branch", branch, "--output", "json"],
    )?;
    let Some(status) = status else {
        return Ok(PullRequestChecks {
            pr,
            checks: Vec::new(),
        });
    };
    let status: Value =
        serde_json::from_slice(&status).context("glab ci status returned invalid JSON")?;
    let pipeline = status.get("pipeline").unwrap_or(&Value::Null);
    let mut checks = Vec::new();
    if pipeline.is_object() {
        let state = string_field(pipeline, "status");
        let link = string_field(pipeline, "web_url");
        checks.push(PullRequestCheck {
            name: "pipeline".to_string(),
            bucket: gitlab_pipeline_bucket(&state).to_string(),
            state,
            description: pipeline
                .get("id")
                .and_then(Value::as_u64)
                .map(|id| format!("pipeline #{id}"))
                .unwrap_or_default(),
            link: if link.is_empty() { None } else { Some(link) },
        });
    }
    if let Some(jobs) = status.get("jobs").and_then(Value::as_array) {
        for job in jobs.iter().take(199) {
            let name = string_field(job, "name");
            if name.is_empty() {
                continue;
            }
            let state = string_field(job, "status");
            let stage = string_field(job, "stage");
            let allow_failure = job
                .get("allow_failure")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut description = stage;
            if allow_failure {
                if !description.is_empty() {
                    description.push_str(" | ");
                }
                description.push_str("allow failure");
            }
            let link = string_field(job, "web_url");
            checks.push(PullRequestCheck {
                name,
                bucket: gitlab_job_bucket(&state).to_string(),
                state,
                description,
                link: if link.is_empty() { None } else { Some(link) },
            });
        }
    }
    Ok(PullRequestChecks { pr, checks })
}

fn gitlab_state(view: &Value) -> String {
    match string_field(view, "state").to_ascii_lowercase().as_str() {
        "opened" => "OPEN".to_string(),
        "merged" => "MERGED".to_string(),
        "closed" => "CLOSED".to_string(),
        "locked" => "LOCKED".to_string(),
        state => state.to_ascii_uppercase(),
    }
}

fn gitlab_is_open(view: &Value) -> bool {
    string_field(view, "state").eq_ignore_ascii_case("opened")
}

fn gitlab_draft(view: &Value) -> bool {
    view.get("draft")
        .and_then(Value::as_bool)
        .or_else(|| view.get("work_in_progress").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn gitlab_head_oid(view: &Value) -> String {
    let sha = string_field(view, "sha");
    if !sha.is_empty() {
        return sha;
    }
    view.get("diff_refs")
        .and_then(|value| value.get("head_sha"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn gitlab_mergeable(view: &Value) -> String {
    if view
        .get("has_conflicts")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return "CONFLICTING".to_string();
    }
    let status = string_field(view, "detailed_merge_status");
    match status.to_ascii_lowercase().as_str() {
        "mergeable" | "can_be_merged" => "MERGEABLE".to_string(),
        "" => "UNKNOWN".to_string(),
        _ => status.to_ascii_uppercase(),
    }
}

fn gitlab_conflicting(view: &Value) -> bool {
    gitlab_mergeable(view) == "CONFLICTING"
}

fn gitlab_job_bucket(state: &str) -> &'static str {
    match state.to_ascii_lowercase().as_str() {
        "success" => "pass",
        "failed" => "fail",
        "canceled" | "cancelled" => "cancel",
        "skipped" | "manual" => "skipping",
        "created" | "waiting_for_resource" | "preparing" | "pending" | "running" => "pending",
        _ => "unknown",
    }
}

fn gitlab_pipeline_bucket(state: &str) -> &'static str {
    gitlab_job_bucket(state)
}

fn string_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub fn plan_review(cwd: &Path, action: PrReviewAction, body: Option<&str>) -> Result<PrReviewPlan> {
    plan_review_with_forge(cwd, action, body, &gh_binary(), &glab_binary())
}

#[cfg(test)]
fn plan_review_with(
    cwd: &Path,
    action: PrReviewAction,
    body: Option<&str>,
    gh: &Path,
) -> Result<PrReviewPlan> {
    plan_review_with_forge(cwd, action, body, gh, &glab_binary())
}

fn plan_review_with_forge(
    cwd: &Path,
    action: PrReviewAction,
    body: Option<&str>,
    gh: &Path,
    glab: &Path,
) -> Result<PrReviewPlan> {
    let status = inspect(cwd)?;
    let noun = status.forge.request_noun();
    if status.branch.starts_with("detached at ") {
        bail!("detached HEAD; check out the {noun} branch before reviewing");
    }
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before reviewing");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before reviewing");
    }
    let root = status.root;
    let head = git_text(&root, &["rev-parse", "HEAD"])?.trim().to_string();
    let body = body.map(str::trim).filter(|body| !body.is_empty());
    if action.needs_body() && body.is_none() {
        bail!(
            "{} needs a body; use `/git review {} <text>`",
            action.label(),
            action.as_str()
        );
    }
    if let Some(body) = body {
        if body.chars().count() > MAX_REVIEW_BODY_CHARS {
            bail!("review body exceeds {MAX_REVIEW_BODY_CHARS} characters");
        }
    }
    match status.forge {
        Forge::GitHub => github_review_plan(&root, &head, &status.branch, action, body, gh),
        Forge::GitLab => gitlab_review_plan(&root, &head, &status.branch, action, body, glab),
    }
}

fn github_review_plan(
    root: &Path,
    head: &str,
    branch: &str,
    action: PrReviewAction,
    body: Option<&str>,
    gh: &Path,
) -> Result<PrReviewPlan> {
    let view = pull_request_view(root, gh)?;
    let number = view
        .get("number")
        .and_then(Value::as_u64)
        .context("gh pr view did not return a pull request number")?;
    let state = string_field(&view, "state");
    if !state.eq_ignore_ascii_case("OPEN") {
        bail!("pull request #{number} is {state}; only an open pull request can be reviewed");
    }
    let draft = view
        .get("isDraft")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if draft && action == PrReviewAction::Approve {
        bail!("pull request #{number} is a draft; mark it ready before approving");
    }
    let head_ref = string_field(&view, "headRefName");
    if head_ref != branch {
        bail!(
            "current branch {} is not the pull request head {head_ref}; check out the PR branch",
            branch
        );
    }
    let head_oid = string_field(&view, "headRefOid");
    if head_oid != head {
        bail!(
            "local HEAD {} has moved from pull request head {}; push before reviewing",
            short_oid(head),
            short_oid(&head_oid)
        );
    }
    Ok(PrReviewPlan {
        root: root.to_path_buf(),
        number,
        url: string_field(&view, "url"),
        title: string_field(&view, "title"),
        action,
        body: body.map(str::to_string),
        branch: branch.to_string(),
        head_oid,
        forge: Forge::GitHub,
    })
}

fn gitlab_review_plan(
    root: &Path,
    head: &str,
    branch: &str,
    action: PrReviewAction,
    body: Option<&str>,
    glab: &Path,
) -> Result<PrReviewPlan> {
    let view = gitlab_merge_request_view(root, glab, branch)?;
    let number = view
        .get("iid")
        .and_then(Value::as_u64)
        .context("glab mr view did not return a merge request number")?;
    let state = gitlab_state(&view);
    if !gitlab_is_open(&view) {
        bail!("merge request #{number} is {state}; only an open merge request can be reviewed");
    }
    if gitlab_draft(&view) && action == PrReviewAction::Approve {
        bail!("merge request #{number} is a draft; mark it ready before approving");
    }
    let head_ref = string_field(&view, "source_branch");
    if head_ref != branch {
        bail!(
            "current branch {branch} is not the merge request head {head_ref}; check out the MR branch"
        );
    }
    let head_oid = gitlab_head_oid(&view);
    if head_oid.is_empty() {
        bail!("glab mr view did not return a merge request head SHA");
    }
    if head_oid != head {
        bail!(
            "local HEAD {} has moved from merge request head {}; push before reviewing",
            short_oid(head),
            short_oid(&head_oid)
        );
    }
    Ok(PrReviewPlan {
        root: root.to_path_buf(),
        number,
        url: string_field(&view, "web_url"),
        title: string_field(&view, "title"),
        action,
        body: body.map(str::to_string),
        branch: branch.to_string(),
        head_oid,
        forge: Forge::GitLab,
    })
}

pub fn review(plan: &PrReviewPlan) -> Result<()> {
    review_with_forge(plan, &gh_binary(), &glab_binary())
}

#[cfg(test)]
fn review_with(plan: &PrReviewPlan, gh: &Path) -> Result<()> {
    review_with_forge(plan, gh, &glab_binary())
}

fn review_with_forge(plan: &PrReviewPlan, gh: &Path, glab: &Path) -> Result<()> {
    let status = inspect(&plan.root)?;
    if status.forge != plan.forge {
        bail!("the request forge changed; reopen the review preview");
    }
    match plan.forge {
        Forge::GitHub => github_review(plan, gh),
        Forge::GitLab => gitlab_review(plan, glab),
    }
}

fn github_review(plan: &PrReviewPlan, gh: &Path) -> Result<()> {
    let view = pull_request_view(&plan.root, gh)?;
    let number = view
        .get("number")
        .and_then(Value::as_u64)
        .context("gh pr view did not return a pull request number")?;
    let state = string_field(&view, "state");
    if number != plan.number {
        bail!("the current pull request changed; reopen the review preview");
    }
    if !state.eq_ignore_ascii_case("OPEN") {
        bail!("pull request #{} is {state}", plan.number);
    }
    let head_oid = string_field(&view, "headRefOid");
    if head_oid != plan.head_oid {
        bail!("pull request head moved; reopen the review preview");
    }
    let number = plan.number.to_string();
    let mut args = vec!["pr", "review", number.as_str(), plan.action.gh_flag()];
    if let Some(body) = plan.body.as_deref() {
        args.push("--body");
        args.push(body);
    }
    run_gh(&plan.root, gh, &args, false)?;
    Ok(())
}

fn gitlab_review(plan: &PrReviewPlan, glab: &Path) -> Result<()> {
    let view = gitlab_merge_request_view(&plan.root, glab, &plan.branch)?;
    let number = view
        .get("iid")
        .and_then(Value::as_u64)
        .context("glab mr view did not return a merge request number")?;
    if number != plan.number {
        bail!("the current merge request changed; reopen the review preview");
    }
    if !gitlab_is_open(&view) {
        bail!("merge request #{} is {}", plan.number, gitlab_state(&view));
    }
    let head_oid = gitlab_head_oid(&view);
    if head_oid != plan.head_oid {
        bail!("merge request head moved; reopen the review preview");
    }
    let number = plan.number.to_string();
    match plan.action {
        PrReviewAction::Approve => {
            run_glab(
                &plan.root,
                glab,
                &[
                    "mr",
                    "approve",
                    number.as_str(),
                    "--sha",
                    plan.head_oid.as_str(),
                ],
            )?;
        }
        PrReviewAction::Comment | PrReviewAction::RequestChanges => {
            let body = plan
                .body
                .as_deref()
                .context("a GitLab review note needs a body")?;
            let resolvable = if plan.action == PrReviewAction::RequestChanges {
                "--resolvable=true"
            } else {
                "--resolvable=false"
            };
            run_glab(
                &plan.root,
                glab,
                &[
                    "mr",
                    "note",
                    "create",
                    number.as_str(),
                    "--message",
                    body,
                    resolvable,
                ],
            )?;
        }
    }
    Ok(())
}

fn pull_request_view(root: &Path, gh: &Path) -> Result<Value> {
    let view = run_gh(
        root,
        gh,
        &[
            "pr",
            "view",
            "--json",
            "number,title,url,state,headRefName,headRefOid,isDraft,mergeable",
        ],
        false,
    )?;
    serde_json::from_slice(&view).context("gh pr view returned invalid JSON")
}

fn short_oid(oid: &str) -> &str {
    &oid[..8.min(oid.len())]
}

pub fn plan_merge(cwd: &Path, method: PrMergeMethod) -> Result<PrMergePlan> {
    plan_merge_with_forge(cwd, method, &gh_binary(), &glab_binary())
}

#[cfg(test)]
fn plan_merge_with(cwd: &Path, method: PrMergeMethod, gh: &Path) -> Result<PrMergePlan> {
    plan_merge_with_forge(cwd, method, gh, &glab_binary())
}

fn plan_merge_with_forge(
    cwd: &Path,
    method: PrMergeMethod,
    gh: &Path,
    glab: &Path,
) -> Result<PrMergePlan> {
    let status = inspect(cwd)?;
    let noun = status.forge.request_noun();
    if status.branch.starts_with("detached at ") {
        bail!("detached HEAD; check out the {noun} branch before merging");
    }
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before merging");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before merging");
    }
    let root = status.root;
    let head = git_text(&root, &["rev-parse", "HEAD"])?.trim().to_string();
    match status.forge {
        Forge::GitHub => github_merge_plan(&root, &head, &status.branch, method, gh),
        Forge::GitLab => gitlab_merge_plan(&root, &head, &status.branch, method, glab),
    }
}

fn github_merge_plan(
    root: &Path,
    head: &str,
    branch: &str,
    method: PrMergeMethod,
    gh: &Path,
) -> Result<PrMergePlan> {
    let view = pull_request_view(root, gh)?;
    let number = view
        .get("number")
        .and_then(Value::as_u64)
        .context("gh pr view did not return a pull request number")?;
    let state = string_field(&view, "state");
    if !state.eq_ignore_ascii_case("OPEN") {
        bail!("pull request #{number} is {state}; only an open pull request can be merged");
    }
    let draft = view
        .get("isDraft")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if draft {
        bail!("pull request #{number} is a draft; mark it ready before merging");
    }
    let head_ref = string_field(&view, "headRefName");
    if head_ref != branch {
        bail!(
            "current branch {} is not the pull request head {head_ref}; check out the PR branch",
            branch
        );
    }
    let head_oid = string_field(&view, "headRefOid");
    if head_oid != head {
        bail!(
            "local HEAD {} has moved from pull request head {}; push before merging",
            short_oid(head),
            short_oid(&head_oid)
        );
    }
    if string_field(&view, "mergeable").eq_ignore_ascii_case("CONFLICTING") {
        bail!("pull request #{number} has conflicts; resolve them before merging");
    }
    Ok(PrMergePlan {
        root: root.to_path_buf(),
        number,
        url: string_field(&view, "url"),
        title: string_field(&view, "title"),
        method,
        branch: branch.to_string(),
        head_oid,
        forge: Forge::GitHub,
    })
}

fn gitlab_merge_plan(
    root: &Path,
    head: &str,
    branch: &str,
    method: PrMergeMethod,
    glab: &Path,
) -> Result<PrMergePlan> {
    let view = gitlab_merge_request_view(root, glab, branch)?;
    let number = view
        .get("iid")
        .and_then(Value::as_u64)
        .context("glab mr view did not return a merge request number")?;
    if !gitlab_is_open(&view) {
        bail!(
            "merge request #{number} is {}; only an open merge request can be merged",
            gitlab_state(&view)
        );
    }
    if gitlab_draft(&view) {
        bail!("merge request #{number} is a draft; mark it ready before merging");
    }
    let head_ref = string_field(&view, "source_branch");
    if head_ref != branch {
        bail!(
            "current branch {branch} is not the merge request head {head_ref}; check out the MR branch"
        );
    }
    let head_oid = gitlab_head_oid(&view);
    if head_oid.is_empty() {
        bail!("glab mr view did not return a merge request head SHA");
    }
    if head_oid != head {
        bail!(
            "local HEAD {} has moved from merge request head {}; push before merging",
            short_oid(head),
            short_oid(&head_oid)
        );
    }
    if gitlab_conflicting(&view) {
        bail!("merge request #{number} has conflicts; resolve them before merging");
    }
    Ok(PrMergePlan {
        root: root.to_path_buf(),
        number,
        url: string_field(&view, "web_url"),
        title: string_field(&view, "title"),
        method,
        branch: branch.to_string(),
        head_oid,
        forge: Forge::GitLab,
    })
}

pub fn merge(plan: &PrMergePlan) -> Result<()> {
    merge_with_forge(plan, &gh_binary(), &glab_binary())
}

#[cfg(test)]
fn merge_with(plan: &PrMergePlan, gh: &Path) -> Result<()> {
    merge_with_forge(plan, gh, &glab_binary())
}

fn merge_with_forge(plan: &PrMergePlan, gh: &Path, glab: &Path) -> Result<()> {
    let status = inspect(&plan.root)?;
    if status.forge != plan.forge {
        bail!("the request forge changed; reopen the merge preview");
    }
    match plan.forge {
        Forge::GitHub => github_merge(plan, gh),
        Forge::GitLab => gitlab_merge(plan, glab),
    }
}

fn github_merge(plan: &PrMergePlan, gh: &Path) -> Result<()> {
    let view = pull_request_view(&plan.root, gh)?;
    let number = view
        .get("number")
        .and_then(Value::as_u64)
        .context("gh pr view did not return a pull request number")?;
    let state = string_field(&view, "state");
    if number != plan.number {
        bail!("the current pull request changed; reopen the merge preview");
    }
    if !state.eq_ignore_ascii_case("OPEN") {
        bail!("pull request #{} is {state}", plan.number);
    }
    if string_field(&view, "mergeable").eq_ignore_ascii_case("CONFLICTING") {
        bail!("pull request #{} now has conflicts", plan.number);
    }
    let head_oid = string_field(&view, "headRefOid");
    if head_oid != plan.head_oid {
        bail!("pull request head moved; reopen the merge preview");
    }
    let number = plan.number.to_string();
    run_gh(
        &plan.root,
        gh,
        &["pr", "merge", number.as_str(), plan.method.gh_flag()],
        false,
    )?;
    Ok(())
}

fn gitlab_merge(plan: &PrMergePlan, glab: &Path) -> Result<()> {
    let view = gitlab_merge_request_view(&plan.root, glab, &plan.branch)?;
    let number = view
        .get("iid")
        .and_then(Value::as_u64)
        .context("glab mr view did not return a merge request number")?;
    if number != plan.number {
        bail!("the current merge request changed; reopen the merge preview");
    }
    if !gitlab_is_open(&view) {
        bail!("merge request #{} is {}", plan.number, gitlab_state(&view));
    }
    if gitlab_conflicting(&view) {
        bail!("merge request #{} now has conflicts", plan.number);
    }
    let head_oid = gitlab_head_oid(&view);
    if head_oid != plan.head_oid {
        bail!("merge request head moved; reopen the merge preview");
    }
    let number = plan.number.to_string();
    let mut args = vec![
        "mr",
        "merge",
        number.as_str(),
        "--sha",
        plan.head_oid.as_str(),
        "--yes",
        "--auto-merge=false",
    ];
    match plan.method {
        PrMergeMethod::Squash => args.push("--squash"),
        PrMergeMethod::Merge => {}
        PrMergeMethod::Rebase => args.push("--rebase"),
    }
    run_glab(&plan.root, glab, &args)?;
    Ok(())
}

fn run_gh(root: &Path, gh: &Path, args: &[&str], allow_pending: bool) -> Result<Vec<u8>> {
    let label = format!("{} {}", gh.display(), args.join(" "));
    let output = run_command_with_timeout(gh_command(root, gh, args), &label, GH_TIMEOUT)?;
    if output.status.success() || (allow_pending && output.status.code() == Some(8)) {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if allow_pending && stderr.to_lowercase().contains("no checks reported") {
        return Ok(b"[]".to_vec());
    }
    let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    bail!(
        "gh {command} failed: {}",
        if stderr.is_empty() {
            "no error output"
        } else {
            &stderr
        }
    )
}

pub(crate) fn gh_command(root: &Path, gh: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(gh);
    command
        .args(args)
        .current_dir(root)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1");
    command
}

fn run_gh_allow_no_pr(root: &Path, gh: &Path, args: &[&str]) -> Result<Option<Vec<u8>>> {
    let label = format!("{} {}", gh.display(), args.join(" "));
    let output = run_command_with_timeout(gh_command(root, gh, args), &label, GH_TIMEOUT)?;
    if output.status.success() {
        return Ok(Some(output.stdout));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.to_lowercase().contains("no pull requests found") {
        return Ok(None);
    }
    bail!(
        "gh pr view failed: {}",
        if stderr.is_empty() {
            "no error output"
        } else {
            &stderr
        }
    )
}

fn glab_merge_request_exists(root: &Path, glab: &Path, branch: &str) -> Result<Option<String>> {
    let list = run_glab(
        root,
        glab,
        &["mr", "list", "--source-branch", branch, "--output", "json"],
    )?;
    let list: Vec<Value> =
        serde_json::from_slice(&list).context("glab mr list returned invalid JSON")?;
    Ok(list
        .first()
        .map(|value| string_field(value, "web_url"))
        .filter(|url| !url.is_empty()))
}

fn run_glab(root: &Path, glab: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let label = format!("{} {}", glab.display(), args.join(" "));
    let output = run_command_with_timeout(glab_command(root, glab, args), &label, GH_TIMEOUT)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    bail!(
        "glab {command} failed: {}",
        if stderr.is_empty() {
            "no error output"
        } else {
            &stderr
        }
    )
}

fn run_glab_allow_no_pipeline(root: &Path, glab: &Path, args: &[&str]) -> Result<Option<Vec<u8>>> {
    let label = format!("{} {}", glab.display(), args.join(" "));
    let output = run_command_with_timeout(glab_command(root, glab, args), &label, GH_TIMEOUT)?;
    if output.status.success() {
        return Ok(Some(output.stdout));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.to_lowercase().contains("no pipeline found") {
        return Ok(None);
    }
    let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    bail!(
        "glab {command} failed: {}",
        if stderr.is_empty() {
            "no error output"
        } else {
            &stderr
        }
    )
}

pub(crate) fn glab_command(root: &Path, glab: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(glab);
    command
        .args(args)
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

pub fn plan_pr(cwd: &Path, title: Option<&str>) -> Result<PullRequestPlan> {
    plan_pr_with_forge(cwd, title, &gh_binary(), &glab_binary())
}

pub(crate) fn plan_pr_with(cwd: &Path, title: Option<&str>, gh: &Path) -> Result<PullRequestPlan> {
    plan_pr_with_forge(cwd, title, gh, &glab_binary())
}

pub(crate) fn plan_pr_with_forge(
    cwd: &Path,
    title: Option<&str>,
    gh: &Path,
    glab: &Path,
) -> Result<PullRequestPlan> {
    let status = inspect(cwd)?;
    if status.branch.starts_with("detached at ") {
        bail!("detached HEAD; check out a branch before opening a request");
    }
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before opening a request");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before opening a request");
    }
    let root = status.root;
    let remotes = git_text(&root, &["remote"])?;
    if !remotes.lines().any(|remote| remote.trim() == "origin") {
        bail!("no origin remote; push the branch to origin before opening a request");
    }
    let origin_url = git_text(&root, &["remote", "get-url", "origin"])?;
    let forge = Forge::from_remote(&origin_url);
    let noun = forge.request_noun();
    let (repo, base) = match forge {
        Forge::GitHub => {
            let origin_url = remote_url_for_gh(&origin_url);
            let view = run_gh(
                &root,
                gh,
                &[
                    "repo",
                    "view",
                    &origin_url,
                    "--json",
                    "nameWithOwner,defaultBranchRef",
                ],
                false,
            )?;
            let view: Value =
                serde_json::from_slice(&view).context("gh repo view returned invalid JSON")?;
            let repo = string_field(&view, "nameWithOwner");
            if repo.is_empty() {
                bail!("gh repo view did not return a repository name");
            }
            let base = view
                .get("defaultBranchRef")
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .context("gh repo view did not return a default branch")?
                .to_string();
            (repo, base)
        }
        Forge::GitLab => {
            let view = run_glab(
                &root,
                glab,
                &["repo", "view", &origin_url, "--output", "json"],
            )?;
            let view: Value =
                serde_json::from_slice(&view).context("glab repo view returned invalid JSON")?;
            let repo = string_field(&view, "path_with_namespace");
            if repo.is_empty() {
                bail!("glab repo view did not return a repository name");
            }
            let base = string_field(&view, "default_branch");
            if base.is_empty() {
                bail!("glab repo view did not return a default branch");
            }
            (repo, base)
        }
    };
    let base_head = git_text(&root, &["rev-parse", "--verify", &format!("origin/{base}")])
        .with_context(|| format!("cannot resolve origin/{base}; fetch before opening a {noun}"))?;
    match forge {
        Forge::GitHub => {
            if let Some(existing) = run_gh_allow_no_pr(
                &root,
                gh,
                &[
                    "pr",
                    "view",
                    &status.branch,
                    "--repo",
                    &repo,
                    "--json",
                    "url,number,state,baseRefName",
                ],
            )? {
                let existing: Value = serde_json::from_slice(&existing)
                    .context("gh pr view returned invalid JSON")?;
                let state = string_field(&existing, "state");
                let existing_base = string_field(&existing, "baseRefName");
                let same_base = existing_base.is_empty() || existing_base == base;
                if state != "CLOSED" && state != "MERGED" && same_base {
                    let url = string_field(&existing, "url");
                    bail!(
                        "a pull request already exists for {}: {}",
                        status.branch,
                        if url.is_empty() {
                            "see gh pr view"
                        } else {
                            &url
                        }
                    );
                }
            }
        }
        Forge::GitLab => {
            if let Some(url) = glab_merge_request_exists(&root, glab, &status.branch)? {
                bail!(
                    "a merge request already exists for {}: {url}",
                    status.branch
                );
            }
        }
    }
    let range = format!("origin/{base}..HEAD");
    let ahead = git_text(&root, &["rev-list", "--count", &range])?
        .parse::<usize>()
        .context("cannot parse commits ahead of the remote base")?;
    if ahead == 0 {
        bail!("no commits ahead of origin/{base}; push the branch before opening a pull request");
    }
    let head = current_head(&root)?.context("the branch has no commits to open a pull request")?;
    let branch_ref = format!("refs/remotes/origin/{}", status.branch);
    let remote_head = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", &branch_ref])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        // A restricted fetch refspec can publish the branch without creating
        // the remote-tracking ref. Ask the remote directly before refusing.
        .or_else(|| remote_branch_head(&root, &status.branch));
    let Some(remote_head) = remote_head else {
        bail!(
            "branch {} is not on origin; push it before opening a pull request",
            status.branch
        );
    };
    if remote_head != head {
        bail!(
            "branch {} is not pushed at HEAD; push it before opening a pull request",
            status.branch
        );
    }
    let log = git_text(
        &root,
        &[
            "log",
            "-n",
            &MAX_PR_COMMITS.to_string(),
            "--format=%s",
            &range,
        ],
    )?;
    let head_subject = git_text(&root, &["log", "-1", "--format=%s", "HEAD"])?;
    let (title, mut body, commits) = pull_request_text(&log, ahead, title, Some(&head_subject));
    if let Some(number) = task_issue_number(&status.branch) {
        body = append_closing_reference(body, number);
    }
    Ok(PullRequestPlan {
        root,
        branch: status.branch,
        head,
        base_head,
        remote: "origin".to_string(),
        repo,
        base,
        title,
        body,
        commit_count: ahead,
        commits,
        forge,
    })
}

pub fn create_pr(plan: &PullRequestPlan) -> Result<PullRequestOutcome> {
    create_pr_with_forge(plan, &gh_binary(), &glab_binary())
}

pub(crate) fn create_pr_with(plan: &PullRequestPlan, gh: &Path) -> Result<PullRequestOutcome> {
    create_pr_with_forge(plan, gh, &glab_binary())
}

pub(crate) fn create_pr_with_forge(
    plan: &PullRequestPlan,
    gh: &Path,
    glab: &Path,
) -> Result<PullRequestOutcome> {
    let status = inspect(&plan.root)?;
    if status.branch != plan.branch {
        bail!(
            "branch changed from {} to {}; review the pull request again",
            plan.branch,
            status.branch
        );
    }
    if let Some(operation) = status.operation.as_deref() {
        bail!("{operation} is in progress; finish it before opening a pull request");
    }
    if status.conflicts {
        bail!("unresolved conflicts; resolve them before opening a pull request");
    }
    if current_head(&plan.root)?.as_deref() != Some(plan.head.as_str()) {
        bail!("HEAD moved since the confirmation; review the pull request again");
    }
    let live_heads = live_remote_heads(&plan.root, &plan.remote, &[&plan.base, &plan.branch])?;
    let remote_base = live_heads
        .iter()
        .find(|(branch, _)| branch == &plan.base)
        .map(|(_, head)| head.as_str())
        .context("the live base branch is missing from the remote")?;
    if remote_base != plan.base_head {
        bail!(
            "the remote base branch {} moved since the confirmation; review the pull request again",
            plan.base
        );
    }
    let remote_head = live_heads
        .iter()
        .find(|(branch, _)| branch == &plan.branch)
        .map(|(_, head)| head.as_str())
        .context("the live source branch is missing from the remote")?;
    if remote_head != plan.head {
        bail!(
            "the remote branch {} moved since the confirmation; review the pull request again",
            plan.branch
        );
    }
    open_branch_request(
        &BranchRequest {
            forge: plan.forge,
            root: &plan.root,
            repo: Some(&plan.repo),
            branch: &plan.branch,
            base: &plan.base,
            title: &plan.title,
            body: &plan.body,
        },
        gh,
        glab,
    )
}

pub(crate) struct BranchRequest<'a> {
    pub forge: Forge,
    pub root: &'a Path,
    pub repo: Option<&'a str>,
    pub branch: &'a str,
    pub base: &'a str,
    pub title: &'a str,
    pub body: &'a str,
}

/// Opens one pull or merge request for a branch. The plan path passes the
/// repository so `gh` never guesses, and the orchestration ship path omits it
/// because it already runs in the repository root.
pub(crate) fn open_branch_request(
    request: &BranchRequest<'_>,
    gh: &Path,
    glab: &Path,
) -> Result<PullRequestOutcome> {
    let BranchRequest {
        forge,
        root,
        repo,
        branch,
        base,
        title,
        body,
    } = *request;
    let output = match forge {
        Forge::GitHub => {
            let mut args = vec!["pr", "create"];
            if let Some(repo) = repo {
                args.extend(["--repo", repo]);
            }
            args.extend([
                "--base", base, "--head", branch, "--title", title, "--body", body,
            ]);
            run_gh(root, gh, &args, false)?
        }
        Forge::GitLab => run_glab(
            root,
            glab,
            &[
                "mr",
                "create",
                "--title",
                title,
                "--description",
                body,
                "--source-branch",
                branch,
                "--target-branch",
                base,
                "--yes",
                "--no-editor",
            ],
        )?,
    };
    let output = String::from_utf8_lossy(&output);
    let url = output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://"))
        .with_context(|| {
            format!(
                "{} returned no {} URL",
                match forge {
                    Forge::GitHub => "gh pr create",
                    Forge::GitLab => "glab mr create",
                },
                forge.request_noun()
            )
        })?
        .to_string();
    let number = url.rsplit('/').next().and_then(|part| part.parse().ok());
    Ok(PullRequestOutcome { url, number, forge })
}

/// Finds an existing request for a branch. A lookup that fails is treated as
/// absent; the create command then reports a duplicate with the forge's own
/// message instead of hiding an outage.
pub(crate) fn existing_branch_request(
    forge: Forge,
    root: &Path,
    branch: &str,
    gh: &Path,
    glab: &Path,
) -> Option<String> {
    match forge {
        Forge::GitHub => {
            let output = gh_command(
                root,
                gh,
                &[
                    "pr", "list", "--head", branch, "--state", "all", "--json", "url", "--limit",
                    "1",
                ],
            )
            .output()
            .ok()?;
            if !output.status.success() {
                return None;
            }
            let value: Value = serde_json::from_slice(&output.stdout).ok()?;
            value
                .as_array()?
                .first()?
                .get("url")?
                .as_str()
                .map(str::to_string)
        }
        Forge::GitLab => glab_merge_request_exists(root, glab, branch).ok().flatten(),
    }
}

/// A `/task` worktree names its branch `issue-<number>`, so a pull request
/// opened from it closes the issue that created it.
fn task_issue_number(branch: &str) -> Option<u64> {
    branch
        .strip_prefix("issue-")?
        .parse()
        .ok()
        .filter(|number| *number > 0)
}

fn append_closing_reference(mut body: String, number: u64) -> String {
    let closing = format!("Closes #{number}");
    if body.lines().any(|line| line.trim() == closing) {
        return body;
    }
    let reserve = closing.chars().count() + 2;
    let budget = MAX_PR_BODY_CHARS.saturating_sub(reserve);
    if body.chars().count() > budget {
        body = body.chars().take(budget).collect();
    }
    if !body.is_empty() {
        body.push_str("\n\n");
    }
    body.push_str(&closing);
    body
}

fn pull_request_text(
    log: &str,
    total_commits: usize,
    supplied: Option<&str>,
    head_subject: Option<&str>,
) -> (String, String, Vec<String>) {
    let mut subjects = log
        .lines()
        .map(sanitize_pr_text)
        .filter(|subject| !subject.is_empty())
        .collect::<Vec<_>>();
    subjects.truncate(MAX_PR_COMMITS);
    let title = supplied
        .map(sanitize_pr_text)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            head_subject
                .map(sanitize_pr_text)
                .filter(|title| !title.is_empty())
        })
        .unwrap_or_else(|| "Baton changes".to_string())
        .chars()
        .take(MAX_PR_TITLE_CHARS)
        .collect();
    let body = loop {
        let omitted = total_commits.saturating_sub(subjects.len());
        let mut body_lines = vec!["## Summary".to_string(), String::new()];
        body_lines.extend(subjects.iter().map(|subject| format!("- {subject}")));
        if omitted > 0 {
            body_lines.push(if omitted == 1 {
                "- and 1 earlier commit".to_string()
            } else {
                format!("- and {omitted} earlier commits")
            });
        }
        let body = body_lines.join("\n");
        if body.chars().count() <= MAX_PR_BODY_CHARS {
            break body;
        }
        if subjects.is_empty() {
            break body.chars().take(MAX_PR_BODY_CHARS).collect();
        }
        subjects.pop();
    };
    (title, body, subjects)
}

fn live_remote_heads(
    root: &Path,
    remote: &str,
    branches: &[&str],
) -> Result<Vec<(String, String)>> {
    let references = branches
        .iter()
        .map(|branch| format!("refs/heads/{branch}"))
        .collect::<Vec<_>>();
    let mut command = Command::new("git");
    command
        .args(["ls-remote", "--heads", remote])
        .args(&references)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0");
    let output = run_command_with_timeout(
        command,
        &format!("git ls-remote {remote}/{}", branches.join(",")),
        GIT_REMOTE_TIMEOUT,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "cannot read {remote}/{}: {}",
            branches.join(","),
            if stderr.is_empty() {
                "git ls-remote failed"
            } else {
                &stderr
            }
        );
    }
    let output = String::from_utf8_lossy(&output.stdout);
    let heads = output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let head = parts.next()?;
            let reference = parts.next()?;
            let branch = reference.strip_prefix("refs/heads/")?;
            Some((branch.to_string(), head.to_string()))
        })
        .collect::<Vec<_>>();
    for branch in branches {
        if !heads.iter().any(|(name, _)| name == branch) {
            bail!("cannot read {remote}/{branch}: the branch is missing from the remote");
        }
    }
    Ok(heads)
}

// A test-only executable is written just before it runs, and another test's
// fork can inherit that write handle until it execs. Only test builds retry
// that transient ETXTBSY; a production spawn gets one attempt.
#[cfg(not(test))]
pub(crate) fn spawn_child(command: &mut Command, label: &str) -> Result<Child> {
    command
        .spawn()
        .with_context(|| format!("cannot run {label}"))
}

#[cfg(test)]
pub(crate) fn spawn_child(command: &mut Command, label: &str) -> Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && attempts < BUSY_SPAWN_ATTEMPTS =>
            {
                attempts += 1;
                std::thread::sleep(BUSY_SPAWN_DELAY);
            }
            Err(error) => return Err(error).with_context(|| format!("cannot run {label}")),
        }
    }
}

pub(crate) fn run_command_with_timeout(
    command: Command,
    label: &str,
    timeout: Duration,
) -> Result<Output> {
    run_command_with_timeout_cancel(command, label, timeout, None)
}

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed))
}

pub(crate) fn run_command_with_timeout_cancel(
    mut command: Command,
    label: &str,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let job = ChildJob::new().with_context(|| format!("cannot create a job object for {label}"))?;
    let mut child = spawn_child(&mut command, label)?;
    if let Err(error) = job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error).with_context(|| format!("cannot contain {label} in a job object"));
    }
    let mut stdout = child
        .stdout
        .take()
        .context("child stdout was not captured")?;
    let mut stderr = child
        .stderr
        .take()
        .context("child stderr was not captured")?;
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.read_to_end(&mut bytes);
        (read, bytes)
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stderr.read_to_end(&mut bytes);
        (read, bytes)
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if cancelled(cancel) => {
                kill_child_tree(&mut child, &job);
                let _ = child.wait();
                wait_for_readers(
                    &stdout_reader,
                    &stderr_reader,
                    Instant::now() + Duration::from_secs(1),
                );
                bail!("{label} cancelled");
            }
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(CHILD_POLL_INTERVAL);
            }
            Ok(None) => {
                kill_child_tree(&mut child, &job);
                let _ = child.wait();
                wait_for_readers(
                    &stdout_reader,
                    &stderr_reader,
                    Instant::now() + Duration::from_secs(1),
                );
                bail!("{label} timed out after {timeout:?}");
            }
            Err(error) => {
                kill_child_tree(&mut child, &job);
                let _ = child.wait();
                wait_for_readers(
                    &stdout_reader,
                    &stderr_reader,
                    Instant::now() + Duration::from_secs(1),
                );
                return Err(error).with_context(|| format!("cannot wait for {label}"));
            }
        }
    };
    if !wait_for_readers(&stdout_reader, &stderr_reader, started + timeout) {
        kill_child_tree(&mut child, &job);
        wait_for_readers(
            &stdout_reader,
            &stderr_reader,
            Instant::now() + Duration::from_secs(1),
        );
        bail!("{label} output did not close before the {timeout:?} timeout");
    }
    let (stdout_read, stdout) = stdout_reader
        .join()
        .map_err(|_| anyhow!("{label} stdout reader panicked"))?;
    let (stderr_read, stderr) = stderr_reader
        .join()
        .map_err(|_| anyhow!("{label} stderr reader panicked"))?;
    stdout_read.with_context(|| format!("cannot read {label} stdout"))?;
    stderr_read.with_context(|| format!("cannot read {label} stderr"))?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn wait_for_readers<T, U>(
    stdout: &std::thread::JoinHandle<T>,
    stderr: &std::thread::JoinHandle<U>,
    deadline: Instant,
) -> bool {
    while !stdout.is_finished() || !stderr.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(CHILD_POLL_INTERVAL);
    }
    true
}

fn kill_child_tree(child: &mut Child, job: &ChildJob) {
    #[cfg(unix)]
    {
        let _ = job;
        kill_process_group(child.id());
    }
    #[cfg(windows)]
    {
        job.terminate();
        let _ = child.kill();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = job;
        let _ = child.kill();
    }
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    // The child is a process-group leader; a negative pid signals the whole group.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

/// Keeps a child and its descendants together so a timeout stops the whole
/// tree. Unix uses a process group; Windows uses a job object with
/// kill-on-close, so a lingering descendant cannot outlive the command.
#[cfg(windows)]
struct ChildJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ChildJob {
    fn new() -> std::io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            let error = std::io::Error::last_os_error();
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
            return Err(error);
        }
        Ok(Self(handle))
    }

    fn assign(&self, child: &Child) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        let assigned = unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                self.0,
                child.as_raw_handle() as _,
            )
        };
        if assigned == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn terminate(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for ChildJob {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(not(windows))]
struct ChildJob;

#[cfg(not(windows))]
impl ChildJob {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    fn assign(&self, _child: &Child) -> std::io::Result<()> {
        Ok(())
    }
}

/// A spawned child contained in its own process tree, so a cancel or timeout
/// stops descendants as well. Long-running onboarding jobs use this.
pub(crate) struct ContainedChild {
    child: Child,
    job: ChildJob,
}

impl ContainedChild {
    pub(crate) fn spawn(command: &mut Command, label: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let job =
            ChildJob::new().with_context(|| format!("cannot create a job object for {label}"))?;
        let mut child = spawn_child(command, label)?;
        if let Err(error) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error).with_context(|| format!("cannot contain {label} in a job object"));
        }
        Ok(Self { child, job })
    }

    pub(crate) fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub(crate) fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.child.stdin.take()
    }

    pub(crate) fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.stdout.take()
    }

    pub(crate) fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.stderr.take()
    }

    pub(crate) fn kill_tree(&mut self) {
        kill_child_tree(&mut self.child, &self.job);
        let _ = self.child.wait();
    }
}

pub(crate) fn remote_url_for_gh(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    for scheme in ["https://", "http://"] {
        if lower.starts_with(scheme) {
            let rest = &url[scheme.len()..];
            if let Some(at) = rest.find('@') {
                if !rest[..at].contains('/') {
                    return format!("{scheme}{}", &rest[at + 1..]);
                }
            }
            return format!("{scheme}{rest}");
        }
    }
    url.to_string()
}

fn sanitize_pr_text(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn generate_message(files: &[String]) -> String {
    let first = files.first().map(String::as_str).unwrap_or("changes");
    let base = first
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(first);
    let base = sanitize_message(base);
    let message = if files.len() == 1 {
        format!("baton: update {base}")
    } else {
        format!("baton: update {} files", files.len())
    };
    message.chars().take(MAX_MESSAGE_CHARS).collect()
}

fn head_sha(root: &Path) -> Result<Option<String>> {
    match git_text(root, &["rev-parse", "--verify", "HEAD"]) {
        Ok(sha) if !sha.trim().is_empty() => Ok(Some(sha.trim().to_string())),
        _ => Ok(None),
    }
}

fn remote_branch_head(root: &Path, branch: &str) -> Option<String> {
    let output = Command::new("git")
        .args(["ls-remote", "origin", &format!("refs/heads/{branch}")])
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .filter(|sha| sha.len() == 40)
        .map(str::to_string)
}

fn current_head(root: &Path) -> Result<Option<String>> {
    head_sha(root)
}

fn tree_fingerprint(root: &Path, mode: CommitMode) -> Result<String> {
    if mode == CommitMode::Staged {
        return Ok(git_text(root, &["write-tree"])?.trim().to_string());
    }
    crate::worktree::sweep_stale_temp_indexes_once();
    let index = std::env::temp_dir().join(format!("baton-git-index-{}", uuid::Uuid::new_v4()));
    let index_text = index.to_string_lossy().to_string();
    let result = (|| -> Result<String> {
        let real_index = git_text(root, &["rev-parse", "--git-path", "index"])?;
        let real_index = PathBuf::from(real_index.trim());
        let real_index = if real_index.is_absolute() {
            real_index
        } else {
            root.join(real_index)
        };
        if real_index.is_file() {
            std::fs::copy(&real_index, &index)
                .with_context(|| format!("cannot copy {}", real_index.display()))?;
        } else {
            git_text_with_env(
                root,
                &["read-tree", "--empty"],
                &[("GIT_INDEX_FILE", &index_text)],
            )?;
        }
        git_text_with_env(
            root,
            &["add", "-A", "--", "."],
            &[("GIT_INDEX_FILE", &index_text)],
        )?;
        let tree = git_text_with_env(root, &["write-tree"], &[("GIT_INDEX_FILE", &index_text)])?;
        Ok(tree.trim().to_string())
    })();
    let _ = std::fs::remove_file(&index);
    let _ = std::fs::remove_file(index.with_extension("lock"));
    result
}

fn validate_message(message: &str) -> Result<String> {
    if message.chars().any(char::is_control) {
        bail!("commit message cannot contain control characters");
    }
    let message = message.chars().take(MAX_MESSAGE_CHARS).collect::<String>();
    if message.trim().is_empty() {
        bail!("commit message cannot be empty");
    }
    Ok(message)
}

fn sanitize_message(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_MESSAGE_CHARS)
        .collect()
}

/// The repository root for a path the caller has already confirmed lies in a
/// worktree. This skips the extra `--is-inside-work-tree` process that
/// `repository_root` runs for an explicit error message.
pub fn worktree_root(cwd: &Path) -> Result<PathBuf> {
    let output = git_bytes(cwd, &["rev-parse", "--show-toplevel"])?;
    let text = std::str::from_utf8(&output)
        .context("git reported a repository root that is not valid UTF-8")?;
    let root = text.strip_suffix('\n').unwrap_or(text);
    if root.is_empty() {
        bail!("not inside a git repository: {}", cwd.display());
    }
    Ok(PathBuf::from(root))
}

fn repo_root(cwd: &Path) -> Result<PathBuf> {
    let inside = Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(cwd)
        .output()
        .with_context(|| format!("cannot run git in {}", cwd.display()))?;
    if !inside.status.success() || String::from_utf8_lossy(&inside.stdout).trim() != "true" {
        bail!("not inside a git repository: {}", cwd.display());
    }
    worktree_root(cwd)
}

/// The repository root for a path, including a linked worktree.
pub fn repository_root(cwd: &Path) -> Result<PathBuf> {
    repo_root(cwd)
}

/// True when `cwd` is the repository's main worktree. A file restore in the
/// main worktree can overwrite another thread's edits, because every thread
/// that opens the same checkout shares those files.
pub fn is_main_worktree(cwd: &Path) -> Result<bool> {
    let root = repo_root(cwd)?;
    let listing = git_text(&root, &["worktree", "list", "--porcelain"])?;
    let main = listing
        .lines()
        .find_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from);
    let root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    Ok(match main {
        Some(main) => std::fs::canonicalize(&main).unwrap_or(main) == root,
        // No listing means git could not name the main checkout; treat the
        // checkout as shared rather than risk another thread's files.
        None => true,
    })
}

fn revision_counts(root: &Path, upstream: &str) -> Result<(usize, usize)> {
    let value = git_text(
        root,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{upstream}...HEAD"),
        ],
    )?;
    let mut parts = value.split_whitespace();
    let behind = parts.next().and_then(|value| value.parse().ok());
    let ahead = parts.next().and_then(|value| value.parse().ok());
    match (ahead, behind) {
        (Some(ahead), Some(behind)) => Ok((ahead, behind)),
        _ => bail!("cannot parse revision counts from git"),
    }
}

fn in_progress_operation(root: &Path) -> Result<Option<String>> {
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "BISECT_LOG",
    ] {
        let path = git_text(root, &["rev-parse", "--git-path", name])?;
        let path = PathBuf::from(path.trim());
        let path = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        if path.exists() {
            return Ok(Some(match name {
                "MERGE_HEAD" => "a merge".to_string(),
                "CHERRY_PICK_HEAD" => "a cherry-pick".to_string(),
                "REVERT_HEAD" => "a revert".to_string(),
                "rebase-merge" | "rebase-apply" => "a rebase".to_string(),
                "sequencer" => "a cherry-pick or revert sequence".to_string(),
                "BISECT_LOG" => "a bisect".to_string(),
                _ => name.to_string(),
            }));
        }
    }
    Ok(None)
}

fn status_entries(root: &Path) -> Result<StatusEntries> {
    let output = git_bytes(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ],
    )?;
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    let mut conflicts = false;
    let mut entries = output.split(|byte| *byte == 0);
    while let Some(entry) = entries.next() {
        if entry.is_empty() {
            continue;
        }
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0] as char;
        let y = entry[1] as char;
        if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            conflicts = true;
        }
        let path = std::str::from_utf8(&entry[3..])
            .context("git reported a path that is not valid UTF-8")?
            .to_string();
        if x == '?' && y == '?' {
            untracked.push(path);
            continue;
        }
        let original = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            match entries.next() {
                Some(value) => Some(
                    std::str::from_utf8(value)
                        .context("git reported a rename source that is not valid UTF-8")?
                        .to_string(),
                ),
                None => None,
            }
        } else {
            None
        };
        let change = GitChange {
            status: format!("{x}{y}"),
            path,
            original,
        };
        if x != ' ' {
            staged.push(change.clone());
        }
        if y != ' ' {
            unstaged.push(change);
        }
    }
    Ok(StatusEntries {
        staged,
        unstaged,
        untracked,
        conflicts,
    })
}

pub(crate) fn git_text(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = git_bytes(cwd, args)?;
    Ok(String::from_utf8_lossy(&output).trim().to_string())
}

fn git_text_with_env(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q", "-b", "main"]);
        let hooks = std::env::temp_dir().join("baton-test-no-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        git(
            root.path(),
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        git(root.path(), &["config", "commit.gpgsign", "false"]);
        git(root.path(), &["config", "push.autoSetupRemote", "false"]);
        git(root.path(), &["config", "status.showUntrackedFiles", "all"]);
        let excludes = std::env::temp_dir().join("baton-test-empty-excludes");
        std::fs::write(&excludes, "").unwrap();
        git(
            root.path(),
            &["config", "core.excludesFile", excludes.to_str().unwrap()],
        );
        git(root.path(), &["config", "user.email", "test@test"]);
        git(root.path(), &["config", "user.name", "test"]);
        std::fs::write(root.path().join("base.txt"), "base\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-q", "-m", "init"]);
        root
    }

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn bare_remote() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "--bare", "-q", "-b", "main"]);
        root
    }

    fn add_remote(repo: &Path, name: &str, remote: &Path) {
        git(repo, &["remote", "add", name, remote.to_str().unwrap()]);
    }

    #[test]
    fn inspect_reports_clean_and_dirty_worktrees() {
        let repo = repo();
        let status = inspect(repo.path()).unwrap();
        assert!(status.is_clean());
        assert!(status.operation.is_none());
        assert!(status.staged.is_empty());

        std::fs::write(repo.path().join("new.txt"), "new\n").unwrap();
        let status = inspect(repo.path()).unwrap();
        assert!(!status.is_clean());
        assert_eq!(status.changed_files(), vec!["new.txt".to_string()]);
        assert_eq!(status.untracked, vec!["new.txt".to_string()]);
    }

    #[test]
    fn inspect_separates_staged_and_unstaged_changes() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "staged\n").unwrap();
        git(repo.path(), &["add", "base.txt"]);
        std::fs::write(repo.path().join("base.txt"), "unstaged\n").unwrap();
        let status = inspect(repo.path()).unwrap();
        assert_eq!(status.staged_files(), vec!["base.txt".to_string()]);
        assert_eq!(status.unstaged.len(), 1);
        assert_eq!(status.unstaged[0].path, "base.txt");
    }

    #[test]
    fn inspect_reports_upstream_ahead_and_behind() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "second\n").unwrap();
        git(repo.path(), &["commit", "-qam", "second"]);
        std::fs::write(repo.path().join("base.txt"), "third\n").unwrap();
        git(repo.path(), &["commit", "-qam", "third"]);
        git(repo.path(), &["checkout", "-q", "-b", "other", "HEAD~2"]);
        std::fs::write(repo.path().join("other.txt"), "other\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "other"]);
        let other = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        git(repo.path(), &["checkout", "-q", "main"]);
        git(
            repo.path(),
            &["remote", "add", "origin", "https://example.com/repo.git"],
        );
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", other.trim()],
        );
        git(
            repo.path(),
            &["branch", "--set-upstream-to=origin/main", "main"],
        );
        let status = inspect(repo.path()).unwrap();
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.ahead, status.behind), (2, 1));

        git(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );
        assert!(inspect(repo.path()).unwrap().upstream.is_none());
    }

    #[test]
    fn plan_refuses_a_clean_worktree_and_an_operation_in_progress() {
        let repo = repo();
        assert!(plan_commit(repo.path(), CommitMode::All, None).is_err());

        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        std::fs::write(repo.path().join(".git").join("MERGE_HEAD"), "deadbeef\n").unwrap();
        let error = plan_commit(repo.path(), CommitMode::All, None).unwrap_err();
        assert!(error.to_string().contains("merge"));
        std::fs::remove_file(repo.path().join(".git").join("MERGE_HEAD")).unwrap();

        for (marker, label) in [
            ("CHERRY_PICK_HEAD", "cherry-pick"),
            ("REVERT_HEAD", "revert"),
            ("rebase-merge", "rebase"),
            ("rebase-apply", "rebase"),
            ("sequencer", "sequence"),
            ("BISECT_LOG", "bisect"),
        ] {
            std::fs::write(repo.path().join(".git").join(marker), "x\n").unwrap();
            let error = plan_commit(repo.path(), CommitMode::All, None).unwrap_err();
            assert!(error.to_string().contains(label), "{marker}: {error}");
            std::fs::remove_file(repo.path().join(".git").join(marker)).unwrap();
        }
    }

    #[test]
    fn plan_refuses_an_unmerged_index_without_a_merge_marker() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "stash\n").unwrap();
        git(repo.path(), &["stash", "push", "-q"]);
        std::fs::write(repo.path().join("base.txt"), "main\n").unwrap();
        git(repo.path(), &["commit", "-qam", "main"]);
        let pop = Command::new("git")
            .args(["stash", "pop"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(!pop.status.success(), "the fixture must conflict");
        let status = inspect(repo.path()).unwrap();
        assert!(status.conflicts);
        let error = plan_commit(repo.path(), CommitMode::All, None).unwrap_err();
        assert!(error.to_string().contains("unresolved conflicts"));
    }

    #[test]
    fn commit_all_stages_modified_and_untracked_files() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "changed\n").unwrap();
        std::fs::write(repo.path().join("new.txt"), "new\n").unwrap();
        std::fs::write(repo.path().join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(repo.path().join("ignored.txt"), "ignored\n").unwrap();

        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        assert_eq!(plan.files.len(), 3);
        let outcome = commit(&plan).unwrap();
        assert_eq!(outcome.files, 3);
        assert!(outcome.sha.len() >= 4);
        assert!(outcome.message.starts_with("baton: update"));

        let committed =
            git_text(repo.path(), &["show", "--name-only", "--format=", "HEAD"]).unwrap();
        assert!(committed.contains("base.txt"));
        assert!(committed.contains("new.txt"));
        assert!(committed.contains(".gitignore"));
        assert!(!committed.contains("ignored.txt"));
        assert!(inspect(repo.path()).unwrap().is_clean());
    }

    #[test]
    fn commit_staged_leaves_unstaged_changes_in_the_worktree() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "staged\n").unwrap();
        git(repo.path(), &["add", "base.txt"]);
        std::fs::write(repo.path().join("base.txt"), "unstaged\n").unwrap();
        std::fs::write(repo.path().join("other.txt"), "other\n").unwrap();

        assert!(plan_commit(repo.path(), CommitMode::Staged, Some("bad\nmessage")).is_err());
        let long = plan_commit(
            repo.path(),
            CommitMode::Staged,
            Some(&"x".repeat(MAX_MESSAGE_CHARS + 1)),
        )
        .unwrap();
        assert_eq!(long.message.len(), MAX_MESSAGE_CHARS);

        let plan = plan_commit(repo.path(), CommitMode::Staged, Some("test: staged only")).unwrap();
        assert_eq!(plan.files, vec!["base.txt".to_string()]);
        let outcome = commit(&plan).unwrap();
        assert_eq!(
            git_text(repo.path(), &["rev-parse", "--short", "HEAD"]).unwrap(),
            outcome.sha
        );
        assert_eq!(
            git_text(repo.path(), &["log", "-1", "--format=%s"]).unwrap(),
            "test: staged only"
        );

        let status = inspect(repo.path()).unwrap();
        assert_eq!(status.unstaged.len(), 1);
        assert_eq!(status.unstaged[0].path, "base.txt");
        assert_eq!(status.untracked, vec!["other.txt".to_string()]);
    }

    #[test]
    fn generated_messages_name_one_file_and_count_many() {
        assert_eq!(
            generate_message(&["src/parser/mod.rs".to_string()]),
            "baton: update mod.rs"
        );
        assert_eq!(
            generate_message(&["a.txt".to_string(), "b.txt".to_string()]),
            "baton: update 2 files"
        );
    }

    #[test]
    fn commit_refuses_a_plan_from_another_branch() {
        let repo = repo();
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        git(repo.path(), &["checkout", "-q", "-b", "other"]);
        let error = commit(&plan).unwrap_err();
        assert!(error.to_string().contains("branch changed"));
        assert!(!inspect(repo.path()).unwrap().is_clean());
    }

    #[test]
    fn commit_refuses_a_plan_after_the_changes_move() {
        let repo = repo();
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        std::fs::write(repo.path().join("later.txt"), "later\n").unwrap();
        let error = commit(&plan).unwrap_err();
        assert!(error.to_string().contains("changes changed"));
        assert!(!inspect(repo.path()).unwrap().is_clean());
    }

    #[test]
    fn commit_refuses_a_content_change_after_the_plan() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "planned\n").unwrap();
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        std::fs::write(repo.path().join("base.txt"), "changed later\n").unwrap();
        let error = commit(&plan).unwrap_err();
        assert!(error.to_string().contains("changed after the confirmation"));
        assert!(!inspect(repo.path()).unwrap().is_clean());
        assert!(
            inspect(repo.path()).unwrap().staged_files().is_empty(),
            "a pre-staging refusal must not mutate the index"
        );
    }

    #[test]
    fn commit_all_includes_a_force_added_ignored_file() {
        let repo = repo();
        std::fs::write(repo.path().join(".gitignore"), "secret.txt\n").unwrap();
        git(repo.path(), &["add", ".gitignore"]);
        git(repo.path(), &["commit", "-q", "-m", "ignore"]);
        std::fs::write(repo.path().join("secret.txt"), "secret\n").unwrap();
        git(repo.path(), &["add", "-f", "secret.txt"]);

        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        assert!(
            plan.files.contains(&"secret.txt".to_string()),
            "{:?}",
            plan.files
        );
        commit(&plan).unwrap();
        let committed =
            git_text(repo.path(), &["show", "--name-only", "--format=", "HEAD"]).unwrap();
        assert!(
            committed.lines().any(|line| line == "secret.txt"),
            "{committed}"
        );
    }

    #[test]
    fn commit_refuses_a_head_move_on_the_same_branch() {
        let repo = repo();
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        git(
            repo.path(),
            &["commit", "--allow-empty", "-q", "-m", "moved"],
        );
        let error = commit(&plan).unwrap_err();
        assert!(error.to_string().contains("HEAD moved"));
    }

    #[test]
    fn failed_commit_reports_the_staged_index() {
        let repo = repo();
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        git(repo.path(), &["config", "core.hooksPath", ".git/hooks"]);
        let hook = repo.path().join(".git").join("hooks").join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        let error = commit(&plan).unwrap_err();
        assert!(error.to_string().contains("all changes are now staged"));
        assert!(!inspect(repo.path()).unwrap().staged_files().is_empty());
    }

    #[test]
    fn successful_hook_tree_changes_are_reported() {
        let repo = repo();
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        git(repo.path(), &["config", "core.hooksPath", ".git/hooks"]);
        let hook = repo.path().join(".git").join("hooks").join("pre-commit");
        std::fs::write(
            &hook,
            "#!/bin/sh\necho hook >> hook.txt\ngit add hook.txt\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        let error = commit(&plan).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("hooks changed the committed tree"),
            "{error}"
        );
        let committed =
            git_text(repo.path(), &["show", "--name-only", "--format=", "HEAD"]).unwrap();
        assert!(
            committed.lines().any(|line| line == "hook.txt"),
            "{committed}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn repository_root_preserves_a_trailing_space() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("repo ");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        assert_eq!(
            repo_root(&root).unwrap(),
            std::fs::canonicalize(&root).unwrap()
        );
    }

    #[test]
    fn display_changes_keeps_staged_and_unstaged_codes() {
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "staged\n").unwrap();
        git(repo.path(), &["add", "base.txt"]);
        std::fs::write(repo.path().join("base.txt"), "unstaged\n").unwrap();
        std::fs::write(repo.path().join("new.txt"), "new\n").unwrap();
        let status = inspect(repo.path()).unwrap();
        let rows = status.display_changes();
        assert!(
            rows.iter().any(|row| row.starts_with("MM base.txt")),
            "{rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.starts_with("?? new.txt")),
            "{rows:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_paths_are_rejected_instead_of_collapsed() {
        use std::os::unix::ffi::OsStringExt;

        let repo = repo();
        let name = std::ffi::OsString::from_vec(b"bad-\xff.txt".to_vec());
        std::fs::write(repo.path().join(name), "bad\n").unwrap();
        let error = inspect(repo.path()).unwrap_err();
        assert!(error.to_string().contains("not valid UTF-8"), "{error}");
    }

    #[test]
    fn detached_head_is_reported_as_detached() {
        let repo = repo();
        git(repo.path(), &["checkout", "-q", "--detach", "HEAD"]);
        let status = inspect(repo.path()).unwrap();
        assert!(status.branch.starts_with("detached at "));
        std::fs::write(repo.path().join("detached.txt"), "detached\n").unwrap();
        let plan = plan_commit(repo.path(), CommitMode::All, None).unwrap();
        commit(&plan).unwrap();
        assert!(inspect(repo.path()).unwrap().is_clean());
    }

    #[test]
    fn push_targets_prefer_the_configured_upstream() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(
            repo.path(),
            &["branch", "--set-upstream-to=origin/main", "main"],
        );
        std::fs::write(repo.path().join("ahead.txt"), "ahead\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "ahead"]);
        add_remote(repo.path(), "backup", bare.path());

        let targets = list_push_targets(repo.path()).unwrap();
        assert_eq!(targets[0].remote, "origin");
        assert!(targets[0].upstream);
        assert_eq!(targets[0].ahead, 1);
        assert_eq!(targets[0].behind, 0);
        assert_eq!(targets[1].remote, "backup");
        assert!(!targets[1].upstream);
    }

    #[test]
    fn push_targets_handle_a_remote_name_with_a_slash() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "team/origin", bare.path());
        git(
            repo.path(),
            &["update-ref", "refs/remotes/team/origin/main", "HEAD"],
        );
        git(
            repo.path(),
            &["branch", "--set-upstream-to=team/origin/main", "main"],
        );
        let targets = list_push_targets(repo.path()).unwrap();
        assert_eq!(targets[0].remote, "team/origin");
        assert!(targets[0].upstream);
    }

    #[test]
    fn push_target_uses_a_different_upstream_branch() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["checkout", "-q", "-b", "feature"]);
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(
            repo.path(),
            &["branch", "--set-upstream-to=origin/main", "feature"],
        );
        std::fs::write(repo.path().join("ahead.txt"), "ahead\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "ahead"]);
        let targets = list_push_targets(repo.path()).unwrap();
        assert_eq!(targets[0].remote, "origin");
        assert!(targets[0].upstream);
        assert_eq!(targets[0].remote_branch, "main");
        assert_eq!(targets[0].remote_ref, "refs/heads/main");
        assert_eq!(targets[0].ahead, 1);
    }

    #[test]
    fn missing_tracking_ref_does_not_fabricate_an_upstream() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(
            repo.path(),
            &["branch", "--set-upstream-to=origin/main", "main"],
        );
        git(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );
        let targets = list_push_targets(repo.path()).unwrap();
        assert!(!targets[0].upstream);
        assert_eq!(targets[0].remote_branch, "main");
        assert_eq!(targets[0].ahead, 0);
        assert_eq!(targets[0].behind, 0);
    }

    #[test]
    fn push_sends_the_branch_and_never_forces() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        std::fs::write(repo.path().join("pushed.txt"), "pushed\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "pushed"]);
        git(repo.path(), &["config", "push.recurseSubmodules", "only"]);
        git(repo.path(), &["config", "push.followTags", "true"]);
        git(repo.path(), &["tag", "-a", "v-test", "-m", "tag"]);

        let plan = plan_push(repo.path(), "origin").unwrap();
        let arguments = push_arguments(&plan);
        assert!(!arguments.iter().any(|argument| argument.contains("force")));
        assert_eq!(
            arguments,
            vec![
                "-c",
                "push.autoSetupRemote=false",
                "-c",
                "push.recurseSubmodules=check",
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--",
                "origin",
                &format!("{}:refs/heads/main", plan.head)
            ]
        );
        push(&plan).unwrap();
        let branch_remote = Command::new("git")
            .args(["config", "--get", "branch.main.remote"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let branch_merge = Command::new("git")
            .args(["config", "--get", "branch.main.merge"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            !branch_remote.status.success(),
            "push must not set upstream"
        );
        assert!(!branch_merge.status.success(), "push must not set upstream");
        let local = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let remote = git_text(bare.path(), &["rev-parse", "refs/heads/main"]).unwrap();
        assert_eq!(local, remote);
        let tags = Command::new("git")
            .args(["show-ref", "--tags"])
            .current_dir(bare.path())
            .output()
            .unwrap();
        assert!(!tags.status.success(), "push must not follow tags");
    }

    #[test]
    fn push_refuses_nothing_to_push_and_a_behind_branch() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["push", "-q", "-u", "origin", "main"]);
        let error = plan_push(repo.path(), "origin").unwrap_err();
        assert!(error.to_string().contains("nothing to push"), "{error}");

        git(repo.path(), &["checkout", "-q", "-b", "remote-work"]);
        std::fs::write(repo.path().join("remote.txt"), "remote\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "remote"]);
        let remote_head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        git(repo.path(), &["checkout", "-q", "main"]);
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", remote_head.trim()],
        );
        let error = plan_push(repo.path(), "origin").unwrap_err();
        assert!(error.to_string().contains("pull or merge"), "{error}");
    }

    #[test]
    fn push_refuses_no_remote_detached_head_and_an_operation() {
        let repo = repo();
        let error = list_push_targets(repo.path()).unwrap_err();
        assert!(error.to_string().contains("no git remote"), "{error}");

        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["checkout", "-q", "--detach", "HEAD"]);
        let error = list_push_targets(repo.path()).unwrap_err();
        assert!(error.to_string().contains("detached HEAD"), "{error}");
        git(repo.path(), &["checkout", "-q", "main"]);
        std::fs::write(repo.path().join(".git").join("MERGE_HEAD"), "x\n").unwrap();
        let error = list_push_targets(repo.path()).unwrap_err();
        assert!(error.to_string().contains("merge"), "{error}");
    }

    #[test]
    fn push_refuses_a_moved_head() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        std::fs::write(repo.path().join("first.txt"), "first\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "first"]);
        let plan = plan_push(repo.path(), "origin").unwrap();
        std::fs::write(repo.path().join("second.txt"), "second\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "second"]);
        let error = push(&plan).unwrap_err();
        assert!(error.to_string().contains("HEAD moved"), "{error}");
    }

    #[test]
    fn push_remote_named_like_an_option_stays_a_remote() {
        let repo = repo();
        let bare = bare_remote();
        git(
            repo.path(),
            &[
                "config",
                "remote.--force.url",
                bare.path().to_str().unwrap(),
            ],
        );
        git(
            repo.path(),
            &[
                "config",
                "remote.--force.fetch",
                "+refs/heads/*:refs/remotes/--force/*",
            ],
        );
        std::fs::write(repo.path().join("pushed.txt"), "pushed\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "pushed"]);
        let targets = list_push_targets(repo.path()).unwrap();
        assert!(targets.iter().any(|target| target.remote == "--force"));
        let plan = plan_push(repo.path(), "--force").unwrap();
        let arguments = push_arguments(&plan);
        assert_eq!(arguments[7], "--");
        assert_eq!(arguments[8], "--force");
        assert_eq!(arguments[9], format!("{}:refs/heads/main", plan.head));
        push(&plan).unwrap();
        let local = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let remote = git_text(bare.path(), &["rev-parse", "refs/heads/main"]).unwrap();
        assert_eq!(local, remote);
    }

    #[test]
    fn push_preserves_a_branch_name_that_starts_with_refs_heads() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["checkout", "-q", "-b", "refs/heads/topic"]);
        let targets = list_push_targets(repo.path()).unwrap();
        assert_eq!(targets[0].remote_branch, "refs/heads/topic");
        assert_eq!(targets[0].remote_ref, "refs/heads/refs/heads/topic");
        let plan = plan_push(repo.path(), "origin").unwrap();
        let arguments = push_arguments(&plan);
        assert_eq!(
            arguments.last().unwrap(),
            &format!("{}:refs/heads/refs/heads/topic", plan.head)
        );
        push(&plan).unwrap();
        assert!(git_text(bare.path(), &["rev-parse", "refs/heads/refs/heads/topic"]).is_ok());
    }

    #[test]
    fn push_rejects_a_non_fast_forward_update_without_forcing() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["push", "-q", "origin", "main"]);
        git(repo.path(), &["checkout", "-q", "-b", "remote-work"]);
        std::fs::write(repo.path().join("remote.txt"), "remote\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "remote"]);
        git(repo.path(), &["push", "-q", "origin", "remote-work:main"]);
        let remote_before = git_text(bare.path(), &["rev-parse", "refs/heads/main"]).unwrap();
        git(repo.path(), &["checkout", "-q", "main"]);
        std::fs::write(repo.path().join("local.txt"), "local\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "local"]);
        for key in ["branch.main.remote", "branch.main.merge"] {
            let _ = Command::new("git")
                .args(["config", "--unset-all", key])
                .current_dir(repo.path())
                .output();
        }
        let plan = plan_push(repo.path(), "origin").unwrap();
        let error = push(&plan).unwrap_err();
        let message = error.to_string().to_ascii_lowercase();
        assert!(
            message.contains("rejected") || message.contains("non-fast-forward"),
            "{error}"
        );
        assert_eq!(
            git_text(bare.path(), &["rev-parse", "refs/heads/main"]).unwrap(),
            remote_before
        );
    }

    #[test]
    fn plan_push_refuses_an_unborn_branch_and_a_missing_remote() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        let error = plan_push(repo.path(), "missing").unwrap_err();
        assert!(error.to_string().contains("not configured"), "{error}");

        let unborn = tempfile::tempdir().unwrap();
        git(unborn.path(), &["init", "-q", "-b", "main"]);
        add_remote(unborn.path(), "origin", bare.path());
        let error = plan_push(unborn.path(), "origin").unwrap_err();
        assert!(error.to_string().contains("no commits"), "{error}");
    }

    fn fake_gh(root: &Path, name: &str, body: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[cfg(unix)]
    #[test]
    fn a_busy_test_executable_is_retried_until_the_writer_closes() {
        let repo = repo();
        let script = fake_gh(repo.path(), "fake-gh-busy", "printf ready");
        let handle = std::fs::OpenOptions::new()
            .write(true)
            .open(&script)
            .unwrap();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            drop(handle);
        });
        let output = run_command_with_timeout(
            Command::new(&script),
            "busy fake gh",
            Duration::from_secs(5),
        )
        .unwrap();
        closer.join().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ready");
    }

    #[test]
    fn checks_reports_the_current_pull_request_and_its_checks() {
        let repo = repo();
        let gh = fake_gh(
            repo.path(),
            "fake-gh",
            r#"if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  cat <<'JSON'
{"number":42,"title":"Add checks","url":"https://github.com/example/repo/pull/42","state":"OPEN","mergeable":"MERGEABLE","headRefName":"feat/checks","isDraft":false}
JSON
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "checks" ]; then
  cat <<'JSON'
[{"name":"Test","state":"SUCCESS","bucket":"pass","description":"","link":"https://example/check"},{"name":"Lint","state":"PENDING","bucket":"pending","description":"waiting","link":""}]
JSON
  exit 0
fi
exit 1"#,
        );
        let report = checks_with(repo.path(), &gh).unwrap();
        assert_eq!(report.pr.number, 42);
        assert_eq!(report.pr.title, "Add checks");
        assert_eq!(report.pr.head_ref, "feat/checks");
        assert!(!report.pr.draft);
        assert_eq!(report.checks.len(), 2);
        assert_eq!(report.checks[0].bucket, "pass");
        assert_eq!(
            report.checks[0].link.as_deref(),
            Some("https://example/check")
        );
        assert_eq!(report.checks[1].state, "PENDING");
        assert_eq!(report.checks[1].link, None);
    }

    #[test]
    fn checks_accepts_pending_exit_8_and_an_empty_check_list() {
        let repo = repo();
        let gh = fake_gh(
            repo.path(),
            "fake-gh-pending",
            r#"if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":7,"title":"Pending","url":"u","state":"OPEN","mergeable":"UNKNOWN","headRefName":"b","isDraft":true}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "checks" ]; then
  printf '%s\n' '[]'
  exit 8
fi
exit 1"#,
        );
        let report = checks_with(repo.path(), &gh).unwrap();
        assert_eq!(report.pr.number, 7);
        assert!(report.pr.draft);
        assert!(report.checks.is_empty());
    }

    #[test]
    fn checks_treats_no_checks_reported_as_an_empty_list() {
        let repo = repo();
        let gh = fake_gh(
            repo.path(),
            "fake-gh-empty",
            r#"if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":3,"title":"Empty","url":"u","state":"OPEN","mergeable":"MERGEABLE","headRefName":"b","isDraft":false}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "checks" ]; then
  printf 'no checks reported on the branch\n' >&2
  exit 1
fi
exit 1"#,
        );
        let report = checks_with(repo.path(), &gh).unwrap();
        assert!(report.checks.is_empty());
    }

    #[test]
    fn checks_reports_a_missing_gh_or_missing_pull_request() {
        let repo = repo();
        let error = checks_with(repo.path(), Path::new("/nonexistent/gh")).unwrap_err();
        assert!(error.to_string().contains("cannot run"), "{error}");

        let gh = fake_gh(
            repo.path(),
            "fake-gh-no-pr",
            r#"printf 'no pull requests found for branch\n' >&2
exit 1"#,
        );
        let error = checks_with(repo.path(), &gh).unwrap_err();
        assert!(error.to_string().contains("gh pr view failed"), "{error}");
        assert!(
            error.to_string().contains("no pull requests found"),
            "{error}"
        );
    }

    fn pr_repo() -> tempfile::TempDir {
        let repo = repo();
        let base = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let origin = repo.path().to_string_lossy().to_string();
        git(repo.path(), &["remote", "add", "origin", &origin]);
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", &base],
        );
        git(repo.path(), &["checkout", "-q", "-b", "feat/pr"]);
        std::fs::write(repo.path().join("feature.txt"), "feature\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "Add feature"]);
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/feat/pr", &head],
        );
        repo
    }

    fn pr_gh(repo: &Path) -> PathBuf {
        fake_gh(
            repo,
            "fake-gh-pr",
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"defaultBranchRef":{"name":"main"},"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf 'no pull requests found for branch\n' >&2
  exit 1
fi
exit 1"#,
        )
    }

    fn pr_existing_gh(repo: &Path, base: &str, state: &str) -> PathBuf {
        let script = r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s
' '{"defaultBranchRef":{"name":"main"},"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s
' '{"number":7,"url":"https://github.com/example/repo/pull/7","state":"__STATE__","baseRefName":"__BASE__"}'
  exit 0
fi
exit 1"#
            .replace("__STATE__", state)
            .replace("__BASE__", base);
        fake_gh(repo, "fake-gh-existing", &script)
    }

    fn review_gh(repo: &Path, head_oid: &str, state: &str, draft: bool) -> PathBuf {
        let script = r#"if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":42,"title":"Add review","url":"https://github.com/example/repo/pull/42","state":"__STATE__","headRefName":"feat/pr","headRefOid":"__HEAD__","isDraft":__DRAFT__}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "review" ]; then
  printf '%s\n' "$@" >> review-args.txt
  exit 0
fi
exit 1"#
            .replace("__STATE__", state)
            .replace("__HEAD__", head_oid)
            .replace("__DRAFT__", if draft { "true" } else { "false" });
        fake_gh(repo, "fake-gh-review", &script)
    }

    fn merge_gh(repo: &Path, head_oid: &str, state: &str, draft: bool, mergeable: &str) -> PathBuf {
        let script = r#"if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":42,"title":"Add merge","url":"https://github.com/example/repo/pull/42","state":"__STATE__","headRefName":"feat/pr","headRefOid":"__HEAD__","isDraft":__DRAFT__,"mergeable":"__MERGEABLE__"}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "merge" ]; then
  printf '%s\n' "$@" >> merge-args.txt
  exit 0
fi
exit 1"#
            .replace("__STATE__", state)
            .replace("__HEAD__", head_oid)
            .replace("__DRAFT__", if draft { "true" } else { "false" })
            .replace("__MERGEABLE__", mergeable);
        fake_gh(repo, "fake-gh-merge", &script)
    }

    #[test]
    fn plan_merge_validates_the_pull_request() {
        let repo = pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let gh = merge_gh(repo.path(), &head, "OPEN", false, "MERGEABLE");
        let plan = plan_merge_with(repo.path(), PrMergeMethod::Squash, &gh).unwrap();
        assert_eq!(plan.number, 42);
        assert_eq!(plan.method, PrMergeMethod::Squash);
        assert_eq!(plan.branch, "feat/pr");
        assert_eq!(plan.head_oid, head);
        assert_eq!(plan.title, "Add merge");

        let conflicting = merge_gh(repo.path(), &head, "OPEN", false, "CONFLICTING");
        let error = plan_merge_with(repo.path(), PrMergeMethod::Squash, &conflicting).unwrap_err();
        assert!(error.to_string().contains("has conflicts"), "{error}");

        let draft = merge_gh(repo.path(), &head, "OPEN", true, "MERGEABLE");
        let error = plan_merge_with(repo.path(), PrMergeMethod::Squash, &draft).unwrap_err();
        assert!(error.to_string().contains("draft"), "{error}");

        let moved = merge_gh(
            repo.path(),
            "0000000000000000000000000000000000000000",
            "OPEN",
            false,
            "MERGEABLE",
        );
        let error = plan_merge_with(repo.path(), PrMergeMethod::Squash, &moved).unwrap_err();
        assert!(error.to_string().contains("has moved"), "{error}");

        let merged = merge_gh(repo.path(), &head, "MERGED", false, "UNKNOWN");
        let error = plan_merge_with(repo.path(), PrMergeMethod::Squash, &merged).unwrap_err();
        assert!(
            error.to_string().contains("only an open pull request"),
            "{error}"
        );
    }

    #[test]
    fn merge_rechecks_the_head_and_runs_the_gh_action() {
        let repo = pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let gh = merge_gh(repo.path(), &head, "OPEN", false, "MERGEABLE");
        let plan = plan_merge_with(repo.path(), PrMergeMethod::Squash, &gh).unwrap();
        merge_with(&plan, &gh).unwrap();
        let args = std::fs::read_to_string(repo.path().join("merge-args.txt")).unwrap();
        assert!(args.contains("merge\n42\n--squash"), "{args}");

        std::fs::remove_file(repo.path().join("merge-args.txt")).unwrap();
        let moved = merge_gh(
            repo.path(),
            "0000000000000000000000000000000000000000",
            "OPEN",
            false,
            "MERGEABLE",
        );
        let error = merge_with(&plan, &moved).unwrap_err();
        assert!(error.to_string().contains("head moved"), "{error}");
        assert!(
            !repo.path().join("merge-args.txt").exists(),
            "a moved head must not reach gh pr merge"
        );

        let rebase = merge_gh(repo.path(), &head, "OPEN", false, "MERGEABLE");
        let plan = plan_merge_with(repo.path(), PrMergeMethod::Rebase, &rebase).unwrap();
        merge_with(&plan, &rebase).unwrap();
        let args = std::fs::read_to_string(repo.path().join("merge-args.txt")).unwrap();
        assert!(args.contains("--rebase"), "{args}");
    }

    #[test]
    fn plan_review_validates_the_pull_request_and_body() {
        let repo = pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let gh = review_gh(repo.path(), &head, "OPEN", false);

        let plan = plan_review_with(repo.path(), PrReviewAction::Approve, None, &gh).unwrap();
        assert_eq!(plan.number, 42);
        assert_eq!(plan.action, PrReviewAction::Approve);
        assert_eq!(plan.body, None);
        assert_eq!(plan.branch, "feat/pr");
        assert_eq!(plan.head_oid, head);
        assert_eq!(plan.title, "Add review");

        let error =
            plan_review_with(repo.path(), PrReviewAction::Comment, Some("   "), &gh).unwrap_err();
        assert!(error.to_string().contains("needs a body"), "{error}");
        let commented = plan_review_with(
            repo.path(),
            PrReviewAction::Comment,
            Some("  looks good  "),
            &gh,
        )
        .unwrap();
        assert_eq!(commented.body.as_deref(), Some("looks good"));

        let draft = review_gh(repo.path(), &head, "OPEN", true);
        let error =
            plan_review_with(repo.path(), PrReviewAction::Approve, None, &draft).unwrap_err();
        assert!(error.to_string().contains("draft"), "{error}");

        let moved = review_gh(
            repo.path(),
            "0000000000000000000000000000000000000000",
            "OPEN",
            false,
        );
        let error =
            plan_review_with(repo.path(), PrReviewAction::Approve, None, &moved).unwrap_err();
        assert!(error.to_string().contains("has moved"), "{error}");

        let merged = review_gh(repo.path(), &head, "MERGED", false);
        let error =
            plan_review_with(repo.path(), PrReviewAction::Approve, None, &merged).unwrap_err();
        assert!(
            error.to_string().contains("only an open pull request"),
            "{error}"
        );
    }

    #[test]
    fn review_rechecks_the_head_and_runs_the_gh_action() {
        let repo = pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let gh = review_gh(repo.path(), &head, "OPEN", false);
        let plan = plan_review_with(repo.path(), PrReviewAction::Approve, None, &gh).unwrap();
        review_with(&plan, &gh).unwrap();
        let args = std::fs::read_to_string(repo.path().join("review-args.txt")).unwrap();
        assert!(args.contains("review\n42\n--approve"), "{args}");

        std::fs::remove_file(repo.path().join("review-args.txt")).unwrap();
        let moved = review_gh(
            repo.path(),
            "0000000000000000000000000000000000000000",
            "OPEN",
            false,
        );
        let error = review_with(&plan, &moved).unwrap_err();
        assert!(error.to_string().contains("head moved"), "{error}");
        assert!(
            !repo.path().join("review-args.txt").exists(),
            "a moved head must not reach gh pr review"
        );

        let with_body = review_gh(repo.path(), &head, "OPEN", false);
        let plan = plan_review_with(
            repo.path(),
            PrReviewAction::RequestChanges,
            Some("Please add a test."),
            &with_body,
        )
        .unwrap();
        review_with(&plan, &with_body).unwrap();
        let args = std::fs::read_to_string(repo.path().join("review-args.txt")).unwrap();
        assert!(args.contains("--request-changes"), "{args}");
        assert!(args.contains("Please add a test."), "{args}");
    }

    #[test]
    fn only_a_task_branch_names_an_issue() {
        assert_eq!(task_issue_number("issue-7"), Some(7));
        assert_eq!(task_issue_number("issue-"), None);
        assert_eq!(task_issue_number("issue-seven"), None);
        assert_eq!(task_issue_number("feat/issue-7"), None);
        assert_eq!(task_issue_number("issue-7-fix"), None);
    }

    #[test]
    fn a_task_branch_adds_the_issue_closing_reference() {
        let repo = pr_repo();
        git(repo.path(), &["checkout", "-q", "-b", "issue-7"]);
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/issue-7", &head],
        );
        let gh = pr_gh(repo.path());
        let plan = plan_pr_with(repo.path(), None, &gh).unwrap();
        assert_eq!(plan.branch, "issue-7");
        assert_eq!(plan.body.matches("Closes #7").count(), 1, "{}", plan.body);
        assert!(plan.body.ends_with("Closes #7"), "{}", plan.body);
        let generated = plan_pr_with(repo.path(), Some("Custom title"), &gh).unwrap();
        assert_eq!(generated.body.matches("Closes #7").count(), 1);
    }

    #[test]
    fn plan_pr_allows_an_open_pr_into_another_base() {
        let repo = pr_repo();
        let gh = pr_existing_gh(repo.path(), "release", "OPEN");
        let plan = plan_pr_with(repo.path(), None, &gh).unwrap();
        assert_eq!(plan.branch, "feat/pr");
        assert_eq!(plan.base, "main");
    }

    #[test]
    fn plan_pr_blocks_an_open_pr_into_the_same_base() {
        let repo = pr_repo();
        let gh = pr_existing_gh(repo.path(), "main", "OPEN");
        let error = plan_pr_with(repo.path(), None, &gh).unwrap_err();
        assert!(
            error.to_string().contains("a pull request already exists"),
            "{error}"
        );
    }

    #[test]
    fn plan_pr_accepts_a_merged_pr_into_the_same_base() {
        let repo = pr_repo();
        let gh = pr_existing_gh(repo.path(), "main", "MERGED");
        let plan = plan_pr_with(repo.path(), None, &gh).unwrap();
        assert_eq!(plan.branch, "feat/pr");
    }

    #[test]
    fn plan_pr_uses_ls_remote_when_the_tracking_ref_is_missing() {
        let repo = pr_repo();
        git(
            repo.path(),
            &["update-ref", "-d", "refs/remotes/origin/feat/pr"],
        );
        let gh = pr_gh(repo.path());
        let plan = plan_pr_with(repo.path(), None, &gh).unwrap();
        assert_eq!(plan.branch, "feat/pr");
    }

    #[test]
    fn plan_pr_builds_the_base_title_and_body() {
        let repo = pr_repo();
        let gh = pr_gh(repo.path());
        let plan = plan_pr_with(repo.path(), Some("Custom title"), &gh).unwrap();
        assert_eq!(plan.base, "main");
        assert_eq!(plan.branch, "feat/pr");
        assert_eq!(plan.remote, "origin");
        assert_eq!(plan.repo, "example/repo");
        assert_eq!(
            remote_url_for_gh("https://token@github.com/example/repo.git"),
            "https://github.com/example/repo.git"
        );
        assert_eq!(
            remote_url_for_gh("HTTPS://token@github.com/example/repo.git"),
            "https://github.com/example/repo.git"
        );
        assert_eq!(
            remote_url_for_gh("http://user:pass@github.com/example/repo.git"),
            "http://github.com/example/repo.git"
        );
        assert_eq!(
            remote_url_for_gh("ssh://git@github.com/example/repo.git"),
            "ssh://git@github.com/example/repo.git"
        );
        assert_eq!(
            remote_url_for_gh("git@github.com:example/repo.git"),
            "git@github.com:example/repo.git"
        );
        assert_eq!(plan.title, "Custom title");
        assert_eq!(plan.body, "## Summary\n\n- Add feature");
        assert_eq!(plan.commit_count, 1);
        assert_eq!(plan.commits, vec!["Add feature"]);
        assert_eq!(
            plan.head,
            git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap()
        );
        assert_eq!(
            plan.base_head,
            git_text(repo.path(), &["rev-parse", "origin/main"]).unwrap()
        );

        let generated = plan_pr_with(repo.path(), None, &gh).unwrap();
        assert_eq!(generated.title, "Add feature");
    }

    #[test]
    fn plan_pr_refuses_existing_pr_and_unready_remote_states() {
        let repo = pr_repo();
        let existing_gh = fake_gh(
            repo.path(),
            "fake-gh-existing-pr",
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"defaultBranchRef":{"name":"main"},"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"url":"https://github.com/example/repo/pull/9","number":9,"state":"OPEN"}'
  exit 0
fi
exit 1"#,
        );
        let error = plan_pr_with(repo.path(), None, &existing_gh).unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        assert!(
            error
                .to_string()
                .contains("https://github.com/example/repo/pull/9"),
            "{error}"
        );

        let gh = pr_gh(repo.path());
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/feat/pr", &head],
        );
        std::fs::write(repo.path().join("stale.txt"), "stale\n").unwrap();
        git(repo.path(), &["add", "stale.txt"]);
        git(repo.path(), &["commit", "-q", "-m", "Stale head"]);
        let error = plan_pr_with(repo.path(), None, &gh).unwrap_err();
        assert!(error.to_string().contains("not pushed at HEAD"), "{error}");

        git(repo.path(), &["checkout", "-q", "main"]);
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        git(
            repo.path(),
            &["update-ref", "refs/remotes/origin/main", &head],
        );
        let error = plan_pr_with(repo.path(), None, &gh).unwrap_err();
        assert!(error.to_string().contains("no commits ahead"), "{error}");

        git(repo.path(), &["remote", "remove", "origin"]);
        let error = plan_pr_with(repo.path(), None, &gh).unwrap_err();
        assert!(error.to_string().contains("origin"), "{error}");
    }

    #[test]
    fn create_pr_uses_the_planned_arguments_and_rejects_a_moved_head() {
        let repo = pr_repo();
        let log = repo.path().join("gh.log");
        let gh = fake_gh(
            repo.path(),
            "fake-gh-create",
            &format!(
                r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"defaultBranchRef":{{"name":"main"}},"nameWithOwner":"example/repo"}}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf 'no pull requests found for branch\n' >&2
  exit 1
fi
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  printf '%s\n' "$*" > '{}'
  printf 'https://github.com/example/repo/pull/42\n'
  exit 0
fi
exit 1"#,
                log.display()
            ),
        );
        let plan = plan_pr_with(repo.path(), Some("Custom title"), &gh).unwrap();
        let outcome = create_pr_with(&plan, &gh).unwrap();
        assert_eq!(outcome.url, "https://github.com/example/repo/pull/42");
        assert_eq!(outcome.number, Some(42));
        let logged = std::fs::read_to_string(&log).unwrap();
        for value in [
            "pr create",
            "--repo example/repo",
            "--base main",
            "--head feat/pr",
            "--title Custom title",
            "--body ## Summary",
        ] {
            assert!(logged.contains(value), "missing {value} in {logged}");
        }

        let empty_remote = bare_remote();
        git(
            repo.path(),
            &[
                "remote",
                "set-url",
                "origin",
                empty_remote.path().to_str().unwrap(),
            ],
        );
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(
            error.to_string().contains("is missing from the remote"),
            "{error}"
        );

        std::fs::write(repo.path().join("second.txt"), "second\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "Move head"]);
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(error.to_string().contains("HEAD moved"), "{error}");
    }

    #[test]
    fn forge_detection_uses_the_origin_host() {
        assert_eq!(
            Forge::from_remote("https://github.com/example/repo.git"),
            Forge::GitHub
        );
        assert_eq!(
            Forge::from_remote("git@gitlab.com:example/repo.git"),
            Forge::GitLab
        );
        assert_eq!(
            Forge::from_remote("https://gitlab.example.test/group/repo.git"),
            Forge::GitLab
        );
    }

    fn gitlab_pr_repo() -> (tempfile::TempDir, tempfile::TempDir) {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["push", "-q", "-u", "origin", "main"]);
        git(repo.path(), &["checkout", "-q", "-b", "feat/pr"]);
        std::fs::write(repo.path().join("feature.txt"), "feature\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "Add feature"]);
        git(repo.path(), &["push", "-q", "-u", "origin", "feat/pr"]);
        git(
            repo.path(),
            &[
                "remote",
                "set-url",
                "origin",
                "https://gitlab.com/example/repo.git",
            ],
        );
        (repo, bare)
    }

    #[test]
    fn gitlab_plan_and_create_use_glab_and_name_a_merge_request() {
        let (repo, bare) = gitlab_pr_repo();
        let log = repo.path().join("glab.log");
        let glab = fake_gh(
            repo.path(),
            "fake-glab",
            &format!(
                r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"path_with_namespace":"example/repo","default_branch":"main"}}'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '[]\n'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "create" ]; then
  printf '%s\n' "$*" > '{}'
  printf 'https://gitlab.com/example/repo/-/merge_requests/42\n'
  exit 0
fi
exit 1"#,
                log.display()
            ),
        );
        let plan =
            plan_pr_with_forge(repo.path(), Some("GitLab title"), Path::new("gh"), &glab).unwrap();
        assert_eq!(plan.forge, Forge::GitLab);
        assert_eq!(plan.repo, "example/repo");
        assert_eq!(plan.base, "main");
        assert_eq!(plan.branch, "feat/pr");

        git(
            repo.path(),
            &["remote", "set-url", "origin", bare.path().to_str().unwrap()],
        );
        let outcome = create_pr_with_forge(&plan, Path::new("gh"), &glab).unwrap();
        assert_eq!(outcome.forge, Forge::GitLab);
        assert_eq!(
            outcome.url,
            "https://gitlab.com/example/repo/-/merge_requests/42"
        );
        assert_eq!(outcome.number, Some(42));
        let logged = std::fs::read_to_string(&log).unwrap();
        for value in [
            "mr create",
            "--title GitLab title",
            "--source-branch feat/pr",
            "--target-branch main",
            "--description ## Summary",
            "--yes",
            "--no-editor",
        ] {
            assert!(logged.contains(value), "missing {value} in {logged}");
        }
    }

    #[test]
    fn gitlab_plan_refuses_an_existing_merge_request() {
        let (repo, _bare) = gitlab_pr_repo();
        let glab = fake_gh(
            repo.path(),
            "fake-glab-existing",
            r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s
' '{"path_with_namespace":"example/repo","default_branch":"main"}'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '%s
' '[{"web_url":"https://gitlab.com/example/repo/-/merge_requests/7"}]'
  exit 0
fi
exit 1"#,
        );
        let error = plan_pr_with_forge(repo.path(), None, Path::new("gh"), &glab).unwrap_err();
        assert!(
            error.to_string().contains("a merge request already exists"),
            "{error}"
        );
    }

    #[test]
    fn gitlab_checks_read_the_merge_request_and_pipeline_jobs() {
        let (repo, _bare) = gitlab_pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let glab = fake_gh(
            repo.path(),
            "fake-glab-checks",
            &format!(
                r#"if [ "$1" = "mr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"iid":42,"title":"Add checks","web_url":"https://gitlab.com/example/repo/-/merge_requests/42","state":"opened","detailed_merge_status":"mergeable","has_conflicts":false,"source_branch":"feat/pr","sha":"{head}","draft":false}}'
  exit 0
fi
if [ "$1" = "ci" ] && [ "$2" = "status" ]; then
  printf '%s\n' '{{"pipeline":{{"id":7,"status":"success","web_url":"https://gitlab.com/example/repo/-/pipelines/7"}},"jobs":[{{"id":1,"name":"test","stage":"test","status":"success","allow_failure":false,"web_url":"https://gitlab.com/example/repo/-/jobs/1"}},{{"id":2,"name":"lint","stage":"check","status":"failed","allow_failure":true,"web_url":""}}]}}'
  exit 0
fi
exit 1"#
            ),
        );

        let report = checks_with_forge(repo.path(), Path::new("gh"), &glab).unwrap();
        assert_eq!(report.pr.forge, Forge::GitLab);
        assert_eq!(report.pr.number, 42);
        assert_eq!(report.pr.state, "OPEN");
        assert_eq!(report.pr.mergeable, "MERGEABLE");
        assert_eq!(report.pr.head_ref, "feat/pr");
        assert_eq!(report.checks.len(), 3);
        assert_eq!(report.checks[0].name, "pipeline");
        assert_eq!(report.checks[0].bucket, "pass");
        assert_eq!(report.checks[1].name, "test");
        assert_eq!(report.checks[1].bucket, "pass");
        assert_eq!(report.checks[2].name, "lint");
        assert_eq!(report.checks[2].bucket, "fail");
        assert_eq!(report.checks[2].description, "check | allow failure");
        assert_eq!(report.checks[2].link, None);
    }

    #[test]
    fn gitlab_checks_treat_a_missing_pipeline_as_an_empty_list() {
        let (repo, _bare) = gitlab_pr_repo();
        let glab = fake_gh(
            repo.path(),
            "fake-glab-no-pipeline",
            r#"if [ "$1" = "mr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"iid":42,"title":"No pipeline","web_url":"u","state":"opened","detailed_merge_status":"mergeable","has_conflicts":false,"source_branch":"feat/pr","sha":"0000000000000000000000000000000000000000","draft":false}'
  exit 0
fi
if [ "$1" = "ci" ] && [ "$2" = "status" ]; then
  printf 'no pipeline found for branch feat/pr\n' >&2
  exit 1
fi
exit 1"#,
        );
        let report = checks_with_forge(repo.path(), Path::new("gh"), &glab).unwrap();
        assert!(report.checks.is_empty());
    }

    fn gitlab_request_glab(
        repo: &Path,
        head: &str,
        state: &str,
        draft: bool,
        mergeable: &str,
        conflicts: bool,
        log_name: &str,
    ) -> PathBuf {
        let log = repo.join(log_name);
        let script = r#"if [ "$1" = "mr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"iid":42,"title":"GitLab request","web_url":"https://gitlab.com/example/repo/-/merge_requests/42","state":"__STATE__","detailed_merge_status":"__MERGEABLE__","has_conflicts":__CONFLICTS__,"source_branch":"feat/pr","sha":"__HEAD__","draft":__DRAFT__}'
  exit 0
fi
if [ "$1" = "mr" ] && { [ "$2" = "approve" ] || [ "$2" = "note" ] || [ "$2" = "merge" ]; }; then
  printf '%s\n' "$*" >> '__LOG__'
  exit 0
fi
exit 1"#
            .replace("__STATE__", state)
            .replace("__MERGEABLE__", mergeable)
            .replace("__CONFLICTS__", if conflicts { "true" } else { "false" })
            .replace("__HEAD__", head)
            .replace("__DRAFT__", if draft { "true" } else { "false" })
            .replace("__LOG__", &log.display().to_string());
        fake_gh(repo, "fake-glab-request", &script)
    }

    #[test]
    fn gitlab_review_plans_and_runs_approve_comment_and_blocking_note() {
        let (repo, _bare) = gitlab_pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let glab = gitlab_request_glab(
            repo.path(),
            &head,
            "opened",
            false,
            "mergeable",
            false,
            "review-args.txt",
        );

        let plan = plan_review_with_forge(
            repo.path(),
            PrReviewAction::Approve,
            None,
            Path::new("gh"),
            &glab,
        )
        .unwrap();
        assert_eq!(plan.forge, Forge::GitLab);
        assert_eq!(plan.number, 42);
        review_with_forge(&plan, Path::new("gh"), &glab).unwrap();
        let args = std::fs::read_to_string(repo.path().join("review-args.txt")).unwrap();
        assert!(args.contains("mr approve 42 --sha"), "{args}");

        std::fs::remove_file(repo.path().join("review-args.txt")).unwrap();
        let comment = plan_review_with_forge(
            repo.path(),
            PrReviewAction::Comment,
            Some("Please explain"),
            Path::new("gh"),
            &glab,
        )
        .unwrap();
        review_with_forge(&comment, Path::new("gh"), &glab).unwrap();
        let args = std::fs::read_to_string(repo.path().join("review-args.txt")).unwrap();
        assert!(
            args.contains("mr note create 42 --message Please explain"),
            "{args}"
        );
        assert!(args.contains("--resolvable=false"), "{args}");

        std::fs::remove_file(repo.path().join("review-args.txt")).unwrap();
        let blocking = plan_review_with_forge(
            repo.path(),
            PrReviewAction::RequestChanges,
            Some("Add a test"),
            Path::new("gh"),
            &glab,
        )
        .unwrap();
        review_with_forge(&blocking, Path::new("gh"), &glab).unwrap();
        let args = std::fs::read_to_string(repo.path().join("review-args.txt")).unwrap();
        assert!(args.contains("--resolvable=true"), "{args}");

        let moved = gitlab_request_glab(
            repo.path(),
            "0000000000000000000000000000000000000000",
            "opened",
            false,
            "mergeable",
            false,
            "moved-review-args.txt",
        );
        let error = review_with_forge(&plan, Path::new("gh"), &moved).unwrap_err();
        assert!(error.to_string().contains("head moved"), "{error}");
    }

    #[test]
    fn gitlab_merge_plans_and_runs_squash_rebase_and_plain_merge() {
        let (repo, _bare) = gitlab_pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let glab = gitlab_request_glab(
            repo.path(),
            &head,
            "opened",
            false,
            "mergeable",
            false,
            "merge-args.txt",
        );

        let plan =
            plan_merge_with_forge(repo.path(), PrMergeMethod::Squash, Path::new("gh"), &glab)
                .unwrap();
        assert_eq!(plan.forge, Forge::GitLab);
        merge_with_forge(&plan, Path::new("gh"), &glab).unwrap();
        let args = std::fs::read_to_string(repo.path().join("merge-args.txt")).unwrap();
        for value in [
            "mr merge 42",
            "--sha",
            "--yes",
            "--auto-merge=false",
            "--squash",
        ] {
            assert!(args.contains(value), "missing {value} in {args}");
        }

        std::fs::remove_file(repo.path().join("merge-args.txt")).unwrap();
        let rebase =
            plan_merge_with_forge(repo.path(), PrMergeMethod::Rebase, Path::new("gh"), &glab)
                .unwrap();
        merge_with_forge(&rebase, Path::new("gh"), &glab).unwrap();
        let args = std::fs::read_to_string(repo.path().join("merge-args.txt")).unwrap();
        assert!(args.contains("--rebase"), "{args}");

        std::fs::remove_file(repo.path().join("merge-args.txt")).unwrap();
        let plain =
            plan_merge_with_forge(repo.path(), PrMergeMethod::Merge, Path::new("gh"), &glab)
                .unwrap();
        merge_with_forge(&plain, Path::new("gh"), &glab).unwrap();
        let args = std::fs::read_to_string(repo.path().join("merge-args.txt")).unwrap();
        assert!(!args.contains("--squash"), "{args}");
        assert!(!args.contains("--rebase"), "{args}");
    }

    #[test]
    fn gitlab_merge_refuses_conflicts_drafts_and_moved_heads() {
        let (repo, _bare) = gitlab_pr_repo();
        let head = git_text(repo.path(), &["rev-parse", "HEAD"]).unwrap();
        let conflicting = gitlab_request_glab(
            repo.path(),
            &head,
            "opened",
            false,
            "conflict",
            true,
            "conflict-args.txt",
        );
        let error = plan_merge_with_forge(
            repo.path(),
            PrMergeMethod::Squash,
            Path::new("gh"),
            &conflicting,
        )
        .unwrap_err();
        assert!(error.to_string().contains("has conflicts"), "{error}");

        let draft = gitlab_request_glab(
            repo.path(),
            &head,
            "opened",
            true,
            "mergeable",
            false,
            "draft-args.txt",
        );
        let error =
            plan_merge_with_forge(repo.path(), PrMergeMethod::Squash, Path::new("gh"), &draft)
                .unwrap_err();
        assert!(error.to_string().contains("draft"), "{error}");

        let moved = gitlab_request_glab(
            repo.path(),
            "0000000000000000000000000000000000000000",
            "opened",
            false,
            "mergeable",
            false,
            "moved-args.txt",
        );
        let error =
            plan_merge_with_forge(repo.path(), PrMergeMethod::Squash, Path::new("gh"), &moved)
                .unwrap_err();
        assert!(error.to_string().contains("has moved"), "{error}");

        let merged = gitlab_request_glab(
            repo.path(),
            &head,
            "merged",
            false,
            "mergeable",
            false,
            "merged-args.txt",
        );
        let error =
            plan_merge_with_forge(repo.path(), PrMergeMethod::Squash, Path::new("gh"), &merged)
                .unwrap_err();
        assert!(
            error.to_string().contains("only an open merge request"),
            "{error}"
        );
    }

    #[test]
    fn create_pr_refuses_remote_branches_that_moved_after_the_preview() {
        let repo = repo();
        let bare = bare_remote();
        add_remote(repo.path(), "origin", bare.path());
        git(repo.path(), &["push", "-q", "origin", "main"]);
        let base = git_text(repo.path(), &["rev-parse", "main"]).unwrap();
        git(repo.path(), &["checkout", "-q", "-b", "feat/pr"]);
        std::fs::write(repo.path().join("feature.txt"), "feature\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "Add feature"]);
        git(repo.path(), &["push", "-q", "origin", "feat/pr"]);

        let log = repo.path().join("gh.log");
        let gh = fake_gh(
            repo.path(),
            "fake-gh-remote-move",
            &format!(
                r#"if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"defaultBranchRef":{{"name":"main"}},"nameWithOwner":"example/repo"}}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf 'no pull requests found for branch\n' >&2
  exit 1
fi
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  printf 'created\n' >> '{}'
  printf 'https://github.com/example/repo/pull/7\n'
  exit 0
fi
exit 1"#,
                log.display()
            ),
        );

        let plan = plan_pr_with(repo.path(), Some("Remote move"), &gh).unwrap();
        assert_eq!(plan.base_head, base);

        git(repo.path(), &["checkout", "-q", "-b", "remote-move"]);
        std::fs::write(repo.path().join("remote.txt"), "remote\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "Remote only move"]);
        git(
            repo.path(),
            &["push", "-q", "origin", "remote-move:refs/heads/feat/pr"],
        );
        git(repo.path(), &["checkout", "-q", "feat/pr"]);
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(
            error.to_string().contains("remote branch feat/pr moved"),
            "{error}"
        );
        assert!(
            !log.exists(),
            "gh pr create must not run after a remote move"
        );

        git(repo.path(), &["push", "-q", "origin", "+feat/pr:feat/pr"]);
        git(repo.path(), &["checkout", "-q", "main"]);
        std::fs::write(repo.path().join("base-moves.txt"), "base\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "Base moves"]);
        git(repo.path(), &["push", "-q", "origin", "main"]);
        git(repo.path(), &["checkout", "-q", "feat/pr"]);
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(
            error.to_string().contains("base branch main moved"),
            "{error}"
        );
        assert!(!log.exists(), "gh pr create must not run after a base move");
    }

    fn newest_first_subjects(count: usize) -> String {
        (1..=count)
            .rev()
            .map(|index| format!("commit {index}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn pull_request_text_lists_newest_first_and_counts_earlier_commits() {
        let log = newest_first_subjects(21);
        let (title, body, commits) = pull_request_text(&log, 21, None, Some("commit 21"));
        assert_eq!(title, "commit 21");
        assert_eq!(commits.len(), MAX_PR_COMMITS);
        assert_eq!(commits.first().map(String::as_str), Some("commit 21"));
        assert_eq!(commits.last().map(String::as_str), Some("commit 2"));
        assert!(body.contains("- and 1 earlier commit"), "{body}");
        assert!(!body.contains("earlier commits"), "{body}");
        assert!(
            body.find("commit 21") < body.find("commit 2\n"),
            "newest subjects come first: {body}"
        );
    }

    #[test]
    fn pull_request_text_drops_the_oldest_listed_subject_to_fit_the_body_cap() {
        let filler = "x".repeat(400);
        let log = (1..=12)
            .rev()
            .map(|index| format!("commit {index} {filler}"))
            .collect::<Vec<_>>()
            .join("\n");
        let head = format!("commit 12 {filler}");
        let (_, body, commits) = pull_request_text(&log, 30, None, Some(&head));
        assert!(body.chars().count() <= MAX_PR_BODY_CHARS, "{body}");
        assert!(commits.len() < MAX_PR_COMMITS, "{}", commits.len());
        assert_eq!(commits.first(), Some(&head));
        let omitted = 30 - commits.len();
        assert!(
            body.contains(&format!("- and {omitted} earlier commits")),
            "{body}"
        );
        assert!(!body.contains("- and 30 earlier"), "{body}");
    }

    #[test]
    fn pull_request_text_prefers_the_supplied_title_then_the_head_subject() {
        let (title, _, _) = pull_request_text("earlier", 2, Some("supplied"), Some("head"));
        assert_eq!(title, "supplied");
        let (title, _, _) = pull_request_text("earlier", 2, None, Some("  head  "));
        assert_eq!(title, "head");
        let (title, _, _) = pull_request_text("earlier", 2, None, Some("   "));
        assert_eq!(
            title, "Baton changes",
            "an empty HEAD subject must not borrow an earlier commit subject"
        );
        let (title, _, _) = pull_request_text("", 0, None, None);
        assert_eq!(title, "Baton changes");
    }

    #[test]
    fn create_pr_refuses_a_changed_branch_operation_and_conflicts() {
        let repo = pr_repo();
        let gh = pr_gh(repo.path());
        let plan = plan_pr_with(repo.path(), Some("Guard test"), &gh).unwrap();

        git(repo.path(), &["checkout", "-q", "-b", "other"]);
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(error.to_string().contains("branch changed"), "{error}");

        git(repo.path(), &["checkout", "-q", "feat/pr"]);
        std::fs::write(repo.path().join(".git").join("MERGE_HEAD"), "deadbeef\n").unwrap();
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(
            error.to_string().contains("merge is in progress"),
            "{error}"
        );
        std::fs::remove_file(repo.path().join(".git").join("MERGE_HEAD")).unwrap();

        std::fs::write(repo.path().join("base.txt"), "stash\n").unwrap();
        git(repo.path(), &["stash", "push", "-q"]);
        std::fs::write(repo.path().join("base.txt"), "main\n").unwrap();
        git(repo.path(), &["commit", "-qam", "main"]);
        let pop = Command::new("git")
            .args(["stash", "pop"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(!pop.status.success(), "the conflict fixture must fail");
        let error = create_pr_with(&plan, &gh).unwrap_err();
        assert!(
            error.to_string().contains("unresolved conflicts"),
            "{error}"
        );
    }

    #[test]
    fn branches_list_current_upstream_and_remote_matches() {
        let repo = repo();
        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "--bare", "-q"]);
        git(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git(repo.path(), &["push", "-q", "-u", "origin", "main"]);
        git(repo.path(), &["checkout", "-q", "-b", "feature"]);
        git(repo.path(), &["push", "-q", "origin", "feature:topic"]);
        git(repo.path(), &["checkout", "-q", "main"]);

        let list = list_branches(repo.path(), None).unwrap();
        assert_eq!(list.current.as_deref(), Some("main"));
        assert!(list.branches[0].current, "the current branch sorts first");
        assert_eq!(list.branches[0].name, "main");
        assert_eq!(list.branches[0].upstream.as_deref(), Some("origin/main"));
        assert!(list.branches.iter().any(|branch| branch.name == "feature"));
        assert!(
            list.remotes.is_empty(),
            "remote rows only appear while searching"
        );

        let searched = list_branches(repo.path(), Some("TOP")).unwrap();
        assert_eq!(searched.remotes.len(), 1, "{:?}", searched.remotes);
        assert_eq!(searched.remotes[0].name, "origin/topic");
        assert_eq!(searched.remotes[0].local_name, "topic");

        let local_match = list_branches(repo.path(), Some("feat")).unwrap();
        assert!(
            local_match.remotes.is_empty(),
            "a local branch hides its remote-tracking copy"
        );
    }

    #[test]
    fn switch_branch_switches_existing_and_creates_from_start_point() {
        let repo = repo();
        git(repo.path(), &["branch", "feature"]);
        let switched = switch_branch(repo.path(), "feature", false, None).unwrap();
        assert_eq!(switched.branch, "feature");
        assert_eq!(switched.previous.as_deref(), Some("main"));
        assert!(!switched.created);
        assert_eq!(
            git_text(repo.path(), &["branch", "--show-current"]).unwrap(),
            "feature"
        );

        let created = switch_branch(repo.path(), "feature-two", true, Some("feature")).unwrap();
        assert!(created.created);
        assert_eq!(created.previous.as_deref(), Some("feature"));
        assert_eq!(created.branch, "feature-two");
        assert_eq!(
            git_text(repo.path(), &["branch", "--show-current"]).unwrap(),
            "feature-two"
        );

        let from_head = switch_branch(repo.path(), "from-head", true, None).unwrap();
        assert!(from_head.created);
        assert_eq!(from_head.previous.as_deref(), Some("feature-two"));

        git(repo.path(), &["checkout", "-q", "--detach", "HEAD"]);
        let detached = switch_branch(repo.path(), "main", false, None).unwrap();
        assert_eq!(detached.previous, None);
        assert_eq!(detached.branch, "main");

        let same = switch_branch(repo.path(), "main", false, None).unwrap_err();
        assert!(same.to_string().contains("already on branch"), "{same}");
        let exists = switch_branch(repo.path(), "feature", true, None).unwrap_err();
        assert!(exists.to_string().contains("already exists"), "{exists}");
    }

    #[test]
    fn switch_branch_validates_names_and_start_points() {
        let repo = repo();
        for bad in [
            "",
            " ",
            "-force",
            "bad name",
            "a..b",
            "a@{b}",
            "repo.lock",
            "/lead",
            "trail/",
            "end.",
        ] {
            assert!(
                validate_branch_name(bad).is_err(),
                "{bad:?} must be refused"
            );
            assert!(switch_branch(repo.path(), bad, false, None).is_err());
        }
        for good in ["feature", "feature/two", "fix-123", "release/1.2"] {
            assert!(
                validate_branch_name(good).is_ok(),
                "{good:?} should be allowed"
            );
        }
        let missing =
            switch_branch(repo.path(), "brand-new", true, Some("does-not-exist")).unwrap_err();
        assert!(missing.to_string().contains("does not exist"), "{missing}");
        let error = switch_branch(repo.path(), "brand-new", false, Some("main")).unwrap_err();
        assert!(error.to_string().contains("creating"), "{error}");
    }

    #[test]
    fn switch_branch_tracks_a_remote_branch_from_start_point() {
        let repo = repo();
        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "--bare", "-q"]);
        git(
            repo.path(),
            &["remote", "add", "origin", bare.path().to_str().unwrap()],
        );
        git(repo.path(), &["checkout", "-q", "-b", "topic"]);
        std::fs::write(repo.path().join("topic.txt"), "topic\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "topic"]);
        git(repo.path(), &["push", "-q", "origin", "topic"]);
        git(repo.path(), &["checkout", "-q", "main"]);
        git(repo.path(), &["branch", "-q", "-D", "topic"]);
        git(repo.path(), &["fetch", "-q", "origin"]);

        let outcome = switch_branch(repo.path(), "topic", true, Some("origin/topic")).unwrap();
        assert_eq!(outcome.branch, "topic");
        assert_eq!(outcome.tracking.as_deref(), Some("origin/topic"));
        assert_eq!(
            git_text(repo.path(), &["branch", "--show-current"]).unwrap(),
            "topic"
        );
        assert_eq!(
            git_text(
                repo.path(),
                &["rev-parse", "--abbrev-ref", "topic@{upstream}"]
            )
            .unwrap(),
            "origin/topic"
        );
    }

    #[test]
    fn switch_branch_refuses_dirty_changes_git_would_overwrite() {
        let repo = repo();
        git(repo.path(), &["checkout", "-q", "-b", "other"]);
        std::fs::write(repo.path().join("base.txt"), "other\n").unwrap();
        git(repo.path(), &["commit", "-qam", "other"]);
        git(repo.path(), &["checkout", "-q", "main"]);
        std::fs::write(repo.path().join("base.txt"), "uncommitted\n").unwrap();

        let error = switch_branch(repo.path(), "other", false, None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Commit or discard 1 changed file before switching branches."
        );
        assert_eq!(
            git_text(repo.path(), &["branch", "--show-current"]).unwrap(),
            "main"
        );

        let list = list_branches(repo.path(), None).unwrap();
        assert_eq!(list.changed_files, 1, "the picker sees the changed file");
        assert_eq!(list.operation, None);
        assert!(!list.conflicts);
        assert_eq!(list.status_error, None);

        let created = switch_branch(repo.path(), "from-dirty-head", true, None).unwrap();
        assert!(created.created);
        assert_eq!(
            git_text(repo.path(), &["branch", "--show-current"]).unwrap(),
            "from-dirty-head"
        );

        std::fs::write(repo.path().join("second.txt"), "two\n").unwrap();
        let created_from_start = switch_branch(repo.path(), "blocked-start", true, Some("main"));
        let message = created_from_start.unwrap_err().to_string();
        assert_eq!(
            message,
            "Commit or discard 2 changed files before switching branches."
        );
    }

    #[cfg(unix)]
    #[test]
    fn remote_commands_time_out_and_kill_the_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 5"]);
        let started = Instant::now();
        let error = run_command_with_timeout(command, "sleep fixture", Duration::from_millis(100))
            .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));

        let home = tempfile::tempdir().unwrap();
        let pid_path = home.path().join("child.pid");
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 5 & echo $! > \"$BATON_CHILD_PID\""])
            .env("BATON_CHILD_PID", &pid_path);
        // The direct child exits immediately while the backgrounded sleep keeps
        // the pipe open. The budget is generous so that a loaded machine cannot
        // make shell startup look like a child that never exited.
        let started = Instant::now();
        let error =
            run_command_with_timeout(command, "pipe fixture", Duration::from_secs(1)).unwrap_err();
        assert!(
            error.to_string().contains("output did not close"),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        let pid = std::fs::read_to_string(&pid_path)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            let alive = unsafe { libc::kill(pid, 0) } == 0;
            if !alive {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("background child {pid} survived the process-group kill");
    }

    #[cfg(windows)]
    #[test]
    fn dropping_the_job_object_kills_an_assigned_child() {
        let mut command = Command::new("cmd");
        command
            .args(["/C", "ping", "-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let job = ChildJob::new().unwrap();
        job.assign(&child).unwrap();
        drop(job);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the kill-on-close job did not stop the child"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_timed_out_command_holds_its_tree_in_a_kill_on_close_job() {
        let mut command = Command::new("cmd");
        command.args(["/C", "ping", "-n", "30", "127.0.0.1"]);
        let started = Instant::now();
        let error = run_command_with_timeout_cancel(
            command,
            "windows job test",
            Duration::from_millis(200),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("timed out"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }
}
