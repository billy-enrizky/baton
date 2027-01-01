use baton::adapters::acp::{AcpAdapter, HalvesSpawner};
use baton::adapters::{
    duplex_halves, BackgroundOutcome, BatonAdapter, ModelListInput, TransportHalves, TurnEvent,
    WarmInput,
};
use baton::types::{
    ApprovalDecision, GoalStatus, NativeSessionRef, PermissionMode, ProviderId, ProviderKey,
    QuestionAnswer,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn send(write: &mut tokio::io::DuplexStream, value: Value) {
    let mut serialized = serde_json::to_string(&value).unwrap();
    serialized.push('\n');
    write.write_all(serialized.as_bytes()).await.unwrap();
    write.flush().await.unwrap();
}

#[allow(unused_assignments)]
async fn fake_acp_agent(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompt_id: Option<Value> = None;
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(&mut write, json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } })).await;
            }
            "session/resume" | "session/load" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompt_id = id;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": { "sessionUpdate": "tool_call", "toolCallId": "tc-1", "title": "bash ls", "status": "in_progress" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello " } }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "acp" } }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "state_update",
                                "state": "idle",
                                "stopReason": "end_turn",
                                "usage": { "inputTokens": 10, "outputTokens": 5, "cacheReadInputTokens": 100, "cacheWriteInputTokens": 20 }
                            }
                        }
                    }),
                )
                .await;
                if let Some(prompt_id) = prompt_id.take() {
                    send(&mut write, json!({ "jsonrpc": "2.0", "id": prompt_id, "result": { "stopReason": "end_turn" } })).await;
                }
            }
            _ => {}
        }
    }
}

async fn fake_acp_agent_stale_updates(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    second_prompt_seen: Arc<tokio::sync::Notify>,
    release_second_reply: Arc<tokio::sync::Notify>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompts = 0;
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompts += 1;
                if prompts == 1 {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "session_info_update",
                                    "_meta": {
                                        "opencode/goal": {
                                            "objective": "ship the stale drain",
                                            "status": "active"
                                        }
                                    }
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "first reply" }
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "STALE_AFTER_REPLY" }
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "state_update",
                                    "state": "idle",
                                    "stopReason": "end_turn"
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "session_info_update",
                                    "_meta": { "opencode/goal": null }
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "usage_update",
                                    "used": 1234,
                                    "size": 200000
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "goal_updated",
                                    "goal_id": "goal-1",
                                    "objective": "ship it",
                                    "status": "complete"
                                }
                            }
                        }),
                    )
                    .await;
                } else {
                    second_prompt_seen.notify_one();
                    release_second_reply.notified().await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "second reply" }
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

async fn fake_acp_goal_agent(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "goal-session", "modes": { "currentModeId": "default" }, "configOptions": [] }
                    }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                for goal in [
                    json!({ "id": "g1", "objective": "ship it", "status": "active" }),
                    json!({ "id": "g1", "objective": "ship it", "status": "paused" }),
                    json!({ "id": "g1", "objective": "ship it", "status": "complete" }),
                    json!({ "id": "g1", "objective": "ship it", "status": "mystery" }),
                    Value::Null,
                ] {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "goal-session",
                                "update": { "sessionUpdate": "session_info_update", "_meta": { "opencode/goal": goal } }
                            }
                        }),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "goal-session",
                            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "goal" } }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "goal-session",
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_acp_agent_lost_session(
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": "session not found" }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-fresh" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-fresh",
                            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "fresh session" } }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-fresh",
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_acp_agent_cancelled(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    by_state_update: bool,
    wait_for_cancel: bool,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompt_id: Option<Value> = None;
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "cancel-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompt_id = id.clone();
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "cancel-session",
                            "update": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": "tc-cancelled",
                                "title": "bash sleep 99",
                                "status": "in_progress"
                            }
                        }
                    }),
                )
                .await;
                if !wait_for_cancel {
                    if by_state_update {
                        send(
                            &mut write,
                            json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": {
                                    "sessionId": "cancel-session",
                                    "update": {
                                        "sessionUpdate": "state_update",
                                        "state": "idle",
                                        "stopReason": "cancelled"
                                    }
                                }
                            }),
                        )
                        .await;
                    } else {
                        send(
                            &mut write,
                            json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } }),
                        )
                        .await;
                    }
                }
            }
            "session/cancel" => {
                if let Some(id) = id {
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                if let Some(id) = prompt_id.take() {
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } }),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

async fn fake_acp_agent_reads_client_file(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    request_path: String,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut client_fs = Value::Null;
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
                client_fs = frame
                    .pointer("/params/clientCapabilities/fs")
                    .cloned()
                    .unwrap_or(Value::Null);
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": []
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-session-1" }
                    }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": format!(
                                        "cap:read={},write={}",
                                        client_fs.get("readTextFile").and_then(Value::as_bool).unwrap_or(false),
                                        client_fs.get("writeTextFile").and_then(Value::as_bool).unwrap_or(true)
                                    )
                                }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": "client-file-read",
                        "method": "fs/read_text_file",
                        "params": {
                            "sessionId": "acp-session-1",
                            "path": request_path,
                            "line": 2,
                            "limit": 2
                        }
                    }),
                )
                .await;
                let mut response_line = String::new();
                lines.read_line(&mut response_line).await.unwrap();
                let response: Value = serde_json::from_str(response_line.trim()).unwrap();
                let text = response
                    .get("result")
                    .and_then(|result| result.get("content"))
                    .and_then(Value::as_str)
                    .map(|content| format!("file:{content}"))
                    .or_else(|| {
                        response
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .map(|message| format!("error:{message}"))
                    })
                    .unwrap_or_else(|| "missing response".to_string());
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": text }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_acp_agent_keeps_the_prompt_open(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    request_path: String,
    request_late_read: Arc<tokio::sync::Notify>,
    late_response: tokio::sync::mpsc::UnboundedSender<Value>,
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-session-1" }
                    }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "working" }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "state_update",
                                "state": "idle",
                                "stopReason": "end_turn"
                            }
                        }
                    }),
                )
                .await;
                request_late_read.notified().await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": "late-client-file-read",
                        "method": "fs/read_text_file",
                        "params": {
                            "sessionId": "acp-session-1",
                            "path": request_path,
                            "line": 2,
                            "limit": 2
                        }
                    }),
                )
                .await;
                let mut response_line = String::new();
                lines.read_line(&mut response_line).await.unwrap();
                let response: Value = serde_json::from_str(response_line.trim()).unwrap();
                let _ = late_response.send(response);
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": "closed-client-file-read",
                        "method": "fs/read_text_file",
                        "params": {
                            "sessionId": "acp-session-1",
                            "path": request_path,
                            "line": 2,
                            "limit": 2
                        }
                    }),
                )
                .await;
                let mut closed_line = String::new();
                lines.read_line(&mut closed_line).await.unwrap();
                let closed: Value = serde_json::from_str(closed_line.trim()).unwrap();
                let _ = late_response.send(closed);
            }
            _ => {}
        }
    }
}

async fn fake_acp_agent_exits_with_question(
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-exit" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 900,
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": "acp-exit",
                            "toolCall": {
                                "toolCallId": "interaction_exit_1",
                                "kind": "other",
                                "title": "Pick an exit option",
                                "status": "pending"
                            },
                            "options": [
                                { "optionId": "one", "name": "One", "kind": "allow_once" }
                            ]
                        }
                    }),
                )
                .await;
                return;
            }
            _ => {}
        }
    }
}

async fn fake_acp_session_error(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": "Authentication required" }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_acp_plan(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    protocol_version: u64,
    updates: Vec<Value>,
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": protocol_version } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-plan" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                for update in &updates {
                    let session_id = update
                        .get("_sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("acp-plan");
                    let mut update = update.clone();
                    if let Some(object) = update.as_object_mut() {
                        object.remove("_sessionId");
                    }
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": { "sessionId": session_id, "update": update }
                        }),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn cancelled_turn_events(by_state_update: bool) -> Vec<TurnEvent> {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_cancelled(
            server_read,
            server_write,
            by_state_update,
            false,
        ));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "thread".into(),
                cwd: "/work".into(),
                model: "model".into(),
                effort: None,
                prompt: "sleep".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("a cancelled turn returns instead of hanging")
    .expect("the adapter reports the cancellation as an event");
    event_receiver.try_iter().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_acp_session_starts_a_fresh_one() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_lost_session(server_read, server_write));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "thread".into(),
                cwd: "/work".into(),
                model: "model".into(),
                effort: None,
                prompt: "continue".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            Some(NativeSessionRef {
                native_session_id: "lost-session".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("the turn returns")
    .expect("the lost session falls back to a fresh one");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ProviderSession { native_session_id, .. }
                if native_session_id == "acp-session-fresh"
        )),
        "the fresh session id is reported: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the turn completes on the fresh session: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_interrupt_handle_cancels_a_running_acp_turn() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_cancelled(
            server_read,
            server_write,
            false,
            true,
        ));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let handle = adapter.interrupt_handle();
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "model".into(),
                    effort: None,
                    prompt: "sleep".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            )
            .await
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        match event_receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(TurnEvent::ToolStarted { .. }) => break,
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the tool never started"
                );
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                panic!("the adapter closed before the tool started");
            }
        }
    }
    handle();
    tokio::time::timeout(Duration::from_secs(3), turn)
        .await
        .expect("the interrupt ends the turn")
        .expect("the turn task did not panic")
        .expect("a cancelled prompt is reported as an event");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnInterrupted { reason }
                if reason.as_deref() == Some("turn cancelled")
        )),
        "the interrupt handle produced an interrupted turn: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the interrupt handle did not complete the turn: {events:?}"
    );
}

#[tokio::test]
async fn a_cancelled_acp_prompt_is_an_interrupted_turn() {
    let events = cancelled_turn_events(false).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolStarted { .. })),
        "the open tool was reported: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnInterrupted { reason }
                if reason.as_deref() == Some("turn cancelled")
        )),
        "a cancelled stop reason interrupts the turn: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "a cancelled stop reason is not a completed turn: {events:?}"
    );
}

#[tokio::test]
async fn a_cancelled_acp_state_update_is_an_interrupted_turn() {
    let events = cancelled_turn_events(true).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnInterrupted { reason }
                if reason.as_deref() == Some("turn cancelled")
        )),
        "an idle state update with a cancelled stop reason interrupts the turn: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "an idle state update with a cancelled stop reason is not completed: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_drops_updates_queued_after_the_previous_reply() {
    let second_prompt_seen = Arc::new(tokio::sync::Notify::new());
    let release_second_reply = Arc::new(tokio::sync::Notify::new());
    let spawner: HalvesSpawner = {
        let second_prompt_seen = second_prompt_seen.clone();
        let release_second_reply = release_second_reply.clone();
        Arc::new(move |_auth_env: &[(String, String)]| {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_stale_updates(
                server_read,
                server_write,
                second_prompt_seen.clone(),
                release_second_reply.clone(),
            ));
            Ok(halves)
        })
    };
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let input = |turn: i64| baton::adapters::TurnStartInput {
        turn,
        thread_id: "thread".into(),
        cwd: "/work".into(),
        model: "model".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    };

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(input(1), None, event_sender),
    )
    .await
    .expect("the first turn returns")
    .expect("the first turn completes");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "first reply"
        )),
        "the first turn completes on its own reply: {first:?}"
    );
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::ThreadGoal { goal: Some(goal), status: GoalStatus::Active }
                if goal == "ship the stale drain"
        )),
        "the goal reported during the first turn reaches the thread: {first:?}"
    );

    // The fake sends its trailing updates after the first turn's reply drain.
    tokio::time::sleep(Duration::from_millis(120)).await;

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn_two = tokio::spawn(async move {
        let result = adapter
            .start_turn(
                input(2),
                Some(NativeSessionRef {
                    native_session_id: "acp-session-1".into(),
                    rollout_path: None,
                }),
                event_sender,
            )
            .await;
        (result, event_receiver)
    });
    tokio::time::timeout(Duration::from_secs(5), second_prompt_seen.notified())
        .await
        .expect("the agent sees the second prompt");
    // The stale idle arrived before this prompt: it must not settle turn 2.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !turn_two.is_finished(),
        "turn 2 settled on the stale idle before the agent replied"
    );
    release_second_reply.notify_one();
    let (result, event_receiver) = tokio::time::timeout(Duration::from_secs(5), turn_two)
        .await
        .expect("the second turn returns")
        .expect("the second turn task did not panic");
    result.expect("the second turn completes");
    let second: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "second reply"
        )),
        "the second turn completes on its own reply: {second:?}"
    );
    assert!(
        !second.iter().any(|event| matches!(
            event,
            TurnEvent::TextDelta { text } if text.contains("STALE_AFTER_REPLY")
        )),
        "a trailing chunk from the finished turn does not join the next turn: {second:?}"
    );
    assert!(
        second
            .iter()
            .any(|event| matches!(event, TurnEvent::ThreadGoal { goal: None, .. })),
        "a goal clear queued after the previous reply survives the drain: {second:?}"
    );
    assert!(
        second
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextUsed { tokens: 1234 })),
        "a context reading queued after the previous reply survives the drain: {second:?}"
    );
    assert!(
        second
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextWindow { tokens: 200000 })),
        "a context window queued after the previous reply survives the drain: {second:?}"
    );
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::ThreadGoal { goal: Some(goal), status: GoalStatus::Complete }
                if goal == "ship it"
        )),
        "a goal update queued after the previous reply survives the drain: {second:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acp_agent_that_exits_before_the_handshake_names_itself() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(4096);
        drop(server_read);
        drop(server_write);
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "thread".into(),
                cwd: "/work".into(),
                model: "model".into(),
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
    .expect("a closed agent returns instead of hanging");
    let error = result.expect_err("a closed agent cannot start a turn");
    let text = error.to_string();
    assert!(text.contains("grok"), "{text}");
    assert!(text.contains("stopped accepting"), "{text}");
    assert!(text.contains("/doctor"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acp_agent_exit_fails_the_turn_and_restarts_cleanly() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let spawner_attempts = attempts.clone();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let attempt = spawner_attempts.fetch_add(1, Ordering::SeqCst);
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            if attempt == 0 {
                tokio::spawn(fake_acp_agent_exits_with_question(
                    server_read,
                    server_write,
                ));
            } else {
                tokio::spawn(fake_acp_agent(server_read, server_write));
            }
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let input = || baton::adapters::TurnStartInput {
        turn: 1,
        thread_id: "thread".into(),
        cwd: "/work".into(),
        model: "model".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    };
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(input(), None, event_sender),
    )
    .await
    .expect("an agent exit returns instead of hanging");
    assert!(result.is_err(), "the runtime exit fails the turn");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::QuestionRequest { .. })),
        "the open question was reported: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnFailed { .. })),
        "the turn failed after the runtime exit: {events:?}"
    );

    let (restart_sender, _restart_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(input(), None, restart_sender),
    )
    .await
    .expect("the adapter restarts after an exit")
    .expect("the next turn completes");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_acp_error_before_the_prompt_releases_the_event_sender() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_session_error(server_read, server_write));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                thread_id: "thread".into(),
                turn: 1,
                cwd: "/work".into(),
                model: "model".into(),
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
    .expect("the adapter returns instead of hanging");
    assert!(result.is_err(), "the session error is reported");
    assert!(
        matches!(
            event_receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ),
        "the adapter must drop its event sender on the error path"
    );
}

async fn fake_acp_models(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2 }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "acp-models-1",
                            "configOptions": [
                                {
                                    "id": "model",
                                    "name": "Model",
                                    "category": "model",
                                    "type": "select",
                                    "currentValue": "grok-4.7",
                                    "options": [
                                        { "value": "grok-4.7", "name": "Grok 4.7" },
                                        {
                                            "group": "legacy",
                                            "name": "Legacy",
                                            "options": [
                                                { "value": "grok-4.5", "name": "Grok 4.5" }
                                            ]
                                        }
                                    ]
                                },
                                {
                                    "id": "mode",
                                    "name": "Mode",
                                    "type": "select",
                                    "currentValue": "ask",
                                    "options": [ { "value": "ask", "name": "Ask" } ]
                                }
                            ]
                        }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn fake_acp_refuses_model(read: tokio::io::DuplexStream, mut write: tokio::io::DuplexStream) {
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "refuse-session",
                            "modes": { "currentModeId": "default" },
                            "configOptions": []
                        }
                    }),
                )
                .await;
            }
            "session/set_mode" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/set_model" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32602, "message": "model not available" }
                    }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "refuse-session",
                            "update": {
                                "sessionUpdate": "state_update",
                                "state": "idle",
                                "stopReason": "end_turn"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_lists_session_model_options() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_models(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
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
    assert_eq!(ids, vec!["grok-4.7", "grok-4.5"]);
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_model_names_the_kept_model() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_refuses_model(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "refused-model".into(),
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
    .expect("turn should start");
    let events: Vec<baton::adapters::TurnEvent> = event_receiver.iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::Notice { text }
                if text.contains("refused the model refused-model")
                    && text.contains("keeps the current model")
        )),
        "a refused model names the kept model: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, baton::adapters::TurnEvent::TurnCompleted { .. })),
        "the turn still completes: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test]
async fn a_configured_agent_runs_a_full_turn_under_its_own_name() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent(server_read, server_write));
            Ok(halves)
        },
    );
    let key = baton::types::ProviderKey::parse("my-agent").expect("valid name");
    let mut adapter = AcpAdapter::configured(key, spawner);
    assert_eq!(adapter.id().as_str(), "my-agent");
    assert!(
        adapter.builtin().is_none(),
        "a configured agent follows the generic path"
    );

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "my-model".into(),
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
    let deltas: String = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, "hello acp", "the fake agent streamed its answer");
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted {
                native_session_id: Some(session),
                ..
            } if session == "acp-session-1"
        )),
        "the configured agent's session completed under its own adapter"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_goal_updates_reach_the_thread_goal() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_goal_agent(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
    .expect("the goal turn completes")
    .expect("the goal turn succeeds");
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
            (Some("ship it".into()), GoalStatus::Complete),
            (None, GoalStatus::Active),
        ]
    );
    adapter.dispose().await.unwrap();
}

async fn fake_acp_grok_goal_agent(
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "grok-goal-session", "modes": { "currentModeId": "default" }, "configOptions": [] }
                    }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                for status in [
                    "active",
                    "user_paused",
                    "back_off_paused",
                    "no_progress_paused",
                    "infra_paused",
                    "doom_loop_paused",
                    "blocked",
                    "budget_limited",
                    "usage_limited",
                    "complete",
                    "cleared",
                    "mystery",
                ] {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "grok-goal-session",
                                "update": {
                                    "sessionUpdate": "goal_updated",
                                    "goal_id": "g1",
                                    "objective": "ship it",
                                    "status": status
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
                        "method": "session/update",
                        "params": {
                            "sessionId": "grok-goal-session",
                            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "done" } }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "grok-goal-session",
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_grok_goal_updates_map_every_status() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_grok_goal_agent(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
    .expect("the goal turn completes")
    .expect("the goal turn succeeds");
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
            (Some("ship it".into()), GoalStatus::Paused),
            (Some("ship it".into()), GoalStatus::Paused),
            (Some("ship it".into()), GoalStatus::Paused),
            (Some("ship it".into()), GoalStatus::Paused),
            (Some("ship it".into()), GoalStatus::Blocked),
            (Some("ship it".into()), GoalStatus::BudgetLimited),
            (Some("ship it".into()), GoalStatus::UsageLimited),
            (Some("ship it".into()), GoalStatus::Complete),
            (None, GoalStatus::Active),
        ],
        "one event per known status, cleared clears, unknown ignored: {goals:?}"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_runs_a_full_turn_with_streaming() {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
    assert_eq!(completed.2.as_deref(), Some("acp-session-1"));
    let usage = completed.1.unwrap();
    assert_eq!(usage.cache_read_tokens, 100);
    assert_eq!(usage.input_tokens, 10);
    let deltas: String = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, "hello acp");
    assert!(events.iter().any(|event| matches!(event, baton::adapters::TurnEvent::ToolStarted { tool, .. } if tool == "bash ls")));
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::ProviderSession { native_session_id, .. }
                if native_session_id == "acp-session-1"
        )),
        "the ACP session id is persisted as soon as the session is established"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::TurnCompleted { final_text, .. } if final_text == "hello acp"
        )),
        "streamed ACP text is kept as the final answer"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_client_file_reads_use_relative_cwd_and_advertise_read_only() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "one\ntwo\nthree\nfour").unwrap();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_reads_client_file(
                server_read,
                server_write,
                "notes.txt".to_string(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let input = baton::adapters::TurnStartInput {
        turn: 1,
        thread_id: "thread".into(),
        cwd: workspace.path().to_string_lossy().to_string(),
        model: "model".into(),
        effort: None,
        prompt: "read the notes".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    };
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(input, None, event_sender),
    )
    .await
    .expect("the client file read completes")
    .expect("the turn completes");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. }
                if final_text.contains("cap:read=true,write=false")
                    && final_text.contains("file:two\nthree")
        )),
        "the client file response and capability reach the turn: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_that_idles_keeps_its_session_for_late_client_file_reads() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "one\ntwo\nthree\nfour").unwrap();
    let late_read_requested = Arc::new(tokio::sync::Notify::new());
    let (late_response, mut late_response_rx) = tokio::sync::mpsc::unbounded_channel();
    let late_read_requested_for_spawner = late_read_requested.clone();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let late_response = late_response.clone();
            tokio::spawn(fake_acp_agent_keeps_the_prompt_open(
                server_read,
                server_write,
                "notes.txt".to_string(),
                late_read_requested_for_spawner.clone(),
                late_response,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let input = baton::adapters::TurnStartInput {
        turn: 1,
        thread_id: "thread".into(),
        cwd: workspace.path().to_string_lossy().to_string(),
        model: "model".into(),
        effort: None,
        prompt: "read after idle".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    };
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(input, None, event_sender),
    )
    .await
    .expect("the idle turn settles")
    .expect("the turn completes");

    late_read_requested.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(3), late_response_rx.recv())
        .await
        .expect("the late client file request is answered")
        .expect("the fake agent reports its response");
    assert_eq!(
        response
            .get("result")
            .and_then(|result| result.get("content"))
            .and_then(Value::as_str),
        Some("two\nthree"),
        "a prompt that is still open keeps its ACP session available: {response}"
    );
    let response = tokio::time::timeout(Duration::from_secs(3), late_response_rx.recv())
        .await
        .expect("the closed session answers the late client file request")
        .expect("the fake agent reports its response");
    assert!(
        response
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|message| message.contains("inactive session")),
        "a settled prompt releases the ACP session: {response}"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_maps_plan_updates() {
    let updates = Arc::new(vec![
        json!({
            "sessionUpdate": "plan_update",
            "plan": {
                "type": "items",
                "planId": "plan-1",
                "entries": [
                    { "content": "Read the request", "priority": "high", "status": "completed" },
                    { "content": "Write the answer", "priority": "medium", "status": "in_progress" }
                ]
            }
        }),
        json!({ "sessionUpdate": "plan_removed", "planId": "plan-1" }),
        json!({
            "_sessionId": "another-session",
            "sessionUpdate": "plan_update",
            "plan": {
                "type": "items",
                "planId": "foreign-plan",
                "entries": [
                    { "content": "Foreign step", "priority": "high", "status": "pending" }
                ]
            }
        }),
    ]);
    let spawner_updates = updates.clone();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_plan(
                server_read,
                server_write,
                2,
                (*spawner_updates).clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "gemini-3.7-flash".into(),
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
            baton::adapters::TurnEvent::PlanUpdated { provider, plan_id, turn_id, entries, explanation }
                if *provider == baton::types::ProviderKey::from(ProviderId::Antigravity)
                    && plan_id.as_deref() == Some("plan-1")
                    && turn_id.is_none()
                    && explanation.is_none()
                    && entries.len() == 2
                    && entries[0].content == "Read the request"
                    && entries[0].priority.as_deref() == Some("high")
                    && entries[1].status == "in_progress"
        )),
        "plan event missing: {events:?}"
    );
    let plans: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::PlanUpdated { entries, .. } => Some(entries),
            _ => None,
        })
        .collect();
    assert_eq!(plans.len(), 1);
    assert!(
        events.iter().any(|event| matches!(
            event,
            baton::adapters::TurnEvent::PlanRemoved { provider, plan_id }
                if *provider == baton::types::ProviderKey::from(ProviderId::Antigravity) && plan_id == "plan-1"
        )),
        "plan_removed keeps its identity: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_preserves_markdown_file_and_unknown_plan_kinds() {
    let updates = Arc::new(vec![
        json!({
            "sessionUpdate": "plan_update",
            "plan": { "type": "markdown", "planId": "plan-markdown", "content": "# Ship it\n\n- run checks" }
        }),
        json!({
            "sessionUpdate": "plan_update",
            "plan": { "type": "file", "planId": "plan-file", "uri": "file:///workspace/PLAN.md" }
        }),
        json!({
            "sessionUpdate": "plan_update",
            "plan": { "type": "diagram", "planId": "plan-future", "nodes": [] }
        }),
        json!({
            "sessionUpdate": "plan_update",
            "plan": { "type": "markdown", "planId": "plan-missing-content" }
        }),
        json!({
            "sessionUpdate": "plan_update",
            "plan": { "type": "file", "planId": "plan-missing-uri" }
        }),
    ]);
    let spawner_updates = updates.clone();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_plan(
                server_read,
                server_write,
                2,
                (*spawner_updates).clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "gemini-3.7-flash".into(),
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
    let plans: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            baton::adapters::TurnEvent::PlanUpdated {
                plan_id, entries, ..
            } => Some((plan_id.as_deref(), entries)),
            _ => None,
        })
        .collect();
    assert_eq!(plans.len(), 3, "plan kinds: {events:?}");
    assert!(!plans
        .iter()
        .any(|(id, _)| matches!(*id, Some("plan-missing-content") | Some("plan-missing-uri"))));
    assert_eq!(plans[0].0, Some("plan-markdown"));
    assert_eq!(plans[0].1[0].kind, baton::types::PlanKind::Markdown);
    assert_eq!(plans[0].1[0].content, "# Ship it\n\n- run checks");
    assert_eq!(plans[0].1[0].status, "pending");
    assert_eq!(plans[1].0, Some("plan-file"));
    assert_eq!(plans[1].1[0].kind, baton::types::PlanKind::File);
    assert_eq!(
        plans[1].1[0].uri.as_deref(),
        Some("file:///workspace/PLAN.md")
    );
    assert_eq!(plans[2].0, Some("plan-future"));
    assert_eq!(plans[2].1[0].kind, baton::types::PlanKind::Items);
    assert_eq!(plans[2].1[0].content, "[unsupported ACP plan: diagram]");
    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_maps_the_legacy_plan_frame() {
    let updates = Arc::new(vec![json!({
        "sessionUpdate": "plan",
        "entries": [
            { "content": "Read the request", "priority": "high", "status": "completed" }
        ]
    })]);
    let spawner_updates = updates.clone();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_plan(
                server_read,
                server_write,
                1,
                (*spawner_updates).clone(),
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
            baton::adapters::TurnEvent::PlanUpdated { provider, entries, .. }
                if *provider == baton::types::ProviderKey::from(ProviderId::Grok)
                    && entries.len() == 1
                    && entries[0].content == "Read the request"
        )),
        "legacy plan event missing: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

async fn fake_acp_agent_with_permission(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    responses: tokio::sync::mpsc::UnboundedSender<String>,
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
            "initialize"
            | "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_model"
            | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-perm-1",
                            "update": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": "tc-9",
                                "title": "bash rm -rf /tmp/x",
                                "rawInput": { "command": "rm -rf /tmp/x" },
                                "status": "pending"
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 41,
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": "acp-perm-1",
                            "toolCall": { "toolCallId": "tc-9" },
                            "options": [
                                { "optionId": "opt-allow", "name": "Allow", "kind": "allow_once" },
                                { "optionId": "opt-always", "name": "Always allow", "kind": "allow_always" },
                                { "optionId": "opt-reject", "name": "Reject", "kind": "reject_once" }
                            ]
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "stopReason": "end_turn" }
                    }),
                )
                .await;
            }
            _ => {
                if frame.get("result").is_some() {
                    let _ = responses.send(line.trim().to_string());
                }
            }
        }
    }
}

async fn fake_acp_agent_with_question(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    responses: tokio::sync::mpsc::UnboundedSender<String>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompt_id: Option<Value> = None;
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
            "initialize" | "session/resume" | "session/load" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-question-1" }
                    }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompt_id = id.clone();
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 92,
                        "method": "x.ai/ask_user_question",
                        "params": {
                            "sessionId": "acp-question-1",
                            "toolCallId": "tc-question",
                            "mode": "default",
                            "questions": [{
                                "id": "scope",
                                "question": "Which scope should Grok use?",
                                "options": [
                                    { "label": "Workspace", "description": "Use the current workspace" },
                                    { "label": "Session", "description": "Only use this session" }
                                ]
                            }]
                        }
                    }),
                )
                .await;
            }
            _ => {
                if id == Some(Value::from(92)) {
                    let _ = responses.send(line.trim().to_string());
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-question-1",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "question answered" }
                                }
                            }
                        }),
                    )
                    .await;
                    if let Some(prompt_id) = prompt_id.take() {
                        send(
                            &mut write,
                            json!({ "jsonrpc": "2.0", "id": prompt_id, "result": { "stopReason": "end_turn" } }),
                        )
                        .await;
                    }
                }
            }
        }
    }
}

async fn fake_acp_agent_with_antigravity_question(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    responses: tokio::sync::mpsc::UnboundedSender<String>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompt_id: Option<Value> = None;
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
            "initialize" | "session/resume" | "session/load" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-question-2" }
                    }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompt_id = id;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 93,
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": "acp-question-2",
                            "toolCall": {
                                "toolCallId": "interaction_9960062f",
                                "title": "Which database should the service use?"
                            },
                            "options": [
                                { "optionId": "opt-postgres", "name": "Postgres", "kind": "allow_once" },
                                { "optionId": "opt-sqlite", "name": "SQLite", "kind": "allow_once" }
                            ]
                        }
                    }),
                )
                .await;
            }
            _ => {
                if id == Some(Value::from(93)) {
                    let _ = responses.send(line.trim().to_string());
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-question-2",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "question answered" }
                                }
                            }
                        }),
                    )
                    .await;
                    if let Some(prompt_id) = prompt_id.take() {
                        send(
                            &mut write,
                            json!({ "jsonrpc": "2.0", "id": prompt_id, "result": { "stopReason": "end_turn" } }),
                        )
                        .await;
                    }
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_maps_permission_decisions_to_options() {
    let (responses, mut response_receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let responses = responses.clone();
            tokio::spawn(fake_acp_agent_with_permission(
                server_read,
                server_write,
                responses,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "bt".into(),
                    cwd: "/work".into(),
                    model: "grok-build".into(),
                    effort: None,
                    prompt: "p".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                Some(baton::types::NativeSessionRef {
                    native_session_id: "acp-perm-1".into(),
                    rollout_path: None,
                }),
                event_sender,
            )
            .await
    });

    let approval = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            while let Ok(event) = event_receiver.try_recv() {
                if let baton::adapters::TurnEvent::ApprovalRequest {
                    summary,
                    choices,
                    respond,
                    ..
                } = event
                {
                    return (summary, choices, respond);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("approval event");
    assert!(
        approval.0.contains("bash"),
        "the card names the tool: {}",
        approval.0
    );
    assert!(
        approval.0.contains("rm -rf"),
        "the card shows the arguments: {}",
        approval.0
    );
    assert_eq!(approval.1.len(), 3);
    assert_eq!(approval.1[0].label, "Allow");
    assert_eq!(approval.1[1].kind, "allow_always");
    approval.2.send(ApprovalDecision::AcceptAlways).unwrap();

    let response = tokio::time::timeout(Duration::from_secs(10), response_receiver.recv())
        .await
        .expect("server receives permission response")
        .expect("response present");
    assert!(
        response.contains("\"id\":41"),
        "response addressed to request 41: {response}"
    );
    assert!(
        response.contains("opt-always"),
        "acceptAlways maps to allow_always option: {response}"
    );
    let _ = turn.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_routes_xai_questions_to_the_tui_surface() {
    let (responses, mut response_receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let responses = responses.clone();
            tokio::spawn(fake_acp_agent_with_question(
                server_read,
                server_write,
                responses,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "bt".into(),
                    cwd: "/work".into(),
                    model: "grok-build".into(),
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
    });

    let question = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            while let Ok(event) = event_receiver.try_recv() {
                if let baton::adapters::TurnEvent::QuestionRequest {
                    questions, respond, ..
                } = event
                {
                    return (questions, respond);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("question event");
    assert_eq!(question.0.len(), 1);
    assert_eq!(question.0[0].id, "scope");
    assert_eq!(question.0[0].question, "Which scope should Grok use?");
    assert_eq!(question.0[0].options[0].label, "Workspace");
    question
        .1
        .send(vec![QuestionAnswer {
            id: "scope".into(),
            answers: vec!["Workspace".into()],
        }])
        .unwrap();

    let response = tokio::time::timeout(Duration::from_secs(10), response_receiver.recv())
        .await
        .expect("server receives question response")
        .expect("response present");
    assert!(
        response.contains("\"id\":92"),
        "response addressed to request 92: {response}"
    );
    assert!(response.contains("\"outcome\":\"accepted\""), "{response}");
    assert!(
        response.contains("\"Which scope should Grok use?\":[\"Workspace\"]"),
        "{response}"
    );
    let _ = tokio::time::timeout(Duration::from_secs(10), turn)
        .await
        .expect("turn completes")
        .expect("turn succeeds");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_adapter_routes_antigravity_interactions_to_the_tui_surface() {
    let (responses, mut response_receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let responses = responses.clone();
            tokio::spawn(fake_acp_agent_with_antigravity_question(
                server_read,
                server_write,
                responses,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(
                baton::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "bt".into(),
                    cwd: "/work".into(),
                    model: "gemini-3.7-flash".into(),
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
    });

    let question = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            while let Ok(event) = event_receiver.try_recv() {
                if let baton::adapters::TurnEvent::QuestionRequest {
                    questions, respond, ..
                } = event
                {
                    return (questions, respond);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("question event");
    assert_eq!(question.0.len(), 1);
    assert_eq!(question.0[0].id, "interaction_9960062f");
    assert_eq!(
        question.0[0].question,
        "Which database should the service use?"
    );
    assert_eq!(question.0[0].options[1].label, "SQLite");
    question
        .1
        .send(vec![QuestionAnswer {
            id: "interaction_9960062f".into(),
            answers: vec!["SQLite".into()],
        }])
        .unwrap();

    let response = tokio::time::timeout(Duration::from_secs(10), response_receiver.recv())
        .await
        .expect("server receives question response")
        .expect("response present");
    assert!(
        response.contains("\"id\":93"),
        "response addressed to request 93: {response}"
    );
    assert!(
        response.contains("\"optionId\":\"opt-sqlite\""),
        "{response}"
    );
    let _ = tokio::time::timeout(Duration::from_secs(10), turn)
        .await
        .expect("turn completes")
        .expect("turn succeeds");
}

async fn fake_acp_counting(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    initializes: Arc<AtomicUsize>,
    sessions: Arc<AtomicUsize>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut session_id = String::new();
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
                initializes.fetch_add(1, Ordering::SeqCst);
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                let count = sessions.fetch_add(1, Ordering::SeqCst) + 1;
                session_id = format!("acp-session-{count}");
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": session_id } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "warm-ok" }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn warm_reuses_one_session_and_initializes_once() {
    let initializes = Arc::new(AtomicUsize::new(0));
    let sessions = Arc::new(AtomicUsize::new(0));
    let spawner = {
        let initializes = initializes.clone();
        let sessions = sessions.clone();
        Arc::new(
            move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
                let (halves, server_read, server_write) = duplex_halves(64 * 1024);
                tokio::spawn(fake_acp_counting(
                    server_read,
                    server_write,
                    initializes.clone(),
                    sessions.clone(),
                ));
                Ok(halves)
            },
        )
    };
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    adapter
        .warm(WarmInput {
            cwd: "/work".into(),
            auth_env: vec![],
        })
        .await
        .expect("warm completes");
    assert_eq!(initializes.load(Ordering::SeqCst), 1);
    assert_eq!(sessions.load(Ordering::SeqCst), 1);

    let input = |cwd: &str| baton::adapters::TurnStartInput {
        thread_id: "thread".into(),
        turn: 1,
        cwd: cwd.into(),
        model: "model".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    };
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(input("/work"), None, event_sender),
    )
    .await
    .expect("the warmed turn returns")
    .expect("the warmed turn completes");
    assert_eq!(
        sessions.load(Ordering::SeqCst),
        1,
        "the turn consumes the warmed session"
    );
    assert_eq!(
        initializes.load(Ordering::SeqCst),
        1,
        "initialize ran once for the process"
    );

    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(input("/other"), None, event_sender),
    )
    .await
    .expect("the second turn returns")
    .expect("the second turn completes");
    assert_eq!(
        sessions.load(Ordering::SeqCst),
        2,
        "a turn for another cwd opens its own session"
    );
    assert_eq!(
        initializes.load(Ordering::SeqCst),
        1,
        "a second turn does not repeat initialize"
    );
}

#[derive(Clone, Copy)]
enum ModeResponse {
    Echo,
    Mismatch,
    Missing,
}

#[derive(Clone, Copy)]
struct ModeAgentOptions {
    set_mode: bool,
    config_option: bool,
    reject_default: bool,
    resume_mode: Option<&'static str>,
    silent_config_option: bool,
    silent_set_mode: bool,
    refuse_values: &'static [&'static str],
    response: ModeResponse,
}

fn mode_options(set_mode: bool, config_option: bool, response: ModeResponse) -> ModeAgentOptions {
    ModeAgentOptions {
        set_mode,
        config_option,
        reject_default: false,
        resume_mode: None,
        silent_config_option: false,
        silent_set_mode: false,
        refuse_values: &[],
        response,
    }
}

async fn fake_acp_mode_agent(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    events: Arc<Mutex<Vec<String>>>,
    started: Option<Arc<tokio::sync::Notify>>,
    mode_gate: Option<Arc<tokio::sync::Semaphore>>,
    options: ModeAgentOptions,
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
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 2 } }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "mode-session",
                            "modes": { "currentModeId": "default" },
                            "configOptions": []
                        }
                    }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                let result = match options.resume_mode {
                    Some(mode) => json!({ "modes": { "currentModeId": mode } }),
                    None => json!({}),
                };
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )
                .await;
            }
            "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/set_config_option" => {
                let config = frame
                    .pointer("/params/configId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if config != "mode" {
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                    continue;
                }
                if !options.config_option {
                    if options.silent_config_option {
                        continue;
                    }
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "mode rejected" }
                        }),
                    )
                    .await;
                    continue;
                }
                let value = frame
                    .pointer("/params/value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if options.refuse_values.contains(&value.as_str()) {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "mode rejected" }
                        }),
                    )
                    .await;
                    continue;
                }
                if let Some(started) = &started {
                    started.notify_one();
                }
                if options.reject_default && value == "default" {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "default reset rejected" }
                        }),
                    )
                    .await;
                    continue;
                }
                if let Some(gate) = &mode_gate {
                    let _ = gate.acquire().await;
                }
                events.lock().unwrap().push(format!("config:{value}"));
                let result = match options.response {
                    ModeResponse::Echo => json!({
                        "configOptions": [
                            { "id": "mode", "currentValue": value, "options": [] }
                        ]
                    }),
                    ModeResponse::Mismatch => json!({
                        "configOptions": [
                            { "id": "mode", "currentValue": "default", "options": [] }
                        ]
                    }),
                    ModeResponse::Missing => json!({}),
                };
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )
                .await;
            }
            "session/set_mode" => {
                if !options.set_mode {
                    if options.silent_set_mode {
                        continue;
                    }
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "mode rejected" }
                        }),
                    )
                    .await;
                    continue;
                }
                let value = frame
                    .pointer("/params/modeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if options.refuse_values.contains(&value.as_str()) {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "mode rejected" }
                        }),
                    )
                    .await;
                    continue;
                }
                if let Some(started) = &started {
                    started.notify_one();
                }
                if options.reject_default && value == "default" {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "default reset rejected" }
                        }),
                    )
                    .await;
                    continue;
                }
                if let Some(gate) = &mode_gate {
                    let _ = gate.acquire().await;
                }
                events.lock().unwrap().push(format!("set_mode:{value}"));
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                events.lock().unwrap().push("prompt".into());
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "mode-session",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "MODE_OK" }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "mode-session",
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

fn mode_adapter(
    provider: ProviderId,
    events: Arc<Mutex<Vec<String>>>,
    options: ModeAgentOptions,
) -> AcpAdapter {
    mode_adapter_with_signal(provider, events, options, None, None)
}

fn mode_adapter_with_signal(
    provider: ProviderId,
    events: Arc<Mutex<Vec<String>>>,
    options: ModeAgentOptions,
    started: Option<Arc<tokio::sync::Notify>>,
    mode_gate: Option<Arc<tokio::sync::Semaphore>>,
) -> AcpAdapter {
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_mode_agent(
                server_read,
                server_write,
                events.clone(),
                started.clone(),
                mode_gate.clone(),
                options,
            ));
            Ok(halves)
        },
    );
    AcpAdapter::new(provider, spawner)
}

fn mode_input(permission_mode: PermissionMode) -> baton::adapters::TurnStartInput {
    baton::adapters::TurnStartInput {
        thread_id: "thread".into(),
        turn: 1,
        cwd: "/work".into(),
        model: "model".into(),
        effort: None,
        prompt: "make a plan".into(),
        permission_mode,
        auth_env: vec![],
        prompt_suggestions: false,
    }
}

fn accepted_mode_options() -> ModeAgentOptions {
    mode_options(false, true, ModeResponse::Echo)
}

#[tokio::test]
async fn antigravity_plan_mode_is_applied_and_verified() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Antigravity,
        events.clone(),
        accepted_mode_options(),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect("the plan turn completes");
    assert_eq!(events.lock().unwrap().as_slice(), ["config:plan", "prompt"]);
}

#[tokio::test]
async fn antigravity_plan_mode_fails_closed_when_refused() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Antigravity,
        events.clone(),
        mode_options(false, false, ModeResponse::Echo),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect_err("a plan turn without plan mode is refused");
    assert!(
        error.to_string().contains("cannot enter plan mode"),
        "{error}"
    );
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn antigravity_plan_mode_rejects_a_mismatched_mode_report() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Antigravity,
        events.clone(),
        mode_options(false, true, ModeResponse::Mismatch),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect_err("a mode report that does not match is refused");
    assert!(
        error.to_string().contains("did not enter plan mode"),
        "{error}"
    );
    assert_eq!(events.lock().unwrap().as_slice(), ["config:plan"]);
}

#[tokio::test]
async fn antigravity_plan_mode_rejects_a_missing_mode_report() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Antigravity,
        events.clone(),
        mode_options(false, true, ModeResponse::Missing),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect_err("a plan turn needs a reported mode");
    assert!(
        error.to_string().contains("did not enter plan mode"),
        "{error}"
    );
    assert_eq!(events.lock().unwrap().as_slice(), ["config:plan"]);
}

#[tokio::test]
async fn antigravity_non_default_modes_use_the_live_ids() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Antigravity,
        events.clone(),
        accepted_mode_options(),
    );
    for mode in [
        PermissionMode::AcceptEdits,
        PermissionMode::BypassPermissions,
    ] {
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        tokio::time::timeout(
            Duration::from_secs(5),
            adapter.start_turn(mode_input(mode), None, event_sender),
        )
        .await
        .expect("the turn returns")
        .expect("the mode turn completes");
    }
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:accept-edits", "prompt", "config:auto", "prompt"]
    );
}

#[tokio::test]
async fn grok_plan_mode_falls_back_to_set_mode() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Grok,
        events.clone(),
        mode_options(true, false, ModeResponse::Echo),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect("the plan turn completes");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["set_mode:plan", "prompt"]
    );
}

#[tokio::test]
async fn grok_plan_mode_prefers_the_config_option() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), accepted_mode_options());
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect("the fallback mode turn completes");
    assert_eq!(events.lock().unwrap().as_slice(), ["config:plan", "prompt"]);
}

#[tokio::test]
async fn grok_explicit_mode_fails_closed_when_refused() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Grok,
        events.clone(),
        mode_options(false, false, ModeResponse::Echo),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::AcceptEdits), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect_err("an explicit mode that cannot be applied is refused");
    assert!(
        error.to_string().contains("cannot enter acceptEdits mode"),
        "{error}"
    );
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn auto_mode_falls_back_to_default_with_a_notice() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.refuse_values = &["acceptEdits"];
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::AcceptEdits), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect("the fallback turn completes");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:default", "prompt"]
    );
    let events = event_receiver.try_iter().collect::<Vec<_>>();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text } if text.contains("default mode")
        )),
        "{events:?}"
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })));
}

#[tokio::test]
async fn auto_mode_falls_back_when_only_set_mode_refuses() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = mode_options(true, false, ModeResponse::Echo);
    options.refuse_values = &["acceptEdits"];
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::AcceptEdits), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect("the fallback turn completes through set_mode");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["set_mode:default", "prompt"]
    );
}

#[tokio::test]
async fn auto_mode_fails_closed_when_default_is_also_refused() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.refuse_values = &["acceptEdits", "default"];
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::AcceptEdits), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect_err("a refused fallback is reported as the original mode failure");
    assert!(
        error.to_string().contains("cannot enter acceptEdits mode"),
        "{error}"
    );
}

#[tokio::test]
async fn bypass_mode_does_not_fall_back() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.refuse_values = &["bypassPermissions"];
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            mode_input(PermissionMode::BypassPermissions),
            None,
            event_sender,
        ),
    )
    .await
    .expect("the turn returns")
    .expect_err("a refused bypass mode fails closed");
    assert!(
        error
            .to_string()
            .contains("cannot enter bypassPermissions mode"),
        "{error}"
    );
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn grok_default_mode_tolerates_a_mode_refusal() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = mode_adapter(
        ProviderId::Grok,
        events.clone(),
        mode_options(false, false, ModeResponse::Echo),
    );
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(mode_input(PermissionMode::Default), None, event_sender),
    )
    .await
    .expect("the turn returns")
    .expect("a default turn proceeds when the harness has no modes");
    assert_eq!(events.lock().unwrap().as_slice(), ["prompt"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_reset_fails_closed_after_a_permissive_mode_was_applied() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.reject_default = true;
    let mut adapter = mode_adapter(ProviderId::Antigravity, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(
            mode_input(PermissionMode::BypassPermissions),
            None,
            event_sender,
        )
        .await
        .expect("the permissive turn completes");
    assert_eq!(events.lock().unwrap().as_slice(), ["config:auto", "prompt"]);

    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = adapter
        .start_turn(
            mode_input(PermissionMode::Default),
            Some(NativeSessionRef {
                native_session_id: "mode-session".into(),
                rollout_path: None,
            }),
            event_sender,
        )
        .await
        .expect_err("a failed default reset is refused");
    assert!(
        error
            .to_string()
            .contains("cannot reset from auto to default mode"),
        "{error}"
    );
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:auto", "prompt"],
        "the refused reset sends no second prompt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_during_mode_selection_sends_no_prompt() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let options = accepted_mode_options();
    let mode_started = Arc::new(tokio::sync::Notify::new());
    let mode_gate = Arc::new(tokio::sync::Semaphore::new(0));
    let mut adapter = mode_adapter_with_signal(
        ProviderId::Antigravity,
        events.clone(),
        options,
        Some(mode_started.clone()),
        Some(mode_gate.clone()),
    );
    let interrupt = adapter.interrupt_handle();
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let turn = tokio::spawn(async move {
        adapter
            .start_turn(mode_input(PermissionMode::Plan), None, event_sender)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), mode_started.notified())
        .await
        .expect("the mode request reaches the fake agent");
    interrupt();
    mode_gate.add_permits(1);
    tokio::time::timeout(Duration::from_secs(5), turn)
        .await
        .expect("the turn task returns")
        .expect("the turn task joins")
        .expect("the interrupted turn is handled");
    assert!(event_receiver
        .try_iter()
        .any(|event| matches!(event, TurnEvent::TurnInterrupted { .. })));
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:plan"],
        "mode selection completes but the prompt is never sent"
    );
}

#[tokio::test]
async fn a_resumed_permissive_session_refuses_a_failed_default_reset() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.reject_default = true;
    options.resume_mode = Some("auto");
    let mut adapter = mode_adapter(ProviderId::Antigravity, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = adapter
        .start_turn(
            mode_input(PermissionMode::Default),
            Some(NativeSessionRef {
                native_session_id: "mode-session".into(),
                rollout_path: None,
            }),
            event_sender,
        )
        .await
        .expect_err("the resumed permissive mode blocks a failed default reset");
    assert!(
        error
            .to_string()
            .contains("cannot reset from auto to default mode"),
        "{error}"
    );
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_restarted_runtime_keeps_a_permissive_session_guard() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.reject_default = true;
    let mut adapter = mode_adapter(ProviderId::Antigravity, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(
            mode_input(PermissionMode::BypassPermissions),
            None,
            event_sender,
        )
        .await
        .expect("the permissive turn completes");

    let mut input = mode_input(PermissionMode::Default);
    input.auth_env = vec![("CHANGED_AUTH".into(), "1".into())];
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let error = adapter
        .start_turn(
            input,
            Some(NativeSessionRef {
                native_session_id: "mode-session".into(),
                rollout_path: None,
            }),
            event_sender,
        )
        .await
        .expect_err("the runtime restart keeps the permissive mode");
    assert!(
        error
            .to_string()
            .contains("cannot reset from auto to default mode"),
        "{error}"
    );
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:auto", "prompt"],
        "the restarted runtime sends no second prompt"
    );
}

#[tokio::test]
async fn a_silent_config_option_falls_back_within_one_second() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.set_mode = true;
    options.config_option = false;
    options.silent_config_option = true;
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(1),
        adapter.start_turn(mode_input(PermissionMode::Plan), None, event_sender),
    )
    .await
    .expect("the silent config path exceeded the sync budget")
    .expect("the fallback mode turn completes");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["set_mode:plan", "prompt"]
    );
}

#[tokio::test]
async fn two_silent_mode_shapes_fail_closed_within_one_second() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.config_option = false;
    options.silent_config_option = true;
    options.set_mode = false;
    options.silent_set_mode = true;
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        adapter.start_turn(mode_input(PermissionMode::Default), None, event_sender),
    )
    .await
    .expect("two silent shapes exceeded the sync budget")
    .expect_err("an unconfirmed default mode is refused");
    assert!(
        error
            .to_string()
            .contains("cannot reset from unknown to default mode"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn grok_plan_mode_retries_set_mode_after_a_missing_config_report() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.set_mode = true;
    options.response = ModeResponse::Missing;
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(mode_input(PermissionMode::Plan), None, event_sender)
        .await
        .expect("set_mode applies the mode after an unverified config response");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:plan", "set_mode:plan", "prompt"]
    );
}

#[tokio::test]
async fn grok_plan_mode_retries_set_mode_after_a_mismatched_config_report() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut options = accepted_mode_options();
    options.set_mode = true;
    options.response = ModeResponse::Mismatch;
    let mut adapter = mode_adapter(ProviderId::Grok, events.clone(), options);
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    adapter
        .start_turn(mode_input(PermissionMode::Plan), None, event_sender)
        .await
        .expect("set_mode corrects a mismatched config response");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["config:plan", "set_mode:plan", "prompt"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_reads_limits_from_the_usage_command() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir_all(profile.join("antigravity-acp")).unwrap();
    std::fs::write(
        profile.join("antigravity-acp/antigravity-oauth-token"),
        "token",
    )
    .unwrap();
    let script = root.path().join("agy");
    std::fs::write(
        &script,
        r#"#!/bin/sh
cat <<'JSON'
{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.9}]}]}}}
JSON
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let spawner: baton::adapters::acp::HalvesSpawner =
        Arc::new(|_| Err(anyhow::anyhow!("the usage probe must not start ACP")));
    let mut adapter = AcpAdapter::new_antigravity(spawner, script, profile);
    let info = adapter
        .read_rate_limits(&[])
        .await
        .expect("usage read")
        .expect("quota snapshot");
    assert_eq!(info.plan_type.as_deref(), Some("subscription"));
    assert_eq!(info.windows.len(), 1);
    assert_eq!(info.windows[0].label, "Gemini 5-hour");
    assert_eq!(info.windows[0].used_percent, 10);
}

/// An ACP agent that answers the handshake, streams one assistant message, and
/// ends the turn normally, the shape agy uses for a provider failure notice.
async fn fake_acp_agent_emits_reply(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    reply: &'static str,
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-notice" } }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-notice",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": reply }
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

fn notice_spawner(reply: &'static str) -> baton::adapters::acp::HalvesSpawner {
    Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_emits_reply(server_read, server_write, reply));
            Ok(halves)
        },
    )
}

fn notice_turn_input() -> baton::adapters::TurnStartInput {
    baton::adapters::TurnStartInput {
        turn: 1,
        thread_id: "thread".into(),
        cwd: "/work".into(),
        model: "model".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    }
}

const NETWORK_NOTICE: &str =
    "\n\u{26a0} There was a network issue connecting to the server, please try again.\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_antigravity_network_notice_fails_the_turn() {
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, notice_spawner(NETWORK_NOTICE));
    let (sender, receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(notice_turn_input(), None, sender),
    )
    .await
    .expect("the notice ends the turn instead of hanging");
    assert!(result.is_err(), "the network notice fails the turn");
    let events: Vec<TurnEvent> = receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnFailed { error } if error.contains("network issue")
        )),
        "the failure reaches the transcript: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the notice is not reported as a completed answer: {events:?}"
    );
}

const QUOTA_NOTICE: &str =
    "\n\u{26a0} request failed (code 429): quota exceeded; retry after 30s\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_antigravity_quota_notice_reports_a_rate_limit_before_the_failure() {
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, notice_spawner(QUOTA_NOTICE));
    let (sender, receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(notice_turn_input(), None, sender),
    )
    .await
    .expect("the quota notice ends the turn");
    assert!(result.is_err(), "the quota notice fails the turn");
    let events: Vec<TurnEvent> = receiver.try_iter().collect();
    let limit_index = events
        .iter()
        .position(|event| matches!(event, TurnEvent::RateLimits { .. }))
        .expect("the quota notice reports a rate limit");
    let fail_index = events
        .iter()
        .position(|event| matches!(event, TurnEvent::TurnFailed { .. }))
        .expect("the quota notice still fails the turn");
    assert!(
        limit_index < fail_index,
        "the limit arrives before the failure"
    );
    let (provider, window) = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::RateLimits { provider, info, .. } => {
                info.primary.as_ref().map(|window| (*provider, window))
            }
            _ => None,
        })
        .expect("a primary window");
    assert_eq!(provider, ProviderId::Antigravity);
    assert_eq!(window.used_percent, 100);
    let reset = window.resets_at.expect("a reset");
    assert!(
        reset > chrono::Utc::now().timestamp(),
        "the reset is in the future: {reset}"
    );
}

/// A harness that answers the handshake and rejects the prompt with a
/// JSON-RPC error, the shape a transport-level quota failure takes.
async fn fake_acp_agent_rejects_prompt(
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-limit" } }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": "429 rate limit exceeded; retry after 2" }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

fn rejecting_prompt_spawner() -> baton::adapters::acp::HalvesSpawner {
    Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_rejects_prompt(server_read, server_write));
            Ok(halves)
        },
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_rate_limit_error_reports_the_provider_before_the_failure() {
    let mut adapter = AcpAdapter::new(ProviderId::Grok, rejecting_prompt_spawner());
    let (sender, receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(notice_turn_input(), None, sender),
    )
    .await
    .expect("the prompt error ends the turn");
    assert!(result.is_err(), "the prompt error fails the turn");
    let events: Vec<TurnEvent> = receiver.try_iter().collect();
    let limit_index = events
        .iter()
        .position(|event| matches!(event, TurnEvent::RateLimits { .. }))
        .expect("the prompt error reports a rate limit");
    let fail_index = events
        .iter()
        .position(|event| matches!(event, TurnEvent::TurnFailed { .. }))
        .expect("the prompt error still fails the turn");
    assert!(
        limit_index < fail_index,
        "the limit arrives before the failure"
    );
    let (provider, window) = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::RateLimits { provider, info, .. } => {
                info.primary.as_ref().map(|window| (*provider, window))
            }
            _ => None,
        })
        .expect("a primary window");
    assert_eq!(provider, ProviderId::Grok);
    assert_eq!(window.used_percent, 100);
    let reset = window.resets_at.expect("a reset");
    let now = chrono::Utc::now().timestamp();
    assert!(
        reset > now && reset <= now + 5,
        "the reset follows the retry-after: {reset} vs {now}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_reply_limit_notice_fails_a_non_antigravity_harness() {
    let mut adapter = AcpAdapter::new(
        ProviderId::Grok,
        notice_spawner("429 rate limit exceeded; retry after 2"),
    );
    let (sender, receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(notice_turn_input(), None, sender),
    )
    .await
    .expect("the notice ends the turn");
    assert!(result.is_err(), "the limit notice fails the turn");
    let events: Vec<TurnEvent> = receiver.try_iter().collect();
    let limit_index = events
        .iter()
        .position(|event| matches!(event, TurnEvent::RateLimits { .. }))
        .expect("the notice reports a rate limit");
    let fail_index = events
        .iter()
        .position(|event| matches!(event, TurnEvent::TurnFailed { .. }))
        .expect("the notice still fails the turn");
    assert!(
        limit_index < fail_index,
        "the limit arrives before the failure"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the notice is not reported as a completed answer: {events:?}"
    );
    let provider = events.iter().find_map(|event| match event {
        TurnEvent::RateLimits { provider, .. } => Some(*provider),
        _ => None,
    });
    assert_eq!(provider, Some(ProviderId::Grok));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_configured_agent_limit_names_its_own_key() {
    let key = baton::types::ProviderKey::parse("my-agent").expect("a valid agent key");
    let mut adapter = AcpAdapter::configured(
        key.clone(),
        notice_spawner("429 rate limit exceeded; retry after 2"),
    );
    let (sender, receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(notice_turn_input(), None, sender),
    )
    .await
    .expect("the notice ends the turn");
    assert!(result.is_err(), "the limit notice fails the turn");
    let events: Vec<TurnEvent> = receiver.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnFailed { .. })),
        "the notice fails the turn: {events:?}"
    );
    let (provider, event_key, window) = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::RateLimits {
                provider,
                key,
                info,
                ..
            } => Some((*provider, key.clone(), info.primary.as_ref())),
            _ => None,
        })
        .expect("a configured agent limit reports a window");
    assert_eq!(
        provider,
        ProviderId::Claude,
        "the built-in field is only a display fallback"
    );
    assert_eq!(event_key, key);
    let window = window.expect("a primary window");
    assert_eq!(window.used_percent, 100);
    assert!(window.resets_at.is_some(), "the reset is named");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_notice_is_not_a_failure_for_another_acp_harness() {
    let mut adapter = AcpAdapter::new(ProviderId::Grok, notice_spawner(NETWORK_NOTICE));
    let (sender, receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(notice_turn_input(), None, sender),
    )
    .await
    .expect("the turn ends");
    result.expect("Grok keeps its own error semantics");
    let events: Vec<TurnEvent> = receiver.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the turn completes for a harness without this notice: {events:?}"
    );
}

/// Replies with a detached terminal still on the background roster and never
/// exits it. `change` optionally adds a second task partway through the hold.
async fn fake_acp_agent_background_hold(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    change: Option<Duration>,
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "hold-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "hold-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "command": "sleep 60"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "end_turn",
                        "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                    })),
                )
                .await;
                if let Some(change) = change {
                    tokio::time::sleep(change).await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "terminal_update",
                            "terminalId": "term-2",
                            "command": "sleep 61"
                        })),
                    )
                    .await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": [
                                { "type": "terminal", "terminalId": "term-1" },
                                { "type": "terminal", "terminalId": "term-2" }
                            ]
                        })),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn background_hold_events(
    grace: Duration,
    change: Option<Duration>,
) -> (Vec<TurnEvent>, Duration) {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_hold(
            server_read,
            server_write,
            change,
        ));
        Ok(halves)
    });
    let mut adapter =
        AcpAdapter::new(ProviderId::Antigravity, spawner).with_background_hold_grace(grace);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "thread".into(),
                cwd: "/work".into(),
                model: "model".into(),
                effort: None,
                prompt: "start a server".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("the hold settles the turn instead of hanging")
    .expect("the settled hold is not a failed turn");
    let elapsed = started.elapsed();
    (event_receiver.try_iter().collect(), elapsed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unexited_background_task_settles_the_turn_at_the_hold_grace() {
    let (events, elapsed) = background_hold_events(Duration::from_millis(150), None).await;
    assert!(
        elapsed >= Duration::from_millis(140),
        "the turn holds for the grace first: {elapsed:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks }
                if tasks.len() == 1
                    && tasks[0].id == "term-1"
                    && tasks[0].description.as_deref() == Some("sleep 60")
        )),
        "the running command stays on the roster: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text }
                if text.contains("1 background task") && text.contains("rows stay")
        )),
        "the turn says why it settled with the row kept: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the turn completes rather than hanging: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_roster_change_restarts_the_hold_clock() {
    let (events, elapsed) =
        background_hold_events(Duration::from_millis(150), Some(Duration::from_millis(120))).await;
    assert!(
        elapsed >= Duration::from_millis(240),
        "the roster change restarts the grace: {elapsed:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.len() == 2
        )),
        "the new roster level is shown: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text } if text.contains("2 background task")
        )),
        "the settled notice names the current count: {events:?}"
    );
}

/// Replies with a detached terminal on the background roster, then exits it
/// after the hold grace has already settled the turn.
async fn fake_acp_agent_background_late_exit(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    exit_after: Duration,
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "idle-exit-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "idle-exit-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "command": "sleep 60"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "end_turn",
                        "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
                tokio::time::sleep(exit_after).await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "exitStatus": { "exitCode": 0 }
                    })),
                )
                .await;
            }
            _ => {}
        }
    }
}

/// Replies with a detached terminal on the first prompt. The second prompt on
/// the resumed session sends no roster snapshot at all, so only a roster the
/// pump handed back can keep the hold.
async fn fake_acp_agent_background_across_turns(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompts = 0u32;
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "idle-turns-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "idle-turns-session" } }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "idle-turns-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompts += 1;
                if prompts == 1 {
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "terminal_update",
                            "terminalId": "term-1",
                            "command": "sleep 60"
                        })),
                    )
                    .await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                        })),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

/// Replies with a detached terminal on the roster and then drops the
/// connection, so the runtime dies while a task is still listed.
async fn fake_acp_agent_background_then_disconnect(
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "idle-dead-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": [ { "id": "cached_token", "name": "Cached token", "type": "oauth" } ]
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "idle-dead-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "command": "sleep 60"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "end_turn",
                        "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
                return;
            }
            _ => {}
        }
    }
}

fn idle_background_adapter(
    spawner: HalvesSpawner,
    grace: Duration,
) -> (AcpAdapter, std::sync::mpsc::Receiver<TurnEvent>) {
    let mut adapter =
        AcpAdapter::new(ProviderId::Antigravity, spawner).with_background_hold_grace(grace);
    let (late_sender, late_receiver) = std::sync::mpsc::channel::<TurnEvent>();
    adapter.set_late_event_sender(Arc::new(move |event| {
        let _ = late_sender.send(event);
    }));
    (adapter, late_receiver)
}

fn idle_background_input_for(thread: &str, prompt: &str) -> baton::adapters::TurnStartInput {
    baton::adapters::TurnStartInput {
        turn: 1,
        thread_id: thread.into(),
        cwd: "/work".into(),
        model: "model".into(),
        effort: None,
        prompt: prompt.into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    }
}

fn idle_background_input(prompt: &str) -> baton::adapters::TurnStartInput {
    idle_background_input_for("thread", prompt)
}

fn wait_for_cleared_roster(late_events: std::sync::mpsc::Receiver<TurnEvent>) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match late_events.recv_timeout(Duration::from_millis(100)) {
            Ok(TurnEvent::BackgroundTasks { tasks }) if tasks.is_empty() => return true,
            Ok(_) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return false,
        }
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_background_pump_clears_the_roster_when_the_terminal_exits_after_settle() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_late_exit(
            server_read,
            server_write,
            Duration::from_millis(250),
        ));
        Ok(halves)
    });
    let (mut adapter, late_events) = idle_background_adapter(spawner, Duration::from_millis(100));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(idle_background_input("start a server"), None, event_sender),
    )
    .await
    .expect("the hold settles the turn")
    .expect("the settled hold is not a failed turn");
    let settled: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        settled.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks }
                if tasks.len() == 1 && tasks[0].id == "term-1"
        )),
        "the running command stays on the roster after settle: {settled:?}"
    );
    let cleared = tokio::task::spawn_blocking(move || wait_for_cleared_roster(late_events))
        .await
        .unwrap();
    assert!(
        cleared,
        "the terminal exit after settle must clear the roster through the idle pump"
    );
    adapter.dispose().await.expect("dispose");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_idle_background_pump_hands_its_roster_back_to_the_next_turn() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_across_turns(
            server_read,
            server_write,
        ));
        Ok(halves)
    });
    let (mut adapter, _late_events) = idle_background_adapter(spawner, Duration::from_millis(100));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(idle_background_input("start a server"), None, event_sender),
    )
    .await
    .expect("the first hold settles the turn")
    .expect("the first hold is not a failed turn");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.len() == 1
        )),
        "the first turn shows the running command: {first:?}"
    );

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            idle_background_input("check the server"),
            Some(NativeSessionRef {
                native_session_id: "idle-turns-session".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("the second hold settles the turn")
    .expect("the second hold is not a failed turn");
    let second: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        !second.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if !tasks.is_empty()
        )),
        "the resumed prompt sends no roster snapshot of its own: {second:?}"
    );
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text }
                if text.contains("1 background task") && text.contains("rows stay")
        )),
        "only the roster the pump handed back can keep the hold: {second:?}"
    );
    adapter.dispose().await.expect("dispose");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_agent_connection_clears_the_idle_background_roster() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_then_disconnect(
            server_read,
            server_write,
        ));
        Ok(halves)
    });
    let (mut adapter, late_events) = idle_background_adapter(spawner, Duration::from_millis(100));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(idle_background_input("start a server"), None, event_sender),
    )
    .await;
    // The connection may die before or after the hold settles the turn; either
    // way the roster must be cleared through the late sender.
    if let Ok(Ok(())) = outcome {
        let settled: Vec<TurnEvent> = event_receiver.try_iter().collect();
        assert!(
            settled.iter().any(|event| matches!(
                event,
                TurnEvent::BackgroundTasks { tasks } if tasks.len() == 1
            )),
            "the running command reached the roster before the death: {settled:?}"
        );
    }
    let cleared = tokio::task::spawn_blocking(move || wait_for_cleared_roster(late_events))
        .await
        .unwrap();
    assert!(cleared, "a dead connection must clear the roster");
    let _ = adapter.dispose().await;
}

/// One runtime serving two native sessions: the first prompt answers with a
/// detached terminal on `session-a`, the second prompt (on `session-b`) answers
/// plainly, and the exit of `session-a`'s terminal arrives after both turns.
async fn fake_acp_agent_two_sessions_one_runtime(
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
        let update = |session: &str, value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": session, "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 2,
                            "authMethods": []
                        }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "session-a" } }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                let requested = frame
                    .get("params")
                    .and_then(|params| params.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("session-a");
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": requested } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                let session = frame
                    .get("params")
                    .and_then(|params| params.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("session-a");
                if session == "session-a" {
                    send(
                        &mut write,
                        update(
                            "session-a",
                            json!({
                                "sessionUpdate": "terminal_update",
                                "terminalId": "term-1",
                                "command": "sleep 60"
                            }),
                        ),
                    )
                    .await;
                    send(
                        &mut write,
                        update(
                            "session-a",
                            json!({
                                "sessionUpdate": "state_update",
                                "state": "idle",
                                "stopReason": "end_turn",
                                "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                            }),
                        ),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                } else {
                    send(
                        &mut write,
                        update(
                            session,
                            json!({
                                "sessionUpdate": "state_update",
                                "state": "idle",
                                "stopReason": "end_turn"
                            }),
                        ),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    send(
                        &mut write,
                        update(
                            "session-a",
                            json!({
                                "sessionUpdate": "terminal_update",
                                "terminalId": "term-1",
                                "exitStatus": { "exitCode": 0 }
                            }),
                        ),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

/// The first process answers with a detached terminal; a later process answers
/// the same native session plainly, with no roster snapshot of its own.
async fn fake_acp_agent_background_first_process(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    send_roster: bool,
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "idle-turns-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "idle-turns-session" } }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "idle-turns-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                if send_roster {
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "terminal_update",
                            "terminalId": "term-1",
                            "command": "sleep 60"
                        })),
                    )
                    .await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                        })),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

/// The first prompt answers with a detached terminal. The second turn resumes
/// the same session, and the terminal exits before the resume answers, so the
/// exit lands in the pre-prompt drain instead of a running pump.
async fn fake_acp_agent_background_exit_before_resume(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompts = 0u32;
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "drain-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "drain-session" } }),
                )
                .await;
            }
            "session/resume" | "session/load" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "exitStatus": { "exitCode": 0 }
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "drain-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompts += 1;
                if prompts == 1 {
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "terminal_update",
                            "terminalId": "term-1",
                            "command": "sleep 60"
                        })),
                    )
                    .await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                        })),
                    )
                    .await;
                }
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_thread_does_not_inherit_a_sessions_idle_background_roster() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_two_sessions_one_runtime(
            server_read,
            server_write,
        ));
        Ok(halves)
    });
    let (mut adapter, late_events) = idle_background_adapter(spawner, Duration::from_millis(100));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            idle_background_input_for("thread-a", "start a server"),
            None,
            event_sender,
        ),
    )
    .await
    .expect("the first hold settles the turn")
    .expect("the first hold is not a failed turn");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.len() == 1
        )),
        "thread A shows its running command: {first:?}"
    );

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            idle_background_input_for("thread-b", "answer a question"),
            Some(NativeSessionRef {
                native_session_id: "session-b".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("thread B settles on its own reply")
    .expect("thread B is not a failed turn");
    let second: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        !second.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text } if text.contains("background task")
        )),
        "thread B must not hold a roster it does not own: {second:?}"
    );
    assert!(
        !second.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks }
                if tasks.iter().any(|task| task.id == "term-1")
        )),
        "thread B must not see session A's task: {second:?}"
    );

    let cleared = tokio::task::spawn_blocking(move || wait_for_cleared_roster(late_events))
        .await
        .unwrap();
    assert!(
        cleared,
        "session A's terminal exit clears its roster through its own late sender"
    );
    adapter.dispose().await.expect("dispose");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_runtime_discards_the_roster_the_old_process_left() {
    let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let spawns_for_spawner = spawns.clone();
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let first = spawns_for_spawner.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_first_process(
            server_read,
            server_write,
            first,
        ));
        Ok(halves)
    });
    let (mut adapter, _late_events) = idle_background_adapter(spawner, Duration::from_millis(100));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(idle_background_input("start a server"), None, event_sender),
    )
    .await
    .expect("the first hold settles the turn")
    .expect("the first hold is not a failed turn");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.len() == 1
        )),
        "the old process lists its running command: {first:?}"
    );

    // A changed auth env replaces the agent process. The same session id is
    // resumed on the new process, so only the runtime generation tells the
    // adapter that the old roster cannot be running any more.
    let mut second_input = idle_background_input("check the server");
    second_input.auth_env = vec![("BATON_TEST_AUTH".into(), "changed".into())];
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            second_input,
            Some(NativeSessionRef {
                native_session_id: "idle-turns-session".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("the replacement turn settles on its own reply")
    .expect("the replacement turn is not a failed turn");
    let second: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.is_empty()
        )),
        "the replaced runtime clears the old roster: {second:?}"
    );
    assert!(
        !second.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text } if text.contains("background task")
        )),
        "the new process does not hold the old process's roster: {second:?}"
    );
    adapter.dispose().await.expect("dispose");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_exit_during_the_pre_prompt_drain_clears_the_restored_roster() {
    let spawner: HalvesSpawner = Arc::new(|_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_exit_before_resume(
            server_read,
            server_write,
        ));
        Ok(halves)
    });
    let (mut adapter, _late_events) = idle_background_adapter(spawner, Duration::from_millis(100));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(idle_background_input("start a server"), None, event_sender),
    )
    .await
    .expect("the first hold settles the turn")
    .expect("the first hold is not a failed turn");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.len() == 1
        )),
        "the first turn lists its running command: {first:?}"
    );

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            idle_background_input("check the server"),
            Some(NativeSessionRef {
                native_session_id: "drain-session".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("the exit in the drain must release the hold")
    .expect("the second turn is not a failed turn");
    let second: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.is_empty()
        )),
        "the drained exit clears the restored roster: {second:?}"
    );
    assert!(
        !second.iter().any(|event| matches!(
            event,
            TurnEvent::Notice { text } if text.contains("background task")
        )),
        "a task that exited during the drain cannot hold the next turn: {second:?}"
    );
    adapter.dispose().await.expect("dispose");
}

async fn fake_acp_agent_background_exit(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    exit_status: Value,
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "exit-session", "update": value }
            })
        };
        match method {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "exit-session" } }),
                )
                .await;
            }
            "session/set_mode" | "session/set_config_option" | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "command": "build"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "running",
                        "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "term-1",
                        "exitStatus": exit_status
                    })),
                )
                .await;
                // A stale roster still naming the exited terminal must not
                // flip a failed receipt back to running.
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "end_turn",
                        "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
            _ => {
                if let Some(id) = id {
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
            }
        }
    }
}

async fn background_exit_events(exit_status: Value) -> Vec<TurnEvent> {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_background_exit(
            server_read,
            server_write,
            exit_status.clone(),
        ));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "thread".into(),
                cwd: "/work".into(),
                model: "model".into(),
                effort: None,
                prompt: "build".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("a failed background row must not hold the turn")
    .expect("the turn itself is not failed");
    event_receiver.try_iter().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_background_command_keeps_its_row_with_the_exit_code() {
    let events = background_exit_events(json!({ "exitCode": 7 })).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks }
                if tasks.len() == 1
                    && tasks[0].id == "term-1"
                    && tasks[0].description.as_deref() == Some("build")
                    && tasks[0].outcome == Some(BackgroundOutcome::Exited(7))
        )),
        "the failed command stays as a receipt: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "a failed receipt does not hold the turn open: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signaled_background_command_keeps_its_row() {
    let events = background_exit_events(json!({ "signal": "SIGTERM" })).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks }
                if tasks.len() == 1
                    && tasks[0].outcome == Some(BackgroundOutcome::Signaled)
        )),
        "a signal is a failure receipt too: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clean_background_exit_drops_its_row() {
    let events = background_exit_events(json!({ "exitCode": 0 })).await;
    let last_roster = events
        .iter()
        .rev()
        .find_map(|event| match event {
            TurnEvent::BackgroundTasks { tasks } => Some(tasks.clone()),
            _ => None,
        })
        .expect("the roster was announced");
    assert!(
        last_roster.is_empty(),
        "a zero exit leaves no live row: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the turn completes: {events:?}"
    );
}

async fn fake_acp_prompt_suggestions_agent(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    initialize_params: tokio::sync::mpsc::UnboundedSender<Value>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut replayed = false;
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
                let _ = initialize_params.send(frame.get("params").cloned().unwrap_or(Value::Null));
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
                if !replayed {
                    replayed = true;
                    // Queued before the prompt: a replayed update must not
                    // become this turn's suggestion.
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "prompt_suggestions_update",
                                    "suggestions": [
                                        { "prompt": [ { "type": "text", "text": "stale replay" } ] }
                                    ]
                                }
                            }
                        }),
                    )
                    .await;
                }
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                // A resource_link candidate is skipped; the first all-text
                // candidate is offered.
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "prompt_suggestions_update",
                                "suggestions": [
                                    { "prompt": [ { "type": "resource_link", "uri": "file:///tmp/a.rs", "name": "a.rs" } ] },
                                    { "prompt": [
                                        { "type": "text", "text": "add " },
                                        { "type": "text", "text": "tests for subtract" }
                                    ] }
                                ]
                            }
                        }
                    }),
                )
                .await;
                // An echo of the prompt is not offerable, so the second
                // update withdraws the first by sending empty text.
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "prompt_suggestions_update",
                                "suggestions": [
                                    { "prompt": [ { "type": "text", "text": "hello" } ] }
                                ]
                            }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "done" } }
                        }
                    }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                        }
                    }),
                )
                .await;
                if let Some(id) = id {
                    send(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

fn prompt_suggestion_events(events: &[TurnEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::PromptSuggestion { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

async fn run_prompt_suggestion_turn(advertise: bool) -> (Value, Vec<TurnEvent>) {
    let (initialize_sender, mut initialize_receiver) = tokio::sync::mpsc::unbounded_channel();
    let slot = Arc::new(Mutex::new(Some(initialize_sender)));
    let spawner = Arc::new(
        move |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            let initialize_sender = slot.lock().unwrap().take().expect("spawner called once");
            tokio::spawn(fake_acp_prompt_suggestions_agent(
                server_read,
                server_write,
                initialize_sender,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner).with_prompt_suggestions(advertise);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
                effort: None,
                prompt: "hello".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: true,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("turn completes within 10s")
    .expect("turn should complete");
    let initialize = tokio::time::timeout(Duration::from_secs(2), initialize_receiver.recv())
        .await
        .expect("initialize params arrive")
        .expect("initialize params channel");
    let events: Vec<TurnEvent> = event_receiver.iter().collect();
    adapter.dispose().await.unwrap();
    (initialize, events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_offers_and_withdraws_a_prompt_suggestion_when_enabled() {
    let (initialize, events) = run_prompt_suggestion_turn(true).await;
    assert_eq!(
        initialize.pointer("/clientCapabilities/session/promptSuggestions"),
        Some(&json!({})),
        "the initialize handshake advertises text-only prompt suggestions: {initialize}"
    );
    assert_eq!(
        prompt_suggestion_events(&events),
        vec!["add tests for subtract", ""],
        "the all-text candidate is offered, then an unofferable list withdraws it: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { final_text, .. } if final_text == "done")),
        "the turn still completes: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::PromptSuggestion { text } if text.contains("stale replay"))),
        "an update queued before the prompt is a replay and is dropped: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_ignores_prompt_suggestions_when_not_advertised() {
    let (initialize, events) = run_prompt_suggestion_turn(false).await;
    assert!(
        initialize.pointer("/clientCapabilities/session").is_none(),
        "the capability is omitted when off: {initialize}"
    );
    assert!(
        prompt_suggestion_events(&events).is_empty(),
        "no suggestion is emitted without the capability: {events:?}"
    );
}

async fn fake_acp_compaction_agent(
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-compaction-1" }
                    }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                for update in [
                    json!({
                        "sessionUpdate": "compaction_update",
                        "compactionId": "c1",
                        "status": "in_progress"
                    }),
                    json!({
                        "sessionUpdate": "compaction_update",
                        "compactionId": "c1",
                        "status": "completed"
                    }),
                    json!({
                        "sessionUpdate": "compaction_summary_chunk",
                        "compactionId": "c1",
                        "content": { "type": "text", "text": "compaction summary" }
                    }),
                    json!({
                        "sessionUpdate": "session_info_update",
                        "_meta": {
                            "opencode/compaction": {
                                "status": "failed",
                                "messageId": "m2",
                                "reason": "manual",
                                "error": {
                                    "type": "compaction.failed",
                                    "message": "defect trace\nstack frame"
                                }
                            }
                        }
                    }),
                    json!({
                        "sessionUpdate": "compaction_update",
                        "compactionId": "c2",
                        "status": "failed",
                        "error": "quota exceeded"
                    }),
                    json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "final reply" }
                    }),
                ] {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-compaction-1",
                                "update": update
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
                        "result": { "stopReason": "end_turn" }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_compaction_updates_reach_the_turn_events() {
    let spawner: HalvesSpawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_compaction_agent(server_read, server_write));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
    let events: Vec<TurnEvent> = event_receiver.iter().collect();
    adapter.dispose().await.unwrap();

    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolStarted { id: Some(id), tool, detail: Some(detail) }
                if id == "compaction:c1" && tool == "compact" && detail == "compacting context"
        )),
        "in-progress compaction starts a compact row: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolCompleted {
                id: Some(id),
                tool,
                detail: Some(detail),
                exit_code: Some(0),
                ..
            } if id == "compaction:c1" && tool == "compact" && detail == "context compacted"
        )),
        "completed compaction completes its row: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolCompleted {
                id: Some(id),
                detail: Some(detail),
                exit_code: Some(1),
                ..
            } if id == "compaction:m2" && detail == "failed"
        )),
        "the OpenCode defect marker fails the row without its trace: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolCompleted {
                id: Some(id),
                detail: Some(detail),
                exit_code: Some(1),
                ..
            } if id == "compaction:c2" && detail == "failed: quota exceeded"
        )),
        "a standard failure keeps its reason: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "final reply"
        )),
        "the summary chunk never joins the reply: {events:?}"
    );
    assert!(
        !events.iter().any(|event| {
            matches!(
                event,
                TurnEvent::ToolCompleted { detail: Some(detail), .. }
                    | TurnEvent::ToolStarted { detail: Some(detail), .. }
                    if detail.contains("stack frame") || detail.contains("compaction summary")
            )
        }),
        "neither the defect trace nor the summary reaches a row: {events:?}"
    );
}

async fn fake_acp_compaction_boundary_agent(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    error_on_first_prompt: bool,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompts = 0;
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-compaction-2" }
                    }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompts += 1;
                if error_on_first_prompt {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-compaction-2",
                                "update": {
                                    "sessionUpdate": "compaction_update",
                                    "compactionId": "c3",
                                    "status": "failed",
                                    "error": "quota exceeded"
                                }
                            }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32000, "message": "agent failed" }
                        }),
                    )
                    .await;
                    continue;
                }
                let updates = if prompts == 3 {
                    vec![
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "messageId": "m1",
                            "content": { "type": "text", "text": "First" }
                        }),
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "messageId": "m2",
                            "content": { "type": "text", "text": "Second" }
                        }),
                        json!({
                            "sessionUpdate": "compaction_update",
                            "compactionId": "c4",
                            "status": "in_progress"
                        }),
                        json!({
                            "sessionUpdate": "compaction_update",
                            "compactionId": "c4",
                            "status": "completed"
                        }),
                    ]
                } else if prompts == 4 {
                    vec![
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "A" }
                        }),
                        json!({
                            "sessionUpdate": "tool_call",
                            "toolCallId": "call-1",
                            "title": "Read",
                            "kind": "read",
                            "status": "in_progress"
                        }),
                        json!({
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": "call-1",
                            "title": "Read",
                            "kind": "read",
                            "status": "completed"
                        }),
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "B" }
                        }),
                        json!({
                            "sessionUpdate": "compaction_update",
                            "compactionId": "c5",
                            "status": "in_progress"
                        }),
                        json!({
                            "sessionUpdate": "compaction_update",
                            "compactionId": "c5",
                            "status": "completed"
                        }),
                    ]
                } else {
                    let mut updates = vec![
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "messageId": "m1",
                            "content": { "type": "text", "text": "early reply" }
                        }),
                        json!({
                            "sessionUpdate": "compaction_update",
                            "compactionId": "c1",
                            "status": "in_progress"
                        }),
                    ];
                    if prompts > 1 {
                        updates.push(json!({
                            "sessionUpdate": "agent_message_chunk",
                            "messageId": "m1",
                            "content": { "type": "text", "text": "after" }
                        }));
                    }
                    updates.push(json!({
                        "sessionUpdate": "compaction_update",
                        "compactionId": "c1",
                        "status": "completed"
                    }));
                    updates
                };
                for update in updates {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-compaction-2",
                                "update": update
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
                        "result": { "stopReason": "end_turn" }
                    }),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_compaction_closes_the_reply_streamed_before_it() {
    let spawner: HalvesSpawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_compaction_boundary_agent(
                server_read,
                server_write,
                false,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let input = |turn: i64| baton::adapters::TurnStartInput {
        turn,
        thread_id: "bt".into(),
        cwd: "/work".into(),
        model: "grok-build".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    };

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(input(1), None, event_sender),
    )
    .await
    .expect("turn one completes within 10s")
    .expect("turn one should complete");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "early reply")),
        "the streamed reply reaches the turn: {first:?}"
    );
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::ToolStarted { id: Some(id), tool, detail: Some(detail) }
                if id == "compaction:c1" && tool == "compact" && detail == "compacting context"
        )),
        "the compaction start opens its row: {first:?}"
    );
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "early reply"
        )),
        "a turn that ends after the boundary still reports the reply: {first:?}"
    );

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            input(2),
            Some(NativeSessionRef {
                native_session_id: "acp-compaction-2".into(),
                rollout_path: None,
            }),
            event_sender,
        ),
    )
    .await
    .expect("turn two completes within 10s")
    .expect("turn two should complete");
    let second: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        second
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "after")),
        "text after the boundary streams as its own message: {second:?}"
    );
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "after"
        )),
        "the final answer is the text after the boundary, not the closed reply: {second:?}"
    );

    for (turn, expected) in [(3, "FirstSecond"), (4, "B")] {
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        tokio::time::timeout(
            Duration::from_secs(10),
            adapter.start_turn(
                input(turn),
                Some(NativeSessionRef {
                    native_session_id: "acp-compaction-2".into(),
                    rollout_path: None,
                }),
                event_sender,
            ),
        )
        .await
        .expect("boundary turn completes within 10s")
        .expect("boundary turn should complete");
        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::TurnCompleted { final_text, .. } if final_text == expected
            )),
            "turn {turn} reports the exact flushed reply {expected:?}: {events:?}"
        );
    }

    adapter.dispose().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_compaction_report_queued_before_a_prompt_error_reaches_the_turn_events() {
    let spawner: HalvesSpawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_compaction_boundary_agent(
                server_read,
                server_write,
                true,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
    .expect("turn completes within 10s");
    assert!(
        result.is_err(),
        "the prompt error fails the turn: {result:?}"
    );
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolCompleted {
                id: Some(id),
                tool,
                detail: Some(detail),
                exit_code: Some(1),
                ..
            } if id == "compaction:c3" && tool == "compact" && detail == "failed: quota exceeded"
        )),
        "a failed compaction queued before the prompt error reaches the turn: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnFailed { .. })),
        "the prompt error still fails the turn: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

async fn send_frames(write: &mut tokio::io::DuplexStream, frames: &[Value]) {
    let mut serialized = String::new();
    for frame in frames {
        serialized.push_str(&serde_json::to_string(frame).unwrap());
        serialized.push('\n');
    }
    write.write_all(serialized.as_bytes()).await.unwrap();
    write.flush().await.unwrap();
}

async fn fake_acp_compaction_after_reply_agent(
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "acp-compaction-3" }
                    }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                // One write so the reader handles every frame without
                // yielding between the reply and the update queued behind it.
                send_frames(
                    &mut write,
                    &[
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-compaction-3",
                                "update": {
                                    "sessionUpdate": "compaction_update",
                                    "compactionId": "before",
                                    "status": "in_progress"
                                }
                            }
                        }),
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "stopReason": "end_turn" }
                        }),
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-compaction-3",
                                "update": {
                                    "sessionUpdate": "compaction_update",
                                    "compactionId": "after",
                                    "status": "in_progress"
                                }
                            }
                        }),
                    ],
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn acp_compaction_report_sent_after_the_prompt_reply_does_not_reach_the_turn() {
    let spawner: HalvesSpawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_compaction_after_reply_agent(
                server_read,
                server_write,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner);
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(10),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "grok-build".into(),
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
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolStarted { id: Some(id), tool, detail: Some(detail) }
                if id == "compaction:before" && tool == "compact" && detail == "compacting context"
        )),
        "a compaction report sent before the reply keeps its row: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolStarted { id: Some(id), .. }
                | TurnEvent::ToolCompleted { id: Some(id), .. }
                if id == "compaction:after"
        )),
        "a compaction report sent after the reply must not add a row to the finished turn: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the reply still completes the turn: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

async fn fake_acp_agent_post_reply_metadata_hold(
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
        let update = |value: Value| {
            json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "post-reply-session", "update": value }
            })
        };
        match method.as_str() {
            "initialize" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": "post-reply-session" }
                    }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                // A background terminal keeps the turn open after the reply,
                // so metadata the agent reports then still belongs to it.
                send_frames(
                    &mut write,
                    &[
                        update(json!({
                            "sessionUpdate": "terminal_update",
                            "terminalId": "term-1",
                            "command": "sleep 60"
                        })),
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": [ { "type": "terminal", "terminalId": "term-1" } ]
                        })),
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "stopReason": "end_turn" }
                        }),
                        update(json!({
                            "sessionUpdate": "session_info_update",
                            "_meta": {
                                "opencode/goal": { "objective": "held goal", "status": "active" }
                            }
                        })),
                        update(json!({
                            "sessionUpdate": "usage_update",
                            "used": 42,
                            "size": 200000
                        })),
                        update(json!({
                            "sessionUpdate": "compaction_update",
                            "compactionId": "after",
                            "status": "in_progress"
                        })),
                        update(json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "text": "after-reply text" }
                        })),
                    ],
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_session_metadata_after_the_prompt_reply_still_reaches_a_held_turn() {
    let spawner: HalvesSpawner = Arc::new(
        |_auth_env: &[(String, String)]| -> anyhow::Result<TransportHalves> {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_post_reply_metadata_hold(
                server_read,
                server_write,
            ));
            Ok(halves)
        },
    );
    let mut adapter = AcpAdapter::new(ProviderId::Antigravity, spawner)
        .with_background_hold_grace(Duration::from_millis(250));
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(
            baton::adapters::TurnStartInput {
                turn: 1,
                thread_id: "bt".into(),
                cwd: "/work".into(),
                model: "model".into(),
                effort: None,
                prompt: "start a server".into(),
                permission_mode: PermissionMode::Default,
                auth_env: vec![],
                prompt_suggestions: false,
            },
            None,
            event_sender,
        ),
    )
    .await
    .expect("the held turn settles within 5s")
    .expect("the held turn does not fail");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ThreadGoal { goal: Some(goal), status: GoalStatus::Active }
                if goal == "held goal"
        )),
        "a goal reported after the prompt reply still reaches the held turn: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextUsed { tokens: 42 })),
        "a context reading reported after the prompt reply still reaches the held turn: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextWindow { tokens: 200000 })),
        "a context window reported after the prompt reply still reaches the held turn: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolStarted { tool, .. } if tool == "compact"
        )),
        "a compaction report sent after the prompt reply must not add a row: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            TurnEvent::TextDelta { text } if text.contains("after-reply text")
        )),
        "a message chunk sent after the prompt reply stays out of the held turn: {events:?}"
    );
    adapter.dispose().await.unwrap();
}

struct WakeSteps {
    release_first: Arc<tokio::sync::Notify>,
    release_second: Arc<tokio::sync::Notify>,
}

async fn fake_acp_agent_wake_steps(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    steps: Arc<WakeSteps>,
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume" | "session/load" | "session/set_mode" | "session/set_config_option"
            | "session/set_model" => {
                send(&mut write, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
            }
            "session/prompt" => {
                let update = |value: Value| {
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": { "sessionId": "acp-session-1", "update": value }
                    })
                };
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "first answer" }
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
                // Passive frames never open a wake turn.
                send(
                    &mut write,
                    update(json!({ "sessionUpdate": "usage_update", "used": 10, "size": 100 })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "session_info_update",
                        "_meta": { "opencode/goal": { "objective": "ship wake", "status": "active" } }
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "compaction_update",
                        "compactionId": "c1",
                        "status": "in_progress"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_thought_chunk",
                        "content": { "type": "text", "text": "" }
                    })),
                )
                .await;
                steps.release_first.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "WAKE_REPLY" }
                    })),
                )
                .await;
                steps.release_second.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "SECOND_WAKE" }
                    })),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn wait_for_wake(adapter: &AcpAdapter, thread_id: &str, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if adapter.has_pending_wake(thread_id) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn wake_input(thread_id: &str, turn: i64) -> baton::adapters::WakeTurnInput {
    baton::adapters::WakeTurnInput {
        thread_id: thread_id.to_string(),
        turn,
        cwd: "/work".into(),
        cancel: tokio::sync::watch::channel(false).1,
    }
}

fn wake_prompt(turn: i64) -> baton::adapters::TurnStartInput {
    baton::adapters::TurnStartInput {
        turn,
        thread_id: "thread".into(),
        cwd: "/work".into(),
        model: "model".into(),
        effort: None,
        prompt: "hello".into(),
        permission_mode: PermissionMode::Default,
        auth_env: vec![],
        prompt_suggestions: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_self_started_update_opens_a_wake_turn_and_rearms() {
    let steps = Arc::new(WakeSteps {
        release_first: Arc::new(tokio::sync::Notify::new()),
        release_second: Arc::new(tokio::sync::Notify::new()),
    });
    let spawner: HalvesSpawner = {
        let steps = steps.clone();
        Arc::new(move |_auth_env: &[(String, String)]| {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_wake_steps(
                server_read,
                server_write,
                steps.clone(),
            ));
            Ok(halves)
        })
    };
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner)
        .with_wake_quiet(Duration::from_millis(80), Duration::from_millis(80));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    let woken: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let woken_handle = woken.clone();
    adapter.set_wake_sender(Arc::new(move |thread_id| {
        woken_handle.lock().unwrap().push(thread_id);
    }));

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("the prompt turn returns")
    .expect("the prompt turn completes");
    let first: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        first.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "first answer"
        )),
        "the prompt turn completes: {first:?}"
    );

    // Passive frames, an empty thought, and a compaction report never wake.
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert!(
        !adapter.has_pending_wake("thread"),
        "passive frames open no wake turn"
    );
    assert!(woken.lock().unwrap().is_empty(), "no wake signal fired");

    steps.release_first.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "a self-started message chunk opens a wake turn"
    );
    assert_eq!(*woken.lock().unwrap(), vec!["thread".to_string()]);

    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.wake_turn(wake_input("thread", 2), wake_sender),
    )
    .await
    .expect("the wake turn settles on quiet")
    .expect("the wake turn completes");
    let wake_events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            TurnEvent::TextDelta { text } if text == "WAKE_REPLY"
        )),
        "the wake turn streams the self-started text: {wake_events:?}"
    );
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "WAKE_REPLY"
        )),
        "the wake turn completes with the self-started reply: {wake_events:?}"
    );

    // The idle pump is rearmed after the wake turn settles.
    assert!(
        !wait_for_wake(&adapter, "thread", Duration::from_millis(160)).await,
        "no second wake before a second self-started update"
    );
    steps.release_second.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "a later self-started update opens another wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.wake_turn(wake_input("thread", 3), wake_sender),
    )
    .await
    .expect("the second wake turn settles on quiet")
    .expect("the second wake turn completes");
    let second: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        second.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "SECOND_WAKE"
        )),
        "the second wake turn completes with its own reply: {second:?}"
    );
    let _ = adapter.dispose().await;
}

async fn fake_acp_agent_wake_tool(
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume" | "session/load" | "session/set_mode" | "session/set_config_option"
            | "session/set_model" => {
                send(&mut write, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": "call-1",
                                "title": "run tests",
                                "status": "in_progress"
                            }
                        }
                    }),
                )
                .await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_wake_turn_waits_the_call_quiet_while_a_tool_runs() {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_wake_tool(server_read, server_write));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner)
        .with_wake_quiet(Duration::from_millis(60), Duration::from_millis(500));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));

    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("the prompt turn returns")
    .expect("the prompt turn completes");
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "a self-started tool call opens a wake turn"
    );

    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter.wake_turn(wake_input("thread", 2), wake_sender).await;
        (result, adapter, wake_receiver)
    });
    // Past the plain quiet timer, a running call still holds the wake turn.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut wake_task)
            .await
            .is_err(),
        "a running call keeps the wake turn open past the plain quiet timer"
    );
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), wake_task)
            .await
            .expect("the call quiet settles the wake turn")
            .expect("the wake task did not panic");
    result.expect("the wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolStarted { .. })),
        "the running tool row is emitted: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "the wake turn completes after the call quiet: {events:?}"
    );
    let _ = adapter.dispose().await;
}

async fn fake_acp_agent_wake_stream(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    finish_with_idle: bool,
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume" | "session/load" | "session/set_mode" | "session/set_config_option"
            | "session/set_model" => {
                send(&mut write, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
                send(
                    &mut write,
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-session-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "STREAMING" }
                            }
                        }
                    }),
                )
                .await;
                if finish_with_idle {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-session-1",
                                "update": {
                                    "sessionUpdate": "state_update",
                                    "state": "idle",
                                    "stopReason": "end_turn"
                                }
                            }
                        }),
                    )
                    .await;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_wake_turn_ends_on_stop_without_waiting_for_quiet() {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_wake_stream(server_read, server_write, false));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner)
        .with_wake_quiet(Duration::from_secs(5), Duration::from_secs(5));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("the prompt turn returns")
    .expect("the prompt turn completes");
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the self-started chunk opens a wake turn"
    );
    let (cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
    let mut input = wake_input("thread", 2);
    input.cancel = cancel_receiver;
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let wake_task = tokio::spawn(async move { adapter.wake_turn(input, wake_sender).await });
    tokio::time::sleep(Duration::from_millis(40)).await;
    cancel_sender.send(true).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), wake_task)
        .await
        .expect("Stop ends the wake turn without waiting for the quiet timer")
        .expect("the wake task did not panic");
    result.expect("an interrupted wake turn is not an error");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnInterrupted { reason }
                if reason.as_deref() == Some("turn cancelled")
        )),
        "Stop reports an interrupted turn: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
        "an interrupted wake turn does not complete: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_wake_turn_ends_on_the_agent_own_idle_state() {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_wake_stream(server_read, server_write, true));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner)
        .with_wake_quiet(Duration::from_secs(5), Duration::from_secs(5));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));
    let (event_sender, _event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("the prompt turn returns")
    .expect("the prompt turn completes");
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(2),
        adapter.wake_turn(wake_input("thread", 2), wake_sender),
    )
    .await
    .expect("the agent's own idle state ends the wake turn before the quiet timer")
    .expect("the wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "STREAMING"
        )),
        "the wake turn completes with its streamed reply: {events:?}"
    );
}

struct StopGraceSteps {
    trailing: Arc<tokio::sync::Notify>,
    late: Arc<tokio::sync::Notify>,
}

async fn fake_acp_agent_stop_grace(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    steps: Arc<StopGraceSteps>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompt_id: Option<Value> = None;
    let update = |value: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "acp-session-1", "update": value }
        })
    };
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompt_id = id;
            }
            "session/cancel" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "cancelled"
                    })),
                )
                .await;
                if let Some(prompt_id) = prompt_id.take() {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": prompt_id,
                            "result": { "stopReason": "cancelled" }
                        }),
                    )
                    .await;
                }
                steps.trailing.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "TRAILING_AFTER_STOP" }
                    })),
                )
                .await;
                steps.late.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "LATE_WAKE" }
                    })),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_wake_turn_keeps_frames_that_trail_a_stop_out() {
    let steps = Arc::new(StopGraceSteps {
        trailing: Arc::new(tokio::sync::Notify::new()),
        late: Arc::new(tokio::sync::Notify::new()),
    });
    let spawner: HalvesSpawner = {
        let steps = steps.clone();
        Arc::new(move |_auth_env: &[(String, String)]| {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_stop_grace(
                server_read,
                server_write,
                steps.clone(),
            ));
            Ok(halves)
        })
    };
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner)
        .with_wake_quiet(Duration::from_millis(100), Duration::from_millis(100))
        .with_wake_stop_grace(Duration::from_millis(300));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));
    let interrupt = adapter.interrupt_handle();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        interrupt();
    });
    let stopped_at = std::time::Instant::now();
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("a cancelled prompt turn returns")
    .expect("cancellation is not a provider failure");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnInterrupted { .. })),
        "the stopped prompt turn ends interrupted: {events:?}"
    );

    // A frame that trails the Stop is the stopped work's, not new work.
    steps.trailing.notify_one();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !adapter.has_pending_wake("thread"),
        "a frame that trails a Stop opens no wake turn while the grace holds"
    );

    // After the grace, a self-started update is new work again.
    let grace_left = Duration::from_millis(300).saturating_sub(stopped_at.elapsed());
    tokio::time::sleep(grace_left + Duration::from_millis(80)).await;
    steps.late.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "after the stop grace a self-started update opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.wake_turn(wake_input("thread", 2), wake_sender),
    )
    .await
    .expect("the wake turn settles on quiet")
    .expect("the wake turn completes");
    let wake_events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "LATE_WAKE"
        )),
        "the wake turn carries the update after the grace: {wake_events:?}"
    );
    let trailing_shown = wake_events.iter().any(|event| match event {
        TurnEvent::TextDelta { text } => text.contains("TRAILING_AFTER_STOP"),
        TurnEvent::TurnCompleted { final_text, .. } => final_text.contains("TRAILING_AFTER_STOP"),
        _ => false,
    });
    assert!(
        !trailing_shown,
        "the trailing frame stays out of the wake turn: {wake_events:?}"
    );
    let _ = adapter.dispose().await;
}

async fn fake_acp_agent_new_send_clears_stop_grace(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let mut prompt_id: Option<Value> = None;
    let mut prompts = 0;
    let update = |value: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "acp-session-1", "update": value }
        })
    };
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                prompts += 1;
                if prompts == 1 {
                    prompt_id = id;
                } else {
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "SECOND_PROMPT_REPLY" }
                        })),
                    )
                    .await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn"
                        })),
                    )
                    .await;
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "stopReason": "end_turn" }
                        }),
                    )
                    .await;
                    send(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "AFTER_NEW_SEND_WAKE" }
                        })),
                    )
                    .await;
                }
            }
            "session/cancel" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "cancelled"
                    })),
                )
                .await;
                if let Some(prompt_id) = prompt_id.take() {
                    send(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": prompt_id,
                            "result": { "stopReason": "cancelled" }
                        }),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_new_send_clears_the_wake_stop_grace() {
    let spawner: HalvesSpawner = Arc::new(move |_auth_env: &[(String, String)]| {
        let (halves, server_read, server_write) = duplex_halves(64 * 1024);
        tokio::spawn(fake_acp_agent_new_send_clears_stop_grace(
            server_read,
            server_write,
        ));
        Ok(halves)
    });
    let mut adapter = AcpAdapter::new(ProviderId::Grok, spawner)
        .with_wake_quiet(Duration::from_millis(100), Duration::from_millis(100))
        .with_wake_stop_grace(Duration::from_secs(5));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));
    let interrupt = adapter.interrupt_handle();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        interrupt();
    });
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("a cancelled prompt turn returns")
    .expect("cancellation is not a provider failure");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnInterrupted { .. })),
        "the stopped prompt turn ends interrupted: {events:?}"
    );

    // A new send supersedes the Stop grace, so the self-started update right
    // after the second prompt opens a wake turn well inside the 5 s window.
    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(wake_prompt(2), None, event_sender),
    )
    .await
    .expect("the second prompt returns")
    .expect("the second prompt completes");
    let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "SECOND_PROMPT_REPLY"
        )),
        "the second prompt completes: {events:?}"
    );
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(2)).await,
        "a new send supersedes the stop grace"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.wake_turn(wake_input("thread", 3), wake_sender),
    )
    .await
    .expect("the wake turn settles on quiet")
    .expect("the wake turn completes");
    let wake_events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "AFTER_NEW_SEND_WAKE"
        )),
        "the wake turn completes with the self-started reply: {wake_events:?}"
    );
    let _ = adapter.dispose().await;
}

struct KimiWakeDialectSteps {
    first_wake: Arc<tokio::sync::Notify>,
    first_usage: Arc<tokio::sync::Notify>,
    second_wake: Arc<tokio::sync::Notify>,
    second_usage: Arc<tokio::sync::Notify>,
    third_wake: Arc<tokio::sync::Notify>,
    third_usage: Arc<tokio::sync::Notify>,
}

async fn fake_acp_agent_kimi_wake_dialect(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    steps: Arc<KimiWakeDialectSteps>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let update = |value: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "acp-session-1", "update": value }
        })
    };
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "KIMI_PROMPT_REPLY" }
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "bg-1",
                        "command": "sleep 60"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "end_turn",
                        "background": [{ "type": "terminal", "terminalId": "bg-1" }]
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;

                steps.first_wake.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "KIMI_WAKE_ONE" }
                    })),
                )
                .await;
                steps.first_usage.notified().await;
                send(
                    &mut write,
                    update(
                        json!({ "sessionUpdate": "usage_update", "used": 1234, "size": 200000 }),
                    ),
                )
                .await;

                steps.second_wake.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "KIMI_WAKE_TWO" }
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "bg-2",
                        "command": "sleep 61"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "background": [{ "type": "terminal", "terminalId": "bg-2" }]
                    })),
                )
                .await;
                steps.second_usage.notified().await;
                send(
                    &mut write,
                    update(
                        json!({ "sessionUpdate": "usage_update", "used": 1300, "size": 200000 }),
                    ),
                )
                .await;

                steps.third_wake.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "KIMI_WAKE_THREE" }
                    })),
                )
                .await;
                steps.third_usage.notified().await;
                send(
                    &mut write,
                    update(
                        json!({ "sessionUpdate": "usage_update", "used": 1400, "size": 200000 }),
                    ),
                )
                .await;
            }
            _ => {}
        }
    }
}

fn wake_background_ids(events: &[TurnEvent]) -> Vec<String> {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            TurnEvent::BackgroundTasks { tasks } => {
                Some(tasks.iter().map(|task| task.id.clone()).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_kimi_wake_turn_ends_on_usage_and_settles_the_previous_roster() {
    let steps = Arc::new(KimiWakeDialectSteps {
        first_wake: Arc::new(tokio::sync::Notify::new()),
        first_usage: Arc::new(tokio::sync::Notify::new()),
        second_wake: Arc::new(tokio::sync::Notify::new()),
        second_usage: Arc::new(tokio::sync::Notify::new()),
        third_wake: Arc::new(tokio::sync::Notify::new()),
        third_usage: Arc::new(tokio::sync::Notify::new()),
    });
    let spawner: HalvesSpawner = {
        let steps = steps.clone();
        Arc::new(move |_auth_env: &[(String, String)]| {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_kimi_wake_dialect(
                server_read,
                server_write,
                steps.clone(),
            ));
            Ok(halves)
        })
    };
    let mut adapter = AcpAdapter::configured_with_command(
        ProviderKey::parse("local-acp").unwrap(),
        "/opt/bin/kimi",
        spawner,
    )
    .with_wake_quiet(Duration::from_secs(5), Duration::from_secs(5))
    .with_background_hold_grace(Duration::from_millis(50));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("the prompt turn settles")
    .expect("the prompt turn completes");
    let prompt_events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert_eq!(
        wake_background_ids(&prompt_events),
        vec!["bg-1".to_string()],
        "the prompt turn leaves its background roster running: {prompt_events:?}"
    );

    steps.first_wake.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the first self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter
            .wake_turn(wake_input("thread", 2), wake_sender)
            .await;
        (result, adapter, wake_receiver)
    });
    steps.first_usage.notify_one();
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), &mut wake_task)
            .await
            .expect("Kimi's usage report ends the wake turn before the 5 s quiet timer")
            .expect("the wake task did not panic");
    result.expect("the wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "KIMI_WAKE_ONE"
        )),
        "the wake turn keeps its streamed reply: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextUsed { tokens: 1234 })),
        "the closing usage report still updates context usage: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextWindow { tokens: 200000 })),
        "the closing usage report still updates the context window: {events:?}"
    );
    assert!(
        wake_background_ids(&events).is_empty(),
        "the wake turn settles the roster it inherited: {events:?}"
    );

    steps.second_wake.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the second self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter
            .wake_turn(wake_input("thread", 3), wake_sender)
            .await;
        (result, adapter, wake_receiver)
    });
    steps.second_usage.notify_one();
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), &mut wake_task)
            .await
            .expect("the second Kimi wake turn ends on usage")
            .expect("the wake task did not panic");
    result.expect("the second wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "KIMI_WAKE_TWO"
        )),
        "the second wake turn completes: {events:?}"
    );
    assert_eq!(
        wake_background_ids(&events),
        vec!["bg-2".to_string()],
        "a task started during the wake turn stays pinned for the next wake turn: {events:?}"
    );

    steps.third_wake.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the third self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter
            .wake_turn(wake_input("thread", 4), wake_sender)
            .await;
        (result, adapter, wake_receiver)
    });
    steps.third_usage.notify_one();
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), &mut wake_task)
            .await
            .expect("the third Kimi wake turn ends on usage")
            .expect("the wake task did not panic");
    result.expect("the third wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "KIMI_WAKE_THREE"
        )),
        "the third wake turn completes: {events:?}"
    );
    assert!(
        wake_background_ids(&events).is_empty(),
        "the next wake turn settles the task pinned by the previous one: {events:?}"
    );
    let _ = adapter.dispose().await;
}

struct OpenCodeWakeDialectSteps {
    first_wake: Arc<tokio::sync::Notify>,
    second_wake: Arc<tokio::sync::Notify>,
    third_wake: Arc<tokio::sync::Notify>,
}

async fn fake_acp_agent_opencode_wake_dialect(
    read: tokio::io::DuplexStream,
    mut write: tokio::io::DuplexStream,
    steps: Arc<OpenCodeWakeDialectSteps>,
) {
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let update = |value: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "acp-session-1", "update": value }
        })
    };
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
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": 2, "authMethods": [] }
                    }),
                )
                .await;
            }
            "session/new" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "acp-session-1" } }),
                )
                .await;
            }
            "session/resume"
            | "session/load"
            | "session/set_mode"
            | "session/set_config_option"
            | "session/set_model" => {
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                )
                .await;
            }
            "session/prompt" => {
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "OPENCODE_PROMPT_REPLY" }
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "bg-1",
                        "command": "sleep 60"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "state": "idle",
                        "stopReason": "end_turn",
                        "background": [{ "type": "terminal", "terminalId": "bg-1" }]
                    })),
                )
                .await;
                send(
                    &mut write,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;

                steps.first_wake.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "OPENCODE_WAKE_ONE" }
                    })),
                )
                .await;

                steps.second_wake.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "OPENCODE_WAKE_TWO" }
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "terminal_update",
                        "terminalId": "bg-2",
                        "command": "sleep 61"
                    })),
                )
                .await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "state_update",
                        "background": [{ "type": "terminal", "terminalId": "bg-2" }]
                    })),
                )
                .await;

                steps.third_wake.notified().await;
                send(
                    &mut write,
                    update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "OPENCODE_WAKE_THREE" }
                    })),
                )
                .await;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_opencode_wake_turn_settles_the_previous_roster() {
    let steps = Arc::new(OpenCodeWakeDialectSteps {
        first_wake: Arc::new(tokio::sync::Notify::new()),
        second_wake: Arc::new(tokio::sync::Notify::new()),
        third_wake: Arc::new(tokio::sync::Notify::new()),
    });
    let spawner: HalvesSpawner = {
        let steps = steps.clone();
        Arc::new(move |_auth_env: &[(String, String)]| {
            let (halves, server_read, server_write) = duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_agent_opencode_wake_dialect(
                server_read,
                server_write,
                steps.clone(),
            ));
            Ok(halves)
        })
    };
    let mut adapter = AcpAdapter::configured_with_command(
        ProviderKey::parse("local-acp").unwrap(),
        "/opt/bin/opencode",
        spawner,
    )
    .with_wake_quiet(Duration::from_millis(80), Duration::from_millis(80))
    .with_background_hold_grace(Duration::from_millis(50));
    adapter.set_late_event_sender(Arc::new(|_| {}));
    adapter.set_wake_sender(Arc::new(|_| {}));

    let (event_sender, event_receiver) = std::sync::mpsc::channel();
    tokio::time::timeout(
        Duration::from_secs(3),
        adapter.start_turn(wake_prompt(1), None, event_sender),
    )
    .await
    .expect("the prompt turn settles")
    .expect("the prompt turn completes");
    let prompt_events: Vec<TurnEvent> = event_receiver.try_iter().collect();
    assert_eq!(
        wake_background_ids(&prompt_events),
        vec!["bg-1".to_string()],
        "the prompt turn leaves its background roster running: {prompt_events:?}"
    );

    steps.first_wake.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the first self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter
            .wake_turn(wake_input("thread", 2), wake_sender)
            .await;
        (result, adapter, wake_receiver)
    });
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), &mut wake_task)
            .await
            .expect("the quiet timer ends the OpenCode wake turn")
            .expect("the wake task did not panic");
    result.expect("the wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "OPENCODE_WAKE_ONE"
        )),
        "the wake turn keeps its streamed reply: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.is_empty()
        )),
        "the wake turn settles the roster it inherited: {events:?}"
    );

    steps.second_wake.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the second self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter
            .wake_turn(wake_input("thread", 3), wake_sender)
            .await;
        (result, adapter, wake_receiver)
    });
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), &mut wake_task)
            .await
            .expect("the second OpenCode wake turn ends on quiet")
            .expect("the wake task did not panic");
    result.expect("the second wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "OPENCODE_WAKE_TWO"
        )),
        "the second wake turn completes: {events:?}"
    );
    assert_eq!(
        wake_background_ids(&events),
        vec!["bg-2".to_string()],
        "a task started during the wake turn stays pinned for the next wake turn: {events:?}"
    );

    steps.third_wake.notify_one();
    assert!(
        wait_for_wake(&adapter, "thread", Duration::from_secs(3)).await,
        "the third self-started chunk opens a wake turn"
    );
    let (wake_sender, wake_receiver) = std::sync::mpsc::channel();
    let mut wake_task = tokio::spawn(async move {
        let result = adapter
            .wake_turn(wake_input("thread", 4), wake_sender)
            .await;
        (result, adapter, wake_receiver)
    });
    let (result, mut adapter, wake_receiver) =
        tokio::time::timeout(Duration::from_secs(3), &mut wake_task)
            .await
            .expect("the third OpenCode wake turn ends on quiet")
            .expect("the wake task did not panic");
    result.expect("the third wake turn completes");
    let events: Vec<TurnEvent> = wake_receiver.try_iter().collect();
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::TurnCompleted { final_text, .. } if final_text == "OPENCODE_WAKE_THREE"
        )),
        "the third wake turn completes: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::BackgroundTasks { tasks } if tasks.is_empty()
        )),
        "the next wake turn settles the task pinned by the previous one: {events:?}"
    );
    let _ = adapter.dispose().await;
}
