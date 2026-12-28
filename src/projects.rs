//! Recent projects derived from the thread list. Worktrees of one repository
//! share a project root, so the list matches how a user thinks about a repo
//! rather than how many checkout directories exist on disk.

use crate::store::BatonStore;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 200;

/// What a thread's workspace folder looks like on disk right now. A deleted
/// folder, a path that is not a directory, or a drive that is gone cannot
/// hold a turn and pauses sending for recovery. A folder this process cannot
/// read is left to the provider's own error, matching T3's unreachable-folder
/// rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFolder {
    Ready,
    Missing,
    NotADirectory,
    Unreadable,
}

impl WorkspaceFolder {
    pub fn is_missing(self) -> bool {
        matches!(
            self,
            WorkspaceFolder::Missing | WorkspaceFolder::NotADirectory
        )
    }
}

pub fn workspace_folder(path: &Path) -> WorkspaceFolder {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => WorkspaceFolder::Ready,
        Ok(_) => WorkspaceFolder::NotADirectory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => WorkspaceFolder::Missing,
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
            WorkspaceFolder::NotADirectory
        }
        Err(_) => WorkspaceFolder::Unreadable,
    }
}

/// Resolves a directory to the root a project registration should store. A
/// linked worktree resolves to the main repository root; a directory outside
/// Git stays itself.
pub fn add_root(path: &Path) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .with_context(|| format!("cannot resolve project path {}", path.display()))?;
    if !canonical.is_dir() {
        bail!("project path is not a directory: {}", canonical.display());
    }
    Ok(crate::worktree::project_identity_root(&canonical).unwrap_or(canonical))
}

/// The directory a clone URL suggests when `--path` is omitted. HTTPS, SSH,
/// and local paths all use the last nonempty segment, with a trailing `.git`
/// removed.
pub fn clone_name(url: &str) -> Result<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let segment = trimmed
        .rsplit(['/', ':'])
        .find(|segment| !segment.is_empty())
        .unwrap_or_default();
    let name = segment.strip_suffix(".git").unwrap_or(segment);
    if name.is_empty() || name == "." || name == ".." {
        bail!("cannot derive a directory name from {url}; pass --path");
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        bail!("cannot derive a safe directory name from {url}; pass --path");
    }
    Ok(name.to_string())
}

/// Clones a repository without a shell, with a bounded wait. The destination
/// must not exist. A failed or timed-out clone removes only the directory git
/// created for this attempt.
pub fn clone_repo(url: &str, destination: &Path, timeout: Duration) -> Result<PathBuf> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
        bail!("invalid clone URL");
    }
    if destination.exists() {
        bail!("destination already exists: {}", destination.display());
    }
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("cannot create {}", parent.display()))?;
    let mut child = std::process::Command::new("git")
        .arg("clone")
        .arg("--")
        .arg(url)
        .arg(destination)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("cannot start git clone")?;
    let stderr = child.stderr.take().map(|pipe| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut bytes = Vec::new();
            let _ = pipe.take(8192).read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).trim().to_string()
        })
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait().context("cannot wait for git clone")? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                if destination.exists() {
                    let _ = std::fs::remove_dir_all(destination);
                }
                if let Some(reader) = stderr {
                    let _ = reader.join();
                }
                bail!("git clone timed out after {} seconds", timeout.as_secs());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let error = stderr
        .and_then(|reader| reader.join().ok())
        .filter(|text| !text.is_empty());
    if !status.success() {
        if destination.exists() {
            let _ = std::fs::remove_dir_all(destination);
        }
        bail!(
            "git clone failed{}",
            error.map(|text| format!(": {text}")).unwrap_or_default()
        );
    }
    std::fs::canonicalize(destination)
        .with_context(|| format!("cannot resolve {}", destination.display()))
}

/// The default parent-relative destination for a clone.
pub fn clone_destination(url: &str, cwd: &Path) -> Result<PathBuf> {
    Ok(cwd.join(clone_name(url)?))
}

/// A folder typed or picked in the browser choose-project form after `~` and
/// relative-name resolution. `will_create` means the folder does not exist yet
/// and the create step should make it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectChoice {
    pub path: PathBuf,
    pub name: String,
    pub exists: bool,
    pub will_create: bool,
    pub is_git: bool,
}

/// Resolves the choose-project input. A bare name resolves under
/// `~/Projects`; `~` and `~/...` expand to the home directory; anything else
/// is an absolute path. `..` segments, the filesystem root, and a file in the
/// way are refused with a message the browser can show as typed.
pub fn resolve_choice(home: &Path, input: &str) -> Result<ProjectChoice, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter a project folder path".to_string());
    }
    if input.chars().any(char::is_control) {
        return Err("Project folder cannot contain control characters".to_string());
    }
    if input == "." || input == ".." {
        return Err("Enter a project folder path or name".to_string());
    }
    let raw = Path::new(input);
    if raw
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("Project folder cannot contain ..".to_string());
    }
    let path = if input == "~" {
        home.to_path_buf()
    } else if let Some(rest) = input.strip_prefix("~/") {
        home.join(rest)
    } else if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        home.join("Projects").join(raw)
    };
    if path.parent().is_none() {
        return Err("Choose a folder below the filesystem root".to_string());
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "Choose a folder with a name".to_string())?;
    if path.exists() {
        if !path.is_dir() {
            return Err(format!("{} is a file, not a folder", path.display()));
        }
        let canonical = path
            .canonicalize()
            .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
        let is_git = canonical.join(".git").exists();
        return Ok(ProjectChoice {
            path: canonical,
            name,
            exists: true,
            will_create: false,
            is_git,
        });
    }
    let mut ancestor = path.parent();
    while let Some(candidate) = ancestor {
        if candidate.exists() {
            if !candidate.is_dir() {
                return Err(format!("{} is a file, not a folder", candidate.display()));
            }
            break;
        }
        ancestor = candidate.parent();
    }
    Ok(ProjectChoice {
        path,
        name,
        exists: false,
        will_create: true,
        is_git: false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectConfigSummary {
    Missing,
    Invalid,
    Ready {
        commands: usize,
        teardown: usize,
        sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub root: String,
    pub name: String,
    pub threads: usize,
    pub last_active: String,
    pub latest_thread: Option<String>,
    pub latest_title: Option<String>,
    pub config: ProjectConfigSummary,
    pub trusted: bool,
    pub missing: bool,
}

/// Groups every stored thread under its repository identity root and merges
/// registered projects that have no thread yet. The store returns threads
/// newest first, so the first thread of a group supplies its latest activity
/// and the thread a picker opens.
pub fn list(store: &BatonStore, limit: usize) -> Result<Vec<ProjectRow>> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let mut groups: std::collections::HashMap<String, ProjectRow> =
        std::collections::HashMap::new();
    for thread in store.list_threads_all(None)? {
        let root = thread
            .project_root
            .clone()
            .or_else(|| {
                crate::worktree::project_identity_root(std::path::Path::new(&thread.cwd))
                    .map(|path| path.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| thread.cwd.clone());
        let name = project_name(&root);
        let entry = groups.entry(root.clone()).or_insert_with(|| ProjectRow {
            name,
            root,
            threads: 0,
            last_active: String::new(),
            latest_thread: None,
            latest_title: None,
            config: ProjectConfigSummary::Missing,
            trusted: false,
            missing: false,
        });
        entry.threads += 1;
        if entry.latest_thread.is_none() {
            entry.latest_thread = Some(thread.id);
            entry.latest_title = Some(thread.title);
            entry.last_active = thread.updated_at;
        }
    }
    for project in store.list_projects()? {
        if let Some(entry) = groups.get_mut(&project.root) {
            if project.last_opened_at > entry.last_active {
                entry.last_active = project.last_opened_at;
            }
            continue;
        }
        groups.insert(
            project.root.clone(),
            ProjectRow {
                root: project.root.clone(),
                name: project.name.clone(),
                threads: 0,
                last_active: project.last_opened_at.clone(),
                latest_thread: None,
                latest_title: None,
                config: ProjectConfigSummary::Missing,
                trusted: false,
                missing: false,
            },
        );
    }
    for (root, _, trusted_at) in store.list_project_trust()? {
        if let Some(entry) = groups.get_mut(&root) {
            if trusted_at > entry.last_active {
                entry.last_active = trusted_at;
            }
            continue;
        }
        groups.insert(
            root.clone(),
            ProjectRow {
                name: project_name(&root),
                root,
                threads: 0,
                last_active: trusted_at,
                latest_thread: None,
                latest_title: None,
                config: ProjectConfigSummary::Missing,
                trusted: false,
                missing: false,
            },
        );
    }
    let mut rows: Vec<ProjectRow> = groups.into_values().collect();
    rows.sort_by(|left, right| {
        right
            .last_active
            .cmp(&left.last_active)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.root.cmp(&right.root))
    });
    rows.truncate(limit);
    for row in &mut rows {
        row.missing = workspace_folder(std::path::Path::new(&row.root)).is_missing();
        let path = crate::project_config::config_path(std::path::Path::new(&row.root));
        match crate::project_config::read_trust(std::path::Path::new(&row.root)) {
            Ok(Some(trust)) => {
                row.trusted = store.project_trust_digest(&row.root)?.as_deref()
                    == Some(trust.sha256.as_str());
                row.config = ProjectConfigSummary::Ready {
                    commands: trust.setup.len(),
                    teardown: trust.teardown.len(),
                    sha256: trust.sha256,
                };
            }
            Ok(None) => {
                row.config = ProjectConfigSummary::Missing;
            }
            Err(_) => {
                row.config = match std::fs::symlink_metadata(&path) {
                    Ok(_) => ProjectConfigSummary::Invalid,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        ProjectConfigSummary::Missing
                    }
                    Err(_) => ProjectConfigSummary::Invalid,
                };
            }
        }
    }
    Ok(rows)
}

pub fn project_name(root: &str) -> String {
    std::path::Path::new(root)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| root.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewThread;
    use crate::types::ProviderId;
    use std::path::Path;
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

    fn repo() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]);
        let hooks = root.path().join(".git").join("baton-test-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        git(
            root.path(),
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        git(root.path(), &["config", "commit.gpgsign", "false"]);
        git(root.path(), &["config", "user.email", "test@test"]);
        git(root.path(), &["config", "user.name", "test"]);
        std::fs::write(root.path().join("a.txt"), "base\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-q", "-m", "init"]);
        root
    }

    fn thread(store: &BatonStore, title: &str, cwd: &Path) -> String {
        store
            .create_thread(NewThread {
                title: title.to_string(),
                cwd: cwd.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap()
            .id
    }

    #[test]
    fn groups_worktrees_under_one_project_and_orders_by_recent_activity() {
        let repo = repo();
        let parent = tempfile::tempdir().unwrap();
        let worktree = parent.path().join("worktree");
        git(
            repo.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "baton-test",
                worktree.to_str().unwrap(),
            ],
        );
        let other = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();

        let older = thread(&store, "older", repo.path());
        // Thread rows stamp whole milliseconds. Two projects created inside the
        // same millisecond tie on last activity, and the list then orders them
        // by name, so give each project a strictly later stamp than the one
        // before it and keep this test about recency.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let other_thread = thread(&store, "other", other.path());
        std::thread::sleep(std::time::Duration::from_millis(5));
        let newer = thread(&store, "newer", &worktree);

        let rows = list(&store, 10).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(
            Path::new(&rows[0].root),
            repo.path().canonicalize().unwrap(),
            "the repo root is canonical"
        );
        assert_eq!(rows[0].threads, 2, "the worktree shares the repo project");
        assert_eq!(rows[0].latest_thread.as_deref(), Some(newer.as_str()));
        assert_eq!(rows[0].latest_title.as_deref(), Some("newer"));
        assert_eq!(rows[1].root, other.path().to_string_lossy());
        assert_eq!(
            rows[1].latest_thread.as_deref(),
            Some(other_thread.as_str())
        );
        assert_eq!(rows[1].threads, 1);

        let limited = list(&store, 1).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].latest_thread.as_deref(), Some(newer.as_str()));

        // A cleaned linked worktree loses its directory, but its thread keeps
        // the repository identity stored when the thread was created.
        git(
            repo.path(),
            &["worktree", "remove", "--force", worktree.to_str().unwrap()],
        );
        assert!(!worktree.exists());
        let after_cleanup = list(&store, 10).unwrap();
        assert_eq!(after_cleanup.len(), 2, "{after_cleanup:?}");
        assert_eq!(
            after_cleanup[0].latest_thread.as_deref(),
            Some(newer.as_str())
        );
        assert_eq!(after_cleanup[0].threads, 2);
        let _ = older;
    }

    #[test]
    fn registered_projects_appear_without_threads_and_merge_with_threads() {
        let registered = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let root = registered.path().to_string_lossy().to_string();
        store
            .upsert_project(&root, "registered", "2026-01-01T00:00:00.000Z")
            .unwrap();

        let rows = list(&store, 10).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].threads, 0);
        assert_eq!(rows[0].latest_thread, None);
        assert_eq!(rows[0].latest_title, None);
        assert_eq!(rows[0].last_active, "2026-01-01T00:00:00.000Z");

        let thread = thread(&store, "registered thread", registered.path());
        let rows = list(&store, 10).unwrap();
        assert_eq!(rows.len(), 1, "the thread joins the registered project");
        assert_eq!(rows[0].threads, 1);
        assert_eq!(rows[0].latest_thread.as_deref(), Some(thread.as_str()));
        assert!(
            rows[0].last_active.as_str() > "2026-01-01T00:00:00.000Z",
            "the newer thread activity wins"
        );
    }

    #[test]
    fn a_missing_or_file_project_root_is_marked_missing() {
        let store = BatonStore::memory().unwrap();
        let present = tempfile::tempdir().unwrap();
        let gone = tempfile::tempdir().unwrap();
        let gone_path = gone.path().to_path_buf();
        drop(gone);
        let holder = tempfile::tempdir().unwrap();
        let file_path = holder.path().join("notes.txt");
        std::fs::write(&file_path, "not a folder\n").unwrap();

        thread(&store, "present", present.path());
        thread(&store, "gone", &gone_path);
        thread(&store, "file", &file_path);

        let rows = list(&store, 10).unwrap();
        let row = |root: &Path| {
            rows.iter()
                .find(|row| row.root == root.to_string_lossy())
                .unwrap_or_else(|| panic!("no row for {}", root.display()))
        };
        assert_eq!(workspace_folder(present.path()), WorkspaceFolder::Ready);
        assert!(!row(present.path()).missing);
        assert_eq!(workspace_folder(&gone_path), WorkspaceFolder::Missing);
        assert!(row(&gone_path).missing);
        assert_eq!(workspace_folder(&file_path), WorkspaceFolder::NotADirectory);
        assert!(row(&file_path).missing);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_config_symlink_is_invalid_not_missing() {
        use std::os::unix::fs::symlink;
        let project = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        symlink(
            project.path().join("missing-target.json"),
            project.path().join(crate::project_config::CONFIG_FILE),
        )
        .unwrap();
        thread(&store, "symlink project", project.path());

        let rows = list(&store, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].config, ProjectConfigSummary::Invalid);
        assert!(!rows[0].trusted);
    }

    #[test]
    fn clone_name_handles_common_repository_urls() {
        assert_eq!(
            clone_name("https://github.com/owner/repo.git").unwrap(),
            "repo"
        );
        assert_eq!(clone_name("git@github.com:owner/repo.git").unwrap(), "repo");
        assert_eq!(clone_name("/tmp/local/repo").unwrap(), "repo");
        assert_eq!(
            clone_name("https://github.com/owner/repo.git/").unwrap(),
            "repo"
        );
        assert!(clone_name("https://host/../").is_err());
    }

    #[test]
    fn clone_repo_clones_a_local_repository_and_cleans_a_failure() {
        let source = tempfile::tempdir().unwrap();
        git(source.path(), &["init", "-q"]);
        git(source.path(), &["config", "user.email", "test@test"]);
        git(source.path(), &["config", "user.name", "test"]);
        std::fs::write(source.path().join("README.md"), "clone\n").unwrap();
        git(source.path(), &["add", "README.md"]);
        git(source.path(), &["commit", "-qm", "init"]);

        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("cloned");
        let cloned = clone_repo(
            source.path().to_str().unwrap(),
            &dest,
            Duration::from_secs(30),
        )
        .unwrap();
        assert_eq!(cloned, dest.canonicalize().unwrap());
        assert_eq!(
            std::fs::read_to_string(dest.join("README.md")).unwrap(),
            "clone\n"
        );
        assert!(clone_repo(
            source.path().to_str().unwrap(),
            &dest,
            Duration::from_secs(30)
        )
        .is_err());

        let failed = root.path().join("failed");
        assert!(clone_repo(
            root.path().to_str().unwrap(),
            &failed,
            Duration::from_secs(30)
        )
        .is_err());
        assert!(!failed.exists());
    }

    #[test]
    fn clone_repo_refuses_an_option_like_url() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("destination");
        let error =
            clone_repo("--upload-pack=evil", &destination, Duration::from_secs(5)).unwrap_err();
        assert!(error.to_string().contains("invalid clone URL"));
    }

    #[test]
    fn an_empty_store_returns_no_projects() {
        let store = BatonStore::memory().unwrap();
        assert!(list(&store, 10).unwrap().is_empty());
    }

    #[test]
    fn choose_project_resolves_names_home_paths_and_refuses_traversal() {
        let home = tempfile::tempdir().unwrap();
        let existing = home.path().join("Projects").join("existing");
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::create_dir_all(existing.join(".git")).unwrap();

        let named = resolve_choice(home.path(), "existing").unwrap();
        assert_eq!(named.path, existing.canonicalize().unwrap());
        assert!(named.exists);
        assert!(!named.will_create);
        assert!(named.is_git);
        assert_eq!(named.name, "existing");

        let fresh = resolve_choice(home.path(), "fresh-app").unwrap();
        assert_eq!(fresh.path, home.path().join("Projects").join("fresh-app"));
        assert!(!fresh.exists);
        assert!(fresh.will_create);
        assert_eq!(fresh.name, "fresh-app");

        let absolute = home.path().join("elsewhere");
        let typed = resolve_choice(home.path(), absolute.to_str().unwrap()).unwrap();
        assert_eq!(typed.path, absolute);
        assert!(typed.will_create);

        let tilde = resolve_choice(home.path(), "~/Projects/existing").unwrap();
        assert_eq!(tilde.path, existing.canonicalize().unwrap());
        assert!(tilde.exists);

        let home_tilde = resolve_choice(home.path(), "~").unwrap();
        assert_eq!(home_tilde.path, home.path().canonicalize().unwrap());
        assert!(home_tilde.exists);

        let file = home.path().join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(resolve_choice(home.path(), file.to_str().unwrap())
            .unwrap_err()
            .contains("is a file, not a folder"));
        assert!(resolve_choice(home.path(), "../escape")
            .unwrap_err()
            .contains(".."));
        assert!(resolve_choice(home.path(), "/").unwrap_err().contains("root"));
        assert!(resolve_choice(home.path(), "  ").unwrap_err().contains("Enter"));
    }
}
