#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
fn turn_event(thread_id: &str) -> baton::store::NewAuditEvent {
    baton::audit::event(
        baton::audit::HOST_ENGINE_ACTOR,
        "installation",
        Some(thread_id),
        Some(thread_id),
        baton::audit::AuditAction::TurnSubmit,
        &serde_json::json!({"thread_id": thread_id}),
    )
    .unwrap()
}

#[cfg(unix)]
struct ChildGuard(std::process::Child);

#[cfg(unix)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
#[test]
fn serve_claims_once_and_releases_on_sigterm() {
    let home = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_baton");
    let mut child = Command::new(binary)
        .arg("serve")
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("serve: {line}");
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(line) = receiver.recv_timeout(Duration::from_millis(100)) {
            if line.contains("host ready") {
                ready = true;
                break;
            }
        }
        if child.try_wait().unwrap().is_some() {
            break;
        }
    }
    assert!(ready, "serve did not report readiness");

    let second = Command::new(binary)
        .arg("serve")
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(3), "{second:?}");
    let message = String::from_utf8_lossy(&second.stderr);
    assert!(message.contains("already claimed"), "{message}");

    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("serve did not stop after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    let store = baton::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(store.get_host_claim().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn serve_stdio_stops_on_stdin_eof() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["serve", "--stdio"])
        .env("BATON_HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("host ready"), "{stderr}");
    assert!(stderr.contains("host stopped"), "{stderr}");
    let store = baton::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(store.get_host_claim().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn serve_stdio_protocol_round_trips_and_releases_on_eof() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["serve", "--stdio"])
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut stderr_reader = BufReader::new(stderr);
    let mut ready = String::new();
    stderr_reader.read_line(&mut ready).unwrap();
    assert!(ready.contains("host ready"), "{ready}");
    let stdout_reader = BufReader::new(stdout);
    let mut responses = stdout_reader.lines();
    let mut stdin = stdin;

    writeln!(
        stdin,
        r#"{{"v":1,"kind":"request","id":1,"command":"ping"}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"v":1,"kind":"request","id":2,"command":"status","args":{{"thread":null}}}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"v":1,"kind":"request","id":3,"command":"claim-info"}}"#
    )
    .unwrap();
    writeln!(stdin, "not-json").unwrap();
    writeln!(
        stdin,
        r#"{{"v":2,"kind":"request","id":4,"command":"ping"}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"v":1,"kind":"request","id":5,"command":"exec"}}"#
    )
    .unwrap();
    stdin.flush().unwrap();

    let read = |lines: &mut std::io::Lines<BufReader<std::process::ChildStdout>>| {
        let line = lines.next().unwrap().unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let ping = read(&mut responses);
    assert_eq!(ping["id"], 1);
    assert_eq!(ping["result"]["pong"], true);
    let status = read(&mut responses);
    assert_eq!(status["result"]["scope"], "host");
    assert_eq!(status["result"]["threads"], 0);
    let claim = read(&mut responses);
    assert_eq!(claim["id"], 3);
    assert!(claim["result"]["host_id"].as_str().is_some());
    let malformed = read(&mut responses);
    assert_eq!(malformed["id"], serde_json::Value::Null);
    assert_eq!(malformed["error"]["code"], "malformed_line");
    let version = read(&mut responses);
    assert_eq!(version["id"], serde_json::Value::Null);
    assert_eq!(version["error"]["code"], "bad_version");
    let unknown = read(&mut responses);
    assert_eq!(unknown["id"], 5);
    assert_eq!(unknown["error"]["code"], "not_implemented");

    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "serve did not stop after EOF");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(status.success(), "{status:?}");
    let store = baton::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(store.get_host_claim().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn serve_shutdown_stops_owned_provider_children() {
    let home = tempfile::tempdir().unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["serve", "--stdio"])
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = host.stdin.take().unwrap();
    let stderr = host.stderr.take().unwrap();
    let mut stderr_reader = BufReader::new(stderr);
    let mut ready = String::new();
    stderr_reader.read_line(&mut ready).unwrap();
    assert!(ready.contains("host ready"), "{ready}");
    let tokens = ready.split_whitespace().collect::<Vec<_>>();
    let installation = tokens
        .iter()
        .position(|token| *token == "installation")
        .expect("installation token");
    let host_id = tokens[installation - 1];
    let host_pid = host.id();
    let owner_start = baton::process::process_start(host_pid);

    let mut provider = ChildGuard(
        Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn provider"),
    );
    let provider_pid = provider.0.id();
    let command = baton::process::command_line(provider_pid).unwrap();
    let start = baton::process::process_start(provider_pid).unwrap();
    let db = rusqlite::Connection::open(home.path().join("baton.sqlite")).unwrap();
    db.execute(
        "INSERT INTO provider_processes (pid, provider, port, command, process_start, cwd, owner_pid, owner_start, host_id, started_at) VALUES (?, 'codex', NULL, ?, ?, ?, ?, ?, ?, ?)",
        rusqlite::params![
            provider_pid,
            command,
            start,
            "/tmp/project",
            host_pid,
            owner_start,
            host_id,
            chrono::Utc::now().to_rfc3339()
        ],
    )
    .unwrap();
    drop(db);

    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = host.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "serve did not stop after EOF");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(status.success(), "{status:?}");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if provider.0.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "host shutdown did not stop its provider child"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let store = baton::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(store.list_provider_processes().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn serve_shutdown_settles_work_from_stopped_owners() {
    use baton::store::{BatonStore, NewOrchestrationRun, NewOrchestrationTask, NewThread};
    use baton::types::{ProviderId, TurnPhase};

    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("baton.sqlite");
    let mut owner = ChildGuard(Command::new("sleep").arg("60").spawn().unwrap());
    let owner_pid = owner.0.id();
    let owner_start = baton::process::process_start(owner_pid);

    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_baton"))
            .args(["serve", "--stdio"])
            .env("BATON_HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = child.0.stdin.take().unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let stderr = child.0.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut output = String::new();
    let mut ready = false;
    while Instant::now() < deadline {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
                if line.contains("host ready") {
                    ready = true;
                    break;
                }
            }
            Err(_) if child.0.try_wait().unwrap().is_some() => break,
            Err(_) => {}
        }
    }
    assert!(ready, "serve did not report readiness: {output}");

    // A trusted child writes through the host generation it received on the
    // command line, so the fixture takes the same host id from claim-info.
    writeln!(
        stdin,
        r#"{{"v":1,"kind":"request","id":1,"command":"claim-info"}}"#
    )
    .unwrap();
    let mut responses = BufReader::new(stdout).lines();
    let claim: serde_json::Value =
        serde_json::from_str(&responses.next().unwrap().unwrap()).unwrap();
    let host_id = claim["result"]["host_id"]
        .as_str()
        .expect("claim-info names the host")
        .to_string();
    let host_pid = claim["result"]["pid"]
        .as_u64()
        .expect("claim-info names the host pid") as u32;
    let host_start = claim["result"]["process_start"]
        .as_str()
        .expect("claim-info names the host start")
        .to_string();

    let (child_thread_id, host_thread_id) = {
        let store = BatonStore::open_hosted(&db, &host_id).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "child work".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn_with_audit(
                &thread.id,
                ProviderId::Codex,
                Default::default(),
                "child work",
                false,
                &turn_event(&thread.id),
            )
            .unwrap();
        store
            .create_orchestration_run_owned(
                &NewOrchestrationRun::new(
                    "run-child",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                Some(owner_pid),
                owner_start.as_deref(),
            )
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-1",
                run_id: "run-child",
                position: 1,
                title: "task",
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "prompt",
                worktree_path: None,
                branch: None,
                commit_sha: None,
                thread_id: None,
                status: "queued",
                text: None,
                error: None,
                created_at: "2026-11-26T00:00:00.000Z",
                finished_at: None,
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        let host_thread = store
            .create_thread(NewThread {
                title: "host work".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn_with_audit(
                &host_thread.id,
                ProviderId::Codex,
                Default::default(),
                "host work",
                false,
                &turn_event(&host_thread.id),
            )
            .unwrap();
        store
            .create_orchestration_run_owned(
                &NewOrchestrationRun::new(
                    "run-host",
                    "host goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                Some(host_pid),
                Some(&host_start),
            )
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-host",
                run_id: "run-host",
                position: 1,
                title: "host task",
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "prompt",
                worktree_path: Some("/tmp/host-worktree"),
                branch: None,
                commit_sha: None,
                thread_id: Some(&host_thread.id),
                status: "queued",
                text: None,
                error: None,
                created_at: "2026-11-26T00:00:00.000Z",
                finished_at: None,
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        (thread.id, host_thread.id)
    };
    {
        // The child turn belongs to the helper so startup recovery left it
        // alone. The second turn belongs to the host, so D-5 cancels it.
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE turns SET owner_pid = ?1, owner_start = ?2 WHERE thread_id = ?3",
            rusqlite::params![owner_pid, owner_start, child_thread_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE turns SET owner_pid = ?1, owner_start = ?2 WHERE thread_id = ?3",
            rusqlite::params![host_pid, host_start, host_thread_id],
        )
        .unwrap();
    }

    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            panic!("serve did not stop after stdin EOF");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    while let Ok(line) = receiver.recv_timeout(Duration::from_millis(100)) {
        output.push_str(&line);
        output.push('\n');
    }
    assert!(
        output.contains("settled 1 unfinished turn(s) on shutdown"),
        "{output}"
    );
    assert!(
        output.contains("cancelled 1 host turn(s), 1 task(s), and 1 run(s)"),
        "{output}"
    );
    assert!(output.contains("left 1 worktree(s) in place"), "{output}");
    assert!(output.contains("/tmp/host-worktree"), "{output}");

    let store = BatonStore::open_read_only(&db).unwrap();
    let child_turn = store.get_turn_record(&child_thread_id, 1).unwrap().unwrap();
    assert_eq!(child_turn.phase, TurnPhase::Unverified);
    assert!(
        child_turn.error.as_deref().unwrap_or("").contains("exited"),
        "{:?}",
        child_turn.error
    );
    let host_turn = store.get_turn_record(&host_thread_id, 1).unwrap().unwrap();
    assert_eq!(host_turn.phase, TurnPhase::Unverified);
    assert_eq!(host_turn.error.as_deref(), Some("host shut down"));
    let child_run = store
        .find_orchestration_runs("run-child")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(child_run.status, "failed");
    let host_run = store
        .find_orchestration_runs("run-host")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(host_run.status, "cancelled");
    let host_tasks = store.list_orchestration_tasks("run-host").unwrap();
    assert_eq!(host_tasks[0].status, "cancelled");
    assert_eq!(host_tasks[0].error.as_deref(), Some("host shut down"));
    assert!(store.get_host_claim().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn serve_fires_a_due_schedule_and_audits_it() {
    use baton::store::BatonStore;
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let harness = bin.join("codex");
    std::fs::write(&harness, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&harness, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let (schedule_id, due) = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread(baton::store::NewThread {
                title: "scheduled turn".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: baton::types::ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let due = (chrono::Utc::now() - chrono::Duration::minutes(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let schedule = store
            .add_schedule(&thread.id, "scheduled prompt", "* * * * *", &due)
            .unwrap();
        (schedule.id, due)
    };

    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_baton"))
            .arg("serve")
            .current_dir(root.path())
            .env("BATON_HOME", home.path())
            .env("PATH", &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let mut output = String::new();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut ready = false;
    while Instant::now() < deadline {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
                if line.contains("host ready") {
                    ready = true;
                    break;
                }
            }
            Err(_) if child.0.try_wait().unwrap().is_some() => break,
            Err(_) => {}
        }
    }
    assert!(ready, "serve did not report readiness: {output}");

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut fired = false;
    while Instant::now() < deadline {
        if let Ok(store) = BatonStore::open_read_only(&home.path().join("baton.sqlite")) {
            let audit = store.list_audit_events(20).unwrap_or_default();
            if audit.iter().any(|event| {
                event.action == "schedule.trigger" && event.target.as_deref() == Some(&schedule_id)
            }) {
                let rows = store.list_schedules().unwrap_or_default();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].last_run_at.as_deref(), Some(due.as_str()));
                assert_ne!(rows[0].next_run_at, due);
                fired = true;
                break;
            }
        }
        if child.0.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(fired, "the due schedule did not fire: {output}");
}

#[cfg(unix)]
#[test]
fn serve_stdin_schedule_commands_manage_the_live_host() {
    use baton::store::BatonStore;

    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let thread_id = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        store
            .create_thread(baton::store::NewThread {
                title: "host schedule".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: baton::types::ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id
    };

    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_baton"))
            .arg("serve")
            .current_dir(root.path())
            .env("BATON_HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = child.0.stdin.take().unwrap();
    let stderr = child.0.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    fn await_line(
        receiver: &mpsc::Receiver<String>,
        child: &mut std::process::Child,
        needle: &str,
        output: &mut String,
    ) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    output.push_str(&line);
                    output.push('\n');
                    if line.contains(needle) {
                        return line;
                    }
                }
                Err(_) if child.try_wait().unwrap().is_some() => break,
                Err(_) => {}
            }
        }
        panic!("serve did not print {needle}: {output}");
    }
    let mut output = String::new();
    await_line(&receiver, &mut child.0, "host ready", &mut output);

    writeln!(
        stdin,
        "schedule add --thread {thread_id} --cron \"0 9 * * 1-5\" --prompt \"check the tests\""
    )
    .unwrap();
    let added = await_line(&receiver, &mut child.0, "baton: schedule ", &mut output);
    assert!(added.contains("next"), "{added}");
    let id = added
        .split_whitespace()
        .nth(2)
        .expect("schedule id in the add line")
        .to_string();

    writeln!(stdin, "schedule list").unwrap();
    let listed = await_line(&receiver, &mut child.0, "check the tests", &mut output);
    assert!(listed.contains("0 9 * * 1-5"), "{listed}");
    assert!(listed.contains(&thread_id[..8]), "{listed}");

    let store = BatonStore::open_read_only(&home.path().join("baton.sqlite")).unwrap();
    let rows = store.list_schedules().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].id.starts_with(&id), "{} {id}", rows[0].id);
    let full_id = rows[0].id.clone();
    assert_eq!(rows[0].prompt, "check the tests");
    assert_eq!(rows[0].thread_id, thread_id);
    let audit = store.list_audit_events(10).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "schedule.add"
                && event.actor == "host_terminal"
                && event.target.as_deref() == Some(&full_id)
        }),
        "{audit:?}"
    );

    writeln!(stdin, "schedule pause {id}").unwrap();
    await_line(&receiver, &mut child.0, "paused", &mut output);
    let rows = store.list_schedules().unwrap();
    assert!(!rows[0].enabled, "{rows:?}");
    let paused_next = rows[0].next_run_at.clone();
    writeln!(stdin, "schedule resume {id}").unwrap();
    await_line(&receiver, &mut child.0, "resumed next", &mut output);
    let rows = store.list_schedules().unwrap();
    assert!(rows[0].enabled, "{rows:?}");
    assert!(
        rows[0].next_run_at >= paused_next,
        "{} {paused_next}",
        rows[0].next_run_at
    );
    let audit = store.list_audit_events(10).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "schedule.pause"
                && event.actor == "host_terminal"
                && event.target.as_deref() == Some(&full_id)
        }),
        "{audit:?}"
    );
    assert!(
        audit.iter().any(|event| {
            event.action == "schedule.resume"
                && event.actor == "host_terminal"
                && event.target.as_deref() == Some(&full_id)
        }),
        "{audit:?}"
    );

    writeln!(stdin, "schedule remove {id}").unwrap();
    await_line(&receiver, &mut child.0, "removed", &mut output);
    assert!(store.list_schedules().unwrap().is_empty());
    let audit = store.list_audit_events(10).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "schedule.remove"
                && event.actor == "host_terminal"
                && event.target.as_deref() == Some(&full_id)
        }),
        "{audit:?}"
    );

    unsafe {
        libc::kill(child.0.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success(), "{status:?}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            panic!("serve did not stop after SIGTERM: {output}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
#[test]
fn serve_socket_submit_runs_a_turn_through_the_host_engine() {
    use baton::store::BatonStore;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;

    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let other_root = tempfile::tempdir().unwrap();
    let bin = root.path().join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let harness = bin.join("codex");
    std::fs::write(&harness, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&harness, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let (thread_id, other_thread_id) = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread(baton::store::NewThread {
                title: "remote submit".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: baton::types::ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let other = store
            .create_thread(baton::store::NewThread {
                title: "remote submit other project".into(),
                cwd: other_root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: baton::types::ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        (thread.id, other.id)
    };

    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_baton"))
            .arg("serve")
            .current_dir(root.path())
            .env("BATON_HOME", home.path())
            .env("PATH", &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = child.0.stdin.take().unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let stderr = child.0.stderr.take().unwrap();
    let (out_sender, out_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if out_sender.send(line).is_err() {
                break;
            }
        }
    });
    let (err_sender, err_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if err_sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut output = String::new();
    let mut ready = false;
    while Instant::now() < deadline {
        match err_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
                if line.contains("host ready") {
                    ready = true;
                    break;
                }
            }
            Err(_) if child.0.try_wait().unwrap().is_some() => break,
            Err(_) => {}
        }
    }
    assert!(ready, "serve did not report readiness: {output}");

    writeln!(
        stdin,
        "pair --scope read --scope operate --ceiling acceptEdits --project {} --project {}",
        root.path().display(),
        other_root.path().display()
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut url = String::new();
    while Instant::now() < deadline {
        match out_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.starts_with("baton://local#") => {
                url = line;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert!(!url.is_empty(), "pair did not print a URL: {output}");
    let mut pairing = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(line) = err_receiver.recv_timeout(Duration::from_millis(50)) {
            pairing.push_str(&line);
            pairing.push('\n');
            if line.contains("ceiling acceptEdits") && line.contains("projects 2") {
                break;
            }
        }
    }
    assert!(
        pairing.contains("ceiling acceptEdits") && pairing.contains("projects 2"),
        "pair did not report the ceiling and project count: {pairing}"
    );
    let fragment = url.trim().strip_prefix("baton://local#").unwrap();
    let mut grant_id = None;
    let mut secret = None;
    for field in fragment.split('&') {
        let (key, value) = field.split_once('=').expect("key=value");
        match key {
            "grant" => grant_id = Some(value.to_string()),
            "secret" => secret = Some(value.to_string()),
            _ => {}
        }
    }
    let grant_id = grant_id.expect("grant id in the pairing URL");
    let secret = secret.expect("secret in the pairing URL");

    let socket = home.path().join("serve.sock");
    let mut stream = UnixStream::connect(&socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut next_id = 1u64;
    let mut ask = |value: serde_json::Value| -> serde_json::Value {
        let mut line = serde_json::to_string(&value).unwrap();
        line.push('\n');
        stream.write_all(line.as_bytes()).unwrap();
        let mut response = String::new();
        reader.read_line(&mut response).unwrap();
        serde_json::from_str(&response).unwrap()
    };
    let submit = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &thread_id,
            "--submit",
            "remote hello",
            "--idempotency-key",
            "remote-submit-1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(submit.status.success(), "{submit:?}");
    let submit: serde_json::Value = serde_json::from_slice(&submit.stdout).unwrap();
    assert_eq!(submit["thread_id"], thread_id);
    assert_eq!(submit["accepted"], true);
    assert_eq!(submit["replayed"], false);

    let replay = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &thread_id,
            "--submit",
            "remote hello",
            "--idempotency-key",
            "remote-submit-1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let replay: serde_json::Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(replay["thread_id"], thread_id);
    assert_eq!(replay["accepted"], true);
    assert_eq!(replay["replayed"], true);

    let other = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &other_thread_id,
            "--submit",
            "other hello",
            "--idempotency-key",
            "remote-submit-2",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(other.status.success(), "{other:?}");
    let other: serde_json::Value = serde_json::from_slice(&other.stdout).unwrap();
    assert_eq!(other["thread_id"], other_thread_id);
    assert_eq!(other["accepted"], true);

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_message = false;
    let mut saw_other_message = false;
    while Instant::now() < deadline && (!saw_message || !saw_other_message) {
        for (thread, text) in [
            (&thread_id, "remote hello"),
            (&other_thread_id, "other hello"),
        ] {
            let page = ask(serde_json::json!({
                "v":1,
                "kind":"request",
                "id": next_id,
                "command":"messages",
                "grant_id": grant_id,
                "secret": secret,
                "args": {"thread": thread, "after": 0, "limit": 50},
            }));
            next_id += 1;
            let messages = page["result"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if messages.iter().any(|message| message["text"] == text) {
                if text == "remote hello" {
                    saw_message = true;
                } else {
                    saw_other_message = true;
                }
            }
        }
        if !saw_message || !saw_other_message {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let mut tail = String::new();
    while let Ok(line) = err_receiver.try_recv() {
        tail.push_str(&line);
        tail.push('\n');
    }
    let state = BatonStore::open_read_only(&home.path().join("baton.sqlite"))
        .map(|store| {
            format!(
                "messages={:?} turn={:?} events={:?}",
                (
                    store
                        .list_messages(&thread_id)
                        .map(|rows| rows.iter().map(|row| row.text.clone()).collect::<Vec<_>>()),
                    store
                        .list_messages(&other_thread_id)
                        .map(|rows| rows.iter().map(|row| row.text.clone()).collect::<Vec<_>>()),
                ),
                store
                    .get_turn_record(&thread_id, 1)
                    .map(|row| row.map(|row| row.phase)),
                store.list_audit_events(10).map(|rows| rows
                    .iter()
                    .map(|row| row.action.clone())
                    .collect::<Vec<_>>()),
            )
        })
        .unwrap_or_else(|error| format!("store read failed: {error}"));
    assert!(
        saw_message && saw_other_message,
        "an engine did not run a remote turn: {output}\n{tail}\n{state}"
    );
    let verified = BatonStore::open_read_only(&home.path().join("baton.sqlite")).unwrap();
    let messages = verified.list_messages(&thread_id).unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|row| row.text == "remote hello")
            .count(),
        1,
        "a replay must not queue a second user message"
    );
    let other_messages = verified.list_messages(&other_thread_id).unwrap();
    assert_eq!(
        other_messages
            .iter()
            .filter(|row| row.text == "other hello")
            .count(),
        1,
        "the other project runs exactly one turn"
    );
    assert_eq!(
        verified
            .list_audit_events(20)
            .unwrap()
            .iter()
            .filter(|event| event.action == "turn.submit_request")
            .count(),
        2,
        "each project writes one request row and the replay writes none"
    );

    let audit = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["audit", "list", "--json", "--limit", "20"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(audit.status.success(), "{audit:?}");
    let audit: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    let events = audit["events"].as_array().unwrap();
    assert!(
        events.iter().any(|event| {
            event["action"] == "turn.submit_request"
                && event["actor"] == grant_id
                && event["confirmation"] == "socket_grant"
                && event["target"] == thread_id
                && event["scope"] == "operate"
        }),
        "{events:?}"
    );
    for target in [&thread_id, &other_thread_id] {
        assert!(
            events.iter().any(|event| {
                event["action"] == "turn.submit"
                    && event["actor"] == "host_engine"
                    && event["target"] == *target
            }),
            "{events:?}"
        );
    }

    unsafe {
        libc::kill(child.0.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            panic!("serve did not stop after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    assert!(!socket.exists(), "shutdown removes the socket");
}

#[cfg(unix)]
fn fake_attach_host(
    home: &std::path::Path,
    response: serde_json::Value,
) -> std::thread::JoinHandle<serde_json::Value> {
    use std::os::unix::net::UnixListener;
    let listener = UnixListener::bind(home.join("serve.sock")).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        let mut text = serde_json::to_string(&response).unwrap();
        text.push('\n');
        stream.write_all(text.as_bytes()).unwrap();
        request
    })
}

#[cfg(unix)]
#[test]
fn attach_lists_pending_approvals_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 4,
        "ok": true,
        "result": {
            "approvals": [{
                "request_id": "req-1",
                "thread_id": "thread",
                "kind": "command",
                "summary": "run tests",
                "choices": [{"id":"accept","label":"Allow once","kind":"allow_once"}]
            }]
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            "thread",
            "--approvals",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "approvals");
    assert_eq!(request["args"]["thread"], "thread");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["approvals"][0]["request_id"], "req-1");
    assert_eq!(value["approvals"][0]["choices"][0]["id"], "accept");
}

#[cfg(unix)]
#[test]
fn attach_lists_threads_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 8,
        "ok": true,
        "result": {
            "threads": [
                {
                    "id": "11111111-2222-4333-8444-555555555555",
                    "title": "parser work",
                    "cwd": "/work/parser",
                    "provider": "codex",
                    "running_turns": 1
                },
                {
                    "id": "66666666-7777-4888-9999-000000000000",
                    "title": "idle work",
                    "cwd": "/work/idle",
                    "provider": "claude",
                    "running_turns": 0
                }
            ]
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["attach", "--url", &url, "--threads", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "threads");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["threads"].as_array().unwrap().len(), 2);
    assert_eq!(value["threads"][0]["provider"], "codex");
    assert_eq!(value["threads"][0]["running_turns"], 1);

    let text_response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 8,
        "ok": true,
        "result": {
            "threads": [{
                "id": "11111111-2222-4333-8444-555555555555",
                "title": "parser work",
                "cwd": "/work/parser",
                "provider": "codex",
                "running_turns": 0
            }]
        }
    });
    let text_home = tempfile::tempdir().unwrap();
    let host = fake_attach_host(text_home.path(), text_response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["attach", "--url", &url, "--threads"])
        .env("BATON_HOME", text_home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    host.join().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("11111111"), "{text}");
    assert!(text.contains("idle"), "{text}");
}

#[cfg(unix)]
#[test]
fn attach_retries_one_turn_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 9,
        "ok": true,
        "result": {
            "thread_id": "thread",
            "turn": 3,
            "accepted": true,
            "retried": true,
            "replayed": false
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach", "--url", &url, "--thread", "thread", "--retry", "3", "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "retry");
    assert_eq!(request["args"]["thread"], "thread");
    assert_eq!(request["args"]["turn"], 3);
    assert!(request["args"]["idempotency_key"]
        .as_str()
        .is_some_and(|key| !key.is_empty()));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["turn"], 3);
    assert_eq!(value["retried"], true);
}

#[cfg(unix)]
#[test]
fn attach_answers_an_approval_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 5,
        "ok": true,
        "result": {
            "request_id": "req-1",
            "thread_id": "thread",
            "choice": "accept",
            "decision": "accept",
            "answered": true,
            "replayed": false
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--respond",
            "req-1",
            "--choice",
            "accept",
            "--idempotency-key",
            "answer-1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "respond");
    assert_eq!(request["args"]["request"], "req-1");
    assert_eq!(request["args"]["choice"], "accept");
    assert_eq!(request["args"]["idempotency_key"], "answer-1");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["request_id"], "req-1");
    assert_eq!(value["decision"], "accept");
    assert_eq!(value["answered"], true);
}

#[cfg(unix)]
#[test]
fn attach_lists_pending_questions_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 6,
        "ok": true,
        "result": {
            "questions": [{
                "request_id": "question-1",
                "thread_id": "thread",
                "questions": [{
                    "id": "features",
                    "header": "Features",
                    "question": "Which features?",
                    "options": [{"label":"CI","description":"Keep it fast"}],
                    "allow_custom": false,
                    "multi_select": false,
                    "secret": false
                }]
            }]
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            "thread",
            "--questions",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "questions");
    assert_eq!(request["args"]["thread"], "thread");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["questions"][0]["request_id"], "question-1");
    assert_eq!(value["questions"][0]["questions"][0]["id"], "features");
}

#[cfg(unix)]
#[test]
fn attach_lists_a_queue_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 10,
        "ok": true,
        "result": {
            "thread_id": "thread",
            "count": 2,
            "queue": [
                {"id": 7, "text": "first"},
                {"id": 9, "text": "second"}
            ]
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach", "--url", &url, "--thread", "thread", "--queue", "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "queue");
    assert_eq!(request["args"]["thread"], "thread");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["count"], 2);
    assert_eq!(value["queue"][1]["id"], 9);
    assert_eq!(value["queue"][1]["text"], "second");
}

#[cfg(unix)]
#[test]
fn attach_deletes_a_queued_follow_up_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 11,
        "ok": true,
        "result": {
            "thread_id": "thread",
            "queue_id": 7,
            "deleted": true,
            "replayed": false
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            "thread",
            "--delete-queue",
            "7",
            "--idempotency-key",
            "queue-delete-1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "queue-delete");
    assert_eq!(request["args"]["thread"], "thread");
    assert_eq!(request["args"]["id"], 7);
    assert_eq!(request["args"]["idempotency_key"], "queue-delete-1");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["queue_id"], 7);
    assert_eq!(value["deleted"], true);
    assert_eq!(value["replayed"], false);
}

#[cfg(unix)]
#[test]
fn attach_answers_a_question_over_the_socket() {
    let home = tempfile::tempdir().unwrap();
    let url = format!(
        "baton://local#grant=00000000-0000-4000-8000-000000000000&secret={}",
        "a".repeat(64)
    );
    let response = serde_json::json!({
        "v": baton::serve::PROTOCOL_VERSION,
        "kind": "response",
        "id": 7,
        "ok": true,
        "result": {
            "request_id": "question-1",
            "thread_id": "thread",
            "prompts": 1,
            "answered": true,
            "replayed": false
        }
    });
    let host = fake_attach_host(home.path(), response);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--answer",
            "question-1",
            "--answers",
            r#"{"features":"CI"}"#,
            "--idempotency-key",
            "question-key",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request = host.join().unwrap();
    assert_eq!(request["command"], "answer");
    assert_eq!(request["args"]["request"], "question-1");
    assert_eq!(request["args"]["answers"]["features"], "CI");
    assert_eq!(request["args"]["idempotency_key"], "question-key");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["request_id"], "question-1");
    assert_eq!(value["prompts"], 1);
    assert_eq!(value["answered"], true);
}

#[cfg(unix)]
#[test]
fn serve_socket_answers_ping_and_requires_a_read_grant() {
    use baton::grants::{mint, GrantRequest, Scope};
    use baton::store::BatonStore;
    use std::os::unix::net::UnixStream;

    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("baton.sqlite");
    let grant = {
        let store = BatonStore::open(&db).unwrap();
        mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap()
    };
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_baton"))
            .arg("serve")
            .env("BATON_HOME", home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    let mut output = String::new();
    while Instant::now() < deadline {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
                if line.contains("host ready") {
                    ready = true;
                    break;
                }
            }
            Err(_) if child.0.try_wait().unwrap().is_some() => break,
            Err(_) => {}
        }
    }
    assert!(ready, "serve did not report readiness: {output}");
    assert!(output.contains("serve.sock"), "{output}");

    let socket = home.path().join("serve.sock");
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let mut stream = UnixStream::connect(&socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut ask = |value: serde_json::Value| -> serde_json::Value {
        writeln!(stream, "{}", value).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    let ping = ask(serde_json::json!({"v":1,"kind":"request","id":1,"command":"ping"}));
    assert_eq!(ping["result"]["pong"], true, "{ping}");

    let bare = ask(serde_json::json!({"v":1,"kind":"request","id":2,"command":"status"}));
    assert_eq!(bare["error"]["code"], "unauthenticated", "{bare}");

    let authenticated = ask(serde_json::json!({
        "v":1,
        "kind":"request",
        "id":3,
        "command":"status",
        "grant_id": grant.summary.grant_id,
        "secret": grant.secret,
    }));
    assert_eq!(authenticated["ok"], true, "{authenticated}");
    assert_eq!(authenticated["result"]["scope"], "host");

    let wrong = ask(serde_json::json!({
        "v":1,
        "kind":"request",
        "id":4,
        "command":"status",
        "grant_id": grant.summary.grant_id,
        "secret":"wrong",
    }));
    assert_eq!(wrong["error"]["code"], "bad_secret", "{wrong}");

    unsafe {
        libc::kill(child.0.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            panic!("serve did not stop after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    assert!(!socket.exists(), "shutdown removes the socket");
    let store = BatonStore::open(&db).unwrap();
    assert!(store.get_host_claim().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn serve_socket_refuses_a_regular_file_at_the_path() {
    use baton::store::BatonStore;

    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("serve.sock");
    std::fs::write(&socket, "keep").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("serve")
        .env("BATON_HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("not a socket"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&socket).unwrap(), "keep");
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(store.get_host_claim().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn serve_stdin_pair_and_attach_use_the_socket() {
    use baton::store::BatonStore;
    use std::os::unix::net::UnixStream;

    let home = tempfile::tempdir().unwrap();
    let (seeded_thread, first_message, second_message) = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread(baton::store::NewThread {
                title: "attach stream".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: baton::types::ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let first = store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "first message")
            .unwrap();
        let second = store
            .add_message(
                &thread.id,
                1,
                "assistant",
                Some("codex"),
                None,
                "second message",
            )
            .unwrap();
        store.enqueue_message(&thread.id, "queued first").unwrap();
        store.enqueue_message(&thread.id, "queued second").unwrap();
        (thread.id, first, second)
    };
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_baton"))
            .arg("serve")
            .env("BATON_HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = child.0.stdin.take().unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let stderr = child.0.stderr.take().unwrap();
    let (out_sender, out_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if out_sender.send(line).is_err() {
                break;
            }
        }
    });
    let (err_sender, err_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if err_sender.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut output = String::new();
    let mut ready = false;
    while Instant::now() < deadline {
        match err_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
                if line.contains("host ready") {
                    ready = true;
                    break;
                }
            }
            Err(_) if child.0.try_wait().unwrap().is_some() => break,
            Err(_) => {}
        }
    }
    assert!(ready, "serve did not report readiness: {output}");

    writeln!(
        stdin,
        "pair --label test-socket --scope read --scope operate"
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut url = String::new();
    while Instant::now() < deadline {
        match out_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.starts_with("baton://local#") => {
                url = line;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert!(!url.is_empty(), "pair did not print a URL: {output}");
    let fragment = url.trim().strip_prefix("baton://local#").unwrap();
    let mut grant_id = None;
    let mut secret = None;
    for field in fragment.split('&') {
        let (key, value) = field.split_once('=').expect("key=value");
        match key {
            "grant" => grant_id = Some(value.to_string()),
            "secret" => secret = Some(value.to_string()),
            _ => {}
        }
    }
    let grant_id = grant_id.expect("grant id in the pairing URL");
    let secret = secret.expect("secret in the pairing URL");

    let socket = home.path().join("serve.sock");
    let mut stream = UnixStream::connect(&socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut ask = |value: serde_json::Value| -> serde_json::Value {
        writeln!(stream, "{}", value).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let status = ask(serde_json::json!({
        "v":1,
        "kind":"request",
        "id":1,
        "command":"status",
        "grant_id": grant_id.clone(),
        "secret": secret.clone(),
    }));
    assert_eq!(status["ok"], true, "{status}");

    let audit = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["audit", "list", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(audit.status.success(), "{audit:?}");
    let audit: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert_eq!(audit["events"].as_array().unwrap().len(), 1);
    assert_eq!(audit["events"][0]["action"], "grant.mint");

    let attached = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["attach", "--url", &url, "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(attached.status.success(), "{attached:?}");
    let attached: serde_json::Value = serde_json::from_slice(&attached.stdout).unwrap();
    assert_eq!(attached["schema_version"], 1);
    assert_eq!(attached["scope"], "host");
    assert_eq!(attached["threads"], 1);
    assert_eq!(attached["running_turns"], 0);

    let attached_text = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["attach", "--url", &url])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    let attached_text_out = String::from_utf8_lossy(&attached_text.stdout);
    assert!(attached_text.status.success(), "{attached_text:?}");
    assert!(
        attached_text_out.contains("scope: host"),
        "{attached_text_out}"
    );
    assert!(
        attached_text_out.contains("threads: 1"),
        "{attached_text_out}"
    );

    let queue = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--queue",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(queue.status.success(), "{queue:?}");
    let queue: serde_json::Value = serde_json::from_slice(&queue.stdout).unwrap();
    assert_eq!(queue["count"], 2);
    assert_eq!(queue["queue"][1]["text"], "queued second");
    let queue_id = queue["queue"][1]["id"].as_i64().expect("queue id");

    let deleted = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--delete-queue",
            &queue_id.to_string(),
            "--idempotency-key",
            "remote-queue-delete-1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(deleted.status.success(), "{deleted:?}");
    let deleted: serde_json::Value = serde_json::from_slice(&deleted.stdout).unwrap();
    assert_eq!(deleted["queue_id"], queue_id);
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["replayed"], false);

    let replay = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--delete-queue",
            &queue_id.to_string(),
            "--idempotency-key",
            "remote-queue-delete-1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let replay: serde_json::Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(replay["replayed"], true);

    let queue = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--queue",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(queue.status.success(), "{queue:?}");
    let queue: serde_json::Value = serde_json::from_slice(&queue.stdout).unwrap();
    assert_eq!(queue["count"], 1);
    assert_eq!(queue["queue"][0]["text"], "queued first");
    let audit = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["audit", "list", "--json", "--limit", "20"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(audit.status.success(), "{audit:?}");
    let audit: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    let events = audit["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["action"] == "queue.delete")
            .count(),
        1,
        "the replay writes no second queue.delete row"
    );
    assert!(events.iter().any(|event| {
        event["action"] == "queue.delete"
            && event["actor"] == grant_id
            && event["target"] == seeded_thread
            && event["scope"] == "operate"
    }));

    let page = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--messages",
            "--after",
            "0",
            "--limit",
            "1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(page.status.success(), "{page:?}");
    let page: serde_json::Value = serde_json::from_slice(&page.stdout).unwrap();
    assert_eq!(page["thread_id"], seeded_thread);
    assert_eq!(page["cursor"], first_message);
    assert_eq!(page["running_turns"], 0);
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["text"], "first message");

    let page = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--messages",
            "--after",
            &first_message.to_string(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(page.status.success(), "{page:?}");
    let page: serde_json::Value = serde_json::from_slice(&page.stdout).unwrap();
    assert_eq!(page["cursor"], second_message);
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["text"], "second message");

    let thread_status = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            &seeded_thread,
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(thread_status.status.success(), "{thread_status:?}");
    let thread_status: serde_json::Value = serde_json::from_slice(&thread_status.stdout).unwrap();
    assert_eq!(thread_status["scope"], "thread");
    assert_eq!(thread_status["threads"], 1);

    let missing = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "attach",
            "--url",
            &url,
            "--thread",
            "missing",
            "--messages",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!missing.status.success(), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("not_found"),
        "{missing:?}"
    );

    let missing_url = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("attach")
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!missing_url.status.success(), "{missing_url:?}");
    assert!(
        String::from_utf8_lossy(&missing_url.stderr).contains("needs --url"),
        "{missing_url:?}"
    );

    let mut bad_url = url.clone();
    let last = bad_url.pop().unwrap();
    bad_url.push(if last == '0' { '1' } else { '0' });
    let refused = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["attach", "--url", &bad_url, "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    let refused_err = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(refused_err.contains("bad_secret"), "{refused_err}");
    assert!(!refused_err.contains(&secret), "{refused_err}");

    writeln!(stdin, "pair --scope nope").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut error = String::new();
    while Instant::now() < deadline {
        match err_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.contains("unknown scope") => {
                error = line;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert!(!error.is_empty(), "a bad pair line reports the error");
    let ping = ask(serde_json::json!({"v":1,"kind":"request","id":2,"command":"ping"}));
    assert_eq!(ping["result"]["pong"], true, "{ping}");

    writeln!(stdin, "renew {grant_id} --days 7").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut renewed = String::new();
    while Instant::now() < deadline {
        match err_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.contains("renewed") => {
                renewed = line;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert!(!renewed.is_empty(), "the host renews a grant: {renewed}");
    assert!(renewed.contains(&grant_id), "{renewed}");

    writeln!(stdin, "renew {grant_id} --days 90").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut extended = String::new();
    while Instant::now() < deadline {
        match err_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.contains("renewed") => {
                extended = line;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert!(
        !extended.is_empty(),
        "the host extends the window: {extended}"
    );

    unsafe {
        libc::kill(child.0.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            panic!("serve did not stop after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    assert!(!socket.exists(), "shutdown removes the socket");
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(store.get_host_claim().unwrap().is_none());
    let grants = baton::grants::list(&store).unwrap();
    assert_eq!(grants.len(), 1, "{grants:?}");
    assert_eq!(grants[0].grant_id, grant_id);
    let expiry = grants[0]
        .expires_at
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();
    assert!(
        expiry > chrono::Utc::now() + chrono::Duration::days(89),
        "{expiry}"
    );
    let events = store.list_audit_events(10).unwrap();
    assert_eq!(events.len(), 4, "{events:?}");
    assert_eq!(events[0].action, "grant.renew");
    assert_eq!(events[1].action, "grant.renew");
    assert_eq!(events[2].action, "queue.delete");
    assert_eq!(events[3].action, "grant.mint");
}

#[cfg(unix)]
fn write_native_frame(writer: &mut impl Write, value: &serde_json::Value) {
    let bytes = serde_json::to_vec(value).unwrap();
    writer
        .write_all(&(bytes.len() as u32).to_ne_bytes())
        .unwrap();
    writer.write_all(&bytes).unwrap();
    writer.flush().unwrap();
}

#[cfg(unix)]
fn read_native_frame(reader: &mut impl Read) -> serde_json::Value {
    let mut length = [0_u8; 4];
    reader.read_exact(&mut length).unwrap();
    let mut bytes = vec![0_u8; u32::from_ne_bytes(length) as usize];
    reader.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[cfg(unix)]
#[test]
fn fake_old_host_answers_ping_without_a_commit() {
    let Ok(socket) = std::env::var("BATON_TEST_FAKE_OLD_HOST_SOCKET") else {
        return;
    };
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn stop(_: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
    }
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    while !STOP.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() && line.contains("\"ping\"") {
                    stream
                        .write_all(
                            b"{\"v\":1,\"kind\":\"response\",\"id\":\"native-host-ping\",\"ok\":true,\"result\":{\"pong\":true}}\n",
                        )
                        .unwrap();
                    let _ = stream.flush();
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    let _ = std::fs::remove_file(&socket);
}

#[cfg(unix)]
#[test]
fn native_host_replaces_an_outdated_server_on_reconnect() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("serve.sock");
    let db_path = home.path().join("baton.sqlite");
    drop(baton::store::BatonStore::open(&db_path).unwrap());

    let exe = std::env::current_exe().unwrap();
    let mut fake = Command::new(exe)
        .args([
            "--exact",
            "fake_old_host_answers_ping_without_a_commit",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("BATON_TEST_FAKE_OLD_HOST_SOCKET", &socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(
            Instant::now() < deadline,
            "fake old host did not bind the socket"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let fake_pid = fake.id();
    let fake_start = baton::process::process_start(fake_pid).expect("fake host start time");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute(
        "INSERT INTO host_claim (singleton, host_id, kind, installation_id, pid, process_start, claimed_at, heartbeat_at) VALUES (1, 'old-host', 'serve', 'installation', ?, ?, ?, ?)",
        rusqlite::params![
            fake_pid,
            fake_start,
            chrono::Utc::now().to_rfc3339(),
            chrono::Utc::now().to_rfc3339()
        ],
    )
    .unwrap();
    drop(db);

    let mut child = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("native-host")
        .arg("--socket")
        .arg(&socket)
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read_native_frame(&mut stdout));
    });
    write_native_frame(
        &mut stdin,
        &serde_json::json!({"v": 1, "kind": "request", "id": 1, "command": "ping"}),
    );
    let response = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("native host did not replace the outdated server");
    assert_eq!(response["result"]["pong"], true, "{response}");
    assert_eq!(
        response["result"]["commit"],
        baton::version::COMMIT,
        "{response}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "outdated host was not stopped");
        std::thread::sleep(Duration::from_millis(20));
    }
    let store = baton::store::BatonStore::open(&db_path).unwrap();
    let claim = store
        .get_host_claim()
        .unwrap()
        .expect("replacement server should claim the store");
    assert_ne!(claim.pid, fake_pid);
    let replacement_pid = claim.pid;

    // A second helper connection finds a current host and must leave it alone.
    let mut second = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("native-host")
        .arg("--socket")
        .arg(&socket)
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut second_stdin = second.stdin.take().unwrap();
    let mut second_stdout = second.stdout.take().unwrap();
    let (second_sender, second_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = second_sender.send(read_native_frame(&mut second_stdout));
    });
    write_native_frame(
        &mut second_stdin,
        &serde_json::json!({"v": 1, "kind": "request", "id": 2, "command": "ping"}),
    );
    let second_response = second_receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("second native host did not answer ping");
    assert_eq!(second_response["result"]["pong"], true, "{second_response}");
    let claim_after = baton::store::BatonStore::open(&db_path)
        .unwrap()
        .get_host_claim()
        .unwrap()
        .expect("replacement server should keep its claim");
    assert_eq!(
        claim_after.pid, replacement_pid,
        "a current host must not be replaced"
    );
    drop(second_stdin);
    let _ = second.kill();
    let _ = second.wait();

    unsafe {
        libc::kill(replacement_pid as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while baton::process::process_identity_alive(claim.pid, Some(&claim.process_start)) {
        assert!(Instant::now() < deadline, "replacement server did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
#[test]
fn native_host_replaces_an_outdated_server_when_the_store_schema_is_older() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("serve.sock");
    let db_path = home.path().join("baton.sqlite");
    drop(baton::store::BatonStore::open(&db_path).unwrap());

    let exe = std::env::current_exe().unwrap();
    let mut fake = Command::new(exe)
        .args([
            "--exact",
            "fake_old_host_answers_ping_without_a_commit",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("BATON_TEST_FAKE_OLD_HOST_SOCKET", &socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(
            Instant::now() < deadline,
            "fake old host did not bind the socket"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let fake_pid = fake.id();
    let fake_start = baton::process::process_start(fake_pid).expect("fake host start time");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute(
        "INSERT INTO host_claim (singleton, host_id, kind, installation_id, pid, process_start, claimed_at, heartbeat_at) VALUES (1, 'old-host', 'serve', 'installation', ?, ?, ?, ?)",
        rusqlite::params![
            fake_pid,
            fake_start,
            chrono::Utc::now().to_rfc3339(),
            chrono::Utc::now().to_rfc3339()
        ],
    )
    .unwrap();
    // The running host wrote this store from an older release, so its schema
    // is below the helper's own version.
    db.pragma_update(None, "user_version", baton::store::SCHEMA_VERSION - 1)
        .unwrap();
    drop(db);

    let mut child = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("native-host")
        .arg("--socket")
        .arg(&socket)
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read_native_frame(&mut stdout));
    });
    write_native_frame(
        &mut stdin,
        &serde_json::json!({"v": 1, "kind": "request", "id": 1, "command": "ping"}),
    );
    let response = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("native host did not replace the outdated server on an older schema");
    assert_eq!(response["result"]["pong"], true, "{response}");
    assert_eq!(
        response["result"]["commit"],
        baton::version::COMMIT,
        "{response}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "outdated host was not stopped");
        std::thread::sleep(Duration::from_millis(20));
    }
    let db = rusqlite::Connection::open(&db_path).unwrap();
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        version,
        baton::store::SCHEMA_VERSION,
        "the replacement host migrates the older store"
    );
    drop(db);
    let store = baton::store::BatonStore::open(&db_path).unwrap();
    let claim = store
        .get_host_claim()
        .unwrap()
        .expect("replacement server should claim the store");
    assert_ne!(claim.pid, fake_pid, "the replacement host claims the store");
    let replacement_pid = claim.pid;

    unsafe {
        libc::kill(replacement_pid as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while baton::process::process_identity_alive(claim.pid, Some(&claim.process_start)) {
        assert!(Instant::now() < deadline, "replacement server did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn write_native_host_credentials(home: &std::path::Path) -> std::path::PathBuf {
    let dir = home.join("native-host");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("credentials.json");
    std::fs::write(
        &path,
        serde_json::json!({
            "grant_id": "native-test-grant",
            "secret": "native-test-secret",
            "scopes": ["read", "operate", "approve", "settings"],
        })
        .to_string(),
    )
    .unwrap();
    path
}

#[cfg(unix)]
#[test]
fn native_host_exits_when_the_host_socket_closes() {
    use std::os::unix::net::UnixListener;

    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("serve.sock");
    write_native_host_credentials(home.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        let response = serde_json::json!({
            "v": 1,
            "kind": "response",
            "id": request["id"],
            "ok": true,
            "result": {"pong": true},
        });
        stream
            .write_all(format!("{response}\n").as_bytes())
            .unwrap();
        stream.flush().unwrap();
        // Closing this stream must end the native host even while Chrome
        // keeps stdin open.
    });

    let mut child = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("native-host")
        .arg("--socket")
        .arg(&socket)
        .env("BATON_HOME", home.path())
        .env("BATON_NATIVE_HOST_NO_AUTOSTART", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read_native_frame(&mut stdout));
    });
    write_native_frame(
        &mut stdin,
        &serde_json::json!({"v": 1, "kind": "request", "id": 1, "command": "ping"}),
    );
    let response = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("native host answered ping");
    assert_eq!(response["result"]["pong"], true, "{response}");
    server.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("native host stayed alive after its host socket closed");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "native host exit status: {status:?}");
    drop(stdin);
}

#[cfg(unix)]
#[test]
fn native_host_exits_and_removes_credentials_when_revoked() {
    use std::os::unix::net::UnixListener;

    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("serve.sock");
    let credentials = write_native_host_credentials(home.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let (release_sender, release_receiver) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        let response = serde_json::json!({
            "v": 1,
            "kind": "response",
            "id": request["id"],
            "ok": false,
            "error": {"code": "revoked", "message": "grant revoked"},
        });
        stream
            .write_all(format!("{response}\n").as_bytes())
            .unwrap();
        stream.flush().unwrap();
        // Keep the stream open so exit is caused by revocation, not EOF.
        let _ = release_receiver.recv_timeout(Duration::from_secs(5));
    });

    let mut child = Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("native-host")
        .arg("--socket")
        .arg(&socket)
        .env("BATON_HOME", home.path())
        .env("BATON_NATIVE_HOST_NO_AUTOSTART", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    write_native_frame(
        &mut stdin,
        &serde_json::json!({"v": 1, "kind": "request", "id": 1, "command": "ping"}),
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = release_sender.send(());
            let _ = server.join();
            panic!("native host stayed alive after its grant was revoked");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = release_sender.send(());
    let _ = server.join();
    assert!(!credentials.exists(), "revoked credentials must be removed");
    assert!(status.success(), "native host exit status: {status:?}");
    drop(stdin);
}

#[cfg(unix)]
#[test]
fn native_host_starts_a_missing_server_on_demand() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("serve.sock");
    let binary = env!("CARGO_BIN_EXE_baton");
    let mut child = Command::new(binary)
        .arg("native-host")
        .arg("--socket")
        .arg(&socket)
        .env("BATON_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read_native_frame(&mut stdout));
    });
    write_native_frame(
        &mut stdin,
        &serde_json::json!({"v": 1, "kind": "request", "id": 1, "command": "ping"}),
    );
    let response = receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("native host did not start the server and answer ping");
    assert_eq!(response["id"], 1, "{response}");
    assert_eq!(response["result"]["pong"], true, "{response}");
    assert!(
        home.path().join("native-host/serve.log").is_file(),
        "auto-start should leave a server log"
    );

    let store = baton::store::BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let claim = store
        .get_host_claim()
        .unwrap()
        .expect("auto-started server should claim the store");
    assert!(claim.pid > 0);
    unsafe {
        libc::kill(claim.pid as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while baton::process::process_identity_alive(claim.pid, Some(&claim.process_start)) {
        assert!(
            Instant::now() < deadline,
            "auto-started server did not stop"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}
