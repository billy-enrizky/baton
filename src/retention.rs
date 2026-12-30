//! T3's `deleteOldToolCalls` Labs setting: deletes old tool calls and
//! reasoning from idle threads once the database passes 1 GiB. The text a
//! person or a later provider needs is in the messages, which stay. Baton's
//! `/compact` replaces the transcript, so there is no pre-compaction step
//! content left to expire, and there is no separate step-node table.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use crate::policy::LoadedPolicy;
use crate::store::BatonStore;

/// A delegated worker's answer is stored in its parent, so its own steps age
/// out first. Baton's delegated threads are orchestration worker threads.
pub const DELEGATED_IDLE_DAYS: i64 = 2;
pub const THREAD_IDLE_DAYS: i64 = 30;
/// Below this, old steps cost too little to delete.
pub const MIN_BYTES_TO_PRUNE_STEPS: u64 = 1024 * 1024 * 1024;
/// Bounds how long one write holds the store lock.
pub const STEP_BATCH_SIZE: usize = 50;
/// The interval between completed passes, matching T3's six-hour compaction.
pub const INTERVAL_HOURS: i64 = 6;
/// Written next to the store after a pass, in epoch milliseconds.
pub const STAMP_FILE: &str = "compacted-at-v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPass {
    pub deleted: usize,
}

pub fn stamp_path(home: &Path) -> PathBuf {
    home.join(STAMP_FILE)
}

fn interval_ms() -> i64 {
    INTERVAL_HOURS * 60 * 60 * 1000
}

/// True when no pass finished in the last six hours. A missing or unreadable
/// stamp is due.
pub fn due(home: &Path, now: DateTime<Utc>) -> bool {
    let last = std::fs::read_to_string(stamp_path(home))
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok());
    match last {
        Some(last) => now.timestamp_millis().saturating_sub(last) >= interval_ms(),
        None => true,
    }
}

fn write_stamp(home: &Path, now: DateTime<Utc>) -> Result<()> {
    std::fs::write(stamp_path(home), now.timestamp_millis().to_string())?;
    Ok(())
}

/// Runs one due pass when `enabled()` holds and the store's live size is at
/// least `min_bytes`. `enabled` is read again before each batch, so turning
/// the setting off ends a pass in progress. Returns `None` when the interval
/// or the setting skipped the pass; a size-gated skip still records the stamp
/// so the size is not checked again for six hours.
pub fn run_due_with<F: Fn() -> bool>(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    now: DateTime<Utc>,
    min_bytes: u64,
    enabled: F,
) -> Result<Option<RetentionPass>> {
    if !due(home, now) || !enabled() {
        return Ok(None);
    }
    let (database_bytes, reclaimable_bytes) = store.lock().unwrap().database_pages()?;
    if database_bytes.saturating_sub(reclaimable_bytes) < min_bytes {
        write_stamp(home, now)?;
        return Ok(Some(RetentionPass { deleted: 0 }));
    }
    let thread_cutoff = (now - Duration::days(THREAD_IDLE_DAYS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let delegated_cutoff = (now - Duration::days(DELEGATED_IDLE_DAYS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut deleted = 0;
    while enabled() {
        let batch = store.lock().unwrap().prune_old_steps(
            &thread_cutoff,
            &delegated_cutoff,
            STEP_BATCH_SIZE,
        )?;
        deleted += batch;
        if batch < STEP_BATCH_SIZE {
            break;
        }
        // Let foreground reads and writes take the store lock between batches.
        std::thread::sleep(StdDuration::from_millis(10));
    }
    if deleted > 0 {
        store.lock().unwrap().reclaim_free_pages()?;
    }
    write_stamp(home, now)?;
    Ok(Some(RetentionPass { deleted }))
}

/// The host's entry point: the setting comes from the policy lock, then the
/// user config, then an unlocked policy default.
pub fn run_due(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    policy: Option<&LoadedPolicy>,
    now: DateTime<Utc>,
) -> Result<Option<RetentionPass>> {
    run_due_with(store, home, now, MIN_BYTES_TO_PRUNE_STEPS, || {
        crate::config::delete_old_tool_calls_with(home, policy)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ProviderId;
    use rusqlite::Connection;

    fn store_at(path: &Path) -> Arc<Mutex<BatonStore>> {
        Arc::new(Mutex::new(BatonStore::open(path).unwrap()))
    }

    fn new_thread(store: &BatonStore, title: &str) -> String {
        store
            .create_thread(crate::store::NewThread {
                title: title.to_string(),
                cwd: "/tmp/retention".to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id
    }

    /// Backdates a thread so the idle cutoff can be tested without waiting.
    fn backdate(path: &Path, thread_id: &str, minutes_ago: i64) {
        let when = (Utc::now() - Duration::minutes(minutes_ago))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let db = Connection::open(path).unwrap();
        db.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            rusqlite::params![when, thread_id],
        )
        .unwrap();
    }

    fn add_turn(path: &Path, thread_id: &str, turn: i64, phase: &str) {
        let db = Connection::open(path).unwrap();
        db.execute(
            "INSERT INTO turns (thread_id, turn, provider, phase, started_at) VALUES (?, ?, 'codex', ?, ?)",
            rusqlite::params![
                thread_id,
                turn,
                phase,
                Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ],
        )
        .unwrap();
    }

    fn add_task(path: &Path, thread_id: &str, status: &str) {
        let db = Connection::open(path).unwrap();
        db.execute(
            "INSERT INTO orchestration_tasks (id, run_id, title, provider, model, prompt, thread_id, status, created_at)
             VALUES (?, 'run-1', 'worker', 'codex', 'm', 'p', ?, ?, ?)",
            rusqlite::params![
                format!("task-{thread_id}"),
                thread_id,
                status,
                Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ],
        )
        .unwrap();
    }

    fn roles(store: &BatonStore, thread_id: &str) -> Vec<String> {
        store
            .list_messages(thread_id)
            .unwrap()
            .into_iter()
            .map(|message| message.role)
            .collect()
    }

    #[test]
    fn a_pass_deletes_only_idle_steps_and_keeps_messages() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("baton.sqlite");
        let store = store_at(&path);
        let old = new_thread(&store.lock().unwrap(), "old");
        let fresh = new_thread(&store.lock().unwrap(), "fresh");
        let side = new_thread(&store.lock().unwrap(), "side");
        let working = new_thread(&store.lock().unwrap(), "working");
        let delegated = new_thread(&store.lock().unwrap(), "delegated");
        let delegated_fresh = new_thread(&store.lock().unwrap(), "delegated_fresh");
        for thread in [&old, &fresh, &side, &working, &delegated, &delegated_fresh] {
            let guard = store.lock().unwrap();
            guard
                .add_message(thread, 1, "user", None, None, "prompt")
                .unwrap();
            guard
                .add_message(thread, 1, "assistant", None, None, "answer")
                .unwrap();
            guard
                .add_message(thread, 1, "diff", None, None, "diff")
                .unwrap();
            guard
                .add_message(thread, 1, "shell", None, None, "ls")
                .unwrap();
            guard
                .add_message(thread, 1, "reasoning", None, None, "thought")
                .unwrap();
            guard
                .add_message(thread, 1, "tool", None, None, "✓ read file")
                .unwrap();
            guard
                .add_message(thread, 1, "tool", None, None, "✗ failed test")
                .unwrap();
        }
        store.lock().unwrap().mark_side_chat(&side, &old).unwrap();
        add_turn(&path, &working, 1, "running");
        add_task(&path, &delegated, "completed");
        add_task(&path, &delegated_fresh, "completed");
        backdate(&path, &old, 40 * 24 * 60);
        backdate(&path, &side, 40 * 24 * 60);
        backdate(&path, &working, 40 * 24 * 60);
        backdate(&path, &delegated, 3 * 24 * 60);
        backdate(&path, &delegated_fresh, 24 * 60);
        backdate(&path, &fresh, 60);

        let pass = run_due_with(&store, home.path(), Utc::now(), 0, || true)
            .unwrap()
            .expect("due pass");
        // The old thread loses its reasoning and successful tool row; the
        // delegated thread is past its two-day cutoff too.
        assert_eq!(pass.deleted, 4);
        assert_eq!(
            roles(&store.lock().unwrap(), &old),
            vec!["user", "assistant", "diff", "shell", "tool"],
            "messages, diffs, shell rows, and failed steps stay"
        );
        let kept = store.lock().unwrap().list_messages(&old).unwrap();
        assert_eq!(kept.last().unwrap().text, "✗ failed test");
        assert_eq!(
            roles(&store.lock().unwrap(), &delegated),
            vec!["user", "assistant", "diff", "shell", "tool"]
        );
        assert_eq!(
            roles(&store.lock().unwrap(), &fresh),
            vec![
                "user",
                "assistant",
                "diff",
                "shell",
                "reasoning",
                "tool",
                "tool"
            ]
        );
        assert_eq!(
            roles(&store.lock().unwrap(), &side),
            vec![
                "user",
                "assistant",
                "diff",
                "shell",
                "reasoning",
                "tool",
                "tool"
            ],
            "a side chat keeps its rows for merge-back"
        );
        assert_eq!(
            roles(&store.lock().unwrap(), &working),
            vec![
                "user",
                "assistant",
                "diff",
                "shell",
                "reasoning",
                "tool",
                "tool"
            ],
            "a thread with an active turn stays"
        );
        assert_eq!(
            roles(&store.lock().unwrap(), &delegated_fresh),
            vec![
                "user",
                "assistant",
                "diff",
                "shell",
                "reasoning",
                "tool",
                "tool"
            ],
            "a delegated thread inside its two-day cutoff stays"
        );
        assert!(stamp_path(home.path()).is_file());
        assert_eq!(
            run_due_with(&store, home.path(), Utc::now(), 0, || true).unwrap(),
            None,
            "a completed pass holds the six-hour interval"
        );
    }

    #[test]
    fn a_mid_pass_setting_change_stops_before_the_next_batch() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("baton.sqlite");
        let store = store_at(&path);
        let old = new_thread(&store.lock().unwrap(), "old");
        {
            let guard = store.lock().unwrap();
            for index in 0..(STEP_BATCH_SIZE + 10) {
                guard
                    .add_message(
                        &old,
                        1,
                        "reasoning",
                        None,
                        None,
                        &format!("thought {index}"),
                    )
                    .unwrap();
            }
        }
        backdate(&path, &old, 40 * 24 * 60);
        let checks = std::cell::Cell::new(0);
        let pass = run_due_with(&store, home.path(), Utc::now(), 0, || {
            let count = checks.get() + 1;
            checks.set(count);
            count <= 2
        })
        .unwrap()
        .expect("due pass");
        assert_eq!(pass.deleted, STEP_BATCH_SIZE);
        assert_eq!(roles(&store.lock().unwrap(), &old).len(), 10);
        assert!(stamp_path(home.path()).is_file());
    }

    #[test]
    fn the_size_gate_records_the_stamp_without_deleting() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("baton.sqlite");
        let store = store_at(&path);
        let old = new_thread(&store.lock().unwrap(), "old");
        store
            .lock()
            .unwrap()
            .add_message(&old, 1, "reasoning", None, None, "thought")
            .unwrap();
        backdate(&path, &old, 40 * 24 * 60);

        let pass = run_due_with(&store, home.path(), Utc::now(), u64::MAX, || true)
            .unwrap()
            .expect("size-gated pass");
        assert_eq!(pass.deleted, 0);
        assert_eq!(roles(&store.lock().unwrap(), &old), vec!["reasoning"]);
        assert!(stamp_path(home.path()).is_file());
    }

    #[test]
    fn a_disabled_setting_skips_without_a_stamp() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("baton.sqlite");
        let store = store_at(&path);
        assert_eq!(
            run_due_with(&store, home.path(), Utc::now(), 0, || false).unwrap(),
            None
        );
        assert!(!stamp_path(home.path()).exists());
    }

    #[test]
    fn the_stamp_controls_the_six_hour_interval() {
        let home = tempfile::tempdir().unwrap();
        let now = DateTime::parse_from_rfc3339("2026-12-30T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(due(home.path(), now), "a missing stamp is due");
        write_stamp(home.path(), now).unwrap();
        assert!(!due(home.path(), now));
        assert!(!due(
            home.path(),
            now + Duration::hours(5) + Duration::minutes(59)
        ));
        assert!(due(home.path(), now + Duration::hours(6)));
        std::fs::write(stamp_path(home.path()), "not a number").unwrap();
        assert!(due(home.path(), now), "an unreadable stamp is due");
    }

    #[test]
    fn the_default_gate_needs_a_gibibyte_of_live_data() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("baton.sqlite");
        let store = store_at(&path);
        let old = new_thread(&store.lock().unwrap(), "old");
        store
            .lock()
            .unwrap()
            .add_message(&old, 1, "reasoning", None, None, "thought")
            .unwrap();
        backdate(&path, &old, 40 * 24 * 60);
        // A small store is below the 1 GiB default gate.
        let pass = run_due_with(
            &store,
            home.path(),
            Utc::now(),
            MIN_BYTES_TO_PRUNE_STEPS,
            || true,
        )
        .unwrap()
        .expect("size-gated pass");
        assert_eq!(pass.deleted, 0);
        assert_eq!(roles(&store.lock().unwrap(), &old), vec!["reasoning"]);
    }

    #[test]
    fn a_queued_orchestration_task_keeps_its_thread_steps() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("baton.sqlite");
        let store = store_at(&path);
        let worker = new_thread(&store.lock().unwrap(), "worker");
        store
            .lock()
            .unwrap()
            .add_message(&worker, 1, "reasoning", None, None, "thought")
            .unwrap();
        add_task(&path, &worker, "queued");
        backdate(&path, &worker, 30 * 24 * 60);
        let pass = run_due_with(&store, home.path(), Utc::now(), 0, || true)
            .unwrap()
            .expect("due pass");
        assert_eq!(pass.deleted, 0);
        assert_eq!(roles(&store.lock().unwrap(), &worker), vec!["reasoning"]);
    }
}
