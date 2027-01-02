use baton::adapters::codex::CodexAdapter;
use baton::adapters::{
    duplex_halves, BatonAdapter, CompactSessionInput, ForkSessionInput, ModelListInput,
    RevertSessionInput, SteerOutcome, SteerRequest, TransportHalves, WarmInput,
};
use baton::types::{
    ApprovalDecision, GoalStatus, NativeSessionRef, PermissionMode, ProviderId, QuestionAnswer,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

type SubagentStart = (Option<String>, String, Option<String>, Option<String>);

async fn send(write: &mut tokio::io::DuplexStream, value: Value) {
    let mut serialized = serde_json::to_string(&value).unwrap();
    serialized.push('\n');
    write.write_all(serialized.as_bytes()).await.unwrap();
    write.flush().await.unwrap();
}

async fn fake_server_full_turn(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    params_sender: tokio::sync::mpsc::UnboundedSender<Value>,
    usage_updates: usize,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                let _ = params_sender.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-1", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/tokenUsage/updated",
                        "params": {
                            "threadId": "native-t1",
                            "turnId": "turn-1",
                            "tokenUsage": {
                                "last": { "inputTokens": 550, "cachedInputTokens": 500, "cacheWriteInputTokens": 0, "outputTokens": 20, "totalTokens": 570 },
                                "total": { "inputTokens": 600, "cachedInputTokens": 500, "cacheWriteInputTokens": 0, "outputTokens": 70, "totalTokens": 670 },
                                "modelContextWindow": 128000
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "dynamicToolCall", "id": "dyn-1", "namespace": "kb",
                                "tool": "lookup", "arguments": {}, "status": "inProgress"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "dynamicToolCall", "id": "dyn-1", "namespace": "kb",
                                "tool": "lookup", "arguments": {}, "status": "completed",
                                "success": true
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "imageView", "id": "img-1", "path": "/tmp/shot.png" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "enteredReviewMode", "id": "rev-1", "review": "review" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "exitedReviewMode", "id": "rev-2", "review": "review" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "webSearch", "id": "web-1", "query": "baton tui" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "webSearch", "id": "web-1", "query": "baton tui" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "mcpToolCall", "id": "mcp-1", "server": "docs",
                                "tool": "search", "status": "inProgress",
                                "arguments": { "query": "docs", "include": ["src/a.rs", "src/b.rs"] }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "mcpToolCall", "id": "mcp-1", "server": "docs",
                                "tool": "search", "status": "completed",
                                "arguments": { "query": "docs", "include": ["src/a.rs", "src/b.rs"] }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/reasoning/summaryTextDelta",
                        "params": { "threadId": "native-t1", "delta": "checking" }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/agentMessage/delta",
                        "params": { "threadId": "native-t1", "delta": "hel" }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "contextCompaction", "id": "compact-1" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "contextCompaction", "id": "compact-1" }
                        }
                    }),
                )
                .await;
                if usage_updates >= 2 {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "thread/tokenUsage/updated",
                            "params": {
                                "threadId": "native-t1",
                                "turnId": "turn-1",
                                "tokenUsage": {
                                    "last": { "inputTokens": 600, "cachedInputTokens": 500, "cacheWriteInputTokens": 0, "outputTokens": 70, "totalTokens": 670 },
                                    "total": { "inputTokens": 1200, "cachedInputTokens": 1000, "cacheWriteInputTokens": 0, "outputTokens": 140, "totalTokens": 1340 },
                                    "modelContextWindow": 128000
                                }
                            }
                        }),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "commandExecution", "id": "cmd-fail", "command": "cargo test",
                                "status": "failed", "exitCode": 1,
                                "aggregatedOutput": "Compiling baton\nusage: missing argument\n"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "commandExecution", "id": "cmd-declined",
                                "command": "rm -rf build", "status": "inProgress"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "commandExecution", "id": "cmd-declined",
                                "command": "rm -rf build", "status": "declined", "exitCode": -1,
                                "aggregatedOutput": "Command declined"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "fileChange", "id": "patch-declined",
                                "status": "declined",
                                "changes": [{
                                    "path": "src/declined.rs", "kind": { "type": "add" },
                                    "diff": "+let refused = true;\n"
                                }]
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-t1",
                            "turn": {
                                "id": "turn-1",
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "hello there" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_resume_with_approval(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut approval_sent = false;
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/resume" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
                if !approval_sent {
                    approval_sent = true;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": 77,
                            "method": "item/commandExecution/requestApproval",
                            "params": { "threadId": "native-existing", "command": "cargo test" }
                        }),
                    )
                    .await;
                }
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-approval", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-existing",
                            "turn": { "id": "turn-approval", "status": "completed", "items": [] }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct ArchivedThreadLog {
    methods: Vec<String>,
    names: Vec<String>,
    existing: Option<(String, String)>,
}

async fn fake_server_archived_thread(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    log: Arc<std::sync::Mutex<ArchivedThreadLog>>,
    start_archived: bool,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut archived = start_archived;
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        let thread_id = frame
            .get("params")
            .and_then(|params| params.get("threadId"))
            .and_then(Value::as_str)
            .unwrap_or("native-archived")
            .to_string();
        if !method.is_empty() {
            log.lock().unwrap().methods.push(method.clone());
        }
        match method.as_str() {
            "thread/read" => {
                let existing = log.lock().unwrap().existing.clone();
                let thread = match existing {
                    Some((name, preview)) => {
                        json!({ "id": thread_id, "name": name, "preview": preview })
                    }
                    None => json!({ "id": thread_id, "preview": "" }),
                };
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "thread": thread } }),
                )
                .await;
            }
            "thread/name/set" => {
                if let Some(name) = frame
                    .get("params")
                    .and_then(|params| params.get("name"))
                    .and_then(Value::as_str)
                {
                    log.lock().unwrap().names.push(name.to_string());
                }
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "thread/resume" => {
                if archived {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32600,
                                "message": format!(
                                    "session {thread_id} is archived. Run `codex unarchive {thread_id}` to unarchive it first."
                                )
                            }
                        }),
                    )
                    .await;
                } else {
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
            }
            "thread/fork" => {
                if archived {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32600,
                                "message": format!(
                                    "session {thread_id} is archived. Run `codex unarchive {thread_id}` to unarchive it first."
                                )
                            }
                        }),
                    )
                    .await;
                } else {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "thread": { "id": "native-fork" } }
                        }),
                    )
                    .await;
                }
            }
            "thread/archive" => {
                archived = true;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/unarchive" => {
                archived = false;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": thread_id } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-archived", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": thread_id,
                            "turn": {
                                "id": "turn-archived",
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "restored" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_plan(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-plan", "path": null } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-plan", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/plan/updated",
                        "params": {
                            "threadId": "native-plan",
                            "turnId": "turn-plan",
                            "explanation": "Two checks",
                            "plan": [
                                { "step": "Inspect the parser", "status": "completed" },
                                { "step": "Add the regression", "status": "inProgress" }
                            ]
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-plan",
                            "turn": { "id": "turn-plan", "status": "completed", "items": [] }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_goals(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-goal", "path": null } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-goal", "status": "inProgress" } }
                    }),
                )
                .await;
                for status in [
                    "active",
                    "paused",
                    "blocked",
                    "usageLimited",
                    "budgetLimited",
                    "complete",
                    "mystery",
                ] {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "thread/goal/updated",
                            "params": {
                                "threadId": "native-goal",
                                "goal": {
                                    "objective": "ship it",
                                    "status": status,
                                    "tokenBudget": null,
                                    "tokensUsed": 0,
                                    "timeUsedSeconds": 0
                                }
                            }
                        }),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/goal/updated",
                        "params": {
                            "threadId": "native-goal",
                            "goal": { "objective": "   ", "status": "active" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/goal/cleared",
                        "params": { "threadId": "native-goal" }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-goal",
                            "turn": { "id": "turn-goal", "status": "completed", "items": [] }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_with_question(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    responses: tokio::sync::mpsc::UnboundedSender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut question_sent = false;
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-question", "path": null } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                // The question arrives before the turn/start response, which is
                // the race that used to label the session thread a child.
                if !question_sent {
                    question_sent = true;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": 91,
                            "method": "item/tool/requestUserInput",
                            "params": {
                                "threadId": "native-question",
                                "turnId": "turn-question",
                                "itemId": "call-question",
                                "questions": [{
                                    "id": "schema_preference",
                                    "header": "Fixture",
                                    "question": "Strict schemas or UI flexibility?",
                                    "isOther": true,
                                    "isSecret": false,
                                    "options": [
                                        { "label": "Strict schemas", "description": "Tight validation" },
                                        { "label": "UI flexibility", "description": "Looser validation" }
                                    ]
                                }]
                            }
                        }),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-question", "status": "inProgress" } }
                    }),
                )
                .await;
            }
            _ => {
                if id == Some(Value::from(91)) {
                    let _ = responses.send(frame);
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "turn/completed",
                            "params": {
                                "threadId": "native-question",
                                "turn": { "id": "turn-question", "status": "completed", "items": [] }
                            }
                        }),
                    )
                    .await;
                }
            }
        }
    }
}

async fn fake_server_fork(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    params_sender: tokio::sync::mpsc::UnboundedSender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/fork" => {
                let _ = params_sender.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-forked" } }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_revert(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    params_sender: tokio::sync::mpsc::UnboundedSender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/resume" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/revert" => {
                let _ = params_sender.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_compact(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    params_sender: tokio::sync::mpsc::UnboundedSender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/resume" => {
                let _ = params_sender.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/compact/start" => {
                let _ = params_sender.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/started",
                        "params": {
                            "threadId": "native-source",
                            "turn": { "id": "turn-compact", "status": "inProgress" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/tokenUsage/updated",
                        "params": {
                            "threadId": "native-source",
                            "turnId": "turn-compact",
                            "tokenUsage": {
                                "last": { "totalTokens": 175000 },
                                "total": { "totalTokens": 175000 },
                                "modelContextWindow": 200000
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-source",
                            "item": { "type": "contextCompaction", "id": "compact-1" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/tokenUsage/updated",
                        "params": {
                            "threadId": "native-source",
                            "turnId": "turn-compact",
                            "tokenUsage": {
                                "last": { "totalTokens": 19000 },
                                "total": { "totalTokens": 194000 },
                                "modelContextWindow": 200000
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-source",
                            "item": { "type": "contextCompaction", "id": "compact-1" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-source",
                            "turn": { "id": "turn-compact", "status": "completed", "items": [] }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_compaction_drop(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-1", "status": "inProgress" } }
                    }),
                )
                .await;
                let usage = |tokens: i64| {
                    json!({
                        "jsonrpc": "2.0",
                        "method": "thread/tokenUsage/updated",
                        "params": {
                            "threadId": "native-t1",
                            "turnId": "turn-1",
                            "tokenUsage": {
                                "last": { "totalTokens": tokens },
                                "total": { "totalTokens": tokens },
                                "modelContextWindow": 128000
                            }
                        }
                    })
                };
                send(&mut write, usage(1000)).await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "contextCompaction", "id": "compact-drop" }
                        }
                    }),
                )
                .await;
                send(&mut write, usage(250)).await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": { "type": "contextCompaction", "id": "compact-drop" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-t1",
                            "turn": {
                                "id": "turn-1",
                                "status": "completed",
                                "items": [
                                    {
                                        "type": "agentMessage",
                                        "id": "msg-1",
                                        "text": "done",
                                        "phase": "final_answer"
                                    }
                                ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_mcp_progress(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-1", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "mcpToolCall", "id": "mcp-1",
                                "server": "srv", "tool": "scan",
                                "arguments": {}, "status": "inProgress"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/mcpToolCall/progress",
                        "params": {
                            "threadId": "native-t1",
                            "turnId": "turn-1",
                            "itemId": "mcp-1",
                            "message": "Scanning 12 of 30 partitions"
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "mcpToolCall", "id": "mcp-1",
                                "server": "srv", "tool": "scan",
                                "arguments": {}, "status": "completed"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-t1",
                            "turn": {
                                "id": "turn-1",
                                "status": "completed",
                                "items": [
                                    {
                                        "type": "agentMessage",
                                        "id": "msg-1",
                                        "text": "done",
                                        "phase": "final_answer"
                                    }
                                ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_models(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "model/list" => {
                let cursor = frame
                    .get("params")
                    .and_then(|params| params.get("cursor"))
                    .and_then(Value::as_str);
                let result = if cursor.is_none() {
                    json!({
                        "data": [
                            {
                                "id": "alpha-id",
                                "model": "alpha-model",
                                "hidden": false,
                                "supportedReasoningEfforts": [
                                    { "reasoningEffort": "low", "description": "fast" },
                                    { "reasoningEffort": "ultra", "description": "deep" }
                                ]
                            },
                            { "id": "hidden-id", "model": "hidden-model", "hidden": true }
                        ],
                        "nextCursor": "page-2"
                    })
                } else {
                    json!({
                        "data": [
                            { "id": "beta-id", "model": "beta-model", "hidden": false }
                        ],
                        "nextCursor": null
                    })
                };
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_server_rate_limits(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "account/rateLimits/read" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "rateLimits": {
                                "planType": "plus",
                                "primary": { "usedPercent": 12, "windowDurationMins": 300 }
                            },
                            "rateLimitsByLimitId": {
                                "codex": {
                                    "planType": "pro",
                                    "primary": { "usedPercent": 34, "windowDurationMins": 300 }
                                }
                            },
                            "rateLimitResetCredits": null
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reads_rate_limits_without_a_turn() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_rate_limits(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let info = tokio::time::timeout(Duration::from_secs(10), adapter.read_rate_limits(&[]))
        .await
        .expect("rate-limit read completes")
        .expect("rate-limit read succeeds")
        .expect("codex reports a snapshot");
    assert_eq!(info.plan_type.as_deref(), Some("pro"));
    assert_eq!(info.primary.expect("primary").used_percent, 34);
    adapter.dispose().await.unwrap();
}

async fn fake_server_reset_credit(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    params_sender: tokio::sync::mpsc::UnboundedSender<Value>,
    outcome: &'static str,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "account/rateLimitResetCredit/consume" => {
                let _ = params_sender.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_spends_a_reset_credit_with_camel_case_params() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let params_sender = params_sender.clone();
            tokio::spawn(fake_server_reset_credit(
                server_read,
                server_write,
                params_sender,
                "reset",
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.consume_rate_limit_reset_credit(&[], "key-1", Some("credit-1")),
    )
    .await
    .expect("consume completes")
    .expect("consume succeeds");
    assert_eq!(outcome, baton::types::RateLimitResetCreditOutcome::Reset);
    let params = params_receiver.try_recv().expect("one consume request");
    assert_eq!(
        params,
        json!({ "idempotencyKey": "key-1", "creditId": "credit-1" })
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reset_credit_without_a_credit_id_omits_the_field() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let params_sender = params_sender.clone();
            tokio::spawn(fake_server_reset_credit(
                server_read,
                server_write,
                params_sender,
                "nothingToReset",
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.consume_rate_limit_reset_credit(&[], "key-2", None),
    )
    .await
    .expect("consume completes")
    .expect("consume succeeds");
    assert_eq!(
        outcome,
        baton::types::RateLimitResetCreditOutcome::NothingToReset
    );
    let params = params_receiver.try_recv().expect("one consume request");
    assert_eq!(params, json!({ "idempotencyKey": "key-2" }));
    assert!(params.get("creditId").is_none());
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_refuses_a_reset_credit_without_a_key_before_spawning() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            panic!("an empty key must be refused before the runtime starts");
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let error = adapter
        .consume_rate_limit_reset_credit(&[], "  ", Some("credit-1"))
        .await
        .expect_err("an empty key is refused");
    assert!(error.to_string().contains("idempotency key"), "{error}");
    let error = adapter
        .consume_rate_limit_reset_credit(&[], "key-3", Some("  "))
        .await
        .expect_err("an empty credit id is refused");
    assert!(error.to_string().contains("credit id"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reports_mcp_task_progress_on_the_running_row() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_mcp_progress(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
                effort: None,
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let progress = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolProgress { id, label } => Some((id.clone(), label.clone())),
        _ => None,
    });
    assert_eq!(
        progress,
        Some((
            Some("mcp-1".to_string()),
            "mcp srv/scan Scanning 12 of 30 partitions".to_string()
        ))
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_lists_visible_models_across_pages() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_models(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let models = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.list_models(ModelListInput {
            cwd: "/work".into(),
            auth_env: vec![],
        }),
    )
    .await
    .expect("model list completes")
    .expect("model list succeeds");
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, vec!["alpha-model", "beta-model"]);
    assert_eq!(
        models[0].efforts,
        vec!["low".to_string(), "ultra".to_string()],
        "the live model list carries the efforts each model advertises"
    );
    assert!(
        models[1].efforts.is_empty(),
        "a model with no levels reports none"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_compacts_a_native_thread() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_compact(
                server_read,
                server_write,
                params_sender.clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.compact_session(CompactSessionInput {
            thread_id: "baton-thread".into(),
            native_session_id: "native-source".into(),
            cwd: "/work".into(),
            model: "gpt-5".into(),
            effort: None,
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
        }),
    )
    .await
    .expect("compaction completes")
    .expect("compaction succeeds");
    assert!(outcome.compacted);
    assert_eq!(outcome.before, Some(175_000));
    assert_eq!(outcome.after, Some(19_000));
    let resumed = params_receiver.recv().await.expect("resume params");
    assert_eq!(resumed["threadId"], "native-source");
    let compact = params_receiver.recv().await.expect("compact params");
    assert_eq!(compact["threadId"], "native-source");
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_shows_the_mid_turn_compaction_drop() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_compaction_drop(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
                effort: None,
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let detail = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolCompleted { tool, detail, .. } if tool == "compact" => {
            detail.clone()
        }
        _ => None,
    });
    assert_eq!(
        detail.as_deref(),
        Some("context compacted | 1.0k -> 250 tokens")
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reverts_a_native_turn() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_revert(
                server_read,
                server_write,
                params_sender.clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let reverted = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.revert_session(RevertSessionInput {
            session: NativeSessionRef {
                native_session_id: "native-source".into(),
                rollout_path: None,
            },
            before_turn_id: "turn-remove".into(),
            auth_env: vec![],
        }),
    )
    .await
    .expect("revert completes")
    .expect("revert succeeds");
    assert!(reverted);
    let params = tokio::time::timeout(Duration::from_secs(2), params_receiver.recv())
        .await
        .expect("revert params arrive")
        .expect("revert params channel");
    assert_eq!(params["threadId"], "native-source");
    assert_eq!(params["beforeTurnId"], "turn-remove");
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_forks_a_native_thread() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_fork(
                server_read,
                server_write,
                params_sender.clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let forked = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.fork_session(ForkSessionInput {
            cwd: "/work".into(),
            model: "gpt-6.1-sol".into(),
            session: NativeSessionRef {
                native_session_id: "native-source".into(),
                rollout_path: None,
            },
            auth_env: vec![],
            last_turn_id: Some("turn-source".into()),
        }),
    )
    .await
    .expect("fork completes")
    .expect("fork succeeds");
    assert_eq!(forked.as_deref(), Some("native-forked"));
    let params = tokio::time::timeout(Duration::from_secs(2), params_receiver.recv())
        .await
        .expect("fork params arrive")
        .expect("fork params channel");
    assert_eq!(params["threadId"], "native-source");
    assert_eq!(params["lastTurnId"], "turn-source");
    assert_eq!(params["excludeTurns"], true);
    assert_eq!(params["cwd"], "/work");
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_runs_a_full_turn() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_full_turn(
                server_read,
                server_write,
                params_sender.clone(),
                1,
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
                effort: Some("high".into()),
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");

    let params = tokio::time::timeout(Duration::from_secs(2), params_receiver.recv())
        .await
        .expect("turn/start params arrive")
        .expect("turn/start params channel");
    assert_eq!(params["effort"], "high");
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let completed = events
        .iter()
        .find_map(|event| match event {
            baton::adapters::TurnEvent::TurnCompleted {
                final_text,
                usage,
                native_session_id,
                rollout_path,
            } => Some((
                final_text.clone(),
                *usage,
                native_session_id.clone(),
                rollout_path.clone(),
            )),
            _ => None,
        })
        .expect("turn completed event");
    assert_eq!(completed.0, "hello there");
    assert_eq!(completed.2.as_deref(), Some("native-t1"));
    assert_eq!(completed.3.as_deref(), Some("/rollout.jsonl"));
    let usage = completed.1.unwrap();
    assert_eq!(usage.input_tokens, 50);
    assert_eq!(usage.cache_read_tokens, 500);
    let context_window = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ContextWindow { tokens } => Some(*tokens),
        _ => None,
    });
    assert_eq!(context_window, Some(128_000));
    let context_used = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ContextUsed { tokens } => Some(*tokens),
        _ => None,
    });
    assert_eq!(context_used, Some(570));
    let deltas: String = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, "hel");
    let reasoning: String = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::ReasoningDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "checking");
    let web = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolStarted { tool, detail, .. } if tool == "web search" => {
            Some(detail.clone())
        }
        _ => None,
    });
    assert_eq!(web, Some(Some("baton tui".to_string())));
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolCompleted { tool, .. } if tool == "web search"
    )));
    let mcp_started = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolStarted { tool, detail, .. }
            if tool == "mcp docs/search" =>
        {
            Some(detail.clone())
        }
        _ => None,
    });
    assert_eq!(
        mcp_started,
        Some(Some(
            "include: [\"src/a.rs\",\"src/b.rs\"], query: docs".to_string()
        ))
    );
    let mcp_completed = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolCompleted {
            tool,
            detail,
            exit_code,
            ..
        } if tool == "mcp docs/search" => Some((detail.clone(), *exit_code)),
        _ => None,
    });
    assert_eq!(
        mcp_completed,
        Some((
            Some("include: [\"src/a.rs\",\"src/b.rs\"], query: docs".to_string()),
            Some(0)
        ))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolStarted { tool, .. } if tool == "tool kb/lookup"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolCompleted { tool, exit_code, .. }
            if tool == "tool kb/lookup" && *exit_code == Some(0)
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolCompleted { tool, detail, .. }
            if tool == "image" && detail.as_deref() == Some("/tmp/shot.png")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolCompleted { tool, detail, exit_code, .. }
            if tool == "shell"
                && *exit_code == Some(1)
                && detail.as_deref() == Some("cargo test | usage: missing argument")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolCompleted { tool, exit_code, .. }
            if tool == "review" && *exit_code == Some(0)
    )));
    let provider_turn = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ProviderTurnId { id } => Some(id.clone()),
        _ => None,
    });
    assert_eq!(provider_turn.as_deref(), Some("turn-1"));
    let compacted = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolStarted { tool, detail, .. } if tool == "compact" => {
            Some(detail.clone())
        }
        _ => None,
    });
    assert_eq!(compacted, Some(Some("compacting context".to_string())));
    assert!(events.iter().any(|event| matches!(
        event,
        baton::adapters::TurnEvent::ToolCompleted { tool, exit_code, .. }
            if tool == "compact" && *exit_code == Some(0)
    )));
    let declined_command = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolCompleted {
            id,
            tool,
            exit_code,
            declined,
            ..
        } if id.as_deref() == Some("cmd-declined") => Some((tool.clone(), *exit_code, *declined)),
        _ => None,
    });
    assert_eq!(
        declined_command,
        Some(("shell".to_string(), None, true)),
        "a declined command has no exit code even when the server sends a sentinel"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::ToolOutput { id, .. }
                if id.as_deref() == Some("cmd-declined")
        )),
        "a declined command has no output to show"
    );
    let declined_patch = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::ToolCompleted {
            id, tool, declined, ..
        } if id.as_deref() == Some("patch-declined") => Some((tool.clone(), *declined)),
        _ => None,
    });
    assert_eq!(
        declined_patch,
        Some(("created".to_string(), true)),
        "a declined patch is not a completed edit"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::DiffPatch { text, .. }
                if text.contains("src/declined.rs")
        )),
        "a declined patch must not join the turn diff"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_accumulates_usage_across_two_responses() {
    let (params_sender, mut params_receiver) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_full_turn(
                server_read,
                server_write,
                params_sender.clone(),
                2,
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
                effort: Some("high".into()),
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        )
        .await
        .expect("turn should complete");
    let _ = tokio::time::timeout(Duration::from_secs(2), params_receiver.recv())
        .await
        .expect("turn/start params arrive")
        .expect("turn/start params channel");
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let usage = events
        .iter()
        .find_map(|event| match event {
            baton::adapters::TurnEvent::TurnCompleted { usage, .. } => *usage,
            _ => None,
        })
        .expect("turn completed event with usage");
    assert_eq!(usage.input_tokens, 150);
    assert_eq!(usage.cache_read_tokens, 1000);
    assert_eq!(usage.output_tokens, 90);
    let context_used = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::ContextUsed { tokens } => Some(*tokens),
            _ => None,
        })
        .next_back();
    assert_eq!(context_used, Some(670));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_maps_plan_updates() {
    let spawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_plan(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
                effort: None,
                prompt: "plan".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("plan turn completes")
    .expect("plan turn succeeds");

    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::PlanUpdated {
                provider,
                plan_id,
                turn_id,
                entries,
                explanation,
            } if *provider == baton::types::ProviderKey::from(ProviderId::Codex)
                    && plan_id.is_none()
                    && turn_id.as_deref() == Some("turn-plan")
                    && explanation.as_deref() == Some("Two checks")
                    && entries.len() == 2
                    && entries[0].content == "Inspect the parser"
                    && entries[0].status == "completed"
                    && entries[1].content == "Add the regression"
                    && entries[1].status == "in_progress"
        )),
        "plan event missing: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_maps_goal_notifications() {
    let spawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_goals(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
                effort: None,
                prompt: "goal".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("goal turn completes")
    .expect("goal turn succeeds");

    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let goals: Vec<(Option<String>, GoalStatus)> = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::ThreadGoal { goal, status } => {
                Some((goal.clone(), *status))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        goals,
        vec![
            (Some("ship it".into()), GoalStatus::Active),
            (Some("ship it".into()), GoalStatus::Paused),
            (Some("ship it".into()), GoalStatus::Blocked),
            (Some("ship it".into()), GoalStatus::UsageLimited),
            (Some("ship it".into()), GoalStatus::BudgetLimited),
            (Some("ship it".into()), GoalStatus::Complete),
            (None, GoalStatus::Active),
        ],
        "every Codex goal status maps, unknown and blank are ignored, cleared clears: {goals:?}"
    );
    adapter.dispose().await.unwrap();
}

async fn fake_server_gated_streaming(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    release: tokio::sync::oneshot::Receiver<()>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut release = Some(release);
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-stream", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-stream", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/agentMessage/delta",
                        "params": { "threadId": "native-stream", "delta": "streamed " }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/agentMessage/delta",
                        "params": { "threadId": "native-stream", "delta": "live" }
                    }),
                )
                .await;
                if let Some(release) = release.take() {
                    let _ = release.await;
                }
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-stream",
                            "turn": {
                                "id": "turn-stream",
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "streamed live" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_streams_deltas_before_turn_completion() {
    let (release_sender, release_receiver) = tokio::sync::oneshot::channel::<()>();
    let release_slot = std::sync::Mutex::new(Some(release_receiver));
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let release = release_slot
                .lock()
                .unwrap()
                .take()
                .expect("spawner called once");
            tokio::spawn(fake_server_gated_streaming(
                server_read,
                server_write,
                release,
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn_task = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "baton-thread".into(),
                    cwd: "/work".into(),
                    model: "gpt-6.1-sol".into(),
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

    // The fake server holds turn/completed until released, so any delta observed
    // here proves the adapter forwards deltas while the turn is still running.
    let first_delta = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match event_receiver.try_recv() {
                Ok(baton::adapters::TurnEvent::TextDelta { text }) => break text,
                Ok(_) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("text delta arrives while the turn is in flight");
    assert_eq!(first_delta, "streamed ");
    assert!(
        !turn_task.is_finished(),
        "turn must not complete before release"
    );

    let _ = release_sender.send(());
    tokio::time::timeout(Duration::from_secs(10), turn_task)
        .await
        .unwrap()
        .unwrap();

    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let deltas: String = std::iter::once(first_delta)
        .chain(events.iter().filter_map(|event| match event {
            baton::adapters::TurnEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        }))
        .collect();
    assert_eq!(deltas, "streamed live");
    let completed = events
        .iter()
        .find_map(|event| match event {
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } => {
                Some(final_text.clone())
            }
            _ => None,
        })
        .expect("turn completed event");
    assert_eq!(completed, "streamed live");
}

async fn fake_server_retry_activity(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-retry", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-retry", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "error",
                        "params": {
                            "threadId": "native-retry",
                            "willRetry": true,
                            "error": {
                                "message": "stream disconnected   during response",
                                "codexErrorInfo": { "httpConnectionFailed": { "httpStatusCode": 503 } }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "error",
                        "params": {
                            "threadId": "native-retry",
                            "willRetry": false,
                            "error": { "message": "unrelated fatal error" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-retry",
                            "turn": {
                                "id": "turn-retry",
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "recovered" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reports_retry_activity_only_when_the_server_will_retry() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_retry_activity(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.1-sol".into(),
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
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let retries: Vec<&baton::adapters::TurnEvent> = events
        .iter()
        .filter(|event| matches!(event, baton::adapters::TurnEvent::RetryActivity { .. }))
        .collect();
    assert_eq!(retries.len(), 1, "{events:?}");
    match retries[0] {
        baton::adapters::TurnEvent::RetryActivity { kind, message } => {
            assert_eq!(*kind, baton::adapters::RetryKind::ConnectionError);
            assert_eq!(message, "stream disconnected during response");
        }
        _ => unreachable!(),
    }
    let retry_index = events
        .iter()
        .position(|event| matches!(event, baton::adapters::TurnEvent::RetryActivity { .. }))
        .expect("retry activity");
    let completed_index = events
        .iter()
        .position(|event| matches!(event, baton::adapters::TurnEvent::TurnCompleted { .. }))
        .expect("turn completed");
    assert!(retry_index < completed_index, "{events:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_resumes_sessions_and_maps_approvals() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_resume_with_approval(server_read, server_write));
            Ok(halves)
        },
    );
    let adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let mut adapter_for_interrupt = adapter;
    let turn = tokio::spawn(async move {
        adapter_for_interrupt
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "bt".into(),
                    cwd: "/work".into(),
                    model: "m".into(),
                    effort: None,
                    prompt: "p".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                Some(baton::types::NativeSessionRef {
                    native_session_id: "native-existing".into(),
                    rollout_path: None,
                }),
                event_sender,
            )
            .await
            .unwrap();
    });

    let approval = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            while let Ok(event) = event_receiver.try_recv() {
                if let baton::adapters::TurnEvent::ApprovalRequest {
                    summary, respond, ..
                } = event
                {
                    return (summary, respond);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("approval event");
    assert_eq!(approval.0, "cargo test");
    approval.1.send(ApprovalDecision::AcceptAlways).unwrap();

    tokio::time::timeout(Duration::from_secs(10), turn)
        .await
        .unwrap()
        .unwrap();
    let _ = ProviderId::Codex;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_archives_a_loaded_session_and_restores_it_before_resuming() {
    let log = Arc::new(std::sync::Mutex::new(ArchivedThreadLog {
        existing: Some((
            "You are a worker in an isolated\u{2026}".to_string(),
            "You are a worker in an isolated worktree. Do the task".to_string(),
        )),
        ..Default::default()
    }));
    let spawner = {
        let log = log.clone();
        Arc::new(
            move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
                let (halves, server_read, server_write) = duplex_halves(64 * 1024);
                tokio::spawn(fake_server_archived_thread(
                    server_read,
                    server_write,
                    log.clone(),
                    false,
                ));
                Ok(halves)
            },
        )
    };
    let mut adapter = CodexAdapter::new(spawner);
    adapter
        .warm(WarmInput {
            cwd: "/work".into(),
            auth_env: Vec::new(),
        })
        .await
        .unwrap();
    assert!(adapter
        .archive_session("native-archived", Some("archive probe"))
        .await
        .unwrap());
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "m".into(),
                effort: None,
                prompt: "p".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            Some(baton::types::NativeSessionRef {
                native_session_id: "native-archived".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("turn finishes")
    .unwrap();

    let recorded = log.lock().unwrap().methods.clone();
    let names = log.lock().unwrap().names.clone();
    assert_eq!(
        names,
        ["archive probe"],
        "the worker thread takes the task title"
    );
    let read = recorded
        .iter()
        .position(|method| method == "thread/read")
        .expect("thread read");
    let name = recorded
        .iter()
        .position(|method| method == "thread/name/set")
        .expect("thread name");
    let archive = recorded
        .iter()
        .position(|method| method == "thread/archive")
        .expect("archive request");
    let unarchive = recorded
        .iter()
        .position(|method| method == "thread/unarchive")
        .expect("unarchive request");
    let resumes: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter(|(_, method)| *method == "thread/resume")
        .map(|(index, _)| index)
        .collect();
    assert!(read < name && name < archive);
    assert_eq!(resumes.len(), 2, "{recorded:?}");
    assert!(archive < resumes[0] && resumes[0] < unarchive && unarchive < resumes[1]);
    assert!(recorded.iter().any(|method| method == "turn/start"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_archive_keeps_a_chosen_thread_name() {
    let log = Arc::new(std::sync::Mutex::new(ArchivedThreadLog {
        existing: Some(("My own title".into(), "worker preamble".into())),
        ..Default::default()
    }));
    let spawner = {
        let log = log.clone();
        Arc::new(
            move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
                let (halves, server_read, server_write) = duplex_halves(64 * 1024);
                tokio::spawn(fake_server_archived_thread(
                    server_read,
                    server_write,
                    log.clone(),
                    false,
                ));
                Ok(halves)
            },
        )
    };
    let mut adapter = CodexAdapter::new(spawner);
    adapter
        .warm(WarmInput {
            cwd: "/work".into(),
            auth_env: Vec::new(),
        })
        .await
        .unwrap();
    assert!(adapter
        .archive_session("native-archived", Some("archive probe"))
        .await
        .unwrap());
    let log = log.lock().unwrap();
    assert!(log.names.is_empty(), "{:?}", log.names);
    assert!(log.methods.iter().any(|method| method == "thread/read"));
    assert!(log.methods.iter().any(|method| method == "thread/archive"));
    assert!(!log.methods.iter().any(|method| method == "thread/name/set"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_archive_without_a_name_skips_naming() {
    let log = Arc::new(std::sync::Mutex::new(ArchivedThreadLog::default()));
    let spawner = {
        let log = log.clone();
        Arc::new(
            move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
                let (halves, server_read, server_write) = duplex_halves(64 * 1024);
                tokio::spawn(fake_server_archived_thread(
                    server_read,
                    server_write,
                    log.clone(),
                    false,
                ));
                Ok(halves)
            },
        )
    };
    let mut adapter = CodexAdapter::new(spawner);
    adapter
        .warm(WarmInput {
            cwd: "/work".into(),
            auth_env: Vec::new(),
        })
        .await
        .unwrap();
    assert!(adapter
        .archive_session("native-archived", None)
        .await
        .unwrap());
    let log = log.lock().unwrap();
    assert!(!log
        .methods
        .iter()
        .any(|method| method == "thread/read" || method == "thread/name/set"));
    assert!(log.methods.iter().any(|method| method == "thread/archive"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_restores_an_archived_thread_before_forking() {
    let log = Arc::new(std::sync::Mutex::new(ArchivedThreadLog::default()));
    let spawner = {
        let log = log.clone();
        Arc::new(
            move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
                let (halves, server_read, server_write) = duplex_halves(64 * 1024);
                tokio::spawn(fake_server_archived_thread(
                    server_read,
                    server_write,
                    log.clone(),
                    true,
                ));
                Ok(halves)
            },
        )
    };
    let mut adapter = CodexAdapter::new(spawner);
    let forked = adapter
        .fork_session(ForkSessionInput {
            cwd: "/work".into(),
            model: "m".into(),
            session: NativeSessionRef {
                native_session_id: "native-archived".into(),
                rollout_path: None,
            },
            auth_env: vec![],
            last_turn_id: None,
        })
        .await
        .unwrap();
    assert_eq!(forked.as_deref(), Some("native-fork"));
    let recorded = log.lock().unwrap().methods.clone();
    let unarchive = recorded
        .iter()
        .position(|method| method == "thread/unarchive")
        .expect("unarchive request");
    let forks: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter(|(_, method)| *method == "thread/fork")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(forks.len(), 2, "{recorded:?}");
    assert!(forks[0] < unarchive && unarchive < forks[1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_archive_session_without_a_runtime_returns_false() {
    let spawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            panic!("archive_session must not spawn a runtime");
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    assert!(!adapter
        .archive_session("native-archived", Some("archive probe"))
        .await
        .unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_routes_user_input_questions() {
    let (responses, mut response_receiver) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let responses = responses.clone();
            tokio::spawn(fake_server_with_question(
                server_read,
                server_write,
                responses,
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "bt".into(),
                    cwd: "/work".into(),
                    model: "m".into(),
                    effort: None,
                    prompt: "p".into(),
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

    let question = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            while let Ok(event) = event_receiver.try_recv() {
                if let baton::adapters::TurnEvent::QuestionRequest {
                    questions,
                    respond,
                    source,
                    ..
                } = event
                {
                    return (questions, respond, source);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("question event");
    assert_eq!(question.0.len(), 1);
    assert_eq!(question.2, None, "the turn's own thread is not a child");
    assert_eq!(question.0[0].id, "schema_preference");
    assert_eq!(question.0[0].question, "Strict schemas or UI flexibility?");
    assert_eq!(question.0[0].options[0].label, "Strict schemas");
    assert!(question.0[0].allow_custom);
    question
        .1
        .send(vec![QuestionAnswer {
            id: "schema_preference".into(),
            answers: vec!["Strict schemas".into()],
        }])
        .unwrap();

    let response = tokio::time::timeout(Duration::from_secs(10), response_receiver.recv())
        .await
        .expect("server receives question response")
        .expect("response present");
    assert_eq!(response["id"], 91);
    assert_eq!(
        response["result"]["answers"]["schema_preference"]["answers"][0],
        "Strict schemas \u{2014} Tight validation"
    );
    tokio::time::timeout(Duration::from_secs(10), turn)
        .await
        .unwrap()
        .unwrap();
}

async fn fake_server_failed_turn(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-fail", "path": null } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-fail", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-fail",
                            "turn": {
                                "id": "turn-fail",
                                "status": "failed",
                                "error": { "message": "model exploded" },
                                "items": []
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reports_failed_turn_status() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_failed_turn(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "m".into(),
                effort: None,
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn returns within 10s");
    assert!(result.is_err(), "a failed turn must not return Ok");

    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let failure = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::TurnFailed { error } => Some(error.clone()),
        _ => None,
    });
    assert_eq!(failure.as_deref(), Some("model exploded"));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, baton::adapters::TurnEvent::TurnCompleted { .. })),
        "a failed turn must not emit TurnCompleted"
    );
}

async fn fake_server_interrupt(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    observed: std::sync::mpsc::Sender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-int", "path": null } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-int", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/agentMessage/delta",
                        "params": { "threadId": "native-int", "delta": "working" }
                    }),
                )
                .await;
            }
            "turn/interrupt" => {
                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                let _ = observed.send(params);
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-int",
                            "turn": {
                                "id": "turn-int",
                                "status": "interrupted",
                                "error": { "message": "interrupted by user" },
                                "items": []
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_interrupt_sends_turn_id_and_reports_interruption() {
    let (observed_sender, observed_receiver) = std::sync::mpsc::channel::<Value>();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_interrupt(
                server_read,
                server_write,
                observed_sender.clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let interrupt = adapter.interrupt_handle();
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "baton-thread".into(),
                    cwd: "/work".into(),
                    model: "m".into(),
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
    });

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                event_receiver.try_recv(),
                Ok(baton::adapters::TurnEvent::TextDelta { .. })
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn is running");

    interrupt();

    let params = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(params) = observed_receiver.try_recv() {
                break params;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("interrupt request reaches the server");
    assert_eq!(
        params.get("threadId").and_then(Value::as_str),
        Some("native-int")
    );
    assert_eq!(
        params.get("turnId").and_then(Value::as_str),
        Some("turn-int"),
        "turn/interrupt requires the active turn id"
    );

    let result = tokio::time::timeout(Duration::from_secs(10), turn)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_err(), "an interrupted turn must not return Ok");
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let interrupted = events.iter().find_map(|event| match event {
        baton::adapters::TurnEvent::TurnInterrupted { reason } => reason.clone(),
        _ => None,
    });
    assert_eq!(interrupted.as_deref(), Some("interrupted by user"));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, baton::adapters::TurnEvent::TurnFailed { .. })),
        "an interruption is not a generic failure"
    );
}

async fn fake_server_steer(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    observed: std::sync::mpsc::Sender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-steer", "path": null } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-steer", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/agentMessage/delta",
                        "params": { "threadId": "native-steer", "delta": "working" }
                    }),
                )
                .await;
            }
            "turn/steer" => {
                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                let _ = observed.send(params);
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "turnId": "turn-steer" } }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-steer",
                            "turn": {
                                "id": "turn-steer",
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "steered" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_steer_injects_into_the_active_turn() {
    let (observed_sender, observed_receiver) = std::sync::mpsc::channel::<Value>();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_steer(
                server_read,
                server_write,
                observed_sender.clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let steer = adapter.steer_handle().expect("codex exposes steering");
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "baton-thread".into(),
                    cwd: "/work".into(),
                    model: "m".into(),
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
    });

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                event_receiver.try_recv(),
                Ok(baton::adapters::TurnEvent::TextDelta { .. })
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn is running");

    let request = |text: &str| SteerRequest {
        thread_id: "baton-thread".into(),
        turn: 1,
        text: text.into(),
    };
    assert_eq!(
        steer(request("change direction")).await,
        SteerOutcome::Delivered,
        "steer is delivered while the turn runs"
    );
    let params = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(params) = observed_receiver.try_recv() {
                break params;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("steer frame reaches the server");
    assert_eq!(params["threadId"], "native-steer");
    assert_eq!(params["expectedTurnId"], "turn-steer");
    assert_eq!(params["input"][0]["text"], "change direction");

    let result = tokio::time::timeout(Duration::from_secs(10), turn)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_ok());
    assert_eq!(
        steer(request("too late")).await,
        SteerOutcome::StaleTurn,
        "steering after the turn ends is rejected"
    );
    assert_eq!(
        steer(SteerRequest {
            thread_id: "baton-thread".into(),
            turn: 7,
            text: "wrong turn".into(),
        })
        .await,
        SteerOutcome::StaleTurn,
        "a steer scoped to another baton turn is rejected"
    );
}

async fn fake_server_subagents(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let id = frame.get("id").cloned();
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-1", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "collabAgentToolCall",
                                "id": "collab-1",
                                "tool": "spawnAgent",
                                "status": "inProgress",
                                "model": "gpt-6.2-sol",
                                "reasoningEffort": "high",
                                "prompt": "Audit the parser",
                                "senderThreadId": "native-t1",
                                "receiverThreadIds": ["child-1"],
                                "agentsStates": {}
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "collabAgentToolCall",
                                "id": "collab-1",
                                "tool": "spawnAgent",
                                "status": "completed",
                                "model": "gpt-6.2-sol",
                                "reasoningEffort": "xhigh",
                                "prompt": "Audit the parser",
                                "senderThreadId": "native-t1",
                                "receiverThreadIds": ["child-1"],
                                "agentsStates": {}
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/started",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "subAgentActivity",
                                "id": "act-1",
                                "agentPath": "review",
                                "agentThreadId": "child-2",
                                "model": "gpt-6.2-astra",
                                "reasoningEffort": "medium",
                                "kind": "started"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/completed",
                        "params": {
                            "threadId": "native-t1",
                            "item": {
                                "type": "subAgentActivity",
                                "id": "act-1",
                                "agentPath": "review",
                                "agentThreadId": "child-2",
                                "model": "gpt-6.2-astra",
                                "reasoningEffort": "medium",
                                "kind": "completed"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-t1",
                            "turn": {
                                "id": "turn-1",
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "done" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_adapter_reports_collab_and_subagent_activity() {
    let spawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_subagents(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "gpt-6.2-sol".into(),
                effort: None,
                prompt: "delegate".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .unwrap()
    .unwrap();

    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    let started: Vec<SubagentStart> = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::SubagentStarted {
                id,
                name,
                detail,
                effort,
            } => Some((id.clone(), name.clone(), detail.clone(), effort.clone())),
            _ => None,
        })
        .collect();
    assert!(
        started.iter().any(|(id, name, detail, effort)| {
            id.as_deref() == Some("collab-1")
                && name == "gpt-6.2-sol"
                && detail.as_deref() == Some("Audit the parser")
                && effort.as_deref() == Some("high")
        }),
        "spawnAgent start carries the requested effort: {started:?}"
    );
    assert!(
        started.iter().any(|(id, name, detail, effort)| {
            id.as_deref() == Some("child-2")
                && name == "review"
                && detail.as_deref() == Some("gpt-6.2-astra@medium")
                && effort.as_deref() == Some("medium")
        }),
        "subAgentActivity start carries the resolved model and effort: {started:?}"
    );
    let finished: Vec<(Option<String>, String, String, Option<String>)> = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::SubagentFinished {
                id,
                name,
                status,
                effort,
                ..
            } => Some((id.clone(), name.clone(), status.clone(), effort.clone())),
            _ => None,
        })
        .collect();
    assert!(
        finished.iter().any(|(id, _, status, effort)| {
            id.as_deref() == Some("collab-1")
                && status == "done"
                && effort.as_deref() == Some("xhigh")
        }),
        "spawnAgent finish carries the effective effort: {finished:?}"
    );
    assert!(
        finished
            .iter()
            .any(|(id, _, status, effort)| id.as_deref() == Some("child-2")
                && status == "done"
                && effort.as_deref() == Some("medium")),
        "subAgentActivity finish: {finished:?}"
    );
}

async fn fake_server_recording_start(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    recorded: tokio::sync::mpsc::UnboundedSender<(String, Value)>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                let _ = recorded.send((
                    method.clone(),
                    frame.get("params").cloned().unwrap_or(Value::Null),
                ));
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                let _ = recorded.send((
                    method.clone(),
                    frame.get("params").cloned().unwrap_or(Value::Null),
                ));
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": "turn-1", "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "item/agentMessage/delta",
                        "params": { "threadId": "native-t1", "delta": "ok" }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-t1",
                            "turn": { "id": "turn-1", "status": "completed" }
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn recorded_start_params(effort: Option<&str>) -> (Value, Value) {
    let (recorded_sender, mut recorded) = tokio::sync::mpsc::unbounded_channel();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_server_recording_start(
                server_read,
                server_write,
                recorded_sender.clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = CodexAdapter::new(spawner);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "baton-thread".into(),
                cwd: "/work".into(),
                model: "native-model".into(),
                effort: effort.map(str::to_string),
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        )
        .await
        .expect("turn should complete");
    let mut thread_start = None;
    let mut turn_start = None;
    for _ in 0..2 {
        let (method, params) = tokio::time::timeout(Duration::from_secs(2), recorded.recv())
            .await
            .expect("start params arrive")
            .expect("start params channel");
        if method == "thread/start" {
            thread_start = Some(params);
        } else if method == "turn/start" {
            turn_start = Some(params);
        }
    }
    adapter.dispose().await.unwrap();
    (
        thread_start.expect("thread/start captured"),
        turn_start.expect("turn/start captured"),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_start_payload_matches_the_codex_profile_model() {
    let (thread_start, turn_start) = recorded_start_params(Some("high")).await;
    assert_eq!(thread_start["model"], "native-model");
    assert_eq!(turn_start["model"], "native-model");
    assert_eq!(turn_start["summary"], "detailed");
    assert_eq!(turn_start["effort"], "high");

    let (thread_start, turn_start) = recorded_start_params(None).await;
    assert_eq!(thread_start["model"], "native-model");
    assert_eq!(turn_start["model"], "native-model");
    assert_eq!(turn_start["summary"], "detailed");
    assert!(
        turn_start.get("effort").is_none(),
        "effort is omitted when the thread stores none: {turn_start}"
    );

    let (_, turn_start) = recorded_start_params(Some("default")).await;
    assert!(
        turn_start.get("effort").is_none(),
        "the UI clear sentinel is omitted on the wire: {turn_start}"
    );
}

#[derive(Clone, Copy)]
enum SuggestionSample {
    Text,
    Error,
    StaleThenFresh,
}

async fn fake_server_prompt_suggestion(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    sample_params: tokio::sync::mpsc::UnboundedSender<Value>,
    behavior: SuggestionSample,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut turn = 0u32;
    let mut stale_sample: Option<Value> = None;
    loop {
        line.clear();
        if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
            break;
        }
        let frame: Value = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let id = frame.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "thread/start" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "thread": { "id": "native-t1", "path": "/rollout.jsonl" } }
                    }),
                )
                .await;
            }
            "turn/start" => {
                turn += 1;
                let turn_id = format!("turn-{turn}");
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "turn": { "id": turn_id, "status": "inProgress" } }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "turn/completed",
                        "params": {
                            "threadId": "native-t1",
                            "turn": {
                                "id": turn_id,
                                "status": "completed",
                                "items": [ { "type": "agentMessage", "text": "hello there" } ]
                            }
                        }
                    }),
                )
                .await;
            }
            "thread/sample" => {
                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                let _ = sample_params.send(params.clone());
                let expected = params
                    .get("expectedTurnId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match behavior {
                    SuggestionSample::Text => {
                        send(
                            &mut write,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "text": "  add tests for subtract\n" }
                            }),
                        )
                        .await;
                    }
                    SuggestionSample::Error => {
                        send(
                            &mut write,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "message": "thread/sample is not supported" }
                            }),
                        )
                        .await;
                    }
                    SuggestionSample::StaleThenFresh => {
                        if expected == "turn-1" {
                            stale_sample = id;
                        } else {
                            send(
                                &mut write,
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "text": "fresh suggestion" }
                                }),
                            )
                            .await;
                            if let Some(stale_id) = stale_sample.take() {
                                send(
                                    &mut write,
                                    json!({
                                        "jsonrpc": "2.0",
                                        "id": stale_id,
                                        "result": { "text": "stale suggestion" }
                                    }),
                                )
                                .await;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn suggestion_adapter(
    behavior: SuggestionSample,
    sample_params: tokio::sync::mpsc::UnboundedSender<Value>,
) -> CodexAdapter {
    let slot = Arc::new(std::sync::Mutex::new(Some(sample_params)));
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let sample_params = slot.lock().unwrap().take().expect("spawner called once");
            tokio::spawn(fake_server_prompt_suggestion(
                server_read,
                server_write,
                sample_params,
                behavior,
            ));
            Ok(halves)
        },
    );
    CodexAdapter::new(spawner)
}

fn suggestion_input(turn: i64, prompt: &str, enabled: bool) -> baton::adapters::TurnStartInput {
    baton::adapters::TurnStartInput {
        turn,
        thread_id: "baton-thread".into(),
        cwd: "/work".into(),
        model: "gpt-6.1-sol".into(),
        effort: None,
        prompt: prompt.into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: enabled,
    }
}

fn late_suggestion_channel() -> (
    baton::adapters::LateTurnEventSender,
    tokio::sync::mpsc::UnboundedReceiver<baton::adapters::TurnEvent>,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    (
        Arc::new(move |event| {
            let _ = sender.send(event);
        }),
        receiver,
    )
}

/// True when no late event arrives within the wait. A closed channel also
/// means nothing was sent, since the sender is dropped when its task ends.
async fn no_late_event(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<baton::adapters::TurnEvent>,
    wait: Duration,
) -> bool {
    match tokio::time::timeout(wait, receiver.recv()).await {
        Err(_) => true,
        Ok(None) => true,
        Ok(Some(_)) => false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completed_codex_turn_samples_a_prompt_suggestion() {
    let (sample_sender, mut sample_receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut adapter = suggestion_adapter(SuggestionSample::Text, sample_sender);
    let (late, mut late_receiver) = late_suggestion_channel();
    adapter.set_late_event_sender(late);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            suggestion_input(1, "add subtract()", true),
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");

    let params = tokio::time::timeout(Duration::from_secs(5), sample_receiver.recv())
        .await
        .expect("thread/sample params arrive")
        .expect("thread/sample params channel");
    assert_eq!(params["threadId"], "native-t1");
    assert_eq!(params["expectedTurnId"], "turn-1");
    assert_eq!(params["turnTrigger"], "automation");
    assert_eq!(params["effort"], "low");
    assert_eq!(
        params["prompt"],
        baton::prompt_suggestion::PROMPT_SUGGESTION_INSTRUCTION
    );
    assert!(
        params.get("stream").is_none(),
        "the sample is not streamed: {params}"
    );

    let event = tokio::time::timeout(Duration::from_secs(5), late_receiver.recv())
        .await
        .expect("late suggestion arrives")
        .expect("late suggestion channel");
    match event {
        baton::adapters::TurnEvent::PromptSuggestion { text } => {
            assert_eq!(text, "add tests for subtract")
        }
        other => panic!("expected a prompt suggestion, got {other:?}"),
    }
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disabled_codex_turn_never_requests_a_sample() {
    let (sample_sender, mut sample_receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut adapter = suggestion_adapter(SuggestionSample::Text, sample_sender);
    let (late, mut late_receiver) = late_suggestion_channel();
    adapter.set_late_event_sender(late);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            suggestion_input(1, "add subtract()", false),
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");

    assert!(
        tokio::time::timeout(Duration::from_millis(200), sample_receiver.recv())
            .await
            .is_err(),
        "a turn with prompt suggestions off must not call thread/sample"
    );
    assert!(
        late_receiver.try_recv().is_err(),
        "a disabled turn emits no suggestion"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_codex_sample_emits_nothing() {
    let (sample_sender, mut sample_receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut adapter = suggestion_adapter(SuggestionSample::Error, sample_sender);
    let (late, mut late_receiver) = late_suggestion_channel();
    adapter.set_late_event_sender(late);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            suggestion_input(1, "add subtract()", true),
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");

    tokio::time::timeout(Duration::from_secs(5), sample_receiver.recv())
        .await
        .expect("thread/sample params arrive")
        .expect("thread/sample params channel");
    assert!(
        no_late_event(&mut late_receiver, Duration::from_millis(300)).await,
        "a sample the server refuses emits no suggestion"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sample_superseded_by_a_newer_turn_is_dropped() {
    let (sample_sender, mut sample_receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut adapter = suggestion_adapter(SuggestionSample::StaleThenFresh, sample_sender);
    let (late, mut late_receiver) = late_suggestion_channel();
    adapter.set_late_event_sender(late);

    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(suggestion_input(1, "hello", true), None, event_sender),
    )
    .await
    .expect("first turn completes within 10s")
    .expect("first turn should complete");
    let first = tokio::time::timeout(Duration::from_secs(5), sample_receiver.recv())
        .await
        .expect("first sample requested")
        .expect("sample channel");
    assert_eq!(first["expectedTurnId"], "turn-1");

    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(suggestion_input(2, "hello again", true), None, event_sender),
    )
    .await
    .expect("second turn completes within 10s")
    .expect("second turn should complete");

    let second = tokio::time::timeout(Duration::from_secs(5), sample_receiver.recv())
        .await
        .expect("second sample requested")
        .expect("sample channel");
    assert_eq!(second["expectedTurnId"], "turn-2");
    let event = tokio::time::timeout(Duration::from_secs(5), late_receiver.recv())
        .await
        .expect("fresh suggestion arrives")
        .expect("late suggestion channel");
    match event {
        baton::adapters::TurnEvent::PromptSuggestion { text } => {
            assert_eq!(text, "fresh suggestion")
        }
        other => panic!("expected the fresh prompt suggestion, got {other:?}"),
    }
    assert!(
        no_late_event(&mut late_receiver, Duration::from_millis(300)).await,
        "the sample from the superseded turn must be dropped"
    );
    adapter.dispose().await.unwrap();
}
