use anyhow::{bail, Context};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::types::ProviderId;

#[derive(Debug, Clone)]
pub struct DiscoveredMessage {
    pub role: String,
    pub text: String,
    pub created_at: String,
}

/// The CLI call that fills in an OpenCode session's messages on selection.
#[derive(Debug, Clone)]
pub struct OpenCodeExport {
    pub binary: String,
    pub session_id: String,
}

#[derive(Debug, Clone)]
pub struct DiscoveredSession {
    pub provider: ProviderId,
    pub native_session_id: String,
    pub title: String,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub path: PathBuf,
    pub last_active_ms: i64,
    pub messages: Vec<DiscoveredMessage>,
    /// Set for a session whose transcript is exported only when selected.
    pub export: Option<OpenCodeExport>,
}

const MAX_RECORDS: usize = 4000;
const MAX_MESSAGES: usize = 200;
const MAX_SCAN_FILES: usize = 500;

fn extract_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.trim().to_string(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block.get("type").and_then(Value::as_str))
            .zip(blocks.iter())
            .filter(|(block_type, _)| *block_type == "text" || *block_type == "input_text" || *block_type == "output_text")
            .filter_map(|(_, block)| block.get("text").and_then(Value::as_str))
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn normalize_timestamp(value: Option<&str>, fallback: &str) -> String {
    match value {
        Some(value) => match chrono::DateTime::parse_from_rfc3339(value) {
            Ok(parsed) => parsed.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            Err(_) => fallback.to_string(),
        },
        None => fallback.to_string(),
    }
}

fn codex_turn_id(metadata: &Value) -> Option<String> {
    let turn_id = metadata.get("turn_id")?.as_str()?.trim();
    if turn_id.is_empty() {
        None
    } else {
        Some(turn_id.to_string())
    }
}

fn is_context_injection(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("# AGENTS.md") || trimmed.starts_with("<environment_context>")
}

fn finish_session(
    provider: ProviderId,
    provider_session_id: String,
    title: Option<String>,
    model: Option<String>,
    cwd: Option<String>,
    messages: Vec<(String, String, String, bool)>,
    _fallback_timestamp: &str,
    path: PathBuf,
    last_active_ms: i64,
) -> Option<DiscoveredSession> {
    if provider_session_id.trim().is_empty() {
        return None;
    }
    if !messages.iter().any(|(role, _, _, _)| role == "user") {
        return None;
    }
    let visible: Vec<DiscoveredMessage> = messages
        .into_iter()
        .map(|(role, text, created_at, _)| DiscoveredMessage {
            role,
            text,
            created_at,
        })
        .collect();
    let title_candidate = title.or_else(|| {
        visible
            .iter()
            .filter(|message| message.role == "user" && !is_context_injection(&message.text))
            .filter_map(|message| message.text.trim().lines().next())
            .map(|line| line.chars().take(100).collect::<String>().trim().to_string())
            .find(|line| !line.is_empty())
    });
    Some(DiscoveredSession {
        provider,
        native_session_id: provider_session_id,
        title: title_candidate.filter(|title| !title.is_empty()).unwrap_or_else(|| "Imported thread".to_string()),
        model,
        cwd,
        path,
        last_active_ms,
        messages: visible,
        export: None,
    })
}

pub fn parse_claude_transcript(contents: &str, path: &Path, last_active_ms: i64, fallback_session_id: &str) -> Option<DiscoveredSession> {
    let lines: Vec<&str> = contents.lines().filter(|line| !line.trim().is_empty()).collect();
    if lines.is_empty() || lines.len() > MAX_RECORDS {
        return None;
    }
    let fallback_timestamp = chrono::DateTime::from_timestamp_millis(last_active_ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    let mut provider_session_id = fallback_session_id.to_string();
    let mut title: Option<String> = None;
    let mut model: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut messages: Vec<(String, String, String, bool)> = Vec::new();

    for line in lines {
        let record: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if record.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || record.get("isMeta").and_then(Value::as_bool) == Some(true)
            || record.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        if let Some(session_id) = record.get("sessionId").and_then(Value::as_str) {
            if !session_id.trim().is_empty() {
                provider_session_id = session_id.trim().to_string();
            }
        }
        if let Some(ai_title) = record.get("aiTitle").and_then(Value::as_str) {
            if !ai_title.trim().is_empty() {
                title = Some(ai_title.trim().to_string());
            }
        }
        if let Some(record_cwd) = record.get("cwd").and_then(Value::as_str) {
            if !record_cwd.trim().is_empty() {
                cwd = Some(record_cwd.trim().to_string());
            }
        }
        let message = record.get("message");
        if let Some(message_model) = message.and_then(|message| message.get("model")).and_then(Value::as_str) {
            let trimmed = message_model.trim();
            if !trimmed.is_empty() && trimmed != "<synthetic>" {
                model = Some(trimmed.to_string());
            }
        }
        let record_type = record.get("type").and_then(Value::as_str).unwrap_or("");
        if record_type != "user" && record_type != "assistant" {
            continue;
        }
        let text = extract_text(message.and_then(|message| message.get("content")).unwrap_or(&Value::Null));
        if text.is_empty() {
            continue;
        }
        let created_at = normalize_timestamp(
            record.get("timestamp").and_then(Value::as_str),
            &fallback_timestamp,
        );
        messages.push((record_type.to_string(), text, created_at, false));
        if messages.len() > MAX_MESSAGES {
            messages.remove(0);
        }
    }

    finish_session(
        ProviderId::Claude,
        provider_session_id,
        title,
        model,
        cwd,
        messages,
        &fallback_timestamp,
        path.to_path_buf(),
        last_active_ms,
    )
}

pub fn parse_codex_transcript(contents: &str, path: &Path, last_active_ms: i64) -> Option<DiscoveredSession> {
    let lines: Vec<&str> = contents.lines().filter(|line| !line.trim().is_empty()).collect();
    if lines.is_empty() || lines.len() > MAX_RECORDS {
        return None;
    }
    let fallback_timestamp = chrono::DateTime::from_timestamp_millis(last_active_ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    let mut provider_session_id = String::new();
    let mut has_session_id = false;
    let mut model: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut messages: Vec<(String, String, String, bool)> = Vec::new();

    let mut records: Vec<Value> = Vec::new();
    for line in lines {
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            records.push(value);
        }
    }

    let mut canonical_response_user_turns: HashSet<String> = HashSet::new();
    {
        let mut canonical_user_texts: HashSet<String> = HashSet::new();
        let mut response_users: Vec<(String, String)> = Vec::new();
        for record in &records {
            let record_type = record.get("type").and_then(Value::as_str).unwrap_or("");
            let payload = record.get("payload");
            let payload_type = payload.and_then(|payload| payload.get("type")).and_then(Value::as_str);
            let payload_role = payload.and_then(|payload| payload.get("role")).and_then(Value::as_str);
            if record_type == "response_item" && payload_type == Some("message") && payload_role == Some("assistant") {
                let canonical_turn_ids: HashSet<String> = response_users
                    .iter()
                    .filter(|(_turn_id, text)| canonical_user_texts.contains(text))
                    .map(|(turn_id, _)| turn_id.clone())
                    .collect();
                canonical_response_user_turns.extend(canonical_turn_ids);
                canonical_user_texts.clear();
                response_users.clear();
            } else if record_type == "event_msg" && payload_type == Some("user_message") {
                let text = payload
                    .and_then(|payload| payload.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if !text.is_empty() {
                    canonical_user_texts.insert(text.to_string());
                }
            } else if record_type == "response_item" && payload_type == Some("message") && payload_role == Some("user") {
                let turn_id = payload
                    .and_then(|payload| payload.get("internal_chat_message_metadata_passthrough"))
                    .and_then(codex_turn_id);
                let text = extract_text(payload.and_then(|payload| payload.get("content")).unwrap_or(&Value::Null));
                if let Some(turn_id) = turn_id {
                    if !text.is_empty() {
                        response_users.push((turn_id, text));
                    }
                }
            }
        }
        let canonical_turn_ids: HashSet<String> = response_users
            .iter()
            .filter(|(_turn_id, text)| canonical_user_texts.contains(text))
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        canonical_response_user_turns.extend(canonical_turn_ids);
    }

    for record in &records {
        let record_type = record.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = record.get("payload").cloned().unwrap_or(Value::Null);
        let payload_type = payload.get("type").and_then(Value::as_str);
        if record_type == "session_meta" {
            let session_id = payload
                .get("id")
                .or_else(|| payload.get("session_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(session_id) = session_id {
                if !has_session_id {
                    provider_session_id = session_id.to_string();
                    has_session_id = true;
                }
            }
            if let Some(payload_cwd) = payload.get("cwd").and_then(Value::as_str) {
                if !payload_cwd.trim().is_empty() {
                    cwd = Some(payload_cwd.trim().to_string());
                }
            }
            continue;
        }
        if record_type == "turn_context" {
            if let Some(context_model) = payload.get("model").and_then(Value::as_str) {
                let trimmed = context_model.trim();
                if !trimmed.is_empty() {
                    model = Some(trimmed.to_string());
                }
            }
            if let Some(payload_cwd) = payload.get("cwd").and_then(Value::as_str) {
                if !payload_cwd.trim().is_empty() {
                    cwd = Some(payload_cwd.trim().to_string());
                }
            }
            continue;
        }
        if record_type == "event_msg" && payload_type == Some("user_message") {
            let text = payload
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }
            let mut index = messages.len();
            while index > 0 {
                index -= 1;
                let message = &messages[index];
                if message.0 == "assistant" {
                    break;
                }
                if message.3 && message.1.trim() == text.trim() {
                    messages.remove(index);
                    break;
                }
            }
            let created_at = normalize_timestamp(
                record.get("timestamp").and_then(Value::as_str),
                &fallback_timestamp,
            );
            messages.push(("user".to_string(), text, created_at, false));
            if messages.len() > MAX_MESSAGES {
                messages.remove(0);
            }
            continue;
        }
        if record_type != "response_item" || payload_type != Some("message") {
            continue;
        }
        let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = extract_text(payload.get("content").unwrap_or(&Value::Null));
        if text.is_empty() {
            continue;
        }
        if role == "user" {
            let turn_id = payload
                .get("internal_chat_message_metadata_passthrough")
                .and_then(codex_turn_id);
            let duplicated = turn_id
                .as_deref()
                .map(|turn_id| canonical_response_user_turns.contains(turn_id))
                .unwrap_or(false)
                || messages
                    .iter()
                    .rev()
                    .take_while(|message| message.0 != "assistant")
                    .any(|message| !message.3 && message.1.trim() == text.trim());
            if duplicated {
                continue;
            }
        }
        let created_at = normalize_timestamp(
            record.get("timestamp").and_then(Value::as_str),
            &fallback_timestamp,
        );
        messages.push((role.to_string(), text, created_at, role == "user"));
        if messages.len() > MAX_MESSAGES {
            messages.remove(0);
        }
    }

    finish_session(
        ProviderId::Codex,
        provider_session_id,
        None,
        model,
        cwd,
        messages,
        &fallback_timestamp,
        path.to_path_buf(),
        last_active_ms,
    )
}

fn list_transcript_files(root: &Path, filter: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") && filter(&path) {
                files.push(path);
            }
        }
    }
    files
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(|time| {
            time.duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

fn scan_sessions(paths: Vec<PathBuf>) -> Vec<DiscoveredSession> {
    let mut sessions = Vec::new();
    for path in paths {
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(_) => continue,
        };
        let session = if path.to_string_lossy().contains("rollout-") {
            parse_codex_transcript(&contents, &path, mtime_ms(&path))
        } else {
            let fallback = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("").to_string();
            parse_claude_transcript(&contents, &path, mtime_ms(&path), &fallback)
        };
        if let Some(session) = session {
            sessions.push(session);
        }
    }
    let mut seen = HashSet::new();
    sessions
        .into_iter()
        .filter(|session| {
            let key = format!("{}:{}", session.provider, session.native_session_id);
            if seen.contains(&key) {
                false
            } else {
                seen.insert(key);
                true
            }
        })
        .collect()
}

pub fn scan_claude_sessions(projects_dir: &Path, limit: usize) -> Vec<DiscoveredSession> {
    let mut files = list_transcript_files(projects_dir, |_| true);
    files.sort_by_key(|path| std::cmp::Reverse(mtime_ms(path)));
    files.truncate(MAX_SCAN_FILES);
    scan_sessions(files).into_iter().take(limit).collect()
}

pub fn scan_codex_sessions(sessions_dir: &Path, limit: usize) -> Vec<DiscoveredSession> {
    let mut files = list_transcript_files(sessions_dir, |path| {
        path.to_string_lossy().contains("rollout-")
    });
    files.sort_by_key(|path| std::cmp::Reverse(mtime_ms(path)));
    files.truncate(MAX_SCAN_FILES);
    scan_sessions(files).into_iter().take(limit).collect()
}

/// The OpenCode binary a scan or export uses. `BATON_OPENCODE_BIN` overrides
/// the PATH lookup for a nonstandard install or an isolated probe.
pub fn opencode_binary() -> String {
    std::env::var("BATON_OPENCODE_BIN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "opencode".to_string())
}

/// Reads OpenCode sessions from its local SQLite database through the CLI.
/// Only sessions with at least one stored message are offered; the transcript
/// itself is exported on selection, so a scan stays one process.
pub fn scan_opencode_sessions(binary: &str, limit: usize) -> Vec<DiscoveredSession> {
    let query = format!(
        "SELECT s.id, s.title, s.directory, s.model, s.time_updated \
         FROM session s WHERE s.time_archived IS NULL \
         AND EXISTS (SELECT 1 FROM message m WHERE m.session_id = s.id) \
         ORDER BY s.time_updated DESC LIMIT {limit}"
    );
    let Ok(output) = std::process::Command::new(binary)
        .args(["db", &query, "--format", "json"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(rows) = serde_json::from_slice::<Vec<Value>>(&output.stdout) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| parse_opencode_session(row, binary))
        .collect()
}

fn parse_opencode_session(row: &Value, binary: &str) -> Option<DiscoveredSession> {
    let id = row.get("id")?.as_str()?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let title = if title.is_empty() {
        format!("OpenCode session {}", &id[..8.min(id.len())])
    } else {
        title
    };
    let cwd = row
        .get("directory")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    let model = row
        .get("model")
        .and_then(|value| match value {
            Value::String(text) => serde_json::from_str::<Value>(text).ok(),
            other => Some(other.clone()),
        })
        .and_then(|value| value.get("id").and_then(Value::as_str).map(str::to_string));
    let last_active_ms = row
        .get("time_updated")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    Some(DiscoveredSession {
        provider: ProviderId::OpenCode,
        native_session_id: id.clone(),
        title,
        model,
        cwd,
        path: PathBuf::from(format!("opencode:{id}")),
        last_active_ms,
        messages: Vec::new(),
        export: Some(OpenCodeExport {
            binary: binary.to_string(),
            session_id: id,
        }),
    })
}

fn parse_opencode_export_messages(value: &Value) -> Vec<DiscoveredMessage> {
    let Some(messages) = value.get("messages").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut visible = Vec::new();
    for message in messages.iter().take(MAX_MESSAGES) {
        let info = message.get("info").unwrap_or(&Value::Null);
        let role = info
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("assistant");
        let created_ms = info
            .get("time")
            .and_then(|time| time.get("created"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let text = message
            .get("parts")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let created_at = if created_ms > 0 {
            chrono::DateTime::from_timestamp_millis(created_ms)
                .map(|value| value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                .unwrap_or_default()
        } else {
            String::new()
        };
        visible.push(DiscoveredMessage {
            role: role.to_string(),
            text,
            created_at,
        });
    }
    visible
}

/// Fills in an OpenCode transcript just before import. Claude and Codex
/// sessions already carry their messages, so this is a no-op for them.
pub fn hydrate_session(session: &mut DiscoveredSession) -> anyhow::Result<()> {
    let Some(export) = session.export.clone() else {
        return Ok(());
    };
    if !session.messages.is_empty() {
        return Ok(());
    }
    let output = std::process::Command::new(&export.binary)
        .args(["export", &export.session_id])
        .output()
        .with_context(|| format!("cannot run {} export", export.binary))?;
    if !output.status.success() {
        bail!(
            "{} export {} exited with {}",
            export.binary,
            export.session_id,
            output.status
        );
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .context("OpenCode export did not return JSON")?;
    let messages = parse_opencode_export_messages(&value);
    if messages.is_empty() {
        bail!("OpenCode session {} has no text messages", export.session_id);
    }
    session.messages = messages;
    if let Some(info) = value.get("info") {
        if let Some(title) = info
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty())
        {
            session.title = title.to_string();
        }
        if let Some(directory) = info.get("directory").and_then(Value::as_str) {
            session.cwd = Some(directory.to_string());
        }
        if session.model.is_none() {
            session.model = info
                .get("model")
                .and_then(|model| model.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    Ok(())
}

/// Like `recent_sessions`, with an optional OpenCode binary. Passing `Some`
/// adds OpenCode sessions; `None` keeps the Claude and Codex scan.
pub fn recent_sessions_with_opencode(
    store: &crate::store::BatonStore,
    claude_projects: &Path,
    codex_sessions: &Path,
    opencode_bin: Option<&str>,
    provider: Option<ProviderId>,
    limit: usize,
) -> anyhow::Result<Vec<DiscoveredSession>> {
    let all = provider.is_none();
    let mut sessions = Vec::new();
    if all || provider == Some(ProviderId::Claude) {
        sessions.extend(scan_claude_sessions(claude_projects, limit));
    }
    if all || provider == Some(ProviderId::Codex) {
        sessions.extend(scan_codex_sessions(codex_sessions, limit));
    }
    if all || provider == Some(ProviderId::OpenCode) {
        if let Some(binary) = opencode_bin {
            sessions.extend(scan_opencode_sessions(binary, limit));
        }
    }
    let mut unimported = Vec::with_capacity(sessions.len());
    for session in sessions {
        if store
            .find_thread_by_native_session(session.provider, &session.native_session_id)?
            .is_none()
        {
            unimported.push(session);
        }
    }
    unimported.sort_by_key(|session| std::cmp::Reverse(session.last_active_ms));
    unimported.truncate(limit);
    Ok(unimported)
}

/// Sessions that are not in the store yet, newest first and capped at `limit`.
/// An optional provider narrows the scan to one harness.
pub fn recent_sessions(
    store: &crate::store::BatonStore,
    claude_projects: &Path,
    codex_sessions: &Path,
    provider: Option<ProviderId>,
    limit: usize,
) -> anyhow::Result<Vec<DiscoveredSession>> {
    recent_sessions_with_opencode(
        store,
        claude_projects,
        codex_sessions,
        None,
        provider,
        limit,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::BatonStore;
    use serde_json::json;

    #[cfg(unix)]
    fn fake_opencode(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("opencode");
        std::fs::write(
            &path,
            r#"#!/bin/sh
if [ "$1" = "db" ]; then
cat <<'JSON'
[{"id":"ses_new","title":"OpenCode task","directory":"/work","model":"{\"id\":\"big-pickle\"}","time_updated":1700000000000}]
JSON
else
cat <<'JSON'
{"info":{"title":"OpenCode task","directory":"/work","model":{"id":"big-pickle"}},"messages":[{"info":{"role":"user","time":{"created":1700000000000}},"parts":[{"type":"text","text":"hello"}]},{"info":{"role":"assistant","time":{"created":1700000001000}},"parts":[{"type":"text","text":"hi there"}]}]}
JSON
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn opencode_scan_and_hydrate_read_the_database_and_export() {
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_opencode(dir.path());
        let sessions = scan_opencode_sessions(binary.to_str().unwrap(), 10);
        assert_eq!(sessions.len(), 1);
        let mut session = sessions.into_iter().next().unwrap();
        assert_eq!(session.provider, ProviderId::OpenCode);
        assert_eq!(session.title, "OpenCode task");
        assert_eq!(session.cwd.as_deref(), Some("/work"));
        assert_eq!(session.model.as_deref(), Some("big-pickle"));
        assert!(session.messages.is_empty());
        assert!(session.export.is_some());
        hydrate_session(&mut session).unwrap();
        assert_eq!(session.messages.len(), 2);
        assert_eq!(session.messages[0].role, "user");
        assert_eq!(session.messages[0].text, "hello");
        assert_eq!(session.messages[1].role, "assistant");
        assert_eq!(session.messages[1].text, "hi there");
        assert!(session.messages[0].created_at.contains('T'));
    }

    #[test]
    fn opencode_scan_skips_a_missing_binary() {
        assert!(scan_opencode_sessions("/definitely/missing/opencode", 10).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn recent_sessions_with_opencode_lists_the_exported_session() {
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_opencode(dir.path());
        let store = BatonStore::memory().unwrap();
        let claude = dir.path().join("claude");
        let codex = dir.path().join("codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let sessions = recent_sessions_with_opencode(
            &store,
            &claude,
            &codex,
            Some(binary.to_str().unwrap()),
            Some(ProviderId::OpenCode),
            10,
        )
        .unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].provider, ProviderId::OpenCode);
        let mut session = sessions.into_iter().next().unwrap();
        hydrate_session(&mut session).unwrap();
        store
            .import_discovered_session(&session, "/tmp", "model")
            .unwrap();
        let remaining = recent_sessions_with_opencode(
            &store,
            &claude,
            &codex,
            Some(binary.to_str().unwrap()),
            Some(ProviderId::OpenCode),
            10,
        )
        .unwrap();
        assert!(remaining.is_empty());
    }

    #[test]
    fn recent_sessions_skips_imported_and_orders_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let claude_dir = dir.path().join("claude");
        let codex_dir = dir.path().join("codex");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&codex_dir).unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let older = json!({
            "type": "user",
            "sessionId": "older-session",
            "cwd": project.to_string_lossy(),
            "timestamp": "2026-12-01T10:00:00.000Z",
            "message": { "role": "user", "content": "older prompt" }
        });
        let newer = json!({
            "type": "user",
            "sessionId": "newer-session",
            "cwd": project.to_string_lossy(),
            "timestamp": "2026-12-01T12:00:00.000Z",
            "message": { "role": "user", "content": "newer prompt" }
        });
        let older_path = claude_dir.join("older.jsonl");
        let newer_path = claude_dir.join("newer.jsonl");
        std::fs::write(&older_path, format!("{older}\n")).unwrap();
        std::fs::write(&newer_path, format!("{newer}\n")).unwrap();
        let now = std::time::SystemTime::now();
        std::fs::File::options()
            .write(true)
            .open(&older_path)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(120))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&newer_path)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(60))
            .unwrap();

        let store = BatonStore::memory().unwrap();
        let sessions = recent_sessions(&store, &claude_dir, &codex_dir, None, 10).unwrap();
        assert_eq!(sessions.len(), 2, "{sessions:?}");
        assert_eq!(sessions[0].native_session_id, "newer-session");
        assert_eq!(sessions[1].native_session_id, "older-session");

        let imported = store
            .import_discovered_session(&sessions[0], "/fallback", "fallback-model")
            .unwrap();
        assert_eq!(imported.title, sessions[0].title);
        let sessions = recent_sessions(&store, &claude_dir, &codex_dir, None, 10).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session_id, "older-session");

        let claude_only =
            recent_sessions(&store, &claude_dir, &codex_dir, Some(ProviderId::Codex), 10).unwrap();
        assert!(claude_only.is_empty(), "{claude_only:?}");
    }
}
