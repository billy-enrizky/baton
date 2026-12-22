//! Remembers the last terminal pane per thread so ctrl+g can reopen it after
//! a restart. The launch fields and a bounded plaintext scrollback are kept;
//! the pane's environment is never written.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

const MAX_RECORDS: usize = 32;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FIELD_BYTES: usize = 4096;
const MAX_ARGS: usize = 32;
/// The most history a reopen record carries. The live pane keeps more, but a
/// recovery snapshot trades depth for a small, quick-to-load home file.
pub const MAX_SCROLLBACK_BYTES: usize = 16 * 1024;
pub const MAX_SCROLLBACK_LINES: usize = 200;

/// Where a pane's environment came from. Only this reference is written; the
/// values are read again from the current config when the pane reopens.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalEnvironmentSource {
    #[default]
    None,
    ConfigShell,
    ConfigAgent {
        id: String,
    },
    Project {
        root: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalRecord {
    pub thread_id: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub split: bool,
    #[serde(default)]
    pub environment: TerminalEnvironmentSource,
    #[serde(default)]
    pub scrollback: String,
    #[serde(default)]
    pub updated_at: i64,
}

pub fn panes_path(home: &Path) -> PathBuf {
    home.join("terminal-panes.json")
}

fn valid_environment(source: &TerminalEnvironmentSource) -> bool {
    match source {
        TerminalEnvironmentSource::None | TerminalEnvironmentSource::ConfigShell => true,
        TerminalEnvironmentSource::ConfigAgent { id } => {
            id.len() <= 128 && crate::config::is_safe_terminal_agent_id(id)
        }
        TerminalEnvironmentSource::Project { root } => {
            !root.is_empty() && root.len() <= MAX_FIELD_BYTES && !root.chars().any(char::is_control)
        }
    }
}

fn valid_scrollback(text: &str) -> bool {
    text.len() <= MAX_SCROLLBACK_BYTES
        && text.lines().count() <= MAX_SCROLLBACK_LINES
        && text
            .chars()
            .all(|ch| ch == '\n' || ch == '\t' || !ch.is_control())
}

fn valid(record: &TerminalRecord) -> bool {
    !record.thread_id.is_empty()
        && record.thread_id.len() <= 128
        && !record.program.is_empty()
        && record.program.len() <= MAX_FIELD_BYTES
        && record.cwd.len() <= MAX_FIELD_BYTES
        && record.args.len() <= MAX_ARGS
        && record.args.iter().all(|arg| arg.len() <= MAX_FIELD_BYTES)
        && valid_environment(&record.environment)
        && valid_scrollback(&record.scrollback)
}

fn read_map(home: &Path) -> Option<BTreeMap<String, TerminalRecord>> {
    let path = panes_path(home);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

/// The remembered pane for one thread, or None when the file is missing,
/// symlinked, oversized, invalid, or holds no record for that thread.
pub fn load(home: &Path, thread_id: &str) -> Option<TerminalRecord> {
    if thread_id.is_empty() {
        return None;
    }
    read_map(home)?
        .get(thread_id)
        .filter(|record| valid(record))
        .cloned()
}

/// A thread's own pane first, then the most recent pane recorded in the same
/// cwd, so a fresh thread in the same checkout is still offered the last pane.
pub fn load_for(home: &Path, thread_id: &str, cwd: &str) -> Option<TerminalRecord> {
    let map = read_map(home)?;
    if let Some(record) = map.get(thread_id).filter(|record| valid(record)) {
        return Some(record.clone());
    }
    map.values()
        .filter(|record| valid(record) && record.cwd == cwd)
        .max_by_key(|record| record.updated_at)
        .cloned()
}

/// Stores one record, replacing the same thread's entry and keeping the most
/// recent 32 threads. A failed write never fails the pane that is opening.
pub fn remember(home: &Path, record: TerminalRecord) -> std::io::Result<()> {
    if !valid(&record) {
        return Ok(());
    }
    let path = panes_path(home);
    let mut map: BTreeMap<String, TerminalRecord> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut record = record;
    record.updated_at = now();
    let current = record.thread_id.clone();
    map.insert(current.clone(), record);
    while map.len() > MAX_RECORDS {
        let oldest = map
            .iter()
            .min_by_key(|(id, record)| (record.updated_at, (*id).clone()))
            .map(|(id, _)| id.clone());
        match oldest {
            Some(id) => {
                map.remove(&id);
            }
            None => break,
        }
    }
    let mut body = serde_json::to_vec_pretty(&map).map_err(std::io::Error::other)?;
    while body.len() as u64 > MAX_FILE_BYTES && map.len() > 1 {
        let oldest = map
            .iter()
            .filter(|(id, _)| id.as_str() != current)
            .min_by_key(|(id, record)| (record.updated_at, (*id).clone()))
            .map(|(id, _)| id.clone());
        match oldest {
            Some(id) => {
                map.remove(&id);
                body = serde_json::to_vec_pretty(&map).map_err(std::io::Error::other)?;
            }
            None => break,
        }
    }
    if body.len() as u64 > MAX_FILE_BYTES {
        return Ok(());
    }
    let temp = home.join(format!(".terminal-panes-{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    file.write_all(&body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&temp, &path)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        load, load_for, panes_path, remember, TerminalEnvironmentSource, TerminalRecord,
        MAX_SCROLLBACK_BYTES, MAX_SCROLLBACK_LINES,
    };

    fn record(thread: &str) -> TerminalRecord {
        TerminalRecord {
            thread_id: thread.to_string(),
            program: "/bin/zsh".to_string(),
            args: vec!["-l".to_string()],
            cwd: "/work".to_string(),
            split: true,
            environment: TerminalEnvironmentSource::None,
            scrollback: String::new(),
            updated_at: 0,
        }
    }

    #[test]
    fn a_pane_round_trips_and_replaces_its_thread() {
        let home = tempfile::tempdir().unwrap();
        let mut first = record("t1");
        first.environment = TerminalEnvironmentSource::ConfigAgent {
            id: "probe".to_string(),
        };
        first.scrollback = "alpha\nbeta".to_string();
        remember(home.path(), first).unwrap();
        let loaded = load(home.path(), "t1").expect("record");
        assert_eq!(loaded.program, "/bin/zsh");
        assert_eq!(loaded.args, vec!["-l".to_string()]);
        assert_eq!(loaded.cwd, "/work");
        assert_eq!(
            loaded.environment,
            TerminalEnvironmentSource::ConfigAgent {
                id: "probe".to_string()
            }
        );
        assert_eq!(loaded.scrollback, "alpha\nbeta");
        assert!(loaded.split);
        assert!(loaded.updated_at > 0);

        let mut second = record("t1");
        second.program = "/bin/bash".to_string();
        remember(home.path(), second).unwrap();
        assert_eq!(load(home.path(), "t1").unwrap().program, "/bin/bash");
        let map: std::collections::BTreeMap<String, TerminalRecord> =
            serde_json::from_str(&std::fs::read_to_string(panes_path(home.path())).unwrap())
                .unwrap();
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn the_file_keeps_only_the_most_recent_thirty_two_threads() {
        let home = tempfile::tempdir().unwrap();
        for index in 0..40 {
            remember(home.path(), record(&format!("thread-{index:02}"))).unwrap();
        }
        let map: std::collections::BTreeMap<String, TerminalRecord> =
            serde_json::from_str(&std::fs::read_to_string(panes_path(home.path())).unwrap())
                .unwrap();
        assert_eq!(map.len(), 32);
    }

    #[test]
    fn a_fresh_thread_in_the_same_cwd_is_offered_the_last_pane() {
        let home = tempfile::tempdir().unwrap();
        let mut first = record("t1");
        first.cwd = "/work".to_string();
        remember(home.path(), first).unwrap();
        let mut other = record("t2");
        other.cwd = "/elsewhere".to_string();
        other.program = "/bin/bash".to_string();
        remember(home.path(), other).unwrap();

        assert_eq!(
            load_for(home.path(), "t1", "/work").map(|record| record.program),
            Some("/bin/zsh".to_string())
        );
        assert_eq!(
            load_for(home.path(), "t3", "/work").map(|record| record.program),
            Some("/bin/zsh".to_string())
        );
        assert!(load_for(home.path(), "t3", "/missing").is_none());
    }

    #[test]
    fn the_written_file_never_exceeds_its_read_limit() {
        let home = tempfile::tempdir().unwrap();
        for index in 0..40 {
            let mut row = record(&format!("thread-{index:02}"));
            row.scrollback = "\\".repeat(super::MAX_SCROLLBACK_BYTES / 2);
            remember(home.path(), row).unwrap();
            let bytes = std::fs::metadata(panes_path(home.path())).unwrap().len();
            assert!(
                bytes <= super::MAX_FILE_BYTES,
                "record file grew to {bytes} bytes"
            );
        }
        assert!(
            load(home.path(), "thread-39").is_some(),
            "the newest record was dropped to fit"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_record_file_is_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = tempfile::tempdir().unwrap();
        remember(home.path(), record("t1")).unwrap();
        let mode = std::fs::metadata(panes_path(home.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "record file mode is {mode:o}");
    }

    #[test]
    fn an_old_record_without_scrollback_still_loads() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            panes_path(home.path()),
            r#"{"t1":{"thread_id":"t1","program":"/bin/zsh","args":[],"cwd":"/work","split":false,"updated_at":1}}"#,
        )
        .unwrap();
        let loaded = load(home.path(), "t1").expect("old record");
        assert_eq!(loaded.program, "/bin/zsh");
        assert_eq!(loaded.environment, TerminalEnvironmentSource::None);
        assert!(loaded.scrollback.is_empty());
    }

    #[test]
    fn an_invalid_or_unsafe_file_yields_nothing() {
        let home = tempfile::tempdir().unwrap();
        let mut bad = record("t1");
        bad.program.clear();
        remember(home.path(), bad).unwrap();
        assert!(load(home.path(), "t1").is_none());

        let mut unsafe_agent = record("t2");
        unsafe_agent.environment = TerminalEnvironmentSource::ConfigAgent {
            id: "../probe".to_string(),
        };
        remember(home.path(), unsafe_agent).unwrap();
        assert!(load(home.path(), "t2").is_none());

        let mut control = record("t3");
        control.scrollback = "alpha\u{1b}[31mred".to_string();
        remember(home.path(), control).unwrap();
        assert!(load(home.path(), "t3").is_none());

        let mut too_long = record("t4");
        too_long.scrollback = "x".repeat(MAX_SCROLLBACK_BYTES + 1);
        remember(home.path(), too_long).unwrap();
        assert!(load(home.path(), "t4").is_none());

        let mut too_many = record("t5");
        too_many.scrollback = "x\n".repeat(MAX_SCROLLBACK_LINES + 1);
        remember(home.path(), too_many).unwrap();
        assert!(load(home.path(), "t5").is_none());

        std::fs::write(panes_path(home.path()), b"not json").unwrap();
        assert!(load(home.path(), "t1").is_none());

        let link_dir = tempfile::tempdir().unwrap();
        let link = link_dir.path().join("terminal-panes.json");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.path(), &link).unwrap();
            assert!(load(link_dir.path(), "t1").is_none());
        }
    }
}
