//! Git worktree lifecycle for isolated worker threads.

use crate::git_workflow::{run_command_with_timeout, run_command_with_timeout_cancel};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const TASK_FOLDER_ADD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const TASK_FOLDER_REMOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn worktree_create_lock(repo_root: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = repo_root
        .canonicalize()
        .unwrap_or_else(|_| repo_root.to_path_buf());
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(locks.entry(key).or_default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub repo_root: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_ref: String,
    pub shared_paths: Vec<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct RepoWorktreeConfig {
    #[serde(default)]
    worktree: RepoWorktreeSection,
}

#[derive(Debug, Default, serde::Deserialize)]
struct RepoWorktreeSection {
    #[serde(default, rename = "sharedDirectories")]
    shared_directories: Vec<String>,
}

fn shared_directories(repo_root: &Path) -> Vec<String> {
    let path = repo_root.join("baton.json");
    let Ok(contents) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<RepoWorktreeConfig>(&contents)
        .map(|config| config.worktree.shared_directories)
        .unwrap_or_default()
}

fn safe_relative(path: &str) -> Option<&Path> {
    let path = Path::new(path);
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some(path)
}

fn is_gitignored(repo_root: &Path, path: &str) -> bool {
    Command::new("git")
        .args(["check-ignore", "-q", "--", path])
        .current_dir(repo_root)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn share_directories(repo_root: &Path, worktree_path: &Path) -> Vec<String> {
    let mut shared = Vec::new();
    for entry in shared_directories(repo_root).into_iter().take(100) {
        let Some(relative) = safe_relative(&entry) else {
            continue;
        };
        let source = repo_root.join(relative);
        if !source.is_dir() || !is_gitignored(repo_root, &entry) {
            continue;
        }
        let destination = worktree_path.join(relative);
        if destination.exists() {
            continue;
        }
        if let Some(parent) = destination.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&source, &destination).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&source, &destination).is_ok();
        if created {
            shared.push(entry);
        }
    }
    shared
}

fn git_raw(
    cwd: &Path,
    args: &[&str],
    envs: &[(&str, String)],
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    for (key, value) in envs {
        command.env(key, value);
    }
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(input)?;
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        anyhow::bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_raw(cwd, args, &[], None)?)
        .trim()
        .to_string())
}

/// A minimal Git stat check can miss a same-size edit with a preserved mtime.
const REMOVAL_STAT_CONFIG: [&str; 4] = [
    "-c",
    "core.checkStat=default",
    "-c",
    "core.trustctime=true",
];

fn with_full_stat_config<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut full = Vec::with_capacity(args.len() + REMOVAL_STAT_CONFIG.len());
    full.extend_from_slice(&REMOVAL_STAT_CONFIG);
    full.extend_from_slice(args);
    full
}

/// Git's own removal check obeys `status.showUntrackedFiles`, so a checkout
/// configured to hide untracked files would let an unforced removal delete them.
fn unforced_worktree_remove_args(path: &str) -> Vec<&str> {
    let mut args = Vec::with_capacity(REMOVAL_STAT_CONFIG.len() + 6);
    args.extend_from_slice(&REMOVAL_STAT_CONFIG);
    args.extend_from_slice(&[
        "-c",
        "status.showUntrackedFiles=normal",
        "worktree",
        "remove",
        "--",
        path,
    ]);
    args
}

/// Bounds for the hidden tracked edit scan. A sparse index can list many
/// skip-worktree entries that do not exist on disk, so the retained index
/// listing and the hashed bytes have separate caps.
const MAX_HIDDEN_TRACKED_LIST_BYTES: usize = 32 * 1024 * 1024;
const MAX_HIDDEN_TRACKED_HASH_BYTES: u64 = 32 * 1024 * 1024;
const MAX_HIDDEN_TRACKED_PRESENT_FILES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HiddenEditMode {
    BestEffort,
    Cleanup,
    RequireComplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HiddenTrackedEntry {
    mode: String,
    oid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HiddenTrackedScan {
    paths: Vec<String>,
    complete: bool,
}

impl HiddenTrackedScan {
    fn incomplete() -> Self {
        Self {
            paths: Vec::new(),
            complete: false,
        }
    }
}

/// `git ls-files -v --stage -z` tags an assume-unchanged entry with a
/// lowercase letter and a skip-worktree entry with `S`, and lists its mode
/// after the tag. Only regular files and symlinks can be compared as blobs.
fn is_hidden_tracked_record(record: &[u8]) -> bool {
    if record.len() < 4 {
        return false;
    }
    let tag = record[0];
    (tag == b'S' || tag.is_ascii_lowercase())
        && record[1] == b' '
        && record[2] == b'1'
        && (record[3] == b'0' || record[3] == b'2')
}

fn parse_hidden_tracked_record(record: &[u8]) -> Option<(String, HiddenTrackedEntry)> {
    let tab = record.iter().position(|&byte| byte == b'\t')?;
    let meta = std::str::from_utf8(&record[..tab]).ok()?;
    let mut parts = meta.split(' ');
    let _tag = parts.next()?;
    let mode = parts.next()?;
    let oid = parts.next()?;
    let _stage = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let path = std::str::from_utf8(&record[tab + 1..]).ok()?;
    Some((
        path.to_string(),
        HiddenTrackedEntry {
            mode: mode.to_string(),
            oid: oid.to_string(),
        },
    ))
}

fn read_hidden_tracked_index(worktree: &Path) -> Result<(Vec<(String, HiddenTrackedEntry)>, bool)> {
    let mut child = Command::new("git")
        .args(["ls-files", "-v", "--stage", "-z"])
        .current_dir(worktree)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot list tracked files in {}", worktree.display()))?;
    let mut stdout = child.stdout.take().expect("git ls-files stdout is piped");
    let mut carry: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut remaining = MAX_HIDDEN_TRACKED_LIST_BYTES;
    let mut files: Vec<(String, HiddenTrackedEntry)> = Vec::new();
    let mut complete = true;
    let mut unreadable_path = false;
    'read: loop {
        let count = stdout
            .read(&mut chunk)
            .with_context(|| format!("cannot read tracked file list in {}", worktree.display()))?;
        if count == 0 {
            break;
        }
        carry.extend_from_slice(&chunk[..count]);
        let mut start = 0;
        while let Some(offset) = carry[start..].iter().position(|&byte| byte == 0) {
            let end = start + offset;
            let record = &carry[start..end];
            if is_hidden_tracked_record(record) {
                if record.len() + 1 > remaining {
                    complete = false;
                    break 'read;
                }
                remaining -= record.len() + 1;
                match parse_hidden_tracked_record(record) {
                    Some(entry) => files.push(entry),
                    None => unreadable_path = true,
                }
            }
            start = end + 1;
        }
        carry.drain(..start);
    }
    if complete && !carry.is_empty() {
        complete = false;
    }
    if !complete || unreadable_path {
        let _ = child.kill();
        let _ = child.wait();
        return Ok((Vec::new(), false));
    }
    drop(stdout);
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    let status = child.wait().with_context(|| {
        format!(
            "cannot finish listing tracked files in {}",
            worktree.display()
        )
    })?;
    if !status.success() {
        bail!(
            "git ls-files failed in {}: {}",
            worktree.display(),
            stderr.trim()
        );
    }
    Ok((files, true))
}

fn hidden_bool_config(worktree: &Path, key: &str, default: bool) -> bool {
    match git_optional(worktree, &["config", "--bool", "--get", key]) {
        Some(value) => value.trim() == "true",
        None => default,
    }
}

/// Returns `Some(true)` when the on-disk mode matches the index, `Some(false)`
/// when it differs, and `None` when the platform cannot verify it.
fn hidden_file_mode_matches(
    worktree: &Path,
    index_mode: &str,
    metadata: &std::fs::Metadata,
    file_mode: &mut Option<bool>,
    symlinks: &mut Option<bool>,
) -> Option<bool> {
    if index_mode == "120000" {
        let enabled =
            *symlinks.get_or_insert_with(|| hidden_bool_config(worktree, "core.symlinks", true));
        return Some(!enabled);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = metadata.permissions().mode() & 0o100 != 0;
        if executable == (index_mode == "100755") {
            return Some(true);
        }
    }
    #[cfg(not(unix))]
    {
        // Neither Windows nor the portable metadata API exposes the executable
        // bit, so a plain mode 100644 entry has nothing to compare.
        if index_mode != "100755" {
            return Some(true);
        }
    }
    let enabled =
        *file_mode.get_or_insert_with(|| hidden_bool_config(worktree, "core.fileMode", true));
    #[cfg(unix)]
    {
        Some(!enabled)
    }
    #[cfg(not(unix))]
    {
        if enabled {
            None
        } else {
            Some(true)
        }
    }
}

fn unsupported_hidden_path(path: &str) -> bool {
    path.starts_with('"') || path.contains(['\r', '\n'])
}

/// Finds tracked file edits behind `assume-unchanged` or `skip-worktree`,
/// which `git status` omits. `BestEffort` reports an incomplete scan for a
/// display warning; the removal modes fail closed when the scan cannot prove
/// the checkout clean within the limits.
fn hidden_tracked_edits(worktree: &Path, mode: HiddenEditMode) -> Result<HiddenTrackedScan> {
    let required = mode != HiddenEditMode::BestEffort;
    let (files, listed) = match read_hidden_tracked_index(worktree) {
        Ok(listing) => listing,
        Err(error) => {
            if required {
                return Err(error);
            }
            return Ok(HiddenTrackedScan::incomplete());
        }
    };
    if !listed {
        if required {
            bail!("cannot verify hidden tracked files within cleanup limits");
        }
        return Ok(HiddenTrackedScan::incomplete());
    }
    let mut complete = true;
    let mut file_mode = None;
    let mut symlinks = None;
    let mut present = 0usize;
    let mut hashed_bytes = 0u64;
    let mut candidates: Vec<(String, HiddenTrackedEntry)> = Vec::new();
    let mut edited: Vec<String> = Vec::new();
    for (path, entry) in files {
        let full = worktree.join(&path);
        let metadata = match std::fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                // A sparse index can list a skip-worktree file that is absent.
                continue;
            }
            Err(error) => {
                if required {
                    return Err(error)
                        .with_context(|| format!("cannot inspect hidden tracked file {path}"));
                }
                complete = false;
                continue;
            }
        };
        if mode == HiddenEditMode::RequireComplete {
            present += 1;
            if present > MAX_HIDDEN_TRACKED_PRESENT_FILES {
                bail!("cannot verify hidden tracked files within cleanup limits");
            }
        }
        if metadata.file_type().is_symlink() && entry.mode == "120000" {
            let target = match std::fs::read_link(&full) {
                Ok(target) => target,
                Err(error) => {
                    if required {
                        return Err(error)
                            .with_context(|| format!("cannot read hidden tracked link {path}"));
                    }
                    complete = false;
                    continue;
                }
            };
            let bytes = target.as_os_str().as_encoded_bytes();
            if hashed_bytes.saturating_add(bytes.len() as u64) > MAX_HIDDEN_TRACKED_HASH_BYTES {
                if required {
                    bail!("cannot verify hidden tracked files within cleanup limits");
                }
                complete = false;
                continue;
            }
            hashed_bytes += bytes.len() as u64;
            let hash = match git_raw(
                worktree,
                &["hash-object", "--no-filters", "--stdin"],
                &[],
                Some(bytes),
            ) {
                Ok(output) => output,
                Err(error) => {
                    if required {
                        return Err(error)
                            .with_context(|| format!("cannot hash hidden tracked link {path}"));
                    }
                    complete = false;
                    continue;
                }
            };
            if String::from_utf8_lossy(&hash).trim() != entry.oid {
                edited.push(path);
            }
            continue;
        }
        if !metadata.is_file() {
            edited.push(path);
            continue;
        }
        match hidden_file_mode_matches(
            worktree,
            &entry.mode,
            &metadata,
            &mut file_mode,
            &mut symlinks,
        ) {
            Some(true) => {}
            Some(false) => {
                edited.push(path);
                continue;
            }
            None => {
                if required {
                    bail!("cannot verify the mode of hidden tracked file {path}");
                }
                complete = false;
            }
        }
        if unsupported_hidden_path(&path) {
            if required {
                bail!("cannot verify hidden tracked files within cleanup limits");
            }
            complete = false;
            continue;
        }
        let size = metadata.len();
        if hashed_bytes.saturating_add(size) > MAX_HIDDEN_TRACKED_HASH_BYTES {
            if required {
                bail!("cannot verify hidden tracked files within cleanup limits");
            }
            complete = false;
            continue;
        }
        hashed_bytes += size;
        candidates.push((path, entry));
    }
    let mut pending = candidates;
    for pass in 0..2 {
        if pending.is_empty() {
            break;
        }
        let mut input = String::new();
        for (path, _) in &pending {
            input.push_str(path);
            input.push('\n');
        }
        let args: &[&str] = if pass == 0 {
            &["hash-object", "--no-filters", "--stdin-paths"]
        } else {
            &["hash-object", "--stdin-paths"]
        };
        let output = match git_raw(worktree, args, &[], Some(input.as_bytes())) {
            Ok(output) => output,
            Err(error) => {
                if required {
                    return Err(error)
                        .context("cannot compare hidden tracked files with the index");
                }
                return Ok(HiddenTrackedScan::incomplete());
            }
        };
        let text = String::from_utf8_lossy(&output);
        let oids: Vec<&str> = text.lines().map(str::trim).collect();
        if oids.len() != pending.len() {
            if required {
                bail!("cannot compare hidden tracked files with the index");
            }
            return Ok(HiddenTrackedScan::incomplete());
        }
        let mut remaining = Vec::new();
        for ((path, entry), oid) in pending.into_iter().zip(oids) {
            if oid != entry.oid {
                // With core.symlinks=false, Git stores link text in a regular
                // file without clean filters; changed text is an edit.
                if pass == 0 && entry.mode == "120000" {
                    edited.push(path);
                    return Ok(HiddenTrackedScan {
                        paths: edited,
                        complete,
                    });
                }
                remaining.push((path, entry));
            }
        }
        pending = remaining;
    }
    let mut paths: Vec<String> = pending.into_iter().map(|(path, _)| path).collect();
    paths.extend(edited);
    Ok(HiddenTrackedScan { paths, complete })
}

fn git_with_git_dir(cwd: &Path, git_dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .current_dir(cwd)
        .output()?;
    if !output.status.success() {
        anyhow::bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn repo_root(cwd: &Path) -> Result<PathBuf> {
    let root = git(cwd, &["rev-parse", "--show-toplevel"])?;
    if root.is_empty() {
        anyhow::bail!("not inside a git repository: {}", cwd.display());
    }
    Ok(PathBuf::from(root))
}

/// The stable root of the project containing `cwd`. A linked worktree shares
/// the main checkout's root, so memories and other project state do not split
/// between the main tree and its workers.
pub fn project_identity_root(cwd: &Path) -> Option<PathBuf> {
    match git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) {
        Ok(common) => {
            let common = PathBuf::from(common.trim());
            if common.file_name().and_then(|name| name.to_str()) == Some(".git") {
                return common.parent().map(Path::to_path_buf);
            }
            Some(common)
        }
        // A directory outside a repository is a normal project root, not a
        // reason to ask git the same question a second time.
        Err(error) if error.to_string().contains("not a git repository") => None,
        Err(_) => repo_root(cwd).ok(),
    }
}

/// The project root stored after a thread moves into `cwd`: the repository
/// identity root, or `cwd` itself when it is confirmed outside Git. A folder
/// with a `.git` marker that Git cannot resolve is an error, so a linked
/// worktree path is never stored as its own project root.
pub fn moved_project_root(cwd: &Path) -> std::result::Result<Option<PathBuf>, String> {
    if let Some(root) = project_identity_root(cwd) {
        return Ok(Some(root));
    }
    if has_git_marker(cwd) {
        return Err(format!(
            "cannot resolve the repository root for {}",
            cwd.display()
        ));
    }
    Ok(cwd.is_dir().then(|| cwd.to_path_buf()))
}

/// Cheap filesystem proof that `cwd` can be a Git worktree. The explicit
/// `GIT_DIR` environment keeps unusual layouts on the full Git path.
pub fn has_git_marker(cwd: &Path) -> bool {
    if std::env::var_os("GIT_DIR").is_some() {
        return true;
    }
    cwd.ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
}

/// A stored project root can become stale when a directory that was outside
/// Git is later placed inside a repository. Only an exact non-Git root needs a
/// second look; a real repository root or a worktree root already has a `.git`
/// marker at the root itself.
pub fn project_root_needs_refresh(cwd: &Path, stored_root: Option<&str>) -> bool {
    let Some(stored_root) = stored_root else {
        return false;
    };
    let stored_root = Path::new(stored_root);
    if stored_root != cwd || cwd.join(".git").exists() {
        return false;
    }
    cwd.ancestors()
        .skip(1)
        .any(|ancestor| ancestor.join(".git").exists())
}

/// The checkout that owns Claude's auto-memory for `cwd`. Unlike
/// `project_identity_root`, a submodule resolves to its working tree (shared by
/// that submodule's worktrees) instead of the metadata directory under the
/// superproject.
pub fn auto_memory_identity_root(cwd: &Path) -> Option<PathBuf> {
    let common = git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    let common = PathBuf::from(common.trim());
    if common.file_name().and_then(|name| name.to_str()) == Some(".git") {
        return common.parent().map(Path::to_path_buf);
    }
    if !is_submodule_common_dir(&common) {
        return Some(common);
    }
    if let Ok(worktree) = git_with_git_dir(cwd, &common, &["config", "--get", "core.worktree"]) {
        let worktree = PathBuf::from(worktree.trim());
        let resolved = if worktree.is_absolute() {
            worktree
        } else {
            common.join(worktree)
        };
        if let Ok(resolved) = std::fs::canonicalize(resolved) {
            return Some(resolved);
        }
    }
    repo_root(cwd).ok()
}

fn is_submodule_common_dir(common: &Path) -> bool {
    let parts = common
        .components()
        .map(|component| component.as_os_str())
        .collect::<Vec<_>>();
    let dot_git = std::ffi::OsStr::new(".git");
    let modules = std::ffi::OsStr::new("modules");
    let Some(git_index) = parts.iter().rposition(|part| *part == dot_git) else {
        return false;
    };
    parts[git_index + 1..].contains(&modules)
}

pub fn is_dirty(repo_root: &Path) -> Result<bool> {
    Ok(!git(repo_root, &["status", "--porcelain"])?
        .trim()
        .is_empty())
}

pub fn commit_changes(path: &Path, message: &str) -> Result<Option<String>> {
    if git(path, &["status", "--porcelain"])?.trim().is_empty() {
        return Ok(None);
    }
    git(path, &["add", "-A"])?;
    git(path, &["commit", "-m", message])?;
    Ok(Some(git(path, &["rev-parse", "HEAD"])?))
}

/// A source checkout's dirty state captured without touching HEAD or the real
/// index. `tree` is the snapshot's git tree; `patch` applies that tree to a
/// worktree created at `base_ref`.
#[derive(Debug, Clone)]
pub struct RepoSnapshot {
    pub base_ref: String,
    pub tree: String,
    pub patch: Vec<u8>,
}

/// Removes temp index artifacts left by a crashed Baton process. Every live
/// operation uses a fresh UUID, so an entry older than a day cannot belong to
/// one. Only exact Baton prefixes are touched, symlinks are skipped, and
/// removal errors are ignored: temp hygiene must never fail a checkpoint.
pub fn sweep_stale_temp_indexes_once() {
    static SWEEP: std::sync::Once = std::sync::Once::new();
    SWEEP.call_once(|| {
        let _ = sweep_stale_temp_indexes_in(
            &std::env::temp_dir(),
            std::time::SystemTime::now(),
            std::time::Duration::from_secs(24 * 60 * 60),
        );
    });
}

fn sweep_stale_temp_indexes_in(
    dir: &Path,
    now: std::time::SystemTime,
    stale_after: std::time::Duration,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_dir = name.starts_with("baton-index-") || name.starts_with("baton-diff-");
        let is_file = name.starts_with("baton-git-index-")
            || (name.starts_with("baton-") && name.ends_with(".index"));
        if !is_dir && !is_file {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age < stale_after {
            continue;
        }
        let path = entry.path();
        let removed_entry = if metadata.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        if removed_entry {
            removed += 1;
        }
    }
    removed
}

fn temp_index_path(prefix: &str) -> PathBuf {
    sweep_stale_temp_indexes_once();
    std::env::temp_dir().join(format!("baton-{prefix}-{}.index", uuid::Uuid::new_v4()))
}

fn cleanup_index(path: &Path) {
    let _ = std::fs::remove_file(path);
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    let _ = std::fs::remove_file(lock);
}

fn reset_worktree(path: &Path, target: &str) -> Result<()> {
    git(path, &["reset", "--hard", target])?;
    // Snapshot-only untracked files are not removed by reset. Worker-added
    // files are already in the commit, so a non-ignored clean removes exactly
    // the leftover snapshot files and leaves shared ignored directories.
    git(path, &["clean", "-fd"])?;
    Ok(())
}

fn tree_from_worktree(path: &Path) -> Result<String> {
    let index = temp_index_path("tree");
    let index_text = index.to_string_lossy().to_string();
    let envs = [("GIT_INDEX_FILE", index_text)];
    let result = (|| -> Result<String> {
        git_raw(path, &["read-tree", "HEAD"], &envs, None)?;
        git_raw(path, &["add", "-A"], &envs, None)?;
        let tree = git_raw(path, &["write-tree"], &envs, None)?;
        Ok(String::from_utf8_lossy(&tree).trim().to_string())
    })();
    cleanup_index(&index);
    result
}

/// Capture tracked and untracked non-ignored changes from a source checkout.
pub fn snapshot(repo_root: &Path) -> Result<Option<RepoSnapshot>> {
    if !is_dirty(repo_root)? {
        return Ok(None);
    }
    let base_ref = git(repo_root, &["rev-parse", "HEAD"])?;
    let index = temp_index_path("snapshot");
    let index_text = index.to_string_lossy().to_string();
    let envs = [("GIT_INDEX_FILE", index_text)];
    let tree = (|| -> Result<String> {
        git_raw(repo_root, &["read-tree", "HEAD"], &envs, None)?;
        git_raw(repo_root, &["add", "-A"], &envs, None)?;
        let tree = git_raw(repo_root, &["write-tree"], &envs, None)?;
        Ok(String::from_utf8_lossy(&tree).trim().to_string())
    })();
    cleanup_index(&index);
    let tree = tree?;
    let patch = git_raw(
        repo_root,
        &[
            "diff",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &base_ref,
            &tree,
        ],
        &[],
        None,
    )?;
    Ok(Some(RepoSnapshot {
        base_ref,
        tree,
        patch,
    }))
}

/// Apply a captured source snapshot to a worker worktree.
pub fn apply_snapshot(worktree_path: &Path, snapshot: &RepoSnapshot) -> Result<()> {
    if snapshot.patch.is_empty() {
        return Ok(());
    }
    git_raw(
        worktree_path,
        &["apply", "--binary", "--whitespace=nowarn", "-"],
        &[],
        Some(&snapshot.patch),
    )?;
    Ok(())
}

/// Commit only paths the worker changed relative to the snapshot. Files that
/// were dirty in the source but untouched by the worker stay out of the worker
/// branch. For touched files, the final worktree content is committed so the
/// branch contains the complete result.
pub fn commit_changes_after_snapshot(
    path: &Path,
    snapshot_tree: &str,
    message: &str,
) -> Result<Option<String>> {
    let final_tree = tree_from_worktree(path)?;
    let changed = git_raw(
        path,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "--no-renames",
            "-z",
            snapshot_tree,
            &final_tree,
        ],
        &[],
        None,
    )?;
    if changed.is_empty() {
        reset_worktree(path, "HEAD")?;
        return Ok(None);
    }

    let head_tree = git(path, &["rev-parse", "HEAD^{tree}"])?;
    let worker_tree = overlay_tree_paths(path, &head_tree, &final_tree, &changed)?;
    if worker_tree == head_tree {
        reset_worktree(path, "HEAD")?;
        return Ok(None);
    }
    let commit = git(
        path,
        &["commit-tree", &worker_tree, "-p", "HEAD", "-m", message],
    )?;
    reset_worktree(path, &commit)?;
    Ok(Some(commit))
}

fn overlay_tree_paths(
    cwd: &Path,
    base_tree: &str,
    source_tree: &str,
    changed: &[u8],
) -> Result<String> {
    let mut index_info = Vec::new();
    for raw_path in changed.split(|byte| *byte == 0) {
        if raw_path.is_empty() {
            continue;
        }
        let file = String::from_utf8_lossy(raw_path).to_string();
        let entry = git_raw(cwd, &["ls-tree", "-z", source_tree, "--", &file], &[], None)?;
        let Some(record) = entry.split(|byte| *byte == 0).find(|part| !part.is_empty()) else {
            index_info.extend_from_slice(
                format!("0 0000000000000000000000000000000000000000\t{file}\0").as_bytes(),
            );
            continue;
        };
        let record = String::from_utf8_lossy(record);
        let Some((meta, _)) = record.split_once('\t') else {
            anyhow::bail!("cannot parse ls-tree entry for {file}");
        };
        let mut fields = meta.split_whitespace();
        let mode = fields
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing mode for {file}"))?;
        let _kind = fields
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing type for {file}"))?;
        let object = fields
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing object for {file}"))?;
        index_info.extend_from_slice(format!("{mode} {object}\t{file}\0").as_bytes());
    }

    let index = temp_index_path("overlay");
    let index_text = index.to_string_lossy().to_string();
    let envs = [("GIT_INDEX_FILE", index_text)];
    let tree = (|| -> Result<String> {
        git_raw(cwd, &["read-tree", base_tree], &envs, None)?;
        git_raw(
            cwd,
            &["update-index", "-z", "--index-info"],
            &envs,
            Some(&index_info),
        )?;
        let tree = git_raw(cwd, &["write-tree"], &envs, None)?;
        Ok(String::from_utf8_lossy(&tree).trim().to_string())
    })();
    cleanup_index(&index);
    tree
}

/// Builds the tree a worker would have had if its branch commit contained the
/// source snapshot. The worker branch intentionally excludes untouched dirty
/// files, so a three-way merge must use this tree as "theirs", with the
/// snapshot tree as the merge base.
pub fn snapshot_result_tree(
    repo_root: &Path,
    base_ref: &str,
    snapshot_tree: &str,
    branch: &str,
) -> Result<String> {
    let branch_tree = git(repo_root, &["rev-parse", &format!("{branch}^{{tree}}")])?;
    let changed = git_raw(
        repo_root,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "--no-renames",
            "-z",
            base_ref,
            branch,
        ],
        &[],
        None,
    )?;
    overlay_tree_paths(repo_root, snapshot_tree, &branch_tree, &changed)
}

pub fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for character in title.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "task".to_string()
    } else {
        slug
    }
}

/// Creates a real git worktree and branch for one worker. The path is under
/// baton's home, never inside the user's checkout.
pub fn create(
    baton_home: &Path,
    repo_root: &Path,
    run_id: &str,
    title: &str,
) -> Result<WorktreeInfo> {
    let base_ref = git(repo_root, &["rev-parse", "HEAD"])?;
    create_at(baton_home, repo_root, run_id, title, &base_ref)
}

/// Creates a named branch worktree for a project. The branch name is checked
/// with git before `worktree add` so free-form dialog input can never become a
/// git option or a path outside baton's home.
pub fn create_named(baton_home: &Path, repo_root: &Path, branch: &str) -> Result<WorktreeInfo> {
    let branch = branch.trim();
    if branch.is_empty() {
        bail!("Enter a branch name");
    }
    if branch.chars().count() > 120 {
        bail!("Use a shorter branch name");
    }
    if branch.chars().any(char::is_control)
        || branch.starts_with('-')
        || branch == "@"
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains("//")
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
    {
        bail!("That branch name is not valid");
    }
    if git(
        repo_root,
        &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")],
    )
    .is_ok()
    {
        bail!("A branch named {branch} already exists");
    }
    if git(repo_root, &["check-ref-format", "--branch", branch]).is_err() {
        bail!("That branch name is not valid");
    }
    let create_lock = worktree_create_lock(repo_root);
    let _create_guard = create_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let base_ref = git(repo_root, &["rev-parse", "HEAD"])?;
    let short = uuid::Uuid::new_v4().to_string();
    let short = &short[..8];
    let slug = slugify(branch);
    let path = baton_home.join("worktrees").join(short).join(&slug);
    if path.exists() {
        bail!("A worktree for that branch already exists");
    }
    let path_text = path.to_string_lossy().to_string();
    git(
        repo_root,
        &["worktree", "add", "-b", branch, &path_text, &base_ref],
    )?;
    let shared_paths = share_directories(repo_root, &path);
    Ok(WorktreeInfo {
        repo_root: repo_root.to_path_buf(),
        path,
        branch: branch.to_string(),
        base_ref,
        shared_paths,
    })
}

/// Creates a worktree at an explicit commit. Source snapshots use the commit
/// they were captured from so a concurrent source commit cannot desync the
/// patch baseline.
pub fn create_at(
    baton_home: &Path,
    repo_root: &Path,
    run_id: &str,
    title: &str,
    base_ref: &str,
) -> Result<WorktreeInfo> {
    // Git's worktree metadata and refs are shared within one repository, but
    // unrelated repositories must not wait on each other.
    let create_lock = worktree_create_lock(repo_root);
    let _create_guard = create_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let short = run_id.chars().take(8).collect::<String>();
    let slug = slugify(title);
    let branch = format!("baton/{short}/{slug}");
    let path = baton_home.join("worktrees").join(&short).join(&slug);
    if path.exists() {
        anyhow::bail!("worktree path already exists: {}", path.display());
    }
    let path_text = path.to_string_lossy().to_string();
    git(
        repo_root,
        &["worktree", "add", "-b", &branch, &path_text, base_ref],
    )?;
    let shared_paths = share_directories(repo_root, &path);
    Ok(WorktreeInfo {
        repo_root: repo_root.to_path_buf(),
        path,
        branch,
        base_ref: base_ref.to_string(),
        shared_paths,
    })
}

#[derive(Debug, Clone)]
pub struct ManagedWorktree {
    pub path: PathBuf,
    pub run: String,
    pub task: String,
    pub repo_root: Option<PathBuf>,
    /// Identity roots of the projects this entry belongs to. A task folder can
    /// span more than one source repository.
    pub projects: Vec<String>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub dirty: bool,
    pub merged: bool,
    pub error: Option<String>,
    /// Present when this managed directory is a multi-repository task folder.
    pub task_folder: Option<TaskFolderRecord>,
}

#[derive(Debug, Clone)]
pub struct WorktreeSkip {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct WorktreeCleanup {
    pub removed: Vec<ManagedWorktree>,
    pub skipped: Vec<WorktreeSkip>,
    pub warnings: Vec<String>,
}

fn git_optional(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Reads the worktree's own `.git` marker before asking Git. A main checkout
/// has a `.git` directory, and a linked worktree has a `gitdir:` file whose
/// path is `<common>/worktrees/<name>`. A nested directory or an unusual
/// layout returns None and falls back to the two `rev-parse` calls.
fn repo_root_from_dot_git(path: &Path) -> Option<PathBuf> {
    let marker = path.join(".git");
    if marker.is_dir() {
        return Some(path.to_path_buf());
    }
    let content = std::fs::read_to_string(&marker).ok()?;
    let git_dir = content.strip_prefix("gitdir: ")?.trim();
    let git_dir = Path::new(git_dir);
    let git_dir = if git_dir.is_absolute() {
        git_dir.to_path_buf()
    } else {
        path.join(git_dir)
    };
    let worktrees = git_dir.parent()?;
    if worktrees.file_name().and_then(|name| name.to_str()) != Some("worktrees") {
        return None;
    }
    worktrees.parent()?.parent().map(Path::to_path_buf)
}

fn repo_root_of_worktree(path: &Path) -> Option<PathBuf> {
    if let Some(root) = repo_root_from_dot_git(path) {
        return Some(root);
    }
    let common = git_optional(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .or_else(|| git_optional(path, &["rev-parse", "--git-common-dir"]))?;
    let common = PathBuf::from(common);
    let common = if common.is_absolute() {
        common
    } else {
        path.join(common)
    };
    common.parent().map(Path::to_path_buf)
}

fn task_folder_projects(
    record: &TaskFolderRecord,
    identities: &mut HashMap<PathBuf, String>,
) -> Vec<String> {
    let mut projects = Vec::new();
    for repository in &record.repositories {
        let source = Path::new(&repository.source);
        let root = identities
            .entry(source.to_path_buf())
            .or_insert_with(|| {
                project_identity_root(source)
                    .unwrap_or_else(|| source.to_path_buf())
                    .to_string_lossy()
                    .to_string()
            })
            .clone();
        if !projects.contains(&root) {
            projects.push(root);
        }
    }
    projects
}

fn worktree_status(path: &Path) -> Option<(Option<String>, Option<String>, bool)> {
    let args = with_full_stat_config(&[
        "status",
        "--porcelain=v2",
        "--branch",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ]);
    let output = Command::new("git")
        .args(&args)
        .current_dir(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut branch = None;
    let mut head = None;
    let mut dirty = false;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("# branch.oid ") {
            if value != "(initial)" {
                head = Some(value.to_string());
            }
        } else if let Some(value) = line.strip_prefix("# branch.head ") {
            if value != "(detached)" {
                branch = Some(value.to_string());
            }
        } else if !line.starts_with('#') {
            dirty = true;
        }
    }
    if !dirty {
        dirty = match hidden_tracked_edits(path, HiddenEditMode::BestEffort) {
            Ok(scan) => !scan.complete || !scan.paths.is_empty(),
            Err(_) => true,
        };
    }
    Some((branch, head, dirty))
}

pub fn list_managed(home: &Path) -> Result<Vec<ManagedWorktree>> {
    let root = home.join("worktrees");
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    let mut targets: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut identities: HashMap<PathBuf, String> = HashMap::new();
    for run in std::fs::read_dir(&root)? {
        let run = run?;
        if !run.file_type()?.is_dir() {
            continue;
        }
        let run_name = run.file_name().to_string_lossy().to_string();
        for task in std::fs::read_dir(run.path())? {
            let task = task?;
            if !task.file_type()?.is_dir() {
                continue;
            }
            let path = task.path();
            let task_name = task.file_name().to_string_lossy().to_string();
            match read_task_folder(&path) {
                Some(Ok(record)) => {
                    let (dirty, merged, error) = task_folder_status(&record, &mut targets);
                    let projects = task_folder_projects(&record, &mut identities);
                    entries.push(ManagedWorktree {
                        path,
                        run: run_name.clone(),
                        task: task_name,
                        repo_root: None,
                        projects,
                        branch: Some(record.branch.clone()),
                        head: None,
                        dirty,
                        merged,
                        error,
                        task_folder: Some(record),
                    });
                    continue;
                }
                Some(Err(error)) => {
                    entries.push(ManagedWorktree {
                        path,
                        run: run_name.clone(),
                        task: task_name,
                        repo_root: None,
                        projects: Vec::new(),
                        branch: None,
                        head: None,
                        dirty: true,
                        merged: false,
                        error: Some(format!("invalid task folder marker: {error}")),
                        task_folder: None,
                    });
                    continue;
                }
                None => {}
            }
            let repo_root = repo_root_of_worktree(&path);
            let (branch, head, dirty) = worktree_status(&path).unwrap_or((None, None, true));
            let target = repo_root.as_ref().and_then(|root| {
                targets
                    .entry(root.clone())
                    .or_insert_with(|| {
                        git_optional(root, &["branch", "--show-current"])
                            .filter(|target| !target.is_empty())
                    })
                    .clone()
            });
            let merged = match (&repo_root, &head, target.as_deref()) {
                (Some(root), Some(head), Some(target)) => Command::new("git")
                    .args(["merge-base", "--is-ancestor", head, target])
                    .current_dir(root)
                    .output()
                    .map(|output| output.status.success())
                    .unwrap_or(false),
                _ => false,
            };
            let error = if repo_root.is_none() || head.is_none() {
                Some("not a git worktree".to_string())
            } else {
                None
            };
            let projects = repo_root
                .as_ref()
                .map(|root| {
                    identities
                        .entry(root.clone())
                        .or_insert_with(|| {
                            project_identity_root(root)
                                .unwrap_or_else(|| root.clone())
                                .to_string_lossy()
                                .to_string()
                        })
                        .clone()
                })
                .into_iter()
                .collect();
            entries.push(ManagedWorktree {
                path,
                run: run_name.clone(),
                task: task_name,
                repo_root,
                projects,
                branch,
                head,
                dirty,
                merged,
                error,
                task_folder: None,
            });
        }
    }
    entries.sort_by(|left, right| (&left.run, &left.task).cmp(&(&right.run, &right.task)));
    Ok(entries)
}

pub fn run_matches(entry: &ManagedWorktree, filter: &str) -> bool {
    entry.run.starts_with(filter) || filter.starts_with(&entry.run)
}

/// Removes every managed worktree or task folder that passes the state rules.
/// A run filter narrows the list; the per-entry rules live in
/// `clean_managed_entry`.
pub fn clean_managed(
    home: &Path,
    run_filter: Option<&str>,
    force: bool,
    shipped_branches: &[String],
) -> Result<WorktreeCleanup> {
    clean_managed_with_hook(home, run_filter, force, shipped_branches, &|_| Ok(()))
}

/// Called after an entry passes every state check and before its files are
/// deleted. The alias keeps the public cleanup signatures readable.
pub type WorktreeBeforeRemove<'a> = &'a dyn Fn(&ManagedWorktree) -> Result<()>;

/// Like `clean_managed`, but calls `before_remove` after an entry passes every
/// state check and just before its files are deleted. A hook error keeps the
/// entry and records the reason, so a failed teardown never loses work.
pub fn clean_managed_with_hook(
    home: &Path,
    run_filter: Option<&str>,
    force: bool,
    shipped_branches: &[String],
    before_remove: WorktreeBeforeRemove<'_>,
) -> Result<WorktreeCleanup> {
    let mut cleanup = WorktreeCleanup {
        removed: Vec::new(),
        skipped: Vec::new(),
        warnings: Vec::new(),
    };
    for entry in list_managed(home)? {
        if let Some(filter) = run_filter {
            if !run_matches(&entry, filter) {
                continue;
            }
        }
        let one =
            clean_managed_entry_with_hook(&entry, force, shipped_branches, Some(before_remove));
        cleanup.removed.extend(one.removed);
        cleanup.skipped.extend(one.skipped);
        cleanup.warnings.extend(one.warnings);
    }
    Ok(cleanup)
}

/// Removes one managed worktree or task folder when its state allows it.
/// The caller supplies the shipped branches read from the store. The result
/// holds one removed or skipped row and any warnings.
pub fn clean_managed_entry(
    entry: &ManagedWorktree,
    force: bool,
    shipped_branches: &[String],
) -> WorktreeCleanup {
    clean_managed_entry_with_hook(entry, force, shipped_branches, None)
}

/// Runs the trusted teardown for one managed worktree before removal and
/// returns any audit warnings. A task folder, a missing repository root, or a
/// missing teardown section is a no-op. A failed teardown returns an error so
/// the caller keeps the checkout.
pub fn teardown_before_remove(
    store: &crate::store::BatonStore,
    home: &Path,
    actor: &str,
    entry: &ManagedWorktree,
) -> Result<Vec<String>> {
    if let Some(record) = &entry.task_folder {
        let mut warnings = Vec::new();
        for repository in &record.repositories {
            let root = Path::new(&repository.source);
            let checkout = Path::new(&repository.path);
            if !checkout.is_dir() {
                continue;
            }
            let Some(teardown) = crate::project_setup::trusted_teardown(store, root)? else {
                continue;
            };
            let shell = crate::shell::default_shell();
            let report = crate::project_setup::run_teardown(&shell, checkout, &teardown, |_| {});
            if let Some(warning) = crate::project_setup::write_teardown_audit(
                store,
                home,
                actor,
                root,
                &report,
                Some(checkout),
            ) {
                warnings.push(warning);
            }
            if report.status != "completed" {
                anyhow::bail!(
                    "task folder repository {}: {}",
                    repository.source,
                    teardown_failure_detail(&report)
                );
            }
        }
        return Ok(warnings);
    }
    let Some(root) = entry.repo_root.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(teardown) = crate::project_setup::trusted_teardown(store, root)? else {
        return Ok(Vec::new());
    };
    let shell = crate::shell::default_shell();
    let report = crate::project_setup::run_teardown(&shell, &entry.path, &teardown, |_| {});
    let warning = crate::project_setup::write_teardown_audit(
        store,
        home,
        actor,
        root,
        &report,
        Some(&entry.path),
    );
    if report.status != "completed" {
        anyhow::bail!("{}", teardown_failure_detail(&report));
    }
    Ok(warning.into_iter().collect())
}

fn teardown_failure_detail(report: &crate::project_setup::SetupReport) -> String {
    report
        .commands
        .iter()
        .find(|command| command.exit_code != Some(0))
        .map(|command| match command.exit_code {
            Some(code) => format!("command {} exited {code}", command.index + 1),
            None => format!("command {} did not exit", command.index + 1),
        })
        .unwrap_or_else(|| format!("status {}", report.status))
}

/// Like `clean_managed_entry`, but runs the trusted teardown first. Warnings
/// from the teardown audit are appended to the cleanup warnings.
pub fn clean_managed_entry_with_teardown(
    store: &crate::store::BatonStore,
    home: &Path,
    actor: &str,
    entry: &ManagedWorktree,
    force: bool,
    shipped_branches: &[String],
) -> WorktreeCleanup {
    let warnings = std::cell::RefCell::new(Vec::new());
    let before_remove = |entry: &ManagedWorktree| -> Result<()> {
        let mut found = teardown_before_remove(store, home, actor, entry)?;
        warnings.borrow_mut().append(&mut found);
        Ok(())
    };
    let mut cleanup =
        clean_managed_entry_with_hook(entry, force, shipped_branches, Some(&before_remove));
    cleanup.warnings.extend(warnings.into_inner());
    cleanup
}

const PAUSED_OPERATION_MARKERS: [(&str, &str); 8] = [
    ("rebase-merge", "rebase"),
    ("rebase-apply", "rebase"),
    ("MERGE_HEAD", "merge"),
    ("MERGE_AUTOSTASH", "autostash"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("sequencer", "sequencer"),
    ("BISECT_LOG", "bisect"),
];

const PAUSED_OPERATION_REFS: [(&str, &str); 2] = [
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum CleanupBlocker {
    Paused(Vec<&'static str>),
    IndexLocked,
}

impl CleanupBlocker {
    fn reason(&self) -> String {
        match self {
            Self::Paused(operations) if operations.len() == 1 => format!(
                "a paused {} is in progress; resolve or abort it before cleaning",
                operations[0]
            ),
            Self::Paused(operations) => format!(
                "paused Git operations are in progress ({}); resolve or abort them before cleaning",
                operations.join(", ")
            ),
            Self::IndexLocked => {
                "Git index is locked; wait for the other Git process to finish, or remove index.lock only after confirming it is stale, before cleaning"
                    .to_string()
            }
        }
    }
}

fn git_path(path: &Path, raw: &str) -> PathBuf {
    let file = PathBuf::from(raw.trim());
    if file.is_absolute() {
        file
    } else {
        path.join(file)
    }
}

fn git_paths(path: &Path, names: &[&str]) -> Result<Vec<PathBuf>> {
    let mut args = vec!["rev-parse", "--path-format=absolute"];
    for name in names {
        args.push("--git-path");
        args.push(name);
    }
    let output = Command::new("git")
        .args(&args)
        .current_dir(path)
        .output()
        .with_context(|| format!("cannot inspect Git paths in {}", path.display()))?;
    if !output.status.success() {
        anyhow::bail!(
            "cannot inspect Git paths in {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() != names.len() {
        anyhow::bail!(
            "cannot inspect Git paths in {}: expected {} paths, got {}",
            path.display(),
            names.len(),
            lines.len()
        );
    }
    Ok(lines.into_iter().map(|line| git_path(path, line)).collect())
}

fn git_ref_exists(path: &Path, name: &str) -> Result<bool> {
    let output = Command::new("git")
        .args(["show-ref", "--exists", name])
        .current_dir(path)
        .output()
        .with_context(|| format!("cannot inspect Git ref {name} in {}", path.display()))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(2) => Ok(false),
        _ => anyhow::bail!(
            "cannot inspect Git ref {name} in {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

struct PreservedDetachedHead {
    branch: String,
    head: String,
}

impl PreservedDetachedHead {
    fn warning(&self) -> String {
        format!(
            "preserved detached commit {} on branch {}",
            &self.head[..7.min(self.head.len())],
            self.branch
        )
    }
}

fn is_full_sha(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// A detached checkout has no branch to keep, so park commits that no other
/// ref holds on a new branch before removal. Run after teardown so a commit
/// the hook made is parked too. A failed save keeps the checkout.
fn preserve_detached_head(
    repo_root: &Path,
    worktree_path: &Path,
) -> Result<Option<PreservedDetachedHead>> {
    let head_ref = git(worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
        .with_context(|| format!("cannot read HEAD of {}", worktree_path.display()))?;
    if head_ref != "HEAD" {
        return Ok(None);
    }
    let head = git(worktree_path, &["rev-parse", "HEAD"])
        .with_context(|| format!("cannot read detached HEAD of {}", worktree_path.display()))?;
    if !is_full_sha(&head) {
        bail!(
            "detached HEAD at {} is not a commit: {head}",
            worktree_path.display()
        );
    }
    // `--all` includes every worktree's HEAD, so limit the walk to this
    // checkout while it still exists; an unreadable walk keeps the commit.
    let held = git_optional(
        repo_root,
        &[
            "rev-list",
            "--max-count=1",
            &head,
            "--not",
            "--single-worktree",
            "--all",
        ],
    );
    if held.as_deref() == Some("") {
        return Ok(None);
    }
    let folder = worktree_path
        .file_name()
        .map(|name| slugify(&name.to_string_lossy()))
        .unwrap_or_else(|| "workspace".to_string());
    let base = format!("detached-{folder}-{}", &head[..7]);
    let mut branch = None;
    for suffix in 1..=100 {
        let candidate = if suffix == 1 {
            base.clone()
        } else {
            format!("{base}-{suffix}")
        };
        if !git_ref_exists(repo_root, &format!("refs/heads/{candidate}"))? {
            branch = Some(candidate);
            break;
        }
    }
    let Some(branch) = branch else {
        bail!("no free branch name starting with {base}");
    };
    // An empty old value makes Git refuse to move a branch created since the name was picked.
    git(
        repo_root,
        &["update-ref", &format!("refs/heads/{branch}"), &head, ""],
    )
    .with_context(|| format!("cannot preserve detached commit {head} on branch {branch}"))?;
    Ok(Some(PreservedDetachedHead { branch, head }))
}

fn cleanup_blocker(path: &Path) -> Result<Option<CleanupBlocker>> {
    let mut names = vec!["index", "reftable"];
    names.extend(PAUSED_OPERATION_MARKERS.iter().map(|(marker, _)| *marker));
    let paths = git_paths(path, &names)?;
    let mut lock = paths[0].as_os_str().to_os_string();
    lock.push(".lock");
    if Path::new(&lock).exists() {
        return Ok(Some(CleanupBlocker::IndexLocked));
    }
    let reftable = &paths[1];
    let mut operations: Vec<&'static str> = Vec::new();
    if reftable.exists() {
        for (name, label) in PAUSED_OPERATION_REFS {
            if git_ref_exists(path, name)? && !operations.contains(&label) {
                operations.push(label);
            }
        }
    }
    for ((_, label), marker) in PAUSED_OPERATION_MARKERS.iter().zip(&paths[2..]) {
        if marker.exists() && !operations.contains(label) {
            operations.push(label);
        }
    }
    if operations.is_empty() {
        Ok(None)
    } else {
        Ok(Some(CleanupBlocker::Paused(operations)))
    }
}

fn paused_operation_skip(entry: &ManagedWorktree) -> Option<WorktreeSkip> {
    let paths: Vec<PathBuf> = match &entry.task_folder {
        Some(record) => record
            .repositories
            .iter()
            .map(|repository| PathBuf::from(&repository.path))
            .filter(|path| path.is_dir())
            .collect(),
        None => vec![entry.path.clone()],
    };
    for path in paths {
        match cleanup_blocker(&path) {
            Ok(Some(blocker)) => {
                return Some(WorktreeSkip {
                    path: path.clone(),
                    branch: entry.branch.clone(),
                    reason: blocker.reason(),
                })
            }
            Ok(None) => {}
            Err(error) => {
                return Some(WorktreeSkip {
                    path: path.clone(),
                    branch: entry.branch.clone(),
                    reason: format!("cannot prove there is no paused operation: {error:#}"),
                })
            }
        }
    }
    None
}

fn paused_submodule_skip(path: &Path, branch: &Option<String>) -> Option<WorktreeSkip> {
    match paused_submodule_operation(path) {
        Ok(Some(reason)) => Some(WorktreeSkip {
            path: path.to_path_buf(),
            branch: branch.clone(),
            reason,
        }),
        Err(error) => Some(WorktreeSkip {
            path: path.to_path_buf(),
            branch: branch.clone(),
            reason: format!("worktree cleanup refused: {error:#}"),
        }),
        Ok(None) => None,
    }
}

fn task_folder_paused_submodule_skip(entry: &ManagedWorktree) -> Option<WorktreeSkip> {
    let record = entry.task_folder.as_ref()?;
    for repository in &record.repositories {
        let path = Path::new(&repository.path);
        if !path.is_dir() {
            continue;
        }
        if let Some(skip) = paused_submodule_skip(path, &entry.branch) {
            return Some(skip);
        }
    }
    None
}

fn missing_project_folder(entry: &ManagedWorktree) -> Option<PathBuf> {
    if let Some(record) = &entry.task_folder {
        // A marker row for a checkout that was never created needs no source
        // folder to finish removing the task folder.
        return record
            .repositories
            .iter()
            .filter(|repository| Path::new(&repository.path).is_dir())
            .map(|repository| PathBuf::from(&repository.source))
            .find(|path| !path.is_dir());
    }
    entry
        .repo_root
        .as_ref()
        .filter(|root| !root.is_dir())
        .cloned()
}

pub fn clean_managed_entry_with_hook(
    entry: &ManagedWorktree,
    force: bool,
    shipped_branches: &[String],
    before_remove: Option<WorktreeBeforeRemove<'_>>,
) -> WorktreeCleanup {
    let mut cleanup = WorktreeCleanup {
        removed: Vec::new(),
        skipped: Vec::new(),
        warnings: Vec::new(),
    };
    if let Some(root) = missing_project_folder(entry) {
        cleanup.skipped.push(WorktreeSkip {
            path: entry.path.clone(),
            branch: entry.branch.clone(),
            reason: format!("project folder is missing: {}", root.display()),
        });
        return cleanup;
    }
    if let Some(record) = entry.task_folder.clone() {
        if let Some(error) = &entry.error {
            if !force {
                cleanup.skipped.push(WorktreeSkip {
                    path: entry.path.clone(),
                    branch: entry.branch.clone(),
                    reason: format!("task folder: {error}"),
                });
                return cleanup;
            }
        }
        if entry.dirty && !force {
            cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: "task folder has uncommitted changes".to_string(),
            });
            return cleanup;
        }
        if !entry.merged && !force {
            cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: "task folder branch is not merged".to_string(),
            });
            return cleanup;
        }
        if let Some(skip) = paused_operation_skip(entry) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
        if let Some(skip) = task_folder_paused_submodule_skip(entry) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
        if !run_before_remove(&mut cleanup, entry, before_remove) {
            return cleanup;
        }
        if let Some(skip) = paused_operation_skip(entry) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
        if let Some(skip) = task_folder_paused_submodule_skip(entry) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
        match remove_task_folder(&entry.path, &record, force) {
            Ok(removal) => {
                cleanup.warnings.extend(removal.warnings);
                cleanup.removed.push(entry.clone());
            }
            Err(failure) => {
                cleanup.warnings.extend(failure.warnings);
                if !failure.removed.is_empty() {
                    cleanup.warnings.push(format!(
                        "task folder cleanup removed {} before failing",
                        failure.removed.join(", ")
                    ));
                }
                cleanup.skipped.push(WorktreeSkip {
                    path: entry.path.clone(),
                    branch: entry.branch.clone(),
                    reason: format!("task folder removal failed: {:#}", failure.error),
                });
            }
        }
        return cleanup;
    }
    if let Some(error) = &entry.error {
        if !force {
            cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: format!("not a valid worktree: {error}"),
            });
            return cleanup;
        }
        if let Some(skip) = paused_operation_skip(entry) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
        if !run_before_remove(&mut cleanup, entry, before_remove) {
            return cleanup;
        }
        if let Some(skip) = paused_operation_skip(entry) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
        match std::fs::remove_dir_all(&entry.path) {
            Ok(()) => {
                if let Some(root) = &entry.repo_root {
                    let _ = git(root, &["worktree", "prune"]);
                }
                cleanup.removed.push(entry.clone());
            }
            Err(remove_error) => cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: format!("cannot remove directory: {remove_error}"),
            }),
        }
        return cleanup;
    }
    if let Some(skip) = paused_operation_skip(entry) {
        cleanup.skipped.push(skip);
        return cleanup;
    }
    if entry.dirty && !force {
        cleanup.skipped.push(WorktreeSkip {
            path: entry.path.clone(),
            branch: entry.branch.clone(),
            reason: "dirty".to_string(),
        });
        return cleanup;
    }
    let shipped = entry
        .branch
        .as_ref()
        .map(|branch| shipped_branches.iter().any(|shipped| shipped == branch))
        .unwrap_or(false);
    let detached = entry.branch.is_none() && entry.head.is_some();
    if !entry.merged && !shipped && !force && !detached {
        cleanup.skipped.push(WorktreeSkip {
            path: entry.path.clone(),
            branch: entry.branch.clone(),
            reason: "branch is not merged and has no opened PR".to_string(),
        });
        return cleanup;
    }
    let Some(repo_root) = entry.repo_root.clone() else {
        cleanup.skipped.push(WorktreeSkip {
            path: entry.path.clone(),
            branch: entry.branch.clone(),
            reason: "no repository root".to_string(),
        });
        return cleanup;
    };
    if force {
        if let Some(skip) = paused_submodule_skip(&entry.path, &entry.branch) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
    }
    let mut submodules_need_force = false;
    if !force {
        match submodule_removal_preflight(&entry.path) {
            Ok(needs_force) => submodules_need_force = needs_force,
            Err(error) => {
                cleanup.skipped.push(WorktreeSkip {
                    path: entry.path.clone(),
                    branch: entry.branch.clone(),
                    reason: format!("worktree cleanup refused: {error:#}"),
                });
                return cleanup;
            }
        }
    }
    if !run_before_remove(&mut cleanup, entry, before_remove) {
        return cleanup;
    }
    if let Some(skip) = paused_operation_skip(entry) {
        cleanup.skipped.push(skip);
        return cleanup;
    }
    if force || !submodules_need_force {
        if let Some(skip) = paused_submodule_skip(&entry.path, &entry.branch) {
            cleanup.skipped.push(skip);
            return cleanup;
        }
    }
    if !force && submodules_need_force {
        if let Err(error) = submodule_removal_preflight(&entry.path) {
            cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: format!("worktree cleanup refused: {error:#}"),
            });
            return cleanup;
        }
    }
    if !force && !submodules_need_force {
        match hidden_tracked_edits(&entry.path, HiddenEditMode::Cleanup) {
            Ok(scan) if scan.paths.is_empty() && scan.complete => {}
            Ok(_) => {
                cleanup.skipped.push(WorktreeSkip {
                    path: entry.path.clone(),
                    branch: entry.branch.clone(),
                    reason: "worktree cleanup refused: worktree has tracked edits hidden from git status".to_string(),
                });
                return cleanup;
            }
            Err(error) => {
                cleanup.skipped.push(WorktreeSkip {
                    path: entry.path.clone(),
                    branch: entry.branch.clone(),
                    reason: format!("worktree cleanup refused: {error:#}"),
                });
                return cleanup;
            }
        }
    }
    let preserved = match preserve_detached_head(&repo_root, &entry.path) {
        Ok(preserved) => preserved,
        Err(error) => {
            cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: format!("worktree cleanup refused: {error:#}"),
            });
            return cleanup;
        }
    };
    let path_text = entry.path.to_string_lossy().to_string();
    let args = if force || submodules_need_force {
        vec!["worktree", "remove", "--force", "--", &path_text]
    } else {
        unforced_worktree_remove_args(&path_text)
    };
    if let Err(error) = git(&repo_root, &args) {
        cleanup.skipped.push(WorktreeSkip {
            path: entry.path.clone(),
            branch: entry.branch.clone(),
            reason: format!("git worktree remove failed: {error}"),
        });
        return cleanup;
    }
    if let Some(preserved) = preserved {
        cleanup.warnings.push(preserved.warning());
    }
    if let Some(branch) = &entry.branch {
        let flag = if force || !entry.merged { "-D" } else { "-d" };
        if let Err(error) = git(&repo_root, &["branch", flag, branch]) {
            cleanup.warnings.push(format!(
                "removed {} but could not delete branch {branch}: {error}",
                entry.path.display()
            ));
        }
    }
    cleanup.removed.push(entry.clone());
    cleanup
}

fn submodule_status_listing(worktree: &Path) -> Result<String> {
    // The status marker is a leading space for an initialized checkout, so
    // this call must not go through the trimming helper.
    Ok(String::from_utf8_lossy(&git_raw(
        worktree,
        &["submodule", "status", "--recursive"],
        &[],
        None,
    )?)
    .to_string())
}

fn paused_submodule_operation_in(worktree: &Path, listing: &str) -> Result<Option<String>> {
    for line in listing.lines() {
        if line.starts_with('-') {
            continue;
        }
        let relative = submodule_status_path(line)
            .with_context(|| format!("cannot parse submodule status: {line}"))?;
        let checkout = worktree.join(relative);
        if !checkout.join(".git").exists() {
            continue;
        }
        if let Some(blocker) = cleanup_blocker(&checkout)
            .with_context(|| format!("cannot inspect submodule {relative}"))?
        {
            return Ok(Some(format!(
                "submodule {relative} has {}",
                blocker.reason()
            )));
        }
    }
    Ok(None)
}

fn paused_submodule_operation(worktree: &Path) -> Result<Option<String>> {
    let listing = submodule_status_listing(worktree)?;
    paused_submodule_operation_in(worktree, &listing)
}

/// Git refuses to remove a worktree that contains an initialized submodule
/// unless it is forced. Inspect that work first so the force cannot discard it.
fn submodule_removal_preflight(worktree: &Path) -> Result<bool> {
    let listing = submodule_status_listing(worktree)?;
    if let Some(reason) = paused_submodule_operation_in(worktree, &listing)? {
        bail!("{reason}");
    }
    let parent_status = with_full_stat_config(&[
        "status",
        "--porcelain",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ]);
    let parent_changes = git(worktree, &parent_status)?;
    if !parent_changes.is_empty() {
        bail!("worktree has uncommitted or untracked changes");
    }
    let parent_hidden = hidden_tracked_edits(worktree, HiddenEditMode::Cleanup)
        .context("cannot verify hidden tracked edits in the worktree")?;
    if !parent_hidden.paths.is_empty() {
        bail!("worktree has tracked edits hidden from git status");
    }
    if !parent_hidden.complete {
        bail!("cannot verify hidden tracked edits in the worktree");
    }
    if listing.is_empty() {
        return Ok(false);
    }
    for line in listing.lines() {
        let relative = submodule_status_path(line)
            .with_context(|| format!("cannot parse submodule status: {line}"))?;
        let checkout = worktree.join(relative);
        if let Ok(metadata) = std::fs::symlink_metadata(&checkout) {
            if metadata.file_type().is_symlink() {
                bail!("submodule {relative} is a symbolic link");
            }
        }
        if line.starts_with('-') {
            if checkout.exists() {
                let mut entries = std::fs::read_dir(&checkout)
                    .with_context(|| format!("cannot read submodule {relative}"))?;
                if entries.next().is_some() {
                    bail!("uninitialized submodule {relative} is not empty");
                }
            }
            continue;
        }
        if !checkout.join(".git").exists() {
            bail!("submodule {relative} has no readable checkout");
        }
        let submodule_status = with_full_stat_config(&[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ]);
        let changes = git(&checkout, &submodule_status)
            .with_context(|| format!("cannot inspect submodule {relative}"))?;
        if !changes.is_empty() {
            bail!("submodule {relative} has uncommitted or untracked changes");
        }
        let submodule_hidden = hidden_tracked_edits(&checkout, HiddenEditMode::RequireComplete)
            .with_context(|| {
                format!("cannot verify hidden tracked edits in submodule {relative}")
            })?;
        if !submodule_hidden.paths.is_empty() {
            bail!("submodule {relative} has tracked edits hidden from git status");
        }
        if !submodule_hidden.complete {
            bail!("cannot verify hidden tracked edits in submodule {relative}");
        }
        let unpushed = git(
            &checkout,
            &["rev-list", "--count", "--all", "HEAD", "--not", "--remotes"],
        )
        .with_context(|| format!("cannot count unpushed commits in submodule {relative}"))?;
        let unpushed: u64 = unpushed.parse().with_context(|| {
            format!("invalid commit count for submodule {relative}: {unpushed}")
        })?;
        if unpushed > 0 {
            bail!("submodule {relative} has {unpushed} unpushed commit(s)");
        }
    }
    Ok(true)
}

fn strip_submodule_describe(rest: &str) -> Option<&str> {
    if !rest.ends_with(')') {
        return None;
    }
    let mut depth = 0usize;
    for (index, ch) in rest.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    if index > 0 && rest.as_bytes()[index - 1] == b' ' {
                        return Some(&rest[..index - 1]);
                    }
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn submodule_status_path(line: &str) -> Option<&str> {
    let prefix = line.chars().next()?;
    if !matches!(prefix, ' ' | '+' | '-' | 'U') {
        return None;
    }
    let rest = &line[prefix.len_utf8()..];
    let (_, rest) = rest.split_once(' ')?;
    if prefix == '-' {
        return Some(rest);
    }
    Some(strip_submodule_describe(rest).unwrap_or(rest))
}

fn run_before_remove(
    cleanup: &mut WorktreeCleanup,
    entry: &ManagedWorktree,
    before_remove: Option<WorktreeBeforeRemove<'_>>,
) -> bool {
    let Some(hook) = before_remove else {
        return true;
    };
    match hook(entry) {
        Ok(()) => true,
        Err(error) => {
            cleanup.skipped.push(WorktreeSkip {
                path: entry.path.clone(),
                branch: entry.branch.clone(),
                reason: format!("teardown failed: {error:#}"),
            });
            false
        }
    }
}

/// Removes the worktree directory and its branch. The caller should keep the
/// branch if it may contain work the user still wants; this helper is for
/// explicit cleanup and test teardown.
pub fn remove(worktree: &WorktreeInfo) -> Result<()> {
    let path = worktree.path.to_string_lossy().to_string();
    git(
        &worktree.repo_root,
        &["worktree", "remove", "--force", &path],
    )?;
    let _ = git(&worktree.repo_root, &["branch", "-D", &worktree.branch]);
    Ok(())
}

pub const TASK_FOLDER_MARKER: &str = ".baton-task-folder.json";
const TASK_FOLDER_SCHEMA_VERSION: u32 = 1;
const TASK_FOLDER_CREATING: &str = "creating";
const TASK_FOLDER_READY: &str = "ready";

/// One checkout in a task folder. `source` is the repository the checkout was
/// made from, `path` is the checkout inside the task folder, and `baseRef` is
/// the commit every checkout in one create started from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFolderRepository {
    pub source: String,
    pub path: String,
    pub base_ref: String,
}

/// A repository named for a task folder that Git could not read while
/// planning. The plan and the durable marker keep it so the person sees what
/// was left out and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFolderSkippedRepository {
    pub source: String,
    pub reason: String,
}

/// The durable marker inside a task folder. `state` is `creating` until every
/// checkout exists, then `ready`. A creating marker is repaired by removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFolderRecord {
    pub schema_version: u32,
    pub state: String,
    pub title: String,
    pub path: String,
    pub branch: String,
    pub repositories: Vec<TaskFolderRepository>,
    /// Repositories named for this folder that Git could not read at plan time.
    #[serde(default)]
    pub skipped: Vec<TaskFolderSkippedRepository>,
}

/// What a task folder will hold, decided before anything is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFolderPlan {
    pub title: String,
    pub path: PathBuf,
    pub branch: String,
    pub repositories: Vec<TaskFolderRepository>,
    /// Repositories left out because Git could not read them while planning.
    pub skipped: Vec<TaskFolderSkippedRepository>,
}

/// Names every repository a task folder left out at plan time and why, or
/// None when every repository named for it got a checkout.
pub fn skipped_repositories_detail(skipped: &[TaskFolderSkippedRepository]) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    let counted = if skipped.len() == 1 {
        "1 repository".to_string()
    } else {
        format!("{} repositories", skipped.len())
    };
    Some(format!(
        "left out {counted}: {}",
        skipped
            .iter()
            .map(|repository| format!("{} ({})", repository.source, repository.reason))
            .collect::<Vec<_>>()
            .join("; ")
    ))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskFolderRemoval {
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub struct TaskFolderRemovalFailure {
    pub error: anyhow::Error,
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
}

impl TaskFolderRemovalFailure {
    fn new(error: anyhow::Error, removal: TaskFolderRemoval) -> Self {
        Self {
            error,
            removed: removal.removed,
            warnings: removal.warnings,
        }
    }
}

impl std::fmt::Display for TaskFolderRemovalFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for TaskFolderRemovalFailure {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskFolderRestore {
    /// Checkouts this call created, in the order the marker lists them.
    pub restored: Vec<String>,
    /// Checkouts that already existed on the task branch.
    pub existing: Vec<String>,
}

/// The subset of a task folder record whose checkouts this restore created, so a
/// repaired folder runs only the repository setups it lost.
pub fn record_with_restored(record: &TaskFolderRecord, restored: &[String]) -> TaskFolderRecord {
    let mut subset = record.clone();
    subset
        .repositories
        .retain(|repository| restored.contains(&repository.path));
    subset
}

fn checkout_name(source: &Path, used: &mut BTreeSet<String>) -> String {
    let base = source
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "repository".to_string());
    let base = slugify(&base);
    let mut candidate = base.clone();
    let mut suffix = 2;
    while !used.insert(candidate.clone()) {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    candidate
}

/// Validates every repository and the branch before a task folder is created.
/// A repository Git cannot read is left out of the plan and named with its
/// reason; the plan refuses when no repository is readable. A duplicate root,
/// a dirty checkout, or a branch that already exists refuses the whole plan,
/// so a create never needs to guess.
pub fn plan_task_folder(
    home: &Path,
    run_id: &str,
    title: &str,
    repos: &[PathBuf],
    branch: Option<&str>,
) -> Result<TaskFolderPlan> {
    if repos.is_empty() {
        bail!("a task folder needs at least one --repo");
    }
    let short = run_id.chars().take(8).collect::<String>();
    let slug = slugify(title);
    let folder = home.join("worktrees").join(&short).join(&slug);
    if folder.exists() {
        bail!("task folder already exists: {}", folder.display());
    }
    let branch = match branch {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() || name.starts_with('-') {
                bail!("--branch must be a non-empty branch name");
            }
            name.to_string()
        }
        None => format!("baton/{short}/{slug}"),
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut used = BTreeSet::new();
    let mut records = Vec::new();
    let mut skipped: Vec<TaskFolderSkippedRepository> = Vec::new();
    for repo in repos {
        let root = match repo_root(repo) {
            Ok(root) => root,
            Err(error) => {
                skipped.push(TaskFolderSkippedRepository {
                    source: repo.display().to_string(),
                    reason: format!("{error:#}"),
                });
                continue;
            }
        };
        if roots.contains(&root) {
            bail!("repository listed twice: {}", root.display());
        }
        git(&root, &["check-ref-format", "--branch", &branch])
            .with_context(|| format!("invalid branch {branch:?}"))?;
        if git(
            &root,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .is_ok()
        {
            bail!("branch {branch} already exists in {}", root.display());
        }
        if is_dirty(&root)? {
            bail!(
                "repository has uncommitted changes: {}; commit or stash before creating a task folder",
                root.display()
            );
        }
        let base_ref = git(&root, &["rev-parse", "HEAD"])?;
        let name = checkout_name(&root, &mut used);
        let path = folder.join(&name);
        records.push(TaskFolderRepository {
            source: root.display().to_string(),
            path: path.display().to_string(),
            base_ref,
        });
        roots.push(root);
    }
    if records.is_empty() {
        bail!(
            "a task folder needs at least one readable repository: {}",
            skipped
                .iter()
                .map(|repository| format!("{} ({})", repository.source, repository.reason))
                .collect::<Vec<_>>()
                .join("; ")
        );
    }
    Ok(TaskFolderPlan {
        title: title.to_string(),
        path: folder,
        branch,
        repositories: records,
        skipped,
    })
}

fn write_task_folder_marker(folder: &Path, record: &TaskFolderRecord) -> Result<()> {
    let path = folder.join(TASK_FOLDER_MARKER);
    let temp = folder.join(format!(".{TASK_FOLDER_MARKER}.{}.tmp", std::process::id()));
    let contents = format!("{}\n", serde_json::to_string_pretty(record)?);
    let result = (|| -> Result<()> {
        std::fs::write(&temp, contents)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        std::fs::rename(&temp, &path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Reads a task-folder marker. None means this is an ordinary directory, not a
/// task folder; Some(Err) is a marker that cannot be trusted.
pub fn read_task_folder(folder: &Path) -> Option<Result<TaskFolderRecord>> {
    let path = folder.join(TASK_FOLDER_MARKER);
    if !path.is_file() {
        return None;
    }
    Some((|| -> Result<TaskFolderRecord> {
        let contents = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let record: TaskFolderRecord = serde_json::from_str(&contents)
            .with_context(|| format!("{} is not a valid task folder marker", path.display()))?;
        if record.schema_version != TASK_FOLDER_SCHEMA_VERSION {
            bail!(
                "task folder schema {} is not supported",
                record.schema_version
            );
        }
        Ok(record)
    })())
}

struct ClaimedCheckout {
    index: usize,
    branch_existed: bool,
}

fn rollback_note(failures: &[String]) -> String {
    if failures.is_empty() {
        String::new()
    } else {
        format!("; rollback incomplete: {}", failures.join("; "))
    }
}

fn git_bounded(cwd: &Path, args: &[&str], label: &str) -> Result<()> {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    let output = run_command_with_timeout(command, label, TASK_FOLDER_REMOVE_TIMEOUT)?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn rollback_task_folder(
    folder: &Path,
    record: &TaskFolderRecord,
    claimed: &[ClaimedCheckout],
) -> Vec<String> {
    let mut failures = Vec::new();
    for checkout in claimed.iter().rev() {
        let repo = &record.repositories[checkout.index];
        let source = Path::new(&repo.source);
        let path = Path::new(&repo.path);
        if path.exists() {
            if let Err(error) = git_bounded(
                source,
                &["worktree", "remove", "--force", &repo.path],
                "git worktree remove",
            ) {
                failures.push(format!("cannot remove {}: {error}", repo.path));
            }
        }
        // Only a branch this call made is the rollback's to delete. A branch
        // another process created between the plan and this checkout stays.
        if checkout.branch_existed {
            continue;
        }
        if git(
            source,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", record.branch),
            ],
        )
        .is_ok()
        {
            if let Err(error) =
                git_bounded(source, &["branch", "-D", &record.branch], "git branch -D")
            {
                failures.push(format!(
                    "cannot delete branch {} in {}: {error}",
                    record.branch, repo.source
                ));
            }
        }
    }
    if failures.is_empty() {
        let _ = std::fs::remove_file(folder.join(TASK_FOLDER_MARKER));
        if let Err(error) = std::fs::remove_dir_all(folder) {
            if error.kind() != std::io::ErrorKind::NotFound {
                failures.push(format!(
                    "cannot remove task folder {}: {error}",
                    folder.display()
                ));
            }
        } else if let Some(parent) = folder.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    failures
}

/// Creates one worktree per repository on one branch. A failure removes every
/// checkout and branch this call created, then the marker and folder. If that
/// rollback also fails, the marker stays so `worktrees --clean --force` can
/// finish the job.
pub fn create_task_folder(plan: TaskFolderPlan) -> Result<TaskFolderRecord> {
    create_task_folder_cancel(plan, None)
}

/// Creates one worktree per repository on one branch while watching `cancel`.
/// A cancel kills the running Git command and its children, including a
/// submodule clone, then rolls back every checkout this call claimed: the
/// completed ones and the one whose clone was interrupted mid-write.
pub fn create_task_folder_cancel(
    plan: TaskFolderPlan,
    cancel: Option<&AtomicBool>,
) -> Result<TaskFolderRecord> {
    std::fs::create_dir_all(&plan.path)
        .with_context(|| format!("cannot create task folder {}", plan.path.display()))?;
    let mut record = TaskFolderRecord {
        schema_version: TASK_FOLDER_SCHEMA_VERSION,
        state: TASK_FOLDER_CREATING.to_string(),
        title: plan.title,
        path: plan.path.display().to_string(),
        branch: plan.branch,
        repositories: plan.repositories,
        skipped: plan.skipped,
    };
    if let Err(error) = write_task_folder_marker(&plan.path, &record) {
        let _ = std::fs::remove_dir_all(&plan.path);
        return Err(error);
    }
    let mut claimed: Vec<ClaimedCheckout> = Vec::new();
    for index in 0..record.repositories.len() {
        let repo = &record.repositories[index];
        let source = Path::new(&repo.source);
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            let failures = rollback_task_folder(&plan.path, &record, &claimed);
            bail!(
                "task folder creation cancelled before {}{}",
                repo.source,
                rollback_note(&failures)
            );
        }
        let create_lock = worktree_create_lock(source);
        let _create_guard = create_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let branch_existed = git(
            source,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", record.branch),
            ],
        )
        .is_ok();
        let outcome = (|| -> Result<()> {
            let mut command = Command::new("git");
            command
                .args([
                    "worktree",
                    "add",
                    "-b",
                    &record.branch,
                    &repo.path,
                    &repo.base_ref,
                ])
                .current_dir(source)
                .stdin(Stdio::null())
                .env("GIT_TERMINAL_PROMPT", "0");
            let output = run_command_with_timeout_cancel(
                command,
                "git worktree add",
                TASK_FOLDER_ADD_TIMEOUT,
                cancel,
            )?;
            if !output.status.success() {
                bail!(
                    "git worktree add failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            Ok(())
        })();
        // Claim the checkout before checking the outcome. A killed clone
        // leaves a registered worktree and a branch behind, and both belong
        // to the rollback even though Git never returned success.
        claimed.push(ClaimedCheckout {
            index,
            branch_existed,
        });
        if let Err(error) = outcome {
            let failures = rollback_task_folder(&plan.path, &record, &claimed);
            let note = rollback_note(&failures);
            if cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
                bail!("task folder creation cancelled at {}{note}", repo.source);
            }
            bail!("cannot create worktree for {}: {error}{note}", repo.source);
        }
    }
    record.state = TASK_FOLDER_READY.to_string();
    if let Err(error) = write_task_folder_marker(&plan.path, &record) {
        let failures = rollback_task_folder(&plan.path, &record, &claimed);
        bail!(
            "cannot record the task folder: {error}{}",
            rollback_note(&failures)
        );
    }
    Ok(record)
}

/// Recreates checkouts that are missing from an existing ready task folder.
/// Only the paths this call creates are removed on failure; an existing
/// directory that is not on the task branch is refused, never overwritten.
pub fn restore_task_folder(folder: &Path) -> Result<TaskFolderRestore> {
    let folder = folder
        .canonicalize()
        .with_context(|| format!("task folder not found: {}", folder.display()))?;
    let record = match read_task_folder(&folder) {
        None => bail!("not a task folder: {}", folder.display()),
        Some(Err(error)) => return Err(error),
        Some(Ok(record)) => record,
    };
    if record.state != TASK_FOLDER_READY {
        bail!(
            "task folder is {}; use worktrees --clean to remove it",
            record.state
        );
    }
    let recorded_path = Path::new(&record.path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&record.path));
    if recorded_path != folder {
        bail!("task folder moved; restore it from {}", record.path);
    }
    let mut outcome = TaskFolderRestore::default();
    let mut created: Vec<TaskFolderRepository> = Vec::new();
    for repository in &record.repositories {
        let path = Path::new(&repository.path);
        let inside = path
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .is_some_and(|parent| parent == folder);
        if !inside {
            bail!(
                "checkout path is outside the task folder: {}",
                repository.path
            );
        }
        if path.exists() {
            let branch = git(path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
            if branch != record.branch {
                bail!(
                    "checkout {} is on {branch:?}, not {:?}; refusing to overwrite",
                    repository.path,
                    record.branch
                );
            }
            outcome.existing.push(repository.path.clone());
            continue;
        }
        let source = repo_root(Path::new(&repository.source))
            .with_context(|| format!("source repository {}", repository.source))?;
        if git(
            &source,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", record.branch),
            ],
        )
        .is_err()
        {
            let failures = rollback_restored(&created);
            let note = if failures.is_empty() {
                String::new()
            } else {
                format!("; rollback incomplete: {}", failures.join("; "))
            };
            bail!(
                "branch {} is missing in {}{note}",
                record.branch,
                repository.source
            );
        }
        let create_lock = worktree_create_lock(&source);
        let _create_guard = create_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match git(
            &source,
            &["worktree", "add", &repository.path, &record.branch],
        ) {
            Ok(_) => {
                created.push(repository.clone());
                outcome.restored.push(repository.path.clone());
            }
            Err(error) => {
                let failures = rollback_restored(&created);
                let note = if failures.is_empty() {
                    String::new()
                } else {
                    format!("; rollback incomplete: {}", failures.join("; "))
                };
                bail!(
                    "cannot restore worktree for {}: {error}{note}",
                    repository.source
                );
            }
        }
    }
    Ok(outcome)
}

fn rollback_restored(created: &[TaskFolderRepository]) -> Vec<String> {
    let mut failures = Vec::new();
    for repository in created {
        if let Err(error) = git(
            Path::new(&repository.source),
            &["worktree", "remove", "--force", &repository.path],
        ) {
            failures.push(format!("{}: {error}", repository.path));
        }
    }
    failures
}

/// Renames the task branch in every checkout of a ready task folder and then
/// records the new name in the marker. Every repository is checked before any
/// rename, and a late failure renames the earlier checkouts back.
pub fn rename_task_folder_branch(folder: &Path, branch: &str) -> Result<TaskFolderRecord> {
    let folder = folder
        .canonicalize()
        .with_context(|| format!("task folder not found: {}", folder.display()))?;
    let mut record = match read_task_folder(&folder) {
        None => bail!("not a task folder: {}", folder.display()),
        Some(Err(error)) => return Err(error),
        Some(Ok(record)) => record,
    };
    if record.state != TASK_FOLDER_READY {
        bail!(
            "task folder is {}; use worktrees --clean to remove it",
            record.state
        );
    }
    let recorded_path = Path::new(&record.path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&record.path));
    if recorded_path != folder {
        bail!("task folder moved; rename it from {}", record.path);
    }
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        bail!("new branch must be a non-empty branch name");
    }
    if branch == record.branch {
        bail!("task folder is already on {branch}");
    }
    let first_source = record
        .repositories
        .first()
        .map(|repository| Path::new(&repository.source))
        .context("a task folder needs at least one repository")?;
    git(first_source, &["check-ref-format", "--branch", branch])
        .with_context(|| format!("invalid branch {branch:?}"))?;
    for repository in &record.repositories {
        let source = repo_root(Path::new(&repository.source))
            .with_context(|| format!("source repository {}", repository.source))?;
        let path = Path::new(&repository.path);
        if !path.is_dir() {
            bail!(
                "checkout {} is missing; run worktrees --restore before renaming",
                repository.path
            );
        }
        let current = git(path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        if current != record.branch {
            bail!(
                "checkout {} is on {current:?}, not {:?}; refusing to rename",
                repository.path,
                record.branch
            );
        }
        if git(
            &source,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .is_ok()
        {
            bail!("branch {branch} already exists in {}", repository.source);
        }
    }
    let old_branch = record.branch.clone();
    let mut renamed: Vec<TaskFolderRepository> = Vec::new();
    for repository in &record.repositories {
        match git(Path::new(&repository.path), &["branch", "-m", branch]) {
            Ok(_) => renamed.push(repository.clone()),
            Err(error) => {
                let failures = rollback_renamed(&old_branch, &renamed);
                let note = if failures.is_empty() {
                    String::new()
                } else {
                    format!("; rollback incomplete: {}", failures.join("; "))
                };
                bail!(
                    "cannot rename the branch in {}: {error}{note}",
                    repository.path
                );
            }
        }
    }
    record.branch = branch.to_string();
    if let Err(error) = write_task_folder_marker(&folder, &record) {
        let failures = rollback_renamed(&old_branch, &renamed);
        let note = if failures.is_empty() {
            String::new()
        } else {
            format!("; rollback incomplete: {}", failures.join("; "))
        };
        bail!("cannot record the renamed branch: {error}{note}");
    }
    Ok(record)
}

fn rollback_renamed(old_branch: &str, renamed: &[TaskFolderRepository]) -> Vec<String> {
    let mut failures = Vec::new();
    for repository in renamed {
        if let Err(error) = git(Path::new(&repository.path), &["branch", "-m", old_branch]) {
            failures.push(format!("{}: {error}", repository.path));
        }
    }
    failures
}

/// Dirty and merged status for the whole task folder. A missing checkout, an
/// unfinished marker, or a branch that is not an ancestor of its source's
/// current branch makes the folder ineligible for an unforced clean.
fn task_folder_status(
    record: &TaskFolderRecord,
    targets: &mut HashMap<PathBuf, Option<String>>,
) -> (bool, bool, Option<String>) {
    if record.state != TASK_FOLDER_READY {
        return (
            true,
            false,
            Some(format!("task folder is still {}", record.state)),
        );
    }
    let mut dirty = false;
    let mut merged = true;
    let mut error = None;
    for repo in &record.repositories {
        let path = Path::new(&repo.path);
        if !path.is_dir() {
            dirty = true;
            merged = false;
            error = Some(format!("missing checkout {}", repo.path));
            continue;
        }
        if worktree_status(path)
            .map(|(_, _, dirty)| dirty)
            .unwrap_or(true)
        {
            dirty = true;
        }
        let source = Path::new(&repo.source);
        let target = targets
            .entry(source.to_path_buf())
            .or_insert_with(|| {
                git_optional(source, &["branch", "--show-current"])
                    .filter(|branch| !branch.is_empty())
            })
            .clone();
        let is_merged = match target {
            Some(target) => Command::new("git")
                .args([
                    "merge-base",
                    "--is-ancestor",
                    &format!("refs/heads/{}", record.branch),
                    &target,
                ])
                .current_dir(source)
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false),
            None => false,
        };
        if !is_merged {
            merged = false;
        }
    }
    (dirty, merged, error)
}

/// Removes every checkout and branch, then the folder. The folder comes from
/// the managed scan, never from the marker. Each checkout must be a direct
/// child of that folder and a worktree of the source and branch the marker
/// names, so a hand-edited marker cannot delete another directory or branch.
/// Every checkout is preflighted before the first removal, so one refusal
/// cannot leave a task folder partially removed.
pub fn remove_task_folder(
    folder: &Path,
    record: &TaskFolderRecord,
    force: bool,
) -> std::result::Result<TaskFolderRemoval, TaskFolderRemovalFailure> {
    let plan = plan_task_folder_removal(folder, record, force)
        .map_err(|error| TaskFolderRemovalFailure::new(error, TaskFolderRemoval::default()))?;
    let mut removal = TaskFolderRemoval {
        removed: Vec::new(),
        warnings: plan.missing,
    };
    for checkout in &plan.checkouts {
        let repo = &checkout.repository;
        let source = Path::new(&repo.source);
        let args = if checkout.force {
            vec!["worktree", "remove", "--force", "--", &repo.path]
        } else {
            unforced_worktree_remove_args(&repo.path)
        };
        if let Err(error) = git(source, &args) {
            return Err(TaskFolderRemovalFailure::new(
                anyhow::anyhow!("cannot remove {}: {error}", repo.path),
                removal,
            ));
        }
        removal.removed.push(repo.path.clone());
    }
    if let Err(error) = std::fs::remove_dir_all(folder)
        .with_context(|| format!("cannot remove task folder {}", folder.display()))
    {
        return Err(TaskFolderRemovalFailure::new(error, removal));
    }
    if let Some(parent) = folder.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    for checkout in &plan.checkouts {
        let repo = &checkout.repository;
        let source = Path::new(&repo.source);
        let flag = if force { "-D" } else { "-d" };
        if let Err(error) = git(source, &["branch", flag, &record.branch]) {
            removal.warnings.push(format!(
                "removed {} but could not delete branch {} in {}: {error}",
                repo.path, record.branch, repo.source
            ));
        }
    }
    Ok(removal)
}

struct TaskFolderCheckoutRemoval {
    repository: TaskFolderRepository,
    force: bool,
}

struct TaskFolderRemovalPlan {
    checkouts: Vec<TaskFolderCheckoutRemoval>,
    missing: Vec<String>,
}

fn plan_task_folder_removal(
    folder: &Path,
    record: &TaskFolderRecord,
    force: bool,
) -> Result<TaskFolderRemovalPlan> {
    let folder_canonical = folder
        .canonicalize()
        .with_context(|| format!("cannot resolve task folder {}", folder.display()))?;
    let mut checkouts = Vec::new();
    let mut missing = Vec::new();
    for repo in &record.repositories {
        let checkout = Path::new(&repo.path);
        if !checkout.exists() {
            missing.push(format!(
                "checkout {} is missing; its branch is left in {}",
                repo.path, repo.source
            ));
            continue;
        }
        let checkout_canonical = checkout
            .canonicalize()
            .with_context(|| format!("cannot resolve checkout {}", repo.path))?;
        if checkout_canonical.parent() != Some(folder_canonical.as_path()) {
            bail!(
                "task folder marker names checkout {} outside {}",
                repo.path,
                folder.display()
            );
        }
        let source = Path::new(&repo.source);
        let source_canonical = source
            .canonicalize()
            .with_context(|| format!("cannot resolve source repository {}", repo.source))?;
        let actual_source = repo_root_of_worktree(checkout)
            .ok_or_else(|| anyhow::anyhow!("{} is not a git worktree", repo.path))?;
        if actual_source.canonicalize().ok().as_deref() != Some(source_canonical.as_path()) {
            bail!(
                "checkout {} is not a worktree of {}",
                repo.path,
                repo.source
            );
        }
        let actual_branch = git(checkout, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        if actual_branch != record.branch {
            bail!(
                "checkout {} is on {actual_branch}, not {}",
                repo.path,
                record.branch
            );
        }
        let force_remove = force
            || submodule_removal_preflight(checkout)
                .with_context(|| format!("cannot remove {}", repo.path))?;
        checkouts.push(TaskFolderCheckoutRemoval {
            repository: repo.clone(),
            force: force_remove,
        });
    }
    Ok(TaskFolderRemovalPlan { checkouts, missing })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo(root: &Path) {
        git(root, &["init", "-q"]).unwrap();
        let hooks = std::env::temp_dir().join("baton-test-no-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        git(root, &["config", "core.hooksPath", hooks.to_str().unwrap()]).unwrap();
        git(root, &["config", "commit.gpgsign", "false"]).unwrap();
        git(root, &["config", "user.email", "test@test"]).unwrap();
        git(root, &["config", "user.name", "test"]).unwrap();
        std::fs::write(root.join("a.txt"), "base\n").unwrap();
        git(root, &["add", "."]).unwrap();
        git(root, &["commit", "-q", "-m", "init"]).unwrap();
    }

    fn repo() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        init_repo(root.path());
        root
    }

    fn repo_in(parent: &Path, name: &str) -> PathBuf {
        let root = parent.join(name);
        std::fs::create_dir_all(&root).unwrap();
        init_repo(&root);
        root
    }

    fn submodule_source_with_remote(parent: &Path, name: &str) -> PathBuf {
        let source = repo_in(parent, name);
        let remote = parent.join(format!("{name}-remote.git"));
        git(parent, &["init", "--bare", "-q", remote.to_str().unwrap()]).unwrap();
        let branch = git(&source, &["branch", "--show-current"]).unwrap();
        git(
            &source,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        )
        .unwrap();
        git(
            &source,
            &[
                "push",
                "-q",
                "-u",
                "origin",
                &format!("HEAD:refs/heads/{branch}"),
            ],
        )
        .unwrap();
        source
    }

    fn add_submodule_at(parent_repo: &Path, source: &Path, path: &str) {
        git(
            parent_repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                source.to_str().unwrap(),
                path,
            ],
        )
        .unwrap();
        git(parent_repo, &["commit", "-q", "-am", "add submodule"]).unwrap();
    }

    fn add_submodule(parent_repo: &Path, source: &Path) {
        add_submodule_at(parent_repo, source, "deps/sub");
    }

    fn init_submodule(checkout: &Path) {
        git(
            checkout,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "update",
                "--init",
                "--recursive",
            ],
        )
        .unwrap();
    }

    #[test]
    fn submodule_status_paths_follow_the_repository_object_format() {
        let sha1 = " abcdefabcdefabcdefabcdefabcdefabcdefabcd deps/sub (heads/main)";
        let sha256 = format!(" {hash} deps/sub (heads/main)", hash = "a".repeat(64));
        assert_eq!(submodule_status_path(sha1), Some("deps/sub"));
        assert_eq!(submodule_status_path(&sha256), Some("deps/sub"));

        let spaced = " abcdefabcdefabcdefabcdefabcdefabcdefabcd deps/sub (legacy) (heads/main)";
        assert_eq!(submodule_status_path(spaced), Some("deps/sub (legacy)"));
        let nested = " abcdefabcdefabcdefabcdefabcdefabcdefabcd deps/sub (legacy) (heads/feat(x))";
        assert_eq!(submodule_status_path(nested), Some("deps/sub (legacy)"));
        let uninitialized = "-abcdefabcdefabcdefabcdefabcdefabcdefabcd deps/sub (legacy)";
        assert_eq!(
            submodule_status_path(uninitialized),
            Some("deps/sub (legacy)")
        );
    }

    fn aged(path: &Path, now: std::time::SystemTime, age: std::time::Duration) {
        let file = if path.is_dir() {
            std::fs::File::open(path).unwrap()
        } else {
            std::fs::File::options().write(true).open(path).unwrap()
        };
        file.set_times(std::fs::FileTimes::new().set_modified(now.checked_sub(age).unwrap()))
            .unwrap();
    }

    #[test]
    fn stale_temp_index_artifacts_are_swept_and_live_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let now = std::time::SystemTime::now();
        let old = std::time::Duration::from_secs(48 * 60 * 60);
        let fresh = std::time::Duration::from_secs(60);

        let stale_dir = dir
            .path()
            .join("baton-index-11111111-1111-1111-1111-111111111111");
        std::fs::create_dir_all(&stale_dir).unwrap();
        std::fs::write(stale_dir.join("index"), "x").unwrap();
        let stale_file = dir
            .path()
            .join("baton-git-index-22222222-2222-2222-2222-222222222222");
        std::fs::write(&stale_file, "x").unwrap();
        let stale_index = dir
            .path()
            .join("baton-snapshot-33333333-3333-3333-3333-333333333333.index");
        std::fs::write(&stale_index, "x").unwrap();
        let fresh_dir = dir
            .path()
            .join("baton-diff-44444444-4444-4444-4444-444444444444");
        std::fs::create_dir_all(&fresh_dir).unwrap();
        let fresh_file = dir
            .path()
            .join("baton-git-index-55555555-5555-5555-5555-555555555555");
        std::fs::write(&fresh_file, "x").unwrap();
        let foreign = dir
            .path()
            .join("other-index-66666666-6666-6666-6666-666666666666");
        std::fs::write(&foreign, "x").unwrap();
        let baton_other = dir.path().join("baton-notes.txt");
        std::fs::write(&baton_other, "x").unwrap();
        let link = dir
            .path()
            .join("baton-index-77777777-7777-7777-7777-777777777777");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&foreign, &link).unwrap();

        for path in [
            &stale_dir,
            &stale_file,
            &stale_index,
            &foreign,
            &baton_other,
        ] {
            aged(path, now, old);
        }
        for path in [&fresh_dir, &fresh_file] {
            aged(path, now, fresh);
        }

        let removed = sweep_stale_temp_indexes_in(
            dir.path(),
            now,
            std::time::Duration::from_secs(24 * 60 * 60),
        );
        assert_eq!(removed, 3, "stale dir, file, and index are removed");
        for path in [&stale_dir, &stale_file, &stale_index] {
            assert!(!path.exists(), "{} should be swept", path.display());
        }
        for path in [&fresh_dir, &fresh_file, &foreign, &baton_other] {
            assert!(path.exists(), "{} should stay", path.display());
        }
        #[cfg(unix)]
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "a Baton-named symlink is skipped, never followed"
        );
    }

    #[test]
    fn task_folder_creates_one_checkout_per_repository_on_one_branch() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-task-1",
            "Cross repo task",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        assert_eq!(record.state, TASK_FOLDER_READY);
        assert_eq!(record.repositories.len(), 2);
        for repository in &record.repositories {
            let path = Path::new(&repository.path);
            assert!(path.is_dir(), "{}", repository.path);
            assert!(path.join("a.txt").is_file());
            assert_eq!(
                git(path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap(),
                record.branch
            );
        }
        let listed = list_managed(home.path()).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(listed[0].task_folder.is_some());
        assert!(!listed[0].dirty);
        assert!(listed[0].merged);
        std::fs::write(Path::new(&record.path).join("notes.txt"), "root\n").unwrap();
        let cleanup = clean_managed(home.path(), None, false, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!Path::new(&record.path).exists());
        for repository in &record.repositories {
            assert!(!Path::new(&repository.path).exists());
            assert!(git(
                Path::new(&repository.source),
                &[
                    "rev-parse",
                    "--verify",
                    &format!("refs/heads/{}", record.branch),
                ],
            )
            .is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancel_during_a_post_checkout_clone_removes_every_claimed_checkout() {
        use std::io::Read;
        let home = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (started, clone_started) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = started.send(());
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
            let mut buf = [0u8; 4096];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        let hanging = repo();
        let hooks = home.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\ngit clone http://127.0.0.1:{port}/sub.git .hook-clone\n"),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(
            hanging.path(),
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        )
        .unwrap();
        let plain = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-cancel-clone",
            "Cancel clone",
            &[plain.path().to_path_buf(), hanging.path().to_path_buf()],
            None,
        )
        .unwrap();
        let folder = plan.path.clone();
        let branch = plan.branch.clone();
        let repositories = plan.repositories.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = create_task_folder_cancel(plan, Some(&worker_cancel))
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        clone_started
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the hook clone should reach the server");
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("cancelling should finish within five seconds");
        let error = result.expect_err("a cancelled task folder is an error");
        assert!(error.contains("cancelled"), "{error}");
        assert!(!error.contains("rollback incomplete"), "{error}");
        worker.join().unwrap();
        server.join().unwrap();
        assert!(!folder.exists(), "the task folder should be removed");
        for repository in &repositories {
            assert!(
                !Path::new(&repository.path).exists(),
                "{} should be rolled back",
                repository.path
            );
            assert!(
                git(
                    Path::new(&repository.source),
                    &["rev-parse", "--verify", &format!("refs/heads/{branch}"),],
                )
                .is_err(),
                "{} should not keep the branch",
                repository.source
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancel_during_a_submodule_clone_removes_every_claimed_checkout() {
        use std::io::Read;
        let home = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (started, clone_started) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = started.send(());
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
            let mut buf = [0u8; 4096];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        let sub = repo();
        let hanging = repo();
        let url = format!("http://127.0.0.1:{port}/sub.git");
        git(
            hanging.path(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                sub.path().to_str().unwrap(),
                "sub",
            ],
        )
        .unwrap();
        git(
            hanging.path(),
            &["config", "-f", ".gitmodules", "submodule.sub.url", &url],
        )
        .unwrap();
        git(hanging.path(), &["add", ".gitmodules"]).unwrap();
        git(hanging.path(), &["commit", "-qm", "submodule"]).unwrap();
        git(hanging.path(), &["submodule", "deinit", "-f", "sub"]).unwrap();
        let _ = std::fs::remove_dir_all(hanging.path().join(".git/modules/sub"));
        let hooks = home.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        std::fs::write(
            &hook,
            "#!/bin/sh\ngit submodule update --init --recursive\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(
            hanging.path(),
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        )
        .unwrap();
        let plain = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-cancel-submodule",
            "Cancel submodule clone",
            &[plain.path().to_path_buf(), hanging.path().to_path_buf()],
            None,
        )
        .unwrap();
        let folder = plan.path.clone();
        let branch = plan.branch.clone();
        let repositories = plan.repositories.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = create_task_folder_cancel(plan, Some(&worker_cancel))
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
        clone_started
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the submodule clone should reach the server");
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("cancelling should finish within five seconds");
        let error = result.expect_err("a cancelled task folder is an error");
        assert!(error.contains("cancelled"), "{error}");
        assert!(!error.contains("rollback incomplete"), "{error}");
        worker.join().unwrap();
        server.join().unwrap();
        assert!(!folder.exists(), "the task folder should be removed");
        for repository in &repositories {
            assert!(
                !Path::new(&repository.path).exists(),
                "{} should be rolled back",
                repository.path
            );
            assert!(
                git(
                    Path::new(&repository.source),
                    &["rev-parse", "--verify", &format!("refs/heads/{branch}"),],
                )
                .is_err(),
                "{} should not keep the branch",
                repository.source
            );
        }
    }

    #[test]
    fn task_folder_rollback_keeps_a_branch_made_after_planning() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-branch-race",
            "Branch race",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let folder = plan.path.clone();
        let branch = plan.branch.clone();
        git(second.path(), &["branch", &branch]).unwrap();
        let error = create_task_folder(plan).unwrap_err().to_string();
        assert!(error.contains("cannot create worktree"), "{error}");
        assert!(!folder.exists(), "the task folder should be removed");
        assert!(
            git(
                first.path(),
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
            )
            .is_err(),
            "the first checkout's branch should be rolled back"
        );
        assert!(
            git(
                second.path(),
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
            )
            .is_ok(),
            "a branch this call did not create should stay"
        );
    }

    #[test]
    fn task_folder_listing_marks_an_unmerged_branch() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-unmerged-folder",
            "Unmerged folder",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let checkout = Path::new(&record.repositories[0].path);
        std::fs::write(checkout.join("new.txt"), "x\n").unwrap();
        commit_changes(checkout, "task work").unwrap().unwrap();

        let listed = list_managed(home.path()).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].dirty, "{listed:?}");
        assert!(!listed[0].merged, "{listed:?}");
    }

    #[test]
    fn task_folder_restore_recreates_only_missing_checkouts() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-restore-1",
            "Restore task",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let missing = record.repositories[1].clone();
        git(
            Path::new(&missing.source),
            &["worktree", "remove", "--force", &missing.path],
        )
        .unwrap();
        assert!(!Path::new(&missing.path).exists());
        let outcome = restore_task_folder(Path::new(&record.path)).unwrap();
        assert_eq!(outcome.restored, vec![missing.path.clone()]);
        assert_eq!(outcome.existing, vec![record.repositories[0].path.clone()]);
        assert!(Path::new(&missing.path).join("a.txt").is_file());
        assert_eq!(
            git(
                Path::new(&missing.path),
                &["rev-parse", "--abbrev-ref", "HEAD"]
            )
            .unwrap(),
            record.branch
        );
        let again = restore_task_folder(Path::new(&record.path)).unwrap();
        assert!(again.restored.is_empty(), "{again:?}");
        assert_eq!(again.existing.len(), 2);
    }

    #[test]
    fn a_restored_subset_keeps_only_the_recreated_checkouts() {
        let record = TaskFolderRecord {
            schema_version: TASK_FOLDER_SCHEMA_VERSION,
            state: TASK_FOLDER_READY.to_string(),
            title: "Restore task".into(),
            path: "/tmp/task".into(),
            branch: "task/restore".into(),
            repositories: vec![
                TaskFolderRepository {
                    source: "/src/a".into(),
                    path: "/tmp/task/a".into(),
                    base_ref: "abc".into(),
                },
                TaskFolderRepository {
                    source: "/src/b".into(),
                    path: "/tmp/task/b".into(),
                    base_ref: "def".into(),
                },
            ],
            skipped: Vec::new(),
        };
        let subset = record_with_restored(&record, &["/tmp/task/b".to_string()]);
        assert_eq!(subset.branch, record.branch);
        assert_eq!(subset.title, record.title);
        assert_eq!(subset.repositories.len(), 1);
        assert_eq!(subset.repositories[0].path, "/tmp/task/b");
        assert!(record_with_restored(&record, &[]).repositories.is_empty());
    }

    #[test]
    fn task_folder_restore_refuses_a_wrong_checkout_or_a_plain_folder() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-restore-2",
            "Refuse restore",
            &[first.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let repository = &record.repositories[0];
        git(
            Path::new(&repository.source),
            &["worktree", "remove", "--force", &repository.path],
        )
        .unwrap();
        std::fs::create_dir_all(&repository.path).unwrap();
        let error = restore_task_folder(Path::new(&record.path))
            .unwrap_err()
            .to_string();
        assert!(error.contains("refusing to overwrite"), "{error}");
        let plain = tempfile::tempdir().unwrap();
        let error = restore_task_folder(plain.path()).unwrap_err().to_string();
        assert!(error.contains("not a task folder"), "{error}");
    }

    #[test]
    fn task_folder_restore_rolls_back_created_checkouts() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-restore-3",
            "Rollback restore",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        for repository in &record.repositories {
            git(
                Path::new(&repository.source),
                &["worktree", "remove", "--force", &repository.path],
            )
            .unwrap();
        }
        git(second.path(), &["branch", "-D", &record.branch]).unwrap();
        let error = restore_task_folder(Path::new(&record.path))
            .unwrap_err()
            .to_string();
        assert!(error.contains("missing in"), "{error}");
        assert!(!Path::new(&record.repositories[0].path).exists());
        assert_eq!(
            git(first.path(), &["worktree", "list", "--porcelain"])
                .unwrap()
                .matches("worktree ")
                .count(),
            1
        );
    }

    #[test]
    fn task_folder_branch_rename_updates_every_checkout_and_the_marker() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-rename-1",
            "Rename task",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let old_branch = record.branch.clone();
        let renamed = rename_task_folder_branch(Path::new(&record.path), "feat/renamed").unwrap();
        assert_eq!(renamed.branch, "feat/renamed");
        for repository in &renamed.repositories {
            assert_eq!(
                git(
                    Path::new(&repository.path),
                    &["rev-parse", "--abbrev-ref", "HEAD"]
                )
                .unwrap(),
                "feat/renamed"
            );
            assert!(git(
                Path::new(&repository.source),
                &["rev-parse", "--verify", &format!("refs/heads/{old_branch}")],
            )
            .is_err());
            assert_eq!(
                git(
                    Path::new(&repository.source),
                    &["rev-parse", "--verify", "refs/heads/feat/renamed"]
                )
                .unwrap()
                .trim(),
                git(Path::new(&repository.path), &["rev-parse", "HEAD"])
                    .unwrap()
                    .trim()
            );
        }
        let stored = read_task_folder(Path::new(&record.path)).unwrap().unwrap();
        assert_eq!(stored.branch, "feat/renamed");
        let error = rename_task_folder_branch(Path::new(&record.path), "feat/renamed").unwrap_err();
        assert!(error.to_string().contains("already on"), "{error}");
    }

    #[test]
    fn task_folder_branch_rename_refuses_a_missing_checkout_or_existing_branch() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-rename-2",
            "Refuse rename",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let old_branch = record.branch.clone();
        let missing = record.repositories[1].clone();
        git(
            Path::new(&missing.source),
            &["worktree", "remove", "--force", &missing.path],
        )
        .unwrap();
        let error = rename_task_folder_branch(Path::new(&record.path), "feat/blocked")
            .unwrap_err()
            .to_string();
        assert!(error.contains("restore before renaming"), "{error}");
        restore_task_folder(Path::new(&record.path)).unwrap();
        git(first.path(), &["branch", "feat/taken"]).unwrap();
        let error = rename_task_folder_branch(Path::new(&record.path), "feat/taken")
            .unwrap_err()
            .to_string();
        assert!(error.contains("already exists"), "{error}");
        for repository in &record.repositories {
            assert_eq!(
                git(
                    Path::new(&repository.path),
                    &["rev-parse", "--abbrev-ref", "HEAD"]
                )
                .unwrap(),
                old_branch
            );
        }
        assert_eq!(
            read_task_folder(Path::new(&record.path))
                .unwrap()
                .unwrap()
                .branch,
            old_branch
        );
    }

    #[cfg(unix)]
    #[test]
    fn task_folder_branch_rename_rolls_back_a_late_failure() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-rename-3",
            "Rollback rename",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let old_branch = record.branch.clone();
        let refs = second.path().join(".git").join("refs").join("heads");
        let original = std::fs::metadata(&refs).unwrap().permissions();
        std::fs::set_permissions(&refs, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = rename_task_folder_branch(Path::new(&record.path), "feat/late");
        std::fs::set_permissions(&refs, original).unwrap();
        let error = result.unwrap_err().to_string();
        assert!(error.contains("cannot rename the branch"), "{error}");
        for repository in &record.repositories {
            assert_eq!(
                git(
                    Path::new(&repository.path),
                    &["rev-parse", "--abbrev-ref", "HEAD"]
                )
                .unwrap(),
                old_branch
            );
            assert!(git(
                Path::new(&repository.source),
                &["rev-parse", "--verify", "refs/heads/feat/late"],
            )
            .is_err());
        }
        assert_eq!(
            read_task_folder(Path::new(&record.path))
                .unwrap()
                .unwrap()
                .branch,
            old_branch
        );
    }

    #[test]
    fn task_folder_rolls_back_every_created_checkout_and_branch() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-task-2",
            "Rollback task",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let branch = plan.branch.clone();
        let task_path = plan.path.clone();
        git(second.path(), &["branch", &branch]).unwrap();
        let error = create_task_folder(plan).unwrap_err().to_string();
        assert!(error.contains("cannot create worktree"), "{error}");
        assert!(!task_path.exists(), "{}", task_path.display());
        for root in [first.path(), second.path()] {
            assert_eq!(
                git(root, &["worktree", "list", "--porcelain"])
                    .unwrap()
                    .matches("worktree ")
                    .count(),
                1,
                "only the source checkout remains in {}",
                root.display()
            );
        }
        assert!(git(
            first.path(),
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .is_err());
        assert!(git(
            second.path(),
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .is_ok());
    }

    #[test]
    fn task_folder_refuses_duplicate_dirty_and_preexisting_inputs() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let duplicate = plan_task_folder(
            home.path(),
            "run-task-3",
            "Duplicate",
            &[first.path().to_path_buf(), first.path().to_path_buf()],
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(duplicate.contains("listed twice"), "{duplicate}");

        std::fs::write(first.path().join("dirty.txt"), "dirty\n").unwrap();
        let dirty = plan_task_folder(
            home.path(),
            "run-task-3",
            "Dirty",
            &[first.path().to_path_buf()],
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(dirty.contains("uncommitted changes"), "{dirty}");
        std::fs::remove_file(first.path().join("dirty.txt")).unwrap();

        git(first.path(), &["branch", "taken/branch"]).unwrap();
        let taken = plan_task_folder(
            home.path(),
            "run-task-3",
            "Taken",
            &[first.path().to_path_buf()],
            Some("taken/branch"),
        )
        .unwrap_err()
        .to_string();
        assert!(taken.contains("already exists"), "{taken}");
    }

    #[test]
    fn task_folder_skips_an_unreadable_repository_and_names_it() {
        let home = tempfile::tempdir().unwrap();
        let good = repo();
        let missing = home.path().join("missing-repo");
        let plain = tempfile::tempdir().unwrap();
        let plan = plan_task_folder(
            home.path(),
            "run-task-skip",
            "Skip unreadable",
            &[
                good.path().to_path_buf(),
                missing.clone(),
                plain.path().to_path_buf(),
            ],
            None,
        )
        .unwrap();
        assert_eq!(plan.repositories.len(), 1, "{plan:?}");
        assert_eq!(plan.skipped.len(), 2, "{plan:?}");
        assert_eq!(plan.skipped[0].source, missing.display().to_string());
        assert!(
            plan.skipped[0].reason.contains("No such file or directory"),
            "{}",
            plan.skipped[0].reason
        );
        assert_eq!(plan.skipped[1].source, plain.path().display().to_string());
        assert!(
            plan.skipped[1].reason.contains("not a git repository"),
            "{}",
            plan.skipped[1].reason
        );
        let detail = skipped_repositories_detail(&plan.skipped).unwrap();
        assert!(detail.contains("left out 2 repositories"), "{detail}");
        assert!(detail.contains(&missing.display().to_string()), "{detail}");
        assert!(skipped_repositories_detail(&[]).is_none());

        let record = create_task_folder(plan).unwrap();
        assert_eq!(record.state, TASK_FOLDER_READY);
        assert_eq!(record.repositories.len(), 1);
        assert_eq!(record.skipped.len(), 2);
        let marker = read_task_folder(Path::new(&record.path))
            .expect("marker")
            .expect("valid marker");
        assert_eq!(marker.skipped, record.skipped);
        assert!(Path::new(&record.repositories[0].path).is_dir());
        assert!(!Path::new(&record.path).join("missing-repo").exists());
    }

    #[test]
    fn task_folder_skips_a_bare_repository_container() {
        let home = tempfile::tempdir().unwrap();
        let source = repo();
        let shop = tempfile::tempdir().unwrap();
        let container = shop.path().join("tools");
        std::fs::create_dir_all(&container).unwrap();
        git(
            shop.path(),
            &[
                "clone",
                "-q",
                "--bare",
                source.path().to_str().unwrap(),
                container.join(".bare").to_str().unwrap(),
            ],
        )
        .unwrap();
        std::fs::write(container.join(".git"), "gitdir: ./.bare\n").unwrap();
        let branch = git(source.path(), &["branch", "--show-current"]).unwrap();
        git(&container, &["worktree", "add", "-q", "main", &branch]).unwrap();

        let good = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-task-bare",
            "Bare container",
            &[good.path().to_path_buf(), container.clone()],
            None,
        )
        .unwrap();
        assert_eq!(plan.repositories.len(), 1, "{plan:?}");
        assert_eq!(plan.skipped.len(), 1, "{plan:?}");
        assert_eq!(plan.skipped[0].source, container.display().to_string());
        assert!(
            plan.skipped[0]
                .reason
                .contains("must be run in a work tree"),
            "{}",
            plan.skipped[0].reason
        );
    }

    #[test]
    fn task_folder_refuses_a_plan_with_no_readable_repository() {
        let home = tempfile::tempdir().unwrap();
        let missing = home.path().join("missing-repo");
        let error = plan_task_folder(
            home.path(),
            "run-task-none",
            "None readable",
            std::slice::from_ref(&missing),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("at least one readable repository"),
            "{error}"
        );
        assert!(error.contains(&missing.display().to_string()), "{error}");
        assert!(!home.path().join("worktrees").exists());

        let plain = tempfile::tempdir().unwrap();
        let error = plan_task_folder(
            home.path(),
            "run-task-none",
            "None readable",
            &[plain.path().to_path_buf()],
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("not a git repository"), "{error}");
    }

    #[test]
    fn task_folder_checkout_names_do_not_collide() {
        let home = tempfile::tempdir().unwrap();
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let first = repo_in(left.path(), "api");
        let second = repo_in(right.path(), "api");
        let plan = plan_task_folder(
            home.path(),
            "run-task-4",
            "Same names",
            &[first, second],
            None,
        )
        .unwrap();
        let names = plan
            .repositories
            .iter()
            .map(|repository| {
                Path::new(&repository.path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["api", "api-2"]);
    }

    #[test]
    fn task_folder_refuses_a_tampered_marker_before_removing_anything() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-task-6",
            "Tampered task",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let folder = Path::new(&record.path).to_path_buf();

        let mut tampered = record.clone();
        tampered.repositories[0].path = first.path().display().to_string();
        write_task_folder_marker(&folder, &tampered).unwrap();
        let cleanup = clean_managed(home.path(), None, true, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 0, "{cleanup:?}");
        assert!(cleanup.skipped[0].reason.contains("outside"), "{cleanup:?}");
        assert!(folder.exists());
        assert!(first.path().exists());

        let source_branch = git(first.path(), &["branch", "--show-current"]).unwrap();
        let mut tampered = record.clone();
        tampered.branch = source_branch.clone();
        write_task_folder_marker(&folder, &tampered).unwrap();
        let cleanup = clean_managed(home.path(), None, true, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 0, "{cleanup:?}");
        assert!(cleanup.skipped[0].reason.contains("is on"), "{cleanup:?}");
        assert!(git(
            first.path(),
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{source_branch}"),
            ],
        )
        .is_ok());
        assert!(folder.exists());
    }

    #[test]
    fn task_folder_listing_marks_dirty_and_incomplete_folders() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-task-5",
            "Dirty task",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        std::fs::write(
            Path::new(&record.repositories[0].path).join("dirty.txt"),
            "dirty\n",
        )
        .unwrap();
        let listed = list_managed(home.path()).unwrap();
        assert!(listed[0].dirty, "{listed:?}");
        let cleanup = clean_managed(home.path(), None, false, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 0);
        assert!(
            cleanup.skipped[0].reason.contains("uncommitted"),
            "{cleanup:?}"
        );

        let mut incomplete = record.clone();
        incomplete.state = TASK_FOLDER_CREATING.to_string();
        write_task_folder_marker(Path::new(&record.path), &incomplete).unwrap();
        let listed = list_managed(home.path()).unwrap();
        assert!(listed[0].error.as_deref().unwrap().contains("creating"));
        let cleanup = clean_managed(home.path(), None, false, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 0);
        assert!(
            cleanup.skipped[0].reason.contains("creating"),
            "{cleanup:?}"
        );
        let cleanup = clean_managed(home.path(), None, true, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!Path::new(&record.path).exists());
    }

    #[test]
    fn creates_a_named_worktree_and_rejects_invalid_or_existing_branches() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create_named(home.path(), &repo_root, "feature/billing-audit").unwrap();
        assert!(worktree.path.is_dir());
        assert_eq!(worktree.branch, "feature/billing-audit");
        assert_eq!(
            git(&worktree.path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap(),
            "feature/billing-audit"
        );
        let exists = create_named(home.path(), &repo_root, "feature/billing-audit");
        assert!(exists.is_err());
        let invalid = create_named(home.path(), &repo_root, "bad branch name");
        assert!(invalid.is_err());
        let option = create_named(home.path(), &repo_root, "-dash");
        assert!(option.is_err());
        let dots = create_named(home.path(), &repo_root, "a..b");
        assert!(dots.is_err());
        let empty = create_named(home.path(), &repo_root, "   ");
        assert!(empty.is_err());
        remove(&worktree).unwrap();
    }

    #[test]
    fn creates_isolated_worktrees_and_removes_them() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let first = create(home.path(), &repo_root, "run-12345678", "Billing audit").unwrap();
        assert!(first.path.is_dir());
        assert_eq!(first.branch, "baton/run-1234/billing-audit");
        assert_eq!(
            git(&first.path, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap(),
            first.branch
        );
        std::fs::write(first.path.join("worker.txt"), "worker\n").unwrap();
        assert!(!root.path().join("worker.txt").exists());
        let second = create(home.path(), &repo_root, "run-12345678", "API audit").unwrap();
        assert_ne!(first.path, second.path);
        assert_eq!(second.branch, "baton/run-1234/api-audit");
        remove(&first).unwrap();
        remove(&second).unwrap();
        assert!(!first.path.exists());
        assert!(!second.path.exists());

        let parallel = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|index| {
                    let home = home.path();
                    let repo_root = &repo_root;
                    scope.spawn(move || {
                        create(
                            home,
                            repo_root,
                            "run-parallel",
                            &format!("Parallel task {index}"),
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(parallel.len(), 6);
        for worktree in &parallel {
            assert!(worktree.path.is_dir());
            remove(worktree).unwrap();
        }
    }

    #[test]
    fn a_before_remove_hook_can_keep_or_release_a_worktree() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let created = create(home.path(), &repo_root, "run-hook", "Hook test").unwrap();

        let cleanup = clean_managed_with_hook(
            home.path(),
            None,
            true,
            &[],
            &|_: &ManagedWorktree| -> Result<()> { anyhow::bail!("cleanup refused") },
        )
        .unwrap();
        assert_eq!(cleanup.removed.len(), 0, "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("teardown failed"),
            "{cleanup:?}"
        );
        assert!(created.path.is_dir());

        let cleanup = clean_managed_with_hook(home.path(), None, true, &[], &|_| Ok(())).unwrap();
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!created.path.exists());
    }

    #[test]
    fn a_teardown_helper_runs_before_a_tui_cleanup() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let marker = home.path().join("teardown.txt");
        std::fs::write(
            root.path().join("baton.json"),
            serde_json::json!({
                "worktree": { "teardown": [format!("printf cleaned > {}", marker.display())] }
            })
            .to_string(),
        )
        .unwrap();
        git(root.path(), &["add", "baton.json"]).unwrap();
        git(root.path(), &["commit", "-q", "-m", "teardown"]).unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let store = crate::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let teardown = crate::project_config::read_teardown(&repo_root)
            .unwrap()
            .expect("teardown config");
        let root_text = repo_root.to_string_lossy().to_string();
        let event = crate::audit::event(
            "test",
            "test-install",
            Some(&root_text),
            None,
            crate::audit::AuditAction::ProjectTrust,
            &serde_json::json!({ "config_sha256": teardown.sha256 }),
        )
        .unwrap();
        store
            .set_project_trust(
                &root_text,
                Some(&teardown.sha256),
                "2026-12-10T00:00:00Z",
                &event,
            )
            .unwrap();
        let created = create(home.path(), &repo_root, "run-tui-teardown", "TUI teardown").unwrap();
        let entry = list_managed(home.path())
            .unwrap()
            .into_iter()
            .find(|entry| entry.path == created.path)
            .expect("managed worktree");

        let cleanup = clean_managed_entry_with_teardown(
            &store,
            home.path(),
            crate::audit::TUI_ACTOR,
            &entry,
            true,
            &[],
        );
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!created.path.exists());
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "cleaned");
    }

    fn trust_repo_teardown(
        store: &crate::store::BatonStore,
        repo: &Path,
        marker: &Path,
        command: &str,
    ) {
        std::fs::write(
            repo.join("baton.json"),
            serde_json::json!({ "worktree": { "teardown": [format!("{command} > {}", marker.display())] } })
                .to_string(),
        )
        .unwrap();
        git(repo, &["add", "baton.json"]).unwrap();
        git(repo, &["commit", "-q", "-m", "teardown"]).unwrap();
        let teardown = crate::project_config::read_teardown(repo)
            .unwrap()
            .expect("teardown config");
        let root = repo_root(repo).unwrap().to_string_lossy().to_string();
        let event = crate::audit::event(
            "test",
            "test-install",
            Some(&root),
            None,
            crate::audit::AuditAction::ProjectTrust,
            &serde_json::json!({ "config_sha256": teardown.sha256 }),
        )
        .unwrap();
        store
            .set_project_trust(
                &root,
                Some(&teardown.sha256),
                "2026-12-10T00:00:00Z",
                &event,
            )
            .unwrap();
    }

    #[test]
    fn a_task_folder_teardown_runs_in_every_checkout() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let first_marker = home.path().join("first.txt");
        let second_marker = home.path().join("second.txt");
        let store = crate::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        trust_repo_teardown(&store, first.path(), &first_marker, "printf first");
        trust_repo_teardown(&store, second.path(), &second_marker, "printf second");
        let plan = plan_task_folder(
            home.path(),
            "run-task-teardown",
            "Task teardown",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let entry = list_managed(home.path())
            .unwrap()
            .into_iter()
            .find(|entry| entry.task_folder.is_some())
            .expect("task folder entry");

        let cleanup = clean_managed_entry_with_teardown(
            &store,
            home.path(),
            crate::audit::TUI_ACTOR,
            &entry,
            true,
            &[],
        );
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!Path::new(&record.path).exists());
        assert_eq!(std::fs::read_to_string(&first_marker).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(&second_marker).unwrap(), "second");
    }

    #[test]
    fn a_failed_task_folder_teardown_keeps_every_checkout() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let first_marker = home.path().join("first.txt");
        let second_marker = home.path().join("second.txt");
        let store = crate::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        trust_repo_teardown(&store, first.path(), &first_marker, "printf first");
        std::fs::write(
            second.path().join("baton.json"),
            serde_json::json!({ "worktree": { "teardown": ["exit 7"] } }).to_string(),
        )
        .unwrap();
        git(second.path(), &["add", "baton.json"]).unwrap();
        git(second.path(), &["commit", "-q", "-m", "fail teardown"]).unwrap();
        let teardown = crate::project_config::read_teardown(second.path())
            .unwrap()
            .unwrap();
        let root = repo_root(second.path())
            .unwrap()
            .to_string_lossy()
            .to_string();
        let event = crate::audit::event(
            "test",
            "test-install",
            Some(&root),
            None,
            crate::audit::AuditAction::ProjectTrust,
            &serde_json::json!({ "config_sha256": teardown.sha256 }),
        )
        .unwrap();
        store
            .set_project_trust(
                &root,
                Some(&teardown.sha256),
                "2026-12-10T00:00:00Z",
                &event,
            )
            .unwrap();
        let plan = plan_task_folder(
            home.path(),
            "run-task-fail",
            "Task failure",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let entry = list_managed(home.path())
            .unwrap()
            .into_iter()
            .find(|entry| entry.task_folder.is_some())
            .expect("task folder entry");

        let cleanup = clean_managed_entry_with_teardown(
            &store,
            home.path(),
            crate::audit::TUI_ACTOR,
            &entry,
            true,
            &[],
        );
        assert_eq!(cleanup.removed.len(), 0, "{cleanup:?}");
        assert!(Path::new(&record.path).is_dir());
        let reason = &cleanup.skipped[0].reason;
        assert!(reason.contains("task folder repository"), "{reason}");
        assert!(reason.contains("command 1 exited 7"), "{reason}");
        assert_eq!(std::fs::read_to_string(&first_marker).unwrap(), "first");
        assert!(!second_marker.exists());
    }

    #[test]
    fn commits_changes_to_the_worktree_branch() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let wt = create(home.path(), &repo_root, "run-commit", "commit check").unwrap();
        assert_eq!(commit_changes(&wt.path, "noop").unwrap(), None);
        std::fs::write(wt.path.join("worker.txt"), "worker\n").unwrap();
        let sha = commit_changes(&wt.path, "baton worker: commit check")
            .unwrap()
            .expect("dirty worktree commits");
        assert_eq!(sha.len(), 40);
        assert_eq!(
            git(&wt.path, &["log", "-1", "--pretty=%s"]).unwrap(),
            "baton worker: commit check"
        );
        assert!(git(&wt.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        assert_eq!(git(root.path(), &["rev-parse", &wt.branch]).unwrap(), sha);
        remove(&wt).unwrap();
    }

    #[test]
    fn snapshot_applies_dirty_tracked_and_untracked_files() {
        let root = repo();
        std::fs::write(root.path().join(".gitignore"), "ignored.log\n").unwrap();
        git(root.path(), &["add", ".gitignore"]).unwrap();
        git(root.path(), &["commit", "-q", "-m", "ignore"]).unwrap();
        let head = git(root.path(), &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(root.path().join("a.txt"), "dirty\n").unwrap();
        std::fs::write(root.path().join("b.txt"), "untracked\n").unwrap();
        std::fs::write(root.path().join("bin.dat"), [0_u8, 1, 2, 255]).unwrap();
        std::fs::write(root.path().join("ignored.log"), "ignored\n").unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let snapshot = snapshot(&repo_root)
            .unwrap()
            .expect("dirty source snapshots");
        assert_eq!(snapshot.base_ref, head);
        assert_eq!(git(root.path(), &["rev-parse", "HEAD"]).unwrap(), head);
        assert!(!snapshot.patch.is_empty());

        let home = tempfile::tempdir().unwrap();
        let wt = create_at(
            home.path(),
            &repo_root,
            "run-snapshot",
            "snapshot check",
            &snapshot.base_ref,
        )
        .unwrap();
        apply_snapshot(&wt.path, &snapshot).unwrap();
        assert_eq!(
            std::fs::read_to_string(wt.path.join("a.txt")).unwrap(),
            "dirty\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.path.join("b.txt")).unwrap(),
            "untracked\n"
        );
        assert_eq!(
            std::fs::read(wt.path.join("bin.dat")).unwrap(),
            vec![0_u8, 1, 2, 255]
        );
        assert!(!wt.path.join("ignored.log").exists());
        assert!(git(&wt.path, &["status", "--porcelain"])
            .unwrap()
            .contains("a.txt"));
        assert_eq!(
            std::fs::read_to_string(root.path().join("a.txt")).unwrap(),
            "dirty\n"
        );
        assert!(root.path().join("b.txt").exists());
        remove(&wt).unwrap();
    }

    #[test]
    fn snapshot_worker_commit_excludes_untouched_source_changes() {
        let root = repo();
        let head = git(root.path(), &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(root.path().join("a.txt"), "dirty\n").unwrap();
        std::fs::write(root.path().join("source-only.txt"), "source\n").unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let snapshot = snapshot(&repo_root).unwrap().unwrap();
        let home = tempfile::tempdir().unwrap();
        let wt = create_at(
            home.path(),
            &repo_root,
            "run-worker-snapshot",
            "worker snapshot",
            &snapshot.base_ref,
        )
        .unwrap();
        apply_snapshot(&wt.path, &snapshot).unwrap();

        std::fs::write(wt.path.join("a.txt"), "worker final\n").unwrap();
        std::fs::write(wt.path.join("worker-only.txt"), "worker\n").unwrap();
        let commit =
            commit_changes_after_snapshot(&wt.path, &snapshot.tree, "baton worker: snapshot check")
                .unwrap()
                .expect("worker changes commit");
        assert_eq!(git(&wt.path, &["status", "--porcelain"]).unwrap(), "");
        assert_eq!(
            git(&wt.path, &["show", &format!("{}:a.txt", wt.branch)]).unwrap(),
            "worker final"
        );
        assert_eq!(
            git(
                &wt.path,
                &["show", &format!("{}:worker-only.txt", wt.branch)]
            )
            .unwrap(),
            "worker"
        );
        assert!(
            git(
                &wt.path,
                &["show", &format!("{}:source-only.txt", wt.branch)]
            )
            .is_err(),
            "an untouched source-only file must not enter the worker branch"
        );
        assert!(
            !wt.path.join("source-only.txt").exists(),
            "snapshot-only files are cleared from the worker checkout after commit"
        );
        let result_tree =
            snapshot_result_tree(&repo_root, &snapshot.base_ref, &snapshot.tree, &wt.branch)
                .unwrap();
        assert_eq!(
            git(root.path(), &["show", &format!("{result_tree}:a.txt")]).unwrap(),
            "worker final"
        );
        assert_eq!(
            git(
                root.path(),
                &["show", &format!("{result_tree}:source-only.txt")]
            )
            .unwrap(),
            "source",
            "the merge result keeps untouched snapshot files"
        );

        assert_eq!(
            git(root.path(), &["rev-parse", &format!("{}^", wt.branch)]).unwrap(),
            head,
            "the initial worker commit stays directly on the source base"
        );
        assert_eq!(
            commit,
            git(root.path(), &["rev-parse", &wt.branch]).unwrap()
        );
        std::fs::write(wt.path.join("follow-up.txt"), "later\n").unwrap();
        commit_changes(&wt.path, "baton worker: follow-up")
            .unwrap()
            .expect("follow-up commits");
        let result_tree =
            snapshot_result_tree(&repo_root, &snapshot.base_ref, &snapshot.tree, &wt.branch)
                .unwrap();
        assert_eq!(
            git(
                root.path(),
                &["show", &format!("{result_tree}:follow-up.txt")]
            )
            .unwrap(),
            "later",
            "the result tree follows the current branch tip after a follow-up commit"
        );
        assert_eq!(
            git(
                root.path(),
                &["show", &format!("{result_tree}:source-only.txt")]
            )
            .unwrap(),
            "source",
            "follow-up commits do not drop untouched snapshot files"
        );
        assert!(root.path().join("source-only.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("a.txt")).unwrap(),
            "dirty\n"
        );
        remove(&wt).unwrap();
    }

    #[test]
    fn snapshot_only_changes_do_not_create_a_worker_commit() {
        let root = repo();
        let head = git(root.path(), &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(root.path().join("a.txt"), "dirty\n").unwrap();
        std::fs::write(root.path().join("source-only.txt"), "source\n").unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let snapshot = snapshot(&repo_root).unwrap().unwrap();
        let home = tempfile::tempdir().unwrap();
        let wt = create_at(
            home.path(),
            &repo_root,
            "run-no-worker",
            "no worker changes",
            &snapshot.base_ref,
        )
        .unwrap();
        apply_snapshot(&wt.path, &snapshot).unwrap();
        let commit =
            commit_changes_after_snapshot(&wt.path, &snapshot.tree, "baton worker: noop").unwrap();
        assert_eq!(commit, None);
        assert_eq!(git(&wt.path, &["status", "--porcelain"]).unwrap(), "");
        assert!(!wt.path.join("source-only.txt").exists());
        assert_eq!(git(&wt.path, &["rev-parse", "HEAD"]).unwrap(), head);
        remove(&wt).unwrap();
    }

    #[test]
    fn shares_only_existing_gitignored_directories() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        std::fs::create_dir_all(root.path().join("node_modules/pkg")).unwrap();
        std::fs::write(root.path().join("node_modules/pkg/index.js"), "x\n").unwrap();
        std::fs::create_dir_all(root.path().join("notignored")).unwrap();
        std::fs::write(root.path().join("notignored/file.txt"), "x\n").unwrap();
        std::fs::write(root.path().join(".gitignore"), "node_modules\n").unwrap();
        git(root.path(), &["add", ".gitignore"]).unwrap();
        git(root.path(), &["commit", "-q", "-m", "ignore"]).unwrap();
        std::fs::write(
            root.path().join("baton.json"),
            r#"{"worktree":{"sharedDirectories":["node_modules","notignored","missing","../outside"]}}"#,
        )
        .unwrap();

        let wt = create(home.path(), &repo_root, "run-share", "shared task").unwrap();
        assert_eq!(wt.shared_paths, vec!["node_modules"]);
        let linked = wt.path.join("node_modules");
        assert!(std::fs::symlink_metadata(&linked)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_link(&linked).unwrap(),
            root.path().canonicalize().unwrap().join("node_modules")
        );
        assert!(!wt.path.join("notignored").exists());
        assert!(git(&wt.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        remove(&wt).unwrap();
        assert!(root.path().join("node_modules").is_dir());
    }

    #[test]
    fn repo_root_from_dot_git_reads_main_and_linked_worktrees() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        assert_eq!(
            repo_root_from_dot_git(root.path()).as_deref(),
            Some(root.path())
        );
        let linked = create(home.path(), &repo_root, "run-root", "root task").unwrap();
        assert_eq!(
            repo_root_from_dot_git(&linked.path).as_deref(),
            Some(repo_root.as_path())
        );
        let nested = linked.path.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(repo_root_from_dot_git(&nested).is_none());
        remove(&linked).unwrap();
    }

    #[test]
    fn worktree_status_reads_branch_head_and_dirt_in_one_pass() {
        let root = repo();
        let expected_branch = git(root.path(), &["branch", "--show-current"]).unwrap();
        let expected_head = git(root.path(), &["rev-parse", "HEAD"]).unwrap();
        let (branch, head, dirty) = worktree_status(root.path()).expect("clean status");
        assert_eq!(branch.as_deref(), Some(expected_branch.as_str()));
        assert_eq!(head.as_deref(), Some(expected_head.as_str()));
        assert!(!dirty);

        std::fs::write(root.path().join("dirty.txt"), "x\n").unwrap();
        let (_, _, dirty) = worktree_status(root.path()).expect("dirty status");
        assert!(dirty);
        std::fs::remove_file(root.path().join("dirty.txt")).unwrap();

        git(root.path(), &["checkout", "-q", "--detach"]).unwrap();
        let (branch, head, dirty) = worktree_status(root.path()).expect("detached status");
        assert!(branch.is_none(), "{branch:?}");
        assert!(head.is_some());
        assert!(!dirty);
    }

    #[test]
    fn slugify_is_bounded_and_safe() {
        assert_eq!(slugify("  Fix: billing / mobile  "), "fix-billing-mobile");
        assert_eq!(slugify("!!!"), "task");
        assert!(slugify(&"a".repeat(100)).len() <= 40);
    }

    fn pause_a_merge(worktree: &Path, source: &Path, branch: &str) {
        std::fs::write(worktree.join("a.txt"), "worker\n").unwrap();
        commit_changes(worktree, "worker change").unwrap().unwrap();
        std::fs::write(source.join("a.txt"), "main\n").unwrap();
        git(source, &["commit", "-q", "-am", "main change"]).unwrap();
        assert!(
            git_optional(worktree, &["merge", branch]).is_none(),
            "the merge must pause on a conflict"
        );
        assert!(worktree.join(".git").is_file());
    }

    fn marker_path(worktree: &Path, name: &str) -> PathBuf {
        git_paths(worktree, &[name]).unwrap().pop().unwrap()
    }

    #[test]
    fn cleanup_guard_reads_every_paused_operation_marker() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let wt = create(home.path(), &repo_root, "run-markers", "marker task").unwrap();
        let markers = [
            ("rebase-merge", "rebase", true),
            ("rebase-apply", "rebase", true),
            ("MERGE_HEAD", "merge", false),
            ("MERGE_AUTOSTASH", "autostash", false),
            ("CHERRY_PICK_HEAD", "cherry-pick", false),
            ("REVERT_HEAD", "revert", false),
            ("sequencer", "sequencer", true),
            ("BISECT_LOG", "bisect", false),
        ];
        for (marker, expected, directory) in markers {
            let path = marker_path(&wt.path, marker);
            if directory {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::write(&path, "paused\n").unwrap();
            }
            let blocker = cleanup_blocker(&wt.path).unwrap().expect("paused blocker");
            match blocker {
                CleanupBlocker::Paused(operations) => {
                    assert!(
                        operations.contains(&expected),
                        "{marker} produced {operations:?}"
                    );
                }
                CleanupBlocker::IndexLocked => panic!("{marker} was treated as an index lock"),
            }
            if directory {
                std::fs::remove_dir(&path).unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
        }
        assert_eq!(cleanup_blocker(&wt.path).unwrap(), None);
        remove(&wt).unwrap();
    }

    #[test]
    fn force_cleanup_keeps_a_worktree_with_a_paused_rebase() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let branch = git(root.path(), &["branch", "--show-current"]).unwrap();
        let wt = create(home.path(), &repo_root, "run-rebase", "rebase task").unwrap();
        std::fs::write(wt.path.join("a.txt"), "worker\n").unwrap();
        commit_changes(&wt.path, "worker change").unwrap().unwrap();
        std::fs::write(root.path().join("a.txt"), "main\n").unwrap();
        git(root.path(), &["commit", "-q", "-am", "main change"]).unwrap();
        assert!(
            git_optional(&wt.path, &["rebase", &branch]).is_none(),
            "the rebase must pause on a conflict"
        );

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused rebase"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        assert!(git_optional(&wt.path, &["rebase", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_worktree_with_a_paused_bisect_and_cherry_pick() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let branch = git(root.path(), &["branch", "--show-current"]).unwrap();
        let wt = create(home.path(), &repo_root, "run-bisect", "bisect task").unwrap();

        git(&wt.path, &["bisect", "start"]).unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused bisect"),
            "{cleanup:?}"
        );
        git(&wt.path, &["bisect", "reset"]).unwrap();

        assert!(
            git_optional(&wt.path, &["cherry-pick", &branch]).is_none(),
            "the empty cherry-pick must pause"
        );
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused cherry-pick"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        assert!(git_optional(&wt.path, &["cherry-pick", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_worktree_with_a_locked_git_index() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let wt = create(home.path(), &repo_root, "run-lock", "locked index task").unwrap();
        let mut lock = marker_path(&wt.path, "index").into_os_string();
        lock.push(".lock");
        let lock = PathBuf::from(lock);
        std::fs::write(&lock, "locked\n").unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("Git index is locked"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0]
                .reason
                .contains("wait for the other Git process"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0].reason.contains("confirming it is stale"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        std::fs::remove_file(&lock).unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_paused_worktree_when_status_fails() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let branch = git(root.path(), &["branch", "--show-current"]).unwrap();
        let wt = create(home.path(), &repo_root, "stale01", "stale error task").unwrap();
        std::fs::write(wt.path.join("a.txt"), "worker\n").unwrap();
        commit_changes(&wt.path, "worker change").unwrap().unwrap();
        std::fs::write(root.path().join("a.txt"), "main\n").unwrap();
        git(root.path(), &["commit", "-q", "-am", "main change"]).unwrap();
        assert!(
            git_optional(&wt.path, &["rebase", &branch]).is_none(),
            "the rebase must pause on a conflict"
        );
        let index = marker_path(&wt.path, "index");
        std::fs::write(&index, "not a git index\n").unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(
            entry
                .error
                .as_deref()
                .is_some_and(|error| error.contains("not a git worktree")),
            "{entry:?}"
        );
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused rebase"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        let other = create(home.path(), &repo_root, "corrupt", "corrupt index task").unwrap();
        std::fs::write(marker_path(&other.path, "index"), "not a git index\n").unwrap();
        let listed = list_managed(home.path()).unwrap();
        let corrupt_entry = listed.iter().find(|entry| entry.run == "corrupt").unwrap();
        assert!(corrupt_entry.error.is_some(), "{corrupt_entry:?}");
        let cleanup = clean_managed_entry(corrupt_entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!other.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_reftable_worktree_with_a_paused_cherry_pick() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("reftable");
        std::fs::create_dir_all(&root).unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "--ref-format=reftable"])
            .current_dir(&root)
            .output()
            .unwrap();
        if !init.status.success() {
            eprintln!(
                "skipping reftable test: {}",
                String::from_utf8_lossy(&init.stderr).trim()
            );
            return;
        }
        let hooks = std::env::temp_dir().join("baton-test-no-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        git(
            &root,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        )
        .unwrap();
        git(&root, &["config", "commit.gpgsign", "false"]).unwrap();
        git(&root, &["config", "user.email", "test@test"]).unwrap();
        git(&root, &["config", "user.name", "test"]).unwrap();
        std::fs::write(root.join("a.txt"), "base\n").unwrap();
        git(&root, &["add", "."]).unwrap();
        git(&root, &["commit", "-q", "-m", "init"]).unwrap();
        let repo_root = repo_root(&root).unwrap();
        let branch = git(&root, &["branch", "--show-current"]).unwrap();
        let home = tempfile::tempdir().unwrap();
        let wt = create(home.path(), &repo_root, "run-reftable", "reftable task").unwrap();

        assert!(git_optional(&wt.path, &["cherry-pick", &branch]).is_none());
        assert!(
            !marker_path(&wt.path, "CHERRY_PICK_HEAD").exists(),
            "reftable stores the paused head as a ref"
        );
        assert!(marker_path(&wt.path, "reftable").exists());

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused cherry-pick"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        assert!(git_optional(&wt.path, &["cherry-pick", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_worktree_whose_project_folder_is_missing() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let wt = create(home.path(), &repo_root, "run-moved", "moved project").unwrap();
        let moved = home.path().join("project-moved");
        std::fs::rename(root.path(), &moved).unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0]
                .reason
                .contains("project folder is missing"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        std::fs::rename(&moved, root.path()).unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn cleanup_rechecks_paused_state_after_teardown() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let wt = create(
            home.path(),
            &repo_root,
            "run-teardown-pause",
            "teardown pause",
        )
        .unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let pause_after_teardown = |_: &ManagedWorktree| -> Result<()> {
            std::fs::write(marker_path(&wt.path, "BISECT_LOG"), "git bisect\n").unwrap();
            Ok(())
        };
        let cleanup = clean_managed_entry_with_hook(&entry, true, &[], Some(&pause_after_teardown));
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused bisect"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        std::fs::remove_file(marker_path(&wt.path, "BISECT_LOG")).unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_worktree_with_a_paused_merge() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let branch = git(root.path(), &["branch", "--show-current"]).unwrap();
        let wt = create(home.path(), &repo_root, "run-paused", "paused task").unwrap();
        pause_a_merge(&wt.path, root.path(), &branch);

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused merge"),
            "{cleanup:?}"
        );
        assert!(wt.path.exists());

        assert!(git_optional(&wt.path, &["merge", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!wt.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_task_folder_with_a_paused_merge() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-paused-folder",
            "Paused folder",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let checkout = Path::new(&record.repositories[0].path);
        let branch = git(
            Path::new(&record.repositories[0].source),
            &["branch", "--show-current"],
        )
        .unwrap();
        pause_a_merge(checkout, Path::new(&record.repositories[0].source), &branch);

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused merge"),
            "{cleanup:?}"
        );
        assert!(Path::new(&record.path).exists());

        assert!(git_optional(checkout, &["merge", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!Path::new(&record.path).exists());
    }

    #[test]
    fn force_cleanup_keeps_a_task_folder_whose_project_folder_is_missing() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-moved-folder",
            "Moved folder",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let moved = home.path().join("first-moved");
        std::fs::rename(first.path(), &moved).unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0]
                .reason
                .contains("project folder is missing"),
            "{cleanup:?}"
        );
        assert!(Path::new(&record.path).exists());

        std::fs::rename(&moved, first.path()).unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!Path::new(&record.path).exists());
    }

    #[test]
    fn lists_and_cleans_managed_worktrees_safely() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let merged_wt = create(home.path(), &repo_root, "run-merg", "merged task").unwrap();
        std::fs::write(merged_wt.path.join("merged.txt"), "x\n").unwrap();
        commit_changes(&merged_wt.path, "worker commit")
            .unwrap()
            .unwrap();
        git(
            root.path(),
            &[
                "merge",
                "--no-ff",
                "-q",
                &merged_wt.branch,
                "-m",
                "merge worker",
            ],
        )
        .unwrap();

        let dirty_wt = create(home.path(), &repo_root, "run-dirt", "dirty task").unwrap();
        std::fs::write(dirty_wt.path.join("dirty.txt"), "x\n").unwrap();

        let listed = list_managed(home.path()).unwrap();
        assert_eq!(listed.len(), 2);
        let merged_entry = listed.iter().find(|entry| entry.run == "run-merg").unwrap();
        assert!(!merged_entry.dirty);
        assert!(merged_entry.merged);
        let dirty_entry = listed.iter().find(|entry| entry.run == "run-dirt").unwrap();
        assert!(dirty_entry.dirty);

        let cleanup = clean_managed(home.path(), Some("run-merg-extra"), false, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 1);
        assert!(cleanup.skipped.is_empty());
        assert!(!merged_wt.path.exists());
        assert!(dirty_wt.path.exists());
        let merged_ref = format!("refs/heads/{}", merged_wt.branch);
        assert!(
            git(root.path(), &["show-ref", "--verify", &merged_ref]).is_err(),
            "merged branch is deleted"
        );

        let blocked = clean_managed(home.path(), Some("run-dirt"), false, &[]).unwrap();
        assert!(blocked.removed.is_empty());
        assert_eq!(blocked.skipped.len(), 1);
        assert_eq!(blocked.skipped[0].reason, "dirty");
        assert!(dirty_wt.path.exists());

        let forced = clean_managed(home.path(), None, true, &[]).unwrap();
        assert_eq!(forced.removed.len(), 1);
        assert!(!dirty_wt.path.exists());
        assert!(list_managed(home.path()).unwrap().is_empty());
    }

    #[test]
    fn clean_managed_forces_removal_of_a_clean_initialized_submodule() {
        let temp = tempfile::tempdir().unwrap();
        let source = submodule_source_with_remote(temp.path(), "sub-source");
        let parent = repo_in(temp.path(), "parent");
        add_submodule(&parent, &source);
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(&parent).unwrap();
        let worktree = create(home.path(), &repo_root, "run-sub", "submodule task").unwrap();
        init_submodule(&worktree.path);

        let listed = list_managed(home.path()).unwrap();
        let entry = listed.iter().find(|entry| entry.run == "run-sub").unwrap();
        assert!(!entry.dirty, "{entry:?}");

        let cleanup = clean_managed(home.path(), None, false, &[]).unwrap();
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(cleanup.skipped.is_empty(), "{cleanup:?}");
        assert!(!worktree.path.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_task_folder_with_a_paused_submodule_operation() {
        let temp = tempfile::tempdir().unwrap();
        let source = submodule_source_with_remote(temp.path(), "folder-sub-source");
        let parent = repo_in(temp.path(), "folder-sub-parent");
        add_submodule(&parent, &source);
        let home = tempfile::tempdir().unwrap();
        let plan = plan_task_folder(
            home.path(),
            "run-folder-sub-paused",
            "Folder sub paused",
            &[parent],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let checkout = Path::new(&record.repositories[0].path);
        init_submodule(checkout);
        let submodule = checkout.join("deps/sub");
        let head = git(&submodule, &["rev-parse", "HEAD"]).unwrap();
        assert!(git_optional(&submodule, &["cherry-pick", &head]).is_none());

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let unforced = clean_managed_entry(&entry, false, &[]);
        assert!(unforced.removed.is_empty(), "{unforced:?}");
        assert!(
            unforced.skipped[0].reason.contains("paused cherry-pick"),
            "{unforced:?}"
        );
        let forced = clean_managed_entry(&entry, true, &[]);
        assert!(forced.removed.is_empty(), "{forced:?}");
        assert!(
            forced.skipped[0].reason.contains("submodule deps/sub"),
            "{forced:?}"
        );
        assert!(
            forced.skipped[0].reason.contains("paused cherry-pick"),
            "{forced:?}"
        );
        assert!(Path::new(&record.path).exists());

        assert!(git_optional(&submodule, &["cherry-pick", "--abort"]).is_some());
        let pause_after_teardown = |_: &ManagedWorktree| -> Result<()> {
            let start = git(&submodule, &["rev-parse", "HEAD"]).unwrap();
            assert!(git_optional(&submodule, &["cherry-pick", &start]).is_none());
            Ok(())
        };
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry_with_hook(&entry, true, &[], Some(&pause_after_teardown));
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("paused cherry-pick"),
            "{cleanup:?}"
        );
        assert!(Path::new(&record.path).exists());

        assert!(git_optional(&submodule, &["cherry-pick", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!Path::new(&record.path).exists());
    }

    #[test]
    fn cleanup_reports_the_missing_source_of_an_absent_task_folder_checkout() {
        let home = tempfile::tempdir().unwrap();
        let first = repo();
        let second = repo();
        let plan = plan_task_folder(
            home.path(),
            "run-partial-marker",
            "Partial marker",
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let missing = record.repositories[1].clone();
        git(
            Path::new(&missing.source),
            &["worktree", "remove", "--force", &missing.path],
        )
        .unwrap();
        assert!(!Path::new(&missing.path).exists());
        std::fs::rename(second.path(), home.path().join("second-moved")).unwrap();
        let mut creating = record.clone();
        creating.state = TASK_FOLDER_CREATING.to_string();
        write_task_folder_marker(Path::new(&record.path), &creating).unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(
            cleanup
                .warnings
                .iter()
                .any(|warning| warning.contains("is missing")),
            "{cleanup:?}"
        );
        assert!(!Path::new(&record.path).exists());
    }

    #[test]
    fn task_folder_cleanup_preflights_every_checkout_before_removing_any() {
        let temp = tempfile::tempdir().unwrap();
        let first_source = submodule_source_with_remote(temp.path(), "first-parent-sub-source");
        let first_parent = repo_in(temp.path(), "first-parent");
        add_submodule(&first_parent, &first_source);
        let second_source = submodule_source_with_remote(temp.path(), "second-parent-sub-source");
        let second_parent = repo_in(temp.path(), "second-parent");
        add_submodule(&second_parent, &second_source);
        let home = tempfile::tempdir().unwrap();
        let plan = plan_task_folder(
            home.path(),
            "run-two-checkouts",
            "Two checkouts",
            &[first_parent.clone(), second_parent.clone()],
            None,
        )
        .unwrap();
        let record = create_task_folder(plan).unwrap();
        let first_checkout = Path::new(&record.repositories[0].path);
        let second_checkout = Path::new(&record.repositories[1].path);
        init_submodule(first_checkout);
        init_submodule(second_checkout);
        let second_submodule = second_checkout.join("deps/sub");
        let recorded = git(&second_submodule, &["rev-parse", "HEAD"]).unwrap();
        git(&second_submodule, &["config", "user.email", "test@test"]).unwrap();
        git(&second_submodule, &["config", "user.name", "test"]).unwrap();
        git(&second_submodule, &["config", "commit.gpgsign", "false"]).unwrap();
        git(&second_submodule, &["checkout", "-q", "-b", "local-only"]).unwrap();
        std::fs::write(second_submodule.join("local.txt"), "unpushed\n").unwrap();
        git(&second_submodule, &["add", "local.txt"]).unwrap();
        git(&second_submodule, &["commit", "-q", "-m", "local work"]).unwrap();
        git(
            &second_submodule,
            &["checkout", "-q", "--detach", &recorded],
        )
        .unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("unpushed"),
            "{cleanup:?}"
        );
        assert!(first_checkout.exists());
        assert!(second_checkout.exists());
        assert!(
            git_optional(
                &first_parent,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{}", record.branch),
                ],
            )
            .is_some(),
            "the first checkout branch must survive the refused folder cleanup"
        );
    }

    #[test]
    fn cleanup_detects_a_paused_submodule_with_spaces_and_parentheses_in_its_path() {
        let temp = tempfile::tempdir().unwrap();
        let first_source = submodule_source_with_remote(temp.path(), "first-sub-source");
        let second_source = submodule_source_with_remote(temp.path(), "second-sub-source");
        let parent = repo_in(temp.path(), "parent");
        add_submodule_at(&parent, &first_source, "deps/sub");
        add_submodule_at(&parent, &second_source, "deps/sub (legacy)");
        let home = tempfile::tempdir().unwrap();
        let plan =
            plan_task_folder(home.path(), "run-spaced-sub", "Spaced sub", &[parent], None).unwrap();
        let record = create_task_folder(plan).unwrap();
        let checkout = Path::new(&record.repositories[0].path);
        init_submodule(checkout);
        let legacy = checkout.join("deps/sub (legacy)");
        let head = git(&legacy, &["rev-parse", "HEAD"]).unwrap();
        assert!(git_optional(&legacy, &["cherry-pick", &head]).is_none());

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("deps/sub (legacy)"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0].reason.contains("paused cherry-pick"),
            "{cleanup:?}"
        );
        assert!(Path::new(&record.path).exists());
        assert!(checkout.exists());
    }

    #[test]
    fn force_cleanup_keeps_a_submodule_with_a_paused_operation() {
        let temp = tempfile::tempdir().unwrap();
        let source = submodule_source_with_remote(temp.path(), "sub-source");
        let parent = repo_in(temp.path(), "parent");
        add_submodule(&parent, &source);
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(&parent).unwrap();
        let worktree = create(
            home.path(),
            &repo_root,
            "run-sub-paused",
            "submodule paused",
        )
        .unwrap();
        init_submodule(&worktree.path);
        let submodule = worktree.path.join("deps/sub");
        let head = git(&submodule, &["rev-parse", "HEAD"]).unwrap();
        assert!(git_optional(&submodule, &["cherry-pick", &head]).is_none());

        let preflight = submodule_removal_preflight(&worktree.path).unwrap_err();
        assert!(
            preflight.to_string().contains("paused cherry-pick"),
            "unexpected preflight error: {preflight:#}"
        );
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("submodule deps/sub"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0].reason.contains("paused cherry-pick"),
            "{cleanup:?}"
        );
        assert!(worktree.path.exists());

        assert!(git_optional(&submodule, &["cherry-pick", "--abort"]).is_some());

        git(&submodule, &["config", "user.email", "test@test"]).unwrap();
        git(&submodule, &["config", "user.name", "test"]).unwrap();
        git(&submodule, &["config", "commit.gpgsign", "false"]).unwrap();
        git(&submodule, &["checkout", "-q", "-b", "base"]).unwrap();
        git(&submodule, &["checkout", "-q", "-b", "topic"]).unwrap();
        std::fs::write(submodule.join("a.txt"), "topic\n").unwrap();
        git(&submodule, &["commit", "-q", "-am", "topic"]).unwrap();
        git(&submodule, &["checkout", "-q", "base"]).unwrap();
        std::fs::write(submodule.join("a.txt"), "main\n").unwrap();
        git(&submodule, &["commit", "-q", "-am", "main"]).unwrap();
        git(&submodule, &["checkout", "-q", "topic"]).unwrap();
        assert!(
            git_optional(&submodule, &["rebase", "base"]).is_none(),
            "the submodule rebase must pause on a conflict"
        );
        assert!(marker_path(&submodule, "rebase-merge").exists());

        let preflight = submodule_removal_preflight(&worktree.path).unwrap_err();
        assert!(
            preflight.to_string().contains("paused rebase"),
            "unexpected preflight error: {preflight:#}"
        );
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("submodule deps/sub"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0].reason.contains("paused rebase"),
            "{cleanup:?}"
        );
        assert!(worktree.path.exists());

        assert!(git_optional(&submodule, &["rebase", "--abort"]).is_some());
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!worktree.path.exists());
    }

    #[test]
    fn submodule_removal_preflight_rejects_a_dirty_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let source = submodule_source_with_remote(temp.path(), "sub-source");
        let parent = repo_in(temp.path(), "parent");
        add_submodule(&parent, &source);
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(&parent).unwrap();
        let worktree = create(home.path(), &repo_root, "run-sub", "submodule task").unwrap();
        init_submodule(&worktree.path);
        std::fs::write(worktree.path.join("deps/sub/a.txt"), "local edit\n").unwrap();

        let error = submodule_removal_preflight(&worktree.path).unwrap_err();
        assert!(
            error.to_string().contains("uncommitted"),
            "unexpected preflight error: {error:#}"
        );
        assert!(worktree.path.join("deps/sub/a.txt").exists());
    }

    #[test]
    fn unpushed_submodule_branch_blocks_clean_worktree_removal() {
        let temp = tempfile::tempdir().unwrap();
        let source = submodule_source_with_remote(temp.path(), "sub-source");
        let parent = repo_in(temp.path(), "parent");
        add_submodule(&parent, &source);
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(&parent).unwrap();
        let worktree = create(home.path(), &repo_root, "run-sub", "submodule task").unwrap();
        init_submodule(&worktree.path);
        let submodule = worktree.path.join("deps/sub");
        let recorded = git(&submodule, &["rev-parse", "HEAD"]).unwrap();
        git(&submodule, &["config", "user.email", "test@test"]).unwrap();
        git(&submodule, &["config", "user.name", "test"]).unwrap();
        git(&submodule, &["switch", "-q", "-c", "local-only"]).unwrap();
        std::fs::write(submodule.join("local.txt"), "local commit\n").unwrap();
        git(&submodule, &["add", "local.txt"]).unwrap();
        git(&submodule, &["commit", "-q", "-m", "local only"]).unwrap();
        git(&submodule, &["switch", "--detach", "-q", &recorded]).unwrap();
        assert!(git(&submodule, &["status", "--porcelain"])
            .unwrap()
            .is_empty());

        let cleanup = clean_managed(home.path(), None, false, &[]).unwrap();
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert_eq!(cleanup.skipped.len(), 1, "{cleanup:?}");
        assert!(
            cleanup.skipped[0].reason.contains("unpushed commit"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0]
                .reason
                .starts_with("worktree cleanup refused:"),
            "{cleanup:?}"
        );
        assert!(worktree.path.exists());
    }

    #[test]
    fn unforced_cleanup_keeps_a_hook_file_when_status_hides_untracked() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-hide", "hidden untracked").unwrap();
        let hide_untracked = |entry: &ManagedWorktree| -> Result<()> {
            git(&entry.path, &["config", "status.showUntrackedFiles", "no"])?;
            std::fs::write(entry.path.join("hook-note.txt"), "keep me\n")?;
            Ok(())
        };
        let entry = list_managed(home.path())
            .unwrap()
            .into_iter()
            .find(|entry| entry.run == "run-hide")
            .unwrap();
        let cleanup = clean_managed_entry_with_hook(&entry, false, &[], Some(&hide_untracked));
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert_eq!(cleanup.skipped.len(), 1, "{cleanup:?}");
        assert!(
            cleanup.skipped[0]
                .reason
                .contains("git worktree remove failed"),
            "{cleanup:?}"
        );
        assert_eq!(
            std::fs::read_to_string(worktree.path.join("hook-note.txt")).unwrap(),
            "keep me\n"
        );

        std::fs::remove_file(worktree.path.join("hook-note.txt")).unwrap();
        let entry = list_managed(home.path())
            .unwrap()
            .into_iter()
            .find(|entry| entry.run == "run-hide")
            .unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!worktree.path.exists());
    }

    #[test]
    fn unforced_cleanup_keeps_a_hook_hidden_tracked_edit() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-hook-skip", "hook hidden").unwrap();
        let hide_edit = |entry: &ManagedWorktree| -> Result<()> {
            git(&entry.path, &["update-index", "--skip-worktree", "a.txt"])?;
            std::fs::write(entry.path.join("a.txt"), "hook edit\n")?;
            Ok(())
        };
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry_with_hook(&entry, false, &[], Some(&hide_edit));
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0]
                .reason
                .contains("tracked edits hidden from git status"),
            "{cleanup:?}"
        );
        assert_eq!(
            std::fs::read_to_string(worktree.path.join("a.txt")).unwrap(),
            "hook edit\n"
        );
    }

    #[test]
    fn cleanup_keeps_a_same_size_edit_hidden_by_minimal_stat_config() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-stat", "hidden edit").unwrap();
        let file = worktree.path.join("notes.txt");
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_577_836_800);
        let past_times = std::fs::FileTimes::new().set_modified(past);
        std::fs::write(&file, "aaaa\n").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_times(past_times)
            .unwrap();
        commit_changes(&worktree.path, "notes").unwrap();
        git(root.path(), &["config", "core.checkStat", "minimal"]).unwrap();
        git(root.path(), &["config", "core.trustctime", "false"]).unwrap();
        // Git compares ctime in whole seconds here, so the edit must land in a
        // later second than the stat the commit recorded.
        std::thread::sleep(std::time::Duration::from_millis(1_100));
        let mut handle = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        std::io::Write::write_all(&mut handle, b"bbbb\n").unwrap();
        handle.set_times(past_times).unwrap();
        drop(handle);
        assert!(git(&worktree.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());

        let preflight = submodule_removal_preflight(&worktree.path).unwrap_err();
        assert!(
            preflight.to_string().contains("uncommitted"),
            "unexpected preflight error: {preflight:#}"
        );

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(
            entry.dirty,
            "managed status must see the hidden edit: {entry:?}"
        );
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert_eq!(cleanup.skipped[0].reason, "dirty", "{cleanup:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "bbbb\n");
    }

    #[test]
    fn unforced_cleanup_keeps_an_assume_unchanged_edit() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-assume", "hidden edit").unwrap();
        let file = worktree.path.join("a.txt");
        git(
            &worktree.path,
            &["update-index", "--assume-unchanged", "a.txt"],
        )
        .unwrap();
        std::fs::write(&file, "hidden edit\n").unwrap();
        assert!(git(&worktree.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());

        let preflight = submodule_removal_preflight(&worktree.path).unwrap_err();
        assert!(
            preflight
                .to_string()
                .contains("tracked edits hidden from git status"),
            "unexpected preflight error: {preflight:#}"
        );
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(
            entry.dirty,
            "managed status must see the hidden edit: {entry:?}"
        );
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert_eq!(cleanup.skipped[0].reason, "dirty", "{cleanup:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hidden edit\n");

        std::fs::write(&file, "base\n").unwrap();
        git(
            &worktree.path,
            &["update-index", "--no-assume-unchanged", "a.txt"],
        )
        .unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
    }

    #[test]
    fn unforced_cleanup_keeps_a_skip_worktree_edit() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-skip", "skip edit").unwrap();
        let file = worktree.path.join("a.txt");
        git(
            &worktree.path,
            &["update-index", "--skip-worktree", "a.txt"],
        )
        .unwrap();
        std::fs::write(&file, "hidden skip edit\n").unwrap();
        assert!(git(&worktree.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(
            entry.dirty,
            "managed status must see the skip-worktree edit: {entry:?}"
        );
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert_eq!(cleanup.skipped[0].reason, "dirty", "{cleanup:?}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "hidden skip edit\n"
        );

        std::fs::write(&file, "base\n").unwrap();
        git(
            &worktree.path,
            &["update-index", "--no-skip-worktree", "a.txt"],
        )
        .unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
    }

    #[test]
    fn a_clean_skip_worktree_file_does_not_block_cleanup() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-skip-clean", "clean skip").unwrap();
        git(
            &worktree.path,
            &["update-index", "--skip-worktree", "a.txt"],
        )
        .unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(!entry.dirty, "{entry:?}");
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!worktree.path.exists());
    }

    fn detached_commit(worktree: &Path, file: &str) -> String {
        git(worktree, &["checkout", "--detach"]).unwrap();
        std::fs::write(worktree.join(file), format!("{file}\n")).unwrap();
        git(worktree, &["add", file]).unwrap();
        git(worktree, &["commit", "-q", "-m", "detached commit"]).unwrap();
        git(worktree, &["rev-parse", "HEAD"]).unwrap()
    }

    #[test]
    fn unforced_cleanup_keeps_detached_commits_on_a_new_branch() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-detached", "detached work").unwrap();
        let sha = detached_commit(&worktree.path, "detached.txt");
        let branch = format!("detached-detached-work-{}", &sha[..7]);

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(entry.branch.is_none(), "{entry:?}");
        assert!(!entry.dirty, "{entry:?}");
        assert!(!entry.merged, "{entry:?}");

        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(!worktree.path.exists());
        assert_eq!(
            git(&repo_root, &["rev-parse", &format!("refs/heads/{branch}")]).unwrap(),
            sha
        );
        assert_eq!(
            cleanup.warnings,
            vec![format!(
                "preserved detached commit {} on branch {branch}",
                &sha[..7]
            )]
        );
    }

    #[test]
    fn detached_cleanup_picks_a_free_branch_name() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-taken", "taken name").unwrap();
        let sha = detached_commit(&worktree.path, "taken.txt");
        let taken = format!("detached-taken-name-{}", &sha[..7]);
        let seed = git(&repo_root, &["rev-parse", "HEAD"]).unwrap();
        git(&repo_root, &["branch", &taken, &seed]).unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert_eq!(
            git(&repo_root, &["rev-parse", &format!("refs/heads/{taken}")]).unwrap(),
            seed
        );
        assert_eq!(
            git(&repo_root, &["rev-parse", &format!("refs/heads/{taken}-2")]).unwrap(),
            sha
        );
        assert!(
            cleanup.warnings[0].contains(&format!("{taken}-2")),
            "{cleanup:?}"
        );
    }

    #[test]
    fn detached_cleanup_creates_no_branch_for_a_held_commit() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let _worktree = create(home.path(), &repo_root, "run-held", "held commit").unwrap();
        git(&_worktree.path, &["checkout", "--detach"]).unwrap();
        let before = git(
            &repo_root,
            &["for-each-ref", "--format=%(refname)", "refs/heads"],
        )
        .unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(entry.branch.is_none(), "{entry:?}");
        assert!(entry.merged, "{entry:?}");
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert!(cleanup.warnings.is_empty(), "{cleanup:?}");
        assert_eq!(
            git(
                &repo_root,
                &["for-each-ref", "--format=%(refname)", "refs/heads"]
            )
            .unwrap(),
            before
        );
    }

    #[test]
    fn forced_cleanup_keeps_detached_commits() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(
            home.path(),
            &repo_root,
            "run-force-detached",
            "force detached",
        )
        .unwrap();
        let sha = detached_commit(&worktree.path, "force.txt");
        std::fs::write(worktree.path.join("uncommitted.txt"), "scratch\n").unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(entry.dirty, "{entry:?}");
        let cleanup = clean_managed_entry(&entry, true, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert_eq!(
            git(
                &repo_root,
                &[
                    "rev-parse",
                    &format!("refs/heads/detached-force-detached-{}", &sha[..7])
                ]
            )
            .unwrap(),
            sha
        );
    }

    #[test]
    fn a_commit_made_by_teardown_on_a_detached_head_is_preserved() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let _worktree = create(
            home.path(),
            &repo_root,
            "run-hook-detached",
            "hook detached",
        )
        .unwrap();
        git(&_worktree.path, &["checkout", "--detach"]).unwrap();
        let hook_sha = std::cell::RefCell::new(None);
        let hook = |entry: &ManagedWorktree| -> Result<()> {
            std::fs::write(entry.path.join("hook.txt"), "hook\n")?;
            git(&entry.path, &["add", "hook.txt"])?;
            git(&entry.path, &["commit", "-q", "-m", "hook commit"])?;
            *hook_sha.borrow_mut() = Some(git(&entry.path, &["rev-parse", "HEAD"])?);
            Ok(())
        };
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry_with_hook(&entry, false, &[], Some(&hook));
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        let sha = hook_sha.into_inner().expect("hook committed");
        let heads = git(
            &repo_root,
            &[
                "for-each-ref",
                "--format=%(refname:short) %(objectname)",
                "refs/heads",
            ],
        )
        .unwrap();
        let row = heads
            .lines()
            .find(|line| line.starts_with("detached-hook-detached-"))
            .unwrap_or_else(|| panic!("no preserved branch in {heads}"));
        let (branch, oid) = row.split_once(' ').unwrap();
        assert_eq!(oid, sha, "preserved {branch} points at the hook commit");
        assert!(branch.ends_with(&sha[..7]), "{branch}");
    }

    #[test]
    fn a_broken_ref_still_keeps_the_detached_commit() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-broken", "broken ref").unwrap();
        let sha = detached_commit(&worktree.path, "broken.txt");
        std::fs::write(
            repo_root.join(".git/refs/heads/broken"),
            format!("{}\n", "1".repeat(40)),
        )
        .unwrap();

        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert_eq!(
            git(
                &repo_root,
                &[
                    "rev-parse",
                    &format!("refs/heads/detached-broken-ref-{}", &sha[..7])
                ]
            )
            .unwrap(),
            sha
        );
    }

    #[test]
    fn submodule_hidden_tracked_edit_blocks_unforced_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let source = submodule_source_with_remote(temp.path(), "sub-source");
        let parent = repo_in(temp.path(), "parent");
        add_submodule(&parent, &source);
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(&parent).unwrap();
        let worktree = create(
            home.path(),
            &repo_root,
            "run-sub-hidden",
            "submodule hidden",
        )
        .unwrap();
        init_submodule(&worktree.path);
        let submodule = worktree.path.join("deps/sub");
        let file = submodule.join("a.txt");
        git(&submodule, &["update-index", "--assume-unchanged", "a.txt"]).unwrap();
        std::fs::write(&file, "hidden submodule edit\n").unwrap();
        assert!(git(&submodule, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        assert!(git(&worktree.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());

        let preflight = submodule_removal_preflight(&worktree.path).unwrap_err();
        assert!(
            preflight
                .to_string()
                .contains("submodule deps/sub has tracked edits hidden from git status"),
            "unexpected preflight error: {preflight:#}"
        );
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        assert!(
            !entry.dirty,
            "a submodule hidden edit stays hidden from parent status: {entry:?}"
        );
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert!(cleanup.removed.is_empty(), "{cleanup:?}");
        assert!(
            cleanup.skipped[0]
                .reason
                .starts_with("worktree cleanup refused:"),
            "{cleanup:?}"
        );
        assert!(
            cleanup.skipped[0].reason.contains("submodule deps/sub"),
            "{cleanup:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "hidden submodule edit\n"
        );

        std::fs::write(&file, "base\n").unwrap();
        git(
            &submodule,
            &["update-index", "--no-assume-unchanged", "a.txt"],
        )
        .unwrap();
        let entry = list_managed(home.path()).unwrap().pop().unwrap();
        let cleanup = clean_managed_entry(&entry, false, &[]);
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
    }

    #[cfg(unix)]
    #[test]
    fn hidden_tracked_edits_detect_mode_and_symlink_changes() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = repo();
        std::fs::write(root.path().join("run.sh"), "#!/bin/sh\necho ok\n").unwrap();
        std::fs::set_permissions(
            root.path().join("run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink("a.txt", root.path().join("link")).unwrap();
        git(root.path(), &["add", "run.sh", "link"]).unwrap();
        git(root.path(), &["commit", "-q", "-m", "mode and symlink"]).unwrap();

        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let worktree = create(home.path(), &repo_root, "run-mode", "hidden mode").unwrap();
        git(
            &worktree.path,
            &["update-index", "--skip-worktree", "run.sh"],
        )
        .unwrap();
        git(
            &worktree.path,
            &["update-index", "--assume-unchanged", "link"],
        )
        .unwrap();

        std::fs::set_permissions(
            worktree.path.join("run.sh"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(git(&worktree.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        let scan = hidden_tracked_edits(&worktree.path, HiddenEditMode::Cleanup).unwrap();
        assert_eq!(scan.paths, vec!["run.sh".to_string()], "{scan:?}");
        assert!(scan.complete);

        std::fs::set_permissions(
            worktree.path.join("run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::remove_file(worktree.path.join("link")).unwrap();
        symlink("README.md", worktree.path.join("link")).unwrap();
        assert!(git(&worktree.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        let scan = hidden_tracked_edits(&worktree.path, HiddenEditMode::Cleanup).unwrap();
        assert_eq!(scan.paths, vec!["link".to_string()], "{scan:?}");
        assert!(scan.complete);

        std::fs::remove_file(worktree.path.join("link")).unwrap();
        symlink("a.txt", worktree.path.join("link")).unwrap();
        let scan = hidden_tracked_edits(&worktree.path, HiddenEditMode::Cleanup).unwrap();
        assert!(scan.paths.is_empty(), "{scan:?}");
        assert!(scan.complete);
    }

    #[test]
    fn cleans_clean_unmerged_worktrees_only_when_the_branch_has_a_pr() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let shipped = create(home.path(), &repo_root, "run-ship", "shipped task").unwrap();
        std::fs::write(shipped.path.join("shipped.txt"), "x\n").unwrap();
        commit_changes(&shipped.path, "worker commit")
            .unwrap()
            .unwrap();
        let unshipped = create(home.path(), &repo_root, "run-keep", "unshipped task").unwrap();
        std::fs::write(unshipped.path.join("unshipped.txt"), "x\n").unwrap();
        commit_changes(&unshipped.path, "worker commit")
            .unwrap()
            .unwrap();

        let cleanup = clean_managed(
            home.path(),
            None,
            false,
            std::slice::from_ref(&shipped.branch),
        )
        .unwrap();
        assert_eq!(cleanup.removed.len(), 1);
        assert_eq!(
            cleanup.removed[0].branch.as_deref(),
            Some(shipped.branch.as_str())
        );
        assert!(!shipped.path.exists());
        assert!(unshipped.path.exists(), "a branch without a PR is kept");
        assert_eq!(cleanup.skipped.len(), 1);
        assert_eq!(
            cleanup.skipped[0].reason,
            "branch is not merged and has no opened PR"
        );
        let shipped_ref = format!("refs/heads/{}", shipped.branch);
        assert!(
            git(root.path(), &["show-ref", "--verify", &shipped_ref]).is_err(),
            "the local shipped branch is deleted after the worktree is removed"
        );
    }

    #[test]
    fn a_moved_project_root_prefers_the_repository_root() {
        let root = repo();
        let home = tempfile::tempdir().unwrap();
        let repo_root = repo_root(root.path()).unwrap();
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            moved_project_root(plain.path()).unwrap(),
            Some(plain.path().to_path_buf())
        );
        let linked = create(home.path(), &repo_root, "run-move-root", "move root").unwrap();
        assert_eq!(
            moved_project_root(&linked.path).unwrap().as_deref(),
            Some(repo_root.as_path())
        );
        let broken = tempfile::tempdir().unwrap();
        std::fs::write(broken.path().join(".git"), "gitdir: /nonexistent\n").unwrap();
        assert!(moved_project_root(broken.path()).is_err());
        remove(&linked).unwrap();
    }

    #[test]
    fn project_identity_root_is_none_outside_git() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(project_identity_root(dir.path()), None);
    }

    #[test]
    fn git_markers_cover_the_root_and_its_ancestors() {
        let outer = tempfile::tempdir().unwrap();
        let cwd = outer.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        assert!(!has_git_marker(&cwd));
        std::fs::create_dir(outer.path().join(".git")).unwrap();
        assert!(has_git_marker(&cwd));
        std::fs::remove_dir(outer.path().join(".git")).unwrap();
        std::fs::create_dir(cwd.join(".git")).unwrap();
        assert!(has_git_marker(&cwd));
    }

    #[test]
    fn a_stored_non_git_root_refreshes_inside_a_repository() {
        let outer = tempfile::tempdir().unwrap();
        let cwd = outer.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_text = cwd.to_string_lossy().to_string();
        assert!(!project_root_needs_refresh(&cwd, Some(&cwd_text)));
        std::fs::create_dir(outer.path().join(".git")).unwrap();
        assert!(project_root_needs_refresh(&cwd, Some(&cwd_text)));
        std::fs::create_dir(cwd.join(".git")).unwrap();
        assert!(!project_root_needs_refresh(&cwd, Some(&cwd_text)));
    }

    #[test]
    fn non_git_directories_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        assert!(repo_root(root.path()).is_err());
    }

    #[test]
    fn submodule_auto_memory_identity_uses_the_checkout_and_its_worktrees() {
        let submodule_source = repo();
        let parent = repo();
        git(
            parent.path(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                submodule_source.path().to_str().unwrap(),
                "deps/sub",
            ],
        )
        .unwrap();
        git(parent.path(), &["commit", "-q", "-m", "submodule"]).unwrap();

        let submodule = parent.path().join("deps/sub");
        let identity = auto_memory_identity_root(&submodule).unwrap();
        assert_eq!(identity, std::fs::canonicalize(&submodule).unwrap());

        let worktree_home = tempfile::tempdir().unwrap();
        let worktree = worktree_home.path().join("sub-wt");
        git(
            &submodule,
            &["worktree", "add", "-q", worktree.to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(auto_memory_identity_root(&worktree), Some(identity));
    }

    #[test]
    fn submodule_common_dir_detection_handles_linked_superproject_worktrees() {
        assert!(is_submodule_common_dir(Path::new(
            "/repo/.git/modules/deps/sub"
        )));
        assert!(is_submodule_common_dir(Path::new(
            "/repo/.git/worktrees/super-wt/modules/deps/sub"
        )));
        assert!(!is_submodule_common_dir(Path::new("/repo/.git")));
        assert!(!is_submodule_common_dir(Path::new(
            "/repo/.git/worktrees/super-wt"
        )));
        assert!(!is_submodule_common_dir(Path::new(
            "/repo/modules/deps/sub"
        )));
    }
}
