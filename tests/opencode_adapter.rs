use baton::adapters::opencode::{OpenCodeAdapter, OpenCodeChild, OpenCodeSpawner};
use baton::adapters::{BatonAdapter, ForkSessionInput, ModelListInput, RevertSessionInput};
use baton::process::ProcessRecorder;
use baton::store::BatonStore;
use baton::types::PermissionMode;
use baton::types::{NativeSessionRef, ProviderId};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Minimal HTTP server speaking the opencode 1.x "next" flow: /api/info,
/// session create/model/prompt, and an SSE /api/event stream whose final
/// frames are held on a oneshot so the test can observe mid-turn deltas.
type Requests = Arc<Mutex<Vec<(String, String)>>>;

fn serve_opencode(
    listener: std::net::TcpListener,
    release: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    requests: Requests,
) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { break };
        let release = release.clone();
        let requests = requests.clone();
        std::thread::spawn(move || handle_connection(stream, &release, &requests));
    }
}

fn handle_connection(
    mut stream: std::net::TcpStream,
    release: &Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    requests: &Requests,
) {
    let mut buffer = [0u8; 8192];
    let mut head = Vec::new();
    loop {
        let read = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        head.extend_from_slice(&buffer[..read]);
        if let Some(header_end) = find_header_end(&head) {
            let mut request = head.split_off(header_end);
            let head_text = String::from_utf8_lossy(&head).to_string();
            let content_length = head_text
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                .unwrap_or(0);
            while request.len() < content_length {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                request.extend_from_slice(&buffer[..read]);
            }
            let path = head_text
                .lines()
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            let body =
                String::from_utf8_lossy(&request[..content_length.min(request.len())]).to_string();
            respond(stream, &path, release, requests, &body);
            return;
        }
    }
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

fn respond(
    mut stream: std::net::TcpStream,
    path: &str,
    release: &Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    requests: &Requests,
    body: &str,
) {
    let respond_json = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    };
    if path.starts_with("/api/model") {
        respond_json(
            &mut stream,
            "200 OK",
            r#"{"data":[{"providerID":"myprovider","id":"model-a"},{"providerID":"myprovider","id":"model-b"}]}"#,
        );
        return;
    }
    match path {
        "/api/info" => respond_json(&mut stream, "200 OK", r#"{"version":"fake"}"#),
        "/api/session" => respond_json(&mut stream, "200 OK", r#"{"data":{"id":"ses_test"}}"#),
        "/api/session/ses_test/model" => respond_json(&mut stream, "204 No Content", ""),
        "/api/session/ses_test/prompt" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "200 OK", r#"{"data":{"id":"msg_1"}}"#)
        }
        "/api/session/ses_test/form/frm_1/reply" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "204 No Content", "")
        }
        "/api/session/ses_test/interrupt" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "204 No Content", "")
        }
        "/session/ses_test/fork" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "200 OK", r#"{"id":"ses_fork"}"#)
        }
        "/api/session/ses_test/revert/stage" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            if value["messageID"] == "msg_bad" {
                respond_json(
                    &mut stream,
                    "500 Internal Server Error",
                    r#"{"error":"revert failed"}"#,
                );
            } else {
                respond_json(
                    &mut stream,
                    "200 OK",
                    r#"{"data":{"messageID":"msg_2","diff":"","files":[]}}"#,
                );
            }
        }
        "/api/session/ses_test/revert/commit" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "200 OK", "")
        }
        "/api/session/ses_test/revert/clear" => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "200 OK", "")
        }
        "/api/event" => {
            if release.lock().unwrap().is_none() {
                respond_json(
                    &mut stream,
                    "503 Service Unavailable",
                    "{\"error\":\"event stream disabled\"}",
                );
                return;
            }
            let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: keep-alive\r\n\r\n";
            if stream.write_all(headers.as_bytes()).is_err() {
                return;
            }
            let send = |stream: &mut std::net::TcpStream, frame: &Value| {
                let payload = format!("data: {}\n\n", serde_json::to_string(frame).unwrap());
                let _ = stream.write_all(payload.as_bytes());
                let _ = stream.flush();
            };
            let session = "ses_test";
            send(
                &mut stream,
                &json!({"type": "session.next.text.delta", "data": {"sessionID": session, "delta": "streamed "}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.created", "data": {"sessionID": "ses_child", "parentID": session, "title": "Explore", "agent": "general"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.execution.succeeded", "data": {"sessionID": "ses_child"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.created", "data": {"sessionID": "ses_child_2", "parentID": session, "title": "Review"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.next.tool.input.started", "data": {"sessionID": session, "callID": "call-1", "name": "read"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.next.tool.called", "data": {"sessionID": session, "callID": "call-1", "tool": "read", "input": {"path": "/work"}}}),
            );
            // The real 1.19 server omits the tool name on success; only the callID identifies it.
            send(
                &mut stream,
                &json!({"type": "session.next.tool.success", "data": {"sessionID": session, "callID": "call-1"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.next.step.ended", "data": {"sessionID": session, "finish": "tool-calls", "tokens": {"input": 10, "output": 2, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.next.text.delta", "data": {"sessionID": session, "delta": "live"}}),
            );
            let release = release
                .lock()
                .unwrap()
                .take()
                .expect("release channel present");
            let _ = release.blocking_recv();
            send(
                &mut stream,
                &json!({"type": "session.next.text.ended", "data": {"sessionID": session, "text": "streamed live"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.next.step.ended", "data": {"sessionID": session, "finish": "stop", "tokens": {"input": 5, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}),
            );
        }
        _ => respond_json(&mut stream, "404 Not Found", "{}"),
    }
}

#[tokio::test]
async fn dropping_an_opencode_adapter_kills_the_runtime_child() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        serve_opencode(
            listener,
            Arc::new(Mutex::new(None)),
            Arc::new(Mutex::new(Vec::new())),
        )
    });

    let pid_slot = Arc::new(Mutex::new(None));
    let pid_for_spawner = pid_slot.clone();
    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        *pid_for_spawner.lock().unwrap() = child.id();
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    let mut adapter = OpenCodeAdapter::new(spawner);
    adapter
        .list_models(ModelListInput {
            cwd: "/work".into(),
            auth_env: vec![],
        })
        .await
        .unwrap();
    let pid = pid_slot.lock().unwrap().expect("runtime child pid");
    drop(adapter);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !alive {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "dropping OpenCodeAdapter left process {pid} alive"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_adapter_forks_a_whole_native_session() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || {
        serve_opencode(listener, Arc::new(Mutex::new(None)), requests_for_server)
    });

    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    let mut adapter = OpenCodeAdapter::new(spawner);
    let forked = adapter
        .fork_session(ForkSessionInput {
            cwd: "/work".into(),
            model: "myprovider/model-a".into(),
            session: NativeSessionRef {
                native_session_id: "ses_test".into(),
                rollout_path: None,
            },
            auth_env: vec![],
            last_turn_id: None,
        })
        .await
        .unwrap();
    assert_eq!(forked.as_deref(), Some("ses_fork"));
    assert!(requests
        .lock()
        .unwrap()
        .iter()
        .any(|(path, _)| path == "/session/ses_test/fork"));

    let error = adapter
        .fork_session(ForkSessionInput {
            cwd: "/work".into(),
            model: "myprovider/model-a".into(),
            session: NativeSessionRef {
                native_session_id: "ses_test".into(),
                rollout_path: None,
            },
            auth_env: vec![],
            last_turn_id: Some("turn-1".into()),
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("whole sessions only"));
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_dispose_removes_the_tracked_process() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || {
        serve_opencode(listener, Arc::new(Mutex::new(None)), requests_for_server)
    });

    let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
    let recorder = ProcessRecorder::new(store.clone(), "/work");
    let spawner: OpenCodeSpawner = {
        let recorder = recorder.clone();
        Arc::new(move |_auth_env: &[(String, String)]| {
            let child = tokio::process::Command::new("sleep")
                .arg("60")
                .stdout(std::process::Stdio::null())
                .spawn()?;
            let pid = child.id().expect("sleep child pid");
            recorder.record(
                pid,
                ProviderId::OpenCode,
                Some(port),
                "fallback-not-from-ps",
            )?;
            Ok(OpenCodeChild {
                port,
                password: "pw".to_string(),
                child,
            })
        })
    };
    let mut adapter = OpenCodeAdapter::with_recorder(spawner, recorder);
    adapter
        .list_models(ModelListInput {
            cwd: "/work".into(),
            auth_env: vec![],
        })
        .await
        .unwrap();
    let rows = store.lock().unwrap().list_provider_processes().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].command.contains("sleep"));
    assert!(!rows[0].command.contains("fallback-not-from-ps"));
    assert!(rows[0].process_start.is_some());
    assert!(rows[0].owner_start.is_some());

    adapter.dispose().await.unwrap();

    assert!(store
        .lock()
        .unwrap()
        .list_provider_processes()
        .unwrap()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_adapter_streams_deltas_and_completes_on_next_flow() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (release_sender, release_receiver) = tokio::sync::oneshot::channel::<()>();
    let release_slot = Arc::new(Mutex::new(Some(release_receiver)));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || serve_opencode(listener, release_slot, requests_for_server));

    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    let mut adapter = OpenCodeAdapter::new(spawner);
    let models = adapter
        .list_models(ModelListInput {
            cwd: "/work".into(),
            auth_env: vec![],
        })
        .await
        .unwrap();
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, vec!["myprovider/model-a", "myprovider/model-b"]);
    let steer = adapter.steer_handle().expect("opencode exposes steering");
    let interrupt = adapter.interrupt_handle();
    let request = |text: &str| baton::adapters::SteerRequest {
        thread_id: "baton-thread".into(),
        turn: 1,
        text: text.into(),
    };
    assert_eq!(
        steer(request("too early")).await,
        baton::adapters::SteerOutcome::StaleTurn,
        "no active turn means the steer is stale"
    );

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn_task = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "baton-thread".into(),
                    cwd: "/work".into(),
                    model: "myprovider/custom-zai-org/glm-5-3".into(),
                    effort: None,
                    prompt: "hello".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            )
            .await
            .unwrap();
    });

    // Deltas (and the tool-calls step end) must arrive while the turn is held open.
    let mut early_events = Vec::new();
    let first_delta = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match event_receiver.try_recv() {
                Ok(baton::adapters::TurnEvent::TextDelta { text }) => break text,
                Ok(event) => early_events.push(event),
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("text delta arrives while the turn is in flight");
    assert_eq!(first_delta, "streamed ");
    assert!(
        !turn_task.is_finished(),
        "a tool-calls step must not complete the turn"
    );
    {
        let requests = requests.lock().unwrap();
        let clear = requests
            .iter()
            .position(|(path, _)| path.ends_with("/revert/clear"));
        let prompt = requests
            .iter()
            .position(|(path, _)| path == "/api/session/ses_test/prompt");
        assert!(
            clear.is_some() && clear < prompt,
            "a stale staged revert is cleared before the prompt: {:?}",
            *requests
        );
    }

    assert_eq!(
        steer(request("change direction")).await,
        baton::adapters::SteerOutcome::Delivered,
        "steering is delivered during the live turn"
    );
    let steer_body = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let bodies = requests.lock().unwrap().clone();
            if let Some((_, body)) = bodies.iter().find(|(path, body)| {
                path == "/api/session/ses_test/prompt" && body.contains("delivery")
            }) {
                break body.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("steer request reaches opencode");
    let steer_json: Value = serde_json::from_str(&steer_body).unwrap();
    assert_eq!(steer_json["delivery"], "steer");
    assert_eq!(steer_json["prompt"]["text"], "change direction");
    assert!(
        steer_json["id"]
            .as_str()
            .unwrap_or("")
            .starts_with("msg_baton_steer_"),
        "steer uses a stable native inbox id"
    );

    interrupt();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if requests
                .lock()
                .unwrap()
                .iter()
                .any(|(path, _)| path == "/api/session/ses_test/interrupt")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("interrupt request reaches opencode");

    let _ = release_sender.send(());
    tokio::time::timeout(Duration::from_secs(10), turn_task)
        .await
        .unwrap()
        .unwrap();

    let events: Vec<baton::adapters::TurnEvent> = early_events
        .into_iter()
        .chain(event_receiver.iter())
        .collect();
    let deltas: String = std::iter::once(first_delta)
        .chain(events.iter().filter_map(|event| match event {
            baton::adapters::TurnEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        }))
        .collect();
    assert_eq!(deltas, "streamed live");
    assert!(events.iter().any(|event| matches!(event, baton::adapters::TurnEvent::ToolStarted { tool, .. } if tool == "read")));
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::ToolStarted { detail: Some(detail), .. }
                if detail == "/work"
        )),
        "the called frame upgrades the tool row with its input"
    );
    assert!(events.iter().any(|event| matches!(event, baton::adapters::TurnEvent::ToolCompleted { tool, .. } if tool == "read")));
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::SubagentStarted { id: Some(id), name, .. }
                if id == "ses_child" && name == "Explore"
        )),
        "a child session becomes a subagent row"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::SubagentFinished { id: Some(id), status, .. }
                if id == "ses_child" && status == "done"
        )),
        "a child execution result finishes its row"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::SubagentStarted { id: Some(id), name, .. }
                if id == "ses_child_2" && name == "Review"
        )),
        "the still-running child gets a row"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::SubagentFinished { id: Some(id), status, .. }
                if id == "ses_child_2" && status == "stopped"
        )),
        "a child still running when the parent settles is stopped"
    );
    let completed = events
        .iter()
        .find_map(|event| match event {
            baton::adapters::TurnEvent::TurnCompleted {
                final_text,
                usage,
                native_session_id,
                ..
            } => Some((final_text.clone(), *usage, native_session_id.clone())),
            _ => None,
        })
        .expect("turn completed event");
    assert_eq!(
        completed.0, "streamed live",
        "final text comes from session.next.text.ended"
    );
    assert_eq!(
        completed.1.unwrap().input_tokens,
        15,
        "usage sums across steps"
    );
    assert_eq!(completed.2.as_deref(), Some("ses_test"));
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::ProviderTurnId { id } if id == "msg_1"
        )),
        "the prompt admission id is recorded for native rewind"
    );
    assert_eq!(
        steer(request("too late")).await,
        baton::adapters::SteerOutcome::StaleTurn,
        "steering after completion is rejected"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_adapter_stages_and_commits_a_history_only_revert() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || {
        serve_opencode(listener, Arc::new(Mutex::new(None)), requests_for_server)
    });

    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    let mut adapter = OpenCodeAdapter::new(spawner);
    let reverted = adapter
        .revert_session(RevertSessionInput {
            session: NativeSessionRef {
                native_session_id: "ses_test".into(),
                rollout_path: None,
            },
            before_turn_id: "msg_2".into(),
            auth_env: vec![],
        })
        .await
        .unwrap();
    assert!(reverted);
    {
        let requests = requests.lock().unwrap();
        let stage = requests
            .iter()
            .find(|(path, _)| path.ends_with("/revert/stage"))
            .expect("stage request");
        let body: Value = serde_json::from_str(&stage.1).unwrap();
        assert_eq!(body["messageID"], "msg_2");
        assert_eq!(body["files"], false, "native rewind never restores files");
        assert!(requests
            .iter()
            .any(|(path, _)| path.ends_with("/revert/commit")));
    }

    let error = adapter
        .revert_session(RevertSessionInput {
            session: NativeSessionRef {
                native_session_id: "ses_test".into(),
                rollout_path: None,
            },
            before_turn_id: "msg_bad".into(),
            auth_env: vec![],
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("revert"), "{error}");
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.ends_with("/revert/clear")),
        "a failed stage clears the pending revert"
    );
    adapter.dispose().await.unwrap();
}

/// A server that asks one OpenCode 2 form mid-turn and reports what the adapter
/// posts back. The form shape and the reply route come from the server's own
/// `Form.Info` schema and `/api/session/:sessionID/form/:formID` routes.
fn serve_opencode_with_form(
    listener: std::net::TcpListener,
    requests: Requests,
    form_session: &'static str,
) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { break };
        let requests = requests.clone();
        std::thread::spawn(move || handle_form_connection(stream, &requests, form_session));
    }
}

fn handle_form_connection(
    mut stream: std::net::TcpStream,
    requests: &Requests,
    form_session: &str,
) {
    let mut buffer = [0u8; 8192];
    let mut head = Vec::new();
    loop {
        let read = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        head.extend_from_slice(&buffer[..read]);
        if let Some(header_end) = find_header_end(&head) {
            let mut request = head.split_off(header_end);
            let head_text = String::from_utf8_lossy(&head).to_string();
            let content_length = head_text
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                .unwrap_or(0);
            while request.len() < content_length {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                request.extend_from_slice(&buffer[..read]);
            }
            let line = head_text.lines().next().unwrap_or("");
            let mut parts = line.split(' ');
            let method = parts.next().unwrap_or("").to_string();
            let path = parts.next().unwrap_or("").to_string();
            let body =
                String::from_utf8_lossy(&request[..content_length.min(request.len())]).to_string();
            respond_form(stream, &method, &path, requests, &body, form_session);
            return;
        }
    }
}

fn respond_form(
    mut stream: std::net::TcpStream,
    method: &str,
    path: &str,
    requests: &Requests,
    body: &str,
    form_session: &str,
) {
    let respond_json = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    };
    match (method, path) {
        ("GET", "/api/info") => respond_json(&mut stream, "200 OK", r#"{"version":"2.0.18"}"#),
        ("GET", "/api/model") | ("GET", _) if path.starts_with("/api/model") => respond_json(
            &mut stream,
            "200 OK",
            r#"{"data":[{"providerID":"p","id":"m"}]}"#,
        ),
        ("POST", "/api/session") => {
            respond_json(&mut stream, "200 OK", r#"{"data":{"id":"ses_test"}}"#)
        }
        ("POST", "/api/session/ses_test/prompt") => {
            respond_json(&mut stream, "200 OK", r#"{"data":{"id":"msg_1"}}"#)
        }
        ("GET", "/api/event") => {
            let headers =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            if stream.write_all(headers.as_bytes()).is_err() {
                return;
            }
            let send = |stream: &mut std::net::TcpStream, frame: &Value| {
                let payload = format!("data: {}\n\n", serde_json::to_string(frame).unwrap());
                let _ = stream.write_all(payload.as_bytes());
                let _ = stream.flush();
            };
            send(
                &mut stream,
                &json!({
                    "type": "form.created",
                    "data": { "form": {
                        "id": "frm_1",
                        "sessionID": form_session,
                        "title": "Questions",
                        "fields": [
                            {
                                "key": "q0",
                                "title": "Color preference",
                                "description": "Which color do you prefer?",
                                "type": "multiselect",
                                "options": [
                                    { "value": "Red", "label": "Red", "description": "Choose red" },
                                    { "value": "Blue", "label": "Blue" }
                                ]
                            },
                            {
                                "key": "q1",
                                "title": "Ship now?",
                                "type": "boolean"
                            }
                        ]
                    } }
                }),
            );
            // Hold the stream open until the reply lands so the adapter's turn
            // cannot finish before the assertion can see it.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let answered = requests
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(request_path, _)| request_path.contains("/form/frm_1"));
                if answered || std::time::Instant::now() > deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            send(
                &mut stream,
                &json!({"type": "session.next.text.ended", "data": {"sessionID": "ses_test", "text": "answered"}}),
            );
            send(
                &mut stream,
                &json!({"type": "session.next.step.ended", "data": {"sessionID": "ses_test", "finish": "stop", "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}),
            );
        }
        ("POST", path) if path.contains("/form/") => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "204 No Content", "")
        }
        ("DELETE", path) if path.contains("/form/") => {
            requests
                .lock()
                .unwrap()
                .push((path.to_string(), body.to_string()));
            respond_json(&mut stream, "204 No Content", "")
        }
        _ => respond_json(&mut stream, "404 Not Found", "{}"),
    }
}

async fn v2_form_round_trip(form_session: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || {
        serve_opencode_with_form(listener, requests_for_server, form_session)
    });

    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    let mut adapter = OpenCodeAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "baton-thread".into(),
                    cwd: "/work".into(),
                    model: "p/m".into(),
                    effort: None,
                    prompt: "ask me".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            )
            .await
            .unwrap();
    });

    let question = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            while let Ok(event) = event_receiver.try_recv() {
                if let baton::adapters::TurnEvent::QuestionRequest {
                    id,
                    questions,
                    source: _,
                    respond,
                } = event
                {
                    return (id, questions, respond);
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a form becomes a question request");
    assert_eq!(question.0, "opencode:frm_1");
    assert_eq!(question.1.len(), 2);
    assert_eq!(question.1[0].id, "q0");
    assert!(question.1[0].multi_select);
    assert_eq!(question.1[1].id, "q1");
    assert_eq!(
        question.1[1]
            .options
            .iter()
            .map(|option| option.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Yes", "No"]
    );
    question
        .2
        .send(vec![
            baton::types::QuestionAnswer {
                id: "q0".into(),
                answers: vec!["Blue".into(), "Red".into()],
            },
            baton::types::QuestionAnswer {
                id: "q1".into(),
                answers: vec!["Yes".into()],
            },
        ])
        .unwrap();

    tokio::time::timeout(Duration::from_secs(20), turn)
        .await
        .unwrap()
        .unwrap();

    let reply = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let found = requests
                .lock()
                .unwrap()
                .iter()
                .find(|(path, _)| path.contains("/form/frm_1"))
                .cloned();
            if let Some(found) = found {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the adapter posted the form answer");
    let body: Value = serde_json::from_str(&reply.1).unwrap();
    assert_eq!(
        body["answer"]["q0"],
        json!(["Blue", "Red"]),
        "a multiselect field answers with an array in option order"
    );
    assert_eq!(
        body["answer"]["q1"], "Yes",
        "a boolean field answers with one value"
    );
    reply.0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_adapter_answers_a_v2_form_through_the_reply_route() {
    let path = v2_form_round_trip("ses_test").await;
    assert_eq!(
        path, "/api/session/ses_test/form/frm_1/reply",
        "the reply goes to the session form route"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_adapter_answers_a_global_elicitation_form() {
    let path = v2_form_round_trip("global").await;
    assert_eq!(
        path, "/api/session/global/form/frm_1/reply",
        "a global MCP elicitation replies on the global form route"
    );
}

/// A server that accepts the prompt and then stays silent on the event
/// stream, the way opencode does when the selected model is missing from its
/// catalog. `messages` is the body served for the session message list.
fn serve_silent_opencode(
    listener: std::net::TcpListener,
    messages: &'static str,
    sync: Option<&'static str>,
    events: Option<&'static str>,
    requests: Requests,
) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let requests = requests.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut head = Vec::new();
            let header_end = loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                head.extend_from_slice(&buffer[..read]);
                if let Some(end) = find_header_end(&head) {
                    break end;
                }
            };
            let mut body = head.split_off(header_end);
            let head_text = String::from_utf8_lossy(&head).to_string();
            let content_length = head_text
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                .unwrap_or(0);
            while body.len() < content_length {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                body.extend_from_slice(&buffer[..read]);
            }
            let path = head_text
                .lines()
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            requests.lock().unwrap().push((path.clone(), String::new()));
            let respond_json = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            };
            match path.as_str() {
                "/api/info" => respond_json(&mut stream, "200 OK", r#"{"version":"fake"}"#),
                "/api/session" => {
                    respond_json(&mut stream, "200 OK", r#"{"data":{"id":"ses_test"}}"#)
                }
                "/api/session/ses_test/model" => respond_json(&mut stream, "204 No Content", ""),
                "/api/session/ses_test/revert/clear" => respond_json(&mut stream, "200 OK", ""),
                "/api/session/ses_test/prompt" => {
                    respond_json(&mut stream, "200 OK", r#"{"data":{"id":"msg_1"}}"#)
                }
                "/api/session/ses_test/message" => respond_json(&mut stream, "200 OK", messages),
                "/session/ses_test/message" => match sync {
                    Some(body) => respond_json(&mut stream, "200 OK", body),
                    None => respond_json(&mut stream, "404 Not Found", "{}"),
                },
                "/api/event" => {
                    let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: keep-alive\r\n\r\n";
                    if stream.write_all(headers.as_bytes()).is_err() {
                        return;
                    }
                    let frame = json!({"type": "server.connected", "data": {}});
                    let payload = format!("data: {}\n\n", serde_json::to_string(&frame).unwrap());
                    let _ = stream.write_all(payload.as_bytes());
                    if let Some(events) = events {
                        let _ = stream.write_all(events.as_bytes());
                    }
                    let _ = stream.flush();
                    // Hold the stream open so the reader never reconnects.
                    std::thread::sleep(Duration::from_secs(20));
                }
                _ => respond_json(&mut stream, "404 Not Found", "{}"),
            }
        });
    }
}

fn silent_opencode_adapter(
    messages: &'static str,
    sync: Option<&'static str>,
) -> (OpenCodeAdapter, Requests) {
    silent_opencode_adapter_with_events(messages, sync, None)
}

fn silent_opencode_adapter_with_events(
    messages: &'static str,
    sync: Option<&'static str>,
    events: Option<&'static str>,
) -> (OpenCodeAdapter, Requests) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || {
        serve_silent_opencode(listener, messages, sync, events, requests_for_server)
    });
    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    (
        OpenCodeAdapter::new(spawner).with_start_grace(Duration::from_millis(300)),
        requests,
    )
}

fn silent_turn_input() -> baton::adapters::TurnStartInput {
    baton::adapters::TurnStartInput {
        turn: 1,
        thread_id: "baton-thread".into(),
        cwd: "/work".into(),
        model: "anthropic/claude-sonnet-4-5".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    }
}

#[tokio::test]
async fn opencode_fails_fast_with_the_recorded_provider_error() {
    let (mut adapter, requests) = silent_opencode_adapter(
        r#"{"data":[{"type":"assistant","time":{"created":1,"completed":2},"finish":"error","content":[],"error":{"type":"unknown","message":"Provider request failed with HTTP 401: invalid x-api-key"}},{"type":"user","text":"hi"}]}"#,
        None,
    );
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let error = adapter
        .start_turn(silent_turn_input(), None, event_sender)
        .await
        .expect_err("a recorded provider error fails the turn");
    assert!(
        error.to_string().contains("invalid x-api-key"),
        "the turn carries the provider message: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the turn fails at the start grace, not the idle stop: {:?}",
        started.elapsed()
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path == "/api/session/ses_test/message"),
        "the adapter reads the session back: {:?}",
        requests.lock().unwrap()
    );
    let failed = event_receiver
        .try_iter()
        .any(|event| matches!(event, baton::adapters::TurnEvent::TurnFailed { error } if error.contains("invalid x-api-key")));
    assert!(failed, "a TurnFailed event carries the provider message");
}

#[tokio::test]
async fn a_foreign_legacy_tool_call_does_not_suppress_the_start_rescue() {
    let events = "data: {\"type\":\"session.tool.called\",\"data\":{\"sessionID\":\"ses_other\",\"callID\":\"call_1\",\"name\":\"edit\",\"input\":{\"filePath\":\"src/a.rs\",\"oldString\":\"old\"}}}\n\n";
    let (mut adapter, requests) = silent_opencode_adapter_with_events(
        r#"{"data":[]}"#,
        Some(
            r#"{"info":{"role":"assistant","finish":"stop","tokens":{"input":12,"output":1,"cache":{"read":0,"write":0}}},"parts":[{"type":"text","text":"OC_OK"}]}"#,
        ),
        Some(events),
    );
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(silent_turn_input(), None, event_sender),
    )
    .await
    .expect("a foreign legacy tool call must not start the idle wait");
    result.expect("the synchronous route settles the turn");
    let events: Vec<_> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } if final_text == "OC_OK"
        )),
        "the rescue completes the turn"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, baton::adapters::TurnEvent::ToolStarted { .. })),
        "a foreign session tool call emits no row"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the rescue runs at the start grace: {:?}",
        started.elapsed()
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path == "/session/ses_test/message"),
        "the rescue uses the synchronous message route"
    );
}

#[tokio::test]
async fn opencode_names_a_silent_start_after_the_grace() {
    let (mut adapter, _requests) = silent_opencode_adapter(r#"{"data":[]}"#, None);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let error = adapter
        .start_turn(silent_turn_input(), None, event_sender)
        .await
        .expect_err("a silent start fails the turn");
    let message = error.to_string();
    assert!(
        message.contains("started no step") && message.contains("/model"),
        "the error names the cause and the way out: {message}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the silent start fails at the grace: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn opencode_recovers_a_finished_answer_when_events_are_lost() {
    let (mut adapter, _requests) = silent_opencode_adapter(
        r#"{"data":[{"type":"assistant","time":{"created":1,"completed":2},"finish":"stop","content":[{"type":"text","text":"recovered answer"}]}]}"#,
        None,
    );
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(silent_turn_input(), None, event_sender)
        .await
        .expect("a completed answer settles the turn");
    let completed = event_receiver.try_iter().any(|event| {
        matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } if final_text == "recovered answer"
        )
    });
    assert!(
        completed,
        "the finished answer is read back from the session"
    );
}

/// A server whose provider list carries the catalog and whose event stream
/// completes one text-only turn. Used to prove where the catalog comes from
/// and which model the turn sends.
fn serve_catalog_opencode(listener: std::net::TcpListener, requests: Requests) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let requests = requests.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut head = Vec::new();
            let header_end = loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                head.extend_from_slice(&buffer[..read]);
                if let Some(end) = find_header_end(&head) {
                    break end;
                }
            };
            let mut body = head.split_off(header_end);
            let head_text = String::from_utf8_lossy(&head).to_string();
            let content_length = head_text
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                .unwrap_or(0);
            while body.len() < content_length {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                body.extend_from_slice(&buffer[..read]);
            }
            let path = head_text
                .lines()
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            requests
                .lock()
                .unwrap()
                .push((path.clone(), String::from_utf8_lossy(&body).to_string()));
            let respond_json = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            };
            match path.as_str() {
                "/api/info" => respond_json(&mut stream, "200 OK", r#"{"version":"fake"}"#),
                path if path.starts_with("/config/providers") => respond_json(
                    &mut stream,
                    "200 OK",
                    r#"{"providers":[{"id":"myprovider","models":{"model-a":{},"model-b":{}}},{"id":"opencode","models":{"free":{}}}]}"#,
                ),
                "/api/session" => {
                    respond_json(&mut stream, "200 OK", r#"{"data":{"id":"ses_test"}}"#)
                }
                "/api/session/ses_test/model" => respond_json(&mut stream, "204 No Content", ""),
                "/api/session/ses_test/revert/clear" => respond_json(&mut stream, "200 OK", ""),
                "/api/session/ses_test/prompt" => {
                    respond_json(&mut stream, "200 OK", r#"{"data":{"id":"msg_1"}}"#)
                }
                "/api/event" => {
                    let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: keep-alive\r\n\r\n";
                    if stream.write_all(headers.as_bytes()).is_err() {
                        return;
                    }
                    for frame in [
                        json!({"type": "session.next.step.started", "data": {"sessionID": "ses_test"}}),
                        json!({"type": "session.next.text.ended", "data": {"sessionID": "ses_test", "text": "ok"}}),
                        json!({"type": "session.next.step.ended", "data": {"sessionID": "ses_test", "finish": "stop", "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}),
                    ] {
                        let payload =
                            format!("data: {}\n\n", serde_json::to_string(&frame).unwrap());
                        if stream.write_all(payload.as_bytes()).is_err() {
                            return;
                        }
                    }
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_secs(20));
                }
                _ => respond_json(&mut stream, "404 Not Found", "{}"),
            }
        });
    }
}

fn catalog_opencode_adapter() -> (OpenCodeAdapter, Requests) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || serve_catalog_opencode(listener, requests_for_server));
    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    (OpenCodeAdapter::new(spawner), requests)
}

#[tokio::test]
async fn opencode_lists_the_provider_catalog() {
    let (mut adapter, requests) = catalog_opencode_adapter();
    let models = adapter
        .list_models(ModelListInput {
            cwd: "/work".into(),
            auth_env: vec![],
        })
        .await
        .unwrap();
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["myprovider/model-a", "myprovider/model-b", "opencode/free"]
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path.starts_with("/config/providers")),
        "the catalog comes from the provider list"
    );
}

#[tokio::test]
async fn opencode_uses_a_catalog_model_when_the_requested_one_is_missing() {
    let (mut adapter, requests) = catalog_opencode_adapter();
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "anthropic/claude-sonnet-4-5".into();
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("the turn finishes with a catalog model");
    let model_body = requests
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| path == "/api/session/ses_test/model")
        .map(|(_, body)| body.clone())
        .expect("the adapter sets the session model");
    assert!(
        model_body.contains("opencode") && model_body.contains("free"),
        "the fallback prefers the harness's own hosted model: {model_body}"
    );
    let events: Vec<_> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::Notice { text }
                if text.contains("has no model anthropic/claude-sonnet-4-5")
                    && text.contains("opencode/free")
        )),
        "the turn says which model it used instead"
    );
}

#[tokio::test]
async fn opencode_keeps_a_model_that_is_in_its_catalog() {
    let (mut adapter, requests) = catalog_opencode_adapter();
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "myprovider/model-b".into();
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("a catalog model runs unchanged");
    let model_body = requests
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| path == "/api/session/ses_test/model")
        .map(|(_, body)| body.clone())
        .expect("the adapter sets the session model");
    assert!(
        model_body.contains("model-b") && !model_body.contains("opencode"),
        "the chosen model is untouched: {model_body}"
    );
    assert!(
        !event_receiver.try_iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::Notice { text } if text.contains("has no model")
        )),
        "no fallback notice for a present model"
    );
}

#[tokio::test]
async fn opencode_rescues_a_prompt_that_started_no_step() {
    let (mut adapter, requests) = silent_opencode_adapter(
        r#"{"data":[]}"#,
        Some(
            r#"{"info":{"role":"assistant","finish":"stop","tokens":{"input":12,"output":1,"cache":{"read":0,"write":0}}},"parts":[{"type":"text","text":"OC_OK"}]}"#,
        ),
    );
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    adapter
        .start_turn(silent_turn_input(), None, event_sender)
        .await
        .expect("the synchronous route settles the turn");
    let events: Vec<_> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } if final_text == "OC_OK"
        )),
        "the rescued answer completes the turn"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the rescue runs at the start grace: {:?}",
        started.elapsed()
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path == "/session/ses_test/message"),
        "the rescue uses the synchronous message route"
    );

    requests.lock().unwrap().clear();
    let (sender, receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(silent_turn_input(), None, sender)
        .await
        .expect("the second turn reuses the synchronous route");
    let paths: Vec<String> = requests
        .lock()
        .unwrap()
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    assert!(
        paths.iter().any(|path| path == "/session/ses_test/message"),
        "a stalled provider goes straight to the synchronous route: {paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|path| path == "/api/session/ses_test/prompt"),
        "the second turn does not pay the grace again: {paths:?}"
    );
    assert!(
        receiver.try_iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } if final_text == "OC_OK"
        )),
        "the second turn settles"
    );
}

/// A server whose provider list carries per-model variants, records every
/// request, and reports the session row the adapter reads back after setting a
/// model. `session_json` is the body of `GET /api/session/ses_test`.
fn variant_opencode_server(
    listener: std::net::TcpListener,
    session_json: &'static str,
    catalog: Option<&'static str>,
    requests: Requests,
) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let requests = requests.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut head = Vec::new();
            let header_end = loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                head.extend_from_slice(&buffer[..read]);
                if let Some(end) = find_header_end(&head) {
                    break end;
                }
            };
            let mut body = head.split_off(header_end);
            let head_text = String::from_utf8_lossy(&head).to_string();
            let content_length = head_text
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                .unwrap_or(0);
            while body.len() < content_length {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                body.extend_from_slice(&buffer[..read]);
            }
            let path = head_text
                .lines()
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            requests
                .lock()
                .unwrap()
                .push((path.clone(), String::from_utf8_lossy(&body).to_string()));
            let respond_json = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            };
            match path.as_str() {
                "/api/info" => respond_json(&mut stream, "200 OK", r#"{"version":"fake"}"#),
                path if path.starts_with("/config/providers") => match catalog {
                    Some(body) => respond_json(&mut stream, "200 OK", body),
                    None => respond_json(&mut stream, "404 Not Found", "{}"),
                },
                "/api/session" => {
                    respond_json(&mut stream, "200 OK", r#"{"data":{"id":"ses_test"}}"#)
                }
                "/api/session/ses_test" => respond_json(&mut stream, "200 OK", session_json),
                "/api/session/ses_test/model" => respond_json(&mut stream, "204 No Content", ""),
                "/api/session/ses_test/revert/clear" => respond_json(&mut stream, "200 OK", ""),
                "/api/session/ses_test/prompt" => {
                    respond_json(&mut stream, "200 OK", r#"{"data":{"id":"msg_1"}}"#)
                }
                "/api/event" => {
                    let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: keep-alive\r\n\r\n";
                    if stream.write_all(headers.as_bytes()).is_err() {
                        return;
                    }
                    for frame in [
                        json!({"type": "session.next.step.started", "data": {"sessionID": "ses_test"}}),
                        json!({"type": "session.next.text.ended", "data": {"sessionID": "ses_test", "text": "ok"}}),
                        json!({"type": "session.next.step.ended", "data": {"sessionID": "ses_test", "finish": "stop", "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}}),
                    ] {
                        let payload =
                            format!("data: {}\n\n", serde_json::to_string(&frame).unwrap());
                        if stream.write_all(payload.as_bytes()).is_err() {
                            return;
                        }
                    }
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_secs(20));
                }
                _ => respond_json(&mut stream, "404 Not Found", "{}"),
            }
        });
    }
}

const VARIANT_CATALOG: &str = r#"{"providers":[{"id":"myprovider","models":{"model-a":{"variants":{"low":{},"high":{}}},"model-b":{}}},{"id":"opencode","models":{"free":{}}}]}"#;

fn variant_opencode_adapter(session_json: &'static str) -> (OpenCodeAdapter, Requests) {
    variant_opencode_adapter_with_catalog(session_json, Some(VARIANT_CATALOG))
}

fn variant_opencode_adapter_with_catalog(
    session_json: &'static str,
    catalog: Option<&'static str>,
) -> (OpenCodeAdapter, Requests) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || {
        variant_opencode_server(listener, session_json, catalog, requests_for_server)
    });
    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    (OpenCodeAdapter::new(spawner), requests)
}

fn recorded_body(requests: &Requests, path: &str) -> String {
    requests
        .lock()
        .unwrap()
        .iter()
        .find(|(recorded, body)| recorded == path && !body.is_empty())
        .map(|(_, body)| body.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn opencode_sends_the_requested_variant_and_reads_it_back() {
    let (mut adapter, requests) = variant_opencode_adapter(
        r#"{"data":{"id":"ses_test","model":{"providerID":"myprovider","id":"model-a","variant":"high"}}}"#,
    );
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "myprovider/model-a".into();
    input.effort = Some("high".into());
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("the turn finishes with the variant");
    let created = recorded_body(&requests, "/api/session");
    assert!(
        created.contains(r#""variant":"high""#),
        "session create carries the variant: {created}"
    );
    let selected = recorded_body(&requests, "/api/session/ses_test/model");
    assert!(
        selected.contains(r#""variant":"high""#),
        "model select carries the variant: {selected}"
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path == "/api/session/ses_test"),
        "the adapter reads the session back after setting the variant"
    );
    let notices: Vec<String> = event_receiver
        .try_iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::Notice { text } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        notices.iter().all(|text| !text.contains("variant")),
        "a matching read-back stays quiet: {notices:?}"
    );
}

#[tokio::test]
async fn opencode_drops_a_variant_the_model_does_not_list() {
    let (mut adapter, requests) = variant_opencode_adapter(r#"{"data":{"id":"ses_test"}}"#);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "myprovider/model-a".into();
    input.effort = Some("max".into());
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("the turn finishes on the model default");
    let created = recorded_body(&requests, "/api/session");
    assert!(
        !created.contains("variant"),
        "session create drops an unlisted variant: {created}"
    );
    let selected = recorded_body(&requests, "/api/session/ses_test/model");
    assert!(
        !selected.contains("variant"),
        "model select drops an unlisted variant: {selected}"
    );
    let notices: Vec<String> = event_receiver
        .try_iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::Notice { text } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        notices
            .iter()
            .any(|text| text.contains("has no variant max") && text.contains("myprovider/model-a")),
        "the turn says the variant was dropped: {notices:?}"
    );
}

#[tokio::test]
async fn opencode_notices_when_the_read_back_keeps_the_model_default() {
    let (mut adapter, _requests) = variant_opencode_adapter(
        r#"{"data":{"id":"ses_test","model":{"providerID":"myprovider","id":"model-a","variant":"default"}}}"#,
    );
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "myprovider/model-a".into();
    input.effort = Some("high".into());
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("the turn finishes");
    let notices: Vec<String> = event_receiver
        .try_iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::Notice { text } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        notices.iter().any(|text| text
            == "opencode reports variant default for myprovider/model-a, not high"),
        "the read-back names the variant the server kept: {notices:?}"
    );
}

#[tokio::test]
async fn opencode_passes_a_variant_through_when_the_catalog_has_no_entry() {
    let (mut adapter, requests) =
        variant_opencode_adapter_with_catalog(r#"{"data":{"id":"ses_test"}}"#, None);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "otherprovider/other-model".into();
    input.effort = Some("thinking".into());
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("the turn finishes");
    let created = recorded_body(&requests, "/api/session");
    assert!(
        created.contains(r#""variant":"thinking""#),
        "an absent catalog entry trusts the requested variant: {created}"
    );
}

#[tokio::test]
async fn opencode_lists_the_variants_each_model_reports() {
    let (mut adapter, _requests) = variant_opencode_adapter(r#"{"data":{"id":"ses_test"}}"#);
    let models = adapter
        .list_models(ModelListInput {
            cwd: "/work".into(),
            auth_env: vec![],
        })
        .await
        .unwrap();
    let a = models
        .iter()
        .find(|model| model.id == "myprovider/model-a")
        .unwrap();
    assert_eq!(a.efforts, vec!["low".to_string(), "high".to_string()]);
    let b = models
        .iter()
        .find(|model| model.id == "myprovider/model-b")
        .unwrap();
    assert!(b.efforts.is_empty());
}

/// A 1.x server: `/api/info` misses, and the event route admits the prompt
/// without starting a step, so the turn settles on the synchronous message
/// route. Both prompt routes must carry the variant.
fn serve_v1_variant(listener: std::net::TcpListener, requests: Requests) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let requests = requests.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut head = Vec::new();
            let header_end = loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                head.extend_from_slice(&buffer[..read]);
                if let Some(end) = find_header_end(&head) {
                    break end;
                }
            };
            let mut body = head.split_off(header_end);
            let head_text = String::from_utf8_lossy(&head).to_string();
            let content_length = head_text
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                .unwrap_or(0);
            while body.len() < content_length {
                let read = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(read) => read,
                };
                body.extend_from_slice(&buffer[..read]);
            }
            let path = head_text
                .lines()
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            requests
                .lock()
                .unwrap()
                .push((path.clone(), String::from_utf8_lossy(&body).to_string()));
            let respond_json = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            };
            match path.as_str() {
                path if path.starts_with("/config/providers") => respond_json(
                    &mut stream,
                    "200 OK",
                    r#"{"providers":[{"id":"myprovider","models":{"model-a":{"variants":{"low":{},"high":{}}}}}]}"#,
                ),
                "/session" => respond_json(&mut stream, "200 OK", r#"{"id":"ses_test"}"#),
                "/session/ses_test/prompt_async" => respond_json(&mut stream, "200 OK", "{}"),
                "/session/ses_test/message" if head_text.starts_with("GET") => {
                    respond_json(&mut stream, "200 OK", r#"{"data":[]}"#)
                }
                "/session/ses_test/message" => respond_json(
                    &mut stream,
                    "200 OK",
                    r#"{"info":{"role":"assistant","finish":"stop","tokens":{"input":2,"output":1,"cache":{"read":0,"write":0}}},"parts":[{"type":"text","text":"V1_OK"}]}"#,
                ),
                "/api/event" => {
                    let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: keep-alive\r\n\r\n";
                    if stream.write_all(headers.as_bytes()).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_secs(20));
                }
                _ => respond_json(&mut stream, "404 Not Found", "{}"),
            }
        });
    }
}

#[tokio::test]
async fn opencode_sends_the_variant_on_a_v1_prompt() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_server = requests.clone();
    std::thread::spawn(move || serve_v1_variant(listener, requests_for_server));
    let spawner: OpenCodeSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::null())
            .spawn()?;
        Ok(OpenCodeChild {
            port,
            password: "pw".to_string(),
            child,
        })
    });
    let mut adapter = OpenCodeAdapter::new(spawner).with_start_grace(Duration::from_millis(300));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut input = silent_turn_input();
    input.model = "myprovider/model-a".into();
    input.effort = Some("high".into());
    adapter
        .start_turn(input, None, event_sender)
        .await
        .expect("the v1 turn settles on the synchronous route");
    let prompt_async = recorded_body(&requests, "/session/ses_test/prompt_async");
    assert!(
        prompt_async.contains(r#""variant":"high""#),
        "prompt_async carries the variant: {prompt_async}"
    );
    let sync_message = recorded_body(&requests, "/session/ses_test/message");
    assert!(
        sync_message.contains(r#""variant":"high""#),
        "the synchronous message route carries the variant: {sync_message}"
    );
    let completed = event_receiver.try_iter().any(|event| {
        matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } if final_text == "V1_OK"
        )
    });
    assert!(completed, "the v1 turn completes");
}
