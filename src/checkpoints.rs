use anyhow::{Context, Result};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::store::{BatonStore, ThreadRow};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

pub fn checkpoint_ref(thread_id: &str, turn: i64) -> String {
    format!("refs/baton/checkpoints/{thread_id}/{turn}")
}

/// Worktree state as it was before a turn started; the matching
/// `checkpoint_ref` holds the state after the turn ended.
pub fn checkpoint_start_ref(thread_id: &str, turn: i64) -> String {
    format!("refs/baton/checkpoints/{thread_id}/{turn}.start")
}

/// Removes every checkpoint ref a deleted thread captured in `cwd`. Listing
/// the whole checkpoint namespace and matching in Rust avoids treating a
/// thread id as a `for-each-ref` glob. Best effort by design: the thread row
/// is already gone, so a missing repository or checkout is a no-op.
pub fn remove_thread_checkpoint_refs(cwd: &Path, thread_id: &str) {
    let prefix = format!("refs/baton/checkpoints/{thread_id}/");
    let Ok(output) = git(
        cwd,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/baton/checkpoints/",
        ],
        &[],
    ) else {
        return;
    };
    for reference in output
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(&prefix))
    {
        let _ = git(cwd, &["update-ref", "-d", reference], &[]);
    }
}

// Compare the objects Baton wrote, not a repository's replacement refs.
fn git(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(cwd)
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command
        .output()
        .with_context(|| format!("git {:?}", args))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git {:?} failed: {}", args, stderr.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn git_bytes(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(cwd)
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command
        .output()
        .with_context(|| format!("git {:?}", args))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git {:?} failed: {}", args, stderr.trim());
    }
    Ok(output.stdout)
}

fn git_with_input(cwd: &Path, args: &[&str], env: &[(&str, &str)], input: &[u8]) -> Result<()> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(cwd)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().with_context(|| format!("git {:?}", args))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input)
            .with_context(|| format!("git {:?} stdin", args))?;
    }
    let output = child
        .wait_with_output()
        .with_context(|| format!("git {:?}", args))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git {:?} failed: {}", args, stderr.trim());
    }
    Ok(())
}

fn resolve_head(cwd: &Path) -> Result<String> {
    match git(cwd, &["rev-parse", "--verify", "HEAD"], &[]) {
        Ok(head) => Ok(head.trim().to_string()),
        Err(_) => Ok(EMPTY_TREE.to_string()),
    }
}

/// A turn needs a snapshot only when the tree differs from HEAD, or when the
/// turn moves HEAD. One status call answers both, where a snapshot costs five
/// more git processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeState {
    pub clean: bool,
    pub head: Option<String>,
}

pub struct WorktreeSnapshot {
    pub state: WorktreeState,
    head: String,
    paths: Vec<Vec<u8>>,
    root: std::path::PathBuf,
}

pub fn worktree_state(cwd: &Path) -> Result<WorktreeState> {
    let output = git(
        cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ],
        &[],
    )?;
    let mut state = WorktreeState {
        clean: true,
        head: None,
    };
    for line in output.lines() {
        if let Some(oid) = line.strip_prefix("# branch.oid ") {
            let oid = oid.trim();
            if !oid.is_empty() && oid != "(initial)" {
                state.head = Some(oid.to_string());
            }
        } else if line.starts_with('#') || line.trim().is_empty() {
            continue;
        } else {
            state.clean = false;
        }
    }
    Ok(state)
}

/// Returns the path after `fields` space-separated fields of a porcelain v2
/// entry. The path is the last field, so a space inside it belongs to the path.
fn v2_path(entry: &[u8], fields: usize) -> Option<Vec<u8>> {
    let mut seen = 0;
    for (index, byte) in entry.iter().enumerate() {
        if *byte == b' ' {
            seen += 1;
            if seen == fields {
                return (index + 1 < entry.len()).then(|| entry[index + 1..].to_vec());
            }
        }
    }
    None
}

/// Lists every path whose working-tree content differs from HEAD and reads the
/// head commit from the same scan. Porcelain v2 with `--branch` prints the
/// head as a header entry, so one git process supplies both values. A normal
/// untracked scan collapses a new directory to one path, so staging those
/// paths keeps Git from walking the entire tracked tree for every checkpoint.
fn changed_paths_and_head(cwd: &Path) -> Result<(String, Vec<Vec<u8>>)> {
    let output = git_bytes(
        cwd,
        &[
            // The header is wanted for its oid only; ahead/behind counts cost
            // a history walk on every turn.
            "-c",
            "status.aheadBehind=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
            "--no-renames",
        ],
        &[],
    )?;
    let mut head = None;
    let mut saw_oid_header = false;
    let mut paths = Vec::new();
    for entry in output.split(|byte| *byte == 0) {
        let Some(kind) = entry.first() else {
            continue;
        };
        match kind {
            b'#' => {
                if let Some(oid) = entry.strip_prefix(b"# branch.oid ") {
                    saw_oid_header = true;
                    let oid = String::from_utf8_lossy(oid).trim().to_string();
                    // `(initial)` means no commit exists; the empty tree is
                    // the correct baseline and needs no second lookup.
                    if !oid.is_empty() && oid != "(initial)" {
                        head = Some(oid);
                    }
                }
            }
            b'1' => paths.extend(v2_path(entry, 8)),
            b'u' => paths.extend(v2_path(entry, 10)),
            b'?' if entry.len() > 2 => paths.push(entry[2..].to_vec()),
            _ => {}
        }
    }
    let head = match head {
        Some(head) => head,
        None if saw_oid_header => EMPTY_TREE.to_string(),
        // The header is the only expected source; keep the direct lookup so a
        // future git change cannot drop the start tree.
        None => resolve_head(cwd)?,
    };
    Ok((head, paths))
}

fn stage_changed_paths(cwd: &Path, env: &[(&str, &str)], paths: &[Vec<u8>]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path);
        input.push(0);
    }
    let targeted = git_with_input(
        cwd,
        &[
            "--literal-pathspecs",
            "add",
            "-A",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        env,
        &input,
    );
    if targeted.is_err() {
        // A path can disappear between status and add. Fall back to the full
        // scan so the checkpoint still records the worktree as it is now.
        git(cwd, &["add", "-A", "--", "."], env)?;
    }
    Ok(())
}

pub fn worktree_snapshot(cwd: &Path) -> Result<WorktreeSnapshot> {
    let root = crate::git_workflow::worktree_root(cwd)?;
    let (head, paths) = changed_paths_and_head(&root)?;
    Ok(WorktreeSnapshot {
        state: WorktreeState {
            clean: paths.is_empty(),
            head: (head != EMPTY_TREE).then(|| head.clone()),
        },
        head,
        paths,
        root,
    })
}

/// Builds a full-scan snapshot when status inspection is unavailable. The
/// single `.` path stages every tracked and untracked file from the root.
pub fn full_scan_snapshot(cwd: &Path) -> Result<WorktreeSnapshot> {
    let root = crate::git_workflow::worktree_root(cwd)?;
    let head = resolve_head(&root)?;
    Ok(WorktreeSnapshot {
        state: WorktreeState {
            clean: false,
            head: (head != EMPTY_TREE).then(|| head.clone()),
        },
        head,
        paths: vec![b".".to_vec()],
        root,
    })
}

pub fn capture_checkpoint(cwd: &Path, thread_id: &str, turn: i64) -> Result<String> {
    let reference = checkpoint_ref(thread_id, turn);
    capture_checkpoint_at(
        cwd,
        &reference,
        &format!("baton checkpoint {thread_id} turn {turn}"),
    )?;
    Ok(reference)
}

/// Captures the current worktree state (tracked + untracked files) under the
/// given reference without touching HEAD, the index, or the working tree.
pub fn capture_checkpoint_at(cwd: &Path, reference: &str, message: &str) -> Result<()> {
    let snapshot = worktree_snapshot(cwd)?;
    capture_checkpoint_from_snapshot(cwd, reference, message, &snapshot)
}

fn write_tree_from_snapshot(snapshot: &WorktreeSnapshot) -> Result<String> {
    crate::worktree::sweep_stale_temp_indexes_once();
    let index_dir = std::env::temp_dir().join(format!("baton-index-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&index_dir)?;
    let index_path = index_dir.join("index");
    let index_file = index_path.to_string_lossy().to_string();
    let index_env: Vec<(&str, &str)> = vec![("GIT_INDEX_FILE", index_file.as_str())];
    let result = (|| -> Result<String> {
        git(&snapshot.root, &["read-tree", &snapshot.head], &index_env)?;
        stage_changed_paths(&snapshot.root, &index_env, &snapshot.paths)?;
        Ok(git(&snapshot.root, &["write-tree"], &index_env)?
            .trim()
            .to_string())
    })();
    let _ = std::fs::remove_dir_all(&index_dir);
    result
}

/// Builds the snapshot tree without creating a commit or ref. The returned
/// tree id is enough to diff the turn's changes against.
pub fn capture_checkpoint_tree_from_snapshot(
    _cwd: &Path,
    snapshot: &WorktreeSnapshot,
) -> Result<String> {
    write_tree_from_snapshot(snapshot)
}

pub fn capture_checkpoint_from_snapshot(
    _cwd: &Path,
    reference: &str,
    message: &str,
    snapshot: &WorktreeSnapshot,
) -> Result<()> {
    let head = &snapshot.head;
    let tree = write_tree_from_snapshot(snapshot)?;
    (|| -> Result<()> {
        let mut commit_args = vec!["commit-tree", &tree, "-m", message];
        if head != EMPTY_TREE {
            commit_args.push("-p");
            commit_args.push(head);
        }
        let commit_env = [
            ("GIT_AUTHOR_NAME", "baton".to_string()),
            ("GIT_AUTHOR_EMAIL", "baton@local".to_string()),
            ("GIT_COMMITTER_NAME", "baton".to_string()),
            ("GIT_COMMITTER_EMAIL", "baton@local".to_string()),
        ];
        let commit_env_refs: Vec<(&str, &str)> = commit_env
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        let commit = git(&snapshot.root, &commit_args, &commit_env_refs)?
            .trim()
            .to_string();
        git(&snapshot.root, &["update-ref", reference, &commit], &[])?;
        Ok(())
    })()
}

/// A plain `git diff <ref>` ignores untracked files, so a new file that is
/// still on disk looks deleted. Stage the worktree into a temporary index and
/// diff the reference against that, which matches what a checkpoint captures.
pub fn diff_checkpoint_against_worktree(cwd: &Path, reference: &str) -> Result<String> {
    crate::worktree::sweep_stale_temp_indexes_once();
    let index_dir = std::env::temp_dir().join(format!("baton-diff-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&index_dir)?;
    let index_path = index_dir.join("index");
    let index_file = index_path.to_string_lossy().to_string();
    let env: Vec<(&str, &str)> = vec![("GIT_INDEX_FILE", index_file.as_str())];
    let result = (|| -> Result<String> {
        git(cwd, &["add", "-A", "--", "."], &env)?;
        git(cwd, &["--no-pager", "diff", "--cached", reference], &env)
    })();
    let _ = std::fs::remove_dir_all(&index_dir);
    match result {
        Ok(diff) => Ok(diff),
        // A worktree that cannot be staged still gets the tracked comparison,
        // which is what this call returned before untracked files were covered.
        Err(_) => Ok(git(cwd, &["--no-pager", "diff", reference], &[])?),
    }
}

pub fn diff_checkpoints(cwd: &Path, ref_a: &str, ref_b: &str) -> Result<String> {
    git(cwd, &["--no-pager", "diff", ref_a, ref_b], &[])
}

pub const SHARED_RESTORE_MESSAGE: &str =
    "file restore requires an isolated worktree; this is the repository's main checkout. Rewind the conversation only, or pass --force";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreConsent {
    /// CLI default: refuse a shared main checkout and a dirty worktree.
    Safe,
    /// The TUI already asked. A dirty worktree is allowed; a shared checkout
    /// is not, because its files may belong to another thread.
    Confirmed,
    /// Explicit `--force`: allow a shared checkout and a dirty worktree.
    Force,
}

/// Rewrites the checkout from `reference`. The guard is deliberately in this
/// function rather than only in the callers, so a new caller cannot skip it.
pub fn restore_checkpoint(cwd: &Path, reference: &str, consent: RestoreConsent) -> Result<()> {
    if consent != RestoreConsent::Force {
        if crate::git_workflow::is_main_worktree(cwd)? {
            anyhow::bail!(SHARED_RESTORE_MESSAGE);
        }
        if consent == RestoreConsent::Safe && !worktree_state(cwd)?.clean {
            anyhow::bail!(
                "working tree has uncommitted changes; commit or stash them, then retry, or pass --force"
            );
        }
    }
    git(cwd, &["read-tree", "-u", "--reset", reference], &[])?;
    Ok(())
}

/// Refuses the restore when any thread under the same repository has durable
/// open work, then applies the checkout guard and restores `reference`.
pub fn restore_thread_checkpoint(
    store: &BatonStore,
    thread: &ThreadRow,
    reference: &str,
    consent: RestoreConsent,
) -> Result<()> {
    let cwd = Path::new(&thread.cwd);
    let root = crate::git_workflow::repository_root(cwd)?;
    if let Some((id, work)) = store.open_work_under(&root)? {
        anyhow::bail!("thread {id} has {work:?} open; finish or stop it before restoring");
    }
    restore_checkpoint(cwd, reference, consent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn repo() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(root.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "checkpoint@example.com"]);
        git(&["config", "user.name", "checkpoint"]);
        git(&["config", "commit.gpgsign", "false"]);
        root
    }

    fn head(cwd: &Path) -> String {
        git(cwd, &["rev-parse", "HEAD"], &[])
            .unwrap()
            .trim()
            .to_string()
    }

    #[test]
    fn worktree_state_reports_a_clean_head_and_every_dirty_kind() {
        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();
        let committed = head(root.path());

        let state = worktree_state(root.path()).unwrap();
        assert!(state.clean);
        assert_eq!(state.head.as_deref(), Some(committed.as_str()));

        std::fs::write(root.path().join("a.txt"), "two\n").unwrap();
        assert!(!worktree_state(root.path()).unwrap().clean, "modified file");
        git(root.path(), &["checkout", "--", "a.txt"], &[]).unwrap();

        std::fs::write(root.path().join("new.txt"), "new\n").unwrap();
        assert!(
            !worktree_state(root.path()).unwrap().clean,
            "untracked file"
        );
        std::fs::remove_file(root.path().join("new.txt")).unwrap();

        std::fs::write(root.path().join("a.txt"), "three\n").unwrap();
        git(root.path(), &["add", "a.txt"], &[]).unwrap();
        assert!(!worktree_state(root.path()).unwrap().clean, "staged file");
        assert!(worktree_state(root.path()).unwrap().head.is_some());
    }

    #[test]
    fn worktree_state_handles_a_repository_without_commits() {
        let root = repo();
        let state = worktree_state(root.path()).unwrap();
        assert!(state.clean, "an empty repository has no changes");
        assert_eq!(state.head, None, "there is no commit to snapshot");

        std::fs::write(root.path().join("only.txt"), "content\n").unwrap();
        let state = worktree_state(root.path()).unwrap();
        assert!(!state.clean);
        assert_eq!(state.head, None);
    }

    #[test]
    fn a_checkpoint_stages_changed_and_untracked_paths_by_name() {
        let root = repo();
        std::fs::write(root.path().join("keep file.txt"), "one\n").unwrap();
        std::fs::write(root.path().join("gone file.txt"), "gone\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();

        std::fs::write(root.path().join("keep file.txt"), "two\n").unwrap();
        std::fs::remove_file(root.path().join("gone file.txt")).unwrap();
        let new_dir = root.path().join("new dir");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("one.txt"), "untracked one\n").unwrap();
        std::fs::write(new_dir.join("two.txt"), "untracked two\n").unwrap();
        std::fs::write(new_dir.join("literal[1].txt"), "literal\n").unwrap();

        let reference = capture_checkpoint(root.path(), "named-paths", 1).unwrap();
        let names = git(
            root.path(),
            &["ls-tree", "-r", "--name-only", &reference],
            &[],
        )
        .unwrap();
        assert!(names.contains("keep file.txt"), "{names}");
        assert!(names.contains("new dir/one.txt"), "{names}");
        assert!(names.contains("new dir/two.txt"), "{names}");
        assert!(names.contains("new dir/literal[1].txt"), "{names}");
        assert!(!names.contains("gone file.txt"), "{names}");

        let changed = git(
            root.path(),
            &["show", &format!("{reference}:keep file.txt")],
            &[],
        )
        .unwrap();
        assert_eq!(changed, "two\n");
        let added = git(
            root.path(),
            &["show", &format!("{reference}:new dir/two.txt")],
            &[],
        )
        .unwrap();
        assert_eq!(added, "untracked two\n");
    }

    #[test]
    fn a_clean_checkpoint_reuses_the_head_tree() {
        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();

        let reference = capture_checkpoint(root.path(), "clean-tree", 1).unwrap();
        let checkpoint_tree = git(
            root.path(),
            &["rev-parse", &format!("{reference}^{{tree}}")],
            &[],
        )
        .unwrap();
        let head_tree = git(root.path(), &["rev-parse", "HEAD^{tree}"], &[]).unwrap();
        assert_eq!(checkpoint_tree, head_tree);
    }

    #[test]
    fn checkpoints_ignore_replacement_refs() {
        let root = repo();
        std::fs::write(root.path().join("app.txt"), "original\n").unwrap();
        git(root.path(), &["add", "app.txt"], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "original"], &[]).unwrap();
        let head = head(root.path());
        let tree = git(root.path(), &["rev-parse", "HEAD^{tree}"], &[])
            .unwrap()
            .trim()
            .to_string();
        let blob = git(root.path(), &["rev-parse", "HEAD:app.txt"], &[])
            .unwrap()
            .trim()
            .to_string();
        git(root.path(), &["replace", "-f", &tree, &blob], &[]).unwrap();

        let state = worktree_state(root.path()).unwrap();
        assert!(
            state.clean,
            "a replacement ref is not a working-tree change"
        );
        assert_eq!(state.head.as_deref(), Some(head.as_str()));

        std::fs::write(root.path().join("app.txt"), "agent changed\n").unwrap();
        let reference = capture_checkpoint(root.path(), "replacement", 1).unwrap();
        let diff = diff_checkpoints(root.path(), &head, &reference).unwrap();
        assert!(diff.contains("-original"), "{diff}");
        assert!(diff.contains("+agent changed"), "{diff}");
    }

    #[test]
    fn a_worktree_snapshot_reports_clean_dirty_paths_and_head_together() {
        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();
        let committed = head(root.path());

        let clean = worktree_snapshot(root.path()).unwrap();
        assert!(clean.state.clean);
        assert!(clean.paths.is_empty());
        assert_eq!(clean.state.head.as_deref(), Some(committed.as_str()));

        std::fs::write(root.path().join("a.txt"), "two\n").unwrap();
        std::fs::write(root.path().join("new file.txt"), "new\n").unwrap();
        let dirty = worktree_snapshot(root.path()).unwrap();
        assert!(!dirty.state.clean);
        assert_eq!(dirty.state.head.as_deref(), Some(committed.as_str()));
        let mut paths = dirty.paths.clone();
        paths.sort();
        assert_eq!(paths, vec![b"a.txt".to_vec(), b"new file.txt".to_vec()]);
    }

    #[test]
    fn a_snapshot_in_a_repository_without_commits_keeps_untracked_paths() {
        let root = repo();
        std::fs::write(root.path().join("only file.txt"), "content\n").unwrap();

        let snapshot = worktree_snapshot(root.path()).unwrap();
        assert!(!snapshot.state.clean);
        assert_eq!(snapshot.state.head, None);
        assert_eq!(snapshot.paths, vec![b"only file.txt".to_vec()]);
        let tree = capture_checkpoint_tree_from_snapshot(root.path(), &snapshot).unwrap();
        let names = git(root.path(), &["ls-tree", "-r", "--name-only", &tree], &[]).unwrap();
        assert!(names.contains("only file.txt"), "{names}");
    }

    #[test]
    fn a_tree_only_start_matches_the_committed_checkpoint_tree() {
        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();
        std::fs::write(root.path().join("a.txt"), "two\n").unwrap();

        let snapshot = worktree_snapshot(root.path()).unwrap();
        let tree = capture_checkpoint_tree_from_snapshot(root.path(), &snapshot).unwrap();
        let reference = "refs/baton/tests/tree-only";
        capture_checkpoint_from_snapshot(root.path(), reference, "tree-only", &snapshot).unwrap();
        let committed = git(
            root.path(),
            &["rev-parse", &format!("{reference}^{{tree}}")],
            &[],
        )
        .unwrap()
        .trim()
        .to_string();
        assert_eq!(tree, committed);
    }

    #[test]
    fn a_checkpoint_from_a_subdirectory_keeps_root_relative_changes() {
        let root = repo();
        let subdir = root.path().join("sub");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(root.path().join("top.txt"), "one\n").unwrap();
        std::fs::write(subdir.join("inside.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();
        std::fs::write(root.path().join("top.txt"), "two\n").unwrap();
        std::fs::write(subdir.join("inside.txt"), "two\n").unwrap();

        let reference = capture_checkpoint(&subdir, "subdir", 1).unwrap();
        let names = git(
            root.path(),
            &["ls-tree", "-r", "--name-only", &reference],
            &[],
        )
        .unwrap();
        assert!(names.contains("top.txt"), "{names}");
        assert!(names.contains("sub/inside.txt"), "{names}");
    }

    #[test]
    fn a_full_scan_snapshot_stages_the_repository_from_a_subdirectory() {
        let root = repo();
        let subdir = root.path().join("sub");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(root.path().join("top.txt"), "one\n").unwrap();
        std::fs::write(subdir.join("inside.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();
        std::fs::write(root.path().join("top.txt"), "two\n").unwrap();

        let snapshot = full_scan_snapshot(&subdir).unwrap();
        let reference = "refs/baton/tests/full-scan";
        capture_checkpoint_from_snapshot(&subdir, reference, "full-scan", &snapshot).unwrap();
        let names = git(
            root.path(),
            &["ls-tree", "-r", "--name-only", reference],
            &[],
        )
        .unwrap();
        assert!(names.contains("top.txt"), "{names}");
        assert!(names.contains("sub/inside.txt"), "{names}");
    }

    #[test]
    fn restore_refuses_the_main_checkout_unless_forced() {
        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();

        std::fs::write(root.path().join("a.txt"), "two\n").unwrap();
        let reference = capture_checkpoint(root.path(), "main-guard", 1).unwrap();
        std::fs::write(root.path().join("a.txt"), "three\n").unwrap();

        for consent in [RestoreConsent::Safe, RestoreConsent::Confirmed] {
            let error = restore_checkpoint(root.path(), &reference, consent).unwrap_err();
            assert!(
                format!("{error:#}").contains("isolated worktree"),
                "{consent:?}: {error:#}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(root.path().join("a.txt")).unwrap(),
            "three\n",
            "a refused restore must not touch the file"
        );

        restore_checkpoint(root.path(), &reference, RestoreConsent::Force).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("a.txt")).unwrap(),
            "two\n"
        );
    }

    #[test]
    fn restore_allows_a_dirty_linked_worktree_after_confirmation() {
        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();

        let base = tempfile::tempdir().unwrap();
        let side = base.path().join("side");
        git(
            root.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                side.to_str().unwrap(),
            ],
            &[],
        )
        .unwrap();

        std::fs::write(side.join("a.txt"), "two\n").unwrap();
        let reference = capture_checkpoint(&side, "side-guard", 1).unwrap();
        std::fs::write(side.join("a.txt"), "three\n").unwrap();

        let error = restore_checkpoint(&side, &reference, RestoreConsent::Safe).unwrap_err();
        assert!(
            format!("{error:#}").contains("uncommitted changes"),
            "{error:#}"
        );
        assert_eq!(
            std::fs::read_to_string(side.join("a.txt")).unwrap(),
            "three\n"
        );

        restore_checkpoint(&side, &reference, RestoreConsent::Confirmed).unwrap();
        assert_eq!(
            std::fs::read_to_string(side.join("a.txt")).unwrap(),
            "two\n"
        );
    }

    #[test]
    fn restore_refuses_when_another_thread_shares_the_repository() {
        use crate::store::{NewThread, ThreadOpenWork};
        use crate::types::ProviderId;

        let root = repo();
        std::fs::write(root.path().join("a.txt"), "one\n").unwrap();
        git(root.path(), &["add", "."], &[]).unwrap();
        git(root.path(), &["commit", "-qm", "init"], &[]).unwrap();

        let store = BatonStore::memory().unwrap();
        let new_thread = |title: &str| NewThread {
            title: title.to_string(),
            cwd: root.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        };
        let owner = store.create_thread(new_thread("owner")).unwrap();
        let other = store.create_thread(new_thread("other")).unwrap();
        let reference = capture_checkpoint(root.path(), &owner.id, 1).unwrap();
        store.enqueue_message(&other.id, "queued").unwrap();

        let error = restore_thread_checkpoint(&store, &owner, &reference, RestoreConsent::Force)
            .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains(&other.id), "{text}");
        assert!(
            text.contains(&format!("{:?}", ThreadOpenWork::Queue)),
            "{text}"
        );
    }
}
