//! Recent projects derived from the thread list. Worktrees of one repository
//! share a project root, so the list matches how a user thinks about a repo
//! rather than how many checkout directories exist on disk.

use crate::store::BatonStore;
use anyhow::Result;

pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub root: String,
    pub name: String,
    pub threads: usize,
    pub last_active: String,
    pub latest_thread: String,
    pub latest_title: String,
}

/// Groups every stored thread under its repository identity root. The store
/// returns threads newest first, so the first thread of each group supplies
/// the latest activity and the thread a picker opens.
pub fn list(store: &BatonStore, limit: usize) -> Result<Vec<ProjectRow>> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let threads = store.list_threads_all(None)?;
    let mut rows: Vec<ProjectRow> = Vec::new();
    let mut positions: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for thread in threads {
        let root = thread
            .project_root
            .clone()
            .or_else(|| {
                crate::worktree::project_identity_root(std::path::Path::new(&thread.cwd))
                    .map(|path| path.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| thread.cwd.clone());
        if let Some(position) = positions.get(&root).copied() {
            rows[position].threads += 1;
            continue;
        }
        if rows.len() == limit {
            continue;
        }
        positions.insert(root.clone(), rows.len());
        rows.push(ProjectRow {
            name: project_name(&root),
            root,
            threads: 1,
            last_active: thread.updated_at,
            latest_thread: thread.id,
            latest_title: thread.title,
        });
    }
    Ok(rows)
}

fn project_name(root: &str) -> String {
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
        let other_thread = thread(&store, "other", other.path());
        let newer = thread(&store, "newer", &worktree);

        let rows = list(&store, 10).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(
            Path::new(&rows[0].root),
            repo.path().canonicalize().unwrap(),
            "the repo root is canonical"
        );
        assert_eq!(rows[0].threads, 2, "the worktree shares the repo project");
        assert_eq!(rows[0].latest_thread, newer);
        assert_eq!(rows[0].latest_title, "newer");
        assert_eq!(rows[1].root, other.path().to_string_lossy());
        assert_eq!(rows[1].latest_thread, other_thread);
        assert_eq!(rows[1].threads, 1);

        let limited = list(&store, 1).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].latest_thread, newer);

        // A cleaned linked worktree loses its directory, but its thread keeps
        // the repository identity stored when the thread was created.
        git(
            repo.path(),
            &["worktree", "remove", "--force", worktree.to_str().unwrap()],
        );
        assert!(!worktree.exists());
        let after_cleanup = list(&store, 10).unwrap();
        assert_eq!(after_cleanup.len(), 2, "{after_cleanup:?}");
        assert_eq!(after_cleanup[0].latest_thread, newer);
        assert_eq!(after_cleanup[0].threads, 2);
        let _ = older;
    }

    #[test]
    fn an_empty_store_returns_no_projects() {
        let store = BatonStore::memory().unwrap();
        assert!(list(&store, 10).unwrap().is_empty());
    }
}
