use anyhow::Result;
use async_trait::async_trait;
use base64::Engine;
use futures::StreamExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncBufReadExt;
use tokio::process::Child;
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use uuid::Uuid;

use crate::adapters::{
    emit_tool_started, standard_approval_choices, tool_input_json, ActiveTurn, AdapterLifecycle,
    AdapterTurnGuard, BatonAdapter, ForkSessionInput, ModelListInput, RevertSessionInput,
    SteerFuture, SteerHandle, SteerOutcome, SteerRequest, TurnEvent, TurnEventSender,
    TurnStartInput,
};
use crate::config::auth_signature;
use crate::process::ProcessRecorder;
use crate::types::{
    ApprovalDecision, NativeSessionRef, ProviderId, QuestionAnswer, QuestionOption, QuestionPrompt,
    TurnUsage,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenCodeVersion {
    V2,
    V1,
}

pub struct OpenCodeChild {
    pub port: u16,
    pub password: String,
    pub child: Child,
}

pub type OpenCodeSpawner = Arc<dyn Fn(&[(String, String)]) -> Result<OpenCodeChild> + Send + Sync>;

struct OpenCodeRuntime {
    http: reqwest::Client,
    base_url: String,
    auth_header: String,
    version: OpenCodeVersion,
    events: AsyncMutex<tokio::sync::mpsc::UnboundedReceiver<(String, Value)>>,
    child: Arc<AsyncMutex<Child>>,
    current_emit: AsyncMutex<Option<TurnEventSender>>,
    active_session: AsyncMutex<Option<String>>,
    /// Published only after the prompt request was accepted, as one value, so
    /// a steer is scoped to the turn and session it was typed against.
    active_turn: AsyncMutex<Option<ActiveTurn>>,
    /// The server's model catalog with each model's variant ids, read once per
    /// runtime. Respawned runtimes start empty because a new auth profile can
    /// change the catalog.
    catalog: AsyncMutex<Option<Vec<crate::models::ModelListing>>>,
    /// Providers whose event route admitted a prompt without starting its
    /// loop. Later turns for that provider go straight to the synchronous
    /// message route instead of paying the start grace again.
    sync_providers: Mutex<std::collections::HashSet<String>>,
}

impl Drop for OpenCodeRuntime {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.try_lock() {
            let _ = child.start_kill();
        }
    }
}

pub struct OpenCodeAdapter {
    spawner: OpenCodeSpawner,
    runtime: Arc<AsyncMutex<Option<Arc<OpenCodeRuntime>>>>,
    auth_signature: Arc<Mutex<Option<String>>>,
    current_model: AsyncMutex<Option<String>>,
    recorder: ProcessRecorder,
    lifecycle: AdapterLifecycle,
    usage: Option<crate::opencode_usage::OpenCodeUsageProbe>,
    /// How long a prompt may sit admitted without a session event before the
    /// adapter reads the session back. A missing model is admitted, then never
    /// starts a step, and waiting the full idle timeout hides the reason.
    start_grace: std::time::Duration,
}

const DEFAULT_START_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

/// Build the v2 prompt body. Image markers become `PromptInputFileAttachment`
/// entries with a local `file://` URI and their real media type, so OpenCode
/// receives the same path-based file attachment its own UI uses.
fn prompt_body(prompt: &str, cwd: &std::path::Path) -> Result<Value> {
    let (text, images) = crate::attachments::split_image_markers(prompt);
    let (text, attachments) = crate::attachments::split_file_markers(&text);
    let mut prompt_value = json!({ "text": text });
    let mut files = Vec::new();
    for path in images {
        let absolute = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        crate::attachments::validate_image_path(&absolute)?;
        let mime = crate::attachments::image_media_type(&absolute)?;
        files.push(attachment_part(absolute, mime, "image")?);
    }
    for path in attachments {
        let absolute = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        crate::attachments::validate_file_path(&absolute)?;
        let mime = crate::attachments::file_media_type(&absolute);
        files.push(attachment_part(absolute, mime, "file")?);
    }
    if files.is_empty() {
        return Ok(json!({ "prompt": prompt_value }));
    }
    prompt_value["files"] = json!(files);
    Ok(json!({ "prompt": prompt_value }))
}

fn attachment_part(path: std::path::PathBuf, mime: &str, fallback: &str) -> Result<Value> {
    let absolute = path.canonicalize().unwrap_or(path);
    let name = absolute
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(fallback)
        .to_string();
    Ok(json!({
        "uri": format!("file://{}", absolute.display()),
        "mime": mime,
        "name": name,
    }))
}

fn parse_model_slug(slug: &str) -> Result<(String, String)> {
    match slug.split_once('/') {
        Some((provider_id, model_id)) if !provider_id.is_empty() && !model_id.is_empty() => {
            Ok((provider_id.to_string(), model_id.to_string()))
        }
        _ => anyhow::bail!("opencode models are provider/model slugs, e.g. anthropic/claude-sonnet-4-5 (got {slug})"),
    }
}

impl OpenCodeAdapter {
    pub fn new(spawner: OpenCodeSpawner) -> Self {
        Self::with_recorder(spawner, ProcessRecorder::disabled())
    }

    pub fn with_recorder(spawner: OpenCodeSpawner, recorder: ProcessRecorder) -> Self {
        OpenCodeAdapter {
            spawner,
            runtime: Arc::new(AsyncMutex::new(None)),
            auth_signature: Arc::new(Mutex::new(None)),
            current_model: AsyncMutex::new(None),
            recorder,
            lifecycle: AdapterLifecycle::new(),
            usage: None,
            start_grace: DEFAULT_START_GRACE,
        }
    }

    /// Test seam for the start grace. Production callers use the default or
    /// BATON_OPENCODE_START_SECS.
    pub fn with_start_grace(mut self, grace: std::time::Duration) -> Self {
        self.start_grace = grace;
        self
    }

    pub fn with_usage(
        spawner: OpenCodeSpawner,
        recorder: ProcessRecorder,
        usage: crate::opencode_usage::OpenCodeUsageProbe,
    ) -> Self {
        let mut adapter = Self::with_recorder(spawner, recorder);
        adapter.usage = Some(usage);
        adapter
    }

    async fn ensure_runtime(
        &mut self,
        auth_env: &[(String, String)],
    ) -> Result<Arc<OpenCodeRuntime>> {
        let signature = auth_signature(auth_env);
        let need_spawn = self.auth_signature.lock().unwrap().as_deref() != Some(signature.as_str());
        if need_spawn {
            let mut slot = self.runtime.lock().await;
            if let Some(runtime) = slot.as_ref() {
                let mut child = runtime.child.lock().await;
                let pid = child.id();
                if child.start_kill().is_ok() {
                    if let Some(pid) = pid {
                        self.recorder.forget(pid);
                    }
                }
            }
            let mut spawned = (self.spawner)(auth_env)?;
            let auth_header = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(format!("opencode:{}", spawned.password))
            );
            let http = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(300))
                .build()?;
            let base_url = match spawned.child.stdout.take() {
                Some(stdout) => {
                    let expected = format!("http://127.0.0.1:{}", spawned.port);
                    let detected = wait_for_server_url(stdout).await.unwrap_or(expected);
                    detected.trim_end_matches('/').to_string()
                }
                None => format!("http://127.0.0.1:{}", spawned.port),
            };
            let runtime_base_url = base_url.clone();
            let version = match http
                .get(format!("{base_url}/api/info"))
                .header("Authorization", &auth_header)
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => OpenCodeVersion::V2,
                _ => OpenCodeVersion::V1,
            };
            let (event_sender, event_receiver) = tokio::sync::mpsc::unbounded_channel();
            let runtime = Arc::new(OpenCodeRuntime {
                http: http.clone(),
                base_url,
                auth_header: auth_header.clone(),
                version,
                events: AsyncMutex::new(event_receiver),
                child: Arc::new(AsyncMutex::new(spawned.child)),
                current_emit: AsyncMutex::new(None),
                active_session: AsyncMutex::new(None),
                active_turn: AsyncMutex::new(None),
                catalog: AsyncMutex::new(None),
                sync_providers: Mutex::new(std::collections::HashSet::new()),
            });
            spawn_sse_reader(http, runtime_base_url.clone(), auth_header, event_sender);
            *slot = Some(runtime.clone());
            *self.auth_signature.lock().unwrap() = Some(signature);
        }
        Ok(self
            .runtime
            .lock()
            .await
            .clone()
            .expect("opencode runtime spawned"))
    }

    async fn post(&self, runtime: &Arc<OpenCodeRuntime>, path: &str, body: Value) -> Result<Value> {
        let response = runtime
            .http
            .post(format!("{}{}", runtime.base_url, path))
            .header("Authorization", &runtime.auth_header)
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            let note = usage_limit_reset_note(&text, chrono::Utc::now()).unwrap_or_default();
            anyhow::bail!("opencode {path} failed ({status}): {text}{note}");
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

/// An early start failure must release the turn's event sender, or the
/// runtime's forwarder never sees the channel close and the thread stays
/// running with no error on screen.
async fn fail_start_turn(runtime: &OpenCodeRuntime, error: anyhow::Error) -> Result<()> {
    *runtime.current_emit.lock().await = None;
    Err(error)
}

/// ChatGPT-backed OpenAI models put the usage-limit reset in the 429 body as
/// Unix seconds. The raw body stays in the error; the note names the wait in
/// the same clock and countdown language as `/limits`.
fn usage_limit_reset_note(body: &str, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
    let frame: Value = serde_json::from_str(body).ok()?;
    let stamp = frame
        .pointer("/error/resets_at")
        .and_then(Value::as_f64)
        .filter(|stamp| stamp.is_finite())?;
    let reset = chrono::DateTime::from_timestamp(stamp as i64, 0)?;
    if reset <= now {
        return None;
    }
    Some(format!(
        "; usage limit resets {} ({})",
        crate::snooze::wake_label(reset, now),
        crate::snooze::reset_countdown((reset - now).num_seconds().max(0))
    ))
}

enum EventWait {
    Event((String, Value)),
    Closed,
    Idle,
}

async fn wait_for_event(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
    idle: std::time::Duration,
) -> EventWait {
    match tokio::time::timeout(idle, receiver.recv()).await {
        Ok(Some(event)) => EventWait::Event(event),
        Ok(None) => EventWait::Closed,
        Err(_) => EventWait::Idle,
    }
}

fn start_grace_timeout(fallback: std::time::Duration) -> std::time::Duration {
    std::env::var("BATON_OPENCODE_START_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(fallback)
}

fn event_idle_timeout() -> std::time::Duration {
    std::env::var("BATON_OPENCODE_IDLE_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(std::time::Duration::from_secs(120))
}

/// Drain complete newline-terminated lines from a byte buffer, decoding each
/// line only after it is whole. Decoding each network chunk on its own would
/// turn a multibyte character split across chunks into replacement glyphs.
fn drain_sse_lines(buffer: &mut Vec<u8>) -> Vec<String> {
    let mut lines = Vec::new();
    while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
        let line: Vec<u8> = buffer.drain(..=newline).collect();
        lines.push(String::from_utf8_lossy(&line).into_owned());
    }
    lines
}

fn spawn_sse_reader(
    http: reqwest::Client,
    base_url: String,
    auth_header: String,
    sender: tokio::sync::mpsc::UnboundedSender<(String, Value)>,
) {
    tokio::spawn(async move {
        let mut backoff = std::time::Duration::from_secs(1);
        loop {
            let attempt = http
                .get(format!("{base_url}/api/event"))
                .header("Authorization", &auth_header)
                .header("accept", "text/event-stream")
                .send()
                .await;
            let response = match attempt {
                Ok(response) if response.status().is_success() => response,
                _ => {
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(std::time::Duration::from_secs(30));
                    continue;
                }
            };
            backoff = std::time::Duration::from_secs(1);
            let mut stream = response.bytes_stream();
            let mut buffer: Vec<u8> = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = match chunk {
                    Ok(chunk) => chunk,
                    Err(_) => break,
                };
                buffer.extend_from_slice(&chunk);
                for line in drain_sse_lines(&mut buffer) {
                    let line = line.trim();
                    if let Some(payload) = line.strip_prefix("data: ") {
                        if let Ok(frame) = serde_json::from_str::<Value>(payload) {
                            let event_type = frame
                                .get("type")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let data = frame.get("data").cloned().unwrap_or(Value::Null);
                            let _ = sender.send((event_type, data));
                        }
                    }
                }
            }
            tokio::time::sleep(backoff).await;
        }
    });
}

#[derive(Default)]
struct FileChange<'a> {
    path: Option<&'a str>,
    move_path: Option<&'a str>,
    patch: Option<&'a str>,
    operation: Option<&'a str>,
    additions: Option<i64>,
    deletions: Option<i64>,
}

fn has_file_metadata(metadata: &Value) -> bool {
    metadata
        .get("files")
        .and_then(Value::as_array)
        .is_some_and(|files| !files.is_empty())
        || metadata.get("filediff").is_some_and(Value::is_object)
        || metadata.get("exists").is_some_and(Value::is_boolean)
        || metadata
            .get("diff")
            .and_then(Value::as_str)
            .is_some_and(|patch| !patch.trim().is_empty())
}

/// OpenCode 2 carries result metadata at the top level; OpenCode 1's next
/// event stream carries the same object under provider.metadata. Prefer the
/// object that actually describes edited files: an unrelated top-level object
/// must not mask the provider's file results.
fn tool_result_metadata(data: &Value) -> Option<&Value> {
    let mut fallback = None;
    for metadata in [data.get("metadata"), data.pointer("/provider/metadata")]
        .into_iter()
        .flatten()
        .filter(|metadata| metadata.is_object())
    {
        if metadata.as_object().is_some_and(|object| object.is_empty()) {
            continue;
        }
        if has_file_metadata(metadata) {
            return Some(metadata);
        }
        fallback.get_or_insert(metadata);
    }
    fallback
}

/// Keep only the fields a later completion needs: the file path and the old
/// string that distinguishes an edit from an empty one. A write's content can
/// be large and is never read back from the session.
fn stored_tool_input(input: &Value) -> Option<Value> {
    let mut kept = serde_json::Map::new();
    for key in ["filePath", "path", "file", "oldString"] {
        if let Some(value) = input.get(key).and_then(Value::as_str) {
            kept.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    (!kept.is_empty()).then_some(Value::Object(kept))
}

fn input_file_path(input: Option<&Value>) -> Option<&str> {
    let input = input?;
    ["filePath", "path", "file"]
        .into_iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .filter(|path| !path.trim().is_empty())
}

fn metadata_file_path(metadata: Option<&Value>) -> Option<&str> {
    let metadata = metadata?;
    metadata
        .get("filepath")
        .or_else(|| metadata.get("filePath"))
        .or_else(|| metadata.get("file"))
        .or_else(|| metadata.pointer("/filediff/file"))
        .and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty())
}

fn metadata_file_changes<'a>(
    metadata: Option<&'a Value>,
    input_path: Option<&'a str>,
) -> Vec<FileChange<'a>> {
    let Some(metadata) = metadata else {
        return Vec::new();
    };
    if let Some(files) = metadata.get("files").and_then(Value::as_array) {
        let changes = files
            .iter()
            .map(|file| FileChange {
                path: file
                    .get("filePath")
                    .or_else(|| file.get("file"))
                    .and_then(Value::as_str),
                move_path: file.get("movePath").and_then(Value::as_str),
                patch: file.get("patch").and_then(Value::as_str),
                operation: file
                    .get("type")
                    .or_else(|| file.get("status"))
                    .and_then(Value::as_str),
                additions: file.get("additions").and_then(Value::as_i64),
                deletions: file.get("deletions").and_then(Value::as_i64),
            })
            .collect::<Vec<_>>();
        if !changes.is_empty() {
            return changes;
        }
    }
    if let Some(filediff) = metadata.get("filediff").filter(|value| value.is_object()) {
        return vec![FileChange {
            path: filediff.get("file").and_then(Value::as_str).or(input_path),
            move_path: None,
            patch: filediff.get("patch").and_then(Value::as_str),
            operation: filediff
                .get("type")
                .or_else(|| filediff.get("status"))
                .and_then(Value::as_str),
            additions: filediff.get("additions").and_then(Value::as_i64),
            deletions: filediff.get("deletions").and_then(Value::as_i64),
        }];
    }
    metadata
        .get("diff")
        .and_then(Value::as_str)
        .filter(|patch| !patch.trim().is_empty())
        .map(|patch| FileChange {
            path: input_path,
            patch: Some(patch),
            ..FileChange::default()
        })
        .into_iter()
        .collect()
}

fn file_operation(operation: &str) -> Option<&'static str> {
    match operation {
        "add" | "added" | "create" | "created" => Some("created"),
        "modify" | "modified" | "update" | "updated" | "edit" | "edited" | "move" => {
            Some("updated")
        }
        "delete" | "deleted" => Some("deleted"),
        _ => None,
    }
}

fn statusless_file_operation(
    tool: &str,
    input: Option<&Value>,
    metadata: Option<&Value>,
) -> Option<&'static str> {
    match tool {
        "edit" => input
            .and_then(|input| input.get("oldString"))
            .and_then(Value::as_str)
            .filter(|old| !old.is_empty())
            .map(|_| "updated"),
        "write" => metadata
            .and_then(|metadata| metadata.get("exists"))
            .and_then(Value::as_bool)
            .map(|exists| if exists { "updated" } else { "created" }),
        _ => None,
    }
}

/// Summarize an OpenCode file tool result. OpenCode 2 reports each changed
/// file's unified patch and counts under metadata.files; OpenCode 1 uses
/// write.exists or an edit's oldString to name a statusless operation.
fn edit_summary(
    tool: &str,
    input: Option<&Value>,
    data: &Value,
    succeeded: bool,
) -> Option<String> {
    if !matches!(tool, "edit" | "patch" | "apply_patch" | "write") {
        return None;
    }
    let metadata = tool_result_metadata(data);
    let input_path = input_file_path(input);
    let metadata_path = metadata_file_path(metadata);
    // A failed edit never changed the file, so only explicit result metadata
    // may name its operation; the called input still supplies the path.
    let statusless = statusless_file_operation(tool, input.filter(|_| succeeded), metadata);
    let mut changes = metadata_file_changes(metadata, input_path);
    let has_change = changes.iter().any(|change| {
        change.patch.is_some()
            || change.operation.and_then(file_operation).is_some()
            || change.additions.is_some()
            || change.deletions.is_some()
    });
    if !has_change {
        if let Some(verb) = statusless {
            let first_path = changes
                .iter()
                .find_map(|change| change.move_path.or(change.path));
            changes.clear();
            changes.push(FileChange {
                path: input_path.or(metadata_path).or(first_path),
                operation: Some(verb),
                ..FileChange::default()
            });
        }
    }
    let mut paths = Vec::new();
    let mut operations = Vec::new();
    let mut additions = 0i64;
    let mut deletions = 0i64;
    let mut counted = 0usize;
    let mut has_counts = false;
    for change in &changes {
        let operation = change.operation.and_then(file_operation);
        let has_change = change.patch.is_some()
            || operation.is_some()
            || change.additions.is_some()
            || change.deletions.is_some();
        if !has_change {
            continue;
        }
        counted += 1;
        if let Some(path) = change
            .move_path
            .or(change.path)
            .or(input_path)
            .or(metadata_path)
        {
            paths.push(path.to_string());
        }
        if let Some(operation) = operation {
            operations.push(operation);
        }
        if let Some(count) = change.additions {
            additions += count;
            has_counts = true;
        }
        if let Some(count) = change.deletions {
            deletions += count;
            has_counts = true;
        }
    }
    if counted == 0 {
        return None;
    }
    // A single-file result names its own operation, so the row reads as a
    // creation or a deletion instead of an ambiguous edit. A result that
    // covers several files keeps the aggregate form.
    let verb = match (counted, operations.as_slice()) {
        (1, [verb]) => Some(*verb),
        (1, []) => statusless,
        _ => None,
    };
    let label = match (counted, paths.as_slice()) {
        (1, [one]) => one.clone(),
        (1, []) => String::new(),
        _ => format!("{counted} files"),
    };
    let counts = if has_counts {
        format!(" +{additions} -{deletions}")
    } else {
        String::new()
    };
    let body = match (verb, label.is_empty()) {
        (Some(verb), true) => verb.to_string(),
        (Some(verb), false) => format!("{verb} {label}"),
        (None, true) => "edit".to_string(),
        (None, false) => label,
    };
    Some(format!("{body}{counts}"))
}

/// The unified patches an OpenCode edit or patch tool reported, joined in
/// file order with the Git headers the review renderer needs. A missing or
/// non-edit shape returns None.
fn patch_text(tool: &str, input: Option<&Value>, data: &Value) -> Option<(String, bool)> {
    if !matches!(tool, "edit" | "patch" | "apply_patch") {
        return None;
    }
    let metadata = tool_result_metadata(data);
    let input_path = input_file_path(input);
    let metadata_path = metadata_file_path(metadata);
    let mut text = String::new();
    for change in metadata_file_changes(metadata, input_path) {
        let Some(patch) = change.patch else {
            continue;
        };
        let path = change
            .move_path
            .or(change.path)
            .or(input_path)
            .or(metadata_path)
            .unwrap_or("patch");
        let old_path = change.path;
        text.push_str(&format!("diff --git a/{path} b/{path}\n"));
        if let Some(old) = old_path.filter(|old| *old != path) {
            text.push_str(&format!("rename from {old}\nrename to {path}\n"));
        }
        match change.operation {
            Some("add" | "added" | "create" | "created") => text.push_str("new file mode 100644\n"),
            Some("delete" | "deleted") => text.push_str("deleted file mode 100644\n"),
            _ => {}
        }
        if !patch.starts_with("+++ ") && !patch.contains("\n+++ ") {
            text.push_str(&format!("--- a/{path}\n+++ b/{path}\n"));
        }
        text.push_str(patch);
        if !patch.ends_with('\n') {
            text.push('\n');
        }
    }
    if text.trim().is_empty() {
        return None;
    }
    // Patches from `metadata.files` were reviewable before OpenCode 1's
    // provider-format fallback was accepted, so the runtime keeps them ahead
    // of fallback patches under the diff line cap.
    let fallback = !metadata
        .and_then(|metadata| metadata.get("files"))
        .and_then(Value::as_array)
        .is_some_and(|files| !files.is_empty());
    Some((text, fallback))
}

/// A progress line redraws with carriage returns; the visible state is the
/// last non-empty frame.
fn last_carriage_return_frame(line: &str) -> &str {
    line.rsplit('\r')
        .find(|part| !part.trim().is_empty())
        .unwrap_or(line)
}

/// A one-line tail for a shell tool result. The live stream is unavailable on
/// OpenCode 1.x, but a completed tool part carries its full output.
fn shell_output_summary(tool: &str, data: &Value) -> Option<String> {
    let lower = tool.to_ascii_lowercase();
    if !(lower.contains("bash") || lower.contains("shell")) {
        return None;
    }
    let output = data.pointer("/metadata/output")?.as_str()?;
    let lines = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    let last = output.lines().rev().find(|line| !line.trim().is_empty())?;
    let last = last_carriage_return_frame(last).trim();
    if last.is_empty() {
        return None;
    }
    let clipped: String = last.chars().take(60).collect();
    Some(if lines > 1 {
        format!("{lines} lines | {clipped}")
    } else {
        clipped
    })
}

/// Find a completed tool part's output by call id. The wrapper shape differs
/// between the 1.x and 2.x message endpoints, so walk the payload instead of
/// naming a path.
fn find_tool_output(value: &Value, call_id: &str) -> Option<String> {
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if map.get("callID").and_then(Value::as_str) == Some(call_id) {
                    if let Some(output) = map
                        .get("state")
                        .and_then(|state| state.get("output"))
                        .and_then(Value::as_str)
                    {
                        return Some(output.to_string());
                    }
                }
                stack.extend(map.values());
            }
            Value::Array(items) => stack.extend(items.iter()),
            _ => {}
        }
    }
    None
}

/// What the session row says when the event stream went quiet before a step
/// started. The event stream is the fast path; this read is the safety net.
#[derive(Debug, PartialEq, Eq)]
enum SessionOutcome {
    /// No assistant message exists yet, so nothing ran.
    NotStarted,
    /// An assistant message exists and is still open, so the turn is running
    /// and the caller should keep waiting.
    Running,
    /// The harness recorded an error for the newest assistant message.
    Failed(String),
    /// The answer completed without the completion event reaching us.
    Completed(String),
}

fn session_outcome(frame: &Value) -> SessionOutcome {
    let messages = match frame.get("data").and_then(Value::as_array) {
        Some(messages) => messages,
        None => return SessionOutcome::NotStarted,
    };
    let assistant = messages
        .iter()
        .find(|message| message.get("type").and_then(Value::as_str) == Some("assistant"));
    let Some(assistant) = assistant else {
        return SessionOutcome::NotStarted;
    };
    let error = assistant
        .pointer("/error/message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty());
    if let Some(error) = error {
        return SessionOutcome::Failed(error.to_string());
    }
    if assistant.get("finish").and_then(Value::as_str) == Some("error") {
        return SessionOutcome::Failed("opencode finished the turn with an error".to_string());
    }
    let settled = assistant.pointer("/time/completed").map(|_| ()).is_some();
    if !settled {
        return SessionOutcome::Running;
    }
    SessionOutcome::Completed(assistant_text(assistant))
}

fn assistant_text(message: &Value) -> String {
    let mut text = String::new();
    for key in ["content", "parts"] {
        let Some(parts) = message.get(key).and_then(Value::as_array) else {
            continue;
        };
        for part in parts {
            let is_text = part
                .get("type")
                .and_then(Value::as_str)
                .is_none_or(|kind| kind == "text");
            if !is_text {
                continue;
            }
            if let Some(piece) = part.get("text").and_then(Value::as_str) {
                text.push_str(piece);
            }
        }
    }
    if text.is_empty() {
        if let Some(whole) = message.get("text").and_then(Value::as_str) {
            text.push_str(whole);
        }
    }
    text
}

async fn read_session_outcome(
    runtime: &OpenCodeRuntime,
    session_id: &str,
) -> Option<SessionOutcome> {
    let path = match runtime.version {
        OpenCodeVersion::V2 => format!("/api/session/{session_id}/message"),
        OpenCodeVersion::V1 => format!("/session/{session_id}/message"),
    };
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime
            .http
            .get(format!("{}{}", runtime.base_url, path))
            .header("Authorization", &runtime.auth_header)
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = response.json().await.ok()?;
    Some(session_outcome(&body))
}

/// Models from the server's provider list together with the variant ids each
/// model advertises. `/config/providers` answers with the same catalog whether
/// or not the server runs with a password, while `/api/model` returns an empty
/// list in secure mode.
fn parse_provider_catalog(frame: &Value) -> Vec<crate::models::ModelListing> {
    let mut models: Vec<crate::models::ModelListing> = Vec::new();
    let Some(providers) = frame.get("providers").and_then(Value::as_array) else {
        return models;
    };
    for provider in providers {
        let Some(provider_id) = provider
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let Some(entries) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (id, entry) in entries {
            if id.is_empty() || id.chars().any(char::is_control) {
                continue;
            }
            let slug = format!("{provider_id}/{id}");
            if models.iter().any(|known| known.id == slug) {
                continue;
            }
            models.push(crate::models::ModelListing {
                id: slug,
                efforts: model_variants(entry),
                default_effort: None,
            });
        }
    }
    models
}

/// The variant ids a model entry publishes. The provider list answers with an
/// object keyed by variant id; `/api/model` answers with an array of rows that
/// each carry an `id`.
fn model_variants(entry: &Value) -> Vec<String> {
    let mut variants: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let Some(variant) = crate::types::normalize_reasoning_effort(raw) else {
            return;
        };
        if !variants.contains(&variant) {
            variants.push(variant);
        }
    };
    match entry.get("variants") {
        Some(Value::Object(map)) => {
            for key in map.keys() {
                push(key);
            }
        }
        Some(Value::Array(rows)) => {
            for row in rows {
                if let Some(id) = row.get("id").and_then(Value::as_str) {
                    push(id);
                }
            }
        }
        _ => {}
    }
    variants.sort_by_key(|variant| {
        (
            crate::models::effort_rank(variant).unwrap_or(usize::MAX),
            variant.clone(),
        )
    });
    variants
}

async fn catalog_request(runtime: &OpenCodeRuntime, path: &str, cwd: &str) -> Option<Value> {
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime
            .http
            .get(format!("{}{}", runtime.base_url, path))
            .header("Authorization", &runtime.auth_header)
            .query(&[("location[directory]", cwd)])
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

async fn provider_catalog(
    runtime: &OpenCodeRuntime,
    cwd: &str,
) -> Vec<crate::models::ModelListing> {
    if let Some(cached) = runtime.catalog.lock().await.clone() {
        return cached;
    }
    let Some(body) = catalog_request(runtime, "/config/providers", cwd).await else {
        return Vec::new();
    };
    let models = parse_provider_catalog(&body);
    if !models.is_empty() {
        *runtime.catalog.lock().await = Some(models.clone());
    }
    models
}

/// The model a turn should use. When the requested model is not in the
/// server's catalog, OpenCode admits the prompt and starts nothing, so the
/// turn uses a catalog model and says so. The harness's own hosted models win
/// the fallback because they need no provider credentials.
fn resolve_turn_model(
    catalog: &[crate::models::ModelListing],
    requested: &str,
    emit: &TurnEventSender,
) -> String {
    let requested = if requested.is_empty() {
        "default"
    } else {
        requested
    };
    if std::env::var("BATON_DEBUG_EVENTS").is_ok() {
        eprintln!("[opencode] catalog={} requested={requested}", catalog.len());
    }
    if catalog.is_empty() || catalog.iter().any(|model| model.id == requested) {
        return requested.to_string();
    }
    let fallback = catalog
        .iter()
        .find(|model| model.id.starts_with("opencode/"))
        .map(|model| model.id.clone())
        .unwrap_or_else(|| catalog[0].id.clone());
    let text = if requested == "default" {
        format!("opencode defaulted to {fallback}; /model changes it")
    } else {
        format!("opencode has no model {requested}; using {fallback}; /model changes it")
    };
    if std::env::var("BATON_DEBUG_EVENTS").is_ok() {
        eprintln!("[opencode] fallback={fallback}");
    }
    let _ = emit.send(TurnEvent::Notice { text });
    fallback
}

/// The variant a turn sends for the requested effort. `default`, `off`, and
/// `none` keep the model's own default. A model the catalog knows only runs
/// the variants it lists, so an unlisted one is dropped; when the catalog has
/// no entry for the model the request passes through unvalidated.
fn opencode_variant(requested: Option<&str>, listed: Option<&[String]>) -> Option<String> {
    let requested = requested?.trim().to_ascii_lowercase();
    if requested.is_empty() || crate::types::is_effort_clear(&requested) {
        return None;
    }
    match listed {
        Some(variants) if !variants.contains(&requested) => None,
        _ => Some(requested),
    }
}

/// The model reference the v2 API carries: provider, model, and the variant
/// when one is in effect. v2 stores the variant on the session's model so
/// later prompts run with it.
fn model_ref(provider_id: &str, model_id: &str, variant: Option<&str>) -> Value {
    let mut model = json!({ "providerID": provider_id, "id": model_id });
    if let Some(variant) = variant {
        model["variant"] = json!(variant);
    }
    model
}

/// The variant the server reports for the session's active model, read back
/// so a variant the server dropped or replaced is visible instead of silently
/// ignored.
async fn session_model_variant(runtime: &OpenCodeRuntime, session_id: &str) -> Option<String> {
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime
            .http
            .get(format!("{}/api/session/{session_id}", runtime.base_url))
            .header("Authorization", &runtime.auth_header)
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = response.json().await.ok()?;
    body.pointer("/data/model/variant")
        .or_else(|| body.pointer("/model/variant"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

async fn read_back_variant(
    runtime: &OpenCodeRuntime,
    session_id: &str,
    requested: &str,
    model: &str,
    emit: &TurnEventSender,
) {
    let Some(reported) = session_model_variant(runtime, session_id).await else {
        return;
    };
    if reported != requested {
        let _ = emit.send(TurnEvent::Notice {
            text: format!("opencode reports variant {reported} for {model}, not {requested}"),
        });
    }
}

struct SyncTool {
    id: Option<String>,
    tool: String,
    detail: Option<String>,
    input: Option<String>,
}

/// One settled assistant message from the synchronous v1 message route. The
/// event-driven route admits a prompt on a v1 server without starting the
/// agent loop, while this route runs the turn and returns the answer.
struct SyncTurn {
    text: String,
    usage: Option<TurnUsage>,
    tools: Vec<SyncTool>,
}

enum SyncTurnOutcome {
    Completed(SyncTurn),
    Failed(String),
}

fn sync_turn_outcome(frame: &Value) -> SyncTurnOutcome {
    let info = frame.get("info").unwrap_or(&Value::Null);
    if let Some(error) = info
        .pointer("/error/message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
    {
        return SyncTurnOutcome::Failed(error.to_string());
    }
    let parts = frame
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut text = String::new();
    let mut tools = Vec::new();
    for part in &parts {
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(piece) = part.get("text").and_then(Value::as_str) {
                    text.push_str(piece);
                }
            }
            Some("tool") => {
                let id = part
                    .get("callID")
                    .or_else(|| part.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let tool = part
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let detail = part.get("state").and_then(summarize_tool_input);
                let input = part
                    .pointer("/state/input")
                    .or_else(|| part.get("input"))
                    .and_then(tool_input_json);
                tools.push(SyncTool {
                    id,
                    tool,
                    detail,
                    input,
                });
            }
            _ => {}
        }
    }
    let tokens = info.get("tokens");
    let usage = tokens.map(|tokens| TurnUsage {
        input_tokens: tokens.get("input").and_then(Value::as_i64).unwrap_or(0),
        output_tokens: tokens.get("output").and_then(Value::as_i64).unwrap_or(0),
        cache_read_tokens: tokens
            .pointer("/cache/read")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cache_creation_tokens: tokens
            .pointer("/cache/write")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cost_usd: None,
    });
    SyncTurnOutcome::Completed(SyncTurn { text, usage, tools })
}

async fn run_sync_turn(
    runtime: &OpenCodeRuntime,
    session_id: &str,
    model: &str,
    prompt: &str,
    variant: Option<&str>,
) -> Result<SyncTurn> {
    let (provider_id, model_id) = parse_model_slug(model)?;
    let mut body = json!({
        "model": { "providerID": provider_id, "modelID": model_id },
        "parts": [ { "type": "text", "text": prompt } ]
    });
    if let Some(variant) = variant {
        body["variant"] = json!(variant);
    }
    let response = runtime
        .http
        .post(format!("{}/session/{session_id}/message", runtime.base_url))
        .header("Authorization", &runtime.auth_header)
        .json(&body)
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        let note = usage_limit_reset_note(&text, chrono::Utc::now()).unwrap_or_default();
        anyhow::bail!("opencode message route failed ({status}): {text}{note}");
    }
    let frame: Value = serde_json::from_str(&text)?;
    match sync_turn_outcome(&frame) {
        SyncTurnOutcome::Failed(error) => anyhow::bail!("{error}"),
        SyncTurnOutcome::Completed(turn) => Ok(turn),
    }
}

fn emit_sync_turn(emit: &TurnEventSender, turn: &SyncTurn) {
    for tool in &turn.tools {
        emit_tool_started(
            emit,
            tool.id.clone(),
            tool.tool.clone(),
            tool.detail.clone(),
            tool.input.clone(),
        );
        let _ = emit.send(TurnEvent::ToolCompleted {
            id: tool.id.clone(),
            tool: tool.tool.clone(),
            detail: tool.detail.clone(),
            exit_code: None,
            declined: false,
        });
    }
    let _ = emit.send(TurnEvent::AssistantText {
        text: turn.text.clone(),
    });
}

async fn fetch_tool_output(
    runtime: &OpenCodeRuntime,
    session_id: &str,
    call_id: &str,
    v2: bool,
) -> Option<String> {
    let path = if v2 {
        format!("/api/session/{session_id}/message")
    } else {
        format!("/session/{session_id}/message")
    };
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        runtime
            .http
            .get(format!("{}{}", runtime.base_url, path))
            .header("Authorization", &runtime.auth_header)
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    let body: Value = response.json().await.ok()?;
    find_tool_output(&body, call_id)
}

/// OpenCode stores the fetched tool output under `metadata.output`; the row
/// detail only carries a one-line summary of it.
fn opencode_tool_output(data: &Value) -> Option<&str> {
    data.pointer("/metadata/output")
        .and_then(Value::as_str)
        .filter(|output| !output.trim().is_empty())
}

fn summarize_tool_input(input: &Value) -> Option<String> {
    let input = input
        .get("input")
        .or_else(|| input.pointer("/state/input"))
        .unwrap_or(input);
    for key in [
        "command",
        "path",
        "filePath",
        "file_path",
        "pattern",
        "query",
        "url",
        "description",
        "agent",
    ] {
        let Some(value) = input.get(key) else {
            continue;
        };
        let text = if let Some(text) = value.as_str() {
            if key == "command" {
                crate::adapters::tidy_command(text)
            } else {
                text.lines().next().unwrap_or("").trim().to_string()
            }
        } else if let Some(parts) = value.as_array() {
            parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            continue;
        };
        if !text.is_empty() {
            return Some(text.chars().take(100).collect());
        }
    }
    None
}

/// A form either belongs to the active session or to the global MCP
/// elicitation owner. OpenCode's `global` sentinel is not a session, but its
/// form still waits for an answer and is retired only by a reply or cancel.
fn form_reply_session(form: &Value, active_session: &str) -> Option<String> {
    let session = form.get("sessionID").and_then(Value::as_str)?;
    if session == active_session || session == "global" {
        Some(session.to_string())
    } else {
        None
    }
}

/// Turns an OpenCode 2 form into the overlay's questions. The field shape comes
/// from the server's `Form.Info` schema: `key`, optional `title` and
/// `description`, an optional `options` list, `custom`, and `type`.
fn form_question_prompts(form: &Value) -> Vec<QuestionPrompt> {
    let Some(fields) = form.get("fields").and_then(Value::as_array) else {
        return Vec::new();
    };
    fields
        .iter()
        .enumerate()
        .filter_map(|(index, field)| {
            let key = field.get("key").and_then(Value::as_str)?.trim();
            if key.is_empty() {
                return None;
            }
            // An external field opens a URL, and a hidden one is answered by the
            // client without asking. Neither is answerable here.
            let field_type = field
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("string");
            if matches!(field_type, "external" | "hidden") {
                return None;
            }
            // A field that depends on another cannot be validated without
            // evaluating `when`, so it is not offered at all.
            if field
                .get("when")
                .and_then(Value::as_array)
                .is_some_and(|conditions| !conditions.is_empty())
            {
                return None;
            }
            let header = field
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Question {}", index + 1));
            let question = field
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|description| !description.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| header.clone());
            let options: Vec<QuestionOption> = field
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(|option| {
                            let label = option
                                .get("label")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|label| !label.is_empty())
                                .or_else(|| {
                                    option
                                        .get("value")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|value| !value.is_empty())
                                })?;
                            let description = option
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|description| !description.is_empty())
                                .unwrap_or(label)
                                .to_string();
                            Some(QuestionOption {
                                id: String::new(),
                                label: label.to_string(),
                                description,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            // A boolean field has no options in the schema; Yes and No are the
            // only answers it accepts.
            let options = if field_type == "boolean" {
                vec![
                    QuestionOption {
                        id: String::new(),
                        label: "Yes".into(),
                        description: "true".into(),
                    },
                    QuestionOption {
                        id: String::new(),
                        label: "No".into(),
                        description: "false".into(),
                    },
                ]
            } else {
                options
            };
            let multi_select = field_type == "multiselect";
            Some(QuestionPrompt {
                id: key.to_string(),
                header,
                question,
                allow_custom: field.get("custom").and_then(Value::as_bool) == Some(true)
                    || options.is_empty(),
                options,
                multi_select,
                max_selections: None,
                secret: false,
                single_line: false,
            })
        })
        .collect()
}

/// Maps an option id back to the value or label the form field expects.
fn form_answer_value(field: &Value, value: &str) -> String {
    let Some(index) = value
        .strip_prefix("option-")
        .and_then(|value| value.parse::<usize>().ok())
    else {
        return value.to_string();
    };
    if let Some(option) = field
        .get("options")
        .and_then(Value::as_array)
        .and_then(|options| options.get(index))
    {
        if let Some(provider_value) = option
            .get("value")
            .or_else(|| option.get("label"))
            .and_then(Value::as_str)
        {
            return provider_value.to_string();
        }
    }
    if field.get("type").and_then(Value::as_str) == Some("boolean") {
        return if index == 0 { "Yes" } else { "No" }.to_string();
    }
    value.to_string()
}

/// Builds the `answer` map for `POST .../form/:formID/reply`. A multi-select
/// field answers with an array and every other field answers with one string.
fn form_answer(form: &Value, answers: &[QuestionAnswer]) -> Value {
    let mut map = serde_json::Map::new();
    let Some(fields) = form.get("fields").and_then(Value::as_array) else {
        return Value::Object(map);
    };
    for field in fields {
        let Some(key) = field.get("key").and_then(Value::as_str) else {
            continue;
        };
        let Some(answer) = answers.iter().find(|answer| answer.id == key) else {
            continue;
        };
        let values: Vec<Value> = answer
            .answers
            .iter()
            .filter(|value| !value.trim().is_empty())
            .map(|value| json!(form_answer_value(field, value)))
            .collect();
        if values.is_empty() {
            continue;
        }
        if field.get("type").and_then(Value::as_str) == Some("multiselect") {
            map.insert(key.to_string(), Value::Array(values));
        } else if let Some(single) = values.first() {
            map.insert(key.to_string(), single.clone());
        }
    }
    Value::Object(map)
}

struct ChildSession {
    name: String,
    detail: Option<String>,
}

#[derive(Default)]
struct TurnSessions {
    tool_names: std::collections::HashMap<String, String>,
    tool_inputs: std::collections::HashMap<String, Value>,
    /// The summarized input shown when a tool started, kept so a completion
    /// without its own detail does not replace a useful row with a bare name.
    tool_details: std::collections::HashMap<String, String>,
    children: std::collections::HashMap<String, ChildSession>,
}

/// A child still running when the parent turn settles must not stay a running
/// subagent row. Its own completion event is absent, so stop it here.
fn settle_children(
    children: &mut std::collections::HashMap<String, ChildSession>,
    emit: &TurnEventSender,
    status: &str,
    detail: &str,
) {
    for (id, child) in children.drain() {
        let _ = emit.send(TurnEvent::SubagentFinished {
            id: Some(id),
            name: child.name,
            status: status.to_string(),
            detail: Some(detail.to_string()),
            effort: None,
        });
    }
}

fn handle_event(
    event_type: &str,
    data: &Value,
    emit: &TurnEventSender,
    active_session: &str,
    final_text: &mut String,
    usage: &mut Option<TurnUsage>,
    sessions: &mut TurnSessions,
) -> bool {
    let session_matches = data.get("sessionID").and_then(Value::as_str) == Some(active_session);
    match event_type {
        "session.created" => {
            let child_id = data.get("sessionID").and_then(Value::as_str);
            let parent_id = data.get("parentID").and_then(Value::as_str);
            if let (Some(child_id), Some(parent_id)) = (child_id, parent_id) {
                if parent_id == active_session && child_id != active_session {
                    let name = data
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|title| !title.is_empty())
                        .or_else(|| data.get("agent").and_then(Value::as_str))
                        .unwrap_or("subagent")
                        .to_string();
                    let detail = data
                        .get("agent")
                        .and_then(Value::as_str)
                        .map(|agent| format!("agent {agent}"));
                    sessions.children.insert(
                        child_id.to_string(),
                        ChildSession {
                            name: name.clone(),
                            detail: detail.clone(),
                        },
                    );
                    let _ = emit.send(TurnEvent::SubagentStarted {
                        id: Some(child_id.to_string()),
                        name,
                        detail,
                        effort: None,
                    });
                }
            }
            false
        }
        "session.deleted" => {
            if let Some(child_id) = data.get("sessionID").and_then(Value::as_str) {
                if let Some(child) = sessions.children.remove(child_id) {
                    let _ = emit.send(TurnEvent::SubagentFinished {
                        id: Some(child_id.to_string()),
                        name: child.name,
                        status: "stopped".into(),
                        detail: Some("session deleted".into()),
                        effort: None,
                    });
                }
            }
            false
        }
        "session.text.delta" | "session.next.text.delta" | "message.part.delta"
            if session_matches =>
        {
            if event_type == "message.part.delta"
                && data.get("field").and_then(Value::as_str) != Some("text")
            {
                return false;
            }
            if let Some(delta) = data.get("delta").and_then(Value::as_str) {
                let _ = emit.send(TurnEvent::TextDelta {
                    text: delta.to_string(),
                });
            }
            false
        }
        "session.next.text.ended" if session_matches => {
            if let Some(text) = data.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    *final_text = text.to_string();
                }
            }
            false
        }
        "session.tool.input.started" | "session.next.tool.input.started" if session_matches => {
            let name = data
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            if let Some(call_id) = data.get("callID").and_then(Value::as_str) {
                sessions
                    .tool_names
                    .insert(call_id.to_string(), name.clone());
            }
            let id = data
                .get("callID")
                .and_then(Value::as_str)
                .map(str::to_string);
            let _ = emit.send(TurnEvent::ToolStarted {
                id,
                tool: name,
                detail: None,
            });
            false
        }
        // The called frame carries the authoritative tool name and input. The
        // earlier input.started frame gave the spinner a name immediately; this
        // frame upgrades the same call id with the useful detail.
        "session.next.tool.called" | "session.tool.called" if session_matches => {
            if let Some(call_id) = data.get("callID").and_then(Value::as_str) {
                let tool = data
                    .get("tool")
                    .or_else(|| data.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                sessions
                    .tool_names
                    .insert(call_id.to_string(), tool.clone());
                let detail = summarize_tool_input(data);
                if let Some(detail) = detail.as_ref() {
                    sessions
                        .tool_details
                        .insert(call_id.to_string(), detail.clone());
                }
                let tool_input = data.get("input").or_else(|| data.pointer("/state/input"));
                if let Some(input) = tool_input.and_then(stored_tool_input) {
                    sessions.tool_inputs.insert(call_id.to_string(), input);
                }
                // Legacy frames only feed the completion cache: the merge base
                // published no structured input for them, and a legacy write
                // payload can carry the whole file body.
                let input = tool_input
                    .filter(|_| event_type == "session.next.tool.called")
                    .and_then(tool_input_json);
                emit_tool_started(emit, Some(call_id.to_string()), tool, detail, input);
            }
            false
        }
        // Success/failure frames carry only the callID, not the name.
        "session.tool.success"
        | "session.tool.failed"
        | "session.next.tool.success"
        | "session.next.tool.failed"
            if session_matches =>
        {
            let fallback = data
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let name = data
                .get("callID")
                .and_then(Value::as_str)
                .and_then(|call_id| sessions.tool_names.get(call_id))
                .cloned()
                .unwrap_or(fallback);
            let call_id = data.get("callID").and_then(Value::as_str);
            let id = call_id.map(str::to_string);
            let started_detail = call_id
                .and_then(|call_id| sessions.tool_details.get(call_id))
                .cloned();
            let failed = event_type.ends_with("failed");
            let tool_input = call_id.and_then(|call_id| sessions.tool_inputs.remove(call_id));
            let detail = edit_summary(&name, tool_input.as_ref(), data, !failed)
                .or_else(|| {
                    shell_output_summary(&name, data).map(|output| match &started_detail {
                        Some(command) => format!("{command} | {output}"),
                        None => format!("| {output}"),
                    })
                })
                .or(started_detail);
            if let Some((text, fallback)) = patch_text(&name, tool_input.as_ref(), data) {
                let _ = emit.send(TurnEvent::DiffPatch { text, fallback });
            }
            if let Some(output) = opencode_tool_output(data) {
                let _ = emit.send(TurnEvent::ToolOutput {
                    id: id.clone(),
                    output: output.to_string(),
                });
            }
            let _ = emit.send(TurnEvent::ToolCompleted {
                id,
                tool: name,
                detail,
                exit_code: Some(if failed { 1 } else { 0 }),
                declined: false,
            });
            false
        }
        // opencode >= 2 ends a turn with session.execution.*; 1.x "next" servers
        // end each step instead: finish "tool-calls" means another step follows.
        "session.next.step.ended" if session_matches => {
            if let Some(tokens) = data.get("tokens") {
                let step = TurnUsage {
                    input_tokens: tokens.get("input").and_then(Value::as_i64).unwrap_or(0)
                        + tokens
                            .get("cache")
                            .and_then(|cache| cache.get("read"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0)
                        + tokens
                            .get("cache")
                            .and_then(|cache| cache.get("write"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0),
                    output_tokens: tokens.get("output").and_then(Value::as_i64).unwrap_or(0)
                        + tokens.get("reasoning").and_then(Value::as_i64).unwrap_or(0),
                    cache_read_tokens: tokens
                        .get("cache")
                        .and_then(|cache| cache.get("read"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    cache_creation_tokens: tokens
                        .get("cache")
                        .and_then(|cache| cache.get("write"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    cost_usd: None,
                };
                let accumulated = usage.get_or_insert_with(TurnUsage::default);
                accumulated.input_tokens += step.input_tokens;
                accumulated.output_tokens += step.output_tokens;
                accumulated.cache_read_tokens += step.cache_read_tokens;
                accumulated.cache_creation_tokens += step.cache_creation_tokens;
                accumulated.cost_usd = None;
            }
            data.get("finish").and_then(Value::as_str) != Some("tool-calls")
        }
        "session.next.step.failed" if session_matches => {
            let message = data
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("opencode step failed");
            let _ = emit.send(TurnEvent::TurnFailed {
                error: message.to_string(),
            });
            true
        }
        "session.execution.succeeded"
        | "session.execution.failed"
        | "session.execution.interrupted" => {
            let event_session = data.get("sessionID").and_then(Value::as_str).unwrap_or("");
            if event_session != active_session {
                if let Some(child) = sessions.children.remove(event_session) {
                    let status = match event_type {
                        "session.execution.succeeded" => "done",
                        "session.execution.failed" => "failed",
                        _ => "stopped",
                    };
                    let _ = emit.send(TurnEvent::SubagentFinished {
                        id: Some(event_session.to_string()),
                        name: child.name,
                        status: status.into(),
                        detail: child.detail,
                        effort: None,
                    });
                }
                return false;
            }
            if event_type == "session.execution.failed" {
                if let Some(error) = data.get("error") {
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("opencode turn failed");
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: message.to_string(),
                    });
                }
            }
            true
        }
        "session.idle" | "session.status" => {
            let event_session = data.get("sessionID").and_then(Value::as_str).unwrap_or("");
            let status = data
                .get("status")
                .and_then(|status| status.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("idle");
            if event_session != active_session {
                if status == "idle" {
                    if let Some(child) = sessions.children.remove(event_session) {
                        let _ = emit.send(TurnEvent::SubagentFinished {
                            id: Some(event_session.to_string()),
                            name: child.name,
                            status: "done".into(),
                            detail: child.detail,
                            effort: None,
                        });
                    }
                }
                return false;
            }
            status == "idle"
        }
        "message.updated" if session_matches => {
            if let Some(info) = data.get("info") {
                if info
                    .get("time")
                    .and_then(|time| time.get("completed"))
                    .is_some()
                {
                    if let Some(parts) = info.get("parts").and_then(Value::as_array) {
                        let text: String = parts
                            .iter()
                            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("");
                        *final_text = text;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

#[async_trait]
impl BatonAdapter for OpenCodeAdapter {
    fn id(&self) -> crate::types::ProviderKey {
        ProviderId::OpenCode.into()
    }

    fn lifecycle(&self) -> Option<AdapterLifecycle> {
        Some(self.lifecycle.clone())
    }

    fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
        let runtime = self.runtime.clone();
        let lifecycle = self.lifecycle.clone();
        Arc::new(move || {
            lifecycle.cancelling();
            let runtime = runtime.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let runtime = match runtime.lock().await.clone() {
                        Some(runtime) => runtime,
                        None => return,
                    };
                    let session_id = runtime.active_session.lock().await.clone();
                    let session_id = match session_id {
                        Some(session_id) => session_id,
                        None => return,
                    };
                    let path = match runtime.version {
                        OpenCodeVersion::V2 => format!("/api/session/{session_id}/interrupt"),
                        OpenCodeVersion::V1 => format!("/session/{session_id}/abort"),
                    };
                    let _ = runtime
                        .http
                        .post(format!("{}{}", runtime.base_url, path))
                        .header("Authorization", &runtime.auth_header)
                        .send()
                        .await;
                });
            }
        })
    }

    fn steer_handle(&self) -> Option<SteerHandle> {
        let runtime = self.runtime.clone();
        Some(Arc::new(move |request: SteerRequest| -> SteerFuture {
            let runtime = runtime.clone();
            Box::pin(async move {
                let runtime = match runtime.try_lock() {
                    Ok(slot) => slot.clone(),
                    Err(_) => return SteerOutcome::Unavailable("opencode adapter is busy".into()),
                };
                let Some(runtime) = runtime else {
                    return SteerOutcome::Unavailable("opencode is not running".into());
                };
                if runtime.version != OpenCodeVersion::V2 {
                    return SteerOutcome::Unavailable("steering needs opencode 2 or newer".into());
                }
                let current = match runtime.active_turn.try_lock() {
                    Ok(current) => current.clone(),
                    Err(_) => return SteerOutcome::StaleTurn,
                };
                let Some(current) = current else {
                    return SteerOutcome::StaleTurn;
                };
                if current.thread_id != request.thread_id || current.turn != request.turn {
                    return SteerOutcome::StaleTurn;
                }
                let id = format!("msg_baton_steer_{}", Uuid::new_v4().simple());
                let body = json!({
                    "id": id,
                    "prompt": { "text": request.text },
                    "delivery": "steer"
                });
                let response = runtime
                    .http
                    .post(format!(
                        "{}/api/session/{}/prompt",
                        runtime.base_url, current.native_thread_id
                    ))
                    .header("Authorization", &runtime.auth_header)
                    .timeout(std::time::Duration::from_secs(10))
                    .json(&body)
                    .send()
                    .await;
                match response {
                    Ok(response) if response.status().is_success() => SteerOutcome::Delivered,
                    Ok(response) => SteerOutcome::Unavailable(format!(
                        "opencode rejected the steer ({})",
                        response.status()
                    )),
                    Err(error) => SteerOutcome::Unavailable(error.to_string()),
                }
            })
        }))
    }

    async fn fork_session(&mut self, input: ForkSessionInput) -> Result<Option<String>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("native-fork");
        if input.last_turn_id.is_some() {
            anyhow::bail!("opencode native fork supports whole sessions only; omit --turn");
        }
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        let response = self
            .post(
                &runtime,
                &format!("/session/{}/fork", input.session.native_session_id),
                json!({}),
            )
            .await?;
        let forked = response
            .get("id")
            .or_else(|| response.pointer("/data/id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        match forked {
            Some(id) => Ok(Some(id)),
            None => anyhow::bail!("opencode session fork did not return a session id"),
        }
    }

    async fn revert_session(&mut self, input: RevertSessionInput) -> Result<bool> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("native-revert");
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        if runtime.version != OpenCodeVersion::V2 {
            anyhow::bail!(
                "opencode native rewind requires the session.next API (opencode 2 or newer)"
            );
        }
        let session_id = &input.session.native_session_id;
        // Leave files to Baton checkpoints; native rewind truncates history only.
        let stage = self
            .post(
                &runtime,
                &format!("/api/session/{session_id}/revert/stage"),
                json!({ "messageID": input.before_turn_id, "files": false }),
            )
            .await;
        let stage = match stage {
            Ok(stage) => stage,
            Err(error) => {
                let _ = self
                    .post(
                        &runtime,
                        &format!("/api/session/{session_id}/revert/clear"),
                        json!({}),
                    )
                    .await;
                return Err(error);
            }
        };
        let staged = stage
            .pointer("/data/messageID")
            .or_else(|| stage.get("messageID"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        if staged.is_none() {
            let _ = self
                .post(
                    &runtime,
                    &format!("/api/session/{session_id}/revert/clear"),
                    json!({}),
                )
                .await;
            anyhow::bail!("opencode accepted the revert stage without a message id");
        }
        match self
            .post(
                &runtime,
                &format!("/api/session/{session_id}/revert/commit"),
                json!({}),
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(error) => {
                let _ = self
                    .post(
                        &runtime,
                        &format!("/api/session/{session_id}/revert/clear"),
                        json!({}),
                    )
                    .await;
                Err(error)
            }
        }
    }

    async fn read_rate_limits(
        &mut self,
        auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::RateLimitInfo>> {
        let Some(usage) = self.usage.as_ref() else {
            return Ok(None);
        };
        usage.read(auth_env).await
    }

    async fn list_models(
        &mut self,
        input: ModelListInput,
    ) -> Result<Vec<crate::models::ModelListing>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("model-list");
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        let models = provider_catalog(&runtime, &input.cwd).await;
        if !models.is_empty() {
            return Ok(models);
        }
        if runtime.version != OpenCodeVersion::V2 {
            return Ok(Vec::new());
        }
        let response = runtime
            .http
            .get(format!("{}/api/model", runtime.base_url))
            .header("Authorization", &runtime.auth_header)
            .query(&[("location[directory]", input.cwd.as_str())])
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            anyhow::bail!("opencode /api/model failed ({status}): {text}");
        }
        let frame: Value = serde_json::from_str(&text)?;
        let mut models: Vec<crate::models::ModelListing> = Vec::new();
        if let Some(data) = frame.get("data").and_then(Value::as_array) {
            for model in data {
                let provider = model
                    .get("providerID")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                let id = model
                    .get("id")
                    .or_else(|| model.get("modelID"))
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                if let (Some(provider), Some(id)) = (provider, id) {
                    let slug = format!("{provider}/{id}");
                    if models.iter().any(|known| known.id == slug) {
                        continue;
                    }
                    models.push(crate::models::ModelListing {
                        id: slug,
                        efforts: model_variants(model),
                        default_effort: None,
                    });
                }
            }
        }
        Ok(models)
    }

    async fn warm(&mut self, input: crate::adapters::WarmInput) -> Result<()> {
        let _ = self.ensure_runtime(&input.auth_env).await?;
        Ok(())
    }

    async fn start_turn(
        &mut self,
        input: TurnStartInput,
        session: Option<NativeSessionRef>,
        emit: TurnEventSender,
    ) -> Result<()> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting(&input.thread_id);
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        *runtime.current_emit.lock().await = Some(emit.clone());
        let _ = &self.current_model;
        let catalog = provider_catalog(&runtime, &input.cwd).await;
        let model = resolve_turn_model(&catalog, &input.model, &emit);
        let (model_provider, _) = match parse_model_slug(&model) {
            Ok(value) => value,
            Err(error) => return fail_start_turn(&runtime, error).await,
        };
        let listed = catalog
            .iter()
            .find(|entry| entry.id == model)
            .map(|entry| entry.efforts.as_slice());
        let requested_variant = input
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase)
            .filter(|value| !crate::types::is_effort_clear(value));
        let variant = opencode_variant(requested_variant.as_deref(), listed);
        if let (Some(requested), None) = (requested_variant.as_deref(), variant.as_deref()) {
            let _ = emit.send(TurnEvent::Notice {
                text: format!(
                    "opencode model {model} has no variant {requested}; using its default"
                ),
            });
        }
        let sync_first = runtime
            .sync_providers
            .lock()
            .unwrap()
            .contains(&model_provider);

        let session_id = match session {
            Some(session) => session.native_session_id,
            None => match runtime.version {
                OpenCodeVersion::V2 => {
                    let (provider_id, model_id) = parse_model_slug(&model)?;
                    let body = json!({
                        "location": { "directory": input.cwd },
                        "model": model_ref(&provider_id, &model_id, variant.as_deref())
                    });
                    let created = self.post(&runtime, "/api/session", body).await?;
                    match created
                        .pointer("/data/id")
                        .or_else(|| created.get("id"))
                        .and_then(Value::as_str)
                    {
                        Some(session_id) => session_id.to_string(),
                        None => anyhow::bail!("opencode did not return a session id"),
                    }
                }
                OpenCodeVersion::V1 => {
                    let body = json!({ "permission": [] });
                    let created = self.post(&runtime, "/session", body).await?;
                    match created
                        .pointer("/data/id")
                        .or_else(|| created.get("id"))
                        .and_then(Value::as_str)
                    {
                        Some(session_id) => session_id.to_string(),
                        None => anyhow::bail!("opencode did not return a session id"),
                    }
                }
            },
        };
        *runtime.active_session.lock().await = Some(session_id.clone());
        let _ = emit.send(TurnEvent::ProviderSession {
            native_session_id: session_id.clone(),
            rollout_path: None,
        });
        // A crash between revert/stage and revert/commit would leave a staged
        // revert that the next prompt commits. Baton owns this session, so
        // clear any stale stage before prompting. Bound it so an unresponsive
        // server cannot delay the turn.
        if runtime.version == OpenCodeVersion::V2 {
            let _ = runtime
                .http
                .post(format!(
                    "{}/api/session/{session_id}/revert/clear",
                    runtime.base_url
                ))
                .header("Authorization", &runtime.auth_header)
                .timeout(std::time::Duration::from_secs(5))
                .json(&json!({}))
                .send()
                .await;
        }

        if sync_first {
            // This provider already showed that the event route admits a
            // prompt without running it. The synchronous route is the one
            // that executes, so use it directly and keep the turn fast.
            self.lifecycle.turn_running(&input.thread_id);
            let result = run_sync_turn(
                &runtime,
                &session_id,
                &model,
                &input.prompt,
                variant.as_deref(),
            )
            .await;
            *runtime.active_session.lock().await = None;
            *runtime.current_emit.lock().await = None;
            return match result {
                Ok(turn) => {
                    emit_sync_turn(&emit, &turn);
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: turn.text,
                        usage: turn.usage,
                        native_session_id: Some(session_id),
                        rollout_path: None,
                    });
                    Ok(())
                }
                Err(error) => {
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: error.to_string(),
                    });
                    Err(error)
                }
            };
        }

        let mut native_turn_id = None;
        match runtime.version {
            OpenCodeVersion::V2 => {
                let (provider_id, model_id) = parse_model_slug(&model)?;
                let body =
                    json!({ "model": model_ref(&provider_id, &model_id, variant.as_deref()) });
                let _ = self
                    .post(&runtime, &format!("/api/session/{session_id}/model"), body)
                    .await;
                if let Some(requested) = variant.as_deref() {
                    read_back_variant(&runtime, &session_id, requested, &model, &emit).await;
                }
                // opencode >= 2 wraps the prompt text and accepts file parts.
                let prompt_body = match prompt_body(&input.prompt, std::path::Path::new(&input.cwd))
                {
                    Ok(body) => body,
                    Err(error) => return fail_start_turn(&runtime, error).await,
                };
                let admitted = match self
                    .post(
                        &runtime,
                        &format!("/api/session/{session_id}/prompt"),
                        prompt_body,
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(error) => return fail_start_turn(&runtime, error).await,
                };
                // The admitted input id is the user message id; OpenCode's
                // revert API cuts history at this message.
                if let Some(message_id) = admitted
                    .pointer("/data/id")
                    .or_else(|| admitted.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| id.starts_with("msg_"))
                {
                    let _ = emit.send(TurnEvent::ProviderTurnId {
                        id: message_id.to_string(),
                    });
                    native_turn_id = Some(message_id.to_string());
                }
            }
            OpenCodeVersion::V1 => {
                if !crate::attachments::split_image_markers(&input.prompt)
                    .1
                    .is_empty()
                    || crate::attachments::has_file_markers(&input.prompt)
                {
                    anyhow::bail!("opencode 2 or newer is required for file attachments");
                }
                let (provider_id, model_id) = parse_model_slug(&model)?;
                let mut body = json!({
                    "model": { "providerID": provider_id, "modelID": model_id },
                    "parts": [ { "type": "text", "text": input.prompt } ]
                });
                if let Some(variant) = variant.as_deref() {
                    body["variant"] = json!(variant);
                }
                match self
                    .post(
                        &runtime,
                        &format!("/session/{session_id}/prompt_async"),
                        body,
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(error) => return fail_start_turn(&runtime, error).await,
                }
            }
        }
        *runtime.active_turn.lock().await = Some(ActiveTurn {
            thread_id: input.thread_id.clone(),
            turn: input.turn,
            native_thread_id: session_id.clone(),
            native_turn_id,
        });
        self.lifecycle.turn_running(&input.thread_id);

        let mut receiver = runtime.events.lock().await;
        let mut final_text = String::new();
        let mut sessions = TurnSessions::default();
        let mut usage: Option<TurnUsage> = None;
        let pending_approvals: Vec<tokio::sync::oneshot::Receiver<ApprovalDecision>> = Vec::new();
        // An admitted prompt normally starts a step within a second. If no
        // event arrives inside this grace, the session is read back so a
        // missing model fails with its reason instead of waiting out the
        // two minute idle stop.
        let grace = start_grace_timeout(self.start_grace);
        let start_deadline = tokio::time::Instant::now() + grace;
        let mut started = false;
        let result: Result<()> = loop {
            let wait = if started {
                event_idle_timeout()
            } else {
                event_idle_timeout()
                    .min(start_deadline.saturating_duration_since(tokio::time::Instant::now()))
            };
            let (event_type, mut data) = match wait_for_event(&mut receiver, wait).await {
                EventWait::Event(event) => event,
                EventWait::Closed => break Err(anyhow::anyhow!("opencode event stream closed")),
                EventWait::Idle => {
                    if !started && tokio::time::Instant::now() >= start_deadline {
                        match read_session_outcome(&runtime, &session_id).await {
                            Some(SessionOutcome::Failed(message)) => {
                                break Err(anyhow::anyhow!("{message}"));
                            }
                            Some(SessionOutcome::Completed(text)) => {
                                final_text = text;
                                break Ok(());
                            }
                            Some(SessionOutcome::Running) => {
                                // A step is open, so only the event stream was
                                // quiet. Fall back to the normal idle window.
                                started = true;
                                continue;
                            }
                            Some(SessionOutcome::NotStarted) => {
                                // A v1 server admits a prompt on the event route
                                // without starting its agent loop. The
                                // synchronous message route runs the turn, so
                                // settle from it instead of failing the prompt.
                                match run_sync_turn(
                                    &runtime,
                                    &session_id,
                                    &model,
                                    &input.prompt,
                                    variant.as_deref(),
                                )
                                .await
                                {
                                    Ok(turn) => {
                                        runtime
                                            .sync_providers
                                            .lock()
                                            .unwrap()
                                            .insert(model_provider.clone());
                                        emit_sync_turn(&emit, &turn);
                                        final_text = turn.text;
                                        usage = turn.usage;
                                        break Ok(());
                                    }
                                    Err(error) => {
                                        break Err(anyhow::anyhow!(
                                            "opencode admitted the prompt but started no step within {} seconds; the model may be missing or its provider is not signed in; run /model or sign in with /auth ({error})",
                                            grace.as_secs().max(1)
                                        ));
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                    let path = match runtime.version {
                        OpenCodeVersion::V2 => {
                            format!("/api/session/{session_id}/interrupt")
                        }
                        OpenCodeVersion::V1 => format!("/session/{session_id}/abort"),
                    };
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        runtime
                            .http
                            .post(format!("{}{}", runtime.base_url, path))
                            .header("Authorization", &runtime.auth_header)
                            .send(),
                    )
                    .await;
                    break Err(anyhow::anyhow!(
                        "opencode produced no events for {} seconds; the turn was stopped",
                        event_idle_timeout().as_secs()
                    ));
                }
            };
            if event_type == "permission.asked" {
                let request_id = data
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let session_matches =
                    data.get("sessionID").and_then(Value::as_str) == Some(session_id.as_str());
                if session_matches {
                    let (respond, receiver_approval) = oneshot::channel::<ApprovalDecision>();
                    let summary = data
                        .get("action")
                        .and_then(Value::as_str)
                        .unwrap_or("opencode requests permission")
                        .to_string();
                    let _ = emit.send(TurnEvent::ApprovalRequest {
                        id: format!("opencode:{request_id}"),
                        kind: "permissions".into(),
                        summary,
                        choices: standard_approval_choices(),
                        respond,
                    });
                    let runtime_for_reply = runtime.clone();
                    let session_id_for_reply = session_id.clone();
                    let request_id_for_reply = request_id;
                    tokio::spawn(async move {
                        let decision = receiver_approval.await.ok();
                        let decision_label = match decision {
                            Some(ApprovalDecision::Accept) => "once",
                            Some(ApprovalDecision::AcceptAlways) => "always",
                            _ => "reject",
                        };
                        let path = format!("/api/session/{session_id_for_reply}/permission/{request_id_for_reply}/reply");
                        let body = json!({ "decision": decision_label });
                        let _ = runtime_for_reply
                            .http
                            .post(format!("{}{}", runtime_for_reply.base_url, path))
                            .header("Authorization", &runtime_for_reply.auth_header)
                            .json(&body)
                            .send()
                            .await;
                    });
                    let _ = pending_approvals;
                    continue;
                }
            }
            if event_type == "form.created" {
                let form = data.get("form").cloned().unwrap_or(Value::Null);
                if let Some(form_session) = form_reply_session(&form, &session_id) {
                    let questions = form_question_prompts(&form);
                    let form_id = form
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let runtime_for_reply = runtime.clone();
                    let session_id_for_reply = form_session;
                    if questions.is_empty() {
                        // Nothing here can be answered, and leaving the form
                        // pending would hold the turn open forever.
                        tokio::spawn(async move {
                            let path =
                                format!("/api/session/{session_id_for_reply}/form/{form_id}");
                            let _ = runtime_for_reply
                                .http
                                .delete(format!("{}{}", runtime_for_reply.base_url, path))
                                .header("Authorization", &runtime_for_reply.auth_header)
                                .query(&[("message", "Baton cannot answer this form")])
                                .send()
                                .await;
                        });
                    } else {
                        let (respond, receiver_answers) = oneshot::channel::<Vec<QuestionAnswer>>();
                        let _ = emit.send(TurnEvent::QuestionRequest {
                            id: format!("opencode:{form_id}"),
                            questions,
                            source: None,
                            respond,
                        });
                        tokio::spawn(async move {
                            let answers = receiver_answers.await.unwrap_or_default();
                            let path =
                                format!("/api/session/{session_id_for_reply}/form/{form_id}");
                            let request = if answers.iter().all(|answer| answer.answers.is_empty())
                            {
                                runtime_for_reply
                                    .http
                                    .delete(format!("{}{}", runtime_for_reply.base_url, path))
                                    .header("Authorization", &runtime_for_reply.auth_header)
                                    .query(&[("message", "The user dismissed the question")])
                            } else {
                                runtime_for_reply
                                    .http
                                    .post(format!("{}{}/reply", runtime_for_reply.base_url, path))
                                    .header("Authorization", &runtime_for_reply.auth_header)
                                    .json(&json!({ "answer": form_answer(&form, &answers) }))
                            };
                            let _ = request.send().await;
                        });
                    }
                    continue;
                }
            }
            if matches!(
                event_type.as_str(),
                "session.tool.success" | "session.next.tool.success"
            ) {
                if let Some(call_id) = data.get("callID").and_then(Value::as_str) {
                    let tool = data
                        .get("name")
                        .and_then(Value::as_str)
                        .and_then(|name| {
                            let lower = name.to_ascii_lowercase();
                            (lower.contains("bash") || lower.contains("shell")).then_some(())
                        })
                        .is_some()
                        || data
                            .get("callID")
                            .and_then(Value::as_str)
                            .and_then(|id| sessions.tool_names.get(id))
                            .is_some_and(|name| {
                                let lower = name.to_ascii_lowercase();
                                lower.contains("bash") || lower.contains("shell")
                            });
                    let has_output = data.pointer("/metadata/output").is_some();
                    if tool && !has_output {
                        if let Some(output) = fetch_tool_output(
                            &runtime,
                            &session_id,
                            call_id,
                            event_type.starts_with("session.next."),
                        )
                        .await
                        {
                            if let Some(object) = data.as_object_mut() {
                                let metadata =
                                    object.entry("metadata").or_insert_with(|| json!({}));
                                if let Some(metadata) = metadata.as_object_mut() {
                                    metadata.insert("output".into(), json!(output));
                                }
                            }
                        }
                    }
                }
            }
            if matches!(
                event_type.as_str(),
                "session.next.step.started"
                    | "session.text.delta"
                    | "session.next.text.delta"
                    | "message.part.delta"
                    | "session.next.text.ended"
                    | "session.tool.input.started"
                    | "session.next.tool.input.started"
                    | "session.next.tool.called"
            ) || (event_type == "session.tool.called"
                && data.get("sessionID").and_then(Value::as_str) == Some(session_id.as_str()))
            {
                started = true;
            }
            let mut finished = handle_event(
                &event_type,
                &data,
                &emit,
                &session_id,
                &mut final_text,
                &mut usage,
                &mut sessions,
            );
            if std::env::var("BATON_DEBUG_EVENTS").is_ok() {
                eprintln!(
                    "[opencode] {event_type} finished={finished} data={}",
                    serde_json::to_string(&data).unwrap_or_default()
                );
            }
            if event_type == "session.execution.failed"
                && data.get("sessionID").and_then(Value::as_str) == Some(session_id.as_str())
            {
                finished = true;
            }
            if finished {
                break Ok(());
            }
        };
        settle_children(
            &mut sessions.children,
            &emit,
            "stopped",
            "parent turn settled before the child reported",
        );
        drop(receiver);
        *runtime.active_turn.lock().await = None;
        *runtime.current_emit.lock().await = None;
        *runtime.active_session.lock().await = None;

        match result {
            Ok(()) => {
                let _ = emit.send(TurnEvent::TurnCompleted {
                    final_text,
                    usage,
                    native_session_id: Some(session_id),
                    rollout_path: None,
                });
                Ok(())
            }
            Err(error) => {
                let _ = emit.send(TurnEvent::TurnFailed {
                    error: error.to_string(),
                });
                Err(error)
            }
        }
    }

    async fn dispose(&mut self) -> Result<()> {
        self.lifecycle.disposing();
        let runtime = self.runtime.lock().await.clone();
        if let Some(runtime) = runtime {
            *runtime.active_turn.lock().await = None;
            let mut child = runtime.child.lock().await;
            let pid = child.id();
            if child.start_kill().is_ok() {
                if let Some(pid) = pid {
                    self.recorder.forget(pid);
                }
            }
        }
        self.lifecycle.disposed();
        Ok(())
    }
}

pub async fn wait_for_server_url(child_stdout: tokio::process::ChildStdout) -> Result<String> {
    let mut reader = tokio::io::BufReader::new(child_stdout);
    let mut line = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if std::time::Instant::now() > deadline {
            anyhow::bail!("opencode server did not report a listening url within 30s");
        }
        line.clear();
        let bytes = reader.read_line(&mut line).await?;
        if bytes == 0 {
            anyhow::bail!("opencode server exited before listening");
        }
        let line = super::without_terminal_escape_prefix(&line);
        if let Some(index) = line.find("server listening on ") {
            let url = line[index + "server listening on ".len()..]
                .trim()
                .to_string();
            if url.starts_with("http") {
                return Ok(url);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_silent_event_stream_hits_the_idle_timeout() {
        let (_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let started = std::time::Instant::now();
        let wait = wait_for_event(&mut receiver, std::time::Duration::from_millis(30)).await;
        assert!(matches!(wait, EventWait::Idle));
        assert!(started.elapsed() >= std::time::Duration::from_millis(25));
    }

    #[tokio::test]
    async fn an_event_wins_before_the_idle_timeout() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        sender
            .send(("session.next".into(), Value::Null))
            .expect("send an event");
        let wait = wait_for_event(&mut receiver, std::time::Duration::from_secs(5)).await;
        assert!(matches!(wait, EventWait::Event((kind, _)) if kind == "session.next"));
    }

    #[tokio::test]
    async fn a_closed_stream_is_not_a_timeout() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        drop(sender);
        let wait = wait_for_event(&mut receiver, std::time::Duration::from_secs(5)).await;
        assert!(matches!(wait, EventWait::Closed));
    }

    #[test]
    fn a_synchronous_message_settles_with_text_usage_and_tools() {
        let frame = json!({
            "info": {
                "role": "assistant",
                "finish": "stop",
                "tokens": {"input": 219, "output": 3, "cache": {"read": 7, "write": 1}}
            },
            "parts": [
                {"type": "step-start"},
                {"type": "reasoning", "text": "thinking"},
                {"type": "text", "text": "OC_OK"},
                {"type": "tool", "callID": "call-1", "tool": "bash", "state": {"input": {"command": "echo hello"}}},
                {"type": "step-finish"}
            ]
        });
        match sync_turn_outcome(&frame) {
            SyncTurnOutcome::Completed(turn) => {
                assert_eq!(turn.text, "OC_OK");
                let usage = turn.usage.expect("usage is reported");
                assert_eq!(usage.input_tokens, 219);
                assert_eq!(usage.output_tokens, 3);
                assert_eq!(usage.cache_read_tokens, 7);
                assert_eq!(usage.cache_creation_tokens, 1);
                assert_eq!(turn.tools.len(), 1);
                assert_eq!(turn.tools[0].tool, "bash");
                assert!(turn.tools[0]
                    .detail
                    .as_deref()
                    .unwrap_or("")
                    .contains("echo hello"));
                assert!(turn.tools[0]
                    .input
                    .as_deref()
                    .unwrap_or("")
                    .contains("echo hello"));
            }
            _ => panic!("a message with parts completes"),
        }
    }

    #[test]
    fn a_synchronous_message_error_is_the_turn_error() {
        let frame = json!({
            "info": {"error": {"message": "Provider request failed with HTTP 401"}},
            "parts": []
        });
        match sync_turn_outcome(&frame) {
            SyncTurnOutcome::Failed(message) => assert!(message.contains("401")),
            _ => panic!("an error finishes the turn"),
        }
    }

    #[test]
    fn the_provider_list_is_a_flat_model_catalog_with_variants() {
        let frame = json!({
            "providers": [
                {
                    "id": "anthropic",
                    "models": {
                        "claude-x": {"variants": {"low": {}, "high": {}}},
                        "claude-y": {}
                    }
                },
                {"id": "opencode", "models": {"free": {"variants": [{"id": "none"}, {"id": "high"}]}}},
                {"id": "", "models": {"skipped": {}}},
                {"id": "empty", "models": {}}
            ]
        });
        let models = parse_provider_catalog(&frame);
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["anthropic/claude-x", "anthropic/claude-y", "opencode/free"]
        );
        assert_eq!(models[0].efforts, vec!["low", "high"]);
        assert!(models[1].efforts.is_empty());
        assert_eq!(models[2].efforts, vec!["none", "high"]);
        assert!(parse_provider_catalog(&json!({"providers": "bad"})).is_empty());
    }

    #[test]
    fn opencode_variants_only_survive_when_the_catalog_lists_them() {
        let listed = vec!["low".to_string(), "high".to_string()];
        assert_eq!(
            opencode_variant(Some("high"), Some(&listed)),
            Some("high".to_string())
        );
        assert_eq!(
            opencode_variant(Some(" High "), Some(&listed)),
            Some("high".to_string())
        );
        assert_eq!(opencode_variant(Some("max"), Some(&listed)), None);
        assert_eq!(opencode_variant(Some("high"), Some(&[])), None);
        assert_eq!(
            opencode_variant(Some("high"), None),
            Some("high".to_string())
        );
        assert_eq!(opencode_variant(Some("default"), Some(&listed)), None);
        assert_eq!(opencode_variant(Some("none"), Some(&listed)), None);
        assert_eq!(opencode_variant(None, Some(&listed)), None);
    }

    #[test]
    fn a_model_ref_carries_the_variant_only_when_one_is_set() {
        assert_eq!(
            model_ref("opencode", "free", Some("high")),
            json!({"providerID": "opencode", "id": "free", "variant": "high"})
        );
        assert_eq!(
            model_ref("opencode", "free", None),
            json!({"providerID": "opencode", "id": "free"})
        );
    }

    #[test]
    fn model_variants_drops_invalid_and_duplicate_ids() {
        let entry = json!({"variants": {"high": {}, "": {}, "bad id": {}, "HIGH": {}}});
        assert_eq!(model_variants(&entry), vec!["high".to_string()]);
        assert_eq!(
            model_variants(&json!({"variants": [{"id": "low"}, {"id": ""}, {"id": "low"}]})),
            vec!["low".to_string()]
        );
        assert!(model_variants(&json!({"variants": "bad"})).is_empty());
    }

    #[test]
    fn a_recorded_provider_error_is_the_turn_error() {
        let frame = json!({
            "data": [
                {
                    "type": "assistant",
                    "time": {"created": 1, "completed": 2},
                    "finish": "error",
                    "content": [],
                    "error": {"type": "unknown", "message": "Provider request failed with HTTP 401: invalid x-api-key"}
                },
                {"type": "user", "text": "hi"}
            ]
        });
        assert_eq!(
            session_outcome(&frame),
            SessionOutcome::Failed(
                "Provider request failed with HTTP 401: invalid x-api-key".to_string()
            )
        );
    }

    #[test]
    fn a_finished_answer_is_recovered_from_the_session_rows() {
        let frame = json!({
            "data": [{
                "type": "assistant",
                "time": {"created": 1, "completed": 2},
                "finish": "stop",
                "content": [
                    {"type": "text", "text": "all "},
                    {"type": "tool", "tool": "read"},
                    {"type": "text", "text": "done"}
                ]
            }]
        });
        assert_eq!(
            session_outcome(&frame),
            SessionOutcome::Completed("all done".to_string())
        );
    }

    #[test]
    fn an_open_assistant_message_is_a_running_step() {
        let frame = json!({
            "data": [{"type": "assistant", "time": {"created": 1}, "content": []}]
        });
        assert_eq!(session_outcome(&frame), SessionOutcome::Running);
    }

    #[test]
    fn an_empty_session_never_started() {
        assert_eq!(
            session_outcome(&json!({"data": []})),
            SessionOutcome::NotStarted
        );
        assert_eq!(
            session_outcome(&json!({"data": [{"type": "user", "text": "hi"}]})),
            SessionOutcome::NotStarted
        );
    }

    #[test]
    fn a_finish_error_without_a_message_still_fails() {
        let frame = json!({
            "data": [{"type": "assistant", "time": {"created": 1, "completed": 2}, "finish": "error"}]
        });
        assert_eq!(
            session_outcome(&frame),
            SessionOutcome::Failed("opencode finished the turn with an error".to_string())
        );
    }

    #[test]
    fn prompt_body_turns_image_markers_into_file_attachments() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("shot.png");
        std::fs::write(&image, b"png").unwrap();
        let body = prompt_body(
            &format!(
                "describe this\n{}",
                crate::attachments::image_marker(&image)
            ),
            root.path(),
        )
        .unwrap();
        assert_eq!(body["prompt"]["text"], "describe this");
        assert_eq!(body["prompt"]["files"][0]["mime"], "image/png");
        assert_eq!(body["prompt"]["files"][0]["name"], "shot.png");
        let uri = body["prompt"]["files"][0]["uri"].as_str().unwrap();
        assert!(uri.starts_with("file://"), "{uri}");
        assert!(uri.ends_with("/shot.png"), "{uri}");
        assert!(!body.to_string().contains("[image: "));
    }

    #[test]
    fn prompt_body_turns_file_markers_into_file_attachments() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("notes.txt");
        std::fs::write(&file, b"hello").unwrap();
        let body = prompt_body(
            &format!("read this\n{}", crate::attachments::file_marker(&file)),
            root.path(),
        )
        .unwrap();
        assert_eq!(body["prompt"]["text"], "read this");
        assert_eq!(body["prompt"]["files"][0]["mime"], "text/plain");
        assert_eq!(body["prompt"]["files"][0]["name"], "notes.txt");
        let uri = body["prompt"]["files"][0]["uri"].as_str().unwrap();
        assert!(uri.starts_with("file://"), "{uri}");
        assert!(uri.ends_with("/notes.txt"), "{uri}");
        assert!(!body.to_string().contains("[file: "));
    }

    #[test]
    fn prompt_body_resolves_a_relative_file_against_the_thread_cwd() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("notes.txt"), b"hello").unwrap();
        let body = prompt_body("read\n[file: notes.txt]", root.path()).unwrap();
        assert_eq!(body["prompt"]["text"], "read");
        assert_eq!(body["prompt"]["files"][0]["name"], "notes.txt");
        let uri = body["prompt"]["files"][0]["uri"].as_str().unwrap();
        assert!(uri.ends_with("/notes.txt"), "{uri}");
    }

    #[test]
    fn prompt_body_without_images_has_no_files_list() {
        let body = prompt_body("hello", std::path::Path::new(".")).unwrap();
        assert_eq!(body["prompt"]["text"], "hello");
        assert!(body["prompt"].get("files").is_none());
    }

    #[test]
    fn prompt_body_refuses_a_missing_image() {
        let error = prompt_body(
            &crate::attachments::image_marker(std::path::Path::new("/definitely/missing/shot.png")),
            std::path::Path::new("."),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("cannot read image"), "{error}");
    }

    fn form() -> Value {
        json!({
            "id": "frm_1",
            "sessionID": "ses_test",
            "title": "Questions",
            "fields": [
                {
                    "key": "q0",
                    "title": "Color preference",
                    "description": "Which color do you prefer?",
                    "type": "multiselect",
                    "options": [
                        { "value": "Red", "label": "Red", "description": "Choose the color red" },
                        { "value": "Blue", "label": "Blue" }
                    ],
                    "custom": true
                },
                {
                    "key": "q1",
                    "title": "Ship now?",
                    "type": "boolean"
                },
                {
                    "key": "q2",
                    "type": "string"
                },
                {
                    "key": "q3",
                    "title": "Depends",
                    "type": "string",
                    "when": [{ "key": "q1", "op": "eq", "value": true }]
                },
                {
                    "key": "q4",
                    "type": "external",
                    "url": "https://example.com"
                }
            ]
        })
    }

    #[test]
    fn a_form_belongs_to_its_session_or_the_global_owner() {
        let active = json!({"id": "f", "sessionID": "ses_test"});
        assert_eq!(
            form_reply_session(&active, "ses_test").as_deref(),
            Some("ses_test")
        );
        let global = json!({"id": "f", "sessionID": "global"});
        assert_eq!(
            form_reply_session(&global, "ses_test").as_deref(),
            Some("global")
        );
        let other = json!({"id": "f", "sessionID": "ses_other"});
        assert_eq!(form_reply_session(&other, "ses_test"), None);
        let missing = json!({"id": "f"});
        assert_eq!(form_reply_session(&missing, "ses_test"), None);
    }

    #[test]
    fn form_prompts_skip_what_cannot_be_answered_here() {
        let prompts = form_question_prompts(&form());
        let ids: Vec<&str> = prompts.iter().map(|prompt| prompt.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["q0", "q1", "q2"],
            "a conditional field and an external field are not answerable"
        );
        assert!(
            prompts[0].multi_select,
            "a multiselect field renders checkboxes"
        );
        assert_eq!(prompts[0].header, "Color preference");
        assert_eq!(prompts[0].question, "Which color do you prefer?");
        assert_eq!(prompts[0].options.len(), 2);
        assert!(
            prompts[0].allow_custom,
            "custom true means the field accepts typed text"
        );
        assert_eq!(
            prompts[1]
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Yes", "No"],
            "a boolean field has no options in the schema, so the overlay offers both values"
        );
        assert!(!prompts[1].allow_custom);
        assert!(
            prompts[2].allow_custom,
            "a free-text field with no options accepts typing"
        );
        assert_eq!(
            prompts[2].header, "Question 3",
            "a missing title still names the question"
        );
    }

    #[test]
    fn form_answer_resolves_a_stable_option_id() {
        let answers = vec![
            QuestionAnswer {
                id: "q0".into(),
                answers: vec!["option-1".into()],
            },
            QuestionAnswer {
                id: "q1".into(),
                answers: vec!["option-0".into()],
            },
        ];
        let answer = form_answer(&form(), &answers);
        assert_eq!(answer["q0"], json!(["Blue"]));
        assert_eq!(answer["q1"], "Yes");
    }

    #[test]
    fn form_answer_keeps_arrays_for_multiselect_only() {
        let answers = vec![
            QuestionAnswer {
                id: "q0".into(),
                answers: vec!["Blue".into(), "Red".into()],
            },
            QuestionAnswer {
                id: "q1".into(),
                answers: vec!["Yes".into()],
            },
            QuestionAnswer {
                id: "q2".into(),
                answers: vec!["  ".into()],
            },
            QuestionAnswer {
                id: "missing".into(),
                answers: vec!["dropped".into()],
            },
        ];
        let answer = form_answer(&form(), &answers);
        assert_eq!(answer["q0"], json!(["Blue", "Red"]));
        assert_eq!(
            answer["q1"], "Yes",
            "a single field answers with one string, not an array"
        );
        assert!(
            answer.get("q2").is_none(),
            "a blank answer is not sent: {answer}"
        );
        assert!(
            answer.get("missing").is_none(),
            "a key the form never had is not sent: {answer}"
        );
        assert!(
            answer.get("q3").is_none(),
            "a skipped field is never answered"
        );
    }
    #[test]
    fn sse_lines_survive_a_split_multibyte_character() {
        let frame = "data: {\"type\":\"session.text.delta\",\"data\":{\"delta\":\"你好🪐\"}}\n";
        let bytes = frame.as_bytes();
        let first_non_ascii = bytes.iter().position(|byte| *byte >= 0x80).unwrap();
        let split = first_non_ascii + 1;
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&bytes[..split]);
        assert!(drain_sse_lines(&mut buffer).is_empty());
        buffer.extend_from_slice(&bytes[split..]);
        let lines = drain_sse_lines(&mut buffer);
        assert_eq!(lines.len(), 1);
        let payload = lines[0].trim().strip_prefix("data: ").unwrap();
        let value: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(value["data"]["delta"], "你好🪐");
        assert!(!lines[0].contains('\u{FFFD}'));
    }

    #[test]
    fn sse_lines_hold_a_partial_record_until_its_newline() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(b"data: {\"type\":\"one\"}\ndata: {\"type\":");
        let lines = drain_sse_lines(&mut buffer);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("\"one\""));
        buffer.extend_from_slice(b"\"two\"}\n");
        let lines = drain_sse_lines(&mut buffer);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("\"two\""));
    }
    #[test]
    fn tool_output_comes_from_fetched_metadata() {
        let data = json!({"metadata": {"output": "line one\nline two"}});
        assert_eq!(opencode_tool_output(&data), Some("line one\nline two"));
        assert_eq!(
            opencode_tool_output(&json!({"metadata": {"output": "  \n"}})),
            None
        );
        assert_eq!(opencode_tool_output(&json!({})), None);
    }

    #[test]
    fn shell_output_summary_reads_the_last_line_and_counts_lines() {
        let data = json!({"metadata": {"output": "building\nwarning: x\nDONE\n"}});
        assert_eq!(
            shell_output_summary("bash", &data).as_deref(),
            Some("3 lines | DONE")
        );
        let single = json!({"metadata": {"output": "only line"}});
        assert_eq!(
            shell_output_summary("shell", &single).as_deref(),
            Some("only line")
        );
        assert_eq!(shell_output_summary("edit", &single), None);
        assert_eq!(shell_output_summary("bash", &json!({})), None);
    }

    #[test]
    fn find_tool_output_walks_both_message_wrapper_shapes() {
        let one = json!([{"info": {"id": "msg"}, "parts": [
            {"type": "tool", "callID": "call_1", "state": {"status": "completed", "output": "one"}}
        ]}]);
        assert_eq!(find_tool_output(&one, "call_1").as_deref(), Some("one"));
        let two = json!({"data": [{"callID": "call_2", "state": {"output": "two"}}]});
        assert_eq!(find_tool_output(&two, "call_2").as_deref(), Some("two"));
        assert_eq!(find_tool_output(&two, "missing"), None);
    }

    #[test]
    fn completion_keeps_the_started_detail_and_appends_a_shell_tail() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        let called = json!({
            "sessionID": "ses",
            "callID": "call_1",
            "tool": "bash",
            "input": {"command": "echo hi"}
        });
        handle_event(
            "session.next.tool.called",
            &called,
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let success = json!({
            "sessionID": "ses",
            "callID": "call_1",
            "name": "bash",
            "metadata": {"output": "line one\nSHELL_TAIL\n"}
        });
        handle_event(
            "session.next.tool.success",
            &success,
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let details: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolCompleted { detail, .. } => Some(detail),
                _ => None,
            })
            .collect();
        assert_eq!(details, vec![Some("echo hi | 2 lines | SHELL_TAIL".into())]);
    }

    #[test]
    fn a_called_tool_emits_its_structured_input() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        handle_event(
            "session.next.tool.called",
            &json!({
                "sessionID": "ses",
                "callID": "call_1",
                "tool": "bash",
                "input": {"command": "echo hi", "timeout": 5, "exact": true}
            }),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let inputs: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolInput { input, .. } => Some(input),
                _ => None,
            })
            .collect();
        assert_eq!(inputs.len(), 1, "{inputs:?}");
        let parsed: Value = serde_json::from_str(&inputs[0]).expect("input JSON");
        assert_eq!(parsed["command"], "echo hi");
        assert_eq!(parsed["timeout"], 5);
        assert_eq!(parsed["exact"], true);
    }

    #[test]
    fn a_read_completion_keeps_the_started_path() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        let called = json!({
            "sessionID": "ses",
            "callID": "call_1",
            "tool": "read",
            "input": {"filePath": "src/a.rs"}
        });
        handle_event(
            "session.next.tool.called",
            &called,
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        handle_event(
            "session.next.tool.success",
            &json!({"sessionID": "ses", "callID": "call_1", "name": "read"}),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let details: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolCompleted { detail, .. } => Some(detail),
                _ => None,
            })
            .collect();
        assert_eq!(details, vec![Some("src/a.rs".into())]);
    }

    #[test]
    fn a_carriage_return_frame_collapses_to_its_last_state() {
        assert_eq!(last_carriage_return_frame("10%\r50%\r100%"), "100%");
        assert_eq!(last_carriage_return_frame("done\r"), "done");
        assert_eq!(last_carriage_return_frame("plain"), "plain");
        assert_eq!(last_carriage_return_frame("\rok"), "ok");
    }

    #[test]
    fn edit_summary_reads_file_patches_and_line_counts() {
        let files = json!([
            {"filePath": "src/a.rs", "patch": "@@ -1 +1 @@\n-old\n+new\n", "additions": 1, "deletions": 1},
            {"file": "src/b.rs", "patch": "@@ -0,0 +1 @@\n+x\n", "additions": 1, "deletions": 0}
        ]);
        let data = json!({"metadata": {"files": files.clone()}});
        assert_eq!(
            edit_summary("edit", None, &data, true).as_deref(),
            Some("2 files +2 -1")
        );
        let next = json!({"provider": {"metadata": {"files": files}}});
        assert_eq!(
            edit_summary("edit", None, &next, true).as_deref(),
            Some("2 files +2 -1")
        );
    }

    #[test]
    fn an_edit_result_reports_its_unified_patch() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        let success = json!({
            "sessionID": "ses",
            "callID": "call_1",
            "name": "edit",
            "metadata": {"files": [
                {"filePath": "src/a.rs", "patch": "@@ -1 +1 @@\n-old\n+new"},
                {"filePath": "src/b.rs", "patch": "@@ -0,0 +1 @@\n+x\n"}
            ]}
        });
        handle_event(
            "session.tool.success",
            &success,
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let patches: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::DiffPatch { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            patches,
            vec![concat!(
                "diff --git a/src/a.rs b/src/a.rs\n",
                "--- a/src/a.rs\n",
                "+++ b/src/a.rs\n",
                "@@ -1 +1 @@\n",
                "-old\n",
                "+new\n",
                "diff --git a/src/b.rs b/src/b.rs\n",
                "--- a/src/b.rs\n",
                "+++ b/src/b.rs\n",
                "@@ -0,0 +1 @@\n",
                "+x\n",
            )
            .to_string()]
        );
    }

    #[test]
    fn a_patch_with_a_real_git_header_is_not_given_a_second_one() {
        let data = json!({"metadata": {"files": [{
            "filePath": "src/a.rs",
            "status": "added",
            "patch": "Index: src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -0,0 +1 @@\n+x\n"
        }]}});
        let (text, fallback) = patch_text("edit", None, &data).unwrap();
        assert!(!fallback, "metadata.files patches stay primary");
        assert_eq!(text.matches("diff --git ").count(), 1, "{text}");
        assert_eq!(text.matches("+++ ").count(), 1, "{text}");
        assert!(
            text.starts_with("diff --git a/src/a.rs b/src/a.rs\n"),
            "{text}"
        );
        assert!(text.contains("new file mode 100644\n"), "{text}");
    }

    #[test]
    fn a_move_patch_names_both_paths() {
        let data = json!({"metadata": {"files": [{
            "filePath": "src/old.rs",
            "movePath": "src/new.rs",
            "patch": "@@ -1 +1 @@\n-a\n+b\n"
        }]}});
        let (text, fallback) = patch_text("apply_patch", None, &data).unwrap();
        assert!(!fallback);
        assert!(
            text.starts_with("diff --git a/src/new.rs b/src/new.rs\n"),
            "{text}"
        );
        assert!(
            text.contains("rename from src/old.rs\nrename to src/new.rs\n"),
            "{text}"
        );
    }

    #[test]
    fn edit_summary_names_one_file_and_uses_a_move_target() {
        let data = json!({"metadata": {"files": [
            {"filePath": "src/old.rs", "movePath": "src/new.rs", "patch": "@@", "additions": 3, "deletions": 2}
        ]}});
        assert_eq!(
            edit_summary("apply_patch", None, &data, true).as_deref(),
            Some("src/new.rs +3 -2")
        );
    }

    #[test]
    fn edit_summary_names_a_single_file_operation() {
        let summary = |key: &str, operation: &str, additions: i64, deletions: i64| {
            let mut file = json!({
                "filePath": "src/a.rs",
                "patch": "@@ -1 +1 @@\n-old\n+new\n",
                "additions": additions,
                "deletions": deletions,
            });
            file[key] = json!(operation);
            edit_summary("edit", None, &json!({"metadata": {"files": [file]}}), true)
        };
        assert_eq!(
            summary("status", "added", 1, 0).as_deref(),
            Some("created src/a.rs +1 -0")
        );
        assert_eq!(
            summary("status", "modified", 1, 1).as_deref(),
            Some("updated src/a.rs +1 -1")
        );
        assert_eq!(
            summary("type", "add", 1, 0).as_deref(),
            Some("created src/a.rs +1 -0")
        );
        assert_eq!(
            summary("type", "update", 1, 1).as_deref(),
            Some("updated src/a.rs +1 -1")
        );
        assert_eq!(
            summary("type", "deleted", 0, 4).as_deref(),
            Some("deleted src/a.rs +0 -4")
        );
        assert_eq!(
            summary("status", "renamed", 1, 1).as_deref(),
            Some("src/a.rs +1 -1")
        );
    }

    #[test]
    fn edit_summary_keeps_the_aggregate_form_for_several_files() {
        let data = json!({"metadata": {"files": [
            {"filePath": "src/a.rs", "patch": "@@", "additions": 1, "deletions": 1, "status": "added"},
            {"filePath": "src/b.rs", "patch": "@@", "additions": 1, "deletions": 0, "status": "modified"}
        ]}});
        assert_eq!(
            edit_summary("edit", None, &data, true).as_deref(),
            Some("2 files +2 -1")
        );
    }

    #[test]
    fn edit_summary_names_statusless_write_and_edit_results() {
        let write = |exists: bool| {
            edit_summary(
                "write",
                Some(&json!({"filePath": "src/a.rs", "content": "new\n"})),
                &json!({"provider": {"metadata": {"filepath": "/repo/src/a.rs", "exists": exists}}}),
                true,
            )
        };
        assert_eq!(write(false).as_deref(), Some("created src/a.rs"));
        assert_eq!(write(true).as_deref(), Some("updated src/a.rs"));

        let edit = json!({"filePath": "src/b.rs", "oldString": "old\n", "newString": "new\n"});
        assert_eq!(
            edit_summary("edit", Some(&edit), &json!({}), true).as_deref(),
            Some("updated src/b.rs")
        );
        assert_eq!(
            edit_summary(
                "edit",
                Some(&json!({"filePath": "src/b.rs", "oldString": ""})),
                &json!({}),
                true,
            ),
            None
        );
        assert_eq!(
            edit_summary(
                "write",
                None,
                &json!({"metadata": {"filepath": "src/c.rs", "exists": false}}),
                true,
            )
            .as_deref(),
            Some("created src/c.rs")
        );
    }

    #[test]
    fn edit_summary_reads_provider_filediff_patch_and_counts() {
        let data = json!({"provider": {"metadata": {
            "diagnostics": {},
            "diff": "@@ -1 +1 @@\n-old\n+new\n",
            "filediff": {
                "file": "src/a.rs",
                "patch": "@@ -1 +1 @@\n-old\n+new\n",
                "additions": 1,
                "deletions": 1,
            }
        }}});
        let input = json!({"filePath": "src/a.rs", "oldString": "old", "newString": "new"});
        assert_eq!(
            edit_summary("edit", Some(&input), &data, true).as_deref(),
            Some("updated src/a.rs +1 -1")
        );
        let (text, fallback) = patch_text("edit", Some(&input), &data).unwrap();
        assert!(fallback, "a provider filediff is a fallback patch");
        assert_eq!(
            text,
            concat!(
                "diff --git a/src/a.rs b/src/a.rs\n",
                "--- a/src/a.rs\n",
                "+++ b/src/a.rs\n",
                "@@ -1 +1 @@\n",
                "-old\n",
                "+new\n",
            )
        );
    }

    #[test]
    fn file_metadata_wins_over_an_unrelated_top_level_metadata_object() {
        let data = json!({
            "metadata": {"output": "no changes"},
            "provider": {"metadata": {"filepath": "src/a.rs", "exists": false}}
        });
        assert_eq!(
            edit_summary("write", Some(&json!({"filePath": "src/a.rs"})), &data, true).as_deref(),
            Some("created src/a.rs")
        );
        let top = json!({
            "metadata": {"files": [{"filePath": "src/a.rs", "patch": "@@", "additions": 1, "deletions": 0, "status": "modified"}]},
            "provider": {"metadata": {"filepath": "src/b.rs", "exists": true}}
        });
        assert_eq!(
            edit_summary("write", Some(&json!({"filePath": "src/a.rs"})), &top, true).as_deref(),
            Some("updated src/a.rs +1 -0")
        );
    }

    #[test]
    fn a_statusless_result_uses_the_files_entry_path_when_no_input_path_exists() {
        let data = json!({"metadata": {"files": [{"filePath": "src/a.rs"}], "exists": true}});
        assert_eq!(
            edit_summary("edit", Some(&json!({"oldString": "old"})), &data, true).as_deref(),
            Some("updated src/a.rs")
        );
    }

    #[test]
    fn a_called_write_does_not_retain_its_content() {
        let input =
            json!({"filePath": "src/a.rs", "content": "very large body", "oldString": null});
        assert_eq!(
            stored_tool_input(&input),
            Some(json!({"filePath": "src/a.rs"}))
        );
        assert_eq!(stored_tool_input(&json!({"content": "only content"})), None);
    }

    #[test]
    fn a_patchless_files_result_uses_the_called_edit_input() {
        let data = json!({"metadata": {"files": [{"filePath": "src/a.rs"}]}});
        let input = json!({"filePath": "src/a.rs", "oldString": "old"});
        assert_eq!(
            edit_summary("edit", Some(&input), &data, true).as_deref(),
            Some("updated src/a.rs")
        );
    }

    #[test]
    fn a_called_write_completion_uses_provider_metadata() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        handle_event(
            "session.next.tool.called",
            &json!({
                "sessionID": "ses",
                "callID": "call_1",
                "tool": "write",
                "input": {"filePath": "src/new.rs", "content": "hi\n"}
            }),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        handle_event(
            "session.next.tool.success",
            &json!({
                "sessionID": "ses",
                "callID": "call_1",
                "provider": {
                    "executed": true,
                    "metadata": {"filepath": "/repo/src/new.rs", "exists": false}
                }
            }),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let details: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolCompleted { detail, .. } => Some(detail),
                _ => None,
            })
            .collect();
        assert_eq!(details, vec![Some("created src/new.rs".into())]);
    }

    #[test]
    fn a_legacy_tool_called_frame_stores_input_for_a_statusless_edit() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        handle_event(
            "session.tool.called",
            &json!({
                "sessionID": "ses",
                "callID": "call_2",
                "name": "edit",
                "input": {"filePath": "src/b.rs", "oldString": "old"}
            }),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let started: Vec<_> = receiver.try_iter().collect();
        assert!(
            !started
                .iter()
                .any(|event| matches!(event, TurnEvent::ToolInput { .. })),
            "a legacy call does not publish its raw arguments: {started:?}"
        );
        handle_event(
            "session.tool.success",
            &json!({
                "sessionID": "ses",
                "callID": "call_2",
                "name": "edit",
                "metadata": {"files": [{"filePath": "src/b.rs"}]}
            }),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let details: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolCompleted { detail, .. } => Some(detail),
                _ => None,
            })
            .collect();
        assert_eq!(details, vec![Some("updated src/b.rs".into())]);
        assert!(
            sessions.tool_inputs.is_empty(),
            "the cache releases the input"
        );
    }

    #[test]
    fn a_failed_edit_does_not_claim_an_update_from_its_input() {
        let input = json!({"filePath": "src/a.rs", "oldString": "old"});
        assert_eq!(edit_summary("edit", Some(&input), &json!({}), false), None);
        assert_eq!(
            edit_summary(
                "edit",
                Some(&input),
                &json!({"metadata": {"files": [{
                    "filePath": "src/a.rs",
                    "patch": "@@",
                    "additions": 1,
                    "deletions": 0,
                    "status": "modified"
                }]}}),
                false,
            )
            .as_deref(),
            Some("updated src/a.rs +1 -0")
        );
        assert_eq!(
            edit_summary(
                "write",
                None,
                &json!({"metadata": {"filepath": "src/a.rs", "exists": false}}),
                false,
            )
            .as_deref(),
            Some("created src/a.rs")
        );
    }

    #[test]
    fn a_failed_edit_completion_keeps_the_path_and_releases_input() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut sessions = TurnSessions::default();
        let mut final_text = String::new();
        let mut usage = None;
        handle_event(
            "session.next.tool.called",
            &json!({
                "sessionID": "ses",
                "callID": "call_3",
                "tool": "edit",
                "input": {"filePath": "src/a.rs", "oldString": "old", "newString": "new"}
            }),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        handle_event(
            "session.next.tool.failed",
            &json!({"sessionID": "ses", "callID": "call_3"}),
            &sender,
            "ses",
            &mut final_text,
            &mut usage,
            &mut sessions,
        );
        let completed: Vec<_> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::ToolCompleted {
                    detail, exit_code, ..
                } => Some((detail, exit_code)),
                _ => None,
            })
            .collect();
        assert_eq!(
            completed,
            vec![(Some("src/a.rs".into()), Some(1))],
            "a failed edit keeps the path without claiming an update"
        );
        assert!(
            sessions.tool_inputs.is_empty(),
            "the cache releases the input"
        );
    }

    #[test]
    fn a_bash_row_drops_a_leading_cd_and_assignments() {
        assert_eq!(
            summarize_tool_input(&json!({
                "input": { "command": "cd /repo && FOO=1 cargo test" }
            }))
            .as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            summarize_tool_input(&json!({
                "input": { "filePath": "src/a.rs", "command": "cargo test" }
            }))
            .as_deref(),
            Some("cargo test")
        );
    }

    #[test]
    fn edit_summary_ignores_other_tools_and_files_without_patches() {
        assert_eq!(
            edit_summary("bash", None, &json!({"metadata": {"files": []}}), true),
            None
        );
        assert_eq!(
            edit_summary(
                "edit",
                None,
                &json!({"metadata": {"files": [{"filePath": "src/a.rs"}]}}),
                true,
            ),
            None
        );
        assert_eq!(edit_summary("edit", None, &json!({}), true), None);
        assert_eq!(
            edit_summary(
                "write",
                None,
                &json!({"metadata": {"filepath": "src/a.rs"}}),
                true,
            ),
            None
        );
    }

    fn at(value: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(value)
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    #[test]
    fn a_usage_limit_body_names_the_reset_wait() {
        let now = at("2026-10-27T15:22:00Z");
        let body = r#"{"error":{"type":"usage_limit_reached","resets_at":1793114741,"resets_in_seconds":222}}"#;
        let note = usage_limit_reset_note(body, now).expect("a reset note");
        assert!(note.contains("usage limit resets"), "{note}");
        assert!(note.contains("in 3m"), "{note}");
    }

    #[test]
    fn a_usage_limit_body_without_a_future_reset_adds_no_note() {
        let now = at("2026-10-27T15:22:00Z");
        assert!(
            usage_limit_reset_note(r#"{"error":{"type":"usage_limit_reached"}}"#, now).is_none()
        );
        assert!(usage_limit_reset_note(
            r#"{"error":{"resets_at":1793114741}}"#,
            at("2026-10-28T00:00:00Z")
        )
        .is_none());
        assert!(usage_limit_reset_note("not json", now).is_none());
        assert!(usage_limit_reset_note(r#"{"error":{"resets_at":"soon"}}"#, now).is_none());
    }
}
