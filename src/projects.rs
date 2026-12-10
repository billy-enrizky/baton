//! Recent projects derived from the thread list. Worktrees of one repository
//! share a project root, so the list matches how a user thinks about a repo
//! rather than how many checkout directories exist on disk.

use crate::store::BatonStore;
use anyhow::Result;

pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 200;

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
    fn an_empty_store_returns_no_projects() {
        let store = BatonStore::memory().unwrap();
        assert!(list(&store, 10).unwrap().is_empty());
    }
}
