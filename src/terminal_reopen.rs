//! Remembers the last terminal pane per thread so ctrl+g can reopen it after
//! a restart. Only the program, arguments, cwd, and split flag are kept; the
//! pane's environment is never written.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_RECORDS: usize = 32;
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_FIELD_BYTES: usize = 4096;
const MAX_ARGS: usize = 32;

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
    pub updated_at: i64,
}

pub fn panes_path(home: &Path) -> PathBuf {
    home.join("terminal-panes.json")
}

fn valid(record: &TerminalRecord) -> bool {
    !record.thread_id.is_empty()
        && record.thread_id.len() <= 128
        && !record.program.is_empty()
        && record.program.len() <= MAX_FIELD_BYTES
        && record.cwd.len() <= MAX_FIELD_BYTES
        && record.args.len() <= MAX_ARGS
        && record.args.iter().all(|arg| arg.len() <= MAX_FIELD_BYTES)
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
    map.insert(record.thread_id.clone(), record);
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
    let body = serde_json::to_vec_pretty(&map).map_err(std::io::Error::other)?;
    let temp = home.join(format!(".terminal-panes-{}.tmp", std::process::id()));
    std::fs::write(&temp, body)?;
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
    use super::{load, load_for, panes_path, remember, TerminalRecord};

    fn record(thread: &str) -> TerminalRecord {
        TerminalRecord {
            thread_id: thread.to_string(),
            program: "/bin/zsh".to_string(),
            args: vec!["-l".to_string()],
            cwd: "/work".to_string(),
            split: true,
            updated_at: 0,
        }
    }

    #[test]
    fn a_pane_round_trips_and_replaces_its_thread() {
        let home = tempfile::tempdir().unwrap();
        remember(home.path(), record("t1")).unwrap();
        let loaded = load(home.path(), "t1").expect("record");
        assert_eq!(loaded.program, "/bin/zsh");
        assert_eq!(loaded.args, vec!["-l".to_string()]);
        assert_eq!(loaded.cwd, "/work");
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
    fn an_invalid_or_unsafe_file_yields_nothing() {
        let home = tempfile::tempdir().unwrap();
        let mut bad = record("t1");
        bad.program.clear();
        remember(home.path(), bad).unwrap();
        assert!(load(home.path(), "t1").is_none());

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
