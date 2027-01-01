use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{oneshot, Mutex as AsyncMutex};

use crate::adapters::{
    child_halves, child_halves_with_cleanup, emit_tool_started, standard_approval_choices,
    tool_input_json, ActiveTurn, AdapterLifecycle, AdapterTurnGuard, BackgroundTask,
    BackgroundTaskKind, BatonAdapter, CompactSessionInput, LineReader, LineWriter, SteerFuture,
    SteerHandle, SteerOutcome, SteerRequest, TransportHalves, TurnEvent, TurnEventSender,
    TurnStartInput,
};
use crate::process::{self, ProcessRecorder};
use crate::types::{
    ApprovalDecision, NativeSessionRef, PermissionMode, ProviderId, QuestionAnswer, QuestionOption,
    QuestionPrompt, TurnUsage,
};

pub type ClaudeSpawner = Arc<
    dyn Fn(&TurnStartInput, Option<&NativeSessionRef>) -> Result<TransportHalves> + Send + Sync,
>;

type SharedWriter = Arc<AsyncMutex<Option<Box<dyn LineWriter>>>>;

/// How long a completed turn waits after `result` for Claude's predicted
/// next prompt. The harness writes it right after the result while stdin is
/// still open; a slow or unsupported model must not hold the turn open.
#[cfg(not(test))]
const PROMPT_SUGGESTION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(test)]
const PROMPT_SUGGESTION_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Debug, Clone)]
struct ClaudeActiveTool {
    tool: String,
    backgrounded: bool,
    /// The assistant message that announced this call, for a top-level call.
    /// A steer must not background a call that later calls in the same batch
    /// wait on, because Claude starts the later call as soon as this one moves.
    batch: Option<String>,
    /// Arrival order across the whole adapter, so two calls in one batch can be
    /// compared without relying on HashMap order.
    seq: u64,
}

fn has_later_tool_in_batch(
    entries: &HashMap<String, ClaudeActiveTool>,
    tool_use_id: &str,
    tool: &ClaudeActiveTool,
) -> bool {
    let Some(batch) = tool.batch.as_deref() else {
        return false;
    };
    entries.iter().any(|(other_id, other)| {
        other_id != tool_use_id && other.batch.as_deref() == Some(batch) && other.seq > tool.seq
    })
}

fn tool_can_move_to_background(tool: &str) -> bool {
    matches!(tool, "Bash" | "PowerShell" | "Task" | "Agent")
}

#[derive(Debug, Default)]
struct ClaudeBackgroundState {
    roster: HashMap<String, (BackgroundTaskKind, Option<String>)>,
    awaited: HashSet<String>,
    user_action: HashSet<String>,
    /// Claude orders a task's `run_id` values by when the runs opened, so a
    /// frame with an older id is a late notice for a previous run.
    newest_run: HashMap<String, String>,
}

impl ClaudeBackgroundState {
    fn snapshot(&self) -> Vec<BackgroundTask> {
        let mut tasks = self
            .roster
            .iter()
            .map(|(id, (kind, description))| BackgroundTask {
                id: id.clone(),
                kind: *kind,
                description: description.clone(),
                awaited: self.awaited.contains(id),
                needs_user_action: self.user_action.contains(id),
                outcome: None,
            })
            .collect::<Vec<_>>();
        tasks.sort_by(|left, right| left.id.cmp(&right.id));
        tasks
    }

    fn retain_ids(&mut self, ids: &HashSet<String>) {
        self.roster.retain(|id, _| ids.contains(id));
        self.awaited.retain(|id| ids.contains(id));
        self.user_action.retain(|id| ids.contains(id));
        self.newest_run.retain(|id, _| ids.contains(id));
    }

    fn remove(&mut self, id: &str) -> bool {
        let removed = self.roster.remove(id).is_some();
        self.awaited.remove(id);
        self.user_action.remove(id);
        self.newest_run.remove(id);
        removed
    }
}

fn is_background_wait_tool(tool: &str) -> bool {
    tool == "t3_background_wait"
        || tool.ends_with("__t3_background_wait")
        || tool == "baton_background_wait"
        || tool.ends_with("__baton_background_wait")
}

pub struct ClaudeAdapter {
    interrupt: Arc<Mutex<Option<tokio::sync::watch::Sender<bool>>>>,
    writer: SharedWriter,
    /// The live baton turn published as one value so a steer cannot land in
    /// a newer turn that happens to share the same process.
    active_turn: Arc<AsyncMutex<Option<ActiveTurn>>>,
    spawner: ClaudeSpawner,
    lifecycle: AdapterLifecycle,
    background: HashMap<String, ClaudeBackgroundState>,
    /// Tool calls still running in each thread. A steer uses these ids to ask
    /// Claude to move foreground work to the background so it can read the
    /// steer without waiting for the tool result.
    active_tools: Arc<AsyncMutex<HashMap<String, HashMap<String, ClaudeActiveTool>>>>,
    /// Control-request replies keyed by request id. The stream loop resolves
    /// these when Claude answers a background-task request.
    background_requests: Arc<AsyncMutex<HashMap<String, oneshot::Sender<bool>>>>,
    /// Tool ids with a background move already in flight, shared across steers.
    background_moves: Arc<Mutex<HashSet<String>>>,
    /// Arrival order for active tool calls, compared inside one batch.
    next_tool_seq: Arc<std::sync::atomic::AtomicU64>,
    /// The cwd of each thread, so a Write can tell a new file from an
    /// overwrite before Claude runs the tool.
    cwds: Arc<AsyncMutex<HashMap<String, PathBuf>>>,
    usage: crate::claude_usage::ClaudeUsageProbe,
    /// Claude processes kept open after a turn that loaded a skill's session
    /// hooks, keyed by thread. Claude keeps those hooks until the process
    /// exits, so a later turn in the same thread writes into the same process.
    pinned: HashMap<String, PinnedClaudeProcess>,
    /// Whether the live process loaded a skill's session hooks. The steer
    /// handle and the stream loop share it with the turn that ends it.
    session_hooks: Arc<AtomicBool>,
}

/// A Claude process this adapter keeps between turns because it holds a skill's
/// session hooks, with the configuration it was launched for.
struct PinnedClaudeProcess {
    cwd: PathBuf,
    model: String,
    effort: Option<String>,
    permission_mode: PermissionMode,
    prompt_suggestions: bool,
    auth_env: Vec<(String, String)>,
    session_id: String,
    reader: Box<dyn LineReader>,
    writer: Box<dyn LineWriter>,
}

impl PinnedClaudeProcess {
    /// A kept process serves only the same conversation with the same launch
    /// configuration: a different model, effort, mode, folder, or session
    /// needs a fresh `claude`, as Claude drops its hooks on a new process.
    fn matches(
        &self,
        input: &TurnStartInput,
        cwd: &Path,
        session: Option<&NativeSessionRef>,
    ) -> bool {
        self.cwd == cwd
            && self.model == input.model
            && self.effort == input.effort
            && self.permission_mode == input.permission_mode
            && self.prompt_suggestions == input.prompt_suggestions
            && self.auth_env == input.auth_env
            && session.is_some_and(|session| session.native_session_id == self.session_id)
    }
}

/// The `/name` a Claude user message opens with. `rewrite_claude_prompt` moves
/// the last skill mention to the front as `/name`, and Claude runs a command
/// only when it starts the message.
fn claude_prompt_command(prompt: &str) -> Option<&str> {
    let rest = prompt.strip_prefix('/')?;
    let name = rest.split_whitespace().next()?;
    (!name.is_empty()).then_some(name)
}

/// Whether a Claude skill in `cwd` adds its frontmatter hooks to the process.
fn claude_skill_adds_session_hooks(cwd: &Path, name: &str) -> bool {
    let name = name.strip_prefix('/').unwrap_or(name);
    crate::sync::scan_skills_in(cwd)
        .into_iter()
        .any(|skill| skill.source == "claude" && skill.name == name && skill.adds_session_hooks)
}

/// One Claude tool call between its `tool_use` and `tool_result` frames.
struct ClaudeToolCall {
    tool: String,
    detail: Option<String>,
    subagent: Option<String>,
    /// The skill a top-level `Skill` call asked for, so a successful call can
    /// keep the process when that skill adds session hooks.
    skill: Option<String>,
}

async fn write_value(writer: &SharedWriter, value: &Value) -> Result<()> {
    let mut guard = writer.lock().await;
    let writer = guard
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("claude input stream is closed"))?;
    writer.write_line(&serde_json::to_string(value)?).await
}

async fn request_background_task(
    writer: &SharedWriter,
    pending: &Arc<AsyncMutex<HashMap<String, oneshot::Sender<bool>>>>,
    tool_use_id: &str,
) -> bool {
    let request_id = uuid::Uuid::new_v4().to_string();
    let (sender, receiver) = oneshot::channel();
    pending.lock().await.insert(request_id.clone(), sender);
    let request = json!({
        "type": "control_request",
        "request_id": request_id,
        "request": {
            "subtype": "background_tasks",
            "tool_use_id": tool_use_id,
        }
    });
    if write_value(writer, &request).await.is_err() {
        pending.lock().await.remove(&request_id);
        return false;
    }
    match tokio::time::timeout(std::time::Duration::from_secs(2), receiver).await {
        Ok(Ok(backgrounded)) => backgrounded,
        _ => {
            pending.lock().await.remove(&request_id);
            false
        }
    }
}

/// Ask Claude to move the foreground tools to the background after a steer is
/// written. The steer is already queued, so this work stays off the caller's
/// path; a false reply can mean the CLI has not registered the task yet.
fn schedule_steer_background_moves(
    thread_id: String,
    writer: SharedWriter,
    active_tools: Arc<AsyncMutex<HashMap<String, HashMap<String, ClaudeActiveTool>>>>,
    background_requests: Arc<AsyncMutex<HashMap<String, oneshot::Sender<bool>>>>,
    background_moves: Arc<Mutex<HashSet<String>>>,
) {
    tokio::spawn(async move {
        let candidates = {
            let tools = active_tools.lock().await;
            tools
                .get(&thread_id)
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|(id, tool)| {
                            tool_can_move_to_background(&tool.tool)
                                && !tool.backgrounded
                                && !has_later_tool_in_batch(entries, id, tool)
                        })
                        .map(|(id, _)| id.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        for tool_use_id in candidates {
            let key = format!("{thread_id}:{tool_use_id}");
            if !background_moves.lock().unwrap().insert(key.clone()) {
                continue;
            }
            loop {
                let still_foreground = {
                    let tools = active_tools.lock().await;
                    tools.get(&thread_id).is_some_and(|entries| {
                        entries.get(&tool_use_id).is_some_and(|tool| {
                            !tool.backgrounded
                                && !has_later_tool_in_batch(entries, &tool_use_id, tool)
                        })
                    })
                };
                if !still_foreground {
                    break;
                }
                if request_background_task(&writer, &background_requests, &tool_use_id).await {
                    let mut tools = active_tools.lock().await;
                    if let Some(tool) = tools
                        .get_mut(&thread_id)
                        .and_then(|entries| entries.get_mut(&tool_use_id))
                    {
                        tool.backgrounded = true;
                    }
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            background_moves.lock().unwrap().remove(&key);
        }
    });
}

impl ClaudeAdapter {
    pub fn new(spawner: ClaudeSpawner) -> ClaudeAdapter {
        ClaudeAdapter {
            interrupt: Arc::new(Mutex::new(None)),
            writer: Arc::new(AsyncMutex::new(None)),
            active_turn: Arc::new(AsyncMutex::new(None)),
            spawner,
            lifecycle: AdapterLifecycle::new(),
            background: HashMap::new(),
            active_tools: Arc::new(AsyncMutex::new(HashMap::new())),
            background_requests: Arc::new(AsyncMutex::new(HashMap::new())),
            background_moves: Arc::new(Mutex::new(HashSet::new())),
            next_tool_seq: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            cwds: Arc::new(AsyncMutex::new(HashMap::new())),
            usage: crate::claude_usage::ClaudeUsageProbe::from_env(),
            pinned: HashMap::new(),
            session_hooks: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Takes the thread's kept process when it serves this turn, closing it
    /// otherwise. A process pinned for another thread stays untouched.
    async fn take_pinned(
        &mut self,
        input: &TurnStartInput,
        cwd: &Path,
        session: Option<&NativeSessionRef>,
    ) -> Option<TransportHalves> {
        let pinned = self.pinned.remove(&input.thread_id)?;
        if pinned.matches(input, cwd, session) {
            return Some((pinned.reader, pinned.writer));
        }
        let mut writer = pinned.writer;
        let _ = writer.shutdown().await;
        None
    }

    fn background_snapshot(&self, thread_id: &str) -> Vec<BackgroundTask> {
        self.background
            .get(thread_id)
            .map(ClaudeBackgroundState::snapshot)
            .unwrap_or_default()
    }

    fn emit_background_tasks(&self, thread_id: &str, emit: &TurnEventSender) {
        let _ = emit.send(TurnEvent::BackgroundTasks {
            tasks: self.background_snapshot(thread_id),
        });
    }

    fn apply_background_frame(&mut self, thread_id: &str, message: &Value) -> bool {
        let subtype = message.get("subtype").and_then(Value::as_str).unwrap_or("");
        let state = self.background.entry(thread_id.to_string()).or_default();
        if matches!(subtype, "task_started" | "task_notification") {
            if let (Some(task_id), Some(run_id)) = (
                message.get("task_id").and_then(Value::as_str),
                message.get("run_id").and_then(Value::as_str),
            ) {
                if let Some(newest) = state.newest_run.get(task_id) {
                    if run_id < newest.as_str() {
                        return false;
                    }
                }
                state
                    .newest_run
                    .insert(task_id.to_string(), run_id.to_string());
            }
        }
        let before = state.snapshot();
        match subtype {
            "background_tasks_changed" => {
                let Some(entries) = message.get("tasks").and_then(Value::as_array) else {
                    return false;
                };
                let mut listed = HashSet::new();
                let mut roster = HashMap::new();
                for entry in entries {
                    let Some(id) = entry.get("task_id").and_then(Value::as_str) else {
                        continue;
                    };
                    if id.is_empty()
                        || entry.get("task_type").and_then(Value::as_str) != Some("local_bash")
                    {
                        continue;
                    }
                    let description = entry
                        .get("description")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    listed.insert(id.to_string());
                    roster.insert(id.to_string(), (BackgroundTaskKind::Command, description));
                }
                state.retain_ids(&listed);
                for (id, task) in roster {
                    state.roster.insert(id, task);
                }
            }
            "task_started" => {
                if message.get("task_type").and_then(Value::as_str) != Some("local_bash")
                    || message.get("is_backgrounded").and_then(Value::as_bool) == Some(false)
                {
                    return false;
                }
                let Some(id) = message.get("task_id").and_then(Value::as_str) else {
                    return false;
                };
                if id.is_empty() {
                    return false;
                }
                let description = message
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                state
                    .roster
                    .insert(id.to_string(), (BackgroundTaskKind::Command, description));
            }
            "task_notification" => {
                let Some(id) = message.get("task_id").and_then(Value::as_str) else {
                    return false;
                };
                if !state.remove(id) {
                    return false;
                }
            }
            _ => return false,
        }
        state.snapshot() != before
    }

    fn apply_background_wait(&mut self, thread_id: &str, tool: &str, input: &Value) -> bool {
        if !is_background_wait_tool(tool) {
            return false;
        }
        let ids = input
            .get("taskIds")
            .or_else(|| input.get("task_ids"))
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .or_else(|| {
                input
                    .get("taskId")
                    .or_else(|| input.get("task_id"))
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(|value| vec![value.to_string()])
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return false;
        }
        let awaited = input
            .get("awaited")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let needs_user_action = input
            .get("needsUserAction")
            .or_else(|| input.get("needs_user_action"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = self.background.entry(thread_id.to_string()).or_default();
        let before = state.snapshot();
        for id in ids {
            if !state.roster.contains_key(&id) {
                continue;
            }
            if awaited {
                state.awaited.insert(id.clone());
                if needs_user_action {
                    state.user_action.insert(id);
                } else {
                    state.user_action.remove(&id);
                }
            } else {
                state.awaited.remove(&id);
                state.user_action.remove(&id);
            }
        }
        state.snapshot() != before
    }

    pub fn real_spawner() -> ClaudeSpawner {
        Arc::new(Self::spawn_halves)
    }

    pub fn real_spawner_with_recorder(recorder: ProcessRecorder) -> ClaudeSpawner {
        Arc::new(move |input, session| Self::spawn_halves_tracked(input, session, &recorder))
    }

    pub const CONVERSATION_NOT_FOUND: &'static str = "No conversation found with session ID:";
    fn user_message(prompt: &str, cwd: &Path) -> Result<Value> {
        let (text, images) = crate::attachments::split_image_markers(prompt);
        let (text, files) = crate::attachments::split_file_markers(&text);
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
        for path in images {
            let (media_type, data) = crate::attachments::read_image_base64(&path)?;
            content.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": data
                }
            }));
        }
        for path in files {
            let absolute = if path.is_absolute() {
                path.clone()
            } else {
                cwd.join(&path)
            };
            if crate::attachments::file_media_type(&absolute) == "application/pdf" {
                let (media_type, data) = crate::attachments::read_document_base64(&absolute)?;
                content.push(json!({
                    "type": "document",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": data
                    }
                }));
            } else {
                content.push(json!({
                    "type": "text",
                    "text": format!("Attached file: {}", path.display())
                }));
            }
        }
        if content.is_empty() {
            content.push(json!({ "type": "text", "text": "" }));
        }
        Ok(json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": content
            }
        }))
    }

    pub fn command_args(input: &TurnStartInput, session: Option<&NativeSessionRef>) -> Vec<String> {
        let mut args = vec![
            "-p".to_string(),
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--verbose".to_string(),
            "--include-partial-messages".to_string(),
            "--model".to_string(),
            input.model.clone(),
        ];
        if input.prompt_suggestions {
            args.push("--prompt-suggestions".to_string());
            args.push("true".to_string());
        }
        if let Some(effort) = input.effort.as_deref() {
            args.push("--effort".to_string());
            args.push(effort.to_string());
        }
        if let Some(session) = session {
            args.push("--resume".to_string());
            args.push(session.native_session_id.clone());
        }
        match input.permission_mode {
            PermissionMode::BypassPermissions => {
                args.push("--dangerously-skip-permissions".to_string());
            }
            mode => {
                args.push("--permission-mode".to_string());
                args.push(mode.as_str().to_string());
            }
        }
        args
    }

    pub fn spawn_halves(
        input: &TurnStartInput,
        session: Option<&NativeSessionRef>,
    ) -> Result<TransportHalves> {
        Self::spawn_halves_inner(input, session, None)
    }

    pub fn spawn_halves_tracked(
        input: &TurnStartInput,
        session: Option<&NativeSessionRef>,
        recorder: &ProcessRecorder,
    ) -> Result<TransportHalves> {
        Self::spawn_halves_inner(input, session, Some(recorder))
    }

    fn spawn_halves_inner(
        input: &TurnStartInput,
        session: Option<&NativeSessionRef>,
        recorder: Option<&ProcessRecorder>,
    ) -> Result<TransportHalves> {
        let (program, leading) = crate::config::configured_command_override(ProviderId::Claude)
            .unwrap_or_else(|| ("claude".to_string(), Vec::new()));
        let mut command = tokio::process::Command::new(program);
        command.args(leading);
        command.args(Self::command_args(input, session));
        command.kill_on_drop(true);
        command.stdin(std::process::Stdio::piped());
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::null());
        for (key, value) in &input.auth_env {
            command.env(key, value);
        }
        command.current_dir(&input.cwd);
        crate::windows_path::bound_windows_child_path_tokio(&mut command);
        let child = command.spawn()?;
        let Some(recorder) = recorder else {
            return child_halves(child);
        };
        let pid = child
            .id()
            .ok_or_else(|| anyhow::anyhow!("claude did not expose a process id"))?;
        // Guard the child before the durable record, so a crash cannot orphan a recorded process.
        process::spawn_parent_watchdog(pid)?;
        recorder.record(pid, ProviderId::Claude, None, "")?;
        let recorder = recorder.clone();
        child_halves_with_cleanup(child, Some(Box::new(move || recorder.forget(pid))))
    }
}

/// True when a result frame belongs to an inherited background task rather
/// than the compaction request itself.
fn claude_background_task_result(value: &Value) -> bool {
    value.get("subtype").and_then(Value::as_str) == Some("task_notification")
        || ["backgroundTaskId", "background_task_id"]
            .iter()
            .any(|key| value.get(key).and_then(Value::as_str).is_some())
        || value
            .get("toolUseResult")
            .and_then(|result| result.get("backgroundTaskId"))
            .and_then(Value::as_str)
            .is_some()
}

fn is_root_claude_frame(value: &Value) -> bool {
    matches!(value.get("parent_tool_use_id"), None | Some(Value::Null))
}

fn is_claude_injected_user_message(frame: &Value) -> bool {
    frame.get("isMeta").and_then(Value::as_bool) == Some(true)
        || frame.get("isSynthetic").and_then(Value::as_bool) == Some(true)
        || frame.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        || frame
            .get("origin")
            .and_then(Value::as_object)
            .and_then(|origin| origin.get("kind"))
            .and_then(Value::as_str)
            == Some("task-notification")
}

fn claude_single_user_text(frame: &Value) -> Option<&str> {
    let content = frame.get("message")?.get("content")?;
    if let Some(text) = content.as_str() {
        return (!text.trim().is_empty()).then_some(text);
    }
    let blocks = content.as_array()?;
    if blocks.len() != 1 {
        return None;
    }
    let block = &blocks[0];
    if block.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    let text = block.get("text").and_then(Value::as_str)?;
    (!text.trim().is_empty()).then_some(text)
}

fn bounded_goal_check_reason(reason: &str) -> String {
    reason
        .trim()
        .chars()
        .take(crate::store::MAX_GOAL_CHECK_REASON_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Claude injects a blocking Stop hook's reason as a meta user turn and a
/// `/goal` check-in as a synthetic user turn. Orca marks only the goal's own
/// check as a goal check: a check-in names the objective in guillemets, while
/// Stop hook feedback names it in the first `[objective]:` label and must not
/// carry a second hook's feedback.
fn claude_goal_check_feedback(text: &str) -> Option<(String, String)> {
    const CHECK_IN_PREFIX: &str = "Goal check-in: «";
    const CHECK_IN_MIDDLE: &str = "» is still active";
    const STOP_HOOK_PREFIX: &str = "Stop hook feedback:\n";

    if let Some(rest) = text.strip_prefix(CHECK_IN_PREFIX) {
        let end = check_in_header_end(rest)?;
        let objective = &rest[..end];
        if objective.is_empty() {
            return None;
        }
        let tail = &rest[end + CHECK_IN_MIDDLE.len()..];
        let reason_start = tail
            .strip_prefix(", and ")
            .or_else(|| tail.strip_prefix(". "))?;
        let line = reason_start.split('\n').next().unwrap_or("").trim();
        // Orca strips one trailing colon or period, then capitalizes the reason.
        let reason = line
            .strip_suffix(':')
            .or_else(|| line.strip_suffix('.'))
            .unwrap_or(line);
        if reason.is_empty() {
            return None;
        }
        let mut chars = reason.chars();
        let first = chars.next()?;
        let reason = format!("{}{}.", first.to_uppercase(), chars.as_str());
        return Some((objective.to_string(), bounded_goal_check_reason(&reason)));
    }

    let body = text.strip_prefix(STOP_HOOK_PREFIX)?;
    if !body.starts_with('[') {
        return None;
    }
    let close = stop_hook_label_close(body)?;
    let label = &body[1..close];
    if label.trim().is_empty() || label.contains('\n') {
        return None;
    }
    let remainder = &body[close + 3..];
    if remainder
        .lines()
        .skip(1)
        .any(|line| line.starts_with('[') && line.contains("]: "))
    {
        return None;
    }
    let reason = bounded_goal_check_reason(remainder);
    if reason.is_empty() {
        return None;
    }
    Some((label.to_string(), reason))
}

/// Finds the `» is still active` header terminator followed by a reason
/// separator. An objective can contain the phrase itself, so the bare phrase
/// is not a boundary until `, and ` or `. ` follows it.
fn check_in_header_end(rest: &str) -> Option<usize> {
    const CHECK_IN_MIDDLE: &str = "» is still active";
    let mut search = 0;
    while let Some(offset) = rest[search..].find(CHECK_IN_MIDDLE) {
        let end = search + offset;
        let tail = &rest[end + CHECK_IN_MIDDLE.len()..];
        if tail.starts_with(", and ") || tail.starts_with(". ") {
            return Some(end);
        }
        search = end + CHECK_IN_MIDDLE.len();
    }
    None
}

/// Finds the closing bracket of a Stop hook's `[label]: reason` line. Brackets
/// inside the objective (`[P1] ship`, Orca's `… [+N chars]` label) nest, so
/// the outer close is the one that returns the depth to zero; an unbalanced
/// objective falls back to the first `]: ` on the line.
fn stop_hook_label_close(body: &str) -> Option<usize> {
    let line_end = body.find('\n').unwrap_or(body.len());
    let line = &body[..line_end];
    let mut depth = 0usize;
    for (index, ch) in line.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 && line[index + 1..].starts_with(": ") {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    line.find("]: ")
}

/// The fallback a Claude `model_refusal_fallback` frame reports: the model the
/// session moved to, whether it applies past this query, and the frame's own
/// notice. A frame about a different query's original model is ignored.
fn claude_refusal_fallback(
    message: &Value,
    requested_model: &str,
) -> Option<(String, bool, Option<String>)> {
    if message.get("type").and_then(Value::as_str) != Some("system")
        || message.get("subtype").and_then(Value::as_str) != Some("model_refusal_fallback")
    {
        return None;
    }
    let model = message
        .get("fallback_model")
        .and_then(Value::as_str)?
        .trim();
    if model.is_empty() {
        return None;
    }
    let normalize = |value: &str| {
        value
            .trim()
            .to_ascii_lowercase()
            .trim_end_matches("[1m]")
            .to_string()
    };
    let original = message
        .get("original_model")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !original.is_empty() && normalize(original) != normalize(requested_model) {
        return None;
    }
    let session_scope = message.get("scope").and_then(Value::as_str) != Some("local");
    let notice = message
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| text.chars().take(300).collect::<String>());
    Some((model.to_string(), session_scope, notice))
}

/// Claude reports one window per model in `modelUsage`. A result that names
/// different windows is ambiguous, so it reports none instead of guessing.
fn context_window_from_model_usage(value: Option<&Value>) -> Option<i64> {
    let usage = value?.as_object()?;
    let mut windows = usage.values().filter_map(|entry| {
        entry
            .get("contextWindow")
            .and_then(Value::as_i64)
            .filter(|tokens| *tokens > 0)
    });
    let first = windows.next()?;
    if windows.all(|tokens| tokens == first) {
        Some(first)
    } else {
        None
    }
}

fn parse_usage(usage: &Value) -> TurnUsage {
    TurnUsage {
        input_tokens: usage
            .get("input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        output_tokens: usage
            .get("output_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cache_read_tokens: usage
            .get("cache_read_input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cache_creation_tokens: usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cost_usd: usage.get("total_cost_usd").and_then(Value::as_f64),
    }
}

/// A Claude Write names a creation when the target file does not exist yet.
/// Edit and MultiEdit always update an existing file.
fn written_tool_label(tool: &str, detail: Option<&str>, cwd: Option<&Path>) -> String {
    if tool == "Write" {
        if let (Some(path), Some(cwd)) = (detail, cwd) {
            let target = Path::new(path);
            let target = if target.is_absolute() {
                target.to_path_buf()
            } else {
                cwd.join(target)
            };
            if !target.exists() {
                return "created".to_string();
            }
        }
    }
    tool.to_string()
}

fn tool_input_summary(tool: &str, input: &Value) -> Option<String> {
    let record = input.as_object()?;
    for key in ["command", "file_path", "path", "pattern"] {
        if let Some(value) = record.get(key).and_then(Value::as_str) {
            return Some(value.to_string());
        }
    }
    if !tool.starts_with("mcp__") {
        return None;
    }
    let mut parts = Vec::new();
    for (key, value) in record {
        let rendered = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            Value::Null => continue,
            other => other.to_string(),
        };
        let rendered = crate::sanitize::sanitize_single_line(&rendered);
        parts.push(format!("{key}={rendered}"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join(" ").chars().take(160).collect())
}

/// A Claude tool result carries the child's answer as a string or as text
/// blocks. Keep one bounded line for the subagent row or a WebFetch summary
/// instead of the raw payload.
fn tool_result_text(block: &Value) -> Option<String> {
    let content = block.get("content")?;
    let raw = if let Some(text) = content.as_str() {
        text.to_string()
    } else {
        content
            .as_array()?
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let text = crate::sanitize::sanitize_single_line(raw.trim());
    if text.is_empty() {
        None
    } else {
        Some(text.chars().take(240).collect())
    }
}

/// The full tool result text, with newlines kept for the expanded row. The
/// renderer bounds it before display.
fn tool_result_output(block: &Value) -> Option<String> {
    let content = block.get("content")?;
    let raw = if let Some(text) = content.as_str() {
        text.to_string()
    } else {
        content
            .as_array()?
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let text = crate::sanitize::sanitize_terminal_text(raw.trim());
    if text.trim().is_empty() {
        None
    } else {
        Some(text.into_owned())
    }
}

/// The last non-empty line of a tool result before the display text is
/// flattened, so a failed tool names the actual error line.
fn tool_result_failure_line(block: &Value) -> Option<String> {
    let content = block.get("content")?;
    let raw = if let Some(text) = content.as_str() {
        text.to_string()
    } else {
        content
            .as_array()?
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    };
    raw.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// The exit status a completed tool row records: a failed command's parsed
/// code, `1` when the error text has none, and `0` for a normal result.
fn tool_result_exit_code(is_error: bool, block: &Value) -> Option<i64> {
    if is_error {
        tool_result_text(block)
            .as_deref()
            .and_then(claude_exit_code)
            .or(Some(1))
    } else {
        Some(0)
    }
}

/// Claude Code reports a failed command's exit code only as the first line of
/// its error text: `Exit code 2` or `Error: Exit code 2`.
fn claude_exit_code(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let text = text.strip_prefix("Error: ").unwrap_or(text);
    let rest = text.strip_prefix("Exit code ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// A Claude subagent question carries its parent Task tool-use id. Prefer the
/// recorded subagent name, and fall back to the raw id when the Task block was
/// not seen.
fn subagent_source(parent: Option<&str>, name: Option<&str>) -> Option<String> {
    let parent = parent.filter(|id| !id.is_empty())?;
    Some(
        name.map(str::to_string)
            .unwrap_or_else(|| parent.to_string()),
    )
}

/// Builds the host-side answer for Claude's `can_use_tool` control request.
/// The CLI treats `AcceptAlways` as a permanent user decision only when the
/// answer carries its suggested permission updates.
fn permission_response(request: &Value, tool_input: &Value, decision: ApprovalDecision) -> Value {
    let (behavior, classification) = match &decision {
        ApprovalDecision::Accept => ("allow", "user_temporary"),
        ApprovalDecision::AcceptAlways => ("allow", "user_permanent"),
        ApprovalDecision::Deny | ApprovalDecision::Choose(_) => ("deny", "user_reject"),
    };
    let mut result = json!({
        "behavior": behavior,
        "updatedInput": tool_input,
        "decisionClassification": classification,
    });
    if decision == ApprovalDecision::AcceptAlways {
        if let Some(suggestions) = request
            .get("permission_suggestions")
            .and_then(Value::as_array)
        {
            result["updatedPermissions"] = Value::Array(suggestions.clone());
        }
    }
    if decision == ApprovalDecision::Deny {
        result["message"] = json!("User declined tool execution.");
    }
    if let Some(tool_use_id) = request.get("tool_use_id").and_then(Value::as_str) {
        result["toolUseID"] = json!(tool_use_id);
    }
    result
}

/// Asks the TUI for the answers and builds the `control_response` to write back.
/// A dismissed question denies the tool, because an `allow` with no answers
/// hands the model an empty result it cannot interpret.
async fn question_control_response(
    request_id: &str,
    tool_input: &Value,
    source: Option<String>,
    emit: &TurnEventSender,
    request: &Value,
) -> Value {
    let questions = question_prompts(tool_input);
    let result = if questions.is_empty() {
        json!({
            "behavior": "deny",
            "message": "The question carried no usable prompts.",
        })
    } else {
        let (respond, receiver) = oneshot::channel::<Vec<QuestionAnswer>>();
        let _ = emit.send(TurnEvent::QuestionRequest {
            id: format!("claude:{request_id}"),
            questions,
            source,
            respond,
        });
        let answers = receiver.await.unwrap_or_default();
        if answers.iter().all(|answer| answer.answers.is_empty()) {
            json!({
                "behavior": "deny",
                "message": "User cancelled tool execution.",
            })
        } else {
            question_response(tool_input, &answers)
        }
    };
    let mut result = result;
    if let Some(tool_use_id) = request.get("tool_use_id").and_then(Value::as_str) {
        result["toolUseID"] = json!(tool_use_id);
    }
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": result
        }
    })
}

/// The tool Claude Code uses to ask the user a structured question. It arrives
/// as a `can_use_tool` control request, so the answer is the permission result.
const QUESTION_TOOL: &str = "AskUserQuestion";

fn question_prompts(tool_input: &Value) -> Vec<QuestionPrompt> {
    let Some(questions) = tool_input.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    questions
        .iter()
        .filter_map(|question| {
            let text = question.get("question").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let header = question
                .get("header")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|header| !header.is_empty())
                .unwrap_or("Question")
                .to_string();
            let options: Vec<QuestionOption> = question
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(|option| {
                            let label = option.get("label").and_then(Value::as_str)?.trim();
                            if label.is_empty() {
                                return None;
                            }
                            let description = option
                                .get("description")
                                .and_then(Value::as_str)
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
            Some(QuestionPrompt {
                // Claude keys its answers map by the question text.
                id: text.to_string(),
                header,
                question: text.to_string(),
                allow_custom: options.is_empty(),
                options,
                multi_select: question
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                max_selections: None,
                secret: false,
                single_line: false,
            })
        })
        .collect()
}

/// Builds the `allow` permission result Claude expects for a answered question.
/// The CLI reads `updatedInput.answers`, keyed by question text, with
/// multi-select answers joined into one comma-separated string.
fn question_response(tool_input: &Value, answers: &[QuestionAnswer]) -> Value {
    let prompts = question_prompts(tool_input);
    let mut map = serde_json::Map::new();
    for answer in answers {
        let Some(prompt) = prompts.iter().find(|prompt| prompt.id == answer.id) else {
            continue;
        };
        if answer.answers.is_empty() {
            continue;
        }
        let values: Vec<String> = answer
            .answers
            .iter()
            .map(|value| prompt.answer_with_description(value))
            .collect();
        map.insert(answer.id.clone(), json!(values.join(", ")));
    }
    json!({
        "behavior": "allow",
        "updatedInput": {
            "questions": tool_input.get("questions").cloned().unwrap_or_else(|| json!([])),
            "answers": map,
        },
    })
}

/// Claude's own refusal of a bypass launch or switch, when its settings or a
/// host policy disable it. The message is matched as a whole phrase so a
/// normal answer that mentions the setting is not treated as a refusal.
fn claude_permission_refusal(text: &str) -> bool {
    [
        "bypassPermissions because it is disabled by settings",
        "bypassPermissions not supported in restricted mode",
        "session was not launched with --dangerously-skip",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

#[async_trait]
impl BatonAdapter for ClaudeAdapter {
    fn id(&self) -> crate::types::ProviderKey {
        ProviderId::Claude.into()
    }

    fn lifecycle(&self) -> Option<AdapterLifecycle> {
        Some(self.lifecycle.clone())
    }

    async fn read_rate_limits(
        &mut self,
        auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::RateLimitInfo>> {
        self.usage.read(auth_env).await
    }

    fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
        let interrupt = self.interrupt.clone();
        let lifecycle = self.lifecycle.clone();
        Arc::new(move || {
            lifecycle.cancelling();
            if let Some(sender) = interrupt.lock().unwrap().as_ref() {
                let _ = sender.send(true);
            }
        })
    }

    fn steer_handle(&self) -> Option<SteerHandle> {
        let writer = self.writer.clone();
        let active = self.active_turn.clone();
        let active_tools = self.active_tools.clone();
        let background_requests = self.background_requests.clone();
        let background_moves = self.background_moves.clone();
        let session_hooks = self.session_hooks.clone();
        let cwds = self.cwds.clone();
        Some(Arc::new(move |request: SteerRequest| -> SteerFuture {
            let writer = writer.clone();
            let active = active.clone();
            let active_tools = active_tools.clone();
            let background_requests = background_requests.clone();
            let background_moves = background_moves.clone();
            let session_hooks = session_hooks.clone();
            let cwds = cwds.clone();
            Box::pin(async move {
                let current = match active.try_lock() {
                    Ok(current) => current.clone(),
                    Err(_) => return SteerOutcome::StaleTurn,
                };
                let current = match current {
                    Some(current) => current,
                    None => return SteerOutcome::StaleTurn,
                };
                if current.thread_id != request.thread_id || current.turn != request.turn {
                    return SteerOutcome::StaleTurn;
                }
                let message = json!({
                    "type": "user",
                    "message": {
                        "role": "user",
                        "content": [ { "type": "text", "text": request.text } ]
                    }
                });
                let thread_id = request.thread_id.clone();
                match write_value(&writer, &message).await {
                    Ok(()) => {
                        // A steered `/name` runs the skill in this same process,
                        // so its hooks stay loaded after the turn ends.
                        if let Some(name) = claude_prompt_command(&request.text) {
                            let cwd = cwds.lock().await.get(&thread_id).cloned();
                            if cwd.is_some_and(|cwd| claude_skill_adds_session_hooks(&cwd, name)) {
                                session_hooks.store(true, Ordering::Relaxed);
                            }
                        }
                        schedule_steer_background_moves(
                            thread_id,
                            writer.clone(),
                            active_tools.clone(),
                            background_requests.clone(),
                            background_moves.clone(),
                        );
                        SteerOutcome::Delivered
                    }
                    Err(error) => SteerOutcome::Unavailable(error.to_string()),
                }
            })
        }))
    }

    async fn compact_session(
        &mut self,
        input: CompactSessionInput,
    ) -> Result<crate::adapters::CompactOutcome> {
        // Compaction runs in its own process. A kept process would still hold
        // the pre-compaction conversation, so close it first.
        if let Some(pinned) = self.pinned.remove(&input.thread_id) {
            self.session_hooks.store(false, Ordering::Relaxed);
            let mut writer = pinned.writer;
            let _ = writer.shutdown().await;
        }
        let session = NativeSessionRef {
            native_session_id: input.native_session_id.clone(),
            rollout_path: None,
        };
        let permission_mode = if input.permission_mode == PermissionMode::BypassPermissions
            && crate::harness_config::claude_bypass_disabled(
                &crate::paths::claude_global_settings_dir(),
                Some(Path::new(&input.cwd)),
            ) {
            PermissionMode::Default
        } else {
            input.permission_mode
        };
        let turn_input = TurnStartInput {
            thread_id: input.thread_id.clone(),
            turn: 0,
            cwd: input.cwd.clone(),
            model: input.model.clone(),
            effort: input.effort.clone(),
            prompt: "/compact".into(),
            permission_mode,
            auth_env: input.auth_env.clone(),
            prompt_suggestions: false,
        };
        let message = Self::user_message("/compact", Path::new(&input.cwd))?;
        let (mut reader, mut writer) = (self.spawner)(&turn_input, Some(&session))?;
        if let Err(error) = writer.write_line(&serde_json::to_string(&message)?).await {
            let _ = writer.shutdown().await;
            return Err(error);
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut compacted = false;
        let mut failure: Option<String> = None;
        let result = loop {
            let line = match tokio::time::timeout_at(deadline, reader.read_line()).await {
                Ok(Ok(Some(line))) => line,
                Ok(Ok(None)) => {
                    break Err(anyhow::anyhow!(
                        "claude exited before reporting a compaction result"
                    ))
                }
                Ok(Err(error)) => break Err(error),
                Err(_) => {
                    break Err(anyhow::anyhow!(
                        "claude compaction did not finish within 120 seconds"
                    ))
                }
            };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "system" && is_root_claude_frame(&value) {
                if value.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
                    compacted = true;
                } else if value.get("compact_result").and_then(Value::as_str) == Some("failed") {
                    failure = value
                        .get("compact_error")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
            }
            if kind == "result" && is_root_claude_frame(&value) {
                if claude_background_task_result(&value) {
                    // A resumed session can deliver an inherited background
                    // task's result before the compact boundary. The compact
                    // result is the root result that follows the boundary.
                    continue;
                }
                break if compacted {
                    Ok(crate::adapters::CompactOutcome {
                        compacted: true,
                        ..Default::default()
                    })
                } else if let Some(reason) = failure.take() {
                    Err(anyhow::anyhow!("claude compaction failed: {reason}"))
                } else if let Some(text) = value
                    .get("result")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                {
                    Err(anyhow::anyhow!(
                        "claude did not confirm the compaction: {text}"
                    ))
                } else {
                    Err(anyhow::anyhow!("claude did not confirm the compaction"))
                };
            }
        };
        let _ = writer.shutdown().await;
        result
    }

    async fn start_turn(
        &mut self,
        mut input: TurnStartInput,
        session: Option<NativeSessionRef>,
        emit: TurnEventSender,
    ) -> Result<()> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting(&input.thread_id);
        let bypass_disabled = input.permission_mode == PermissionMode::BypassPermissions
            && crate::harness_config::claude_bypass_disabled(
                &crate::paths::claude_global_settings_dir(),
                Some(Path::new(&input.cwd)),
            );
        if bypass_disabled {
            input.permission_mode = PermissionMode::Default;
        }
        let worktrees = std::fs::canonicalize(crate::paths::baton_home().join("worktrees"))
            .unwrap_or_else(|_| crate::paths::baton_home().join("worktrees"));
        let cwd = std::fs::canonicalize(&input.cwd).unwrap_or_else(|_| PathBuf::from(&input.cwd));
        if cwd.starts_with(&worktrees) {
            // A linked worktree has no Claude trust entry yet; the native
            // loader reads the global config before the first turn.
            let _ = crate::sync::trust_claude_workspace(&cwd);
        }
        let user_message = Self::user_message(&input.prompt, Path::new(&input.cwd))?;
        let thread_id = input.thread_id.clone();
        self.cwds
            .lock()
            .await
            .insert(thread_id.clone(), cwd.clone());
        let writer = self.writer.clone();
        // A kept process already ran a skill whose hooks Claude holds until it
        // exits, so this turn writes into it instead of resuming in a new one.
        let (mut reader, mut reused) = match self.take_pinned(&input, &cwd, session.as_ref()).await
        {
            Some((reader, state)) => {
                *writer.lock().await = Some(state);
                (reader, true)
            }
            None => {
                let (reader, state) = (self.spawner)(&input, session.as_ref())?;
                *writer.lock().await = Some(state);
                (reader, false)
            }
        };
        *self.active_turn.lock().await = Some(ActiveTurn {
            thread_id: input.thread_id.clone(),
            turn: input.turn,
            native_thread_id: input.thread_id.clone(),
            native_turn_id: None,
        });
        self.active_tools
            .lock()
            .await
            .insert(thread_id.clone(), HashMap::new());
        self.lifecycle.turn_running(&input.thread_id);
        let mut write_error = write_value(&writer, &user_message).await.err();
        if write_error.is_some() && reused {
            // The kept process exited while the thread sat idle. Start a fresh
            // one from the stored session, the way the first turn would.
            {
                let mut guard = writer.lock().await;
                if let Some(mut state) = guard.take() {
                    let _ = state.shutdown().await;
                }
            }
            match (self.spawner)(&input, session.as_ref()) {
                Ok((fresh_reader, state)) => {
                    *writer.lock().await = Some(state);
                    reader = fresh_reader;
                    reused = false;
                    write_error = write_value(&writer, &user_message).await.err();
                }
                Err(error) => write_error = Some(error),
            }
        }
        if let Some(error) = write_error {
            *self.active_turn.lock().await = None;
            self.active_tools.lock().await.remove(&thread_id);
            let mut guard = self.writer.lock().await;
            if let Some(mut writer) = guard.take() {
                let _ = writer.shutdown().await;
            }
            self.session_hooks.store(false, Ordering::Relaxed);
            return Err(error);
        }
        self.session_hooks.store(
            reused
                || claude_prompt_command(&input.prompt)
                    .is_some_and(|name| claude_skill_adds_session_hooks(&cwd, name)),
            Ordering::Relaxed,
        );
        if bypass_disabled {
            let notice =
                "claude settings disable bypass permissions; this turn runs in default mode";
            let _ = emit.send(TurnEvent::Notice {
                text: notice.to_string(),
            });
        }

        let (interrupt_sender, interrupt_receiver) = tokio::sync::watch::channel(false);
        *self.interrupt.lock().unwrap() = Some(interrupt_sender);

        let mint_session_id = uuid::Uuid::new_v4().to_string();
        let mut session_id = session
            .as_ref()
            .map(|session| session.native_session_id.clone())
            .unwrap_or_else(|| mint_session_id.clone());
        let mut final_text = String::new();
        let mut usage: Option<TurnUsage> = None;
        let mut bypass_refused = false;
        let mut saw_stream_events = false;
        let mut interrupted = false;
        let mut result: Result<()> = Ok(());
        // Claude starts a tool with `tool_use.id` and finishes it with a
        // `tool_result.tool_use_id`. Keep the label so both events match.
        let mut tool_calls: HashMap<String, ClaudeToolCall> = HashMap::new();
        let mut refusal_fallbacks: HashSet<String> = HashSet::new();
        let mut suggestion_deadline: Option<tokio::time::Instant> = None;
        let mut saw_result = false;

        loop {
            let line = tokio::select! {
                line = reader.read_line() => match line {
                    Ok(Some(line)) => line,
                    _ => break,
                },
                _ = async {
                    if let Some(deadline) = suggestion_deadline {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if suggestion_deadline.is_some() => {
                    // The harness offered no suggestion inside the bounded
                    // window; settle the turn without one.
                    break;
                }
                _ = async {
                    let mut receiver = interrupt_receiver.clone();
                    while !*receiver.borrow() {
                        if receiver.changed().await.is_err() {
                            break;
                        }
                    }
                } => {
                    interrupted = true;
                    result = Err(anyhow::anyhow!("interrupted"));
                    break;
                }
            };
            let message: Value = match serde_json::from_str(&line) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let message_type = message.get("type").and_then(Value::as_str).unwrap_or("");
            if message_type == "system" && self.apply_background_frame(&thread_id, &message) {
                self.emit_background_tasks(&thread_id, &emit);
            }
            // Claude reports its session id on every stream-json frame. Persist
            // it as soon as it appears so a failed turn still has a resumable
            // native session.
            if let Some(reported) = message.get("session_id").and_then(Value::as_str) {
                if !reported.is_empty() && reported != session_id {
                    session_id = reported.to_string();
                    let _ = emit.send(TurnEvent::ProviderSession {
                        native_session_id: session_id.clone(),
                        rollout_path: None,
                    });
                }
            }
            if let Some((fallback, session_scope, notice)) =
                claude_refusal_fallback(&message, &input.model)
            {
                if refusal_fallbacks.insert(fallback.clone()) {
                    let _ = emit.send(TurnEvent::Notice {
                        text: notice.unwrap_or_else(|| {
                            format!("claude switched to {fallback} after a safeguard refusal")
                        }),
                    });
                }
                if session_scope {
                    let _ = emit.send(TurnEvent::ModelKept { model: fallback });
                }
            }
            match message_type {
                "stream_event" => {
                    let event = message.get("event").cloned().unwrap_or(Value::Null);
                    if event.get("type").and_then(Value::as_str) == Some("content_block_delta") {
                        let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                        let kind = delta.get("type").and_then(Value::as_str);
                        if kind == Some("text_delta") {
                            saw_stream_events = true;
                            let parent = message.get("parent_tool_use_id").and_then(Value::as_str);
                            if parent.is_none() {
                                if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                    if !text.is_empty() {
                                        let _ = emit.send(TurnEvent::TextDelta {
                                            text: text.to_string(),
                                        });
                                    }
                                }
                            }
                        } else if kind == Some("thinking_delta") {
                            let parent = message.get("parent_tool_use_id").and_then(Value::as_str);
                            if parent.is_none() {
                                if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                                    if !text.is_empty() {
                                        let _ = emit.send(TurnEvent::ReasoningDelta {
                                            text: text.to_string(),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                "assistant" => {
                    if let Some(inner) = message.get("message") {
                        if let Some(content) = inner.get("content").and_then(Value::as_array) {
                            for block in content {
                                let block_type =
                                    block.get("type").and_then(Value::as_str).unwrap_or("");
                                if block_type == "text" {
                                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                                        if !text.is_empty() && !saw_stream_events {
                                            let _ = emit.send(TurnEvent::TextDelta {
                                                text: text.to_string(),
                                            });
                                        }
                                    }
                                } else if block_type == "thinking" {
                                    if let Some(text) =
                                        block.get("thinking").and_then(Value::as_str)
                                    {
                                        if !text.is_empty() {
                                            let _ = emit.send(TurnEvent::ReasoningDelta {
                                                text: text.to_string(),
                                            });
                                        }
                                    }
                                } else if block_type == "tool_use" {
                                    let raw_tool = block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool")
                                        .to_string();
                                    let detail = block
                                        .get("input")
                                        .and_then(|input| tool_input_summary(&raw_tool, input));
                                    let cwd = self.cwds.lock().await.get(&thread_id).cloned();
                                    let tool = written_tool_label(
                                        &raw_tool,
                                        detail.as_deref(),
                                        cwd.as_deref(),
                                    );
                                    if let Some(input) = block.get("input") {
                                        if self.apply_background_wait(&thread_id, &tool, input) {
                                            self.emit_background_tasks(&thread_id, &emit);
                                        }
                                    }
                                    let subagent_detail = block
                                        .get("input")
                                        .and_then(|input| input.get("description"))
                                        .and_then(Value::as_str)
                                        .filter(|detail| !detail.is_empty())
                                        .map(str::to_string);
                                    let subagent =
                                        matches!(tool.as_str(), "Task" | "Agent").then(|| {
                                            block
                                                .get("input")
                                                .and_then(|input| {
                                                    input
                                                        .get("subagent_type")
                                                        .or_else(|| input.get("description"))
                                                        .or_else(|| input.get("prompt"))
                                                })
                                                .and_then(Value::as_str)
                                                .filter(|name| !name.is_empty())
                                                .map(|name| {
                                                    name.chars().take(80).collect::<String>()
                                                })
                                                .unwrap_or_else(|| tool.clone())
                                        });
                                    let call_id = block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .filter(|id| !id.is_empty())
                                        .map(str::to_string);
                                    if let Some(id) = call_id.as_ref() {
                                        let backgrounded = block
                                            .get("input")
                                            .and_then(|input| input.get("run_in_background"))
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        let top_level = matches!(
                                            message.get("parent_tool_use_id"),
                                            None | Some(Value::Null)
                                        );
                                        let skill = (raw_tool == "Skill")
                                            .then(|| {
                                                block
                                                    .get("input")
                                                    .and_then(|input| input.get("skill"))
                                                    .and_then(Value::as_str)
                                                    .filter(|name| !name.is_empty())
                                                    .map(str::to_string)
                                            })
                                            .flatten();
                                        tool_calls.insert(
                                            id.clone(),
                                            ClaudeToolCall {
                                                tool: tool.clone(),
                                                detail: detail.clone(),
                                                subagent: subagent.clone(),
                                                skill: top_level.then_some(skill).flatten(),
                                            },
                                        );
                                        let batch = top_level
                                            .then(|| {
                                                inner
                                                    .get("id")
                                                    .and_then(Value::as_str)
                                                    .filter(|id| !id.is_empty())
                                                    .map(str::to_string)
                                            })
                                            .flatten();
                                        let seq = self
                                            .next_tool_seq
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        self.active_tools
                                            .lock()
                                            .await
                                            .entry(thread_id.clone())
                                            .or_default()
                                            .insert(
                                                id.clone(),
                                                ClaudeActiveTool {
                                                    tool: tool.clone(),
                                                    backgrounded,
                                                    batch,
                                                    seq,
                                                },
                                            );
                                    }
                                    if let Some(name) = subagent {
                                        let _ = emit.send(TurnEvent::SubagentStarted {
                                            id: call_id.clone(),
                                            name,
                                            detail: subagent_detail.clone(),
                                            effort: None,
                                        });
                                    }
                                    let input = block.get("input").and_then(tool_input_json);
                                    emit_tool_started(&emit, call_id, tool, detail, input);
                                }
                            }
                        }
                        if let Some(inner_usage) = inner.get("usage") {
                            usage = Some(parse_usage(inner_usage));
                            if let Some(usage) = usage {
                                let _ = emit.send(TurnEvent::Usage { usage });
                            }
                        }
                    }
                }
                "user" => {
                    if is_root_claude_frame(&message) && is_claude_injected_user_message(&message) {
                        if let Some(text) = claude_single_user_text(&message) {
                            if let Some((objective, reason)) = claude_goal_check_feedback(text) {
                                let _ = emit.send(TurnEvent::GoalCheck { objective, reason });
                            }
                        }
                    }
                    if let Some(inner) = message.get("message") {
                        if let Some(content) = inner.get("content").and_then(Value::as_array) {
                            for block in content {
                                if block.get("type").and_then(Value::as_str) != Some("tool_result")
                                {
                                    continue;
                                }
                                let id = block
                                    .get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let is_error = block
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if let Some(call) = tool_calls.remove(id) {
                                    let ClaudeToolCall {
                                        tool,
                                        detail,
                                        subagent,
                                        skill,
                                    } = call;
                                    if !is_error {
                                        if let (Some(skill), true) =
                                            (skill.as_deref(), tool == "Skill")
                                        {
                                            // A successful Skill call loads the
                                            // skill's hooks into this process.
                                            if claude_skill_adds_session_hooks(&cwd, skill) {
                                                self.session_hooks.store(true, Ordering::Relaxed);
                                            }
                                        }
                                    }
                                    if let Some(tools) =
                                        self.active_tools.lock().await.get_mut(&thread_id)
                                    {
                                        tools.remove(id);
                                    }
                                    let result_text = tool_result_text(block);
                                    if let Some(name) = subagent {
                                        let _ = emit.send(TurnEvent::SubagentFinished {
                                            id: (!id.is_empty()).then_some(id.to_string()),
                                            name,
                                            status: if is_error { "failed" } else { "done" }
                                                .to_string(),
                                            detail: result_text.clone().or(detail.clone()),
                                            effort: None,
                                        });
                                    }
                                    let failure = if is_error {
                                        tool_result_failure_line(block)
                                    } else {
                                        None
                                    };
                                    let detail = if is_error {
                                        Some(super::detail_with_failure(
                                            detail.as_deref().unwrap_or(""),
                                            true,
                                            failure.as_deref(),
                                        ))
                                        .filter(|detail| !detail.is_empty())
                                    } else if tool == "WebFetch" {
                                        // The input names the URL; the result is
                                        // the fetched summary the row should show.
                                        result_text.clone().or(detail)
                                    } else {
                                        detail
                                    };
                                    let exit_code = tool_result_exit_code(is_error, block);
                                    if let Some(output) = tool_result_output(block) {
                                        let _ = emit.send(TurnEvent::ToolOutput {
                                            id: (!id.is_empty()).then_some(id.to_string()),
                                            output,
                                        });
                                    }
                                    let _ = emit.send(TurnEvent::ToolCompleted {
                                        id: (!id.is_empty()).then_some(id.to_string()),
                                        tool,
                                        detail,
                                        exit_code,
                                        declined: false,
                                    });
                                }
                            }
                        }
                    }
                }
                "control_response" => {
                    let response = message.get("response").cloned().unwrap_or(Value::Null);
                    let request_id = response
                        .get("request_id")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let backgrounded = response.get("subtype").and_then(Value::as_str)
                        == Some("success")
                        && response
                            .get("response")
                            .and_then(|value| value.get("backgrounded"))
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                    if let Some(sender) = self.background_requests.lock().await.remove(request_id) {
                        let _ = sender.send(backgrounded);
                    }
                }
                "control_request" => {
                    let request = message.get("request").cloned().unwrap_or(Value::Null);
                    if request.get("subtype").and_then(Value::as_str) == Some("can_use_tool") {
                        // The frame carries the id beside `request`; the inner
                        // object has none, so reading it there answered with an
                        // empty id the CLI could not match.
                        let request_id = message
                            .get("request_id")
                            .and_then(Value::as_str)
                            .or_else(|| request.get("id").and_then(Value::as_str))
                            .unwrap_or("")
                            .to_string();
                        let tool_name = request
                            .get("tool_name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_string();
                        let tool_input = request.get("input").cloned().unwrap_or(Value::Null);
                        if tool_name == QUESTION_TOOL {
                            let parent = message.get("parent_tool_use_id").and_then(Value::as_str);
                            let name = parent
                                .and_then(|id| tool_calls.get(id))
                                .and_then(|call| call.subagent.as_deref());
                            let source = subagent_source(parent, name);
                            write_value(
                                &writer,
                                &question_control_response(
                                    &request_id,
                                    &tool_input,
                                    source,
                                    &emit,
                                    &request,
                                )
                                .await,
                            )
                            .await?;
                            continue;
                        }
                        let summary = tool_input_summary(&tool_name, &tool_input)
                            .unwrap_or_else(|| tool_name.clone());
                        let (respond, receiver) = oneshot::channel::<ApprovalDecision>();
                        let _ = emit.send(TurnEvent::ApprovalRequest {
                            id: format!("claude:{request_id}"),
                            kind: "command".into(),
                            summary,
                            choices: standard_approval_choices(),
                            respond,
                        });
                        let decision = receiver.await.unwrap_or(ApprovalDecision::Deny);
                        let result = permission_response(&request, &tool_input, decision);
                        let response = json!({
                            "type": "control_response",
                            "response": {
                                "subtype": "success",
                                "request_id": request_id,
                                "response": result
                            }
                        });
                        write_value(&writer, &response).await?;
                    }
                }
                "result" => {
                    saw_result = true;
                    if let Some(text) = message.get("result").and_then(Value::as_str) {
                        final_text = text.to_string();
                    }
                    if let Some(result_session) = message.get("session_id").and_then(Value::as_str)
                    {
                        if !result_session.is_empty() {
                            session_id = result_session.to_string();
                        }
                    }
                    if let Some(result_usage) = message.get("usage") {
                        let mut parsed = parse_usage(result_usage);
                        if parsed.cost_usd.is_none() {
                            parsed.cost_usd = message.get("total_cost_usd").and_then(Value::as_f64);
                        }
                        usage = Some(parsed);
                    } else if usage.is_none() {
                        usage = Some(TurnUsage {
                            cost_usd: message.get("total_cost_usd").and_then(Value::as_f64),
                            ..Default::default()
                        });
                    }
                    if let Some(tokens) = context_window_from_model_usage(message.get("modelUsage"))
                    {
                        let _ = emit.send(TurnEvent::ContextWindow { tokens });
                    }
                    let conversation_missing = message
                        .get("errors")
                        .and_then(Value::as_array)
                        .is_some_and(|errors| {
                            errors.iter().any(|error| {
                                error.as_str().is_some_and(|error| {
                                    error.starts_with(Self::CONVERSATION_NOT_FOUND)
                                })
                            })
                        })
                        || final_text.starts_with(Self::CONVERSATION_NOT_FOUND);
                    if conversation_missing {
                        // The stored session no longer exists. Fail this turn
                        // with a typed error so the engine can clear the row and
                        // the next message starts a fresh conversation.
                        result = Err(anyhow::Error::new(
                            crate::adapters::ProviderSessionMissing {
                                provider: ProviderId::Claude.into(),
                                session: session_id.clone(),
                            },
                        ));
                        break;
                    }
                    if message.get("is_error").and_then(Value::as_bool) == Some(true) {
                        bypass_refused = input.permission_mode == PermissionMode::BypassPermissions
                            && claude_permission_refusal(&final_text);
                        let mut error = if final_text.is_empty() {
                            "claude turn ended with an error".to_string()
                        } else {
                            final_text.clone()
                        };
                        if bypass_refused {
                            error.push_str(" | retry with /mode default");
                        }
                        result = Err(anyhow::anyhow!(error));
                        break;
                    }
                    if input.prompt_suggestions {
                        // Claude writes the predicted next prompt after the
                        // result while stdin stays open. Wait a bounded window
                        // for it, then settle.
                        suggestion_deadline =
                            Some(tokio::time::Instant::now() + PROMPT_SUGGESTION_WAIT);
                        continue;
                    }
                    break;
                }
                "prompt_suggestion" => {
                    // A kicked process can still have the previous turn's
                    // suggestion buffered, and that frame must not end this
                    // turn. Only the suggestion after this turn's result does.
                    if !saw_result {
                        continue;
                    }
                    if input.prompt_suggestions {
                        if let Some(text) = message.get("suggestion").and_then(Value::as_str) {
                            if let Some(text) =
                                crate::prompt_suggestion::offerable_prompt_suggestion(
                                    text,
                                    &input.prompt,
                                )
                            {
                                let _ = emit.send(TurnEvent::PromptSuggestion { text });
                            }
                        }
                    }
                    // The result already closed the turn; nothing useful
                    // follows a suggestion frame.
                    break;
                }
                _ => {}
            }
        }

        *self.active_turn.lock().await = None;
        *self.interrupt.lock().unwrap() = None;
        // A finished turn that loaded a skill's session hooks keeps its Claude
        // process: Claude holds those hooks until the process exits, so the
        // next turn in this thread reuses it. A kept process holds no
        // background work; anything else closes the process here.
        let keep_process = result.is_ok()
            && self.session_hooks.load(Ordering::Relaxed)
            && self
                .background
                .get(&thread_id)
                .is_none_or(|state| state.snapshot().is_empty());
        let kept_writer = if keep_process {
            self.writer.lock().await.take()
        } else {
            None
        };
        if let Some(kept_writer) = kept_writer {
            self.pinned.insert(
                thread_id.clone(),
                PinnedClaudeProcess {
                    cwd: cwd.clone(),
                    model: input.model.clone(),
                    effort: input.effort.clone(),
                    permission_mode: input.permission_mode,
                    prompt_suggestions: input.prompt_suggestions,
                    auth_env: input.auth_env.clone(),
                    session_id: session_id.clone(),
                    reader,
                    writer: kept_writer,
                },
            );
        } else {
            self.session_hooks.store(false, Ordering::Relaxed);
            let mut guard = self.writer.lock().await;
            if let Some(mut writer) = guard.take() {
                let _ = writer.shutdown().await;
            }
        }
        // Background commands belong to this process. Once it exits no task
        // can still be running, so the roster cannot outlive the turn.
        self.background.remove(&thread_id);
        self.active_tools.lock().await.remove(&thread_id);
        let _ = emit.send(TurnEvent::BackgroundTasks { tasks: Vec::new() });

        if bypass_refused {
            let mut retry = input.clone();
            retry.permission_mode = PermissionMode::Default;
            let _ = emit.send(TurnEvent::Notice {
                text: "claude refused bypass permissions; retrying in default mode".into(),
            });
            return Box::pin(self.start_turn(retry, session, emit)).await;
        }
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
                if interrupted {
                    let _ = emit.send(TurnEvent::TurnInterrupted {
                        reason: Some(error.to_string()),
                    });
                } else {
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: error.to_string(),
                    });
                }
                Err(error)
            }
        }
    }

    async fn dispose(&mut self) -> Result<()> {
        self.lifecycle.disposing();
        *self.active_turn.lock().await = None;
        self.session_hooks.store(false, Ordering::Relaxed);
        for (_, pinned) in self.pinned.drain() {
            let mut writer = pinned.writer;
            let _ = writer.shutdown().await;
        }
        let mut guard = self.writer.lock().await;
        if let Some(mut writer) = guard.take() {
            let _ = writer.shutdown().await;
        }
        drop(guard);
        self.lifecycle.disposed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn background_task_started_and_notification_are_ordered() {
        let spawner: ClaudeSpawner = Arc::new(|_, _| Err(anyhow::anyhow!("unused")));
        let mut adapter = ClaudeAdapter::new(spawner);
        let started = json!({
            "type": "system",
            "subtype": "task_started",
            "task_id": "bg-1",
            "task_type": "local_bash",
            "description": "Compile the project",
            "is_backgrounded": true
        });
        assert!(adapter.apply_background_frame("thread", &started));
        assert_eq!(
            adapter
                .background_snapshot("thread")
                .iter()
                .map(|task| (task.id.as_str(), task.description.as_deref()))
                .collect::<Vec<_>>(),
            vec![("bg-1", Some("Compile the project"))]
        );
        let notified = json!({
            "type": "system",
            "subtype": "task_notification",
            "task_id": "bg-1"
        });
        assert!(adapter.apply_background_frame("thread", &notified));
        assert!(adapter.background_snapshot("thread").is_empty());
        assert!(
            !adapter.apply_background_frame("thread", &notified),
            "a late notification is ignored"
        );
    }

    #[test]
    fn a_late_task_run_does_not_remove_a_newer_background_task() {
        let spawner: ClaudeSpawner = Arc::new(|_, _| Err(anyhow::anyhow!("unused")));
        let mut adapter = ClaudeAdapter::new(spawner);
        let started = json!({
            "type": "system",
            "subtype": "task_started",
            "task_id": "bg-1",
            "task_type": "local_bash",
            "description": "Compile the project",
            "is_backgrounded": true,
            "run_id": "run-2"
        });
        assert!(adapter.apply_background_frame("thread", &started));
        assert_eq!(adapter.background_snapshot("thread").len(), 1);

        let late = json!({
            "type": "system",
            "subtype": "task_notification",
            "task_id": "bg-1",
            "run_id": "run-1"
        });
        assert!(!adapter.apply_background_frame("thread", &late));
        assert_eq!(
            adapter.background_snapshot("thread").len(),
            1,
            "an older run's notice must not remove the newer run"
        );

        let done = json!({
            "type": "system",
            "subtype": "task_notification",
            "task_id": "bg-1",
            "run_id": "run-2"
        });
        assert!(adapter.apply_background_frame("thread", &done));
        assert!(adapter.background_snapshot("thread").is_empty());
    }

    #[test]
    fn an_mcp_tool_summarizes_its_arguments_for_the_handoff() {
        assert_eq!(
            tool_input_summary(
                "mcp__store__search",
                &json!({"query": "owner", "limit": 5, "deep": true})
            ),
            Some("deep=true limit=5 query=owner".to_string())
        );
        assert_eq!(tool_input_summary("Bash", &json!({"query": "owner"})), None);
        assert_eq!(tool_input_summary("mcp__store__search", &json!({})), None);
    }

    #[test]
    fn a_failed_claude_command_reports_its_exit_code() {
        assert_eq!(
            claude_exit_code("Exit code 2\nls: cannot access 'src/does-not-exist'"),
            Some(2)
        );
        assert_eq!(
            claude_exit_code("Error: Exit code 127\nsh: nope: command not found"),
            Some(127)
        );
        assert_eq!(claude_exit_code("Exit code"), None);
        assert_eq!(claude_exit_code("exit code 2"), None);
        assert_eq!(
            tool_result_exit_code(true, &json!({"content": "Exit code 2\nls: cannot access"})),
            Some(2)
        );
        assert_eq!(
            tool_result_exit_code(true, &json!({"content": "the command failed"})),
            Some(1)
        );
        assert_eq!(
            tool_result_exit_code(false, &json!({"content": ""})),
            Some(0)
        );
    }

    #[test]
    fn a_subagent_result_becomes_its_row_detail() {
        assert_eq!(
            tool_result_text(&json!({"content": "  found the owner  "})),
            Some("found the owner".to_string())
        );
        assert_eq!(
            tool_result_text(&json!({
                "content": [{"type": "text", "text": "first"}, {"type": "text", "text": "second"}]
            })),
            Some("first second".to_string())
        );
        assert_eq!(tool_result_text(&json!({"content": ""})), None);
        assert_eq!(
            tool_result_text(&json!({"content": [{"type": "image"}]})),
            None
        );
    }

    #[test]
    fn a_tool_result_output_keeps_its_lines() {
        assert_eq!(
            tool_result_output(&json!({
                "content": [{"type": "text", "text": "one"}, {"type": "text", "text": "two"}]
            }))
            .as_deref(),
            Some("one\ntwo")
        );
        assert_eq!(
            tool_result_output(&json!({"content": "  plain  "})).as_deref(),
            Some("plain")
        );
        assert_eq!(tool_result_output(&json!({"content": ""})), None);
        assert_eq!(
            tool_result_output(&json!({"content": [{"type": "image"}]})),
            None
        );
    }

    #[test]
    fn subagent_source_prefers_the_task_name() {
        assert_eq!(subagent_source(None, None), None);
        assert_eq!(subagent_source(Some(""), Some("Explore")), None);
        assert_eq!(
            subagent_source(Some("toolu_parent"), None),
            Some("toolu_parent".to_string())
        );
        assert_eq!(
            subagent_source(Some("toolu_parent"), Some("Explore")),
            Some("Explore".to_string())
        );
    }

    #[test]
    fn question_response_resolves_a_stable_option_id() {
        let input = json!({
            "questions": [
                {
                    "question": "Pick one",
                    "options": [
                        { "label": "Alpha", "description": "First" },
                        { "label": "Beta", "description": "Second" }
                    ]
                }
            ]
        });
        let answers = vec![QuestionAnswer {
            id: "Pick one".into(),
            answers: vec!["option-1".into()],
        }];
        let response = question_response(&input, &answers);
        assert_eq!(
            response["updatedInput"]["answers"]["Pick one"],
            "Beta \u{2014} Second"
        );
    }

    use super::*;

    #[test]
    fn context_window_requires_one_agreed_value() {
        let one = serde_json::json!({
            "claude-opus-5-5[1m]": { "contextWindow": 1000000 }
        });
        assert_eq!(context_window_from_model_usage(Some(&one)), Some(1_000_000));
        let agreeing = serde_json::json!({
            "a": { "contextWindow": 200000 },
            "b": { "contextWindow": 200000 }
        });
        assert_eq!(
            context_window_from_model_usage(Some(&agreeing)),
            Some(200_000)
        );
        let mixed = serde_json::json!({
            "a": { "contextWindow": 200000 },
            "b": { "contextWindow": 1000000 }
        });
        assert_eq!(context_window_from_model_usage(Some(&mixed)), None);
        assert_eq!(context_window_from_model_usage(None), None);
        assert_eq!(
            context_window_from_model_usage(Some(&serde_json::json!({ "a": {} }))),
            None
        );
    }

    #[test]
    fn a_refusal_fallback_names_its_scope_and_model() {
        let session = json!({
            "type": "system",
            "subtype": "model_refusal_fallback",
            "scope": "session",
            "original_model": "claude-opus-5-5[1m]",
            "fallback_model": "claude-opus-4-8",
            "content": "Switched to Claude Opus 4.8"
        });
        assert_eq!(
            claude_refusal_fallback(&session, "claude-opus-5-5"),
            Some((
                "claude-opus-4-8".into(),
                true,
                Some("Switched to Claude Opus 4.8".into())
            ))
        );
        let local = json!({
            "type": "system",
            "subtype": "model_refusal_fallback",
            "scope": "local",
            "original_model": "claude-opus-5-5",
            "fallback_model": "claude-opus-4-8"
        });
        assert_eq!(
            claude_refusal_fallback(&local, "claude-opus-5-5").map(|(_, session, _)| session),
            Some(false)
        );
        let other_query = json!({
            "type": "system",
            "subtype": "model_refusal_fallback",
            "scope": "session",
            "original_model": "claude-sonnet-4-5",
            "fallback_model": "claude-opus-4-8"
        });
        assert_eq!(
            claude_refusal_fallback(&other_query, "claude-opus-5-5"),
            None
        );
        assert_eq!(
            claude_refusal_fallback(&json!({"type": "system", "subtype": "init"}), "m"),
            None
        );
    }

    async fn refusal_fallback_events(scope: &str) -> Vec<TurnEvent> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("spawned twice"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let (sender, receiver) = std::sync::mpsc::channel();
        let input = TurnStartInput {
            thread_id: "thread-fallback".into(),
            turn: 1,
            cwd: "/work".into(),
            model: "claude-opus-5-5".into(),
            effort: None,
            prompt: "hello".into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        };
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            for frame in [
                json!({
                    "type": "system",
                    "subtype": "model_refusal_fallback",
                    "scope": scope,
                    "original_model": "claude-opus-5-5",
                    "fallback_model": "claude-opus-4-8",
                    "content": "Switched to Claude Opus 4.8"
                }),
                json!({"type": "result", "result": "done"}),
            ] {
                server_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
            server_write.flush().await.unwrap();
        };
        let (result, ()) = tokio::join!(adapter.start_turn(input, None, sender), driver);
        result.unwrap();
        receiver.try_iter().collect()
    }

    #[tokio::test]
    async fn a_session_refusal_fallback_moves_the_thread_model() {
        let events = refusal_fallback_events("session").await;
        assert!(
            events.iter().any(
                |event| matches!(event, TurnEvent::ModelKept { model } if model == "claude-opus-4-8")
            ),
            "{events:?}"
        );
        assert!(
            events.iter().any(
                |event| matches!(event, TurnEvent::Notice { text } if text == "Switched to Claude Opus 4.8")
            ),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn a_local_refusal_fallback_keeps_the_thread_model() {
        let events = refusal_fallback_events("local").await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::ModelKept { .. })),
            "{events:?}"
        );
        assert!(
            events.iter().any(
                |event| matches!(event, TurnEvent::Notice { text } if text == "Switched to Claude Opus 4.8")
            ),
            "{events:?}"
        );
    }

    #[test]
    fn file_markers_become_document_blocks_and_path_text() {
        let root = tempfile::tempdir().unwrap();
        let pdf = root.path().join("report.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        let note = root.path().join("notes.txt");
        std::fs::write(&note, "notes").unwrap();
        let prompt = format!(
            "read these\n{}\n{}",
            crate::attachments::file_marker(&pdf),
            crate::attachments::file_marker(&note)
        );
        let message = ClaudeAdapter::user_message(&prompt, root.path()).unwrap();
        let content = message["message"]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "read these");
        let document = content
            .iter()
            .find(|block| block["type"] == "document")
            .expect("a PDF becomes a document block");
        assert_eq!(document["source"]["media_type"], "application/pdf");
        assert!(document["source"]["data"]
            .as_str()
            .unwrap()
            .starts_with("JVBERi0"));
        assert!(content.iter().any(|block| {
            block["type"] == "text"
                && block["text"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("Attached file:")
                && block["text"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("notes.txt")
        }));
    }

    #[test]
    fn a_write_names_a_creation_only_when_the_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("existing.txt"), "x").unwrap();
        assert_eq!(
            written_tool_label("Write", Some("new.txt"), Some(dir.path())),
            "created"
        );
        assert_eq!(
            written_tool_label("Write", Some("existing.txt"), Some(dir.path())),
            "Write"
        );
        assert_eq!(
            written_tool_label("Edit", Some("new.txt"), Some(dir.path())),
            "Edit"
        );
        assert_eq!(
            written_tool_label("Write", Some("/definitely/not/here.txt"), Some(dir.path())),
            "created"
        );
    }

    #[test]
    fn a_relative_pdf_marker_resolves_against_the_thread_cwd() {
        let root = tempfile::tempdir().unwrap();
        let pdf = root.path().join("report.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        let message = ClaudeAdapter::user_message("read\n[file: report.pdf]", root.path()).unwrap();
        let content = message["message"]["content"].as_array().unwrap();
        let document = content
            .iter()
            .find(|block| block["type"] == "document")
            .expect("the relative PDF becomes a document block");
        assert_eq!(document["source"]["media_type"], "application/pdf");
        assert!(document["source"]["data"]
            .as_str()
            .unwrap()
            .starts_with("JVBERi0"));
        assert!(!message.to_string().contains(root.path().to_str().unwrap()));
    }

    #[test]
    fn image_markers_become_base64_image_blocks() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("shot.png");
        std::fs::write(&image, b"png").unwrap();
        let prompt = format!(
            "describe this\n{}",
            crate::attachments::image_marker(&image)
        );
        let message = ClaudeAdapter::user_message(&prompt, root.path()).unwrap();
        let content = message["message"]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "describe this");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["type"], "base64");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "cG5n");
        assert!(!message.to_string().contains("[image: "));

        let image_only =
            ClaudeAdapter::user_message(&crate::attachments::image_marker(&image), root.path())
                .unwrap();
        let content = image_only["message"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "image");
        assert!(ClaudeAdapter::user_message("[image: /missing.png]", root.path()).is_err());
    }

    #[test]
    fn command_args_request_partial_stream_messages() {
        let input = TurnStartInput {
            turn: 1,
            thread_id: "t".into(),
            cwd: "/work".into(),
            model: "claude-sonnet-4-5".into(),
            effort: Some("max".into()),
            prompt: "p".into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        };
        let args = ClaudeAdapter::command_args(&input, None);
        assert!(args.contains(&"--include-partial-messages".to_string()));
        let effort = args
            .iter()
            .position(|arg| arg == "--effort")
            .expect("effort flag");
        assert_eq!(args[effort + 1], "max");
        assert!(args.contains(&"--output-format".to_string()));
        assert!(args.contains(&"stream-json".to_string()));

        let resumed = ClaudeAdapter::command_args(
            &input,
            Some(&NativeSessionRef {
                native_session_id: "s-1".into(),
                rollout_path: None,
            }),
        );
        let position = resumed
            .iter()
            .position(|arg| arg == "--resume")
            .expect("resume flag");
        assert_eq!(resumed[position + 1], "s-1");
        assert!(resumed.contains(&"--include-partial-messages".to_string()));
    }

    #[test]
    fn accept_always_grants_suggested_session_permissions() {
        let request = json!({
            "tool_use_id": "tool-1",
            "permission_suggestions": [
                {
                    "type": "addRules",
                    "rules": [{ "toolName": "Bash", "ruleContent": "ls" }],
                    "behavior": "allow",
                    "destination": "session"
                }
            ]
        });
        let tool_input = json!({ "command": "ls" });

        let always = permission_response(&request, &tool_input, ApprovalDecision::AcceptAlways);
        assert_eq!(always["behavior"], "allow");
        assert_eq!(always["decisionClassification"], "user_permanent");
        assert_eq!(always["toolUseID"], "tool-1");
        assert_eq!(always["updatedInput"], tool_input);
        assert_eq!(
            always["updatedPermissions"],
            request["permission_suggestions"]
        );

        let once = permission_response(&request, &tool_input, ApprovalDecision::Accept);
        assert_eq!(once["decisionClassification"], "user_temporary");
        assert!(once.get("updatedPermissions").is_none());

        let denied = permission_response(&request, &tool_input, ApprovalDecision::Deny);
        assert_eq!(denied["behavior"], "deny");
        assert_eq!(denied["decisionClassification"], "user_reject");
        assert_eq!(denied["message"], "User declined tool execution.");
    }

    #[test]
    fn a_goal_check_in_names_the_objective_and_reason() {
        assert_eq!(
            claude_goal_check_feedback(
                "Goal check-in: «ship the parser» is still active, and tests are still failing."
            ),
            Some((
                "ship the parser".to_string(),
                "Tests are still failing.".to_string()
            ))
        );
        // The `. ` form trims one trailing colon or period, then capitalizes.
        assert_eq!(
            claude_goal_check_feedback(
                "Goal check-in: «ship the parser» is still active. evaluation has been deferred for 89 min"
            ),
            Some((
                "ship the parser".to_string(),
                "Evaluation has been deferred for 89 min.".to_string()
            ))
        );
        // Only the header line's reason is kept.
        assert_eq!(
            claude_goal_check_feedback(
                "Goal check-in: «ship the parser» is still active, and wait:\nextra details"
            ),
            Some(("ship the parser".to_string(), "Wait.".to_string()))
        );
        // A check-in without a reason or with the wrong shape is not a check.
        assert_eq!(
            claude_goal_check_feedback("Goal check-in: «ship the parser» is still active, and   "),
            None
        );
        assert_eq!(
            claude_goal_check_feedback("Goal check-in: «ship the parser» is still active"),
            None
        );
        assert_eq!(
            claude_goal_check_feedback("Goal check-in: «» is still active, and waiting"),
            None
        );
        assert_eq!(claude_goal_check_feedback("Goal check-in: ship it"), None);
        // The header phrase can appear inside the objective itself.
        assert_eq!(
            claude_goal_check_feedback(
                "Goal check-in: «explain » is still active syntax» is still active, and tests fail."
            ),
            Some((
                "explain » is still active syntax".to_string(),
                "Tests fail.".to_string()
            ))
        );
    }

    #[test]
    fn stop_hook_feedback_becomes_a_goal_check_unless_another_hook_rode_along() {
        assert_eq!(
            claude_goal_check_feedback(
                "Stop hook feedback:\n[ship the parser]: tests are still failing\nfix them"
            ),
            Some((
                "ship the parser".to_string(),
                "tests are still failing\nfix them".to_string()
            ))
        );
        assert_eq!(
            claude_goal_check_feedback("Stop hook feedback:\n[ship the parser]:   "),
            None
        );
        assert_eq!(
            claude_goal_check_feedback("Stop hook feedback:\nplain text"),
            None
        );
        assert_eq!(
            claude_goal_check_feedback("Stop hook feedback:\n[]: plain"),
            None
        );
        // A second hook's `[label]: ` line means this is not this goal's check alone.
        assert_eq!(
            claude_goal_check_feedback(
                "Stop hook feedback:\n[ship the parser]: tests fail\n[lint]: fix warnings"
            ),
            None
        );
        // A blank first reason line does not hide a second hook.
        assert_eq!(
            claude_goal_check_feedback(
                "Stop hook feedback:\n[ship the parser]: \n[lint]: fix warnings"
            ),
            None
        );
        // Brackets inside the objective stay part of the label.
        assert_eq!(
            claude_goal_check_feedback("Stop hook feedback:\n[[P1] ship the parser]: tests fail"),
            Some(("[P1] ship the parser".to_string(), "tests fail".to_string()))
        );
        assert_eq!(
            claude_goal_check_feedback(
                "Stop hook feedback:\n[ship the par… [+100 chars]]: tests fail"
            ),
            Some((
                "ship the par… [+100 chars]".to_string(),
                "tests fail".to_string()
            ))
        );
        assert_eq!(
            claude_goal_check_feedback("Stop hook feedback:\n[ship [urgent]: parser]: tests fail"),
            Some((
                "ship [urgent]: parser".to_string(),
                "tests fail".to_string()
            ))
        );
        // An unbalanced bracket in the objective still finds the outer close.
        assert_eq!(
            claude_goal_check_feedback("Stop hook feedback:\n[use [x]: tests fail"),
            Some(("use [x".to_string(), "tests fail".to_string()))
        );
    }

    async fn goal_check_events(frames: Vec<Value>) -> Vec<TurnEvent> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("spawned twice"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let (sender, receiver) = std::sync::mpsc::channel();
        let input = TurnStartInput {
            thread_id: "thread-goal-check".into(),
            turn: 1,
            cwd: "/work".into(),
            model: "claude-sonnet-4-5".into(),
            effort: None,
            prompt: "hello".into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        };
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            for frame in frames {
                server_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
            server_write
                .write_all(b"{\"type\":\"result\",\"result\":\"done\"}\n")
                .await
                .unwrap();
            server_write.flush().await.unwrap();
        };
        let (result, ()) = tokio::join!(adapter.start_turn(input, None, sender), driver);
        result.unwrap();
        receiver.try_iter().collect()
    }

    #[tokio::test]
    async fn injected_goal_check_frames_become_one_goal_check_event() {
        let check_in = json!({
            "type": "user",
            "isSynthetic": true,
            "message": {
                "role": "user",
                "content": [{
                    "type": "text",
                    "text": "Goal check-in: «ship the parser» is still active, and tests are still failing."
                }]
            }
        });
        let stop_hook = json!({
            "type": "user",
            "isMeta": true,
            "message": {
                "role": "user",
                "content": "Stop hook feedback:\n[ship the parser]: coverage is below target"
            }
        });
        let events = goal_check_events(vec![check_in, stop_hook]).await;
        let checks: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::GoalCheck { objective, reason } => {
                    Some((objective.as_str(), reason.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            checks,
            vec![
                ("ship the parser", "Tests are still failing."),
                ("ship the parser", "coverage is below target"),
            ]
        );
    }

    #[tokio::test]
    async fn goal_check_frames_must_be_injected_single_text_root_frames() {
        let plain_user = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{
                    "type": "text",
                    "text": "Goal check-in: «ship the parser» is still active, and tests are still failing."
                }]
            }
        });
        let multi_block = json!({
            "type": "user",
            "isMeta": true,
            "message": {
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": "Goal check-in: «ship the parser» is still active, and tests are still failing."
                    },
                    {"type": "text", "text": "second block"}
                ]
            }
        });
        let child_frame = json!({
            "type": "user",
            "isMeta": true,
            "parent_tool_use_id": "tool-1",
            "message": {
                "role": "user",
                "content": [{
                    "type": "text",
                    "text": "Goal check-in: «ship the parser» is still active, and tests are still failing."
                }]
            }
        });
        let tool_result = json!({
            "type": "user",
            "isMeta": true,
            "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "tool-1",
                    "content": "Goal check-in: «ship the parser» is still active, and tests are still failing."
                }]
            }
        });
        let events =
            goal_check_events(vec![plain_user, multi_block, child_frame, tool_result]).await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::GoalCheck { .. })),
            "{events:?}"
        );
    }

    async fn prompt_suggestion_events(
        frames: Vec<Value>,
        prompt_suggestions: bool,
        prompt: &str,
        keep_open: bool,
    ) -> (std::time::Duration, Vec<TurnEvent>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("spawned twice"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let (sender, receiver) = std::sync::mpsc::channel();
        let input = TurnStartInput {
            thread_id: "thread-prompt-suggestion".into(),
            turn: 1,
            cwd: "/work".into(),
            model: "claude-sonnet-4-5".into(),
            effort: None,
            prompt: prompt.into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions,
        };
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            let _ = server_read.read_line(&mut line).await;
            for frame in frames {
                let _ = server_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await;
            }
            let _ = server_write.flush().await;
            if keep_open {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        };
        let turn = async {
            let started = std::time::Instant::now();
            let result = adapter.start_turn(input, None, sender).await;
            (result, started.elapsed())
        };
        let ((result, elapsed), ()) = tokio::join!(turn, driver);
        result.unwrap();
        (elapsed, receiver.try_iter().collect())
    }

    fn prompt_suggestion_texts(events: &[TurnEvent]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::PromptSuggestion { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn prompt_suggestion_flag_is_added_only_when_enabled() {
        let base = TurnStartInput {
            thread_id: "t".into(),
            turn: 1,
            cwd: "/work".into(),
            model: "claude-sonnet-4-5".into(),
            effort: None,
            prompt: "p".into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        };
        assert!(
            !ClaudeAdapter::command_args(&base, None).contains(&"--prompt-suggestions".to_string())
        );
        let mut enabled = base.clone();
        enabled.prompt_suggestions = true;
        let args = ClaudeAdapter::command_args(&enabled, None);
        let position = args
            .iter()
            .position(|arg| arg == "--prompt-suggestions")
            .expect("flag");
        assert_eq!(args[position + 1], "true");
    }

    #[tokio::test]
    async fn a_prompt_suggestion_after_the_result_is_emitted_trimmed() {
        let (_, events) = prompt_suggestion_events(
            vec![
                json!({"type": "result", "result": "done"}),
                json!({"type": "prompt_suggestion", "suggestion": "  add tests for subtract  "}),
            ],
            true,
            "add subtract()",
            false,
        )
        .await;
        assert_eq!(
            prompt_suggestion_texts(&events),
            vec!["add tests for subtract"]
        );
    }

    #[tokio::test]
    async fn a_prompt_suggestion_is_not_read_when_the_option_is_off() {
        let (_, events) = prompt_suggestion_events(
            vec![
                json!({"type": "result", "result": "done"}),
                json!({"type": "prompt_suggestion", "suggestion": "add tests"}),
            ],
            false,
            "add subtract()",
            false,
        )
        .await;
        assert!(prompt_suggestion_texts(&events).is_empty());
    }

    #[tokio::test]
    async fn a_blank_or_echoed_prompt_suggestion_is_not_emitted() {
        let (_, blank) = prompt_suggestion_events(
            vec![
                json!({"type": "result", "result": "done"}),
                json!({"type": "prompt_suggestion", "suggestion": "..."}),
            ],
            true,
            "add subtract()",
            false,
        )
        .await;
        assert!(prompt_suggestion_texts(&blank).is_empty());
        let (_, echoed) = prompt_suggestion_events(
            vec![
                json!({"type": "result", "result": "done"}),
                json!({"type": "prompt_suggestion", "suggestion": "add subtract()"}),
            ],
            true,
            "add subtract()",
            false,
        )
        .await;
        assert!(prompt_suggestion_texts(&echoed).is_empty());
    }

    #[tokio::test]
    async fn a_turn_settles_when_no_suggestion_follows_the_result() {
        let (elapsed, events) = prompt_suggestion_events(
            vec![json!({"type": "result", "result": "done"})],
            true,
            "add subtract()",
            true,
        )
        .await;
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "the bounded wait releases the turn in {elapsed:?}"
        );
        assert!(prompt_suggestion_texts(&events).is_empty());
    }

    fn write_skill(cwd: &Path, name: &str, frontmatter: &str) {
        let dir = cwd.join(".claude").join("skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\n{frontmatter}---\nBody.\n"),
        )
        .unwrap();
    }

    fn hooks_skill(name: &str) -> String {
        format!("{name}-guard")
    }

    fn session_turn(cwd: &str, turn: i64, prompt: &str) -> TurnStartInput {
        TurnStartInput {
            thread_id: "thread-session-hooks".into(),
            turn,
            cwd: cwd.to_string(),
            model: "claude-sonnet-4-5".into(),
            effort: None,
            prompt: prompt.into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        }
    }

    fn session_ref() -> Option<NativeSessionRef> {
        Some(NativeSessionRef {
            native_session_id: "session-hooks".into(),
            rollout_path: None,
        })
    }

    fn result_frame(text: &str) -> Value {
        json!({
            "type": "result",
            "result": text,
            "session_id": "session-hooks",
            "usage": {"input_tokens": 1, "output_tokens": 1},
        })
    }

    /// One fake Claude process: reads a user message, answers with `first`,
    /// then reads the next message and answers with `second` when asked.
    /// A spawner holding a single pair fails on a second spawn.
    async fn run_two_turns(
        project: &Path,
        first_prompt: &str,
        second_prompt: &str,
        second_model: Option<&str>,
    ) -> (bool, Vec<TurnEvent>, Vec<TurnEvent>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawned = Arc::new(AtomicBool::new(false));
        let spawner: ClaudeSpawner = {
            let spawned = spawned.clone();
            Arc::new(move |_, _| {
                spawned.store(true, Ordering::Relaxed);
                slot.lock()
                    .unwrap()
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("the kept process was not reused"))
            })
        };
        let mut adapter = ClaudeAdapter::new(spawner);
        let cwd = project.to_string_lossy().to_string();
        let mut second = session_turn(&cwd, 2, second_prompt);
        if let Some(model) = second_model {
            second.model = model.to_string();
        }
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("first");
            if server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .is_err()
            {
                return;
            }
            let _ = server_write.flush().await;
            line.clear();
            // A closed process reads EOF here; a kept process gets the next message.
            if server_read.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let frame = result_frame("second");
            let _ = server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await;
            let _ = server_write.flush().await;
        };
        let turns = async {
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(session_turn(&cwd, 1, first_prompt), None, sender)
                .await
                .unwrap();
            let first: Vec<TurnEvent> = receiver.try_iter().collect();
            let (sender, receiver) = std::sync::mpsc::channel();
            let second_result = adapter.start_turn(second, session_ref(), sender).await;
            let second_events: Vec<TurnEvent> = receiver.try_iter().collect();
            (second_result.is_ok(), first, second_events)
        };
        let ((ok, first, second), ()) = tokio::join!(turns, driver);
        (ok, first, second)
    }

    fn completed_text(events: &[TurnEvent]) -> Option<&str> {
        events.iter().find_map(|event| match event {
            TurnEvent::TurnCompleted { final_text, .. } => Some(final_text.as_str()),
            _ => None,
        })
    }

    #[tokio::test]
    async fn a_skill_with_session_hooks_keeps_its_claude_process_for_the_next_turn() {
        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-keep");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (ok, first, second) =
            run_two_turns(project.path(), &format!("/{guard}"), "next", None).await;
        assert!(ok);
        assert_eq!(completed_text(&first), Some("first"));
        assert_eq!(completed_text(&second), Some("second"));
    }

    #[tokio::test]
    async fn a_plain_skill_does_not_keep_its_process() {
        let project = tempfile::tempdir().unwrap();
        write_skill(project.path(), "hooks-plain", "");
        let (ok, first, second) = run_two_turns(project.path(), "/hooks-plain", "next", None).await;
        assert!(!ok, "a plain skill must not reuse the process");
        assert_eq!(completed_text(&first), Some("first"));
        assert!(completed_text(&second).is_none(), "{second:?}");
    }

    #[tokio::test]
    async fn a_forked_skill_does_not_keep_its_process() {
        let project = tempfile::tempdir().unwrap();
        write_skill(
            project.path(),
            "hooks-forked",
            "context: fork\nhooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (ok, first, _second) =
            run_two_turns(project.path(), "/hooks-forked", "next", None).await;
        assert!(!ok, "a forked skill's hooks end with its agent");
        assert_eq!(completed_text(&first), Some("first"));
    }

    #[tokio::test]
    async fn a_changed_model_does_not_reuse_the_kept_process() {
        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-model");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (ok, _first, _second) = run_two_turns(
            project.path(),
            &format!("/{guard}"),
            "next",
            Some("claude-opus-4-8"),
        )
        .await;
        assert!(!ok, "a model switch starts a fresh process");
    }

    #[tokio::test]
    async fn a_skill_tool_call_with_hooks_keeps_its_process() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-tool");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("the kept process was not reused"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let cwd = project.path().to_string_lossy().to_string();
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            for frame in [
                json!({
                    "type": "assistant",
                    "session_id": "session-hooks",
                    "message": {"content": [{
                        "type": "tool_use",
                        "id": "skill-1",
                        "name": "Skill",
                        "input": {"skill": guard},
                    }]},
                }),
                json!({
                    "type": "user",
                    "session_id": "session-hooks",
                    "message": {"content": [{
                        "type": "tool_result",
                        "tool_use_id": "skill-1",
                        "content": "ok",
                    }]},
                }),
                result_frame("first"),
            ] {
                server_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
            server_write.flush().await.unwrap();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("second");
            server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            server_write.flush().await.unwrap();
        };
        let turns = async {
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(session_turn(&cwd, 1, "run the guard"), None, sender)
                .await
                .unwrap();
            let first: Vec<TurnEvent> = receiver.try_iter().collect();
            let (sender, receiver) = std::sync::mpsc::channel();
            let second = adapter.start_turn(session_turn(&cwd, 2, "next"), session_ref(), sender);
            let second_result = second.await;
            let second: Vec<TurnEvent> = receiver.try_iter().collect();
            (second_result.is_ok(), first, second)
        };
        let ((ok, first, second), ()) = tokio::join!(turns, driver);
        assert!(ok, "the Skill tool call kept the process");
        assert_eq!(completed_text(&first), Some("first"));
        assert_eq!(completed_text(&second), Some("second"));
    }

    #[tokio::test]
    async fn a_failed_skill_tool_call_does_not_keep_its_process() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-tool-fail");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("the failed skill call kept the process"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let cwd = project.path().to_string_lossy().to_string();
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            for frame in [
                json!({
                    "type": "assistant",
                    "session_id": "session-hooks",
                    "message": {"content": [{
                        "type": "tool_use",
                        "id": "skill-1",
                        "name": "Skill",
                        "input": {"skill": guard},
                    }]},
                }),
                json!({
                    "type": "user",
                    "session_id": "session-hooks",
                    "message": {"content": [{
                        "type": "tool_result",
                        "tool_use_id": "skill-1",
                        "content": "unknown skill",
                        "is_error": true,
                    }]},
                }),
                result_frame("first"),
            ] {
                server_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
            server_write.flush().await.unwrap();
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        let turn = adapter.start_turn(session_turn(&cwd, 1, "run the guard"), None, sender);
        let (result, ()) = tokio::join!(turn, driver);
        result.unwrap();
        let first: Vec<TurnEvent> = receiver.try_iter().collect();
        assert_eq!(completed_text(&first), Some("first"));
        let (sender, _receiver) = std::sync::mpsc::channel();
        let second = adapter.start_turn(session_turn(&cwd, 2, "next"), session_ref(), sender);
        assert!(
            second.await.is_err(),
            "a failed skill call must not reuse the process"
        );
    }

    #[tokio::test]
    async fn a_late_prompt_suggestion_does_not_end_the_next_turn() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-suggestion");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("the kept process was not reused"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let cwd = project.path().to_string_lossy().to_string();
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("first");
            server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            server_write.flush().await.unwrap();
            server_read.read_line(&mut line).await.unwrap();
            for frame in [
                json!({"type": "prompt_suggestion", "suggestion": "stale suggestion"}),
                result_frame("second"),
            ] {
                server_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
            server_write.flush().await.unwrap();
        };
        let turns = async {
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(session_turn(&cwd, 1, &format!("/{guard}")), None, sender)
                .await
                .unwrap();
            let _first: Vec<TurnEvent> = receiver.try_iter().collect();
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(session_turn(&cwd, 2, "next"), session_ref(), sender)
                .await
                .unwrap();
            let second: Vec<TurnEvent> = receiver.try_iter().collect();
            second
        };
        let (second, ()) = tokio::join!(turns, driver);
        assert_eq!(
            completed_text(&second),
            Some("second"),
            "a suggestion buffered from the previous turn must not end this turn: {second:?}"
        );
    }

    #[tokio::test]
    async fn a_kept_process_for_one_thread_survives_another_threads_turn() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-threads");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (first_halves, first_read, mut first_write) = crate::adapters::duplex_halves(64 * 1024);
        let (second_halves, second_read, mut second_write) =
            crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(vec![first_halves, second_halves]));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            let mut slot = slot.lock().unwrap();
            if slot.is_empty() {
                return Err(anyhow::anyhow!("a kept thread's process was not reused"));
            }
            Ok(slot.remove(0))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let cwd = project.path().to_string_lossy().to_string();
        let thread_turn = |thread: &str, turn: i64, prompt: &str| TurnStartInput {
            thread_id: thread.into(),
            turn,
            cwd: cwd.clone(),
            model: "claude-sonnet-4-5".into(),
            effort: None,
            prompt: prompt.into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        };
        let first_driver = async move {
            let mut server_read = tokio::io::BufReader::new(first_read);
            let mut line = String::new();
            for text in ["first", "second"] {
                server_read.read_line(&mut line).await.unwrap();
                line.clear();
                let frame = result_frame(text);
                first_write
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
                first_write.flush().await.unwrap();
            }
        };
        let second_driver = async move {
            let mut server_read = tokio::io::BufReader::new(second_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("other");
            second_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            second_write.flush().await.unwrap();
        };
        let turns = async {
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(
                    thread_turn("thread-a", 1, &format!("/{guard}")),
                    None,
                    sender,
                )
                .await
                .unwrap();
            let first: Vec<TurnEvent> = receiver.try_iter().collect();
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(thread_turn("thread-b", 1, "hello"), None, sender)
                .await
                .unwrap();
            let other: Vec<TurnEvent> = receiver.try_iter().collect();
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(
                    thread_turn("thread-a", 2, "next"),
                    Some(NativeSessionRef {
                        native_session_id: "session-hooks".into(),
                        rollout_path: None,
                    }),
                    sender,
                )
                .await
                .unwrap();
            let second: Vec<TurnEvent> = receiver.try_iter().collect();
            (first, other, second)
        };
        let ((first, other, second), (), ()) = tokio::join!(turns, first_driver, second_driver);
        assert_eq!(completed_text(&first), Some("first"));
        assert_eq!(completed_text(&other), Some("other"));
        assert_eq!(completed_text(&second), Some("second"));
    }

    #[tokio::test]
    async fn a_steered_skill_with_hooks_keeps_the_process() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-steer");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("the kept process was not reused"))
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let steer = adapter.steer_handle().expect("claude steers");
        let cwd = project.path().to_string_lossy().to_string();
        let (ready, waiting) = tokio::sync::oneshot::channel::<()>();
        let driver = async move {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            let _ = ready.send(());
            line.clear();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("first");
            server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            server_write.flush().await.unwrap();
            line.clear();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("second");
            server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            server_write.flush().await.unwrap();
        };
        let turns = async {
            let (sender, receiver) = std::sync::mpsc::channel();
            let turn = adapter.start_turn(session_turn(&cwd, 1, "hello"), None, sender);
            let steered = async {
                waiting.await.unwrap();
                steer(SteerRequest {
                    thread_id: "thread-session-hooks".into(),
                    turn: 1,
                    text: format!("/{guard}"),
                })
                .await
            };
            let (result, outcome) = tokio::join!(turn, steered);
            result.unwrap();
            assert_eq!(outcome, SteerOutcome::Delivered);
            let first: Vec<TurnEvent> = receiver.try_iter().collect();
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(session_turn(&cwd, 2, "next"), session_ref(), sender)
                .await
                .unwrap();
            let second: Vec<TurnEvent> = receiver.try_iter().collect();
            (first, second)
        };
        let ((first, second), ()) = tokio::join!(turns, driver);
        assert_eq!(completed_text(&first), Some("first"));
        assert_eq!(completed_text(&second), Some("second"));
    }

    #[tokio::test]
    async fn a_failed_respawn_after_a_stale_pin_clears_the_turn_state() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let project = tempfile::tempdir().unwrap();
        let guard = hooks_skill("hooks-stale");
        write_skill(
            project.path(),
            &guard,
            "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n",
        );
        let (halves, server_read, mut server_write) = crate::adapters::duplex_halves(64 * 1024);
        let slot = Arc::new(std::sync::Mutex::new(Some(halves)));
        let spawner: ClaudeSpawner = Arc::new(move |_, _| {
            slot.lock().unwrap().take().ok_or_else(|| {
                anyhow::anyhow!("no kept process was reused and no fresh one spawned")
            })
        });
        let mut adapter = ClaudeAdapter::new(spawner);
        let cwd = project.path().to_string_lossy().to_string();
        let first = async {
            let mut server_read = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            server_read.read_line(&mut line).await.unwrap();
            let frame = result_frame("first");
            server_write
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            server_write.flush().await.unwrap();
            // Dropping the server halves closes the kept process's write side.
        };
        let turns = async {
            let (sender, receiver) = std::sync::mpsc::channel();
            adapter
                .start_turn(session_turn(&cwd, 1, &format!("/{guard}")), None, sender)
                .await
                .unwrap();
            let events: Vec<TurnEvent> = receiver.try_iter().collect();
            completed_text(&events).map(str::to_string)
        };
        let (text, ()) = tokio::join!(turns, first);
        assert_eq!(text.as_deref(), Some("first"));

        let (sender, _receiver) = std::sync::mpsc::channel();
        let result = adapter
            .start_turn(session_turn(&cwd, 2, "next"), session_ref(), sender)
            .await;
        assert!(result.is_err(), "a dead pin and a failed spawn must fail");
        assert!(
            adapter.active_turn.lock().await.is_none(),
            "a failed turn must clear its active turn"
        );
        assert!(
            !adapter
                .active_tools
                .lock()
                .await
                .contains_key("thread-session-hooks"),
            "a failed turn must clear its active tools"
        );
    }
}
