use anyhow::{bail, Context};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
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
/// The number of newest candidates the import and picker paths inspect before
/// removing sessions the store already holds.
pub const SESSION_SCAN_LIMIT: usize = MAX_SCAN_FILES;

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

/// Context blocks Codex and Claude write ahead of the real request. A tag
/// with attributes, such as `<image name=...>`, matches by its open prefix.
const PREAMBLE_BLOCKS: [(&str, &str); 9] = [
    ("<recommended_plugins>", "</recommended_plugins>"),
    ("<environment_context>", "</environment_context>"),
    ("<user_instructions>", "</user_instructions>"),
    ("<INSTRUCTIONS>", "</INSTRUCTIONS>"),
    ("<in-app-browser-context>", "</in-app-browser-context>"),
    ("<external_codex_apps_open_page>", "</external_codex_apps_open_page>"),
    ("<image", "</image>"),
    ("<user_action>", "</user_action>"),
    ("<system-reminder>", "</system-reminder>"),
];

/// Codex writes an unreadable-image note as its own line ahead of the request.
const UNREADABLE_IMAGE: &str = "Codex could not read the local image at `";

/// The first line of a user message that can name a thread. Leading context
/// blocks are skipped and a message that is only injected context yields
/// nothing, so an import never titles a thread with a tag.
fn title_line(text: &str) -> Option<String> {
    let mut rest = text.trim_start();
    loop {
        if rest.starts_with("# AGENTS.md") {
            return None;
        }
        match strip_injected_block(rest) {
            Some(after) => rest = after.trim_start(),
            None => {
                if rest.starts_with(UNREADABLE_IMAGE) {
                    let end = rest.find('\n')?;
                    rest = rest[end + 1..].trim_start();
                    continue;
                }
                if PREAMBLE_BLOCKS
                    .iter()
                    .any(|(open, _)| rest.starts_with(open))
                {
                    // A cut-off block has no readable request after it.
                    return None;
                }
                break;
            }
        }
    }
    rest.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            line.chars()
                .take(100)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|line| !line.is_empty())
}

fn strip_injected_block(text: &str) -> Option<&str> {
    for (open, close) in PREAMBLE_BLOCKS {
        if let Some(rest) = text.strip_prefix(open) {
            let end = rest.find(close)?;
            return Some(&rest[end + close.len()..]);
        }
    }
    None
}

struct SessionMeta {
    title: Option<String>,
    model: Option<String>,
    cwd: Option<String>,
}

fn finish_session(
    provider: ProviderId,
    provider_session_id: String,
    meta: SessionMeta,
    messages: Vec<(String, String, String, bool)>,
    path: PathBuf,
    last_active_ms: i64,
) -> Option<DiscoveredSession> {
    let SessionMeta { title, model, cwd } = meta;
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
            .filter(|message| message.role == "user")
            .find_map(|message| title_line(&message.text))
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
        SessionMeta { title, model, cwd },
        messages,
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
        SessionMeta {
            title: None,
            model,
            cwd,
        },
        messages,
        path.to_path_buf(),
        last_active_ms,
    )
}

fn cursor_query_text(text: &str) -> String {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("<user_query>") else {
        return trimmed.to_string();
    };
    rest.split_once("</user_query>")
        .map(|(inner, _)| inner)
        .unwrap_or(rest)
        .trim()
        .to_string()
}

fn cursor_working_directory(record: &Value) -> Option<String> {
    let blocks = record
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)?;
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let Some(directory) = block
            .get("input")
            .and_then(|input| input.get("working_directory"))
            .and_then(Value::as_str)
            .filter(|directory| !directory.is_empty())
            .filter(|directory| Path::new(directory).is_absolute())
        else {
            continue;
        };
        return Some(directory.to_string());
    }
    None
}

/// Reads one Cursor agent transcript. Cursor wraps user text in
/// `<user_query>` tags and stores tool calls in assistant blocks; only visible
/// text becomes a message.
pub fn parse_cursor_transcript(
    contents: &str,
    path: &Path,
    last_active_ms: i64,
    fallback_session_id: &str,
    cwd: Option<String>,
) -> Option<DiscoveredSession> {
    let lines: Vec<&str> = contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() || lines.len() > MAX_RECORDS {
        return None;
    }
    let fallback_timestamp = chrono::DateTime::from_timestamp_millis(last_active_ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    let mut cwd = cwd.filter(|directory| Path::new(directory).is_absolute());
    let mut messages: Vec<(String, String, String, bool)> = Vec::new();

    for line in lines {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = cursor_working_directory(&record);
        }
        let role = record.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = extract_text(
            record
                .get("message")
                .and_then(|message| message.get("content"))
                .unwrap_or(&Value::Null),
        );
        let text = if role == "user" {
            cursor_query_text(&text)
        } else {
            text
        };
        if text.is_empty() {
            continue;
        }
        messages.push((role.to_string(), text, fallback_timestamp.clone(), false));
        if messages.len() > MAX_MESSAGES {
            messages.remove(0);
        }
    }

    finish_session(
        ProviderId::Cursor,
        fallback_session_id.to_string(),
        SessionMeta {
            title: None,
            model: None,
            cwd,
        },
        messages,
        path.to_path_buf(),
        last_active_ms,
    )
}

fn is_cursor_transcript(path: &Path) -> bool {
    let name_matches = path.parent().and_then(Path::file_name) == path.file_stem();
    name_matches
        && path
            .components()
            .any(|component| component.as_os_str() == "agent-transcripts")
}

#[derive(Debug, Clone, Default)]
struct CursorSessionMeta {
    cwd: Option<String>,
    updated_at_ms: i64,
}

fn cursor_session_metadata(chats_dir: &Path) -> HashMap<String, CursorSessionMeta> {
    let mut metadata = HashMap::new();
    let Ok(buckets) = std::fs::read_dir(chats_dir) else {
        return metadata;
    };
    let mut scanned = 0usize;
    for bucket in buckets.flatten() {
        if !bucket
            .file_type()
            .map(|kind| kind.is_dir())
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(sessions) = std::fs::read_dir(bucket.path()) else {
            continue;
        };
        for session in sessions.flatten() {
            if !session
                .file_type()
                .map(|kind| kind.is_dir())
                .unwrap_or(false)
            {
                continue;
            }
            scanned += 1;
            if scanned > MAX_SCAN_FILES * 4 {
                return metadata;
            }
            let Some(session_id) = session.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let path = session.path().join("meta.json");
            let Ok(file) = std::fs::metadata(&path) else {
                continue;
            };
            if !file.is_file() || file.len() > 64 * 1024 {
                continue;
            }
            let Ok(contents) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&contents) else {
                continue;
            };
            let cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|directory| !directory.is_empty())
                .filter(|directory| Path::new(directory).is_absolute())
                .map(str::to_string);
            let updated_at_ms = value
                .get("updatedAtMs")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            let entry = CursorSessionMeta { cwd, updated_at_ms };
            match metadata.get(&session_id) {
                Some(existing) if existing.updated_at_ms >= entry.updated_at_ms => {}
                _ => {
                    metadata.insert(session_id, entry);
                }
            }
        }
    }
    metadata
}

fn cursor_last_active_ms(path: &Path, metadata: &HashMap<String, CursorSessionMeta>) -> i64 {
    let meta = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|session_id| metadata.get(session_id));
    mtime_ms(path).max(meta.map(|meta| meta.updated_at_ms).unwrap_or_default())
}

/// Lists Cursor agent transcripts and pairs each one with the `cwd` and update
/// time its chat metadata records. Cursor project directory names replace path
/// separators with hyphens, so the metadata is the only lossless source. A
/// transcript with no metadata and no absolute tool directory is skipped
/// instead of inheriting an unrelated working directory.
pub fn scan_cursor_sessions(cursor_home: &Path, limit: usize) -> Vec<DiscoveredSession> {
    let metadata = cursor_session_metadata(&cursor_home.join("chats"));
    let projects_dir = cursor_home.join("projects");
    let mut files = list_transcript_files(&projects_dir, is_cursor_transcript);
    files.sort_by_key(|path| std::cmp::Reverse(cursor_last_active_ms(path, &metadata)));
    files.truncate(MAX_SCAN_FILES);
    let mut sessions = Vec::new();
    for path in files {
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(_) => continue,
        };
        let Some(session_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if session_id.is_empty() {
            continue;
        }
        let meta = metadata.get(session_id);
        let last_active_ms = cursor_last_active_ms(&path, &metadata);
        let cwd = meta.and_then(|meta| meta.cwd.clone());
        if let Some(session) =
            parse_cursor_transcript(&contents, &path, last_active_ms, session_id, cwd)
        {
            if session.cwd.is_some() {
                sessions.push(session);
            }
        }
    }
    let mut seen = HashSet::new();
    sessions
        .into_iter()
        .filter(|session| {
            seen.insert(format!(
                "{}:{}",
                session.provider, session.native_session_id
            ))
        })
        .take(limit)
        .collect()
}

fn grok_update_timestamp(record: &Value) -> Option<String> {
    let micros = record
        .get("timestamp_us")
        .and_then(Value::as_i64)
        .or_else(|| {
            record
                .get("timestamp")
                .and_then(Value::as_i64)
                .map(|seconds| seconds.saturating_mul(1_000_000))
        })?;
    if micros <= 0 {
        return None;
    }
    chrono::DateTime::from_timestamp_millis(micros / 1000)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn grok_summary_last_active(summary: &Value) -> i64 {
    ["last_active_at", "updated_at"]
        .iter()
        .find_map(|key| {
            summary
                .get(*key)
                .and_then(Value::as_str)
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        })
        .map(|time| time.timestamp_millis())
        .unwrap_or_default()
}

fn read_grok_summary(session_dir: &Path) -> Option<Value> {
    let path = session_dir.join("summary.json");
    let file = std::fs::metadata(&path).ok()?;
    if !file.is_file() || file.len() > 64 * 1024 {
        return None;
    }
    let contents = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&contents).ok()
}

fn grok_cwd(summary: &Value, session_dir: &Path) -> Option<String> {
    if let Some(cwd) = summary
        .pointer("/info/cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.is_empty())
        .filter(|cwd| Path::new(cwd).is_absolute())
    {
        return Some(cwd.to_string());
    }
    let group = session_dir.parent()?;
    let contents = std::fs::read_to_string(group.join(".cwd")).ok()?;
    let cwd = contents.trim_end_matches(['\r', '\n']);
    if !cwd.is_empty() && Path::new(cwd).is_absolute() {
        Some(cwd.to_string())
    } else {
        None
    }
}

/// Reads the authoritative Grok ACP update stream. Only user and assistant text
/// chunks become messages; tool and lifecycle frames are skipped.
pub fn parse_grok_updates(
    contents: &str,
    path: &Path,
    last_active_ms: i64,
    session_id: &str,
    title: Option<String>,
    model: Option<String>,
    cwd: Option<String>,
) -> Option<DiscoveredSession> {
    let fallback_timestamp = chrono::DateTime::from_timestamp_millis(last_active_ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    let cwd = cwd.filter(|directory| Path::new(directory).is_absolute());
    let mut messages: Vec<(String, String, String, bool)> = Vec::new();
    let mut saw_line = false;

    for line in contents.lines().filter(|line| !line.trim().is_empty()) {
        saw_line = true;
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(update) = record.get("params").and_then(|params| params.get("update")) else {
            continue;
        };
        let role = match update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("")
        {
            "user_message_chunk" => "user",
            "agent_message_chunk" => "assistant",
            _ => continue,
        };
        let Some(text) = update
            .get("content")
            .and_then(|content| content.get("text"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let created_at =
            grok_update_timestamp(&record).unwrap_or_else(|| fallback_timestamp.clone());
        if let Some(last) = messages.last_mut() {
            if last.0 == role {
                last.1.push_str(text);
                continue;
            }
        }
        messages.push((role.to_string(), text.to_string(), created_at, false));
        if messages.len() > MAX_MESSAGES {
            messages.remove(0);
        }
    }
    if !saw_line {
        return None;
    }
    for message in &mut messages {
        message.1 = message.1.trim().to_string();
    }
    messages.retain(|message| !message.1.is_empty());

    finish_session(
        ProviderId::Grok,
        session_id.to_string(),
        SessionMeta { title, model, cwd },
        messages,
        path.to_path_buf(),
        last_active_ms,
    )
}

/// Lists top-level Grok sessions from `summary.json` and `updates.jsonl`.
/// Forked, restored, or subagent sessions carry a parent id and are skipped so
/// importing a parent does not also create a duplicate child thread.
pub fn scan_grok_sessions(grok_home: &Path, limit: usize) -> Vec<DiscoveredSession> {
    let sessions_dir = grok_home.join("sessions");
    let mut candidates = Vec::new();
    for updates in list_transcript_files(&sessions_dir, |path| {
        path.file_name().and_then(|name| name.to_str()) == Some("updates.jsonl")
    }) {
        let Some(session_dir) = updates.parent() else {
            continue;
        };
        let Some(summary) = read_grok_summary(session_dir) else {
            continue;
        };
        if summary
            .get("parent_session_id")
            .and_then(Value::as_str)
            .is_some_and(|parent| !parent.trim().is_empty())
        {
            continue;
        }
        let last_active_ms = mtime_ms(&updates).max(grok_summary_last_active(&summary));
        candidates.push((last_active_ms, updates, summary));
    }
    candidates.sort_by_key(|(last_active_ms, _, _)| std::cmp::Reverse(*last_active_ms));
    candidates.truncate(MAX_SCAN_FILES);
    let mut sessions = Vec::new();
    for (last_active_ms, updates, summary) in candidates {
        let Some(session_dir) = updates.parent() else {
            continue;
        };
        let session_id = summary
            .pointer("/info/id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                session_dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if session_id.is_empty() {
            continue;
        }
        let Some(cwd) = grok_cwd(&summary, session_dir) else {
            continue;
        };
        let title = ["generated_title", "session_summary"]
            .iter()
            .find_map(|key| {
                summary
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
            })
            .map(str::to_string);
        let model = summary
            .get("current_model_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string);
        let contents = match std::fs::read_to_string(&updates) {
            Ok(contents) => contents,
            Err(_) => continue,
        };
        if let Some(session) = parse_grok_updates(
            &contents,
            &updates,
            last_active_ms,
            &session_id,
            title,
            model,
            Some(cwd),
        ) {
            sessions.push(session);
        }
    }
    let mut seen = HashSet::new();
    sessions
        .into_iter()
        .filter(|session| {
            seen.insert(format!(
                "{}:{}",
                session.provider, session.native_session_id
            ))
        })
        .take(limit)
        .collect()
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
    // Newest first. On an mtime tie the later path wins: Codex rollout names
    // sort by start time, and a rewound rollout's `_<rollout id>` sorts after
    // its original's `.jsonl`, so the rewound transcript is the one imported.
    files.sort_by(|left, right| {
        mtime_ms(right)
            .cmp(&mtime_ms(left))
            .then_with(|| right.cmp(left))
    });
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
    let Some(output) = scanner_command(binary, &["db", &query, "--format", "json"]) else {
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

/// A parallel test suite or a burst of short-lived commands can exhaust a
/// process slot or hit a just-written executable, and the kernel answers
/// EAGAIN, ENOMEM, or ETXTBSY for a moment. Retry only those, twice.
fn scanner_command(binary: &str, args: &[&str]) -> Option<std::process::Output> {
    for attempt in 0..3 {
        let mut command = std::process::Command::new(binary);
        command.args(args);
        crate::windows_path::bound_windows_child_path_std(&mut command);
        match command.output() {
            Ok(output) => return Some(output),
            Err(error) if attempt < 2 && transient_spawn_error(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    None
}

fn transient_spawn_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::OutOfMemory
    ) || (cfg!(unix) && matches!(error.raw_os_error(), Some(4 | 11 | 12 | 26)))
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

/// Fills in an OpenCode transcript just before import. Claude, Codex, and
/// Cursor sessions already carry their messages, so this is a no-op for them.
pub fn hydrate_session(session: &mut DiscoveredSession) -> anyhow::Result<()> {
    let Some(export) = session.export.clone() else {
        return Ok(());
    };
    if !session.messages.is_empty() {
        return Ok(());
    }
    let mut command = std::process::Command::new(&export.binary);
    command.args(["export", &export.session_id]);
    crate::windows_path::bound_windows_child_path_std(&mut command);
    let output = command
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

/// The native stores a session scan may read. `None` keeps an optional source
/// out of the scan.
#[derive(Debug, Clone, Copy)]
pub struct SessionSources<'a> {
    pub claude_projects: &'a Path,
    pub codex_sessions: &'a Path,
    pub cursor_home: Option<&'a Path>,
    pub grok_home: Option<&'a Path>,
    pub gemini_home: Option<&'a Path>,
    pub opencode_bin: Option<&'a str>,
}

/// Like `recent_sessions`, with the native stores named by `sources`.
pub fn recent_sessions_with_native(
    store: &crate::store::BatonStore,
    sources: SessionSources<'_>,
    provider: Option<ProviderId>,
    limit: usize,
) -> anyhow::Result<Vec<DiscoveredSession>> {
    let imported = store.native_session_keys()?;
    recent_sessions_with_imported(&imported, sources, provider, limit)
}

/// Scan for sessions that are not in `imported`. The caller can snapshot the
/// store's native session keys first and run the scan on a worker without
/// holding the store lock.
pub fn recent_sessions_with_imported(
    imported: &HashSet<(ProviderId, String)>,
    sources: SessionSources<'_>,
    provider: Option<ProviderId>,
    limit: usize,
) -> anyhow::Result<Vec<DiscoveredSession>> {
    let all = provider.is_none();
    let mut sessions = Vec::new();
    if all || provider == Some(ProviderId::Claude) {
        sessions.extend(scan_claude_sessions(
            sources.claude_projects,
            SESSION_SCAN_LIMIT,
        ));
    }
    if all || provider == Some(ProviderId::Codex) {
        sessions.extend(scan_codex_sessions(
            sources.codex_sessions,
            SESSION_SCAN_LIMIT,
        ));
    }
    if all || provider == Some(ProviderId::Cursor) {
        if let Some(home) = sources.cursor_home {
            sessions.extend(scan_cursor_sessions(home, SESSION_SCAN_LIMIT));
        }
    }
    if all || provider == Some(ProviderId::Grok) {
        if let Some(home) = sources.grok_home {
            sessions.extend(scan_grok_sessions(home, SESSION_SCAN_LIMIT));
        }
    }
    if all || provider == Some(ProviderId::Antigravity) {
        if let Some(home) = sources.gemini_home {
            sessions.extend(scan_antigravity_sessions(home, SESSION_SCAN_LIMIT));
        }
    }
    if all || provider == Some(ProviderId::OpenCode) {
        if let Some(binary) = sources.opencode_bin {
            sessions.extend(scan_opencode_sessions(binary, SESSION_SCAN_LIMIT));
        }
    }
    let mut unimported = Vec::with_capacity(sessions.len());
    for session in sessions {
        if !imported.contains(&(session.provider, session.native_session_id.clone())) {
            unimported.push(session);
        }
    }
    unimported.sort_by_key(|session| std::cmp::Reverse(session.last_active_ms));
    unimported.truncate(limit);
    Ok(unimported)
}

/// The result of one bulk import pass. `skipped` counts a session whose
/// transcript could not be read or whose row could not be written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionImportReport {
    pub imported: usize,
    pub skipped: usize,
}

impl SessionImportReport {
    pub fn notice(&self) -> String {
        let sessions = if self.imported == 1 {
            "session"
        } else {
            "sessions"
        };
        let threads = if self.imported == 1 {
            "a thread"
        } else {
            "threads"
        };
        match (self.imported, self.skipped) {
            (0, 0) => "no new local sessions".to_string(),
            (0, skipped) => format!("no new local sessions; {skipped} could not be read"),
            (imported, 0) => format!("imported {imported} local {sessions} as {threads}"),
            (imported, skipped) => {
                format!("imported {imported} local {sessions} as {threads}; {skipped} could not be read")
            }
        }
    }
}

/// Discovers recent native sessions, hydrates each transcript, and stores it as
/// a Baton thread. The scan runs without the store lock; each write takes it
/// only for the duration of one import.
pub fn import_recent_sessions(
    store: &std::sync::Arc<std::sync::Mutex<crate::store::BatonStore>>,
    sources: SessionSources<'_>,
    provider: Option<ProviderId>,
    limit: usize,
    baton_home: &Path,
    fallback_cwd: &str,
) -> anyhow::Result<SessionImportReport> {
    let imported = store.lock().unwrap().native_session_keys()?;
    let sessions = recent_sessions_with_imported(&imported, sources, provider, limit)?;
    let resolved = crate::config::resolve_config(baton_home, Path::new(fallback_cwd));
    let mut report = SessionImportReport::default();
    for mut session in sessions {
        if hydrate_session(&mut session).is_err() {
            report.skipped += 1;
            continue;
        }
        let model = resolved.for_provider(session.provider).model.clone();
        match store
            .lock()
            .unwrap()
            .import_discovered_session(&session, fallback_cwd, &model)
        {
            Ok(_) => report.imported += 1,
            Err(_) => report.skipped += 1,
        }
    }
    Ok(report)
}

/// Like `recent_sessions_with_native`, without Cursor or Grok discovery.
pub fn recent_sessions_with_opencode(
    store: &crate::store::BatonStore,
    claude_projects: &Path,
    codex_sessions: &Path,
    opencode_bin: Option<&str>,
    provider: Option<ProviderId>,
    limit: usize,
) -> anyhow::Result<Vec<DiscoveredSession>> {
    recent_sessions_with_native(
        store,
        SessionSources {
            claude_projects,
            codex_sessions,
            cursor_home: None,
            grok_home: None,
            gemini_home: None,
            opencode_bin,
        },
        provider,
        limit,
    )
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

/// Lists Antigravity CLI sessions from `history.jsonl` metadata and each
/// session's `.system_generated/logs/transcript.jsonl`.
/// Antigravity history roots, CLI first. IDE conversations import as a
/// reference; Baton starts a fresh `agy` session when the id is not resumable.
const ANTIGRAVITY_HISTORY_ROOTS: [&str; 3] = ["antigravity-cli", "antigravity-ide", "antigravity"];

pub fn scan_antigravity_sessions(gemini_home: &Path, limit: usize) -> Vec<DiscoveredSession> {
    let mut candidates: Vec<(i64, PathBuf, String, Option<String>)> = Vec::new();
    for origin in ANTIGRAVITY_HISTORY_ROOTS {
        let root = gemini_home.join(origin).join("brain");
        let history = antigravity_history(&gemini_home.join(origin).join("history.jsonl"));
        let entries = match std::fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(id) = dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            let Some(transcript) = antigravity_transcript_path(&dir) else {
                continue;
            };
            let last_active_ms =
                mtime_ms(&transcript).max(history.get(&id).map(|entry| entry.1).unwrap_or(0));
            let cwd = history.get(&id).and_then(|entry| entry.0.clone());
            candidates.push((last_active_ms, transcript, id, cwd));
        }
    }
    candidates.sort_by_key(|(last_active_ms, _, _, _)| std::cmp::Reverse(*last_active_ms));
    candidates.truncate(MAX_SCAN_FILES);
    let mut sessions = Vec::new();
    for (last_active_ms, path, id, cwd) in candidates {
        let Ok(contents) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(session) =
            parse_antigravity_transcript(&contents, &path, last_active_ms, &id, cwd)
        {
            sessions.push(session);
        }
    }
    let mut seen = HashSet::new();
    sessions
        .into_iter()
        .filter(|session| seen.insert(session.native_session_id.clone()))
        .take(limit)
        .collect()
}

fn antigravity_transcript_path(session_dir: &Path) -> Option<PathBuf> {
    let logs = session_dir.join(".system_generated").join("logs");
    ["transcript.jsonl", "transcript_full.jsonl"]
        .iter()
        .map(|name| logs.join(name))
        .find(|path| path.is_file())
}

fn antigravity_history(path: &Path) -> HashMap<String, (Option<String>, i64)> {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut history: HashMap<String, (Option<String>, i64)> = HashMap::new();
    for line in contents.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(id) = record
            .get("conversationId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let workspace = record
            .get("workspace")
            .and_then(Value::as_str)
            .map(antigravity_workspace)
            .filter(|workspace| !workspace.is_empty());
        let timestamp = record.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
        let entry = history.entry(id.to_string()).or_insert((None, 0));
        if entry.0.is_none() {
            entry.0 = workspace;
        }
        entry.1 = entry.1.max(timestamp);
    }
    history
}

fn antigravity_workspace(value: &str) -> String {
    let value = value.trim();
    value
        .strip_prefix("file://")
        .unwrap_or(value)
        .trim()
        .to_string()
}

fn antigravity_user_text(content: &str) -> String {
    let opener = "<USER_REQUEST>";
    let Some(start) = content.find(opener) else {
        return content.trim().to_string();
    };
    let body = &content[start + opener.len()..];
    let end = body.find("</USER_REQUEST>").unwrap_or(body.len());
    body[..end].trim().to_string()
}

fn parse_antigravity_transcript(
    contents: &str,
    path: &Path,
    last_active_ms: i64,
    session_id: &str,
    cwd: Option<String>,
) -> Option<DiscoveredSession> {
    let fallback_timestamp = chrono::DateTime::from_timestamp_millis(last_active_ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    let mut model: Option<String> = None;
    let mut messages: Vec<(String, String, String, bool)> = Vec::new();
    for line in contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(MAX_RECORDS)
    {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let created_at = normalize_timestamp(
            record.get("created_at").and_then(Value::as_str),
            &fallback_timestamp,
        );
        let source = record.get("source").and_then(Value::as_str).unwrap_or("");
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        let content = record.get("content").and_then(Value::as_str).unwrap_or("");
        if (source == "USER_EXPLICIT" || source == "USER")
            && (kind == "USER_INPUT" || kind == "REQUEST")
        {
            let text = antigravity_user_text(content);
            if !text.is_empty() {
                messages.push(("user".to_string(), text, created_at, false));
            }
        } else if source == "MODEL" && kind == "PLANNER_RESPONSE" {
            let text = content.trim();
            if !text.is_empty() {
                messages.push(("assistant".to_string(), text.to_string(), created_at, false));
            }
        }
        if model.is_none() {
            model = record
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_string);
        }
        if messages.len() >= MAX_MESSAGES {
            break;
        }
    }
    finish_session(
        ProviderId::Antigravity,
        session_id.to_string(),
        SessionMeta {
            title: None,
            model,
            cwd,
        },
        messages,
        path.to_path_buf(),
        last_active_ms,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::BatonStore;
    use serde_json::json;

    fn claude_transcript(records: &[serde_json::Value]) -> String {
        records
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_rewound_codex_rollout_wins_an_mtime_tie() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sessions/2026/08/24");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "019a0000-0000-7000-8000-000000000001";
        let stamp =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_000);
        for (name, prompt) in [
            (
                format!("rollout-2026-08-24T10-00-00-{id}.jsonl"),
                "Original prompt",
            ),
            (
                format!(
                    "rollout-2026-08-24T11-00-00-{id}_019a0000-0000-7000-8000-000000000100.jsonl"
                ),
                "Prompt after the rewind",
            ),
        ] {
            let path = dir.join(name);
            let contents = claude_transcript(&[
                json!({"type": "session_meta", "payload": {"id": id, "cwd": root.path()}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": prompt}}),
            ]);
            std::fs::write(&path, contents).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(stamp))
                .unwrap();
        }
        let sessions = scan_codex_sessions(root.path(), 10);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].messages[0].text, "Prompt after the rewind");
    }

    #[test]
    fn claude_import_title_skips_injected_context_blocks() {
        let path = Path::new("/tmp/claude.jsonl");
        let reminder = "<system-reminder>\nThe user opened the file.\n</system-reminder>";
        let contents = claude_transcript(&[
            json!({"type": "user", "sessionId": "s1", "cwd": "/work", "message": {"content": reminder}}),
            json!({"type": "assistant", "message": {"content": "ok"}}),
            json!({"type": "user", "sessionId": "s1", "message": {"content": "Fix the build"}}),
        ]);
        let session = parse_claude_transcript(&contents, path, 1_000, "fallback").expect("session");
        assert_eq!(session.title, "Fix the build");

        let contents = claude_transcript(&[json!({
            "type": "user",
            "sessionId": "s2",
            "message": {"content": format!("{reminder}\nShip the release")},
        })]);
        let session = parse_claude_transcript(&contents, path, 1_000, "fallback").expect("session");
        assert_eq!(session.title, "Ship the release");

        let contents = claude_transcript(&[
            json!({"type": "user", "sessionId": "s3", "message": {"content": reminder}}),
        ]);
        let session = parse_claude_transcript(&contents, path, 1_000, "fallback").expect("session");
        assert_eq!(session.title, "Imported thread");

        let contents = claude_transcript(&[json!({
            "type": "user",
            "sessionId": "s4",
            "message": {"content": "<system-reminder>\ncut off"},
        })]);
        let session = parse_claude_transcript(&contents, path, 1_000, "fallback").expect("session");
        assert_eq!(session.title, "Imported thread");

        let contents = claude_transcript(&[
            json!({"type": "user", "sessionId": "s5", "message": {"content": "Add the parser"}}),
        ]);
        let session = parse_claude_transcript(&contents, path, 1_000, "fallback").expect("session");
        assert_eq!(session.title, "Add the parser");
    }

    #[test]
    fn a_codex_import_title_skips_image_preamble_and_unreadable_image_notes() {
        let image = "<image name=photo.png>\n/work/photo.png\n</image>\nFix the layout";
        assert_eq!(title_line(image).as_deref(), Some("Fix the layout"));
        let note = "Codex could not read the local image at `/work/photo.png`: unsupported format\nShip the release";
        assert_eq!(title_line(note).as_deref(), Some("Ship the release"));
        let instructions = "<user_instructions>\nFollow the repo rules.\n</user_instructions>\nAdd the parser";
        assert_eq!(title_line(instructions).as_deref(), Some("Add the parser"));
        assert_eq!(title_line("<image name=photo.png>\ncut off"), None);
        assert_eq!(title_line("Codex could not read the local image at `/x.png`: bad"), None);
    }

    fn seed_grok_session(
        root: &Path,
        session_id: &str,
        cwd: &Path,
        prompt: &str,
        reply: &str,
        updated_at_ms: i64,
        parent: Option<&str>,
    ) -> PathBuf {
        let session_dir = root.join("sessions").join("probe").join(session_id);
        std::fs::create_dir_all(&session_dir).unwrap();
        let timestamp = chrono::DateTime::from_timestamp_millis(updated_at_ms)
            .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
        let mut summary = json!({
            "info": {"id": session_id, "cwd": cwd.to_string_lossy()},
            "session_summary": prompt,
            "generated_title": prompt,
            "created_at": timestamp,
            "updated_at": timestamp,
            "last_active_at": timestamp,
            "current_model_id": "grok-4.6",
            "num_messages": 2,
            "num_chat_messages": 2,
        });
        if let Some(parent) = parent {
            summary["parent_session_id"] = json!(parent);
        }
        std::fs::write(session_dir.join("summary.json"), summary.to_string()).unwrap();
        let updates = session_dir.join("updates.jsonl");
        let records = [
            json!({
                "timestamp_us": updated_at_ms * 1000,
                "params": {"update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": prompt}}}
            }),
            json!({
                "timestamp_us": updated_at_ms * 1000 + 1,
                "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}
            }),
            json!({"timestamp_us": updated_at_ms * 1000 + 2, "params": {"update": {"sessionUpdate": "turn_completed"}}}),
        ];
        std::fs::write(
            &updates,
            records
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        let modified =
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(updated_at_ms as u64);
        std::fs::File::options()
            .write(true)
            .open(&updates)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        updates
    }

    fn seed_cursor_session(
        root: &Path,
        session_id: &str,
        cwd: &Path,
        prompt: &str,
        reply: &str,
        updated_at_ms: i64,
    ) -> PathBuf {
        let transcript_dir = root
            .join("projects")
            .join("probe")
            .join("agent-transcripts")
            .join(session_id);
        std::fs::create_dir_all(&transcript_dir).unwrap();
        let transcript = transcript_dir.join(format!("{session_id}.jsonl"));
        let records = [
            json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": format!("<user_query>\n{prompt}\n</user_query>")} ]}
            }),
            json!({
                "role": "assistant",
                "message": {"content": [
                    {"type": "tool_use", "name": "Shell", "input": {"working_directory": cwd.to_string_lossy()}},
                    {"type": "text", "text": reply}
                ]}
            }),
            json!({"type": "turn_ended", "status": "success"}),
        ];
        std::fs::write(
            &transcript,
            records
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        let meta_dir = root.join("chats").join("probe").join(session_id);
        std::fs::create_dir_all(&meta_dir).unwrap();
        std::fs::write(
            meta_dir.join("meta.json"),
            json!({
                "schemaVersion": 1,
                "createdAtMs": updated_at_ms - 1,
                "updatedAtMs": updated_at_ms,
                "hasConversation": true,
                "cwd": cwd.to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();
        let modified =
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(updated_at_ms as u64);
        std::fs::File::options()
            .write(true)
            .open(&transcript)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        transcript
    }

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

    #[test]
    fn cursor_transcript_keeps_visible_text_and_strips_the_query_wrapper() {
        let contents = [
            json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": "<user_query>\nFix the parser\n</user_query>"}]}
            }),
            json!({
                "role": "assistant",
                "message": {"content": [{"type": "tool_use", "name": "Shell", "input": {"working_directory": "/work"}}]}
            }),
            json!({
                "role": "assistant",
                "message": {"content": [{"type": "text", "text": "The parser is fixed."}]}
            }),
            json!({"type": "turn_ended", "status": "success"}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let session = parse_cursor_transcript(
            &contents,
            Path::new("/transcripts/cursor-session.jsonl"),
            1_700_000_000_000,
            "cursor-session",
            None,
        )
        .unwrap();
        assert_eq!(session.provider, ProviderId::Cursor);
        assert_eq!(session.native_session_id, "cursor-session");
        assert_eq!(session.title, "Fix the parser");
        assert_eq!(session.cwd.as_deref(), Some("/work"));
        assert_eq!(session.messages.len(), 2, "{:?}", session.messages);
        assert_eq!(session.messages[0].role, "user");
        assert_eq!(session.messages[0].text, "Fix the parser");
        assert_eq!(session.messages[1].text, "The parser is fixed.");
        assert!(session.messages[0].created_at.contains('T'));
    }

    #[test]
    fn cursor_paths_keep_surrounding_whitespace() {
        let contents = [
            json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": "<user_query>\nFix the parser\n</user_query>"}]}
            }),
            json!({
                "role": "assistant",
                "message": {"content": [{"type": "tool_use", "name": "Shell", "input": {"working_directory": "/work/trailing "}}]}
            }),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let session = parse_cursor_transcript(
            &contents,
            Path::new("/transcripts/cursor-session.jsonl"),
            1_700_000_000_000,
            "cursor-session",
            None,
        )
        .unwrap();
        assert_eq!(session.cwd.as_deref(), Some("/work/trailing "));
        let session = parse_cursor_transcript(
            &contents,
            Path::new("/transcripts/cursor-session.jsonl"),
            1_700_000_000_000,
            "cursor-session",
            Some("/metadata/trailing ".to_string()),
        )
        .unwrap();
        assert_eq!(session.cwd.as_deref(), Some("/metadata/trailing "));
    }

    #[test]
    fn cursor_scan_skips_a_transcript_without_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let transcript_dir = dir
            .path()
            .join("projects")
            .join("probe")
            .join("agent-transcripts")
            .join("no-directory");
        std::fs::create_dir_all(&transcript_dir).unwrap();
        std::fs::write(
            transcript_dir.join("no-directory.jsonl"),
            json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": "<user_query>\nNo directory\n</user_query>"}]}
            })
            .to_string(),
        )
        .unwrap();
        assert!(scan_cursor_sessions(dir.path(), 10).is_empty());
    }

    #[test]
    fn cursor_scan_ranks_by_effective_activity_time() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_cursor_session(
            dir.path(),
            "older-activity",
            &cwd,
            "older activity",
            "older reply",
            1_700_000_001_000,
        );
        seed_cursor_session(
            dir.path(),
            "newer-activity",
            &cwd,
            "newer activity",
            "newer reply",
            1_700_000_002_000,
        );
        let sessions = scan_cursor_sessions(dir.path(), 10);
        assert_eq!(sessions.len(), 2, "{sessions:?}");
        assert_eq!(sessions[0].native_session_id, "newer-activity");
        assert_eq!(sessions[1].native_session_id, "older-activity");
    }

    #[test]
    fn a_bulk_import_stores_each_recent_session_once() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_cursor_session(
            dir.path(),
            "bulk-one",
            &cwd,
            "bulk question",
            "bulk answer",
            1_700_000_001_000,
        );
        let claude = dir.path().join("claude");
        let codex = dir.path().join("codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let store = std::sync::Arc::new(std::sync::Mutex::new(BatonStore::memory().unwrap()));
        let sources = || SessionSources {
            claude_projects: &claude,
            codex_sessions: &codex,
            cursor_home: Some(dir.path()),
            grok_home: None,
            gemini_home: None,
            opencode_bin: None,
        };

        let first = import_recent_sessions(
            &store,
            sources(),
            Some(ProviderId::Cursor),
            10,
            dir.path(),
            cwd.to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(first.imported, 1, "{first:?}");
        assert_eq!(first.skipped, 0);
        assert_eq!(first.notice(), "imported 1 local session as a thread");

        let second = import_recent_sessions(
            &store,
            sources(),
            Some(ProviderId::Cursor),
            10,
            dir.path(),
            cwd.to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(second.imported, 0);
        assert_eq!(second.notice(), "no new local sessions");
    }

    #[test]
    fn recent_sessions_limits_after_removing_an_imported_newer_session() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_cursor_session(
            dir.path(),
            "older-unimported",
            &cwd,
            "older unimported",
            "older reply",
            1_700_000_001_000,
        );
        seed_cursor_session(
            dir.path(),
            "newer-imported",
            &cwd,
            "newer imported",
            "newer reply",
            1_700_000_002_000,
        );
        let claude = dir.path().join("claude");
        let codex = dir.path().join("codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let store = BatonStore::memory().unwrap();
        let initial = recent_sessions_with_native(
            &store,
            SessionSources {
                claude_projects: &claude,
                codex_sessions: &codex,
                cursor_home: Some(dir.path()),
                grok_home: None,
                gemini_home: None,
                opencode_bin: None,
            },
            Some(ProviderId::Cursor),
            10,
        )
        .unwrap();
        assert_eq!(
            initial[0].native_session_id, "newer-imported",
            "{initial:?}"
        );
        store
            .import_discovered_session(&initial[0], "/fallback", "fallback-model")
            .unwrap();
        let remaining = recent_sessions_with_native(
            &store,
            SessionSources {
                claude_projects: &claude,
                codex_sessions: &codex,
                cursor_home: Some(dir.path()),
                grok_home: None,
                gemini_home: None,
                opencode_bin: None,
            },
            Some(ProviderId::Cursor),
            1,
        )
        .unwrap();
        assert_eq!(remaining.len(), 1, "{remaining:?}");
        assert_eq!(remaining[0].native_session_id, "older-unimported");
    }

    #[test]
    fn cursor_scan_reads_chat_metadata_and_skips_unrelated_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let transcript = seed_cursor_session(
            dir.path(),
            "cursor-session",
            &cwd,
            "cursor prompt",
            "cursor reply",
            1_700_000_000_000,
        );
        let unrelated_dir = dir.path().join("projects").join("probe");
        std::fs::write(
            unrelated_dir.join("notes.jsonl"),
            json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": "not a transcript"}]}
            })
            .to_string(),
        )
        .unwrap();
        let tool_only_dir = dir
            .path()
            .join("projects")
            .join("probe")
            .join("agent-transcripts")
            .join("tool-only");
        std::fs::create_dir_all(&tool_only_dir).unwrap();
        std::fs::write(
            tool_only_dir.join("tool-only.jsonl"),
            json!({
                "role": "assistant",
                "message": {"content": [{"type": "tool_use", "name": "Shell", "input": {"working_directory": cwd}}]}
            })
            .to_string(),
        )
        .unwrap();

        let sessions = scan_cursor_sessions(dir.path(), 10);
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        let session = &sessions[0];
        assert_eq!(session.native_session_id, "cursor-session");
        assert_eq!(session.path, transcript);
        assert_eq!(session.cwd.as_deref(), cwd.to_str());
        assert_eq!(session.title, "cursor prompt");
        assert_eq!(session.messages.len(), 2);
    }

    #[test]
    fn recent_sessions_with_native_lists_cursor_and_skips_imported() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_cursor_session(
            dir.path(),
            "cursor-recent",
            &cwd,
            "cursor recent prompt",
            "cursor recent reply",
            1_700_000_000_000,
        );
        let claude = dir.path().join("claude");
        let codex = dir.path().join("codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let store = BatonStore::memory().unwrap();
        let sessions = recent_sessions_with_native(
            &store,
            SessionSources {
                claude_projects: &claude,
                codex_sessions: &codex,
                cursor_home: Some(dir.path()),
                grok_home: None,
                gemini_home: None,
                opencode_bin: None,
            },
            Some(ProviderId::Cursor),
            10,
        )
        .unwrap();
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        assert_eq!(sessions[0].provider, ProviderId::Cursor);
        store
            .import_discovered_session(&sessions[0], "/fallback", "fallback-model")
            .unwrap();
        let remaining = recent_sessions_with_native(
            &store,
            SessionSources {
                claude_projects: &claude,
                codex_sessions: &codex,
                cursor_home: Some(dir.path()),
                grok_home: None,
                gemini_home: None,
                opencode_bin: None,
            },
            Some(ProviderId::Cursor),
            10,
        )
        .unwrap();
        assert!(remaining.is_empty(), "{remaining:?}");
    }

    #[test]
    fn grok_updates_join_chunks_and_skip_lifecycle_frames() {
        let updates = [
            json!({
                "timestamp_us": 1_700_000_000_000_000_i64,
                "params": {"update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "Hello"}}}
            }),
            json!({
                "timestamp_us": 1_700_000_000_000_001_i64,
                "params": {"update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": " world"}}}
            }),
            json!({
                "timestamp_us": 1_700_000_000_000_002_i64,
                "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hi"}}}
            }),
            json!({
                "timestamp_us": 1_700_000_000_000_003_i64,
                "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": " there"}}}
            }),
            json!({
                "timestamp_us": 1_700_000_000_000_004_i64,
                "params": {"update": {"sessionUpdate": "turn_completed"}}
            }),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let session = parse_grok_updates(
            &updates,
            Path::new("/sessions/probe/grok-session/updates.jsonl"),
            1_700_000_000_000,
            "grok-session",
            Some("Grok title".to_string()),
            Some("grok-4.6".to_string()),
            Some("/work".to_string()),
        )
        .unwrap();
        assert_eq!(session.provider, ProviderId::Grok);
        assert_eq!(session.title, "Grok title");
        assert_eq!(session.model.as_deref(), Some("grok-4.6"));
        assert_eq!(session.cwd.as_deref(), Some("/work"));
        assert_eq!(session.messages.len(), 2, "{:?}", session.messages);
        assert_eq!(session.messages[0].role, "user");
        assert_eq!(session.messages[0].text, "Hello world");
        assert_eq!(session.messages[1].role, "assistant");
        assert_eq!(session.messages[1].text, "Hi there");
        assert!(session.messages[0].created_at.contains('T'));
    }

    #[test]
    fn grok_parser_accepts_a_long_chunk_stream() {
        let mut records = vec![
            json!({
                "timestamp_us": 1_700_000_000_000_000_i64,
                "params": {"update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "Long stream"}}}
            }),
            json!({
                "timestamp_us": 1_700_000_000_000_001_i64,
                "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Complete"}}}
            }),
        ];
        for index in 0..MAX_RECORDS {
            records.push(json!({
                "timestamp_us": 1_700_000_000_000_002_i64 + index as i64,
                "params": {"update": {"sessionUpdate": "tool_call_update", "toolCallId": format!("call-{index}")}}
            }));
        }
        let contents = records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let session = parse_grok_updates(
            &contents,
            Path::new("/sessions/probe/grok-long/updates.jsonl"),
            1_700_000_000_000,
            "grok-long",
            Some("Long stream".to_string()),
            Some("grok-4.6".to_string()),
            Some("/work".to_string()),
        )
        .expect("a long stream with text messages remains importable");
        assert_eq!(session.messages.len(), 2, "{:?}", session.messages);
        assert_eq!(session.messages[0].text, "Long stream");
        assert_eq!(session.messages[1].text, "Complete");
    }

    #[test]
    fn grok_scan_skips_forks_and_sessions_without_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_grok_session(
            dir.path(),
            "top-level",
            &cwd,
            "top level prompt",
            "top level reply",
            1_700_000_001_000,
            None,
        );
        seed_grok_session(
            dir.path(),
            "forked",
            &cwd,
            "forked prompt",
            "forked reply",
            1_700_000_002_000,
            Some("top-level"),
        );
        let missing_cwd = json!({
            "info": {"id": "missing-cwd", "cwd": "relative/path"},
            "generated_title": "missing cwd",
            "updated_at": "2023-11-14T22:13:20.000Z",
            "current_model_id": "grok-4.6",
        });
        let missing_dir = dir
            .path()
            .join("sessions")
            .join("probe")
            .join("missing-cwd");
        std::fs::create_dir_all(&missing_dir).unwrap();
        std::fs::write(missing_dir.join("summary.json"), missing_cwd.to_string()).unwrap();
        std::fs::write(
            missing_dir.join("updates.jsonl"),
            json!({
                "timestamp_us": 1_700_000_003_000_000_i64,
                "params": {"update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "missing directory"}}}
            })
            .to_string(),
        )
        .unwrap();

        let fallback_group = dir.path().join("sessions").join("long-group");
        let fallback_dir = fallback_group.join("cwd-file");
        std::fs::create_dir_all(&fallback_dir).unwrap();
        std::fs::write(
            fallback_group.join(".cwd"),
            cwd.to_string_lossy().as_bytes(),
        )
        .unwrap();
        std::fs::write(
            fallback_dir.join("summary.json"),
            json!({
                "info": {"id": "cwd-file"},
                "generated_title": "",
                "session_summary": "cwd file summary",
                "updated_at": "2023-11-14T22:13:23.000Z",
                "current_model_id": "grok-4.6",
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            fallback_dir.join("updates.jsonl"),
            json!({
                "timestamp_us": 1_700_000_003_000_000_i64,
                "params": {"update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "cwd file"}}}
            })
            .to_string(),
        )
        .unwrap();

        let sessions = scan_grok_sessions(dir.path(), 10);
        assert_eq!(sessions.len(), 2, "{sessions:?}");
        assert_eq!(sessions[0].native_session_id, "cwd-file");
        assert_eq!(sessions[0].cwd.as_deref(), cwd.to_str());
        assert_eq!(sessions[0].title, "cwd file summary");
        assert_eq!(sessions[1].native_session_id, "top-level");
        assert_eq!(sessions[1].cwd.as_deref(), cwd.to_str());
        assert_eq!(sessions[1].title, "top level prompt");
        assert_eq!(sessions[1].model.as_deref(), Some("grok-4.6"));
    }

    fn seed_antigravity_session(
        gemini_home: &Path,
        id: &str,
        cwd: &Path,
        prompt: &str,
        reply: &str,
        timestamp_ms: i64,
    ) {
        seed_antigravity_session_at(
            gemini_home,
            "antigravity-cli",
            id,
            cwd,
            prompt,
            reply,
            timestamp_ms,
        );
    }

    fn seed_antigravity_session_at(
        gemini_home: &Path,
        origin: &str,
        id: &str,
        cwd: &Path,
        prompt: &str,
        reply: &str,
        timestamp_ms: i64,
    ) {
        let logs = gemini_home
            .join(origin)
            .join("brain")
            .join(id)
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let records = [
            json!({
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-01T09:00:00.000Z",
                "content": format!("<USER_REQUEST>\n{prompt}\n</USER_REQUEST>")
            }),
            json!({
                "source": "MODEL",
                "type": "GENERIC",
                "created_at": "2026-12-01T09:00:01.000Z",
                "content": "internal step"
            }),
            json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-01T09:00:02.000Z",
                "content": reply,
                "model": "gemini-4-neon-high"
            }),
        ];
        std::fs::write(
            logs.join("transcript.jsonl"),
            records
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        std::fs::write(
            gemini_home.join(origin).join("history.jsonl"),
            json!({
                "conversationId": id,
                "workspace": cwd.to_string_lossy(),
                "display": prompt,
                "timestamp": timestamp_ms
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn antigravity_scan_reads_the_history_workspace_and_user_request() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join("gemini");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_antigravity_session(
            &gemini,
            "agy-1",
            &cwd,
            "Fix the failing test",
            "I fixed it",
            1_796_108_400_000,
        );

        let sessions = scan_antigravity_sessions(&gemini, 10);

        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.provider, ProviderId::Antigravity);
        assert_eq!(session.native_session_id, "agy-1");
        assert_eq!(session.title, "Fix the failing test");
        assert_eq!(session.cwd.as_deref(), Some(cwd.to_str().unwrap()));
        assert_eq!(session.model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(session.messages.len(), 2, "{:?}", session.messages);
        assert_eq!(session.messages[0].role, "user");
        assert_eq!(session.messages[0].text, "Fix the failing test");
        assert_eq!(session.messages[1].role, "assistant");
        assert_eq!(session.messages[1].text, "I fixed it");
    }

    #[test]
    fn antigravity_scan_reads_the_ide_history_root() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join("gemini");
        let cwd = dir.path().join("ide-project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_antigravity_session_at(
            &gemini,
            "antigravity-ide",
            "agy-ide",
            &cwd,
            "IDE prompt",
            "IDE reply",
            1_700_000_000_000,
        );

        let sessions = scan_antigravity_sessions(&gemini, 10);

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session_id, "agy-ide");
        assert_eq!(sessions[0].title, "IDE prompt");
        assert_eq!(sessions[0].cwd.as_deref(), Some(cwd.to_str().unwrap()));
    }

    #[test]
    fn antigravity_scan_dedupes_a_conversation_across_roots() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join("gemini");
        let cwd = dir.path().join("shared-project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_antigravity_session_at(
            &gemini,
            "antigravity-cli",
            "agy-shared",
            &cwd,
            "older cli prompt",
            "older cli reply",
            1_800_000_000_000,
        );
        seed_antigravity_session_at(
            &gemini,
            "antigravity-ide",
            "agy-shared",
            &cwd,
            "newer ide prompt",
            "newer ide reply",
            1_900_000_000_000,
        );

        let sessions = scan_antigravity_sessions(&gemini, 10);

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "newer ide prompt");
    }

    #[test]
    fn antigravity_scan_skips_a_session_without_a_user_turn() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join("gemini");
        let logs = gemini
            .join("antigravity-cli")
            .join("brain")
            .join("agy-empty")
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("transcript.jsonl"),
            json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "content": "no user asked",
                "created_at": "2026-12-01T09:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();

        assert!(scan_antigravity_sessions(&gemini, 10).is_empty());
    }

    #[test]
    fn recent_sessions_with_native_lists_antigravity_and_skips_imported() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join("gemini");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_antigravity_session(
            &gemini,
            "agy-recent",
            &cwd,
            "antigravity prompt",
            "antigravity reply",
            1_700_000_000_000,
        );
        let claude = dir.path().join("claude");
        let codex = dir.path().join("codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let store = BatonStore::memory().unwrap();
        let sources = || SessionSources {
            claude_projects: &claude,
            codex_sessions: &codex,
            cursor_home: None,
            grok_home: None,
            gemini_home: Some(&gemini),
            opencode_bin: None,
        };
        let sessions =
            recent_sessions_with_native(&store, sources(), Some(ProviderId::Antigravity), 10)
                .unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session_id, "agy-recent");

        let thread = store
            .import_discovered_session(&sessions[0], cwd.to_str().unwrap(), "fallback")
            .unwrap();
        assert_eq!(thread.current_provider, ProviderId::Antigravity);
        assert!(
            recent_sessions_with_native(&store, sources(), Some(ProviderId::Antigravity), 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn recent_sessions_with_native_lists_grok_and_skips_imported() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        seed_grok_session(
            dir.path(),
            "grok-recent",
            &cwd,
            "grok recent prompt",
            "grok recent reply",
            1_700_000_001_000,
            None,
        );
        let claude = dir.path().join("claude");
        let codex = dir.path().join("codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let store = BatonStore::memory().unwrap();
        let sessions = recent_sessions_with_native(
            &store,
            SessionSources {
                claude_projects: &claude,
                codex_sessions: &codex,
                cursor_home: None,
                grok_home: Some(dir.path()),
                gemini_home: None,
                opencode_bin: None,
            },
            Some(ProviderId::Grok),
            10,
        )
        .unwrap();
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        assert_eq!(sessions[0].provider, ProviderId::Grok);
        store
            .import_discovered_session(&sessions[0], "/fallback", "fallback-model")
            .unwrap();
        let remaining = recent_sessions_with_native(
            &store,
            SessionSources {
                claude_projects: &claude,
                codex_sessions: &codex,
                cursor_home: None,
                grok_home: Some(dir.path()),
                gemini_home: None,
                opencode_bin: None,
            },
            Some(ProviderId::Grok),
            10,
        )
        .unwrap();
        assert!(remaining.is_empty(), "{remaining:?}");
    }

    #[test]
    fn transient_spawn_errors_are_narrow() {
        assert!(!transient_spawn_error(&std::io::Error::from_raw_os_error(2)));
        #[cfg(unix)]
        {
            assert!(transient_spawn_error(&std::io::Error::from_raw_os_error(11)));
            assert!(transient_spawn_error(&std::io::Error::from_raw_os_error(26)));
        }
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
