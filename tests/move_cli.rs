use baton::store::{BatonStore, NewThread, ThreadRow};
use baton::types::ProviderId;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

fn create_thread(store: &BatonStore, title: &str, cwd: &Path) -> ThreadRow {
    store
        .create_thread(NewThread {
            title: title.to_string(),
            cwd: cwd.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap()
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(args)
        .env("BATON_HOME", home)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn move_json_reports_schema_thread_cwd_and_cleared_sessions() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let target_path = target.path().canonicalize().unwrap();
    let thread_id = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = create_thread(&store, "move me", project.path());
        store
            .upsert_provider_session(&thread.id, ProviderId::Codex, "codex-1", None, None)
            .unwrap();
        store
            .upsert_provider_session(&thread.id, ProviderId::Claude, "claude-1", None, None)
            .unwrap();
        thread.id
    };

    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "-t",
            &thread_id,
            "move",
            target.path().to_str().unwrap(),
            "--json",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["thread_id"], thread_id);
    assert_eq!(value["cwd"], target_path.to_str().unwrap());
    assert_eq!(value["cleared_sessions"], 2);

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert_eq!(
        store.get_thread(&thread_id).unwrap().unwrap().cwd,
        target_path.to_str().unwrap()
    );
    assert!(store
        .get_provider_session(&thread_id, ProviderId::Codex)
        .unwrap()
        .is_none());
    assert!(store
        .get_provider_session(&thread_id, ProviderId::Claude)
        .unwrap()
        .is_none());
}

#[test]
fn move_without_thread_flag_moves_the_newest_thread_in_the_directory() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let target_path = target.path().canonicalize().unwrap();
    let (older_id, newest_id) = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let older = create_thread(&store, "older", project.path());
        std::thread::sleep(Duration::from_millis(5));
        let newest = create_thread(&store, "newest", project.path());
        (older.id, newest.id)
    };

    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "move",
            target.path().to_str().unwrap(),
            "--json",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["thread_id"], newest_id);

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert_eq!(
        store.get_thread(&newest_id).unwrap().unwrap().cwd,
        target_path.to_str().unwrap()
    );
    assert_eq!(
        store.get_thread(&older_id).unwrap().unwrap().cwd,
        project.path().to_string_lossy()
    );
}

#[test]
fn move_refuses_a_thread_with_open_work() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let thread_id = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = create_thread(&store, "busy", project.path());
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        thread.id
    };

    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "-t",
            &thread_id,
            "move",
            target.path().to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("a turn is already running for this thread"),
        "{}",
        stderr(&output)
    );

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert_eq!(
        store.get_thread(&thread_id).unwrap().unwrap().cwd,
        project.path().to_string_lossy()
    );
}

#[test]
fn move_refuses_a_missing_thread_missing_path_and_non_directory() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let thread_id = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        create_thread(&store, "move me", project.path()).id
    };

    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "-t",
            "no-such-thread",
            "move",
            target.path().to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no thread matches no-such-thread"),
        "{}",
        stderr(&output)
    );

    let missing = project.path().join("missing-directory");
    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "-t",
            &thread_id,
            "move",
            missing.to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("move target does not exist"),
        "{}",
        stderr(&output)
    );

    let file = project.path().join("not-a-directory");
    std::fs::write(&file, "file\n").unwrap();
    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "-t",
            &thread_id,
            "move",
            file.to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("move target is not a directory"),
        "{}",
        stderr(&output)
    );

    let empty = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        &[
            "-C",
            empty.path().to_str().unwrap(),
            "move",
            target.path().to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no thread in this directory yet"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn move_prints_a_human_result() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let target_path = target.path().canonicalize().unwrap();
    let thread_id = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = create_thread(&store, "human move", project.path());
        store
            .upsert_provider_session(&thread.id, ProviderId::Codex, "codex-1", None, None)
            .unwrap();
        thread.id
    };

    let output = run(
        home.path(),
        &[
            "-C",
            project.path().to_str().unwrap(),
            "-t",
            &thread_id,
            "move",
            target.path().to_str().unwrap(),
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("moved to"), "{text}");
    assert!(text.contains(target_path.to_str().unwrap()), "{text}");
    assert!(text.contains("cleared 1 provider session"), "{text}");
}
