#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use baton::store::{BatonStore, NewThread};
use baton::types::ProviderId;

fn baton(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(args)
        .env("BATON_HOME", home)
        .output()
        .expect("run baton")
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "not JSON: {error}; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

struct HostGuard {
    home: PathBuf,
}

impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = baton(&self.home, &["host", "stop", "--json"]);
    }
}

#[test]
fn host_start_status_and_stop_manage_the_detached_process() {
    let home = tempfile::tempdir().unwrap();
    let _guard = HostGuard {
        home: home.path().to_path_buf(),
    };
    // A pre-existing permissive log must be tightened before it is appended.
    let preseeded_log = home.path().join("serve.log");
    std::fs::write(&preseeded_log, "old log\n").unwrap();
    std::fs::set_permissions(&preseeded_log, std::fs::Permissions::from_mode(0o644)).unwrap();
    let started = baton(home.path(), &["host", "start", "--json"]);
    assert!(
        started.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let started = json(&started);
    assert_eq!(started["running"], true, "{started}");
    assert!(started["pid"].as_u64().unwrap() > 0, "{started}");
    let socket = PathBuf::from(started["socket"].as_str().unwrap());
    let log = PathBuf::from(started["log"].as_str().unwrap());
    assert!(socket.exists(), "socket missing: {}", socket.display());
    assert!(log.exists(), "log missing: {}", log.display());
    let mode = std::fs::metadata(&log).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "host log mode: {mode:o}");
    let pid = started["pid"].as_u64().unwrap();

    let status = baton(home.path(), &["host", "status", "--json"]);
    assert!(status.status.success());
    let status = json(&status);
    assert_eq!(status["running"], true, "{status}");
    assert_eq!(status["pid"].as_u64(), Some(pid), "{status}");

    let second = baton(home.path(), &["host", "start", "--json"]);
    assert!(!second.status.success(), "a second host must be refused");
    let status = baton(home.path(), &["host", "status", "--json"]);
    assert!(status.status.success());
    assert_eq!(json(&status)["pid"].as_u64(), Some(pid));

    let stopped = baton(home.path(), &["host", "stop", "--json"]);
    assert!(
        stopped.status.success(),
        "stop failed: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let stopped = json(&stopped);
    assert_eq!(stopped["running"], false, "{stopped}");
    let status = baton(home.path(), &["host", "status", "--json"]);
    assert_eq!(status.status.code(), Some(1));
    assert_eq!(json(&status)["running"], false);
    assert!(!socket.exists(), "socket still exists: {}", socket.display());
}

#[test]
fn a_detached_host_advances_a_due_schedule_without_a_tui() {
    let home = tempfile::tempdir().unwrap();
    let _guard = HostGuard {
        home: home.path().to_path_buf(),
    };
    let due = (chrono::Utc::now() - chrono::Duration::minutes(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "scheduled".into(),
            cwd: home.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_schedule(&thread.id, "scheduled prompt", "* * * * *", &due)
        .unwrap();
    drop(store);

    let started = baton(home.path(), &["host", "start", "--json"]);
    assert!(
        started.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let store = BatonStore::open_read_only(&home.path().join("baton.sqlite")).unwrap();
        let schedules = store.list_schedules().unwrap();
        if schedules[0].next_run_at != due {
            assert!(schedules[0].next_run_at > due);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the detached host did not advance the due schedule"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
