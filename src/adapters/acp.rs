use anyhow::Result;
use async_trait::async_trait;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Mutex as AsyncMutex};

use crate::adapters::{
    emit_tool_started, running_background_tasks, standard_approval_choices, tool_input_json,
    AdapterLifecycle, AdapterState, AdapterTurnGuard, BackgroundOutcome, BackgroundTask,
    BackgroundTaskKind, BatonAdapter, LateTurnEventSender, LineReader, LineWriter, ModelListInput,
    RetryKind, TransportHalves, TurnEvent, TurnEventSender, TurnStartInput, WakeTurnInput,
    WakeTurnSender,
};
use crate::config::auth_signature;
use crate::models::{antigravity_model_family, antigravity_model_level};
use crate::types::{
    ApprovalChoice, ApprovalDecision, GoalStatus, NativeSessionRef, PermissionMode, ProviderId,
    QuestionAnswer, QuestionOption, QuestionPrompt, RateLimitInfo, RateLimitWindow, TurnUsage,
};

/// One frame the ACP reader hands to the turn loop. `PromptReplied` marks the
/// reader's position at a prompt response: every update before it belongs to
/// the open prompt and every update after it arrived once the prompt replied.
enum AcpNotification {
    Update { method: String, params: Value },
    PromptReplied(u32),
}

struct AcpRuntime {
    reader: AsyncMutex<Box<dyn LineReader>>,
    writer: AsyncMutex<Box<dyn LineWriter>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Result<Value, String>>>>,
    open_prompts: Mutex<HashMap<u32, OpenPrompt>>,
    alive: AtomicBool,
    exit: tokio::sync::watch::Sender<bool>,
    notifications: tokio::sync::mpsc::UnboundedSender<AcpNotification>,
    current_emit: AsyncMutex<Option<TurnEventSender>>,
    active_session: AsyncMutex<Option<String>>,
    session_cwd: AsyncMutex<Option<PathBuf>>,
    /// The initialize handshake and its one-time authenticate run once per
    /// process, not once per turn.
    initialized: AtomicBool,
    /// A session opened before the first turn. The next turn for this cwd
    /// consumes it instead of paying `session/new` on the critical path.
    warm_session: AsyncMutex<Option<WarmSession>>,
    /// The latest announced tool call per id, so an id-only permission card
    /// can name the tool and show its arguments.
    tool_calls: Mutex<HashMap<String, Value>>,
}

#[derive(Debug, Clone)]
struct OpenPrompt {
    session_id: String,
    cwd: PathBuf,
}

#[derive(Debug, Clone)]
struct WarmSession {
    cwd: String,
    session_id: String,
}

const ACP_CLIENT_FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;
const ANTIGRAVITY_SETTLE_GRACE: Duration = Duration::from_secs(10);
/// A detached command can outlive the turn that started it. The agent's reply
/// is the logical turn end, so a roster entry that never exits must not hold
/// the turn open forever.
const DEFAULT_BACKGROUND_HOLD_GRACE: Duration = Duration::from_secs(30);

fn background_hold_grace(fallback: Duration) -> Duration {
    std::env::var("BATON_ACP_BACKGROUND_HOLD_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or(fallback)
}

/// A model may pause this long between frames mid-reply before a self-started
/// turn is inferred over.
const WAKE_QUIET: Duration = Duration::from_secs(20);
/// A running call may be a slow command; past this the call continues as a
/// background task and the wake turn settles.
const WAKE_CALL_QUIET: Duration = Duration::from_secs(120);
/// Frames that trail a Stop are the stopped work's, not new work.
const WAKE_STOP_GRACE: Duration = Duration::from_secs(5);

fn wake_timer(name: &str, fallback: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(fallback)
}
const ANTIGRAVITY_STEP_MAX_BYTES: i64 = 1024 * 1024;
const ANTIGRAVITY_PLANNER_RESPONSE: i64 = 15;
const ANTIGRAVITY_PLANNER_STEP_FIELD: u64 = 20;
const ANTIGRAVITY_PLANNER_TOOL_CALL_FIELD: u64 = 7;
const ANTIGRAVITY_STEP_DONE: i64 = 3;

pub type HalvesSpawner = Arc<dyn Fn(&[(String, String)]) -> Result<TransportHalves> + Send + Sync>;

/// Clears the live event sender on every exit path, including an error before
/// the prompt exists. A leaked sender clone makes the engine's forwarder wait
/// forever for a turn that already failed.
struct EmitScope {
    runtime: Arc<AcpRuntime>,
}

impl EmitScope {
    async fn set(runtime: &Arc<AcpRuntime>, emit: TurnEventSender) -> Self {
        *runtime.current_emit.lock().await = Some(emit);
        Self {
            runtime: runtime.clone(),
        }
    }
}

impl Drop for EmitScope {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.runtime.current_emit.try_lock() {
            *slot = None;
        }
    }
}

/// Background state the idle pump keeps for one session: its roster and the
/// late sender that reaches the thread which owns that session.
struct SessionBackground {
    thread_id: String,
    terminals: HashMap<String, String>,
    exited: HashSet<String>,
    tasks: Vec<BackgroundTask>,
    late: LateTurnEventSender,
}

/// What the idle background pump hands back to the next turn: the rosters it
/// kept up to date while no turn was open, the session metadata it buffered
/// for the pre-prompt drain, and the runtime generation it watched.
struct IdleBackgroundRestore {
    generation: u64,
    sessions: HashMap<String, SessionBackground>,
    deferred: HashMap<String, Vec<Value>>,
    /// Self-started updates the pump took off the channel when it woke.
    wake_updates: Vec<(String, Value)>,
}

/// What an idle pump starts with: the notification receiver and the rosters
/// the settled turns left behind.
struct IdleBackgroundSeed {
    receiver: tokio::sync::mpsc::UnboundedReceiver<AcpNotification>,
    sessions: HashMap<String, SessionBackground>,
    deferred: HashMap<String, Vec<Value>>,
    wake_updates: Vec<(String, Value)>,
    wake: Arc<AtomicBool>,
    wake_thread: Arc<Mutex<Option<String>>>,
    wake_sender: Option<WakeTurnSender>,
    /// When the last turn ended on Stop; frames that trail it open no wake
    /// turn while the stop grace holds.
    stopped_at: Arc<Mutex<Option<Instant>>>,
    stop_grace: Duration,
}

/// The notification receiver and rosters an idle pump returns when it stops.
struct IdleBackgroundState {
    receiver: tokio::sync::mpsc::UnboundedReceiver<AcpNotification>,
    sessions: HashMap<String, SessionBackground>,
    deferred: HashMap<String, Vec<Value>>,
    wake_updates: Vec<(String, Value)>,
}

struct IdleBackgroundPump {
    generation: u64,
    stop: tokio::sync::oneshot::Sender<()>,
    handle: tokio::task::JoinHandle<IdleBackgroundState>,
    /// Set by the pump when it stops on a self-started update, so the engine
    /// can ask whether a wake turn is pending without locking the adapter.
    wake: Arc<AtomicBool>,
    wake_thread: Arc<Mutex<Option<String>>>,
}

/// Protocol quirks a particular ACP harness needs. Built-in adapters and
/// unnamed configured agents follow the generic path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcpDialect {
    Generic,
    Kimi,
    OpenCode,
}

impl AcpDialect {
    fn for_key(key: &crate::types::ProviderKey) -> Self {
        Self::for_agent(key, "")
    }

    fn for_agent(key: &crate::types::ProviderKey, command: &str) -> Self {
        if has_key_token(key, "kimi") || has_command_token(command, "kimi") {
            Self::Kimi
        } else if has_key_token(key, "opencode") || has_command_token(command, "opencode") {
            Self::OpenCode
        } else {
            Self::Generic
        }
    }

    /// Kimi closes each unprompted turn with a usage report instead of an
    /// idle state or a prompt response.
    fn usage_ends_turn(self) -> bool {
        matches!(self, Self::Kimi)
    }

    /// Kimi drops a detached call's result after its prompt settled, and
    /// OpenCode settles a backgrounded shell when its wake turn ends, so the
    /// previous turn's wake-pinned roster settles when a wake turn ends.
    fn wake_settles_background_tasks(self) -> bool {
        matches!(self, Self::Kimi | Self::OpenCode)
    }
}

fn has_key_token(key: &crate::types::ProviderKey, token: &str) -> bool {
    has_token(key.as_str(), token)
}

fn has_command_token(command: &str, token: &str) -> bool {
    let leaf = Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command);
    has_token(leaf, token)
}

fn has_token(value: &str, token: &str) -> bool {
    value
        .to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|part| part == token)
}

pub struct AcpAdapter {
    /// The stored name this adapter answers to.
    key: crate::types::ProviderKey,
    /// The built-in harness whose protocol quirks apply, when this adapter is
    /// one. A configured agent keeps `None` and uses `dialect`.
    builtin: Option<ProviderId>,
    /// Harness-specific wake-turn behavior for a configured agent.
    dialect: AcpDialect,
    spawner: HalvesSpawner,
    runtime: Arc<AsyncMutex<Option<Arc<AcpRuntime>>>>,
    notification_receiver: Option<tokio::sync::mpsc::UnboundedReceiver<AcpNotification>>,
    next_id: Arc<AtomicU32>,
    auth_signature: Arc<Mutex<Option<String>>>,
    /// The last mode Baton knows for each session. This survives an ACP
    /// runtime restart, so a new process cannot forget a permissive mode.
    session_modes: Mutex<HashMap<String, String>>,
    /// The thinking-level config option each session advertises. The id
    /// differs by agent version (thinking_level today), so it is read from the
    /// session/new response instead of being assumed.
    session_effort_options: Mutex<HashMap<String, EffortOption>>,
    /// The model config option each session advertises. A set_config_option
    /// response reports the value the agent kept, which is the only way to see
    /// a pick the agent declined.
    session_model_options: Mutex<HashMap<String, SessionModelOption>>,
    /// Antigravity reads account quota through a separate CLI subcommand.
    antigravity_usage: Option<crate::antigravity_usage::AntigravityUsageProbe>,
    /// Antigravity writes each turn to a native SQLite trajectory under this profile.
    antigravity_profile: Option<PathBuf>,
    /// agy's per-process ACP log, when the launch names one. A full disk can
    /// stop the log before the abort, so the tail is the diagnostic source.
    antigravity_log: Option<PathBuf>,
    /// How long a silent prompt may stay open after a reply-closing usage update.
    antigravity_settle_grace: Duration,
    /// How long a turn may stay open after the agent said it is done while a
    /// background roster entry has not exited. The roster rows stay under the
    /// thread when the hold expires; the turn itself must settle.
    background_hold_grace: Duration,
    /// Grok reads plan usage from the CLI billing proxy with its stored login.
    grok_usage: Option<crate::grok_usage::GrokUsageProbe>,
    /// Cursor reads plan usage from its dashboard summary.
    cursor_usage: Option<crate::cursor_usage::CursorUsageProbe>,
    /// Advertise the session promptSuggestions capability at initialize and
    /// accept prompt_suggestions_update notifications. Fixed when the adapter
    /// is built, so a config change applies to the next process.
    prompt_suggestions: bool,
    /// The runtime's late event sender for the most recent turn, so a roster
    /// that outlives the turn can still reach the TUI.
    late_event_sender: Option<LateTurnEventSender>,
    /// Signals the runtime when self-started work arrives while idle.
    wake_sender: Option<WakeTurnSender>,
    /// How long a silent self-started turn may stay open, and the longer
    /// grace while a tool call is still running.
    wake_quiet: Duration,
    wake_call_quiet: Duration,
    /// A Stop arms this grace so frames that trail the stopped work open no
    /// wake turn. A new send clears it.
    wake_stop_grace: Duration,
    wake_stopped_at: Arc<Mutex<Option<Instant>>>,
    /// Watches a background roster after the turn settled with tasks still
    /// running, so a later terminal exit clears the row and releases the
    /// background sleep inhibitor.
    idle_background_pump: Option<IdleBackgroundPump>,
    /// Counts the agent processes this adapter spawned, so a roster kept for
    /// one process can never be handed to a turn on another.
    runtime_generation: u64,
    lifecycle: AdapterLifecycle,
}

fn acp_debug(message: &str) {
    if std::env::var_os("BATON_DEBUG_ACP").is_some() {
        eprintln!("baton acp: {message}");
    }
}

fn spawn_reader(runtime: Arc<AcpRuntime>) {
    tokio::spawn(async move {
        loop {
            let line = {
                let mut reader = runtime.reader.lock().await;
                match reader.read_line().await {
                    Ok(Some(line)) => line,
                    _ => break,
                }
            };
            let frame: Value = match serde_json::from_str(&line) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let method = frame
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_string);
            acp_debug(&format!("frame method={method:?} id={:?}", frame.get("id")));
            let id = frame.get("id").cloned();
            let response_id = id.clone();
            match (method, id) {
                (Some(method), Some(id)) => {
                    handle_server_request(
                        &runtime,
                        id,
                        &method,
                        frame.get("params").cloned().unwrap_or(Value::Null),
                    )
                    .await;
                }
                (Some(method), None) => {
                    let mut params = frame.get("params").cloned().unwrap_or(Value::Null);
                    if method == "session/update" {
                        if let Some(update) = params.get("update") {
                            let remembered = {
                                let calls = runtime.tool_calls.lock().unwrap();
                                update
                                    .get("toolCallId")
                                    .and_then(Value::as_str)
                                    .and_then(|id| calls.get(id))
                                    .cloned()
                            };
                            let merged = merged_tool_update(update, remembered.as_ref());
                            remember_tool_call(&mut runtime.tool_calls.lock().unwrap(), &merged);
                            if let Some(params) = params.as_object_mut() {
                                params.insert("update".into(), merged);
                            }
                        }
                    }
                    let _ = runtime
                        .notifications
                        .send(AcpNotification::Update { method, params });
                }
                _ => {
                    if let Some(id) = response_id.and_then(|id| id.as_i64()) {
                        let mut pending = runtime.pending.lock().unwrap();
                        if let Some(sender) = pending.remove(&(id as u32)) {
                            let prompt = runtime
                                .open_prompts
                                .lock()
                                .unwrap()
                                .remove(&(id as u32))
                                .is_some();
                            let result = match frame.get("error") {
                                Some(error) => Err(error
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown error")
                                    .to_string()),
                                None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            if prompt {
                                // Enqueued before the reply is signalled, so
                                // a post-reply drain stops at the updates the
                                // agent sent before the reply and never emits
                                // a later update on the finished turn.
                                let _ = runtime
                                    .notifications
                                    .send(AcpNotification::PromptReplied(id as u32));
                            }
                            let _ = sender.send(result);
                        }
                    }
                }
            }
        }
        fail_runtime(&runtime, "acp connection closed");
    });
}

fn fail_runtime(runtime: &Arc<AcpRuntime>, message: &str) {
    runtime.alive.store(false, Ordering::Release);
    runtime.exit.send_replace(true);
    runtime.open_prompts.lock().unwrap().clear();
    let pending = std::mem::take(&mut *runtime.pending.lock().unwrap());
    for sender in pending.into_values() {
        let _ = sender.send(Err(message.to_string()));
    }
}

async fn retire_runtime(runtime: &Arc<AcpRuntime>, message: &str) {
    fail_runtime(runtime, message);
    let mut writer = runtime.writer.lock().await;
    let _ = writer.shutdown().await;
}

/// A permission request often names only a tool-call id. The title alone can
/// be generic, so add the command or path the tool call carries when it is
/// available. The TUI wraps the result, so a long value stays readable.
/// The file a tool call names, from its locations or raw input. A title such
/// as "Write src/a.rs" is the last resort.
fn tool_call_path(tool_call: &Value) -> Option<String> {
    if let Some(path) = tool_call
        .get("locations")
        .and_then(Value::as_array)
        .and_then(|locations| locations.first())
        .and_then(|location| location.get("path"))
        .and_then(Value::as_str)
    {
        return Some(path.to_string());
    }
    for key in ["filePath", "path", "file"] {
        if let Some(path) = tool_call
            .get("rawInput")
            .and_then(|input| input.get(key))
            .and_then(Value::as_str)
        {
            return Some(path.to_string());
        }
    }
    let title = tool_call.get("title").and_then(Value::as_str)?;
    let (verb, rest) = title.split_once(' ')?;
    let lower = verb.to_ascii_lowercase();
    if !matches!(lower.as_str(), "write" | "create" | "edit" | "read") {
        return None;
    }
    // "Write file" is a generic title, not a path.
    (rest.contains('.') || rest.contains('/') || rest.contains('\\')).then(|| rest.to_string())
}

/// ACP v1 marks a created file by omitting `oldText`. ACP v2 may carry a
/// ready Git patch. Both become the turn diff, so an ACP agent's new file is
/// reviewable even when the checkout is not a Git repository.
fn acp_tool_call_diff(content: &Value) -> Option<String> {
    let entries = content.as_array()?;
    let mut sections = Vec::new();
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) != Some("diff") {
            continue;
        }
        if let Some(patch) = entry.get("patch") {
            let format = patch.get("format").and_then(Value::as_str);
            let text = patch.get("text").and_then(Value::as_str);
            if format == Some("git_patch") {
                if let Some(text) = text.map(str::trim_end).filter(|text| !text.is_empty()) {
                    sections.push(format!("{text}\n"));
                    continue;
                }
            }
        }
        let Some(path) = entry
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        let created = matches!(entry.get("oldText"), None | Some(Value::Null));
        if !created {
            continue;
        }
        let Some(new_text) = entry.get("newText").and_then(Value::as_str) else {
            continue;
        };
        let lines: Vec<&str> = new_text.lines().collect();
        let mut section = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ {path}\n"
        );
        if !lines.is_empty() {
            section.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
            for line in lines {
                section.push('+');
                section.push_str(line);
                section.push('\n');
            }
        }
        sections.push(section);
    }
    (!sections.is_empty()).then(|| sections.join("\n"))
}

/// ACP agents report command and search output in several shapes. Mirror the
/// provider projection: strings, byte arrays, nested content blocks, and the
/// named output fields all resolve to one text value.
fn acp_decode_byte_text(value: &Value) -> Option<String> {
    let bytes = value.as_array()?;
    if bytes.is_empty() {
        return None;
    }
    let mut decoded = Vec::with_capacity(bytes.len());
    for byte in bytes {
        decoded.push(u8::try_from(byte.as_u64()?).ok()?);
    }
    String::from_utf8(decoded)
        .ok()
        .filter(|text| !text.is_empty())
}

fn acp_join_stderr(text: String, record: &serde_json::Map<String, Value>) -> String {
    let Some(stderr) = record
        .get("stderr")
        .and_then(acp_text_from_unknown)
        .filter(|stderr| !stderr.is_empty())
    else {
        return text;
    };
    let separator = if text.ends_with('\n') { "" } else { "\n" };
    format!("{text}{separator}{stderr}")
}

fn acp_text_from_unknown(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return (!text.is_empty()).then(|| text.to_string());
    }
    if let Some(text) = acp_decode_byte_text(value) {
        return Some(text);
    }
    if let Some(entries) = value.as_array() {
        let parts: Vec<String> = entries
            .iter()
            .filter_map(acp_text_from_unknown)
            .filter(|text| !text.is_empty())
            .collect();
        return (!parts.is_empty()).then(|| parts.join("\n"));
    }
    let record = value.as_object()?;
    for key in [
        "output_for_prompt",
        "stdout",
        "stderr",
        "output",
        "combinedOutput",
        "combined_output",
        "content",
        "text",
        "message",
    ] {
        let Some(direct) = record.get(key) else {
            continue;
        };
        if let Some(text) = direct.as_str().filter(|text| !text.is_empty()) {
            return Some(if key == "stdout" {
                acp_join_stderr(text.to_string(), record)
            } else {
                text.to_string()
            });
        }
        if let Some(text) = acp_decode_byte_text(direct) {
            return Some(if key == "stdout" {
                acp_join_stderr(text, record)
            } else {
                text
            });
        }
        if let Some(text) = acp_text_from_unknown(direct).filter(|text| !text.is_empty()) {
            return Some(if key == "stdout" {
                acp_join_stderr(text, record)
            } else {
                text
            });
        }
    }
    for key in ["Result", "result"] {
        if let Some(result) = record.get(key) {
            if let Some(text) = acp_text_from_unknown(result).filter(|text| !text.is_empty()) {
                return Some(text);
            }
        }
    }
    None
}

const ACP_TOOL_TITLE_MAX_CHARS: usize = 200;
const ACP_TOOL_COMMAND_MAX_CHARS: usize = 200;

fn acp_sanitized_line(text: &str, limit: usize) -> String {
    let stripped = crate::sanitize::strip_terminal_sequences(text);
    let single = crate::sanitize::sanitize_single_line(&stripped);
    let mut capped: String = single.chars().take(limit).collect();
    if single.chars().count() > limit {
        capped.push('…');
    }
    capped
}

fn acp_tool_command(tool_call: &Value) -> Option<String> {
    let raw = tool_call.get("rawInput")?;
    let command = raw
        .as_str()
        .or_else(|| {
            ["command", "CommandLine", "cmd"]
                .into_iter()
                .find_map(|key| raw.get(key).and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|text| !text.is_empty())?;
    Some(acp_sanitized_line(
        &crate::adapters::tidy_command(command),
        ACP_TOOL_COMMAND_MAX_CHARS,
    ))
}

fn acp_output_tail(value: &Value) -> Option<String> {
    let text = acp_text_from_unknown(value)?;
    let tail = crate::adapters::detail_with_output("", Some(&text));
    (!tail.is_empty()).then_some(tail)
}

fn acp_combine_split_tails(stdout: Option<String>, stderr: Option<String>) -> Option<String> {
    match (stdout, stderr) {
        (Some(stdout), Some(stderr)) if stdout != stderr => Some(format!("{stdout} | {stderr}")),
        (Some(stdout), _) => Some(stdout),
        (None, Some(stderr)) => Some(stderr),
        (None, None) => None,
    }
}

#[derive(Default)]
struct AcpOutputTails {
    stdout: Option<String>,
    stderr: Option<String>,
    prompt: Option<String>,
}

impl AcpOutputTails {
    fn collect(&mut self, value: &Value) {
        if let Some(entries) = value.as_array() {
            for entry in entries {
                self.collect(entry);
            }
            return;
        }
        let Some(record) = value.as_object() else {
            return;
        };
        if let Some(stdout) = record.get("stdout").and_then(acp_output_tail) {
            self.stdout = Some(stdout);
        }
        if let Some(stderr) = record.get("stderr").and_then(acp_output_tail) {
            self.stderr = Some(stderr);
        }
        if let Some(prompt) = record.get("output_for_prompt").and_then(acp_output_tail) {
            self.prompt = Some(prompt);
        }
        for key in ["Result", "result", "content"] {
            if let Some(nested) = record.get(key) {
                self.collect(nested);
            }
        }
    }

    fn finish(self) -> Option<String> {
        if let (Some(stdout), Some(stderr)) = (self.stdout.as_ref(), self.stderr.as_ref()) {
            return acp_combine_split_tails(Some(stdout.clone()), Some(stderr.clone()));
        }
        if let Some(stdout) = self.stdout {
            return Some(self.prompt.unwrap_or(stdout));
        }
        if let Some(stderr) = self.stderr {
            return match self.prompt {
                Some(prompt) => acp_combine_split_tails(Some(prompt), Some(stderr)),
                None => Some(stderr),
            };
        }
        self.prompt
    }
}

fn acp_split_output_tail(value: &Value) -> Option<String> {
    let mut tails = AcpOutputTails::default();
    tails.collect(value);
    tails.finish()
}

/// Command, search, and fetch rows carry output. A split stdout and stderr
/// pair keeps both tails so a failure reason does not hide the command's
/// normal output. Other ACP tools keep their path or call id.
fn acp_tool_output(update: &Value) -> Option<String> {
    let kind = update.get("kind").and_then(Value::as_str)?;
    if !matches!(kind, "execute" | "search" | "fetch") {
        return None;
    }
    let raw = update.get("rawOutput").unwrap_or(&Value::Null);
    if let Some(output) = acp_split_output_tail(raw) {
        return Some(output);
    }
    acp_output_tail(raw).or_else(|| acp_output_tail(update.get("content").unwrap_or(&Value::Null)))
}

/// A running or completed command shows its output tail, its command when the
/// title does not already name it, or the existing row detail when neither is
/// present.
fn acp_tool_detail(update: &Value, title: &str, fallback: &str) -> String {
    let output = acp_tool_output(update);
    let command = acp_tool_command(update);
    match (output, command) {
        (Some(output), Some(command)) if !title.contains(&command) => {
            format!("{command} | {output}")
        }
        (Some(output), _) => output,
        (None, Some(command)) if !title.contains(&command) => command,
        (None, _) => fallback.to_string(),
    }
}

/// A Write or Create title names a creation when the target file is missing.
/// Text from a tool call's content blocks, or its raw output, for the
/// expanded row. Diffs stay on their own path and are not repeated here.
fn acp_tool_call_output(update: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(array) = update.get("content").and_then(Value::as_array) {
        for block in array {
            let content = block.get("content").unwrap_or(block);
            if content.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            if let Some(text) = content.get("text").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    parts.push(text.to_string());
                }
            }
        }
    }
    if parts.is_empty() {
        if let Some(raw) = update.get("rawOutput").filter(|raw| !raw.is_null()) {
            match raw.as_str() {
                Some(text) if !text.trim().is_empty() => parts.push(text.to_string()),
                Some(_) => {}
                None => parts.push(raw.to_string()),
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

fn tool_call_label(title: &str, path: Option<&str>, cwd: Option<&Path>) -> String {
    let title = acp_sanitized_line(title, ACP_TOOL_TITLE_MAX_CHARS);
    let lower = title.to_ascii_lowercase();
    let creates = lower == "write"
        || lower.starts_with("write ")
        || lower == "create"
        || lower.starts_with("create ");
    if creates {
        if let (Some(path), Some(cwd)) = (path, cwd) {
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
    title.to_string()
}

fn approval_summary(tool_call: Option<&Value>) -> String {
    let title = tool_call
        .and_then(|tool_call| tool_call.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("agent requests permission");
    let mut details: Vec<String> = Vec::new();
    if let Some(raw) = tool_call
        .and_then(|tool_call| tool_call.get("rawInput"))
        .and_then(Value::as_object)
    {
        for key in [
            "command",
            "CommandLine",
            "cmd",
            "path",
            "filePath",
            "file_path",
            "relativePath",
        ] {
            let Some(value) = raw
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            let value: String = value.chars().take(400).collect();
            if !title.contains(&value) && !details.contains(&value) {
                details.push(value);
            }
        }
    }
    if let Some(locations) = tool_call
        .and_then(|tool_call| tool_call.get("locations"))
        .and_then(Value::as_array)
    {
        for location in locations {
            let Some(path) = location
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty())
            else {
                continue;
            };
            let path: String = path.chars().take(400).collect();
            if !title.contains(&path) && !details.contains(&path) {
                details.push(path);
            }
        }
    }
    if details.is_empty() {
        title.to_string()
    } else {
        format!("{title}\n{}", details.join(" | "))
    }
}

fn meaningful_tool_field(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    }
}

/// Fills a permission request's missing tool fields from the call the agent
/// announced earlier, so an id-only request still names the tool and its
/// arguments.
fn merged_tool_call(request: Option<&Value>, remembered: Option<&Value>) -> Option<Value> {
    let mut merged = serde_json::Map::new();
    for key in ["toolCallId", "title", "rawInput", "locations"] {
        let value = request
            .and_then(|call| call.get(key))
            .filter(|value| meaningful_tool_field(value))
            .or_else(|| {
                remembered
                    .and_then(|call| call.get(key))
                    .filter(|value| meaningful_tool_field(value))
            });
        if let Some(value) = value {
            merged.insert(key.to_string(), value.clone());
        }
    }
    (!merged.is_empty()).then_some(Value::Object(merged))
}

/// Fills a partial `tool_call_update` from the call the agent announced
/// earlier. ACP permits an update that carries only the call id, status, and
/// output, so the title and kind must survive the frame boundary.
fn merged_tool_update(update: &Value, remembered: Option<&Value>) -> Value {
    let mut merged = update.clone();
    {
        let Some(record) = merged.as_object_mut() else {
            return merged;
        };
        for key in ["title", "kind", "rawInput", "locations"] {
            if record.get(key).is_some_and(meaningful_tool_field) {
                continue;
            }
            if let Some(value) = remembered
                .and_then(|call| call.get(key))
                .filter(|value| meaningful_tool_field(value))
            {
                record.insert(key.to_string(), value.clone());
            }
        }
    }
    if acp_tool_output(&merged).is_none() {
        if let Some(last) = remembered
            .and_then(|call| call.get("lastOutput"))
            .filter(|value| meaningful_tool_field(value))
        {
            if let Some(record) = merged.as_object_mut() {
                record.insert("rawOutput".into(), json!({ "text": last.clone() }));
            }
        }
    }
    merged
}

/// Remembers the fields a permission card can show, capped so a tool-heavy
/// turn cannot grow the map or a value without bound.
fn remember_tool_call(calls: &mut HashMap<String, Value>, update: &Value) {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !matches!(variant, "tool_call" | "tool_call_update") {
        return;
    }
    let Some(id) = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    let entry = calls
        .entry(id.to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let Some(entry) = entry.as_object_mut() else {
        return;
    };
    entry.insert("toolCallId".into(), json!(id));
    if let Some(kind) = update
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
    {
        entry.insert(
            "kind".into(),
            json!(kind.chars().take(80).collect::<String>()),
        );
    }
    if let Some(title) = update
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        entry.insert(
            "title".into(),
            json!(title.chars().take(400).collect::<String>()),
        );
    }
    if let Some(raw) = update
        .get("rawInput")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
    {
        entry.insert(
            "rawInput".into(),
            json!(raw.chars().take(400).collect::<String>()),
        );
    }
    if let Some(raw) = update.get("rawInput").and_then(Value::as_object) {
        let mut kept = serde_json::Map::new();
        for key in [
            "command",
            "CommandLine",
            "cmd",
            "path",
            "filePath",
            "file_path",
            "relativePath",
        ] {
            if let Some(value) = raw
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                kept.insert(
                    key.to_string(),
                    json!(value.chars().take(400).collect::<String>()),
                );
            }
        }
        if !kept.is_empty() {
            entry.insert("rawInput".into(), Value::Object(kept));
        }
    }
    if let Some(output) = acp_tool_output(update) {
        entry.insert("lastOutput".into(), json!(output));
    }
    if let Some(locations) = update.get("locations").and_then(Value::as_array) {
        let kept: Vec<Value> = locations
            .iter()
            .filter_map(|location| {
                let path = location
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|path| !path.is_empty())?;
                Some(json!({ "path": path.chars().take(400).collect::<String>() }))
            })
            .collect();
        if !kept.is_empty() {
            entry.insert("locations".into(), Value::Array(kept));
        }
    }
    while calls.len() > 256 {
        let Some(oldest) = calls.keys().next().cloned() else {
            break;
        };
        calls.remove(&oldest);
    }
}

fn register_pending(
    runtime: &AcpRuntime,
    id: u32,
    sender: oneshot::Sender<Result<Value, String>>,
) -> Result<()> {
    let mut pending = runtime.pending.lock().unwrap();
    if !runtime.alive.load(Ordering::Acquire) {
        anyhow::bail!("acp connection closed");
    }
    pending.insert(id, sender);
    Ok(())
}

fn register_prompt_pending(
    runtime: &AcpRuntime,
    id: u32,
    sender: oneshot::Sender<Result<Value, String>>,
    session_id: String,
    cwd: PathBuf,
) -> Result<()> {
    let mut pending = runtime.pending.lock().unwrap();
    if !runtime.alive.load(Ordering::Acquire) {
        anyhow::bail!("acp connection closed");
    }
    pending.insert(id, sender);
    runtime
        .open_prompts
        .lock()
        .unwrap()
        .insert(id, OpenPrompt { session_id, cwd });
    Ok(())
}

async fn handle_server_request(runtime: &Arc<AcpRuntime>, id: Value, method: &str, params: Value) {
    if method == "fs/read_text_file" {
        handle_client_file_read(runtime, id, &params).await;
        return;
    }
    if matches!(method, "x.ai/ask_user_question" | "_x.ai/ask_user_question") {
        handle_xai_question(runtime, id, &params).await;
        return;
    }
    if method == "elicitation/create" {
        handle_elicitation_form(runtime, id, &params).await;
        return;
    }
    if method == "session/request_permission" {
        let questions = antigravity_question_prompts(&params);
        if !questions.is_empty() {
            handle_antigravity_question(runtime, id, &params, questions).await;
            return;
        }
    }
    if method != "session/request_permission" {
        let response = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("baton has no handler for {method}") }
        });
        let mut writer = runtime.writer.lock().await;
        if let Ok(serialized) = serde_json::to_string(&response) {
            let _ = writer.write_line(&serialized).await;
        }
        return;
    }
    let request_tool_call = params.get("toolCall");
    let tool_call_id = request_tool_call
        .and_then(|tool_call| tool_call.get("toolCallId"))
        .and_then(Value::as_str)
        .or_else(|| params.get("toolCallId").and_then(Value::as_str));
    let remembered =
        tool_call_id.and_then(|id| runtime.tool_calls.lock().unwrap().get(id).cloned());
    let summary =
        approval_summary(merged_tool_call(request_tool_call, remembered.as_ref()).as_ref());
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let choices = permission_choices(&options);
    let (respond, receiver) = oneshot::channel::<ApprovalDecision>();
    {
        let emit = runtime.current_emit.lock().await;
        if let Some(emit) = emit.as_ref() {
            let _ = emit.send(TurnEvent::ApprovalRequest {
                id: format!("acp:{summary}"),
                kind: "permissions".into(),
                summary,
                choices,
                respond,
            });
        }
    }
    let runtime = runtime.clone();
    let exit = runtime.exit.subscribe();
    tokio::spawn(async move {
        let option_id = approval_decision_or_cancel(receiver, exit)
            .await
            .and_then(|decision| pick_permission_option(&options, Some(decision)));
        let outcome = match option_id {
            Some(option_id) => {
                json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
            }
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        };
        let response = json!({ "jsonrpc": "2.0", "id": id, "result": outcome });
        if let Ok(serialized) = serde_json::to_string(&response) {
            let mut writer = runtime.writer.lock().await;
            let _ = writer.write_line(&serialized).await;
        }
    });
}

async fn handle_client_file_read(runtime: &Arc<AcpRuntime>, id: Value, params: &Value) {
    let path = params
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string);
    let requested_session = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let line = params.get("line").and_then(Value::as_u64);
    let limit = params.get("limit").and_then(Value::as_u64);
    let Some(path) = path else {
        write_client_file_response(
            runtime,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32602, "message": "fs/read_text_file requires a path" }
            }),
        )
        .await;
        return;
    };
    let active_session = runtime.active_session.lock().await.clone();
    let active_cwd = runtime.session_cwd.lock().await.clone();
    let open_prompt_cwd = requested_session.as_ref().and_then(|requested| {
        retained_prompt_cwd(&runtime.open_prompts.lock().unwrap(), requested)
    });
    let cwd = match requested_session.as_deref() {
        Some(requested) if active_session.as_deref() == Some(requested) => active_cwd,
        Some(_) => open_prompt_cwd,
        None => active_cwd,
    };
    let cwd = match cwd {
        Some(cwd) => cwd,
        None if requested_session.is_some() => {
            write_client_file_response(
                runtime,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "fs/read_text_file names an inactive session" }
                }),
            )
            .await;
            return;
        }
        None => {
            write_client_file_response(
                runtime,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "no ACP session workspace is active" }
                }),
            )
            .await;
            return;
        }
    };
    let response = match read_acp_client_text_file(&cwd, &path, line, limit).await {
        Ok(content) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "content": content }
        }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    };
    write_client_file_response(runtime, response).await;
}

async fn write_client_file_response(runtime: &Arc<AcpRuntime>, response: Value) {
    if let Ok(serialized) = serde_json::to_string(&response) {
        let mut writer = runtime.writer.lock().await;
        let _ = writer.write_line(&serialized).await;
    }
}

fn retained_prompt_cwd(prompts: &HashMap<u32, OpenPrompt>, session_id: &str) -> Option<PathBuf> {
    prompts
        .iter()
        .filter(|(_, prompt)| prompt.session_id == session_id)
        .max_by_key(|(id, _)| **id)
        .map(|(_, prompt)| prompt.cwd.clone())
}

async fn read_acp_client_text_file(
    root: &Path,
    requested: &str,
    line: Option<u64>,
    limit: Option<u64>,
) -> std::result::Result<String, (i32, String)> {
    if requested.trim().is_empty() {
        return Err((-32602, "fs/read_text_file path is empty".to_string()));
    }
    let root = tokio::fs::canonicalize(root).await.map_err(|error| {
        (
            -32603,
            format!("cannot resolve the ACP session workspace: {error}"),
        )
    })?;
    let requested_path = Path::new(requested);
    let candidate = if requested_path.is_absolute() {
        requested_path.to_path_buf()
    } else {
        root.join(requested_path)
    };
    let real = tokio::fs::canonicalize(&candidate).await.map_err(|_| {
        (
            -32002,
            format!("File '{requested}' was not found in the session workspace."),
        )
    })?;
    if !real.starts_with(&root) {
        return Err((
            -32602,
            format!("Path '{requested}' is outside the session workspace."),
        ));
    }
    let metadata = tokio::fs::metadata(&real)
        .await
        .map_err(|error| (-32603, format!("cannot inspect '{requested}': {error}")))?;
    if !metadata.is_file() || metadata.len() > ACP_CLIENT_FILE_MAX_BYTES {
        return Err((
            -32602,
            format!("File '{requested}' is not a readable text file under 8 MiB."),
        ));
    }
    let bytes = tokio::fs::read(&real)
        .await
        .map_err(|error| (-32603, format!("cannot read '{requested}': {error}")))?;
    let text = String::from_utf8(bytes).map_err(|_| {
        (
            -32602,
            format!("File '{requested}' is not a UTF-8 text file."),
        )
    })?;
    if text.contains('\0') {
        return Err((-32602, format!("File '{requested}' contains binary data.")));
    }
    Ok(slice_client_file_text(&text, line, limit))
}

fn slice_client_file_text(text: &str, line: Option<u64>, limit: Option<u64>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_string();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let first = line.unwrap_or(1).max(1);
    let start = usize::try_from(first.saturating_sub(1))
        .unwrap_or(usize::MAX)
        .min(lines.len());
    let end = match limit {
        Some(limit) => start
            .saturating_add(usize::try_from(limit).unwrap_or(usize::MAX))
            .min(lines.len()),
        None => lines.len(),
    };
    lines[start..end].join("\n")
}

fn xai_question_params(params: &Value) -> &Value {
    params
        .get("params")
        .filter(|_| params.get("method").is_some())
        .unwrap_or(params)
}

fn xai_question_prompts(params: &Value) -> Vec<QuestionPrompt> {
    let params = xai_question_params(params);
    let Some(questions) = params.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut used_ids = HashSet::new();
    questions
        .iter()
        .filter_map(|question| {
            let text = question.get("question").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let mut id = question
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| text.to_string());
            if !used_ids.insert(id.clone()) {
                let base = id.clone();
                let mut suffix = 2;
                loop {
                    let candidate = format!("{base}:{suffix}");
                    if used_ids.insert(candidate.clone()) {
                        id = candidate;
                        break;
                    }
                    suffix += 1;
                }
            }
            let mut options: Vec<QuestionOption> = question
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
            if options.is_empty() {
                options.push(QuestionOption {
                    id: String::new(),
                    label: "OK".into(),
                    description: "Continue".into(),
                });
            }
            Some(QuestionPrompt {
                id,
                header: "Question".into(),
                question: text.to_string(),
                options,
                allow_custom: true,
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

fn xai_question_response(questions: &[QuestionPrompt], answers: &[QuestionAnswer]) -> Value {
    let mut map = serde_json::Map::new();
    for question in questions {
        if let Some(answer) = answers.iter().find(|answer| answer.id == question.id) {
            if !answer.answers.is_empty() {
                let values: Vec<&str> = answer
                    .answers
                    .iter()
                    .map(|value| question.answer_label(value))
                    .collect();
                map.insert(question.question.clone(), json!(values));
            }
        }
    }
    if map.is_empty() {
        json!({ "outcome": "cancelled" })
    } else {
        json!({ "outcome": "accepted", "answers": map })
    }
}

async fn handle_xai_question(runtime: &Arc<AcpRuntime>, id: Value, params: &Value) {
    let questions = xai_question_prompts(params);
    if questions.is_empty() {
        send_acp_result(runtime, id, json!({ "outcome": "cancelled" })).await;
        return;
    }
    let params = xai_question_params(params);
    let request_id = format!(
        "xai:{}",
        params
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
    );
    handle_question_request(runtime, id, request_id, questions, xai_question_response).await;
}

fn antigravity_question_choices(params: &Value) -> Vec<(String, String)> {
    let mut choices: Vec<(String, String)> = params
        .get("options")
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .filter_map(|option| {
                    let id = option.get("optionId").and_then(Value::as_str)?.trim();
                    if id.is_empty() {
                        return None;
                    }
                    let label = option
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id);
                    Some((label.to_string(), id.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (label, _) in &choices {
        *counts.entry(label.clone()).or_default() += 1;
    }
    let mut used = HashSet::new();
    for (label, id) in choices.iter_mut() {
        let mut candidate = if counts.get(label).copied().unwrap_or(0) > 1 {
            format!("{label} [{id}]")
        } else {
            label.clone()
        };
        if !used.insert(candidate.clone()) {
            let base = candidate;
            let mut suffix = 2;
            loop {
                candidate = format!("{base} #{suffix}");
                if used.insert(candidate.clone()) {
                    break;
                }
                suffix += 1;
            }
        }
        *label = candidate;
    }
    choices
}

/// One Antigravity `ask_question` elicitation form. Each `qN` field is a
/// choice whose field title is the question, and `qN_other` is the Other text.
/// A plain string field is a free-text answer, single-line unless the schema
/// gives a string default.
struct ElicitationForm {
    questions: Vec<QuestionPrompt>,
    shapes: Vec<ElicitationShape>,
}

struct ElicitationShape {
    id: String,
    values: Vec<String>,
    multi: bool,
    other: bool,
    /// A free-text answer is sent under the field's own key.
    text: bool,
}

fn antigravity_elicitation_form(params: &Value) -> Option<ElicitationForm> {
    if params.get("mode").and_then(Value::as_str) != Some("form") {
        return None;
    }
    let properties = params
        .get("requestedSchema")
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)?;
    let mut ids: Vec<(u64, String)> = properties
        .keys()
        .filter_map(|key| {
            let digits = key.strip_prefix('q')?;
            if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            Some((digits.parse().ok()?, key.clone()))
        })
        .collect();
    if ids.is_empty() {
        return None;
    }
    ids.sort_by_key(|(number, _)| *number);
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .unwrap_or("Choose an option.");
    let mut questions = Vec::new();
    let mut shapes = Vec::new();
    for (position, (_, id)) in ids.iter().enumerate() {
        let field = properties.get(id)?;
        let question_text = field
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or(message);
        let choices = match field.get("type").and_then(Value::as_str)? {
            "string" => match field.get("oneOf").filter(|one_of| !one_of.is_null()) {
                None => None,
                Some(Value::Array(entries)) if !entries.is_empty() => Some((entries, false)),
                Some(_) => return None,
            },
            "array" => match field.get("items").and_then(|items| items.get("anyOf")) {
                Some(Value::Array(entries)) if !entries.is_empty() => Some((entries, true)),
                _ => return None,
            },
            _ => return None,
        };
        let Some((entries, multi)) = choices else {
            let single_line = field.get("default").is_none_or(|value| !value.is_string());
            questions.push(QuestionPrompt {
                id: id.clone(),
                header: format!("Question {}", position + 1),
                question: question_text.to_string(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line,
            });
            shapes.push(ElicitationShape {
                id: id.clone(),
                values: Vec::new(),
                multi: false,
                other: false,
                text: true,
            });
            continue;
        };
        let entries = entries
            .iter()
            .map(|entry| {
                let value = entry.get("const").and_then(Value::as_str)?.trim();
                if value.is_empty() {
                    return None;
                }
                let label = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|label| !label.is_empty())
                    .unwrap_or(value);
                let description = entry
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|description| !description.is_empty())
                    .unwrap_or(label);
                Some((
                    value.to_string(),
                    label.to_string(),
                    description.to_string(),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        if entries.is_empty() {
            return None;
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for (_, label, _) in &entries {
            *counts.entry(label.clone()).or_default() += 1;
        }
        let mut used = HashSet::new();
        let mut labels = Vec::with_capacity(entries.len());
        for (index, (_, label, _)) in entries.iter().enumerate() {
            let mut candidate = label.clone();
            if counts.get(label).copied().unwrap_or(0) > 1 {
                let mut suffix = index + 1;
                candidate = format!("{label} ({suffix})");
                while used.contains(&candidate) {
                    suffix += 1;
                    candidate = format!("{label} ({suffix})");
                }
            }
            used.insert(candidate.clone());
            labels.push(candidate);
        }
        let other = properties.get(&format!("{id}_other")).is_some_and(|field| {
            field.get("type").and_then(Value::as_str) == Some("string")
                && field.get("title").and_then(Value::as_str) == Some("Other")
        });
        // A multi-select array whose `maxItems` is lower than its option count
        // caps how many options one answer may pick; zero leaves no answer.
        let max_items = field
            .get("maxItems")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok());
        if multi && max_items == Some(0) {
            return None;
        }
        questions.push(QuestionPrompt {
            id: id.clone(),
            header: format!("Question {}", position + 1),
            question: question_text.to_string(),
            options: entries
                .iter()
                .zip(labels)
                .map(|((value, _, description), label)| QuestionOption {
                    id: value.clone(),
                    label,
                    description: description.clone(),
                })
                .collect(),
            allow_custom: other,
            multi_select: multi,
            max_selections: max_items.filter(|max| multi && *max < entries.len()),
            secret: false,
            single_line: false,
        });
        shapes.push(ElicitationShape {
            id: id.clone(),
            values: entries.iter().map(|(value, _, _)| value.clone()).collect(),
            multi,
            other,
            text: false,
        });
    }
    Some(ElicitationForm { questions, shapes })
}

/// Maps a TUI answer back to the form content: a selected option sends its
/// const under `qN`, a typed answer sends `qN_other`, and multi-select sends
/// an array of consts.
fn elicitation_form_response(shapes: &[ElicitationShape], answers: &[QuestionAnswer]) -> Value {
    let mut content = serde_json::Map::new();
    for shape in shapes {
        let Some(answer) = answers.iter().find(|answer| answer.id == shape.id) else {
            continue;
        };
        if shape.text {
            if let Some(value) = answer.answers.first() {
                content.insert(shape.id.clone(), json!(value));
            }
            continue;
        }
        let mut known = Vec::new();
        let mut custom = Vec::new();
        for value in &answer.answers {
            if shape.values.iter().any(|option| option == value) {
                known.push(value.clone());
            } else {
                custom.push(value.clone());
            }
        }
        if shape.multi {
            if !known.is_empty() {
                content.insert(shape.id.clone(), json!(known));
            }
        } else if let Some(value) = known.first() {
            content.insert(shape.id.clone(), json!(value));
        }
        if shape.other && !custom.is_empty() {
            content.insert(format!("{}_other", shape.id), json!(custom.join("\n")));
        }
    }
    if content.is_empty() {
        json!({ "action": "cancel" })
    } else {
        json!({ "action": "accept", "content": Value::Object(content) })
    }
}

async fn handle_elicitation_form(runtime: &Arc<AcpRuntime>, id: Value, params: &Value) {
    let Some(form) = antigravity_elicitation_form(params) else {
        send_acp_result(runtime, id, json!({ "action": "decline" })).await;
        return;
    };
    let request_id = format!("elicitation:{id}");
    let shapes = form.shapes;
    handle_question_request(
        runtime,
        id,
        request_id,
        form.questions,
        move |_, answers| elicitation_form_response(&shapes, answers),
    )
    .await;
}

fn antigravity_question_prompts(params: &Value) -> Vec<QuestionPrompt> {
    let Some(tool_call_id) = params
        .get("toolCall")
        .and_then(|tool_call| tool_call.get("toolCallId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| id.starts_with("interaction_"))
    else {
        return Vec::new();
    };
    let question = params
        .get("toolCall")
        .and_then(|tool_call| tool_call.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("Choose an option.");
    let options: Vec<QuestionOption> = antigravity_question_choices(params)
        .into_iter()
        .map(|(label, _)| QuestionOption {
            id: String::new(),
            description: label.clone(),
            label,
        })
        .collect();
    if options.is_empty() {
        return Vec::new();
    }
    vec![QuestionPrompt {
        id: tool_call_id.to_string(),
        header: "Question".into(),
        question: question.to_string(),
        options,
        allow_custom: false,
        multi_select: false,
        max_selections: None,
        secret: false,
        single_line: false,
    }]
}

fn antigravity_question_response(
    params: &Value,
    questions: &[QuestionPrompt],
    answers: &[QuestionAnswer],
) -> Value {
    let cancelled = json!({ "outcome": { "outcome": "cancelled" } });
    let Some(question) = questions.first() else {
        return cancelled;
    };
    let Some(answer) = answers
        .iter()
        .find(|answer| answer.id == question.id)
        .and_then(|answer| answer.answers.first())
        .map(String::as_str)
    else {
        return cancelled;
    };
    let answer = question.answer_label(answer);
    let choices = antigravity_question_choices(params);
    let option_id = choices
        .iter()
        .find(|(label, _)| label.as_str() == answer)
        .map(|(_, id)| id.clone())
        .or_else(|| {
            let mut ids = choices
                .iter()
                .filter(|(_, id)| id.as_str() == answer)
                .map(|(_, id)| id.clone());
            let id = ids.next()?;
            ids.next().is_none().then_some(id)
        });
    let Some(option_id) = option_id else {
        return cancelled;
    };
    json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
}

async fn handle_antigravity_question(
    runtime: &Arc<AcpRuntime>,
    id: Value,
    params: &Value,
    questions: Vec<QuestionPrompt>,
) {
    let request_id = format!(
        "antigravity:{}",
        questions
            .first()
            .map(|question| question.id.as_str())
            .unwrap_or("")
    );
    let params = params.clone();
    handle_question_request(
        runtime,
        id,
        request_id,
        questions,
        move |questions, answers| antigravity_question_response(&params, questions, answers),
    )
    .await;
}

async fn handle_question_request<F>(
    runtime: &Arc<AcpRuntime>,
    id: Value,
    request_id: String,
    questions: Vec<QuestionPrompt>,
    response: F,
) where
    F: FnOnce(&[QuestionPrompt], &[QuestionAnswer]) -> Value + Send + 'static,
{
    let (respond, receiver) = oneshot::channel::<Vec<QuestionAnswer>>();
    {
        let emit = runtime.current_emit.lock().await;
        if let Some(emit) = emit.as_ref() {
            let _ = emit.send(TurnEvent::QuestionRequest {
                id: request_id,
                questions: questions.clone(),
                source: None,
                respond,
            });
        }
    }
    let runtime = runtime.clone();
    let exit = runtime.exit.subscribe();
    tokio::spawn(async move {
        let answers = question_answers_or_cancel(receiver, exit).await;
        send_acp_result(&runtime, id, response(&questions, &answers)).await;
    });
}

async fn approval_decision_or_cancel(
    receiver: oneshot::Receiver<ApprovalDecision>,
    mut exit: tokio::sync::watch::Receiver<bool>,
) -> Option<ApprovalDecision> {
    if *exit.borrow() {
        return None;
    }
    tokio::select! {
        decision = receiver => decision.ok(),
        _ = exit.changed() => None,
    }
}

async fn question_answers_or_cancel(
    receiver: oneshot::Receiver<Vec<QuestionAnswer>>,
    mut exit: tokio::sync::watch::Receiver<bool>,
) -> Vec<QuestionAnswer> {
    if *exit.borrow() {
        return Vec::new();
    }
    tokio::select! {
        answers = receiver => answers.unwrap_or_default(),
        _ = exit.changed() => Vec::new(),
    }
}

async fn send_acp_result(runtime: &Arc<AcpRuntime>, id: Value, result: Value) {
    let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    if let Ok(serialized) = serde_json::to_string(&response) {
        let mut writer = runtime.writer.lock().await;
        let _ = writer.write_line(&serialized).await;
    }
}

fn pick_permission_option(options: &[Value], decision: Option<ApprovalDecision>) -> Option<String> {
    if let Some(ApprovalDecision::Choose(id)) = &decision {
        return options
            .iter()
            .filter_map(|option| option.get("optionId").and_then(Value::as_str))
            .any(|candidate| candidate == id)
            .then(|| id.clone());
    }
    let wanted_kind = match &decision {
        Some(ApprovalDecision::Accept) | None => "allow_once",
        Some(ApprovalDecision::AcceptAlways) => "allow_always",
        Some(ApprovalDecision::Deny) => "reject_once",
        Some(ApprovalDecision::Choose(_)) => return None,
    };
    let fallback_kind = match &decision {
        Some(ApprovalDecision::Deny) => "reject_always",
        _ => "allow_always",
    };
    let find = |kind: &str| {
        options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|option| option.get("optionId"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    find(wanted_kind).or_else(|| find(fallback_kind))
}

fn permission_choices(options: &[Value]) -> Vec<ApprovalChoice> {
    let choices: Vec<ApprovalChoice> = options
        .iter()
        .filter_map(|option| {
            let id = option.get("optionId").and_then(Value::as_str)?.to_string();
            let kind = option
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let label = option
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| (!kind.is_empty()).then(|| kind.clone()))
                .unwrap_or_else(|| id.clone());
            Some(ApprovalChoice { id, label, kind })
        })
        .collect();
    if choices.is_empty() {
        standard_approval_choices()
    } else {
        choices
    }
}

fn collect_model_values(value: &Value, models: &mut Vec<String>) {
    if let Some(model) = value
        .get("value")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
    {
        if !models.iter().any(|known| known == model) {
            models.push(model.to_string());
        }
        return;
    }
    if let Some(options) = value.get("options").and_then(Value::as_array) {
        for option in options {
            collect_model_values(option, models);
        }
    }
}

/// Client capabilities for the ACP initialize handshake. A configured agent
/// gets the plan capability so a registry agent that gates plan updates on it
/// sends them; the built-in harnesses keep the strict shape their schemas
/// accept. An empty promptSuggestions object advertises text-only support.
fn client_capabilities(builtin: Option<ProviderId>, prompt_suggestions: bool) -> serde_json::Value {
    let mut capabilities = json!({
        "fs": { "readTextFile": true, "writeTextFile": false },
        "terminal": false,
        "elicitation": { "form": {} }
    });
    if builtin.is_none() {
        capabilities["plan"] = json!({});
    }
    if prompt_suggestions {
        capabilities["session"] = json!({ "promptSuggestions": {} });
    }
    capabilities
}

/// Antigravity uses hyphenated mode ids from its live config option. The
/// other ACP harnesses use Baton's permission spelling directly.
fn acp_mode_id(builtin: Option<ProviderId>, mode: PermissionMode) -> &'static str {
    if builtin == Some(ProviderId::Antigravity) {
        return match mode {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "accept-edits",
            PermissionMode::BypassPermissions => "auto",
            PermissionMode::Plan => "plan",
        };
    }
    mode.as_str()
}

/// Antigravity advertises its thinking level as a select config option in the
/// thought_level category. The option id is agent-version specific.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EffortOption {
    /// The agent's own id for the thinking level select.
    id: String,
    /// The value the session first reported. A later resume response reports
    /// the current state, which can be a value Baton itself applied, so the
    /// first capture wins.
    opening: Option<String>,
    /// The last level Baton wrote and the agent accepted.
    applied: Option<String>,
    /// The values the agent advertises for this select. Empty means the
    /// agent did not list them, so a picked value is sent as-is.
    values: Vec<String>,
}

fn effort_option(setup: &Value) -> Option<EffortOption> {
    let options = setup.get("configOptions").and_then(Value::as_array)?;
    options.iter().find_map(|option| {
        let is_effort = option.get("category").and_then(Value::as_str) == Some("thought_level")
            && option.get("type").and_then(Value::as_str) == Some("select");
        if !is_effort {
            return None;
        }
        let id = option.get("id").and_then(Value::as_str)?.to_string();
        let opening = option
            .get("currentValue")
            .and_then(Value::as_str)
            .map(str::to_string);
        let values = option
            .get("options")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.get("value").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Some(EffortOption {
            id,
            opening,
            applied: None,
            values,
        })
    })
}

fn remember_effort_option(
    session_effort_options: &Mutex<HashMap<String, EffortOption>>,
    session_id: &str,
    setup: &Value,
) {
    let Some(captured) = effort_option(setup) else {
        return;
    };
    session_effort_options
        .lock()
        .unwrap()
        .entry(session_id.to_string())
        .or_insert(captured);
}

fn store_effort_option(
    session_effort_options: &Mutex<HashMap<String, EffortOption>>,
    session_id: &str,
    option: EffortOption,
) {
    session_effort_options
        .lock()
        .unwrap()
        .insert(session_id.to_string(), option);
}

fn remembered_effort_option(
    session_effort_options: &Mutex<HashMap<String, EffortOption>>,
    session_id: &str,
) -> Option<EffortOption> {
    session_effort_options
        .lock()
        .unwrap()
        .get(session_id)
        .cloned()
}

fn forget_effort_option(
    session_effort_options: &Mutex<HashMap<String, EffortOption>>,
    session_id: &str,
) {
    session_effort_options.lock().unwrap().remove(session_id);
}

/// The model config option a session advertises. Only a select that names
/// model values counts; a session without one keeps the set_model path.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionModelOption {
    id: String,
    values: Vec<String>,
}

fn session_model_option(setup: &Value) -> Option<SessionModelOption> {
    let options = setup.get("configOptions").and_then(Value::as_array)?;
    options.iter().find_map(|option| {
        let category = option.get("category").and_then(Value::as_str).unwrap_or("");
        let id = option.get("id").and_then(Value::as_str)?;
        let name = option.get("name").and_then(Value::as_str).unwrap_or("");
        let is_model = category == "model"
            || id.eq_ignore_ascii_case("model")
            || name.to_ascii_lowercase().contains("model");
        if !is_model || option.get("type").and_then(Value::as_str) != Some("select") {
            return None;
        }
        let mut values = Vec::new();
        if let Some(entries) = option.get("options").and_then(Value::as_array) {
            for entry in entries {
                collect_model_values(entry, &mut values);
            }
        }
        Some(SessionModelOption {
            id: id.to_string(),
            values,
        })
    })
}

fn remember_model_option(
    session_model_options: &Mutex<HashMap<String, SessionModelOption>>,
    session_id: &str,
    setup: &Value,
) {
    let Some(captured) = session_model_option(setup) else {
        return;
    };
    session_model_options
        .lock()
        .unwrap()
        .insert(session_id.to_string(), captured);
}

fn remembered_model_option(
    session_model_options: &Mutex<HashMap<String, SessionModelOption>>,
    session_id: &str,
) -> Option<SessionModelOption> {
    session_model_options
        .lock()
        .unwrap()
        .get(session_id)
        .cloned()
}

fn forget_model_option(
    session_model_options: &Mutex<HashMap<String, SessionModelOption>>,
    session_id: &str,
) {
    session_model_options.lock().unwrap().remove(session_id);
}

/// The model the agent kept after a config option change. A response lists
/// the live options; a current value that differs from the pick means the
/// agent declined the change.
fn kept_model(response: &Value, option_id: &str, picked: &str) -> Option<String> {
    let options = response.get("configOptions").and_then(Value::as_array)?;
    let option = options
        .iter()
        .find(|option| option.get("id").and_then(Value::as_str) == Some(option_id))?;
    let current = option.get("currentValue").and_then(Value::as_str)?;
    if current.is_empty() || current == picked {
        return None;
    }
    Some(current.to_string())
}

fn model_options(setup: &Value) -> Vec<String> {
    let mut models = Vec::new();
    let Some(options) = setup.get("configOptions").and_then(Value::as_array) else {
        return models;
    };
    for option in options {
        let category = option.get("category").and_then(Value::as_str).unwrap_or("");
        let id = option.get("id").and_then(Value::as_str).unwrap_or("");
        let name = option.get("name").and_then(Value::as_str).unwrap_or("");
        let is_model = category == "model"
            || id.eq_ignore_ascii_case("model")
            || name.to_ascii_lowercase().contains("model");
        if !is_model || option.get("type").and_then(Value::as_str) != Some("select") {
            continue;
        }
        if let Some(values) = option.get("options").and_then(Value::as_array) {
            for value in values {
                collect_model_values(value, &mut models);
            }
        }
    }
    models
}

fn request_timed_out(error: &anyhow::Error) -> bool {
    error.to_string().contains("acp request timed out:")
}

fn request_refused(error: &anyhow::Error) -> bool {
    error.to_string().starts_with("acp error:")
}

#[derive(Debug)]
enum ModeAttempt {
    Applied,
    Failed {
        /// Both ACP shapes answered with an explicit provider error.
        refused: bool,
        config_problem: String,
        set_mode_problem: String,
    },
}

fn reported_mode_id(value: &Value) -> Option<&str> {
    value
        .get("modes")
        .and_then(|modes| modes.get("currentModeId"))
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("configOptions")
                .and_then(Value::as_array)
                .and_then(|options| {
                    options
                        .iter()
                        .find(|option| option.get("id").and_then(Value::as_str) == Some("mode"))
                })
                .and_then(|option| option.get("currentValue"))
                .and_then(Value::as_str)
        })
}

fn remember_mode(
    session_modes: &Mutex<HashMap<String, String>>,
    session_id: &str,
    mode_id: Option<&str>,
) {
    if let Some(mode_id) = mode_id {
        session_modes
            .lock()
            .unwrap()
            .insert(session_id.to_string(), mode_id.to_string());
    }
}

fn remembered_mode(
    session_modes: &Mutex<HashMap<String, String>>,
    session_id: &str,
) -> Option<String> {
    session_modes.lock().unwrap().get(session_id).cloned()
}

fn parse_usage(usage: &Value) -> TurnUsage {
    TurnUsage {
        input_tokens: usage
            .get("inputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        output_tokens: usage
            .get("outputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cache_read_tokens: usage
            .get("cacheReadInputTokens")
            .or_else(|| usage.get("cacheReadTokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cache_creation_tokens: usage
            .get("cacheWriteInputTokens")
            .or_else(|| usage.get("cacheCreationInputTokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cost_usd: None,
    }
}

fn plan_entries(value: Option<&Value>) -> Vec<crate::types::PlanEntry> {
    value
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    Some(crate::types::PlanEntry::item(
                        entry.get("content")?.as_str()?,
                        crate::types::normalize_plan_status(entry.get("status")?.as_str()?),
                        entry
                            .get("priority")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// agy reports storage failures as an error log line. A stack dump can follow
/// the abort, and a full disk can stop the log before the abort is written.
fn antigravity_disk_full_line(line: &str) -> bool {
    let line = line.trim_end();
    (line.starts_with('E') || line.starts_with('W'))
        && line.contains(".go:")
        && (line.ends_with(": no space left on device")
            || line.ends_with(": database or disk is full"))
}

/// Reads the tail agy could have written before its process exited. Only the
/// last 8 KiB before `SIGABRT` (or the end) is evidence; an old full-disk line
/// from an earlier process further up the log is not this exit's cause.
fn antigravity_log_reports_full_disk(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let limit: u64 = 256 * 1024;
    let mut reader = std::io::BufReader::new(file);
    if reader
        .seek(SeekFrom::Start(size.saturating_sub(limit)))
        .is_err()
    {
        return false;
    }
    let mut bytes = Vec::new();
    if reader.take(limit).read_to_end(&mut bytes).is_err() {
        return false;
    }
    let log = String::from_utf8_lossy(&bytes);
    let end = log.rfind("\nSIGABRT: abort").unwrap_or(log.len());
    let start = end.saturating_sub(8192);
    let window = String::from_utf8_lossy(&log.as_bytes()[start..end]);
    window.lines().any(antigravity_disk_full_line)
}

/// How often a running Antigravity turn reads new `agy` log lines for
/// silent retries.
const ANTIGRAVITY_RETRY_LOG_POLL: Duration = Duration::from_millis(500);
/// The most log bytes one poll reads; a larger burst waits for the next tick.
const ANTIGRAVITY_RETRY_LOG_CHUNK: u64 = 64 * 1024;
/// The most retry detail text carried to the TUI.
const ANTIGRAVITY_RETRY_MESSAGE_CHARS: usize = 280;

fn antigravity_retry_line_regex() -> &'static regex::Regex {
    static RETRY: OnceLock<regex::Regex> = OnceLock::new();
    RETRY.get_or_init(|| {
        regex::Regex::new(
            r"^[IWE][0-9]{4} [0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}[ \t]+[0-9]+ machine_generate\.go:[0-9]+\] Run: attempt ([1-9][0-9]{0,5}) failed \((.+)\), retrying in (?:([0-9]+)m)?([0-9]+(?:\.[0-9]+)?)(ms|s)$",
        )
        .expect("antigravity retry log regex")
    })
}

fn antigravity_retry_status_regex() -> &'static regex::Regex {
    static STATUS: OnceLock<regex::Regex> = OnceLock::new();
    STATUS.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?:\bHTTP\s+|\bcode\s+|\bstatus\s+|\bError\s+|\()(429|500|502|503|504|529)\b",
        )
        .expect("antigravity retry status regex")
    })
}

/// Classifies one retry detail the way the provider reports it: a rate limit,
/// an overloaded server, a dropped connection, or a plain temporary failure.
fn antigravity_retry_kind(detail: &str) -> RetryKind {
    let lower = detail.to_ascii_lowercase();
    let status = antigravity_retry_status_regex()
        .captures(detail)
        .and_then(|captures| captures.get(1))
        .and_then(|value| value.as_str().parse::<u16>().ok());
    if status == Some(429)
        || lower.contains("resource_exhausted")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("rate-limit")
        || lower.contains("too many requests")
    {
        return RetryKind::RateLimited;
    }
    if matches!(status, Some(503 | 529))
        || lower.contains("unavailable")
        || lower.contains("overloaded")
        || lower.contains("no capacity")
    {
        return RetryKind::ServerError;
    }
    if lower.contains("connection refused")
        || lower.contains("unexpected eof")
        || lower.contains("eof")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("connection closed")
        || lower.contains("stream idle timeout")
        || lower.contains("deadline exceeded")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("no such host")
        || lower.contains("network is unreachable")
        || lower.contains("tls:")
        || lower.contains("handshake")
    {
        return RetryKind::ConnectionError;
    }
    RetryKind::Temporary
}

/// Parses one `agy` backoff line, e.g. `I1229 22:00:00.123456 123
/// machine_generate.go:456] Run: attempt 2 failed (HTTP 503 Service
/// Unavailable), retrying in 2s`. agy retries stream EOFs, idle timeouts, and
/// 503 or 429 errors without an ACP update, so this line is the only live
/// signal the turn is retrying.
fn antigravity_retry_log_line(line: &str) -> Option<(RetryKind, String)> {
    let captures = antigravity_retry_line_regex().captures(line.trim_end())?;
    let attempt = captures.get(1)?.as_str();
    let detail = captures
        .get(2)?
        .as_str()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if detail.is_empty() {
        return None;
    }
    let minutes = captures.get(3).map(|value| value.as_str());
    let seconds = captures.get(4)?.as_str();
    let unit = captures.get(5)?.as_str();
    if !seconds.parse::<f64>().is_ok_and(|seconds| seconds > 0.0) {
        return None;
    }
    let delay = match (minutes, unit) {
        (Some(minutes), _) => format!("{minutes}m {seconds}s"),
        (None, "ms") => format!("{seconds}ms"),
        (None, _) => format!("{seconds}s"),
    };
    let kind = antigravity_retry_kind(&detail);
    let message = format!("attempt {attempt}, next try in {delay}: {detail}");
    let message = message
        .chars()
        .take(ANTIGRAVITY_RETRY_MESSAGE_CHARS)
        .collect();
    Some((kind, message))
}

/// Waits for the next retry-log poll tick, or never resolves when the turn is
/// not watching a log.
async fn wait_for_retry_log_tick(tick: &mut Option<tokio::time::Interval>) {
    match tick {
        Some(tick) => {
            tick.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Watches `agy`'s per-home log while a turn runs. Only bytes appended after
/// the turn started are parsed, a shrunken file restarts from zero because
/// `agy` rewrites it on spawn, and a trailing partial line waits for the next
/// poll.
struct AntigravityRetryLog {
    path: PathBuf,
    offset: u64,
    pending: String,
}

impl AntigravityRetryLog {
    fn new(path: PathBuf) -> Self {
        let offset = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        Self {
            path,
            offset,
            pending: String::new(),
        }
    }

    fn poll(&mut self) -> Vec<(RetryKind, String)> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(size) = std::fs::metadata(&self.path).map(|meta| meta.len()) else {
            return Vec::new();
        };
        if size < self.offset {
            self.offset = 0;
            self.pending.clear();
        }
        if size == self.offset {
            return Vec::new();
        }
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let cap = (size - self.offset).min(ANTIGRAVITY_RETRY_LOG_CHUNK);
        let mut bytes = Vec::new();
        if file.take(cap).read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        self.offset += bytes.len() as u64;
        self.pending.push_str(&String::from_utf8_lossy(&bytes));
        let mut retries = Vec::new();
        while let Some(newline) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=newline).collect();
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(retry) = antigravity_retry_log_line(line) {
                retries.push(retry);
            }
        }
        if self.pending.len() > ANTIGRAVITY_RETRY_LOG_CHUNK as usize {
            self.pending.clear();
        }
        retries
    }
}

/// agy forwards a background child's tool calls onto the root session with a
/// `<child uuid>:<call id>` toolCallId. A child row on the root splits a
/// streaming reply and clutters the transcript, so it is dropped there.
fn antigravity_forwarded_child_tool(update: &Value, session_id: &str) -> bool {
    let Some(tool_call_id) = update.get("toolCallId").and_then(Value::as_str) else {
        return false;
    };
    tool_call_id
        .split_once(':')
        .is_some_and(|(prefix, suffix)| {
            !suffix.trim().is_empty() && prefix != session_id && is_uuid_shape(prefix)
        })
}

/// agy reports its checklist as a `Run update_steps` tool call, never as an
/// ACP plan update. A child checklist must not replace the root plan.
fn antigravity_update_steps(update: &Value, session_id: &str) -> bool {
    if update.get("title").and_then(Value::as_str) != Some("Run update_steps") {
        return false;
    }
    if !matches!(
        update.get("kind").and_then(Value::as_str),
        None | Some("other")
    ) {
        return false;
    }
    !antigravity_forwarded_child_tool(update, session_id)
}

fn antigravity_update_steps_entries(update: &Value) -> Vec<crate::types::PlanEntry> {
    update
        .get("rawInput")
        .and_then(|input| input.get("steps"))
        .and_then(Value::as_array)
        .map(|steps| {
            steps
                .iter()
                .filter_map(|step| {
                    let title = step.get("title")?.as_str()?;
                    let status = match step.get("status").and_then(Value::as_str) {
                        Some("done") => "completed".to_string(),
                        Some(status) => crate::types::normalize_plan_status(status),
                        None => "pending".to_string(),
                    };
                    Some(crate::types::PlanEntry::item(
                        title,
                        status,
                        Some("medium".to_string()),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn is_uuid_shape(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(index, character)| match index {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_hexdigit(),
        })
}

/// A provider rate-limit error becomes a reached window with a reset, so the
/// existing limit resume can schedule the retry instead of leaving a raw
/// failure.
fn acp_usage_limit_reset(text: &str, now: i64) -> Option<i64> {
    crate::provider_failure::usage_limit_reset(text, now)
}

fn emit_usage_limit_snapshot(
    emit: &TurnEventSender,
    provider: Option<ProviderId>,
    key: &crate::types::ProviderKey,
    text: &str,
) {
    let now = chrono::Utc::now();
    let Some(reset) = acp_usage_limit_reset(text, now.timestamp()) else {
        return;
    };
    let weekly = text.to_ascii_lowercase().contains("weekly");
    let info = RateLimitInfo {
        plan_type: None,
        primary: Some(RateLimitWindow {
            used_percent: 100,
            window_duration_mins: weekly.then_some(10_080),
            resets_at: Some(reset),
        }),
        secondary: None,
        credits_balance: None,
        credits_unlimited: false,
        windows: Vec::new(),
        spend: None,
        local_usage: None,
        reset_credits: None,
        reported_at: now.to_rfc3339(),
    };
    let _ = emit.send(TurnEvent::RateLimits {
        provider: provider.unwrap_or(ProviderId::Claude),
        key: key.clone(),
        info: Box::new(info),
        profile: crate::adapters::TurnProfileSnapshot::Unspecified,
        codex_profile_digest: None,
    });
}

/// A whole reply that is one short provider diagnostic which leads with a
/// limit and names a reset is a failed turn, not an answer. Longer or
/// multi-line replies never qualify, so an actual answer about rate limits is
/// left alone.
fn acp_reply_limit_notice(text: &str) -> Option<&str> {
    let notice = text.trim();
    if notice.is_empty() || notice.len() > 2_048 || notice.contains('\n') {
        return None;
    }
    let lower = notice.to_ascii_lowercase();
    let leads = [
        "429",
        "quota exceeded",
        "quota reached",
        "quota has been exhausted",
        "usage limit reached",
        "usage limit exceeded",
        "rate limit exceeded",
        "rate_limit_exceeded",
        "resource_exhausted",
        "too many requests",
        "you have hit your",
    ];
    if !leads.iter().any(|lead| lower.starts_with(lead)) {
        return None;
    }
    acp_usage_limit_reset(notice, chrono::Utc::now().timestamp())?;
    Some(notice)
}

/// agy reports a provider failure as the only assistant text and still ends
/// the turn normally. Match a whole-message notice so the turn fails and the
/// user can retry instead of reading the notice as an answer.
fn antigravity_failure_notice(text: &str) -> Option<&str> {
    let notice = text.trim();
    if notice.starts_with(
        "Agent connection was lost and could not be re-established: Failed to rebuild agent:",
    ) {
        return Some(notice);
    }
    let body = notice.strip_prefix('\u{26a0}')?.strip_prefix(' ')?;
    if notice.lines().any(|line| line.trim().is_empty()) {
        return None;
    }
    const NETWORK_ISSUE: &str =
        "There was a network issue connecting to the server, please try again.";
    if body == NETWORK_ISSUE {
        return Some(notice);
    }
    let valid_rpc_code = |code: &str| {
        code.bytes().all(|byte| byte.is_ascii_digit())
            && code
                .parse::<u32>()
                .is_ok_and(|code| (400..=599).contains(&code) || (1..=16).contains(&code))
    };
    let valid_http_code = |code: &str| {
        code.bytes().all(|byte| byte.is_ascii_digit())
            && code
                .parse::<u32>()
                .is_ok_and(|code| (400..=599).contains(&code))
    };
    const RPC_STATUSES: [&str; 16] = [
        "CANCELLED",
        "UNKNOWN",
        "INVALID_ARGUMENT",
        "DEADLINE_EXCEEDED",
        "NOT_FOUND",
        "ALREADY_EXISTS",
        "PERMISSION_DENIED",
        "RESOURCE_EXHAUSTED",
        "FAILED_PRECONDITION",
        "ABORTED",
        "OUT_OF_RANGE",
        "UNIMPLEMENTED",
        "INTERNAL",
        "UNAVAILABLE",
        "DATA_LOSS",
        "UNAUTHENTICATED",
    ];
    for status in RPC_STATUSES {
        let Some(rest) = body.strip_prefix(status) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix(" (code ") else {
            continue;
        };
        let digits = rest
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>();
        let Some(tail) = rest[digits.len()..].strip_prefix(')') else {
            continue;
        };
        if !valid_rpc_code(&digits) {
            continue;
        }
        if tail.is_empty() {
            return Some(notice);
        }
        if let Some(after) = tail.strip_prefix(':') {
            if after.is_empty()
                || after.starts_with(' ')
                || after.starts_with('\n')
                || after.starts_with("\r\n")
            {
                return Some(notice);
            }
        }
    }
    for label in ["agent executor error", "failed to construct executor"] {
        let Some(tail) = body.strip_prefix(label) else {
            continue;
        };
        if tail.is_empty() {
            return Some(notice);
        }
        if let Some(after) = tail.strip_prefix(':') {
            if after.is_empty()
                || after.starts_with(' ')
                || after.starts_with('\n')
                || after.starts_with("\r\n")
            {
                return Some(notice);
            }
        }
    }
    if let Some(tail) = body.strip_prefix("request failed (code ") {
        if let Some((code, rest)) = tail.split_once(')') {
            if valid_http_code(code) {
                if let Some(after) = rest.strip_prefix(':') {
                    if after.is_empty()
                        || after.starts_with(' ')
                        || after.starts_with('\n')
                        || after.starts_with("\r\n")
                    {
                        return Some(notice);
                    }
                }
            }
        }
    }
    if let Some(tail) = body.strip_prefix("request failed with status ") {
        if let Some((code, after)) = tail.split_once(':') {
            if valid_http_code(code)
                && (after.is_empty()
                    || after.starts_with(' ')
                    || after.starts_with('\n')
                    || after.starts_with("\r\n"))
            {
                return Some(notice);
            }
        }
    }
    if let Some(tail) = body.strip_prefix("request failed with empty body (code ") {
        if let Some(code) = tail.strip_suffix(')') {
            if valid_http_code(code) {
                return Some(notice);
            }
        }
    }
    None
}

/// Antigravity can end a failed prompt normally after reporting that its
/// session cannot be resumed. Retire that child so the next turn starts a
/// fresh session instead of writing to the same wedged agent.
fn antigravity_session_loss_notice(notice: &str) -> bool {
    let body = notice.trim().trim_start_matches('\u{26a0}').trim_start();
    body.starts_with("failed to construct executor: plan model not specified")
        || body.contains("unknown model key MODEL_PLACEHOLDER_")
        || body.contains("Failed to rebuild agent: ")
        || body.contains("Corrupted thought signature")
        || body.contains("INVALID_MEDIA")
        || body.contains("the file or media data is empty, corrupted, or malformed")
}

fn antigravity_session_database(profile: &Path, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty()
        || !session_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(
        profile
            .join("antigravity-acp")
            .join("conversations")
            .join(format!("{session_id}.db")),
    )
}

fn antigravity_open_session_database(profile: &Path, session_id: &str) -> Option<Connection> {
    let path = antigravity_session_database(profile, session_id)?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let database = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = database.busy_timeout(Duration::from_millis(100));
    Some(database)
}

/// The last trajectory step before a prompt. A session whose database does not
/// exist yet starts at -1, so its first turn can still prove a new final step.
fn antigravity_session_baseline(profile: &Path, session_id: &str) -> Option<i64> {
    let path = antigravity_session_database(profile, session_id)?;
    if !path.exists() {
        return Some(-1);
    }
    let database = antigravity_open_session_database(profile, session_id)?;
    database
        .query_row("SELECT COALESCE(MAX(idx), -1) FROM steps", [], |row| {
            row.get(0)
        })
        .optional()
        .ok()
        .flatten()
}

/// Length-delimited protobuf fields only. Trajectory payloads are native
/// protobuf, so a malformed or unknown wire shape never counts as proof.
fn antigravity_proto_varint(bytes: &[u8], offset: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in 0..10 {
        let byte = *bytes.get(*offset)?;
        *offset += 1;
        value |= u64::from(byte & 0x7f) << (shift * 7);
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

fn antigravity_proto_fields(bytes: &[u8]) -> Option<Vec<(u64, &[u8])>> {
    let mut fields = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let key = antigravity_proto_varint(bytes, &mut offset)?;
        match key % 8 {
            0 => {
                antigravity_proto_varint(bytes, &mut offset)?;
            }
            1 => offset = offset.checked_add(8)?,
            5 => offset = offset.checked_add(4)?,
            2 => {
                let length = usize::try_from(antigravity_proto_varint(bytes, &mut offset)?).ok()?;
                let end = offset.checked_add(length)?;
                fields.push((key / 8, bytes.get(offset..end)?));
                offset = end;
            }
            _ => return None,
        }
        if offset > bytes.len() {
            return None;
        }
    }
    Some(fields)
}

fn antigravity_proto_messages(bytes: &[u8], field: u64) -> Option<Vec<&[u8]>> {
    Some(
        antigravity_proto_fields(bytes)?
            .into_iter()
            .filter_map(|(number, value)| (number == field).then_some(value))
            .collect(),
    )
}

fn antigravity_planner_has_tool_calls(payload: &[u8]) -> Option<bool> {
    let planner = antigravity_proto_messages(payload, ANTIGRAVITY_PLANNER_STEP_FIELD)?
        .into_iter()
        .next()?;
    let calls = antigravity_proto_messages(planner, ANTIGRAVITY_PLANNER_TOOL_CALL_FIELD)?;
    Some(!calls.is_empty())
}

/// A silent Antigravity prompt is finished only when its own native trajectory
/// gained a done planner response with no tool calls after the prompt started.
fn antigravity_turn_finished(profile: &Path, session_id: &str, baseline: i64) -> bool {
    let Some(database) = antigravity_open_session_database(profile, session_id) else {
        return false;
    };
    let row: Option<(i64, i64, i64, Vec<u8>)> = database
        .query_row(
            "SELECT step_type, status, step_format,
                    CASE WHEN length(step_payload) <= ?1 THEN step_payload ELSE x'' END
             FROM steps WHERE idx > ?2 ORDER BY idx DESC LIMIT 1",
            rusqlite::params![ANTIGRAVITY_STEP_MAX_BYTES, baseline],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((step_type, status, step_format, payload)) = row else {
        return false;
    };
    step_type == ANTIGRAVITY_PLANNER_RESPONSE
        && status == ANTIGRAVITY_STEP_DONE
        && step_format == 0
        && antigravity_planner_has_tool_calls(&payload) == Some(false)
}

/// Output that keeps a prompt open. Metadata and usage updates do not count.
fn acp_turn_activity(variant: &str) -> bool {
    matches!(
        variant,
        "agent_message"
            | "agent_message_chunk"
            | "agent_thought"
            | "agent_thought_chunk"
            | "tool_call"
            | "tool_call_update"
            | "tool_call_content_chunk"
            | "terminal_output_chunk"
            | "terminal_update"
            | "plan"
            | "plan_update"
            | "plan_removed"
            | "compaction_update"
            | "compaction_summary_chunk"
    )
}

/// ACP carries prompt suggestions as content blocks. Accepting one inserts
/// plain text, so only an all-text candidate can be offered; each update
/// replaces the list, so a list with nothing offerable withdraws the last
/// suggestion by sending an empty text.
fn emit_prompt_suggestions_update(update: &Value, prompt: &str, emit: &TurnEventSender) {
    let text = update
        .get("suggestions")
        .and_then(Value::as_array)
        .and_then(|suggestions| {
            suggestions.iter().find_map(|suggestion| {
                let blocks = suggestion.get("prompt").and_then(Value::as_array)?;
                let mut joined = String::new();
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) != Some("text") {
                        return None;
                    }
                    joined.push_str(block.get("text").and_then(Value::as_str).unwrap_or(""));
                }
                Some(joined)
            })
        })
        .and_then(|text| crate::prompt_suggestion::offerable_prompt_suggestion(&text, prompt))
        .unwrap_or_default();
    let _ = emit.send(TurnEvent::PromptSuggestion { text });
}

fn acp_terminal_command(update: &Value, terminals: &mut HashMap<String, String>) -> bool {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    if variant != "terminal_update" && variant != "terminal_output_chunk" {
        return false;
    }
    let Some(id) = update.get("terminalId").and_then(Value::as_str) else {
        return false;
    };
    let Some(command) = update
        .get("command")
        .and_then(Value::as_str)
        .filter(|command| !command.trim().is_empty())
    else {
        return false;
    };
    terminals.insert(id.to_string(), command.to_string());
    true
}

fn acp_background_roster(
    update: &Value,
    terminals: &HashMap<String, String>,
) -> Option<Vec<BackgroundTask>> {
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("state_update") {
        return None;
    }
    let entries = update.get("background")?.as_array()?;
    Some(
        entries
            .iter()
            .filter_map(|entry| {
                let kind = match entry.get("type").and_then(Value::as_str)? {
                    "terminal" => BackgroundTaskKind::Command,
                    "monitor" => BackgroundTaskKind::Monitor,
                    _ => return None,
                };
                let id = entry
                    .get("terminalId")
                    .or_else(|| entry.get("taskId"))
                    .or_else(|| entry.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())?;
                Some(BackgroundTask {
                    id: id.to_string(),
                    kind,
                    description: terminals.get(id).cloned(),
                    awaited: false,
                    needs_user_action: false,
                    outcome: None,
                })
            })
            .collect(),
    )
}

/// A concrete `exitStatus` marks an ACP terminal as exited. Drop it from the
/// live roster at that event; waiting for the next `state_update` roster leaves
/// a finished command listed as running.
fn acp_terminal_exited(update: &Value) -> Option<&str> {
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("terminal_update") {
        return None;
    }
    if !update
        .get("exitStatus")
        .is_some_and(|status| !status.is_null())
    {
        return None;
    }
    update.get("terminalId").and_then(Value::as_str)
}

/// The exit status a terminal reported. ACP sends `{exitCode, signal}` and an
/// older shape sends `{code}`. An exit status without either is kept as a
/// signal so the row survives instead of vanishing.
fn acp_terminal_outcome(update: &Value) -> Option<BackgroundOutcome> {
    let status = update.get("exitStatus")?;
    if status.is_null() {
        return None;
    }
    if let Some(code) = status
        .get("exitCode")
        .or_else(|| status.get("code"))
        .and_then(Value::as_i64)
    {
        return Some(BackgroundOutcome::Exited(code));
    }
    Some(BackgroundOutcome::Signaled)
}

fn update_acp_background(
    update: &Value,
    terminals: &mut HashMap<String, String>,
    exited: &mut std::collections::HashSet<String>,
    tasks: &mut Vec<BackgroundTask>,
    emit: &dyn Fn(TurnEvent),
) {
    if let Some(id) = acp_terminal_exited(update) {
        exited.insert(id.to_string());
        let outcome = acp_terminal_outcome(update);
        let failed = match &outcome {
            Some(BackgroundOutcome::Exited(code)) => *code != 0,
            Some(BackgroundOutcome::Signaled) => true,
            None => false,
        };
        let running = tasks.iter().any(|task| task.id == id);
        if failed && running {
            if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
                task.outcome = outcome;
                task.awaited = false;
                task.needs_user_action = false;
            }
            terminals.remove(id);
            emit(TurnEvent::BackgroundTasks {
                tasks: tasks.clone(),
            });
            return;
        }
        let removed = tasks
            .iter()
            .position(|task| task.id == id)
            .map(|index| tasks.remove(index));
        terminals.remove(id);
        if removed.is_some() {
            emit(TurnEvent::BackgroundTasks {
                tasks: tasks.clone(),
            });
        }
        return;
    }
    let command_changed = acp_terminal_command(update, terminals);
    if command_changed {
        let mut changed = false;
        for task in tasks.iter_mut() {
            if let Some(command) = terminals.get(&task.id) {
                if task.description.as_deref() != Some(command.as_str()) {
                    task.description = Some(command.clone());
                    changed = true;
                }
            }
        }
        if changed {
            emit(TurnEvent::BackgroundTasks {
                tasks: tasks.clone(),
            });
        }
    }
    let Some(mut next) = acp_background_roster(update, terminals) else {
        return;
    };
    // A stale roster can still list a terminal that just exited. Drop it so
    // the row cannot come back, then keep the failed receipt as the record.
    next.retain(|task| !exited.contains(&task.id));
    for task in tasks.iter().filter(|task| task.outcome.is_some()) {
        match next.iter_mut().find(|candidate| candidate.id == task.id) {
            Some(candidate) => {
                candidate.outcome = task.outcome.clone();
                candidate.needs_user_action = task.needs_user_action;
            }
            None => next.push(task.clone()),
        }
    }
    if *tasks != next {
        *tasks = next;
        emit(TurnEvent::BackgroundTasks {
            tasks: tasks.clone(),
        });
    }
}

fn is_acp_background_update(update: &Value) -> bool {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    variant == "terminal_update"
        || (variant == "state_update" && update.get("background").is_some())
}

/// Session metadata the idle pump keeps for the next turn's pre-prompt drain.
/// Turn content (message chunks, tool updates, terminal output) never enters
/// this buffer, so a long idle thread cannot evict the metadata that matters.
fn is_acp_deferred_metadata(update: &Value) -> bool {
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("current_mode_update" | "session_info_update" | "usage_update" | "goal_updated")
    )
}

/// Keeps the latest value per session and update type.
fn defer_acp_metadata(
    deferred: &mut HashMap<String, Vec<Value>>,
    session_id: &str,
    update: &Value,
) {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    let updates = deferred.entry(session_id.to_string()).or_default();
    if let Some(existing) = updates
        .iter_mut()
        .find(|existing| existing.get("sessionUpdate").and_then(Value::as_str) == Some(variant))
    {
        *existing = update.clone();
    } else {
        updates.push(update.clone());
    }
}

/// Applies one `session/update` to a roster kept for a session other than the
/// running turn's. Metadata stays buffered for that session's next drain;
/// turn content belongs to no open prompt and is dropped.
fn apply_idle_session_update(
    session_id: &str,
    update: &Value,
    sessions: &mut HashMap<String, SessionBackground>,
    deferred: &mut HashMap<String, Vec<Value>>,
) {
    let Some(state) = sessions.get_mut(session_id) else {
        return;
    };
    if is_acp_background_update(update) {
        let late = state.late.clone();
        update_acp_background(
            update,
            &mut state.terminals,
            &mut state.exited,
            &mut state.tasks,
            &|event| late(event),
        );
    } else if is_acp_deferred_metadata(update) {
        defer_acp_metadata(deferred, session_id, update);
    }
}

/// Substantive self-started updates that open an inferred wake turn. Passive
/// session metadata, usage, state, and compaction reports stay out: neither a
/// compaction report nor a status frame is the agent doing new work, and an
/// empty thought chunk carries nothing.
fn acp_wake_update(update: &Value) -> bool {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match variant {
        "agent_message_chunk" | "agent_thought_chunk" => update
            .get("content")
            .and_then(|content| content.get("text"))
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty()),
        "agent_message" | "agent_thought" => update
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.is_empty())
                })
            }),
        "tool_call" => true,
        "tool_call_update" => !matches!(
            update.get("status").and_then(Value::as_str),
            Some("completed" | "failed")
        ),
        "plan" => true,
        "plan_update" => update.get("plan").is_some_and(|plan| !plan.is_null()),
        _ => false,
    }
}

/// What one self-started update did to an open wake turn.
enum WakeStep {
    /// The agent reported its own turn over.
    Ended,
    /// Substantive work refreshed the quiet timer.
    Activity,
    /// Usage or session metadata: applied without refreshing the timer.
    Passive,
}

/// The live state one inferred wake turn carries between updates.
struct WakeTurnState {
    reply: AcpReply,
    usage: Option<TurnUsage>,
    stop_reason: Option<String>,
    terminals: HashMap<String, String>,
    exited: HashSet<String>,
    tasks: Vec<BackgroundTask>,
}

struct WakeTurnContext<'a> {
    session_id: &'a str,
    key: &'a crate::types::ProviderKey,
    dialect: AcpDialect,
    tool_cwd: Option<&'a Path>,
    session_modes: &'a Mutex<HashMap<String, String>>,
}

fn apply_wake_update(
    update: &Value,
    context: &WakeTurnContext<'_>,
    emit: &TurnEventSender,
    state: &mut WakeTurnState,
) -> WakeStep {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    if variant == "state_update" {
        let status = update.get("state").and_then(Value::as_str).unwrap_or("");
        if status == "idle" || status == "requires_action" {
            if update.get("background").is_some() {
                let before = state.tasks.clone();
                update_acp_background(
                    update,
                    &mut state.terminals,
                    &mut state.exited,
                    &mut state.tasks,
                    &|event| {
                        let _ = emit.send(event);
                    },
                );
                if state.tasks != before {
                    return WakeStep::Activity;
                }
            }
            if let Some(reason) = update.get("stopReason").and_then(Value::as_str) {
                state.stop_reason = Some(reason.to_string());
            }
            if let Some(usage) = update.get("usage") {
                state.usage = Some(parse_usage(usage));
            }
            return WakeStep::Ended;
        }
    }
    let before = state.tasks.clone();
    update_acp_background(
        update,
        &mut state.terminals,
        &mut state.exited,
        &mut state.tasks,
        &|event| {
            let _ = emit.send(event);
        },
    );
    let background_changed = state.tasks != before;
    if variant == "current_mode_update" {
        remember_mode(
            context.session_modes,
            context.session_id,
            update.get("currentModeId").and_then(Value::as_str),
        );
    }
    emit_acp_compaction(update, emit, &mut state.reply);
    handle_session_update(
        update,
        context.key,
        emit,
        &mut state.reply,
        context.tool_cwd,
        context.session_id,
    );
    if variant == "usage_update" && context.dialect.usage_ends_turn() {
        return WakeStep::Ended;
    }
    let passive = matches!(
        variant,
        "usage_update"
            | "session_info_update"
            | "goal_updated"
            | "current_mode_update"
            | "prompt_suggestions_update"
            | "state_update"
    );
    if background_changed || !passive {
        WakeStep::Activity
    } else {
        WakeStep::Passive
    }
}

/// Settles the running roster inherited by a Kimi wake turn and keeps the
/// tasks that started during the wake turn pinned for the next one.
fn settle_wake_pinned_background(
    tasks: &mut Vec<BackgroundTask>,
    terminals: &mut HashMap<String, String>,
    exited: &mut HashSet<String>,
    prior: &HashSet<String>,
    emit: &TurnEventSender,
) {
    let before = tasks.clone();
    let mut settled = Vec::new();
    tasks.retain(|task| {
        if task.outcome.is_none() && prior.contains(&task.id) {
            settled.push(task.id.clone());
            false
        } else {
            true
        }
    });
    for id in settled {
        terminals.remove(&id);
        exited.insert(id);
    }
    if *tasks != before {
        let _ = emit.send(TurnEvent::BackgroundTasks {
            tasks: tasks.clone(),
        });
    }
}

/// True while frames that trail a Stop still belong to the stopped work. An
/// elapsed grace is dropped from the shared slot.
fn in_wake_stop_grace(stopped_at: &Mutex<Option<Instant>>, grace: Duration) -> bool {
    let mut slot = stopped_at
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match *slot {
        Some(at) if at.elapsed() < grace => true,
        Some(_) => {
            *slot = None;
            false
        }
        None => false,
    }
}

/// Resolves when the turn is cancelled. A dropped sender means no one can
/// cancel this turn any more, so it waits forever instead of stopping it.
async fn wait_wake_cancel(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Applies one buffered session-metadata update from the pre-prompt drain.
fn apply_acp_idle_metadata(
    update: &Value,
    session_id: &str,
    key: &crate::types::ProviderKey,
    session_modes: &Mutex<HashMap<String, String>>,
    emit: &TurnEventSender,
) {
    match update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "current_mode_update" => remember_mode(
            session_modes,
            session_id,
            update.get("currentModeId").and_then(Value::as_str),
        ),
        "session_info_update" | "usage_update" | "goal_updated" => {
            let mut stale_reply = AcpReply::default();
            handle_session_update(update, key, emit, &mut stale_reply, None, session_id);
        }
        _ => {}
    }
}

/// Clears the TUI rows of every roster in the map through the late sender of
/// the thread that owns it.
fn clear_idle_sessions(sessions: &mut HashMap<String, SessionBackground>) {
    for state in sessions.values() {
        if !state.tasks.is_empty() {
            (state.late)(TurnEvent::BackgroundTasks { tasks: Vec::new() });
        }
    }
    sessions.clear();
}

/// Clears rosters whose runtime was replaced: the turn's own thread goes
/// through its emit so the clear stays ordered with the turn's events, and any
/// other thread's row clears through that session's late sender.
fn clear_replaced_idle_sessions(
    sessions: HashMap<String, SessionBackground>,
    thread_id: &str,
    emit: &TurnEventSender,
) {
    for state in sessions.values() {
        if state.tasks.is_empty() {
            continue;
        }
        if state.thread_id == thread_id {
            let _ = emit.send(TurnEvent::BackgroundTasks { tasks: Vec::new() });
        } else {
            (state.late)(TurnEvent::BackgroundTasks { tasks: Vec::new() });
        }
    }
}

/// Keeps reading the background rosters after their turns settled. The next
/// turn (or dispose) stops the pump and gets the receiver and rosters back; a
/// terminal exit or a closed connection reaches the TUI through the late
/// event sender of the session's own thread so the rows clear and the
/// background inhibitor releases.
async fn idle_background_pump(
    seed: IdleBackgroundSeed,
    mut exit: tokio::sync::watch::Receiver<bool>,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) -> IdleBackgroundState {
    let IdleBackgroundSeed {
        mut receiver,
        mut sessions,
        mut deferred,
        mut wake_updates,
        wake,
        wake_thread,
        wake_sender,
        stopped_at,
        stop_grace,
    } = seed;
    // A connection that is already dead has no running task left.
    if *exit.borrow() {
        clear_idle_sessions(&mut sessions);
        return IdleBackgroundState {
            receiver,
            sessions,
            deferred,
            wake_updates,
        };
    }
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => break,
            _ = exit.changed() => {
                // The agent connection closed or the runtime retired, so no
                // background task can still be running. Release the rows and
                // the inhibitor before handing the receiver back.
                clear_idle_sessions(&mut sessions);
                break;
            }
            notification = receiver.recv() => {
                let Some(notification) = notification else {
                    clear_idle_sessions(&mut sessions);
                    break;
                };
                let AcpNotification::Update { method, params } = notification else {
                    continue;
                };
                if method != "session/update" {
                    continue;
                }
                let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                let Some(update) = params.get("update") else {
                    continue;
                };
                // A self-started substantive update opens an inferred wake
                // turn. Hand the update to the wake turn and let the runtime
                // know, instead of dropping it as stale turn content. A frame
                // that trails a Stop is the stopped work's, not new work.
                if acp_wake_update(update) && !in_wake_stop_grace(&stopped_at, stop_grace) {
                    if let (Some(state), Some(sender)) = (sessions.get(session_id), wake_sender.as_ref()) {
                        let thread_id = state.thread_id.clone();
                        *wake_thread.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                            Some(thread_id.clone());
                        wake_updates.push((session_id.to_string(), update.clone()));
                        wake.store(true, Ordering::Release);
                        sender(thread_id);
                        break;
                    }
                }
                apply_idle_session_update(session_id, update, &mut sessions, &mut deferred);
            }
        }
    }
    IdleBackgroundState {
        receiver,
        sessions,
        deferred,
        wake_updates,
    }
}

/// ACP compaction reports arrive either as the standard `compaction_update`
/// notification or as OpenCode's `session_info_update` marker, which it sends
/// when the client did not advertise `session.compaction` (Baton keeps the
/// strict built-in capability shape). The marker names the same statuses and
/// hides a `compaction.failed` defect's multi-line cause.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AcpCompactionStatus {
    InProgress,
    Completed,
    Failed { detail: Option<String> },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AcpCompactionReport {
    id: String,
    status: AcpCompactionStatus,
}

fn acp_compaction_report(update: &Value) -> Option<AcpCompactionReport> {
    let (id, status) = match update.get("sessionUpdate").and_then(Value::as_str)? {
        "compaction_update" => {
            let id = update
                .get("compactionId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())?;
            let error = update
                .get("error")
                .and_then(Value::as_str)
                .map(|error| acp_sanitized_line(error.trim(), ACP_TOOL_TITLE_MAX_CHARS))
                .filter(|error| !error.is_empty());
            let status = match update.get("status").and_then(Value::as_str)? {
                "in_progress" => AcpCompactionStatus::InProgress,
                "completed" => AcpCompactionStatus::Completed,
                "failed" => AcpCompactionStatus::Failed { detail: error },
                "cancelled" => AcpCompactionStatus::Cancelled,
                _ => return None,
            };
            (id, status)
        }
        "session_info_update" => {
            let marker = update
                .get("_meta")
                .and_then(|meta| meta.get("opencode/compaction"))?;
            let id = marker
                .get("messageId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())?;
            let status = match marker.get("status").and_then(Value::as_str)? {
                "started" => AcpCompactionStatus::InProgress,
                "completed" => AcpCompactionStatus::Completed,
                "failed" => {
                    let error = marker.get("error");
                    let kind = error
                        .and_then(|error| error.get("type"))
                        .and_then(Value::as_str);
                    let message = error
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str);
                    if matches!(kind, Some("aborted" | "compaction.interrupted")) {
                        AcpCompactionStatus::Cancelled
                    } else if kind == Some("compaction.failed")
                        && message.is_some_and(|message| message.contains('\n'))
                    {
                        AcpCompactionStatus::Failed { detail: None }
                    } else {
                        let detail = message
                            .map(|message| {
                                acp_sanitized_line(message.trim(), ACP_TOOL_TITLE_MAX_CHARS)
                            })
                            .filter(|message| !message.is_empty());
                        AcpCompactionStatus::Failed { detail }
                    }
                }
                _ => return None,
            };
            (id, status)
        }
        _ => return None,
    };
    Some(AcpCompactionReport {
        id: id.to_string(),
        status,
    })
}

/// The reply state for one ACP prompt. `final_text` keeps the latest assistant
/// message, `since_tool` mirrors the runtime's pre-tool buffer so a compaction
/// start closes the exact text the runtime stores, and `last_flushed` is the
/// text already stored at the most recent tool boundary.
#[derive(Default)]
struct AcpReply {
    final_text: String,
    message_id: Option<String>,
    since_tool: String,
    /// Bytes of `since_tool` appended by chunks of the current message since
    /// its last complete snapshot. A snapshot replaces exactly this suffix.
    streamed_prefix_len: usize,
    last_flushed: Option<String>,
    running_tools: Vec<String>,
}

impl AcpReply {
    /// ACP chunks that share a message id belong to one assistant message. A
    /// new id closes the previous message, so the turn's final text is the
    /// last one and a pre-tool reply is not concatenated into the final
    /// answer.
    fn begin_message(&mut self, update: &Value) {
        let Some(id) = update
            .get("messageId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        if self.message_id.as_deref() != Some(id) {
            self.final_text.clear();
            self.streamed_prefix_len = 0;
            self.message_id = Some(id.to_string());
        }
    }

    /// A complete snapshot replaces the streamed prefix of its own message:
    /// every earlier message buffered since the last tool stays intact and
    /// only the chunks streamed for this one are swapped.
    fn apply_snapshot(&mut self, text: &str) {
        let keep = self
            .since_tool
            .len()
            .saturating_sub(self.streamed_prefix_len);
        self.since_tool.truncate(keep);
        self.since_tool.push_str(text);
        self.streamed_prefix_len = 0;
        self.final_text = text.to_string();
    }

    /// A tool start is a reply boundary only when it opens a new running tool.
    /// A progress update for a tool that is already running updates its row
    /// without closing the reply, and an empty id cannot match, so each empty
    /// start is its own boundary. A completed tool's id is no longer running,
    /// so a provider that reuses it starts a new tool.
    fn begin_tool(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return true;
        }
        if self.running_tools.iter().any(|running| running == id) {
            return false;
        }
        self.running_tools.push(id.to_string());
        true
    }

    fn finish_tool(&mut self, id: &str) {
        if !id.is_empty() {
            self.running_tools.retain(|running| running != id);
        }
    }

    /// The runtime flushes its pre-tool text at every new tool start. Mirror
    /// that boundary: take the text streamed since the previous tool, record
    /// it as the last flushed reply, and clear the message so text after the
    /// boundary is separate. A complete snapshot that replaced the streamed
    /// prefix is part of the buffer too, so it is closed with the rest.
    fn close_at_tool(&mut self) -> Option<String> {
        if self.since_tool.is_empty() {
            return None;
        }
        let text = std::mem::take(&mut self.since_tool);
        self.streamed_prefix_len = 0;
        self.last_flushed = Some(text.clone());
        if self.final_text.is_empty() || text.ends_with(&self.final_text) {
            self.final_text.clear();
        }
        Some(text)
    }

    /// The turn's final answer: the latest assistant message, or the reply
    /// already flushed at the most recent tool boundary when no new message
    /// followed it.
    fn completion_text(&self) -> String {
        if self.final_text.is_empty() {
            self.last_flushed.clone().unwrap_or_default()
        } else {
            self.final_text.clone()
        }
    }
}

/// Render an ACP compaction report as the same `compact` tool row a Codex
/// context compaction gets. A cancelled or failed compaction is a failed row;
/// the turn continues and the provider's own error still fails it.
///
/// A compaction start is a tool boundary: it closes the text streamed since
/// the previous tool exactly like the runtime flushes its pre-tool buffer, so
/// a turn that ends right after the boundary still reports the closed reply
/// as its final answer.
fn emit_acp_compaction(
    update: &Value,
    emit: &TurnEventSender,
    reply: &mut AcpReply,
) -> Option<String> {
    let report = acp_compaction_report(update)?;
    let id = Some(format!("compaction:{}", report.id));
    match report.status {
        AcpCompactionStatus::InProgress => {
            let starts = reply.begin_tool(id.as_deref().unwrap_or(""));
            emit_tool_started(
                emit,
                id,
                "compact".into(),
                Some("compacting context".into()),
                None,
            );
            if starts {
                reply.close_at_tool()
            } else {
                None
            }
        }
        AcpCompactionStatus::Completed => {
            reply.finish_tool(id.as_deref().unwrap_or(""));
            let _ = emit.send(TurnEvent::ToolCompleted {
                id,
                tool: "compact".into(),
                detail: Some("context compacted".into()),
                exit_code: Some(0),
                declined: false,
            });
            None
        }
        AcpCompactionStatus::Failed { detail } => {
            reply.finish_tool(id.as_deref().unwrap_or(""));
            let detail = match detail {
                Some(detail) => format!("failed: {detail}"),
                None => "failed".into(),
            };
            let _ = emit.send(TurnEvent::ToolCompleted {
                id,
                tool: "compact".into(),
                detail: Some(detail),
                exit_code: Some(1),
                declined: false,
            });
            None
        }
        AcpCompactionStatus::Cancelled => {
            reply.finish_tool(id.as_deref().unwrap_or(""));
            let _ = emit.send(TurnEvent::ToolCompleted {
                id,
                tool: "compact".into(),
                detail: Some("cancelled".into()),
                exit_code: Some(1),
                declined: false,
            });
            None
        }
    }
}

fn handle_session_update(
    update: &Value,
    provider: &crate::types::ProviderKey,
    emit: &TurnEventSender,
    reply: &mut AcpReply,
    cwd: Option<&Path>,
    session_id: &str,
) {
    let variant = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match variant {
        "agent_message_chunk" => {
            reply.begin_message(update);
            let text = update
                .get("content")
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !text.is_empty() {
                reply.final_text.push_str(text);
                reply.since_tool.push_str(text);
                reply.streamed_prefix_len += text.len();
                let _ = emit.send(TurnEvent::TextDelta {
                    text: text.to_string(),
                });
            }
        }
        "agent_message" => {
            reply.begin_message(update);
            if let Some(blocks) = update.get("content").and_then(Value::as_array) {
                let text: String = blocks
                    .iter()
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty() {
                    reply.apply_snapshot(&text);
                    let _ = emit.send(TurnEvent::AssistantText {
                        text: reply.final_text.clone(),
                    });
                }
            }
        }
        "session_info_update" => {
            let Some(goal) = update
                .get("_meta")
                .and_then(|meta| meta.get("opencode/goal"))
            else {
                return;
            };
            let reported = if goal.is_null() {
                Some((None, GoalStatus::Active))
            } else {
                let objective = goal
                    .get("objective")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|objective| !objective.is_empty());
                let status = match goal.get("status").and_then(Value::as_str) {
                    Some(value) => GoalStatus::parse(value),
                    None => Some(GoalStatus::Active),
                };
                objective
                    .zip(status)
                    .map(|(objective, status)| (Some(objective.to_string()), status))
            };
            if let Some((goal, status)) = reported {
                let _ = emit.send(TurnEvent::ThreadGoal { goal, status });
            }
        }
        "goal_updated" => {
            let status = update.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "cleared" {
                let _ = emit.send(TurnEvent::ThreadGoal {
                    goal: None,
                    status: GoalStatus::Active,
                });
                return;
            }
            let Some(objective) = update
                .get("objective")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|objective| !objective.is_empty())
            else {
                return;
            };
            let status = match status {
                "active" => GoalStatus::Active,
                "user_paused" | "back_off_paused" | "no_progress_paused" | "infra_paused"
                | "doom_loop_paused" => GoalStatus::Paused,
                "blocked" => GoalStatus::Blocked,
                "budget_limited" => GoalStatus::BudgetLimited,
                "usage_limited" => GoalStatus::UsageLimited,
                "complete" => GoalStatus::Complete,
                _ => return,
            };
            let _ = emit.send(TurnEvent::ThreadGoal {
                goal: Some(objective.to_string()),
                status,
            });
        }
        "usage_update" => {
            if let Some(used) = update
                .get("used")
                .and_then(Value::as_i64)
                .filter(|used| *used >= 0)
            {
                let _ = emit.send(TurnEvent::ContextUsed { tokens: used });
            }
            if let Some(size) = update
                .get("size")
                .and_then(Value::as_i64)
                .filter(|size| *size > 0)
            {
                let _ = emit.send(TurnEvent::ContextWindow { tokens: size });
            }
        }
        "plan" => {
            let _ = emit.send(TurnEvent::PlanUpdated {
                provider: provider.clone(),
                plan_id: None,
                turn_id: None,
                entries: plan_entries(update.get("entries")),
                explanation: None,
            });
        }
        "plan_update" => {
            let plan = update.get("plan");
            let Some(plan) = plan else {
                return;
            };
            let entries = match plan.get("type").and_then(Value::as_str) {
                Some("items") => plan_entries(plan.get("entries")),
                Some("markdown") => {
                    let Some(content) = plan.get("content").and_then(Value::as_str) else {
                        return;
                    };
                    vec![crate::types::PlanEntry::markdown(content)]
                }
                Some("file") => {
                    let Some(uri) = plan.get("uri").and_then(Value::as_str) else {
                        return;
                    };
                    vec![crate::types::PlanEntry::file(uri)]
                }
                Some(other) => vec![crate::types::PlanEntry::item(
                    format!("[unsupported ACP plan: {other}]"),
                    "pending",
                    None,
                )],
                None => return,
            };
            let _ = emit.send(TurnEvent::PlanUpdated {
                provider: provider.clone(),
                plan_id: plan
                    .get("planId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                turn_id: None,
                entries,
                explanation: None,
            });
        }
        "plan_removed" => {
            if let Some(plan_id) = update.get("planId").and_then(Value::as_str) {
                let _ = emit.send(TurnEvent::PlanRemoved {
                    provider: provider.clone(),
                    plan_id: plan_id.to_string(),
                });
            }
        }
        "tool_call" | "tool_call_update" => {
            if provider.builtin() == Some(crate::types::ProviderId::Antigravity)
                && antigravity_forwarded_child_tool(update, session_id)
            {
                return;
            }
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let tool_call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if antigravity_update_steps(update, session_id) {
                let entries = antigravity_update_steps_entries(update);
                if !entries.is_empty() {
                    let _ = emit.send(TurnEvent::PlanUpdated {
                        provider: provider.clone(),
                        plan_id: None,
                        turn_id: None,
                        entries,
                        explanation: None,
                    });
                }
                return;
            }
            let path = tool_call_path(update);
            let tool = tool_call_label(&title, path.as_deref(), cwd);
            let detail = path.unwrap_or_else(|| tool_call_id.clone());
            let status = update.get("status").and_then(Value::as_str).unwrap_or("");
            let detail = acp_tool_detail(update, &tool, &detail);
            match status {
                "completed" | "failed" => {
                    reply.finish_tool(&tool_call_id);
                    if status == "completed" {
                        if let Some(patch) =
                            acp_tool_call_diff(update.get("content").unwrap_or(&Value::Null))
                        {
                            let _ = emit.send(TurnEvent::DiffPatch {
                                text: patch,
                                fallback: false,
                            });
                        }
                    }
                    if let Some(output) = acp_tool_call_output(update) {
                        let _ = emit.send(TurnEvent::ToolOutput {
                            id: (!tool_call_id.is_empty()).then_some(tool_call_id.clone()),
                            output,
                        });
                    }
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: (!tool_call_id.is_empty()).then_some(tool_call_id.clone()),
                        tool,
                        detail: Some(detail),
                        exit_code: if status == "failed" { Some(1) } else { Some(0) },
                        declined: false,
                    });
                }
                _ => {
                    let input = update.get("rawInput").and_then(tool_input_json);
                    if reply.begin_tool(&tool_call_id) {
                        reply.close_at_tool();
                    }
                    emit_tool_started(
                        emit,
                        (!tool_call_id.is_empty()).then_some(tool_call_id.clone()),
                        tool,
                        Some(detail),
                        input,
                    );
                }
            }
        }
        _ => {}
    }
}

impl AcpAdapter {
    pub fn new(provider: ProviderId, spawner: HalvesSpawner) -> Self {
        AcpAdapter {
            key: provider.into(),
            builtin: Some(provider),
            dialect: AcpDialect::Generic,
            spawner,
            runtime: Arc::new(AsyncMutex::new(None)),
            notification_receiver: None,
            next_id: Arc::new(AtomicU32::new(1)),
            auth_signature: Arc::new(Mutex::new(None)),
            session_modes: Mutex::new(HashMap::new()),
            session_effort_options: Mutex::new(HashMap::new()),
            session_model_options: Mutex::new(HashMap::new()),
            antigravity_usage: None,
            antigravity_profile: None,
            antigravity_log: None,
            antigravity_settle_grace: ANTIGRAVITY_SETTLE_GRACE,
            background_hold_grace: DEFAULT_BACKGROUND_HOLD_GRACE,
            grok_usage: None,
            cursor_usage: None,
            prompt_suggestions: false,
            late_event_sender: None,
            wake_sender: None,
            wake_quiet: WAKE_QUIET,
            wake_call_quiet: WAKE_CALL_QUIET,
            wake_stop_grace: WAKE_STOP_GRACE,
            wake_stopped_at: Arc::new(Mutex::new(None)),
            idle_background_pump: None,
            runtime_generation: 0,
            lifecycle: AdapterLifecycle::new(),
        }
    }

    /// The Antigravity adapter. `agy usage` needs the same isolated profile as
    /// `agy acp`, but it runs in a short-lived process owned by this adapter.
    pub fn new_antigravity(spawner: HalvesSpawner, command: PathBuf, profile_dir: PathBuf) -> Self {
        Self::new_antigravity_with_argv(spawner, vec![command.into_os_string()], profile_dir, None)
    }

    /// The Antigravity adapter with the full launch argv, so a configured
    /// command override reaches the usage read as well as the chat.
    pub fn new_antigravity_with_argv(
        spawner: HalvesSpawner,
        argv: Vec<std::ffi::OsString>,
        profile_dir: PathBuf,
        log_file: Option<PathBuf>,
    ) -> Self {
        let mut adapter = Self::new(ProviderId::Antigravity, spawner);
        adapter.antigravity_usage = Some(
            crate::antigravity_usage::AntigravityUsageProbe::new_with_argv(
                argv,
                profile_dir.clone(),
            ),
        );
        adapter.antigravity_profile = Some(profile_dir);
        adapter.antigravity_log = log_file;
        adapter
    }

    /// The Cursor adapter. The CLI or IDE owns login; this read only uses it.
    pub fn new_cursor(spawner: HalvesSpawner) -> Self {
        let mut adapter = Self::new(ProviderId::Cursor, spawner);
        adapter.cursor_usage = Some(crate::cursor_usage::CursorUsageProbe::from_env());
        adapter
    }

    /// The Grok adapter. The CLI owns login; this read only uses its stored session.
    pub fn new_grok(spawner: HalvesSpawner) -> Self {
        let mut adapter = Self::new(ProviderId::Grok, spawner);
        adapter.grok_usage = Some(crate::grok_usage::GrokUsageProbe::from_env());
        adapter
    }

    /// An adapter for an agent the user configured by name. It speaks the
    /// generic ACP path unless the name itself selects a known dialect.
    pub fn configured(key: crate::types::ProviderKey, spawner: HalvesSpawner) -> Self {
        let dialect = AcpDialect::for_key(&key);
        Self::configured_with_dialect(key, spawner, dialect)
    }

    /// An adapter for a configured agent whose command also identifies a
    /// known dialect.
    pub fn configured_with_command(
        key: crate::types::ProviderKey,
        command: &str,
        spawner: HalvesSpawner,
    ) -> Self {
        let dialect = AcpDialect::for_agent(&key, command);
        Self::configured_with_dialect(key, spawner, dialect)
    }

    fn configured_with_dialect(
        key: crate::types::ProviderKey,
        spawner: HalvesSpawner,
        dialect: AcpDialect,
    ) -> Self {
        let builtin = key.builtin();
        AcpAdapter {
            key,
            builtin,
            dialect,
            spawner,
            runtime: Arc::new(AsyncMutex::new(None)),
            notification_receiver: None,
            next_id: Arc::new(AtomicU32::new(1)),
            auth_signature: Arc::new(Mutex::new(None)),
            session_modes: Mutex::new(HashMap::new()),
            session_effort_options: Mutex::new(HashMap::new()),
            session_model_options: Mutex::new(HashMap::new()),
            antigravity_usage: None,
            antigravity_profile: None,
            antigravity_log: None,
            antigravity_settle_grace: ANTIGRAVITY_SETTLE_GRACE,
            background_hold_grace: DEFAULT_BACKGROUND_HOLD_GRACE,
            grok_usage: None,
            cursor_usage: None,
            prompt_suggestions: false,
            late_event_sender: None,
            wake_sender: None,
            wake_quiet: WAKE_QUIET,
            wake_call_quiet: WAKE_CALL_QUIET,
            wake_stop_grace: WAKE_STOP_GRACE,
            wake_stopped_at: Arc::new(Mutex::new(None)),
            idle_background_pump: None,
            runtime_generation: 0,
            lifecycle: AdapterLifecycle::new(),
        }
    }

    /// Ask the agent to advertise prompt suggestions and accept its
    /// prompt_suggestions_update notifications.
    pub fn with_prompt_suggestions(mut self, enabled: bool) -> Self {
        self.prompt_suggestions = enabled;
        self
    }

    /// Test seam for the background hold grace. Production callers use the
    /// default or BATON_ACP_BACKGROUND_HOLD_SECS.
    pub fn with_background_hold_grace(mut self, grace: Duration) -> Self {
        self.background_hold_grace = grace;
        self
    }

    /// Test seam for the wake quiet timer: how long a silent self-started turn
    /// stays open, and the longer grace while a call is running.
    pub fn with_wake_quiet(mut self, quiet: Duration, call_quiet: Duration) -> Self {
        self.wake_quiet = quiet;
        self.wake_call_quiet = call_quiet;
        self
    }

    /// Test seam for the stop grace: how long frames that trail a Stop are
    /// kept from opening a wake turn.
    pub fn with_wake_stop_grace(mut self, grace: Duration) -> Self {
        self.wake_stop_grace = grace;
        self
    }

    /// Records that the turn ended on Stop, so the grace holds while the
    /// stopped work's trailing frames reach the idle pump.
    fn note_cancelled_turn(&self) {
        *self
            .wake_stopped_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
    }

    /// Stops the idle background pump and restores the notification receiver
    /// it owned, returning the rosters it last saw for the next turn.
    async fn stop_idle_background_pump(&mut self) -> Option<IdleBackgroundRestore> {
        let pump = self.idle_background_pump.take()?;
        let _ = pump.stop.send(());
        let state = pump.handle.await.ok()?;
        self.notification_receiver = Some(state.receiver);
        Some(IdleBackgroundRestore {
            generation: pump.generation,
            sessions: state.sessions,
            deferred: state.deferred,
            wake_updates: state.wake_updates,
        })
    }

    /// Starts the idle pump for the rosters a turn leaves running. Without a
    /// notification receiver it does nothing and the next turn drains the
    /// channel as before.
    fn spawn_idle_background_pump(
        &mut self,
        sessions: HashMap<String, SessionBackground>,
        deferred: HashMap<String, Vec<Value>>,
        wake_updates: Vec<(String, Value)>,
        exit: tokio::sync::watch::Receiver<bool>,
    ) {
        if sessions.is_empty() {
            return;
        }
        let Some(receiver) = self.notification_receiver.take() else {
            return;
        };
        let wake = Arc::new(AtomicBool::new(false));
        let wake_thread = Arc::new(Mutex::new(None));
        let (stop, stop_receiver) = tokio::sync::oneshot::channel();
        let stop_grace = wake_timer("BATON_ACP_WAKE_STOP_GRACE_MS", self.wake_stop_grace);
        let handle = tokio::spawn(idle_background_pump(
            IdleBackgroundSeed {
                receiver,
                sessions,
                deferred,
                wake_updates,
                wake: wake.clone(),
                wake_thread: wake_thread.clone(),
                wake_sender: self.wake_sender.clone(),
                stopped_at: self.wake_stopped_at.clone(),
                stop_grace,
            },
            exit,
            stop_receiver,
        ));
        self.idle_background_pump = Some(IdleBackgroundPump {
            generation: self.runtime_generation,
            stop,
            handle,
            wake,
            wake_thread,
        });
    }

    /// Puts the rosters of a turn that stopped before its prompt back under
    /// the pump, so their exits keep clearing the rows.
    fn rearm_idle_background(
        &mut self,
        restore: IdleBackgroundRestore,
        exit: tokio::sync::watch::Receiver<bool>,
    ) {
        self.spawn_idle_background_pump(
            restore.sessions,
            restore.deferred,
            restore.wake_updates,
            exit,
        );
    }

    async fn ensure_runtime(&mut self, auth_env: &[(String, String)]) -> Result<Arc<AcpRuntime>> {
        let signature = auth_signature(auth_env);
        let signature_changed =
            self.auth_signature.lock().unwrap().as_deref() != Some(signature.as_str());
        let mut slot = self.runtime.lock().await;
        let runtime_dead = slot
            .as_ref()
            .is_some_and(|runtime| !runtime.alive.load(Ordering::Acquire));
        if signature_changed || runtime_dead {
            if let Some(runtime) = slot.as_ref() {
                let mut writer = runtime.writer.lock().await;
                let _ = writer.shutdown().await;
            }
            let (reader, writer) = (self.spawner)(auth_env)?;
            let (notification_sender, notification_receiver) =
                tokio::sync::mpsc::unbounded_channel();
            let runtime = Arc::new(AcpRuntime {
                reader: AsyncMutex::new(reader),
                writer: AsyncMutex::new(writer),
                pending: Mutex::new(HashMap::new()),
                open_prompts: Mutex::new(HashMap::new()),
                alive: AtomicBool::new(true),
                exit: tokio::sync::watch::channel(false).0,
                notifications: notification_sender,
                current_emit: AsyncMutex::new(None),
                active_session: AsyncMutex::new(None),
                session_cwd: AsyncMutex::new(None),
                initialized: AtomicBool::new(false),
                warm_session: AsyncMutex::new(None),
                tool_calls: Mutex::new(HashMap::new()),
            });
            spawn_reader(runtime.clone());
            *slot = Some(runtime.clone());
            self.runtime_generation += 1;
            self.notification_receiver = Some(notification_receiver);
            *self.auth_signature.lock().unwrap() = Some(signature);
        }
        Ok(slot.as_ref().cloned().expect("acp runtime spawned"))
    }

    async fn request(
        &self,
        runtime: &Arc<AcpRuntime>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        self.request_with_timeout(runtime, method, params, std::time::Duration::from_secs(120))
            .await
    }

    async fn request_with_timeout(
        &self,
        runtime: &Arc<AcpRuntime>,
        method: &str,
        params: Value,
        timeout: std::time::Duration,
    ) -> Result<Value> {
        acp_debug(&format!("request {method}"));
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        register_pending(runtime, id, sender)
            .map_err(|error| self.stopped_accepting(method, error))?;
        let frame = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        {
            let mut writer = runtime.writer.lock().await;
            writer
                .write_line(&serde_json::to_string(&frame)?)
                .await
                .map_err(|error| self.stopped_accepting(method, error))?;
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Ok(value))) => {
                acp_debug(&format!("response {method} ok"));
                Ok(value)
            }
            Ok(Ok(Err(error))) => {
                acp_debug(&format!("response {method} error={error}"));
                anyhow::bail!("acp error: {error}")
            }
            _ => {
                runtime.pending.lock().unwrap().remove(&id);
                acp_debug(&format!("response {method} timeout"));
                anyhow::bail!("acp request timed out: {method}")
            }
        }
    }

    /// A harness that exits before the ACP handshake produces a broken pipe
    /// or a closed runtime. Name the harness and the two checks that explain
    /// the usual causes instead of leaking the io error alone.
    fn stopped_accepting(&self, method: &str, error: anyhow::Error) -> anyhow::Error {
        anyhow::anyhow!(
            "{} stopped accepting {method}; check the installed CLI with /doctor or sign in with /auth ({error})",
            self.key
        )
    }

    async fn ensure_initialized(
        &self,
        runtime: &Arc<AcpRuntime>,
        auth_env: &[(String, String)],
    ) -> Result<()> {
        if runtime.initialized.load(Ordering::Acquire) {
            return Ok(());
        }
        // The standard ACP shape. Cursor's schema rejects extra clientInfo
        // fields and duplicate info/capabilities blocks with Invalid params.
        let params = json!({
            "protocolVersion": 2,
            "clientCapabilities": client_capabilities(self.builtin, self.prompt_suggestions),
            "clientInfo": { "name": "baton", "version": env!("CARGO_PKG_VERSION") }
        });
        self.request(runtime, "initialize", params).await?;
        // Antigravity's ACP server keeps credentials per profile. An API-key
        // run must select the gemini-api-key method explicitly; a stored OAuth
        // login (no auth env) needs no call.
        if self.builtin == Some(ProviderId::Antigravity)
            && auth_env.iter().any(|(key, _)| key == "GEMINI_API_KEY")
        {
            self.request(
                runtime,
                "authenticate",
                json!({ "methodId": "gemini-api-key" }),
            )
            .await?;
        }
        // Cursor's ACP server uses the stored `cursor-agent login` session.
        // API-key runs authenticate through the environment and skip this.
        if self.builtin == Some(ProviderId::Cursor) && auth_env.is_empty() {
            self.request(
                runtime,
                "authenticate",
                json!({ "methodId": "cursor_login" }),
            )
            .await?;
        }
        runtime.initialized.store(true, Ordering::Release);
        Ok(())
    }

    /// Applies Baton's permission mode to the ACP session before the prompt.
    /// Plan mode is a read-only promise, so a harness that cannot enter it is
    /// refused instead of being allowed to edit files.
    async fn select_mode(
        &self,
        runtime: &Arc<AcpRuntime>,
        session_id: &str,
        mode: PermissionMode,
    ) -> Result<Option<PermissionMode>> {
        let attempt = self.apply_mode(runtime, session_id, mode).await;
        match attempt {
            ModeAttempt::Applied => Ok(None),
            ModeAttempt::Failed { refused: true, .. } if mode == PermissionMode::AcceptEdits => {
                self.fallback_to_default(runtime, session_id).await
            }
            ModeAttempt::Failed {
                config_problem,
                set_mode_problem,
                ..
            } => {
                self.fail_mode(session_id, mode, &config_problem, &set_mode_problem)?;
                Ok(None)
            }
        }
    }

    async fn fallback_to_default(
        &self,
        runtime: &Arc<AcpRuntime>,
        session_id: &str,
    ) -> Result<Option<PermissionMode>> {
        match self
            .apply_mode(runtime, session_id, PermissionMode::Default)
            .await
        {
            ModeAttempt::Applied => Ok(Some(PermissionMode::Default)),
            ModeAttempt::Failed {
                config_problem,
                set_mode_problem,
                ..
            } => anyhow::bail!(
                "{} cannot enter {} mode: default fallback failed: {config_problem}; set_mode: {set_mode_problem}",
                self.key,
                PermissionMode::AcceptEdits
            ),
        }
    }

    fn fail_mode(
        &self,
        session_id: &str,
        mode: PermissionMode,
        config_problem: &str,
        set_mode_problem: &str,
    ) -> Result<()> {
        let previous = remembered_mode(&self.session_modes, session_id);
        if mode == PermissionMode::Default && matches!(previous.as_deref(), None | Some("default"))
        {
            return Ok(());
        }
        if mode == PermissionMode::Default {
            anyhow::bail!(
                "{} cannot reset from {} to default mode: {config_problem}; set_mode: {set_mode_problem}",
                self.key,
                previous.as_deref().unwrap_or("an unknown mode")
            );
        }
        anyhow::bail!(
            "{} cannot enter {} mode: {config_problem}; set_mode: {set_mode_problem}",
            self.key,
            mode
        )
    }

    /// Tries the ACP config option, then set_mode. One explicit provider
    /// error counts as a refusal; a silent shape stays unknown, so two
    /// timeouts never trigger a fallback.
    async fn apply_mode(
        &self,
        runtime: &Arc<AcpRuntime>,
        session_id: &str,
        mode: PermissionMode,
    ) -> ModeAttempt {
        let mode_id = acp_mode_id(self.builtin, mode);
        // Config options are ACP's preferred shape, but a successful RPC is
        // only proof when it reports the requested value. The set_mode
        // fallback gets a longer local timeout.
        let option = json!({
            "sessionId": session_id,
            "configId": "mode",
            "value": mode_id,
        });
        let config = self
            .request_with_timeout(
                runtime,
                "session/set_config_option",
                option,
                std::time::Duration::from_millis(250),
            )
            .await;
        let config_refused = config.as_ref().err().is_some_and(request_refused);
        let config_problem = match &config {
            Ok(response) => match reported_mode_id(response) {
                Some(current) if current == mode_id => {
                    remember_mode(&self.session_modes, session_id, Some(mode_id));
                    return ModeAttempt::Applied;
                }
                Some(current) => {
                    remember_mode(&self.session_modes, session_id, Some(current));
                    format!("did not enter {} mode", mode)
                }
                None => {
                    remember_mode(&self.session_modes, session_id, Some("unknown"));
                    format!("did not enter {} mode", mode)
                }
            },
            Err(error) => {
                if request_timed_out(error) {
                    remember_mode(&self.session_modes, session_id, Some("unknown"));
                }
                error.to_string()
            }
        };
        let set_mode = json!({ "sessionId": session_id, "modeId": mode_id });
        let mode_error = match self
            .request_with_timeout(
                runtime,
                "session/set_mode",
                set_mode,
                std::time::Duration::from_millis(500),
            )
            .await
        {
            Ok(_) => {
                remember_mode(&self.session_modes, session_id, Some(mode_id));
                return ModeAttempt::Applied;
            }
            Err(error) => error,
        };
        if request_timed_out(&mode_error) {
            remember_mode(&self.session_modes, session_id, Some("unknown"));
        }
        ModeAttempt::Failed {
            refused: config_refused || request_refused(&mode_error),
            set_mode_problem: mode_error.to_string(),
            config_problem,
        }
    }

    async fn select_model(
        &self,
        runtime: &Arc<AcpRuntime>,
        session_id: &str,
        model: &str,
        effort: Option<&str>,
        emit: &TurnEventSender,
    ) -> Result<()> {
        if self.builtin == Some(ProviderId::Antigravity) {
            // Antigravity models are config families (`gemini-4-neon`), and
            // `session/set_model` silently ignores the `-high`/`-low` ids that
            // the print-mode catalog advertises.
            let set_option = json!({
                "sessionId": session_id,
                "configId": "model",
                "value": antigravity_model_family(model),
            });
            self.request(runtime, "session/set_config_option", set_option)
                .await?;
            // The level suffix the catalog advertised is a separate config
            // option. A family picked without a level restores the value the
            // session first reported, so an earlier pick cannot linger.
            let picked = antigravity_model_level(model).or(effort);
            self.apply_thinking_level(runtime, session_id, picked, emit)
                .await;
            return Ok(());
        }
        // A session that lists model choices reports the value it kept in the
        // set_config_option response. Prefer that shape for an advertised
        // model, so a pick the agent declines is visible instead of replayed.
        let config_model = remembered_model_option(&self.session_model_options, session_id)
            .filter(|option| option.values.iter().any(|value| value == model));
        let mut kept = None;
        let refused = match config_model {
            Some(option) => {
                let set_config = json!({
                    "sessionId": session_id,
                    "configId": option.id,
                    "value": model,
                });
                match self
                    .request(runtime, "session/set_config_option", set_config)
                    .await
                {
                    Ok(response) => {
                        kept = kept_model(&response, &option.id, model);
                        false
                    }
                    Err(error) if request_refused(&error) => true,
                    Err(error) => return Err(error),
                }
            }
            None => {
                let set_model = json!({ "sessionId": session_id, "modelId": model });
                if self
                    .request(runtime, "session/set_model", set_model)
                    .await
                    .is_ok()
                {
                    false
                } else {
                    let set_config =
                        json!({ "sessionId": session_id, "configId": "model", "value": model });
                    self.request(runtime, "session/set_config_option", set_config)
                        .await
                        .is_err()
                }
            }
        };
        if let Some(kept) = kept {
            let _ = emit.send(TurnEvent::Notice {
                text: format!(
                    "{} kept the model {kept}; the pick {model} was declined",
                    self.key
                ),
            });
            let _ = emit.send(TurnEvent::ModelKept { model: kept });
        }
        if refused {
            let _ = emit.send(TurnEvent::Notice {
                text: format!(
                    "{} refused the model {model}; this turn keeps the current model",
                    self.key
                ),
            });
        }
        self.apply_thinking_level(runtime, session_id, effort, emit)
            .await;
        Ok(())
    }

    /// Apply a picked reasoning effort to the session's advertised
    /// thought_level select. A level the agent does not advertise is refused
    /// with the advertised values, and a turn without a pick restores the
    /// level the session opened with.
    async fn apply_thinking_level(
        &self,
        runtime: &Arc<AcpRuntime>,
        session_id: &str,
        picked: Option<&str>,
        emit: &TurnEventSender,
    ) {
        match remembered_effort_option(&self.session_effort_options, session_id) {
            Some(mut option) => match picked {
                Some(level) => {
                    if !option.values.is_empty()
                        && !option.values.iter().any(|value| value == level)
                    {
                        let _ = emit.send(TurnEvent::Notice {
                            text: format!(
                                "{} advertises thinking levels {}; {} is not one of them, so this turn keeps the current level",
                                self.key,
                                option.values.join(", "),
                                level
                            ),
                        });
                        return;
                    }
                    let set_level = json!({
                        "sessionId": session_id,
                        "configId": option.id,
                        "value": level,
                    });
                    if self
                        .request(runtime, "session/set_config_option", set_level)
                        .await
                        .is_ok()
                    {
                        option.applied = Some(level.to_string());
                        store_effort_option(&self.session_effort_options, session_id, option);
                    } else {
                        let _ = emit.send(TurnEvent::Notice {
                            text: format!(
                                "{} refused the {} thinking level; this turn keeps the current level",
                                self.key, level
                            ),
                        });
                    }
                }
                None => {
                    if let Some(applied) = option.applied.clone() {
                        match option.opening.clone() {
                            Some(opening) if opening != applied => {
                                let set_level = json!({
                                    "sessionId": session_id,
                                    "configId": option.id,
                                    "value": opening,
                                });
                                if self
                                    .request(runtime, "session/set_config_option", set_level)
                                    .await
                                    .is_ok()
                                {
                                    option.applied = None;
                                    store_effort_option(
                                        &self.session_effort_options,
                                        session_id,
                                        option,
                                    );
                                } else {
                                    let _ = emit.send(TurnEvent::Notice {
                                        text: format!(
                                            "{} refused the {} thinking level; this turn keeps the current level",
                                            self.key, opening
                                        ),
                                    });
                                }
                            }
                            Some(_) => {
                                option.applied = None;
                                store_effort_option(
                                    &self.session_effort_options,
                                    session_id,
                                    option,
                                );
                            }
                            None => {
                                let _ = emit.send(TurnEvent::Notice {
                                    text: format!(
                                        "{} did not report the level this session opened with; this turn keeps the current level instead of {}",
                                        self.key, applied
                                    ),
                                });
                            }
                        }
                    }
                }
            },
            None => {
                if let Some(level) = picked {
                    let _ = emit.send(TurnEvent::Notice {
                        text: format!(
                            "{} did not advertise a thinking level; this turn runs at the agent's default instead of {}",
                            self.key, level
                        ),
                    });
                }
            }
        }
    }
}

#[async_trait]
impl BatonAdapter for AcpAdapter {
    fn id(&self) -> crate::types::ProviderKey {
        self.key.clone()
    }

    fn lifecycle(&self) -> Option<AdapterLifecycle> {
        Some(self.lifecycle.clone())
    }

    fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
        let runtime = self.runtime.clone();
        let next_id = self.next_id.clone();
        let lifecycle = self.lifecycle.clone();
        Arc::new(move || {
            lifecycle.cancelling();
            let runtime = runtime.clone();
            let next_id = next_id.clone();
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
                    let id = next_id.fetch_add(1, Ordering::SeqCst);
                    let frame = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "method": "session/cancel",
                        "params": { "sessionId": session_id, "_meta": { "cancelTrigger": "ctrl_c" } }
                    });
                    if let Ok(serialized) = serde_json::to_string(&frame) {
                        let mut writer = runtime.writer.lock().await;
                        let _ = writer.write_line(&serialized).await;
                    }
                });
            }
        })
    }

    async fn read_rate_limits(
        &mut self,
        auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::RateLimitInfo>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("rate-limits");
        if let Some(usage) = self.antigravity_usage.as_ref() {
            return usage.read(auth_env).await;
        }
        if let Some(usage) = self.grok_usage.as_ref() {
            return usage.read(auth_env).await;
        }
        let Some(usage) = self.cursor_usage.as_ref() else {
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
        *runtime.session_cwd.lock().await = Some(PathBuf::from(&input.cwd));
        self.ensure_initialized(&runtime, &input.auth_env).await?;
        let created = self
            .request(
                &runtime,
                "session/new",
                json!({ "cwd": input.cwd, "mcpServers": [] }),
            )
            .await?;
        if let Some(session_id) = created.get("sessionId").and_then(Value::as_str) {
            remember_mode(&self.session_modes, session_id, reported_mode_id(&created));
            remember_effort_option(&self.session_effort_options, session_id, &created);
            remember_model_option(&self.session_model_options, session_id, &created);
            let previous = runtime.warm_session.lock().await.replace(WarmSession {
                cwd: input.cwd.clone(),
                session_id: session_id.to_string(),
            });
            // A picker refresh replaces the warm session; its option entry is
            // dead once the session is no longer reachable.
            if let Some(previous) = previous.filter(|previous| previous.session_id != session_id) {
                forget_effort_option(&self.session_effort_options, &previous.session_id);
                forget_model_option(&self.session_model_options, &previous.session_id);
            }
        }
        Ok(model_options(&created)
            .into_iter()
            .map(crate::models::ModelListing::id_only)
            .collect())
    }

    async fn warm(&mut self, input: crate::adapters::WarmInput) -> Result<()> {
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        *runtime.session_cwd.lock().await = Some(PathBuf::from(&input.cwd));
        self.ensure_initialized(&runtime, &input.auth_env).await?;
        let created = self
            .request(
                &runtime,
                "session/new",
                json!({ "cwd": input.cwd.clone(), "mcpServers": [] }),
            )
            .await?;
        let Some(session_id) = created.get("sessionId").and_then(Value::as_str) else {
            anyhow::bail!("acp agent did not return a session id");
        };
        remember_mode(&self.session_modes, session_id, reported_mode_id(&created));
        remember_effort_option(&self.session_effort_options, session_id, &created);
        remember_model_option(&self.session_model_options, session_id, &created);
        let previous = runtime.warm_session.lock().await.replace(WarmSession {
            cwd: input.cwd,
            session_id: session_id.to_string(),
        });
        if let Some(previous) = previous.filter(|previous| previous.session_id != session_id) {
            forget_effort_option(&self.session_effort_options, &previous.session_id);
            forget_model_option(&self.session_model_options, &previous.session_id);
        }
        Ok(())
    }

    fn set_late_event_sender(&mut self, sender: LateTurnEventSender) {
        self.late_event_sender = Some(sender);
    }

    async fn start_turn(
        &mut self,
        input: TurnStartInput,
        session: Option<NativeSessionRef>,
        emit: TurnEventSender,
    ) -> Result<()> {
        let prompt_content = prompt_content(&input.prompt)?;
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting(&input.thread_id);
        let idle_restore = self.stop_idle_background_pump().await;
        // A new send supersedes the Stop grace.
        *self
            .wake_stopped_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        // A replaced runtime (changed auth env or a dead process) cannot
        // still be running anything the old rosters listed: clear the rows
        // their threads show and drop the stale terminal state, keeping the
        // session metadata the pre-prompt drain still applies.
        let idle_background = match idle_restore {
            Some(restore) if restore.generation == self.runtime_generation => restore,
            Some(restore) => {
                clear_replaced_idle_sessions(restore.sessions, &input.thread_id, &emit);
                IdleBackgroundRestore {
                    generation: self.runtime_generation,
                    sessions: HashMap::new(),
                    deferred: restore.deferred,
                    wake_updates: Vec::new(),
                }
            }
            None => IdleBackgroundRestore {
                generation: self.runtime_generation,
                sessions: HashMap::new(),
                deferred: HashMap::new(),
                wake_updates: Vec::new(),
            },
        };
        runtime.tool_calls.lock().unwrap().clear();
        *runtime.session_cwd.lock().await = Some(PathBuf::from(&input.cwd));
        self.ensure_initialized(&runtime, &input.auth_env).await?;
        self.lifecycle.turn_running(&input.thread_id);
        let _emit_scope = EmitScope::set(&runtime, emit.clone()).await;

        let session_id = match session {
            Some(session) => {
                runtime.warm_session.lock().await.take();
                *runtime.active_session.lock().await = Some(session.native_session_id.clone());
                let params = json!({ "sessionId": session.native_session_id, "cwd": input.cwd, "mcpServers": [] });
                let resumed = match self
                    .request(&runtime, "session/resume", params.clone())
                    .await
                {
                    Ok(response) => Some(response),
                    Err(_) => self.request(&runtime, "session/load", params).await.ok(),
                };
                match resumed {
                    Some(resumed) => {
                        remember_mode(
                            &self.session_modes,
                            &session.native_session_id,
                            reported_mode_id(&resumed),
                        );
                        remember_effort_option(
                            &self.session_effort_options,
                            &session.native_session_id,
                            &resumed,
                        );
                        remember_model_option(
                            &self.session_model_options,
                            &session.native_session_id,
                            &resumed,
                        );
                        session.native_session_id
                    }
                    None => {
                        // The harness no longer holds this session. Start a new
                        // one so the turn runs and the ProviderSession event
                        // replaces the stored id.
                        let params = json!({ "cwd": input.cwd.clone(), "mcpServers": [] });
                        let created = self.request(&runtime, "session/new", params).await?;
                        match created.get("sessionId").and_then(Value::as_str) {
                            Some(session_id) => {
                                remember_mode(
                                    &self.session_modes,
                                    session_id,
                                    reported_mode_id(&created),
                                );
                                remember_effort_option(
                                    &self.session_effort_options,
                                    session_id,
                                    &created,
                                );
                                remember_model_option(
                                    &self.session_model_options,
                                    session_id,
                                    &created,
                                );
                                session_id.to_string()
                            }
                            None => anyhow::bail!("acp agent did not return a session id"),
                        }
                    }
                }
            }
            None => {
                let warm = runtime.warm_session.lock().await.take();
                match warm.filter(|warm| warm.cwd == input.cwd) {
                    Some(warm) => warm.session_id,
                    None => {
                        let params = json!({ "cwd": input.cwd, "mcpServers": [] });
                        let created = self.request(&runtime, "session/new", params).await?;
                        match created.get("sessionId").and_then(Value::as_str) {
                            Some(session_id) => {
                                remember_mode(
                                    &self.session_modes,
                                    session_id,
                                    reported_mode_id(&created),
                                );
                                remember_effort_option(
                                    &self.session_effort_options,
                                    session_id,
                                    &created,
                                );
                                remember_model_option(
                                    &self.session_model_options,
                                    session_id,
                                    &created,
                                );
                                session_id.to_string()
                            }
                            None => anyhow::bail!("acp agent did not return a session id"),
                        }
                    }
                }
            }
        };
        *runtime.active_session.lock().await = Some(session_id.clone());
        let _ = emit.send(TurnEvent::ProviderSession {
            native_session_id: session_id.clone(),
            rollout_path: None,
        });
        self.select_model(
            &runtime,
            &session_id,
            &input.model,
            input.effort.as_deref(),
            &emit,
        )
        .await?;
        if let Some(_fallback) = self
            .select_mode(&runtime, &session_id, input.permission_mode)
            .await?
        {
            let _ = emit.send(TurnEvent::Notice {
                text: format!(
                    "{} refused auto-accept edits; this turn runs in default mode",
                    self.key
                ),
            });
        }
        if self.lifecycle.state() == AdapterState::Cancelling {
            *runtime.active_session.lock().await = None;
            let _ = emit.send(TurnEvent::TurnInterrupted {
                reason: Some("cancelled during mode selection".into()),
            });
            self.rearm_idle_background(idle_background, runtime.exit.subscribe());
            return Ok(());
        }

        let antigravity_baseline = self
            .antigravity_profile
            .as_ref()
            .and_then(|profile| antigravity_session_baseline(profile, &session_id));
        let mut antigravity_retry_log = if self.builtin == Some(ProviderId::Antigravity) {
            self.antigravity_log.clone().map(AntigravityRetryLog::new)
        } else {
            None
        };
        let prompt_params = json!({
            "sessionId": session_id,
            "prompt": prompt_content
        });
        let prompt_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, mut prompt_receiver) = oneshot::channel();
        let frame = json!({ "jsonrpc": "2.0", "id": prompt_id, "method": "session/prompt", "params": prompt_params });
        let serialized = serde_json::to_string(&frame)?;
        register_prompt_pending(
            &runtime,
            prompt_id,
            sender,
            session_id.clone(),
            PathBuf::from(&input.cwd),
        )?;
        let mut receiver = match self.notification_receiver.take() {
            Some(receiver) => receiver,
            None => anyhow::bail!("acp notification receiver missing"),
        };
        // ACP carries no turn id. Updates the agent sent after the previous
        // reply belong to no open prompt, so drop the turn content queued
        // before this prompt instead of letting a stale idle settle the turn
        // or a stale chunk join its transcript. The roster the idle pump kept
        // belongs to the session that settled: a thread that now runs another
        // session cannot inherit it, and another session's roster keeps
        // flowing through its own late sender while this turn runs.
        let mut idle_sessions = idle_background.sessions;
        let mut deferred = idle_background.deferred;
        let current_restored = match idle_sessions.get(&session_id) {
            Some(state) if state.thread_id == input.thread_id => idle_sessions.remove(&session_id),
            _ => None,
        };
        let replaced: Vec<String> = idle_sessions
            .iter()
            .filter(|(_, state)| state.thread_id == input.thread_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in replaced {
            if let Some(state) = idle_sessions.remove(&id) {
                if !state.tasks.is_empty() {
                    (state.late)(TurnEvent::BackgroundTasks { tasks: Vec::new() });
                }
            }
        }
        let (mut background_terminals, mut background_exited, mut background_tasks) =
            match current_restored {
                Some(state) => (state.terminals, state.exited, state.tasks),
                None => (HashMap::new(), HashSet::new(), Vec::new()),
            };
        // Session-scoped state the agent reported between prompts (goal
        // metadata, current mode, context usage) belongs to no turn and stays
        // applied. The idle pump buffered what it saw first, so its buffer
        // drains before the channel; a background update in either place lands
        // in the roster this turn carries instead of being dropped.
        for update in deferred.remove(&session_id).unwrap_or_default() {
            apply_acp_idle_metadata(&update, &session_id, &self.key, &self.session_modes, &emit);
        }
        while let Ok(notification) = receiver.try_recv() {
            let (method, params) = match notification {
                AcpNotification::Update { method, params } => (method, params),
                AcpNotification::PromptReplied(_) => continue,
            };
            if method != "session/update" {
                continue;
            }
            let Some(update_session) = params.get("sessionId").and_then(Value::as_str) else {
                continue;
            };
            let update = params.get("update").cloned().unwrap_or(Value::Null);
            if update_session == session_id {
                if is_acp_background_update(&update) {
                    update_acp_background(
                        &update,
                        &mut background_terminals,
                        &mut background_exited,
                        &mut background_tasks,
                        &|event| {
                            let _ = emit.send(event);
                        },
                    );
                } else if is_acp_deferred_metadata(&update) {
                    apply_acp_idle_metadata(
                        &update,
                        &session_id,
                        &self.key,
                        &self.session_modes,
                        &emit,
                    );
                }
                continue;
            }
            apply_idle_session_update(update_session, &update, &mut idle_sessions, &mut deferred);
        }
        let write_result = {
            let mut writer = runtime.writer.lock().await;
            writer.write_line(&serialized).await
        };
        if let Err(error) = write_result {
            runtime.pending.lock().unwrap().remove(&prompt_id);
            runtime.open_prompts.lock().unwrap().remove(&prompt_id);
            self.notification_receiver = Some(receiver);
            return Err(error);
        }
        let mut reply = AcpReply::default();
        let mut usage: Option<TurnUsage> = None;
        let tool_cwd = runtime.session_cwd.lock().await.clone();
        // The ACP prompt reply and the idle state update both carry the stop
        // reason. A `cancelled` reason is an interrupted turn, not a completed
        // one, and must reach the UI as an interruption.
        let mut stop_reason: Option<String> = None;
        let mut reply_open = false;
        let mut settle_deadline: Option<tokio::time::Instant> = None;
        let mut silent_recovered = false;
        let mut prompt_open = true;
        let hold_grace = background_hold_grace(self.background_hold_grace);
        let mut background_hold_deadline: Option<tokio::time::Instant> = None;
        let has_retry_log = antigravity_retry_log.is_some();
        let mut antigravity_retry_tick = antigravity_retry_log.as_ref().map(|_| {
            let mut tick = tokio::time::interval(ANTIGRAVITY_RETRY_LOG_POLL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick
        });
        if let Some(tick) = antigravity_retry_tick.as_mut() {
            tick.tick().await;
        }
        // Set once the reader's marker for this prompt has been seen: any
        // later update arrived after the prompt replied.
        let mut reply_seen = false;
        let result: Result<()> = loop {
            tokio::select! {
                notification = receiver.recv() => {
                    let (method, params) = match notification {
                        Some(AcpNotification::Update { method, params }) => (method, params),
                        Some(AcpNotification::PromptReplied(id)) => {
                            if id == prompt_id {
                                reply_seen = true;
                            }
                            continue;
                        }
                        None => break Err(anyhow::anyhow!("acp connection closed")),
                    };
                    if method != "session/update" {
                        continue;
                    }
                    let update_session = params.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    let update = params.get("update").cloned().unwrap_or(Value::Null);
                    if update_session != session_id {
                        apply_idle_session_update(
                            update_session,
                            &update,
                            &mut idle_sessions,
                            &mut deferred,
                        );
                        continue;
                    }
                    let variant = update.get("sessionUpdate").and_then(Value::as_str).unwrap_or("");
                    let roster_before = background_tasks.clone();
                    update_acp_background(
                        &update,
                        &mut background_terminals,
                        &mut background_exited,
                        &mut background_tasks,
                        &|event| {
                            let _ = emit.send(event);
                        },
                    );
                    if background_tasks != roster_before && background_hold_deadline.is_some() {
                        background_hold_deadline =
                            Some(tokio::time::Instant::now() + hold_grace);
                    }
                    if acp_turn_activity(variant) {
                        reply_open = true;
                        settle_deadline = None;
                    } else if variant == "usage_update" {
                        if reply_open && antigravity_baseline.is_some() {
                            settle_deadline = Some(
                                tokio::time::Instant::now() + self.antigravity_settle_grace,
                            );
                        }
                        reply_open = false;
                    }
                    if variant == "current_mode_update" {
                        remember_mode(
                            &self.session_modes,
                            &session_id,
                            update.get("currentModeId").and_then(Value::as_str),
                        );
                    }
                    match variant {
                        "state_update" => {
                            let state = update.get("state").and_then(Value::as_str).unwrap_or("");
                            if state == "idle" || state == "requires_action" {
                                if let Some(reason) = update.get("stopReason").and_then(Value::as_str) {
                                    stop_reason = Some(reason.to_string());
                                }
                                if let Some(state_usage) = update.get("usage") {
                                    usage = Some(parse_usage(state_usage));
                                }
                                if stop_reason.as_deref() == Some("cancelled") {
                                    break Ok(());
                                }
                                if running_background_tasks(&background_tasks) == 0 {
                                    break Ok(());
                                }
                                if background_hold_deadline.is_none() {
                                    background_hold_deadline =
                                        Some(tokio::time::Instant::now() + hold_grace);
                                }
                                reply_open = false;
                                settle_deadline = None;
                                continue;
                            }
                            reply_open = true;
                            settle_deadline = None;
                        }
                        "prompt_suggestions_update" => {
                            if self.prompt_suggestions && input.prompt_suggestions {
                                emit_prompt_suggestions_update(&update, &input.prompt, &emit);
                            }
                        }
                        _ => {
                            if reply_seen {
                                // Session-scoped state the agent reports after
                                // its prompt reply still applies; turn content
                                // and compaction reports belong to the next
                                // turn.
                                if matches!(
                                    variant,
                                    "session_info_update" | "usage_update" | "goal_updated"
                                ) {
                                    handle_session_update(
                                        &update,
                                        &self.key,
                                        &emit,
                                        &mut reply,
                                        tool_cwd.as_deref(), &session_id,
                                    );
                                }
                            } else {
                                emit_acp_compaction(&update, &emit, &mut reply);
                                handle_session_update(
                                    &update,
                                    &self.key,
                                    &emit,
                                    &mut reply,
                                    tool_cwd.as_deref(), &session_id,
                                )
                            }
                        }
                    }
                }
                _ = async {
                    if let Some(deadline) = background_hold_deadline {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if background_hold_deadline.is_some() => {
                    let running = running_background_tasks(&background_tasks);
                    if running == 0 {
                        break Ok(());
                    }
                    let _ = emit.send(TurnEvent::Notice {
                        text: format!(
                            "turn settled; {running} background task(s) still running; their rows stay under this thread",
                        ),
                    });
                    break Ok(());
                }
                _ = async {
                    if let Some(deadline) = settle_deadline {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if settle_deadline.is_some() && running_background_tasks(&background_tasks) == 0 => {
                    settle_deadline = None;
                    if let (Some(profile), Some(baseline)) =
                        (self.antigravity_profile.clone(), antigravity_baseline)
                    {
                        let session_id = session_id.clone();
                        let finished = tokio::task::spawn_blocking(move || {
                            antigravity_turn_finished(&profile, &session_id, baseline)
                        })
                        .await
                        .unwrap_or(false);
                        if finished {
                            silent_recovered = true;
                            break Ok(());
                        }
                    }
                }
                _ = wait_for_retry_log_tick(&mut antigravity_retry_tick), if has_retry_log => {
                    if let Some(watch) = antigravity_retry_log.as_mut() {
                        for (kind, message) in watch.poll() {
                            let _ = emit.send(TurnEvent::RetryActivity { kind, message });
                        }
                    }
                }
                // The prompt RPC reply is the authoritative turn end. Every
                // branch below breaks, so the oneshot is never polled again.
                prompt_result = &mut prompt_receiver, if prompt_open => {
                    prompt_open = false;
                    let prompt_outcome: Result<()> = match prompt_result {
                        Ok(Ok(result)) => {
                            if let Some(reason) = result.get("stopReason").and_then(Value::as_str) {
                                stop_reason = Some(reason.to_string());
                            }
                            if let Some(result_usage) = result.get("usage") {
                                if usage.is_none() {
                                    usage = Some(parse_usage(result_usage));
                                }
                            }
                            Ok(())
                        }
                        Ok(Err(error)) => Err(anyhow::anyhow!("acp error: {error}")),
                        Err(_) => Err(anyhow::anyhow!("acp connection closed")),
                    };
                    // Drain updates the agent sent before the reply (usage,
                    // trailing message chunks, a failed compaction) even when
                    // the prompt itself failed, so no queued row is dropped.
                    // The reader enqueues the reply marker before it signals
                    // the prompt, so the drain stops at that boundary and an
                    // update the agent sent after its reply stays queued for
                    // the next turn instead of joining this finished turn.
                    if !reply_seen {
                        while let Ok(notification) = receiver.try_recv() {
                            let (method, params) = match notification {
                                AcpNotification::Update { method, params } => {
                                    (method, params)
                                }
                                AcpNotification::PromptReplied(id) => {
                                    if id == prompt_id {
                                        break;
                                    }
                                    continue;
                                }
                            };
                            if method != "session/update" {
                                continue;
                            }
                            let update = params.get("update").cloned().unwrap_or(Value::Null);
                            let update_session = params
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if update_session != session_id {
                                apply_idle_session_update(
                                    update_session,
                                    &update,
                                    &mut idle_sessions,
                                    &mut deferred,
                                );
                                continue;
                            }
                            let variant = update.get("sessionUpdate").and_then(Value::as_str).unwrap_or("");
                            let roster_before = background_tasks.clone();
                            update_acp_background(
                                &update,
                                &mut background_terminals,
                                &mut background_exited,
                                &mut background_tasks,
                                &|event| {
                                    let _ = emit.send(event);
                                },
                            );
                            if background_tasks != roster_before
                                && background_hold_deadline.is_some()
                            {
                                background_hold_deadline =
                                    Some(tokio::time::Instant::now() + hold_grace);
                            }
                            if variant == "current_mode_update" {
                                remember_mode(
                                    &self.session_modes,
                                    &session_id,
                                    update.get("currentModeId").and_then(Value::as_str),
                                );
                            }
                            if variant == "state_update" {
                                if let Some(reason) = update.get("stopReason").and_then(Value::as_str) {
                                    stop_reason = Some(reason.to_string());
                                }
                                if let Some(state_usage) = update.get("usage") {
                                    usage = Some(parse_usage(state_usage));
                                }
                            } else if variant == "prompt_suggestions_update" {
                                if self.prompt_suggestions && input.prompt_suggestions {
                                    emit_prompt_suggestions_update(&update, &input.prompt, &emit);
                                }
                            } else {
                                emit_acp_compaction(&update, &emit, &mut reply);
                                handle_session_update(
                                    &update,
                                    &self.key,
                                    &emit,
                                    &mut reply,
                                    tool_cwd.as_deref(), &session_id,
                                );
                            }
                        }
                        reply_seen = true;
                    }
                    if let Err(error) = prompt_outcome {
                        break Err(error);
                    }
                    if stop_reason.as_deref() == Some("cancelled") {
                        break Ok(());
                    }
                    if running_background_tasks(&background_tasks) == 0 {
                        break Ok(());
                    }
                    if background_hold_deadline.is_none() {
                        background_hold_deadline =
                            Some(tokio::time::Instant::now() + hold_grace);
                    }
                }
            }
        };
        if !prompt_open {
            runtime.open_prompts.lock().unwrap().remove(&prompt_id);
            runtime.pending.lock().unwrap().remove(&prompt_id);
        }
        self.notification_receiver = Some(receiver);
        *runtime.current_emit.lock().await = None;
        *runtime.active_session.lock().await = None;
        if silent_recovered {
            retire_runtime(&runtime, "acp runtime retired after a silent turn").await;
        }

        // Whatever the turn ended with (completed, cancelled, or failed),
        // keep watching the session: the next terminal exit or a dead
        // connection must clear the rows and the sleep inhibitor, and a
        // self-started update opens an inferred wake turn. A cancelled turn
        // arms the stop grace first, so its trailing frames open none.
        if stop_reason.as_deref() == Some("cancelled") {
            self.note_cancelled_turn();
        }
        let mut resting = idle_sessions;
        if running_background_tasks(&background_tasks) > 0 || self.wake_sender.is_some() {
            if let Some(late) = self.late_event_sender.clone() {
                resting.insert(
                    session_id.clone(),
                    SessionBackground {
                        thread_id: input.thread_id.clone(),
                        terminals: background_terminals,
                        exited: background_exited,
                        tasks: background_tasks,
                        late,
                    },
                );
            }
        }
        self.spawn_idle_background_pump(resting, deferred, Vec::new(), runtime.exit.subscribe());

        match result {
            Ok(()) => {
                if stop_reason.as_deref() == Some("cancelled") {
                    let _ = emit.send(TurnEvent::TurnInterrupted {
                        reason: Some("turn cancelled".into()),
                    });
                    return Ok(());
                }
                let completion_text = reply.completion_text();
                if self.builtin == Some(ProviderId::Antigravity) {
                    if let Some(notice) = antigravity_failure_notice(&completion_text) {
                        if antigravity_session_loss_notice(notice) {
                            retire_runtime(
                                &runtime,
                                "acp runtime retired after Antigravity session loss",
                            )
                            .await;
                        }
                        let error = anyhow::anyhow!(notice.to_string());
                        emit_usage_limit_snapshot(
                            &emit,
                            Some(ProviderId::Antigravity),
                            &self.key,
                            notice,
                        );
                        let _ = emit.send(TurnEvent::TurnFailed {
                            error: error.to_string(),
                        });
                        return Err(error);
                    }
                }
                if let Some(notice) = acp_reply_limit_notice(&completion_text) {
                    emit_usage_limit_snapshot(&emit, self.builtin, &self.key, notice);
                    let error = anyhow::anyhow!(notice.to_string());
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: error.to_string(),
                    });
                    return Err(error);
                }
                let _ = emit.send(TurnEvent::TurnCompleted {
                    final_text: completion_text,
                    usage,
                    native_session_id: Some(session_id.clone()),
                    rollout_path: None,
                });
                Ok(())
            }
            Err(error) => {
                let error = if self.builtin == Some(ProviderId::Antigravity)
                    && self
                        .antigravity_log
                        .as_deref()
                        .is_some_and(antigravity_log_reports_full_disk)
                {
                    anyhow::anyhow!(
                        "Antigravity could not save the turn because its disk or database was full. Check free space on the machine running Baton before retrying."
                    )
                } else {
                    error
                };
                let text = error.to_string();
                emit_usage_limit_snapshot(&emit, self.builtin, &self.key, &text);
                let _ = emit.send(TurnEvent::TurnFailed { error: text });
                Err(error)
            }
        }
    }

    fn set_wake_sender(&mut self, sender: WakeTurnSender) {
        self.wake_sender = Some(sender);
    }

    fn has_pending_wake(&self, thread_id: &str) -> bool {
        self.idle_background_pump.as_ref().is_some_and(|pump| {
            pump.wake.load(Ordering::Acquire)
                && pump
                    .wake_thread
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_deref()
                    == Some(thread_id)
        })
    }

    async fn wake_turn(&mut self, input: WakeTurnInput, emit: TurnEventSender) -> Result<()> {
        let WakeTurnInput {
            thread_id,
            turn: _,
            cwd,
            mut cancel,
        } = input;
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting(&thread_id);
        let restore = self.stop_idle_background_pump().await;
        let runtime = self
            .runtime
            .lock()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("acp runtime missing"))?;
        let Some(restore) = restore else {
            anyhow::bail!("no self-started acp work is pending");
        };
        let mut sessions = restore.sessions;
        let mut deferred = restore.deferred;
        let mut wake_updates = restore.wake_updates;
        let session_id = wake_updates
            .iter()
            .find(|(session, _)| {
                sessions
                    .get(session)
                    .is_some_and(|state| state.thread_id == thread_id)
            })
            .map(|(session, _)| session.clone())
            .or_else(|| {
                sessions
                    .iter()
                    .find(|(_, state)| state.thread_id == thread_id)
                    .map(|(session, _)| session.clone())
            });
        let Some(session_id) = session_id else {
            self.rearm_idle_background(
                IdleBackgroundRestore {
                    generation: self.runtime_generation,
                    sessions,
                    deferred,
                    wake_updates: Vec::new(),
                },
                runtime.exit.subscribe(),
            );
            anyhow::bail!("no self-started acp work for thread {thread_id}");
        };
        let restored = sessions.remove(&session_id);
        let (terminals, exited, tasks) = restored
            .map(|state| (state.terminals, state.exited, state.tasks))
            .unwrap_or_default();
        let mut receiver = match self.notification_receiver.take() {
            Some(receiver) => receiver,
            None => anyhow::bail!("acp notification receiver missing"),
        };
        if !runtime.alive.load(Ordering::Acquire) {
            self.notification_receiver = Some(receiver);
            anyhow::bail!("acp connection closed");
        }
        self.lifecycle.turn_running(&thread_id);
        *runtime.active_session.lock().await = Some(session_id.clone());
        let tool_cwd = runtime
            .session_cwd
            .lock()
            .await
            .clone()
            .or_else(|| Some(PathBuf::from(&cwd)));
        // Session-scoped metadata the agent reported while idle stays applied.
        for update in deferred.remove(&session_id).unwrap_or_default() {
            apply_acp_idle_metadata(&update, &session_id, &self.key, &self.session_modes, &emit);
        }
        let quiet = wake_timer("BATON_ACP_WAKE_QUIET_MS", self.wake_quiet);
        let call_quiet = wake_timer("BATON_ACP_WAKE_CALL_QUIET_MS", self.wake_call_quiet);
        let mut state = WakeTurnState {
            reply: AcpReply::default(),
            usage: None,
            stop_reason: None,
            terminals,
            exited,
            tasks,
        };
        let prior_wake_tasks: HashSet<String> = if self.dialect.wake_settles_background_tasks() {
            state
                .tasks
                .iter()
                .filter(|task| task.outcome.is_none())
                .map(|task| task.id.clone())
                .collect()
        } else {
            HashSet::new()
        };
        let refresh = |state: &WakeTurnState| {
            let grace = if state.reply.running_tools.is_empty() {
                quiet
            } else {
                call_quiet
            };
            tokio::time::Instant::now() + grace
        };
        let wake_context = WakeTurnContext {
            session_id: &session_id,
            key: &self.key,
            dialect: self.dialect,
            tool_cwd: tool_cwd.as_deref(),
            session_modes: &self.session_modes,
        };
        let mut quiet_deadline = Some(tokio::time::Instant::now() + quiet);
        let mut ended: Result<bool> = Ok(false);
        for (session, update) in wake_updates.drain(..) {
            if session != session_id {
                continue;
            }
            match apply_wake_update(&update, &wake_context, &emit, &mut state) {
                WakeStep::Ended => {
                    ended = Ok(true);
                    break;
                }
                WakeStep::Activity => quiet_deadline = Some(refresh(&state)),
                WakeStep::Passive => {}
            }
        }
        let mut cancelled = false;
        if !matches!(ended, Ok(true)) {
            loop {
                tokio::select! {
                    notification = receiver.recv() => {
                        let (method, params) = match notification {
                            Some(AcpNotification::Update { method, params }) => (method, params),
                            Some(AcpNotification::PromptReplied(_)) => continue,
                            None => {
                                ended = Err(anyhow::anyhow!("acp connection closed"));
                                break;
                            }
                        };
                        if method != "session/update" {
                            continue;
                        }
                        let update_session =
                            params.get("sessionId").and_then(Value::as_str).unwrap_or("");
                        let update = params.get("update").cloned().unwrap_or(Value::Null);
                        if update_session != session_id {
                            apply_idle_session_update(
                                update_session,
                                &update,
                                &mut sessions,
                                &mut deferred,
                            );
                            continue;
                        }
                        match apply_wake_update(&update, &wake_context, &emit, &mut state) {
                            WakeStep::Ended => {
                                ended = Ok(true);
                                break;
                            }
                            WakeStep::Activity => quiet_deadline = Some(refresh(&state)),
                            WakeStep::Passive => {}
                        }
                    }
                    _ = async {
                        if let Some(deadline) = quiet_deadline {
                            tokio::time::sleep_until(deadline).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    }, if quiet_deadline.is_some() => {
                        ended = Ok(false);
                        break;
                    }
                    _ = wait_wake_cancel(&mut cancel) => {
                        cancelled = true;
                        break;
                    }
                }
            }
        }
        if *cancel.borrow() {
            cancelled = true;
        }
        if self.dialect.wake_settles_background_tasks() && !prior_wake_tasks.is_empty() {
            settle_wake_pinned_background(
                &mut state.tasks,
                &mut state.terminals,
                &mut state.exited,
                &prior_wake_tasks,
                &emit,
            );
        }
        self.notification_receiver = Some(receiver);
        *runtime.active_session.lock().await = None;
        // Keep watching the session for the next self-started update and for
        // background task exits. A Stop arms the grace so frames that trail
        // it open no wake turn.
        let cancelled_turn = cancelled || state.stop_reason.as_deref() == Some("cancelled");
        if cancelled_turn {
            self.note_cancelled_turn();
        }
        let mut resting = sessions;
        if let Some(late) = self.late_event_sender.clone() {
            resting.insert(
                session_id.clone(),
                SessionBackground {
                    thread_id: thread_id.clone(),
                    terminals: state.terminals,
                    exited: state.exited,
                    tasks: state.tasks,
                    late,
                },
            );
        }
        self.spawn_idle_background_pump(resting, deferred, Vec::new(), runtime.exit.subscribe());
        let stop_reason = state.stop_reason.as_deref();
        match ended {
            Err(error) => {
                let text = error.to_string();
                let _ = emit.send(TurnEvent::TurnFailed { error: text });
                Err(error)
            }
            Ok(_) if cancelled || stop_reason == Some("cancelled") => {
                let _ = emit.send(TurnEvent::TurnInterrupted {
                    reason: Some("turn cancelled".into()),
                });
                Ok(())
            }
            Ok(_) => {
                let _ = emit.send(TurnEvent::TurnCompleted {
                    final_text: state.reply.completion_text(),
                    usage: state.usage,
                    native_session_id: Some(session_id),
                    rollout_path: None,
                });
                Ok(())
            }
        }
    }

    async fn dispose(&mut self) -> Result<()> {
        self.lifecycle.disposing();
        let _ = self.stop_idle_background_pump().await;
        let runtime = self.runtime.lock().await.clone();
        if let Some(runtime) = runtime {
            let mut writer = runtime.writer.lock().await;
            let _ = writer.shutdown().await;
        }
        self.lifecycle.disposed();
        Ok(())
    }
}

/// Builds the ACP prompt content blocks. Image markers are removed from the
/// text and each local image becomes a base64 `image` block, so an invalid
/// image fails before the runtime starts.
fn prompt_content(prompt: &str) -> anyhow::Result<Vec<Value>> {
    let (text, images) = crate::attachments::split_image_markers(prompt);
    let mut blocks = Vec::new();
    if !text.trim().is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    for image in images {
        let (media_type, data) = crate::attachments::read_image_base64(&image)?;
        blocks.push(json!({
            "type": "image",
            "data": data,
            "mimeType": media_type,
        }));
    }
    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": prompt }));
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    #[test]
    fn configured_kimi_agents_select_the_kimi_dialect() {
        let kimi = crate::types::ProviderKey::parse("kimi").unwrap();
        let kimi_code = crate::types::ProviderKey::parse("kimi-code").unwrap();
        let generic = crate::types::ProviderKey::parse("local-acp").unwrap();
        assert_eq!(AcpDialect::for_key(&kimi), AcpDialect::Kimi);
        assert_eq!(AcpDialect::for_key(&kimi_code), AcpDialect::Kimi);
        assert_eq!(AcpDialect::for_key(&generic), AcpDialect::Generic);
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/bin/kimi"),
            AcpDialect::Kimi
        );
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/bin/kimi-code"),
            AcpDialect::Kimi
        );
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/bin/kimiko"),
            AcpDialect::Generic
        );
        let spawner: HalvesSpawner =
            std::sync::Arc::new(|_| Err(anyhow::anyhow!("unused spawner")));
        assert_eq!(
            AcpAdapter::configured(kimi, spawner.clone()).dialect,
            AcpDialect::Kimi
        );
        assert_eq!(
            AcpAdapter::configured_with_command(generic.clone(), "/opt/bin/kimi", spawner.clone())
                .dialect,
            AcpDialect::Kimi
        );
        assert_eq!(
            AcpAdapter::configured_with_command(generic, "/opt/bin/acp", spawner).dialect,
            AcpDialect::Generic
        );
        assert!(AcpDialect::Kimi.usage_ends_turn());
        assert!(AcpDialect::Kimi.wake_settles_background_tasks());
        assert!(!AcpDialect::Generic.usage_ends_turn());
        assert!(!AcpDialect::Generic.wake_settles_background_tasks());
    }

    #[test]
    fn configured_opencode_agents_select_the_opencode_dialect() {
        let opencode = crate::types::ProviderKey::parse("opencode").unwrap();
        let opencode_cli = crate::types::ProviderKey::parse("opencode-cli").unwrap();
        let namespaced = crate::types::ProviderKey::parse("opencode/vendor-agent").unwrap();
        let generic = crate::types::ProviderKey::parse("local-acp").unwrap();
        assert_eq!(AcpDialect::for_key(&opencode), AcpDialect::OpenCode);
        assert_eq!(AcpDialect::for_key(&opencode_cli), AcpDialect::OpenCode);
        assert_eq!(AcpDialect::for_key(&namespaced), AcpDialect::OpenCode);
        assert_eq!(AcpDialect::for_key(&generic), AcpDialect::Generic);
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/bin/opencode"),
            AcpDialect::OpenCode
        );
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/bin/opencode-acp"),
            AcpDialect::OpenCode
        );
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/bin/opencodex"),
            AcpDialect::Generic
        );
        assert_eq!(
            AcpDialect::for_agent(&generic, "/opt/opencode/bin/agent"),
            AcpDialect::Generic
        );
        let spawner: HalvesSpawner =
            std::sync::Arc::new(|_| Err(anyhow::anyhow!("unused spawner")));
        assert_eq!(
            AcpAdapter::configured(opencode, spawner.clone()).dialect,
            AcpDialect::OpenCode
        );
        assert_eq!(
            AcpAdapter::configured_with_command(
                generic.clone(),
                "/opt/bin/opencode",
                spawner.clone()
            )
            .dialect,
            AcpDialect::OpenCode
        );
        assert_eq!(
            AcpAdapter::configured_with_command(generic, "/opt/bin/acp", spawner).dialect,
            AcpDialect::Generic
        );
        assert!(!AcpDialect::OpenCode.usage_ends_turn());
        assert!(AcpDialect::OpenCode.wake_settles_background_tasks());
    }

    #[test]
    fn usage_ends_a_wake_turn_only_for_the_kimi_dialect() {
        let key = crate::types::ProviderKey::parse("kimi").unwrap();
        let (events, receiver) = std::sync::mpsc::channel();
        let mut state = WakeTurnState {
            reply: AcpReply::default(),
            usage: None,
            stop_reason: None,
            terminals: HashMap::new(),
            exited: std::collections::HashSet::new(),
            tasks: Vec::new(),
        };
        let usage = json!({ "sessionUpdate": "usage_update", "used": 42, "size": 1000 });
        let modes = std::sync::Mutex::new(HashMap::new());
        let kimi = WakeTurnContext {
            session_id: "session",
            key: &key,
            dialect: AcpDialect::Kimi,
            tool_cwd: None,
            session_modes: &modes,
        };
        assert!(matches!(
            apply_wake_update(&usage, &kimi, &events, &mut state),
            WakeStep::Ended
        ));
        let emitted: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(emitted
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextUsed { tokens: 42 })));
        assert!(emitted
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextWindow { tokens: 1000 })));

        let (events, _receiver) = std::sync::mpsc::channel();
        let mut generic = WakeTurnState {
            reply: AcpReply::default(),
            usage: None,
            stop_reason: None,
            terminals: HashMap::new(),
            exited: std::collections::HashSet::new(),
            tasks: Vec::new(),
        };
        let generic_dialect = WakeTurnContext {
            dialect: AcpDialect::Generic,
            ..kimi
        };
        assert!(matches!(
            apply_wake_update(&usage, &generic_dialect, &events, &mut generic),
            WakeStep::Passive
        ));
    }

    #[test]
    fn settling_wake_background_drops_only_the_running_prior_roster() {
        let task = |id: &str, outcome: Option<BackgroundOutcome>| BackgroundTask {
            id: id.to_string(),
            kind: BackgroundTaskKind::Command,
            description: Some(format!("run {id}")),
            awaited: false,
            needs_user_action: false,
            outcome,
        };
        let mut tasks = vec![
            task("prior", None),
            task("current", None),
            task("failed", Some(BackgroundOutcome::Exited(1))),
        ];
        let mut terminals = HashMap::from([
            ("prior".to_string(), "sleep 60".to_string()),
            ("current".to_string(), "sleep 61".to_string()),
        ]);
        let mut exited = std::collections::HashSet::new();
        let prior = std::collections::HashSet::from(["prior".to_string(), "failed".to_string()]);
        let (events, receiver) = std::sync::mpsc::channel();
        settle_wake_pinned_background(&mut tasks, &mut terminals, &mut exited, &prior, &events);
        let ids: Vec<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
        assert_eq!(ids, vec!["current", "failed"]);
        assert!(exited.contains("prior"));
        assert!(!terminals.contains_key("prior"));
        assert!(terminals.contains_key("current"));
        let emitted: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            matches!(emitted.as_slice(), [TurnEvent::BackgroundTasks { tasks }] if tasks.len() == 2),
            "the remaining roster is published: {emitted:?}"
        );
    }

    #[test]
    fn configured_agents_advertise_plan_capability() {
        let configured = client_capabilities(None, false);
        assert_eq!(configured.get("plan"), Some(&json!({})));
        let builtin = client_capabilities(Some(ProviderId::Cursor), false);
        assert!(builtin.get("plan").is_none(), "{builtin}");
    }

    #[test]
    fn prompt_suggestions_are_advertised_only_when_enabled() {
        let off = client_capabilities(Some(ProviderId::Cursor), false);
        assert!(off.get("session").is_none(), "{off}");
        let on = client_capabilities(Some(ProviderId::Cursor), true);
        assert_eq!(on.pointer("/session/promptSuggestions"), Some(&json!({})));
    }

    use super::{
        acp_background_roster, acp_reply_limit_notice, acp_text_from_unknown, acp_tool_call_diff,
        acp_tool_call_output, acp_tool_command, acp_tool_detail, acp_tool_output,
        acp_usage_limit_reset, antigravity_disk_full_line, antigravity_elicitation_form,
        antigravity_failure_notice, antigravity_log_reports_full_disk, antigravity_model_family,
        antigravity_model_level, antigravity_question_prompts, antigravity_question_response,
        antigravity_retry_log_line, antigravity_session_loss_notice, apply_wake_update,
        approval_decision_or_cancel, approval_summary, client_capabilities, effort_option,
        elicitation_form_response, emit_acp_compaction, handle_session_update, merged_tool_call,
        merged_tool_update, model_options, permission_choices, pick_permission_option,
        prompt_content, question_answers_or_cancel, read_acp_client_text_file, remember_tool_call,
        retained_prompt_cwd, settle_wake_pinned_background, tool_call_label, tool_call_path,
        update_acp_background, xai_question_prompts, xai_question_response, AcpAdapter, AcpDialect,
        AcpReply, AntigravityRetryLog, BackgroundTask, BackgroundTaskKind, EffortOption,
        HalvesSpawner, OpenPrompt, TurnEvent, WakeStep, WakeTurnContext, WakeTurnState,
        ACP_CLIENT_FILE_MAX_BYTES, ACP_TOOL_COMMAND_MAX_CHARS,
    };
    use crate::adapters::{BackgroundOutcome, BatonAdapter, RetryKind};
    use crate::types::{
        ApprovalDecision, NativeSessionRef, PermissionMode, ProviderId, QuestionAnswer,
        QuestionOption, QuestionPrompt,
    };
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    async fn send_fake(write: &mut tokio::io::DuplexStream, value: serde_json::Value) {
        use tokio::io::AsyncWriteExt;
        let mut line = serde_json::to_string(&value).unwrap();
        line.push('\n');
        write.write_all(line.as_bytes()).await.unwrap();
        write.flush().await.unwrap();
    }

    async fn fake_antigravity_silent_agent(
        read: tokio::io::DuplexStream,
        mut write: tokio::io::DuplexStream,
        database: std::path::PathBuf,
        write_final: bool,
    ) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(read);
        let mut line = String::new();
        loop {
            line.clear();
            if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let frame: serde_json::Value = match serde_json::from_str(line.trim()) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let method = frame
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let id = frame.get("id").cloned();
            match method {
                "initialize" => {
                    send_fake(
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
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "sessionId": "silent-session" }
                        }),
                    )
                    .await;
                }
                "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/prompt" => {
                    if write_final {
                        let connection = rusqlite::Connection::open(&database).unwrap();
                        connection
                            .execute(
                                "INSERT INTO steps (idx, step_type, status, step_format, step_payload)
                                 VALUES (1, 15, 3, 0, ?1)",
                                rusqlite::params![vec![0xA2u8, 0x01, 0x00]],
                            )
                            .unwrap();
                    }
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "silent-session",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "silent done" }
                                }
                            }
                        }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "silent-session",
                                "update": { "sessionUpdate": "usage_update", "used": 9000, "size": 1048576 }
                            }
                        }),
                    )
                    .await;
                }
                _ => {}
            }
        }
    }

    async fn fake_antigravity_session_loss_agent(
        read: tokio::io::DuplexStream,
        mut write: tokio::io::DuplexStream,
    ) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(read);
        let mut line = String::new();
        loop {
            line.clear();
            if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let frame: serde_json::Value = match serde_json::from_str(line.trim()) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let method = frame
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let id = frame.get("id").cloned();
            match method {
                "initialize" => {
                    send_fake(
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
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "sessionId": "loss-session" }
                        }),
                    )
                    .await;
                }
                "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/prompt" => {
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "loss-session",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {
                                        "type": "text",
                                        "text": "\n\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model\n"
                                    }
                                }
                            }
                        }),
                    )
                    .await;
                    send_fake(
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

    async fn fake_acp_background_terminal_agent(
        read: tokio::io::DuplexStream,
        mut write: tokio::io::DuplexStream,
    ) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(read);
        let mut line = String::new();
        loop {
            line.clear();
            if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let frame: serde_json::Value = match serde_json::from_str(line.trim()) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let method = frame
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let id = frame.get("id").cloned();
            match method {
                "initialize" => {
                    send_fake(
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
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "sessionId": "background-session" }
                        }),
                    )
                    .await;
                }
                "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/prompt" => {
                    let update = |update: serde_json::Value| {
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": { "sessionId": "background-session", "update": update }
                        })
                    };
                    send_fake(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "running",
                            "background": []
                        })),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "terminal_update",
                            "terminalId": "term-1",
                            "command": "sleep 60"
                        })),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": [{ "type": "terminal", "terminalId": "term-1" }]
                        })),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "stopReason": "end_turn" }
                        }),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    send_fake(
                        &mut write,
                        update(json!({
                            "sessionUpdate": "state_update",
                            "state": "idle",
                            "stopReason": "end_turn",
                            "background": []
                        })),
                    )
                    .await;
                }
                _ => {}
            }
        }
    }

    async fn fake_acp_cancelled_background_agent(
        read: tokio::io::DuplexStream,
        mut write: tokio::io::DuplexStream,
    ) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(read);
        let mut line = String::new();
        loop {
            line.clear();
            if lines.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let frame: serde_json::Value = match serde_json::from_str(line.trim()) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let method = frame
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let id = frame.get("id").cloned();
            match method {
                "initialize" => {
                    send_fake(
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
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "sessionId": "cancelled-background-session" }
                        }),
                    )
                    .await;
                }
                "session/set_mode" | "session/set_model" | "session/set_config_option" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/prompt" => {
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "cancelled-background-session",
                                "update": {
                                    "sessionUpdate": "terminal_update",
                                    "terminalId": "term-cancel",
                                    "command": "sleep 600"
                                }
                            }
                        }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "cancelled-background-session",
                                "update": {
                                    "sessionUpdate": "state_update",
                                    "state": "idle",
                                    "background": [{ "type": "terminal", "terminalId": "term-cancel" }]
                                }
                            }
                        }),
                    )
                    .await;
                }
                "session/cancel" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "cancelled-background-session",
                                "update": {
                                    "sessionUpdate": "state_update",
                                    "state": "idle",
                                    "stopReason": "cancelled",
                                    "background": [{ "type": "terminal", "terminalId": "term-cancel" }]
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

    fn antigravity_trajectory(database: &Path) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(database).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE steps (
                    idx INTEGER PRIMARY KEY,
                    step_type INTEGER NOT NULL,
                    status INTEGER NOT NULL,
                    step_format INTEGER NOT NULL,
                    step_payload BLOB NOT NULL
                );",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO steps (idx, step_type, status, step_format, step_payload)
                 VALUES (0, 14, 3, 0, x'')",
                [],
            )
            .unwrap();
        connection
    }

    #[test]
    fn antigravity_planner_proof_requires_a_new_final_step_without_tool_calls() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let conversations = profile.join("antigravity-acp").join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        let database = conversations.join("silent-session.db");
        let connection = antigravity_trajectory(&database);
        assert!(!super::antigravity_turn_finished(
            &profile,
            "silent-session",
            0
        ));
        connection
            .execute(
                "INSERT INTO steps (idx, step_type, status, step_format, step_payload)
                 VALUES (1, 15, 3, 0, ?1)",
                rusqlite::params![vec![0xA2u8, 0x01, 0x02, 0x3A, 0x00]],
            )
            .unwrap();
        assert!(
            !super::antigravity_turn_finished(&profile, "silent-session", 0),
            "a planner response with tool calls is not final"
        );
        assert!(
            !super::antigravity_turn_finished(&profile, "silent-session", 1),
            "a final step before the prompt baseline is not proof"
        );
        connection
            .execute(
                "INSERT INTO steps (idx, step_type, status, step_format, step_payload)
                 VALUES (2, 15, 3, 0, ?1)",
                rusqlite::params![vec![0xA2u8, 0x01, 0x00]],
            )
            .unwrap();
        assert!(super::antigravity_turn_finished(
            &profile,
            "silent-session",
            1
        ));
        assert!(!super::antigravity_turn_finished(
            &profile,
            "../silent-session",
            0
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_silent_antigravity_turn_finishes_from_its_native_trajectory_and_recycles() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("gemini");
        let conversations = profile.join("antigravity-acp").join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        let database = conversations.join("silent-session.db");
        antigravity_trajectory(&database);
        let spawns = Arc::new(AtomicUsize::new(0));
        let spawns_for = spawns.clone();
        let database_for = database.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            spawns_for.fetch_add(1, Ordering::SeqCst);
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_antigravity_silent_agent(
                server_read,
                server_write,
                database_for.clone(),
                true,
            ));
            Ok(halves)
        });
        let mut adapter =
            AcpAdapter::new_antigravity(spawner, std::path::PathBuf::from("agy"), profile.clone());
        adapter.antigravity_settle_grace = Duration::from_millis(50);
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        tokio::time::timeout(
            Duration::from_secs(3),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "gemini".into(),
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
        .expect("a silent turn with native proof returns instead of hanging")
        .expect("the recovered turn completes");
        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::TextDelta { text } if text == "silent done"
            )),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::ContextUsed { tokens: 9000 })),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
            "{events:?}"
        );
        let runtime = adapter.runtime.lock().await.clone().unwrap();
        assert!(!runtime.alive.load(Ordering::Acquire));
        adapter.ensure_runtime(&[]).await.unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_silent_antigravity_turn_without_native_proof_stays_open() {
        use std::sync::Arc;

        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("gemini");
        let conversations = profile.join("antigravity-acp").join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        let database = conversations.join("silent-session.db");
        antigravity_trajectory(&database);
        let database_for = database.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_antigravity_silent_agent(
                server_read,
                server_write,
                database_for.clone(),
                false,
            ));
            Ok(halves)
        });
        let mut adapter =
            AcpAdapter::new_antigravity(spawner, std::path::PathBuf::from("agy"), profile);
        adapter.antigravity_settle_grace = Duration::from_millis(50);
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let turn = tokio::time::timeout(
            Duration::from_millis(300),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "gemini".into(),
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
        .await;
        assert!(
            turn.is_err(),
            "usage_update alone must not complete a turn without native proof"
        );
        adapter.dispose().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_antigravity_session_loss_notice_retires_the_child() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let spawns = Arc::new(AtomicUsize::new(0));
        let spawns_for = spawns.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            spawns_for.fetch_add(1, Ordering::SeqCst);
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_antigravity_session_loss_agent(
                server_read,
                server_write,
            ));
            Ok(halves)
        });
        let mut adapter = AcpAdapter::new_antigravity(
            spawner,
            std::path::PathBuf::from("agy"),
            std::path::PathBuf::from("/missing-profile"),
        );
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let turn = tokio::time::timeout(
            Duration::from_secs(3),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "gemini".into(),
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
        .expect("the failure notice ends the turn")
        .expect_err("a session-loss notice fails the turn");
        assert!(
            turn.to_string().contains("plan model not specified"),
            "{turn:#}"
        );
        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::TurnFailed { .. })),
            "{events:?}"
        );
        let runtime = adapter.runtime.lock().await.clone().unwrap();
        assert!(!runtime.alive.load(Ordering::Acquire));

        adapter.ensure_runtime(&[]).await.unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_turn_waits_for_its_listed_background_terminal_to_clear() {
        use std::sync::Arc;

        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_background_terminal_agent(
                server_read,
                server_write,
            ));
            Ok(halves)
        });
        let mut adapter = AcpAdapter::new(crate::types::ProviderId::OpenCode, spawner);
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(3),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "model".into(),
                    effort: None,
                    prompt: "launch the background command".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            ),
        )
        .await
        .expect("the turn ends after the background roster clears")
        .expect("the turn completes");
        assert!(started.elapsed() >= Duration::from_millis(100));

        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        let rosters: Vec<&Vec<BackgroundTask>> = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::BackgroundTasks { tasks } => Some(tasks),
                _ => None,
            })
            .collect();
        assert!(
            rosters.iter().any(|tasks| {
                tasks.len() == 1
                    && tasks[0].id == "term-1"
                    && tasks[0].description.as_deref() == Some("sleep 60")
            }),
            "{events:?}"
        );
        assert_eq!(
            rosters.last().map(|tasks| tasks.len()),
            Some(0),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::TurnCompleted { .. })),
            "{events:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_a_background_turn_settles_without_clearing_the_roster() {
        use std::sync::Arc;

        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_acp_cancelled_background_agent(
                server_read,
                server_write,
            ));
            Ok(halves)
        });
        let mut adapter = AcpAdapter::new(crate::types::ProviderId::OpenCode, spawner);
        let interrupt = adapter.interrupt_handle();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            interrupt();
        });
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        tokio::time::timeout(
            Duration::from_secs(3),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "model".into(),
                    effort: None,
                    prompt: "launch and cancel".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            ),
        )
        .await
        .expect("a cancelled background turn returns")
        .expect("cancellation is not a provider failure");

        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::BackgroundTasks { tasks }
                    if tasks.iter().any(|task| task.id == "term-cancel")
            )),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::TurnInterrupted { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn acp_background_roster_uses_terminal_commands_and_ignores_unknown_entries() {
        let terminals = HashMap::from([("term-1".to_string(), "sleep 60".to_string())]);
        let update = json!({
            "sessionUpdate": "state_update",
            "state": "idle",
            "background": [
                { "type": "terminal", "terminalId": "term-1" },
                { "type": "terminal", "terminalId": "term-2" },
                { "type": "unknown", "id": "ignore-me" }
            ]
        });
        let tasks = acp_background_roster(&update, &terminals).unwrap();
        assert_eq!(tasks.len(), 2, "{tasks:?}");
        assert_eq!(tasks[0].id, "term-1");
        assert_eq!(tasks[0].description.as_deref(), Some("sleep 60"));
        assert_eq!(tasks[1].id, "term-2");
        assert_eq!(tasks[1].description, None);
    }

    #[test]
    fn a_terminal_command_updates_a_roster_that_arrived_first() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut terminals = HashMap::new();
        let mut exited = std::collections::HashSet::new();
        let mut tasks = Vec::new();
        update_acp_background(
            &json!({
                "sessionUpdate": "state_update",
                "background": [{ "type": "terminal", "terminalId": "term-1" }]
            }),
            &mut terminals,
            &mut exited,
            &mut tasks,
            &|event| {
                let _ = sender.send(event);
            },
        );
        assert_eq!(tasks[0].description, None);
        update_acp_background(
            &json!({
                "sessionUpdate": "terminal_update",
                "terminalId": "term-1",
                "command": "sleep 60"
            }),
            &mut terminals,
            &mut exited,
            &mut tasks,
            &|event| {
                let _ = sender.send(event);
            },
        );
        assert_eq!(tasks[0].description.as_deref(), Some("sleep 60"));
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::BackgroundTasks { tasks }
                    if tasks.first().and_then(|task| task.description.as_deref()) == Some("sleep 60")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn antigravity_session_loss_notices_are_narrow() {
        for notice in [
            "\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model",
            "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
            "Agent connection was lost and could not be re-established: Failed to rebuild agent: missing",
            "\u{26a0} INVALID_ARGUMENT (code 400): Corrupted thought signature",
            "{\"error\":{\"details\":[{\"reason\":\"INVALID_MEDIA\"}],\"status\":\"INVALID_ARGUMENT\"}}",
            "Error 400, Message: Media input rejected., Details: [map[reason:INVALID_MEDIA]]",
            "\u{26a0} INVALID_ARGUMENT (code 400): Unable to process input: the file or media data is empty, corrupted, or malformed.",
        ] {
            assert!(antigravity_session_loss_notice(notice), "{notice:?}");
        }
        for notice in [
            "\u{26a0} There was a network issue connecting to the server, please try again.",
            "\u{26a0} UNAVAILABLE (code 14)",
            "\u{26a0} INVALID_ARGUMENT (code 400): Request contains an invalid argument.",
            "\u{26a0} INVALID_ARGUMENT (code 400): request inline media budget exceeded: request media exceeds limit",
        ] {
            assert!(!antigravity_session_loss_notice(notice), "{notice:?}");
        }
    }

    #[test]
    fn prompt_content_keeps_text_and_base64_images() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("shot.png");
        std::fs::write(&image, b"png").unwrap();
        let content = prompt_content(&format!(
            "describe this\n{}",
            crate::attachments::image_marker(&image)
        ))
        .unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "describe this");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "cG5n");
        assert!(!content
            .iter()
            .any(|block| block.to_string().contains("[image: ")));

        let image_only = prompt_content(&crate::attachments::image_marker(&image)).unwrap();
        assert_eq!(image_only.len(), 1);
        assert_eq!(image_only[0]["type"], "image");
        assert!(prompt_content("[image: /missing.png]").is_err());
    }

    #[test]
    fn retained_prompt_workspaces_use_the_newest_prompt_for_a_session() {
        let prompts = HashMap::from([
            (
                1,
                OpenPrompt {
                    session_id: "session".into(),
                    cwd: PathBuf::from("/old"),
                },
            ),
            (
                3,
                OpenPrompt {
                    session_id: "session".into(),
                    cwd: PathBuf::from("/new"),
                },
            ),
            (
                2,
                OpenPrompt {
                    session_id: "other".into(),
                    cwd: PathBuf::from("/other"),
                },
            ),
        ]);
        assert_eq!(
            retained_prompt_cwd(&prompts, "session"),
            Some(PathBuf::from("/new"))
        );
        assert_eq!(retained_prompt_cwd(&prompts, "missing"), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_pump_keeps_session_metadata_behind_a_burst_of_turn_content() {
        use super::*;
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let (late_sender, late_receiver) = std::sync::mpsc::channel();
        let late: LateTurnEventSender = std::sync::Arc::new(move |event| {
            let _ = late_sender.send(event);
        });
        let sessions = HashMap::from([(
            "session".to_string(),
            SessionBackground {
                thread_id: "thread".into(),
                terminals: HashMap::from([("term-1".to_string(), "sleep 60".to_string())]),
                exited: std::collections::HashSet::new(),
                tasks: vec![BackgroundTask {
                    id: "term-1".into(),
                    kind: BackgroundTaskKind::Command,
                    description: Some("sleep 60".into()),
                    awaited: false,
                    needs_user_action: false,
                    outcome: None,
                }],
                late,
            },
        )]);
        let exit = tokio::sync::watch::channel(false).0;
        let (stop, stop_receiver) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(idle_background_pump(
            IdleBackgroundSeed {
                receiver,
                sessions,
                deferred: HashMap::new(),
                wake_updates: Vec::new(),
                wake: Arc::new(AtomicBool::new(false)),
                wake_thread: Arc::new(Mutex::new(None)),
                wake_sender: None,
                stopped_at: Arc::new(Mutex::new(None)),
                stop_grace: WAKE_STOP_GRACE,
            },
            exit.subscribe(),
            stop_receiver,
        ));
        let update = |value: Value| AcpNotification::Update {
            method: "session/update".into(),
            params: json!({ "sessionId": "session", "update": value }),
        };
        let _ = sender.send(update(
            json!({ "sessionUpdate": "goal_updated", "status": "cleared" }),
        ));
        for index in 0..300 {
            let _ = sender.send(update(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": format!("line {index}") }
            })));
        }
        // A terminal exit behind the burst proves the pump consumed the whole
        // burst before the stop below.
        let _ = sender.send(update(json!({
            "sessionUpdate": "terminal_update",
            "terminalId": "term-1",
            "exitStatus": { "exitCode": 0 }
        })));
        let cleared = tokio::task::spawn_blocking(move || {
            late_receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .ok()
        })
        .await
        .unwrap();
        assert!(
            matches!(cleared, Some(TurnEvent::BackgroundTasks { ref tasks }) if tasks.is_empty()),
            "the burst of turn content must not hold up the roster clear: {cleared:?}"
        );
        let _ = stop.send(());
        let state = handle.await.expect("the pump stops cleanly");
        assert!(
            state
                .sessions
                .get("session")
                .is_some_and(|session| session.tasks.is_empty()),
            "the exit behind the burst drained into the roster"
        );
        let deferred = state.deferred.get("session").cloned().unwrap_or_default();
        assert_eq!(
            deferred.len(),
            1,
            "only session metadata is buffered: {deferred:?}"
        );
        assert_eq!(deferred[0]["sessionUpdate"], json!("goal_updated"));
        assert_eq!(deferred[0]["status"], json!("cleared"));
    }

    #[test]
    fn prompt_content_keeps_plain_text_unchanged() {
        assert_eq!(
            prompt_content("hello").unwrap(),
            vec![json!({ "type": "text", "text": "hello" })]
        );
    }

    #[tokio::test]
    async fn a_changed_auth_signature_restarts_the_acp_runtime() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let spawns = Arc::new(AtomicUsize::new(0));
        let peers: Arc<Mutex<Vec<(tokio::io::DuplexStream, tokio::io::DuplexStream)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let spawns_for = spawns.clone();
        let peers_for = peers.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            spawns_for.fetch_add(1, Ordering::SeqCst);
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            peers_for.lock().unwrap().push((server_read, server_write));
            Ok(halves)
        });
        let mut adapter = AcpAdapter::new(crate::types::ProviderId::Antigravity, spawner);
        let first = vec![("GEMINI_API_KEY".to_string(), "first".to_string())];
        let second = vec![("GEMINI_API_KEY".to_string(), "second".to_string())];

        adapter.ensure_runtime(&first).await.unwrap();
        adapter.ensure_runtime(&first).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            1,
            "a stable signature reuses"
        );
        adapter.ensure_runtime(&second).await.unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 2, "a new key respawns");
        adapter.ensure_runtime(&second).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "the new signature is stable"
        );
        adapter.ensure_runtime(&first).await.unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 3, "switching back respawns");
    }

    #[test]
    fn acp_usage_updates_report_used_and_context_size() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        handle_session_update(
            &json!({ "sessionUpdate": "usage_update", "used": 42000, "size": 1000000  }),
            &crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity),
            &sender,
            &mut reply,
            None,
            "",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::ContextUsed { tokens: 42000 })),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::ContextWindow { tokens: 1000000 })),
            "{events:?}"
        );

        handle_session_update(
            &json!({ "sessionUpdate": "usage_update", "used": 5, "size": 0  }),
            &crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity),
            &sender,
            &mut reply,
            None,
            "",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::ContextWindow { .. })),
            "a zero size is unknown: {events:?}"
        );
    }

    #[test]
    fn acp_compaction_updates_map_to_compact_rows() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "in_progress",
            }),
            &sender,
            &mut reply,
        );
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "completed",
            }),
            &sender,
            &mut reply,
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            matches!(
                &events[0],
                TurnEvent::ToolStarted { id: Some(id), tool, detail: Some(detail) }
                    if id == "compaction:c1" && tool == "compact" && detail == "compacting context"
            ),
            "{events:?}"
        );
        assert!(
            matches!(
                &events[1],
                TurnEvent::ToolCompleted {
                    id: Some(id),
                    tool,
                    detail: Some(detail),
                    exit_code: Some(0),
                    declined: false,
                } if id == "compaction:c1" && tool == "compact" && detail == "context compacted"
            ),
            "{events:?}"
        );
    }

    #[test]
    fn acp_compaction_failures_and_cancellations_are_failed_rows() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "failed",
                "error": "quota exceeded\nretry later",
            }),
            &sender,
            &mut reply,
        );
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c2",
                "status": "cancelled",
            }),
            &sender,
            &mut reply,
        );
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c3",
                "status": "failed",
            }),
            &sender,
            &mut reply,
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert_eq!(events.len(), 3, "{events:?}");
        assert!(
            matches!(
                &events[0],
                TurnEvent::ToolCompleted { id: Some(id), detail: Some(detail), exit_code: Some(1), .. }
                    if id == "compaction:c1" && detail == "failed: quota exceeded retry later"
            ),
            "{events:?}"
        );
        assert!(
            matches!(
                &events[1],
                TurnEvent::ToolCompleted { id: Some(id), detail: Some(detail), exit_code: Some(1), .. }
                    if id == "compaction:c2" && detail == "cancelled"
            ),
            "{events:?}"
        );
        assert!(
            matches!(
                &events[2],
                TurnEvent::ToolCompleted { id: Some(id), detail: Some(detail), exit_code: Some(1), .. }
                    if id == "compaction:c3" && detail == "failed"
            ),
            "{events:?}"
        );
    }

    #[test]
    fn opencode_compaction_markers_map_statuses_and_hide_defect_causes() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        for marker in [
            json!({ "status": "started", "messageId": "m1", "reason": "manual" }),
            json!({ "status": "completed", "messageId": "m1", "reason": "manual" }),
            json!({
                "status": "failed",
                "messageId": "m2",
                "reason": "manual",
                "error": { "type": "compaction.failed", "message": "defect\nstack trace" },
            }),
            json!({
                "status": "failed",
                "messageId": "m3",
                "reason": "manual",
                "error": { "type": "aborted", "message": "aborted" },
            }),
            json!({
                "status": "failed",
                "messageId": "m4",
                "reason": "manual",
                "error": { "type": "provider", "message": "  rate limited  " },
            }),
        ] {
            emit_acp_compaction(
                &json!({
                    "sessionUpdate": "session_info_update",
                    "_meta": { "opencode/compaction": marker },
                }),
                &sender,
                &mut reply,
            );
        }
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert_eq!(events.len(), 5, "{events:?}");
        assert!(
            matches!(&events[0], TurnEvent::ToolStarted { id: Some(id), .. } if id == "compaction:m1"),
            "{events:?}"
        );
        assert!(
            matches!(&events[1], TurnEvent::ToolCompleted { id: Some(id), exit_code: Some(0), detail: Some(detail), .. } if id == "compaction:m1" && detail == "context compacted"),
            "{events:?}"
        );
        assert!(
            matches!(&events[2], TurnEvent::ToolCompleted { id: Some(id), exit_code: Some(1), detail: Some(detail), .. } if id == "compaction:m2" && detail == "failed"),
            "a multi-line defect cause stays hidden: {events:?}"
        );
        assert!(
            matches!(&events[3], TurnEvent::ToolCompleted { id: Some(id), exit_code: Some(1), detail: Some(detail), .. } if id == "compaction:m3" && detail == "cancelled"),
            "{events:?}"
        );
        assert!(
            matches!(&events[4], TurnEvent::ToolCompleted { id: Some(id), exit_code: Some(1), detail: Some(detail), .. } if id == "compaction:m4" && detail == "failed: rate limited"),
            "{events:?}"
        );
    }

    #[test]
    fn a_compaction_start_closes_the_message_streamed_before_it() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "type": "text", "text": "early reply" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let closed = emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "in_progress",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(closed.as_deref(), Some("early reply"));
        assert!(
            reply.final_text.is_empty(),
            "the streamed text closed at the boundary: {:?}",
            reply.final_text
        );
        assert_eq!(
            reply.completion_text(),
            "early reply",
            "a turn that ends at the boundary still reports the closed reply"
        );

        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "after" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let closed = emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "completed",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(closed, None, "only a row start closes a message");
        assert_eq!(
            reply.final_text, "after",
            "a completion leaves later text alone"
        );

        let closed = emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c2",
                "status": "failed",
                "error": "quota exceeded",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(closed, None);
        assert_eq!(
            reply.final_text, "after",
            "a failed row leaves later text alone"
        );
        assert_eq!(reply.completion_text(), "after");
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            matches!(&events[0], TurnEvent::TextDelta { text } if text == "early reply")
                && matches!(&events[1], TurnEvent::ToolStarted { id: Some(id), .. } if id == "compaction:c1")
                && matches!(&events[2], TurnEvent::TextDelta { text } if text == "after")
                && matches!(&events[3], TurnEvent::ToolCompleted { id: Some(id), exit_code: Some(0), .. } if id == "compaction:c1")
                && matches!(&events[4], TurnEvent::ToolCompleted { id: Some(id), exit_code: Some(1), .. } if id == "compaction:c2"),
            "{events:?}"
        );
    }

    #[test]
    fn a_compaction_closes_every_message_id_streamed_before_it() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        for (message_id, text) in [("m1", "First"), ("m2", "Second")] {
            handle_session_update(
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "messageId": message_id,
                    "content": { "text": text },
                }),
                &provider,
                &sender,
                &mut reply,
                None,
                "",
            );
        }
        let closed = emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "in_progress",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(
            closed.as_deref(),
            Some("FirstSecond"),
            "the compaction closes every delta the runtime flushed"
        );
        assert_eq!(
            reply.completion_text(),
            "FirstSecond",
            "a turn ending at the boundary repeats only the flushed text"
        );
    }

    #[test]
    fn a_compaction_closes_only_the_text_since_the_last_tool() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "text": "A" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-1",
                "title": "Read",
                "kind": "read",
                "status": "in_progress",
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(
            reply.last_flushed.as_deref(),
            Some("A"),
            "an ordinary tool start flushes the streamed text"
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "text": "B" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let closed = emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "in_progress",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(
            closed.as_deref(),
            Some("B"),
            "the compaction closes only the text after the ordinary tool"
        );
        assert_eq!(
            reply.completion_text(),
            "B",
            "completion must not combine the two flushed replies"
        );
    }

    #[test]
    fn a_compaction_after_an_ordinary_tool_keeps_the_last_flushed_reply() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "text": text },
            })
        };
        let tool = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call-1",
            "title": "Read",
            "kind": "read",
            "status": "in_progress",
        });
        let compaction = json!({
            "sessionUpdate": "compaction_update",
            "compactionId": "c1",
            "status": "in_progress",
        });
        for update in [chunk("A"), compaction.clone(), chunk("B"), tool, compaction] {
            handle_session_update(&update, &provider, &sender, &mut reply, None, "");
            if update.get("sessionUpdate").and_then(Value::as_str) == Some("compaction_update") {
                emit_acp_compaction(&update, &sender, &mut reply);
            }
        }
        assert_eq!(
            reply.completion_text(),
            "B",
            "the last flushed reply stays the completion fallback"
        );
    }

    #[test]
    fn a_snapshot_message_survives_a_tool_boundary() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "streamed prefix" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message",
                "messageId": "m1",
                "content": [{ "type": "text", "text": "streamed prefix and the rest" }],
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(reply.final_text, "streamed prefix and the rest");
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-1",
                "title": "Read",
                "kind": "read",
                "status": "in_progress",
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(
            reply.last_flushed.as_deref(),
            Some("streamed prefix and the rest"),
            "the boundary closes the snapshot that replaced the streamed prefix"
        );
        assert_eq!(
            reply.completion_text(),
            "streamed prefix and the rest",
            "the snapshot is stored once at the boundary, not lost or stored twice"
        );
    }

    #[test]
    fn a_repeated_tool_progress_update_does_not_close_the_reply() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        let tool = |update_type: &str, status: &str| {
            json!({
                "sessionUpdate": update_type,
                "toolCallId": "call-1",
                "title": "Read",
                "kind": "read",
                "status": status,
            })
        };
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": text },
            })
        };
        for update in [
            tool("tool_call", "in_progress"),
            chunk("Hello wor"),
            tool("tool_call_update", "in_progress"),
            chunk("ld"),
        ] {
            handle_session_update(&update, &provider, &sender, &mut reply, None, "");
        }
        assert_eq!(
            reply.last_flushed, None,
            "a progress update for the running tool is not a reply boundary"
        );
        assert_eq!(
            reply.completion_text(),
            "Hello world",
            "a progress update must not split the reply"
        );
    }

    #[test]
    fn a_reused_tool_id_after_completion_opens_a_new_boundary() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        let tool = |status: &str| {
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-1",
                "title": "Read",
                "kind": "read",
                "status": status,
            })
        };
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": text },
            })
        };
        for update in [
            tool("in_progress"),
            chunk("A"),
            tool("completed"),
            tool("in_progress"),
            chunk("B"),
        ] {
            handle_session_update(&update, &provider, &sender, &mut reply, None, "");
        }
        assert_eq!(
            reply.last_flushed.as_deref(),
            Some("A"),
            "a reused id after completion starts a new tool boundary"
        );
        assert_eq!(reply.completion_text(), "B");
    }

    #[test]
    fn a_snapshot_replaces_the_pre_tool_buffer_at_a_compaction_boundary() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "prefix" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message",
                "messageId": "m1",
                "content": [{ "type": "text", "text": "prefix rest" }],
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "in_progress",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(
            reply.last_flushed.as_deref(),
            Some("prefix rest"),
            "the boundary closes the snapshot, not the superseded prefix"
        );
        assert_eq!(reply.completion_text(), "prefix rest");
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "text": "after" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(
            reply.completion_text(),
            "after",
            "text after the boundary starts a new reply instead of merging into the snapshot"
        );
    }

    #[test]
    fn two_snapshot_messages_keep_both_in_the_pre_tool_buffer() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        for update in [
            json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "First" },
            }),
            json!({
                "sessionUpdate": "agent_message",
                "messageId": "m1",
                "content": [{ "type": "text", "text": "First full" }],
            }),
            json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m2",
                "content": { "text": "Sec" },
            }),
            json!({
                "sessionUpdate": "agent_message",
                "messageId": "m2",
                "content": [{ "type": "text", "text": "Second full" }],
            }),
        ] {
            handle_session_update(&update, &provider, &sender, &mut reply, None, "");
        }
        emit_acp_compaction(
            &json!({
                "sessionUpdate": "compaction_update",
                "compactionId": "c1",
                "status": "in_progress",
            }),
            &sender,
            &mut reply,
        );
        assert_eq!(
            reply.last_flushed.as_deref(),
            Some("First fullSecond full"),
            "each snapshot replaces only its own message's streamed prefix"
        );
        assert_eq!(
            reply.completion_text(),
            "First fullSecond full",
            "the boundary closes both messages in order"
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m3",
                "content": { "text": "after" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(
            reply.completion_text(),
            "after",
            "text after the boundary starts a new reply"
        );
    }

    #[test]
    fn a_repeated_compaction_progress_update_does_not_close_the_reply() {
        let (sender, _receiver) = std::sync::mpsc::channel();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        let mut reply = AcpReply::default();
        let start = json!({
            "sessionUpdate": "compaction_update",
            "compactionId": "c1",
            "status": "in_progress",
        });
        emit_acp_compaction(&start, &sender, &mut reply);
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "Hello wor" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        emit_acp_compaction(&start, &sender, &mut reply);
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "ld" },
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(reply.last_flushed, None);
        assert_eq!(
            reply.completion_text(),
            "Hello world",
            "a repeated compaction progress report must not split the reply"
        );
    }

    #[test]
    fn acp_compaction_summary_chunks_never_join_the_reply() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        handle_session_update(
            &json!({
                "sessionUpdate": "compaction_summary_chunk",
                "compactionId": "c1",
                "content": { "type": "text", "text": "compacted summary" },
            }),
            &crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity),
            &sender,
            &mut reply,
            None,
            "",
        );
        assert!(
            reply.final_text.is_empty(),
            "summary chunks are not reply text: {:?}",
            reply.final_text
        );
        assert!(receiver.try_iter().next().is_none());
    }

    #[test]
    fn an_antigravity_disk_full_log_line_is_recognized() {
        assert!(antigravity_disk_full_line(
            "E1218 09:20:17.230196  80 errorreport.go:271] write /private/session: no space left on device"
        ));
        assert!(antigravity_disk_full_line(
            "E1218 21:12:33.076844  656 dbtrajectory.go:653] TRAJ_STORAGE_V1_DISK_FULL: failed to save step 2: database or disk is full"
        ));
        assert!(!antigravity_disk_full_line(
            "E1218 09:20:17.230196  80 errorreport.go:271] write /private/session: permission denied"
        ));
        assert!(!antigravity_disk_full_line("no space left on device"));
    }

    #[test]
    fn an_antigravity_log_tail_reports_a_full_disk_before_the_abort() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("acp.log");
        let mut text = String::from(
            "E1218 09:20:17.230196  80 errorreport.go:271] write /private/session: no space left on device\n",
        );
        text.push_str("SIGABRT: abort\n");
        text.push_str(&"x".repeat(180_000));
        std::fs::write(&log, &text).unwrap();
        assert!(antigravity_log_reports_full_disk(&log));

        let clean = dir.path().join("clean.log");
        std::fs::write(&clean, "E1218 09:20:17 errorreport.go:271] write /private/session: permission denied\nSIGABRT: abort\n").unwrap();
        assert!(!antigravity_log_reports_full_disk(&clean));

        let old = dir.path().join("old.log");
        let mut text = String::from(
            "E1218 09:20:17 errorreport.go:271] write /private/session: no space left on device\n",
        );
        text.push_str(&"x".repeat(300_000));
        std::fs::write(&old, &text).unwrap();
        assert!(!antigravity_log_reports_full_disk(&old));
    }

    #[test]
    fn a_forwarded_child_tool_call_does_not_split_the_reply() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity);
        let session = "11111111-2222-4333-8444-555555555555";
        let child = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

        for update in [
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "every " },
            }),
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": format!("{child}:call_edit"),
                "title": "Edit src/child.ts",
                "kind": "edit",
                "status": "in_progress",
            }),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": format!("{child}:call_edit"),
                "title": "Edit src/child.ts",
                "kind": "edit",
                "status": "completed",
            }),
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "worker" },
            }),
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_root_read",
                "title": "Read README.md",
                "kind": "read",
                "status": "in_progress",
            }),
        ] {
            handle_session_update(&update, &provider, &sender, &mut reply, None, session);
        }

        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert_eq!(
            reply.last_flushed.as_deref(),
            Some("every worker"),
            "a forwarded child tool call does not flush the reply"
        );
        assert_eq!(reply.completion_text(), "every worker");
        let child_rows = events.iter().filter(|event| {
            matches!(
                event,
                TurnEvent::ToolStarted { .. }
                    | TurnEvent::ToolCompleted { .. }
                    | TurnEvent::ToolOutput { .. }
            )
        });
        assert_eq!(
            child_rows.count(),
            1,
            "only the root tool renders: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolStarted { id: Some(id), .. } if id == "call_root_read"
            )),
            "{events:?}"
        );
        let deltas: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, ["every ", "worker"]);
    }

    #[test]
    fn an_antigravity_update_steps_call_becomes_the_task_list() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity);

        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "steps-1",
                "title": "Run update_steps",
                "kind": "other",
                "status": "in_progress",
                "rawInput": { "steps": [
                    { "title": "Create a.txt", "status": "in_progress" },
                    { "title": "Create b.txt", "status": "pending" }
                ] }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "root-session",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        let plans: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::PlanUpdated { entries, .. } => Some(entries.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(plans.len(), 1, "{events:?}");
        assert_eq!(plans[0].len(), 2);
        assert_eq!(plans[0][0].content, "Create a.txt");
        assert_eq!(plans[0][0].status, "in_progress");
        assert_eq!(plans[0][1].status, "pending");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::ToolStarted { .. })),
            "the checklist is not a tool row: {events:?}"
        );

        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "steps-1",
                "title": "Run update_steps",
                "kind": "other",
                "status": "completed",
                "rawInput": { "steps": [
                    { "title": "Create a.txt", "status": "done" },
                    { "title": "Create b.txt", "status": "in_progress" }
                ] }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "root-session",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        let entries = events
            .iter()
            .find_map(|event| match event {
                TurnEvent::PlanUpdated { entries, .. } => Some(entries.clone()),
                _ => None,
            })
            .expect("a completed checklist still updates the plan");
        assert_eq!(entries[0].status, "completed");
        assert_eq!(entries[1].status, "in_progress");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::ToolCompleted { .. })),
            "the completion is not a tool row: {events:?}"
        );
    }

    #[test]
    fn a_child_update_steps_call_is_neither_a_plan_nor_a_tool_row() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity);

        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "11111111-2222-3333-4444-555555555555:child-1",
                "title": "Run update_steps",
                "kind": "other",
                "status": "in_progress",
                "rawInput": { "steps": [
                    { "title": "Child step", "status": "in_progress" }
                ] }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "root-session",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::PlanUpdated { .. })),
            "a child checklist must not replace the root plan: {events:?}"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolStarted { .. } | TurnEvent::ToolCompleted { .. }
            )),
            "a child call must not render on the root: {events:?}"
        );
    }

    #[test]
    fn a_write_tool_call_names_a_creation_when_the_path_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("existing.txt"), "x").unwrap();
        assert_eq!(
            tool_call_label("Write", Some("new.txt"), Some(dir.path())),
            "created"
        );
        assert_eq!(
            tool_call_label("Write", Some("existing.txt"), Some(dir.path())),
            "Write"
        );
        assert_eq!(
            tool_call_label("Edit file", Some("new.txt"), Some(dir.path())),
            "Edit file"
        );
        assert_eq!(
            tool_call_path(&json!({"locations": [{"path": "src/a.rs"}]})).as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            tool_call_path(&json!({"title": "Write src/b.rs"})).as_deref(),
            Some("src/b.rs")
        );
        assert_eq!(tool_call_path(&json!({"title": "Write file"})), None);
    }

    #[test]
    fn acp_command_output_combines_stdout_and_stderr() {
        let output = acp_text_from_unknown(&json!({
            "stdout": "compiled 3 files\n",
            "stderr": "error TS2304: Cannot find name 'x'\n"
        }));
        assert_eq!(
            output.as_deref(),
            Some("compiled 3 files\nerror TS2304: Cannot find name 'x'\n")
        );
    }

    #[test]
    fn acp_command_output_keeps_stdout_and_stderr_tails() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "stdout": "compiled 3 files\n",
                "stderr": "error TS2304: Cannot find name 'x'\n"
            }
        }));
        assert_eq!(
            output.as_deref(),
            Some("compiled 3 files | error TS2304: Cannot find name 'x'")
        );
    }

    #[test]
    fn acp_command_output_merges_byte_stdout_with_stderr() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "stdout": [99, 111, 109, 112, 105, 108, 101, 100, 10],
                "stderr": "error\n"
            }
        }));
        assert_eq!(output.as_deref(), Some("compiled | error"));
    }

    #[test]
    fn acp_command_output_keeps_split_tails_when_output_for_prompt_is_empty() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "output_for_prompt": null,
                "stdout": "out\n",
                "stderr": "err\n"
            }
        }));
        assert_eq!(output.as_deref(), Some("out | err"));
    }

    #[test]
    fn acp_command_output_collects_nested_tails_from_sibling_blocks() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "content": [
                    { "content": { "stdout": "out\n" } },
                    { "content": { "stderr": "err\n" } }
                ]
            }
        }));
        assert_eq!(output.as_deref(), Some("out | err"));
    }

    #[test]
    fn acp_command_output_keeps_the_latest_stream_in_an_array() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "content": [
                    { "stdout": "first\n" },
                    { "stdout": "second\n" }
                ]
            }
        }));
        assert_eq!(output.as_deref(), Some("second"));
    }

    #[test]
    fn a_partial_tool_update_keeps_a_string_command() {
        let mut calls = HashMap::new();
        remember_tool_call(
            &mut calls,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "string-command",
                "title": "Run",
                "kind": "execute",
                "rawInput": "npm test"
            }),
        );
        let merged = merged_tool_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "string-command",
                "status": "completed",
                "rawOutput": { "stdout": "ok\n" }
            }),
            calls.get("string-command"),
        );
        assert_eq!(acp_tool_command(&merged).as_deref(), Some("npm test"));
    }

    #[test]
    fn a_status_only_completion_keeps_the_last_output() {
        let mut calls = HashMap::new();
        remember_tool_call(
            &mut calls,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "last-output",
                "title": "Run",
                "kind": "execute",
                "rawInput": { "command": "probe" }
            }),
        );
        let running = merged_tool_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "last-output",
                "status": "running",
                "rawOutput": { "stdout": "working...\n" }
            }),
            calls.get("last-output"),
        );
        remember_tool_call(&mut calls, &running);
        let merged = merged_tool_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "last-output",
                "status": "completed",
                "rawOutput": { "exit_code": 0 }
            }),
            calls.get("last-output"),
        );
        assert_eq!(acp_tool_output(&merged).as_deref(), Some("working..."));
    }

    #[test]
    fn combined_split_tails_are_not_capped_twice() {
        let stdout = "a".repeat(100);
        let stderr = "b".repeat(100);
        let detail = acp_tool_detail(
            &json!({
                "kind": "execute",
                "rawOutput": { "stdout": format!("{stdout}\n"), "stderr": format!("{stderr}\n") }
            }),
            "Run",
            "call-1",
        );
        assert!(detail.contains(&stdout), "{detail}");
        assert!(detail.ends_with(&stderr), "{detail}");
    }

    #[test]
    fn acp_command_output_keeps_split_tails_in_separate_content_blocks() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "content": [
                    { "stdout": [111, 117, 116, 10] },
                    { "stderr": "err\n" }
                ]
            }
        }));
        assert_eq!(output.as_deref(), Some("out | err"));
    }

    #[test]
    fn acp_command_output_keeps_stderr_with_output_for_prompt() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "output_for_prompt": "prompt\n",
                "stderr": "err\n"
            }
        }));
        assert_eq!(output.as_deref(), Some("prompt | err"));
    }

    #[test]
    fn acp_command_output_keeps_wrapped_byte_split_tails() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "content": {
                    "stdout": [111, 117, 116],
                    "stderr": "err\n"
                }
            }
        }));
        assert_eq!(output.as_deref(), Some("out | err"));
    }

    #[test]
    fn acp_wrapped_byte_stdout_keeps_stderr() {
        let output = acp_text_from_unknown(&json!({
            "content": {
                "stdout": [111, 117, 116],
                "stderr": "err\n"
            }
        }));
        assert_eq!(output.as_deref(), Some("out\nerr\n"));
    }

    #[test]
    fn acp_command_output_keeps_split_tails_inside_a_result() {
        let output = acp_tool_output(&json!({
            "kind": "execute",
            "rawOutput": {
                "result": {
                    "stdout": "out\n",
                    "stderr": "err\n"
                }
            }
        }));
        assert_eq!(output.as_deref(), Some("out | err"));
    }

    #[test]
    fn a_long_command_title_is_sanitized_capped_and_not_repeated() {
        let raw = format!("\u{1b}[31m{}\u{1b}[0m", "x".repeat(400));
        let title = tool_call_label(&raw, None, None);
        assert!(!title.contains('\u{1b}'), "{title}");
        assert_eq!(title.chars().count(), ACP_TOOL_COMMAND_MAX_CHARS + 1);
        assert!(title.ends_with('…'), "{title}");
        let detail = acp_tool_detail(&json!({ "rawInput": { "command": raw } }), &title, "call-1");
        assert_eq!(detail, "call-1");
        assert_eq!(
            tool_call_label("\u{1b}[31mEdit file\u{1b}[0m", None, None),
            "Edit file"
        );
    }

    #[test]
    fn a_partial_tool_update_uses_the_remembered_title_and_kind() {
        let mut calls = HashMap::new();
        remember_tool_call(
            &mut calls,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "fetch-1",
                "title": "Fetch: https://t3.codes",
                "kind": "fetch",
                "rawInput": { "url": "https://t3.codes" }
            }),
        );
        let partial = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "fetch-1",
            "status": "completed",
            "rawOutput": { "content": "T3 Code page" }
        });
        let merged = merged_tool_update(&partial, calls.get("fetch-1"));
        assert_eq!(
            merged.get("title").and_then(Value::as_str),
            Some("Fetch: https://t3.codes")
        );
        assert_eq!(merged.get("kind").and_then(Value::as_str), Some("fetch"));
        assert_eq!(
            merged
                .get("rawOutput")
                .and_then(|output| output.get("content"))
                .and_then(Value::as_str),
            Some("T3 Code page")
        );
    }

    #[test]
    fn a_command_detail_sanitizes_and_caps_the_command() {
        let long = "x".repeat(400);
        let command = format!("\u{1b}[31mecho\u{1b}[0m {long}");
        let detail = acp_tool_command(&json!({ "rawInput": { "command": command } }))
            .expect("a command detail");
        assert!(!detail.contains('\u{1b}'), "{detail}");
        assert!(detail.starts_with("echo "), "{detail}");
        assert_eq!(detail.chars().count(), ACP_TOOL_COMMAND_MAX_CHARS + 1);
        assert!(detail.ends_with('…'), "{detail}");
    }

    #[test]
    fn a_command_detail_drops_a_leading_cd_and_assignments() {
        let detail = acp_tool_command(&json!({
            "rawInput": { "command": "cd /repo && FOO=1 cargo test -q" }
        }))
        .expect("a command detail");
        assert_eq!(detail, "cargo test -q");
    }

    #[test]
    fn a_generic_tool_row_keeps_its_full_command_for_the_expanded_view() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity);
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "generic-1",
                "title": "Run",
                "rawInput": { "command": "cd /repo && FOO=1 cargo test --all" }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolStarted {
                    id: Some(id),
                    tool,
                    detail: Some(detail),
                } if id == "generic-1" && tool == "Run" && detail == "cargo test --all"
            )),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolInput { id: Some(id), input } if id == "generic-1"
                    && input.contains("cd /repo && FOO=1 cargo test --all")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn a_multiline_command_detail_keeps_its_first_line() {
        let detail = acp_tool_command(&json!({
            "rawInput": { "command": "cargo test\nprintf done" }
        }))
        .expect("a command detail");
        assert_eq!(detail, "cargo test");
    }

    #[test]
    fn a_pending_command_already_named_in_the_title_keeps_the_fallback() {
        let detail = acp_tool_detail(
            &json!({ "rawInput": { "command": "false" } }),
            "Run false",
            "call-1",
        );
        assert_eq!(detail, "call-1");
    }

    #[test]
    fn a_running_command_shows_output_and_reads_content_when_only_an_exit_code_remains() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Antigravity);
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "content-shell",
                "title": "Run false",
                "kind": "execute",
                "status": "running",
                "rawInput": { "command": "false" },
                "rawOutput": { "stdout": "working..." }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolStarted {
                    id: Some(id),
                    tool,
                    detail: Some(detail),
                } if id == "content-shell" && tool == "Run false" && detail == "working..."
            )),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolInput { id: Some(id), input } if id == "content-shell" && input.contains("false")
            )),
            "{events:?}"
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "content-shell",
                "title": "Run false",
                "kind": "execute",
                "status": "failed",
                "rawInput": { "command": "false" },
                "rawOutput": { "exit_code": 1 },
                "content": [
                    { "type": "content", "content": { "type": "text", "text": "boom: permission denied" } }
                ]
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolCompleted {
                    tool,
                    detail: Some(detail),
                    exit_code: Some(1),
                    ..
                } if tool == "Run false" && detail == "boom: permission denied"
            )),
            "{events:?}"
        );
    }

    #[test]
    fn a_search_names_its_output_and_a_fetch_keeps_the_agent_title() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "search-1",
                "title": "Search for marker",
                "kind": "search",
                "status": "completed",
                "rawOutput": { "content": "found SYNC_MARKER" }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "fetch-1",
                "title": "Fetch: https://t3.codes",
                "kind": "fetch",
                "status": "completed",
                "rawOutput": { "content": "T3 Code page" }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolCompleted {
                    tool,
                    detail: Some(detail),
                    ..
                } if tool == "Search for marker" && detail == "found SYNC_MARKER"
            )),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::ToolCompleted {
                    tool,
                    detail: Some(detail),
                    ..
                } if tool == "Fetch: https://t3.codes" && detail == "T3 Code page"
            )),
            "{events:?}"
        );
    }

    #[test]
    fn tool_call_content_becomes_output() {
        let update = json!({
            "content": [
                {"type": "content", "content": {"type": "text", "text": "one"}},
                {"type": "text", "text": "two"},
                {"type": "diff", "path": "x"}
            ],
            "rawOutput": {"ignored": true}
        });
        assert_eq!(acp_tool_call_output(&update).as_deref(), Some("one\ntwo"));
        assert_eq!(
            acp_tool_call_output(&json!({"rawOutput": "raw text"})).as_deref(),
            Some("raw text")
        );
        assert_eq!(
            acp_tool_call_output(&json!({"rawOutput": {"a": 1}})).as_deref(),
            Some("{\"a\":1}")
        );
        assert_eq!(acp_tool_call_output(&json!({"content": []})), None);
        assert_eq!(acp_tool_call_output(&json!({})), None);
    }

    #[test]
    fn a_created_file_diff_becomes_a_reviewable_patch() {
        let content = json!([
            {"type": "diff", "path": "/repo/new.txt", "newText": "hello\nworld\n"},
            {"type": "diff", "path": "/repo/edited.txt", "oldText": "old\n", "newText": "new\n"},
            {"type": "diff", "path": "/repo/empty.txt", "oldText": null, "newText": ""}
        ]);
        let patch = acp_tool_call_diff(&content).expect("a created file is a diff");
        assert!(
            patch.contains("diff --git a//repo/new.txt b//repo/new.txt"),
            "{patch}"
        );
        assert!(patch.contains("new file mode 100644"), "{patch}");
        assert!(patch.contains("+++ /repo/new.txt"), "{patch}");
        assert!(
            patch.contains("@@ -0,0 +1,2 @@\n+hello\n+world\n"),
            "{patch}"
        );
        assert!(patch.contains("+++ /repo/empty.txt"), "{patch}");
        assert!(!patch.contains("@@ -0,0 +1,0 @@"), "{patch}");
        assert!(!patch.contains("edited.txt"), "{patch}");
    }

    #[test]
    fn a_ready_git_patch_is_kept_as_is() {
        let text = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-a\n+b\n";
        let patch = acp_tool_call_diff(&json!([
            {"type": "diff", "changes": [], "patch": {"format": "git_patch", "text": text}}
        ]))
        .expect("a git patch is a diff");
        assert_eq!(patch, text);
    }

    #[test]
    fn a_tool_call_without_a_diff_has_no_patch() {
        assert_eq!(acp_tool_call_diff(&json!([{"type": "content"}])), None);
        assert_eq!(acp_tool_call_diff(&json!(null)), None);
    }

    #[test]
    fn a_new_acp_message_replaces_the_final_text() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut reply = AcpReply::default();
        let provider = crate::types::ProviderKey::from(crate::types::ProviderId::Grok);

        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "pre-tool " }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m1",
                "content": { "text": "reply" }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(reply.final_text, "pre-tool reply");
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m2",
                "content": { "text": "final answer" }
            }),
            &provider,
            &sender,
            &mut reply,
            None,
            "",
        );
        assert_eq!(
            reply.final_text, "final answer",
            "a new message id starts a new final block"
        );
        let deltas: Vec<String> = receiver
            .try_iter()
            .filter_map(|event| match event {
                TurnEvent::TextDelta { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, vec!["pre-tool ", "reply", "final answer"]);
    }

    #[test]
    fn a_background_terminal_exit_drops_its_row_before_the_next_roster() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut terminals = HashMap::new();
        let mut exited = std::collections::HashSet::new();
        let mut tasks = Vec::new();

        update_acp_background(
            &json!({
                "sessionUpdate": "state_update",
                "state": "running",
                "background": [{ "type": "terminal", "terminalId": "term-1" }]
            }),
            &mut terminals,
            &mut exited,
            &mut tasks,
            &|event| {
                let _ = sender.send(event);
            },
        );
        assert_eq!(tasks.len(), 1, "the roster starts with term-1");

        update_acp_background(
            &json!({
                "sessionUpdate": "terminal_update",
                "terminalId": "term-1",
                "command": "sleep 60",
                "exitStatus": { "code": 0 }
            }),
            &mut terminals,
            &mut exited,
            &mut tasks,
            &|event| {
                let _ = sender.send(event);
            },
        );
        assert!(tasks.is_empty(), "the exited terminal is dropped at once");
        let events: Vec<TurnEvent> = receiver.try_iter().collect();
        assert!(
            matches!(events.last(), Some(TurnEvent::BackgroundTasks { tasks }) if tasks.is_empty()),
            "{events:?}"
        );

        update_acp_background(
            &json!({
                "sessionUpdate": "state_update",
                "state": "running",
                "background": []
            }),
            &mut terminals,
            &mut exited,
            &mut tasks,
            &|event| {
                let _ = sender.send(event);
            },
        );
        assert!(tasks.is_empty(), "a later empty roster cannot resurrect it");
    }

    #[tokio::test]
    async fn an_exited_runtime_cancels_pending_interactions() {
        let (approval_sender, approval_receiver) =
            tokio::sync::oneshot::channel::<ApprovalDecision>();
        let (question_sender, question_receiver) =
            tokio::sync::oneshot::channel::<Vec<QuestionAnswer>>();
        let (approval_exit, approval_exit_rx) = tokio::sync::watch::channel(false);
        let (_question_exit, question_exit_rx) = tokio::sync::watch::channel(true);
        drop(approval_sender);
        approval_exit.send_replace(true);
        assert_eq!(
            approval_decision_or_cancel(approval_receiver, approval_exit_rx).await,
            None
        );
        drop(question_sender);
        assert!(
            question_answers_or_cancel(question_receiver, question_exit_rx)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_live_runtime_keeps_a_pending_interaction_until_it_is_answered() {
        let (approval_sender, approval_receiver) =
            tokio::sync::oneshot::channel::<ApprovalDecision>();
        let (approval_exit, approval_exit_rx) = tokio::sync::watch::channel(false);
        let (question_sender, question_receiver) =
            tokio::sync::oneshot::channel::<Vec<QuestionAnswer>>();
        let (question_exit, question_exit_rx) = tokio::sync::watch::channel(false);
        approval_sender.send(ApprovalDecision::Accept).unwrap();
        question_sender
            .send(vec![QuestionAnswer {
                id: "pick".into(),
                answers: vec!["One".into()],
            }])
            .unwrap();
        assert_eq!(
            approval_decision_or_cancel(approval_receiver, approval_exit_rx).await,
            Some(ApprovalDecision::Accept)
        );
        assert_eq!(
            question_answers_or_cancel(question_receiver, question_exit_rx).await,
            vec![QuestionAnswer {
                id: "pick".into(),
                answers: vec!["One".into()],
            }]
        );
        drop((approval_exit, question_exit));
    }

    #[tokio::test]
    async fn client_file_reads_resolve_relative_paths_and_line_limits() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("..notes.txt"), "one\ntwo\nthree\nfour").unwrap();
        assert_eq!(
            read_acp_client_text_file(root.path(), "..notes.txt", Some(2), Some(2))
                .await
                .unwrap(),
            "two\nthree"
        );
        assert_eq!(
            read_acp_client_text_file(root.path(), "..notes.txt", None, None)
                .await
                .unwrap(),
            "one\ntwo\nthree\nfour"
        );
        assert_eq!(
            read_acp_client_text_file(root.path(), "..notes.txt", None, Some(1))
                .await
                .unwrap(),
            "one"
        );
    }

    #[tokio::test]
    async fn client_file_reads_reject_paths_outside_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "secret").unwrap();
        let error = read_acp_client_text_file(root.path(), secret.to_str().unwrap(), None, None)
            .await
            .unwrap_err();
        assert_eq!(error.0, -32602);
        assert!(
            error.1.contains("outside the session workspace"),
            "{error:?}"
        );
        let missing = read_acp_client_text_file(root.path(), "missing.txt", None, None)
            .await
            .unwrap_err();
        assert_eq!(missing.0, -32002);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn client_file_reads_resolve_symlinks_before_containment() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "secret").unwrap();
        std::os::unix::fs::symlink(&secret, root.path().join("link.txt")).unwrap();
        let error = read_acp_client_text_file(root.path(), "link.txt", None, None)
            .await
            .unwrap_err();
        assert_eq!(error.0, -32602);
        assert!(
            error.1.contains("outside the session workspace"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn client_file_reads_reject_binary_and_non_utf8_files() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("nul.txt"), b"a\0b").unwrap();
        let nul = read_acp_client_text_file(root.path(), "nul.txt", None, None)
            .await
            .unwrap_err();
        assert!(nul.1.contains("binary data"), "{nul:?}");
        std::fs::write(root.path().join("bytes.txt"), [0xff, 0xfe]).unwrap();
        let bytes = read_acp_client_text_file(root.path(), "bytes.txt", None, None)
            .await
            .unwrap_err();
        assert!(bytes.1.contains("UTF-8"), "{bytes:?}");
    }

    #[tokio::test]
    async fn client_file_reads_reject_files_over_the_size_limit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("large.txt");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(ACP_CLIENT_FILE_MAX_BYTES + 1)
            .unwrap();
        let error = read_acp_client_text_file(root.path(), "large.txt", None, None)
            .await
            .unwrap_err();
        assert!(error.1.contains("under 8 MiB"), "{error:?}");
    }

    #[test]
    fn acp_usage_limit_errors_name_a_reset() {
        let now = 1_800_000_000;
        assert_eq!(
            acp_usage_limit_reset(
                "request failed (code 429): quota exceeded; retry after 30",
                now
            ),
            Some(now + 30)
        );
        assert_eq!(
            acp_usage_limit_reset("rate limit exceeded; resets in 5m", now),
            Some(now + 300)
        );
        assert_eq!(
            acp_usage_limit_reset("RESOURCE_EXHAUSTED retry-after-ms=1500", now),
            Some(now + 2)
        );
        assert_eq!(
            acp_usage_limit_reset("usage limit reached; try again in 2h", now),
            Some(now + 7200)
        );
        let at = chrono::DateTime::parse_from_rfc3339("2027-01-20T00:00:00Z")
            .unwrap()
            .timestamp();
        assert_eq!(
            acp_usage_limit_reset("quota exceeded; resets at 2027-01-20T00:00:00Z", now),
            Some(at)
        );
        assert_eq!(
            acp_usage_limit_reset("rate limit exceeded; resets in 1h 30m", now),
            Some(now + 5_400)
        );
        assert_eq!(
            acp_usage_limit_reset("429 please retry in 3 hours, and 5 minutes", now),
            Some(now + 11_100)
        );
        assert_eq!(
            acp_usage_limit_reset("usage limit reached; try again in 30m0s", now),
            Some(now + 1_800)
        );
        assert_eq!(acp_usage_limit_reset("network error", now), None);
        assert_eq!(
            acp_usage_limit_reset("429 too many requests", now),
            None,
            "a limit without a reset cannot schedule a retry"
        );
        assert_eq!(
            acp_usage_limit_reset("insufficient_quota; quota exceeded; retry after 30", now),
            None,
            "a billing refusal never resets on a timer"
        );
        assert_eq!(
            acp_usage_limit_reset("rate limit exceeded; resets in 60d", now),
            None,
            "a reset beyond the horizon does not schedule a wake"
        );
        assert_eq!(
            acp_usage_limit_reset("429 retry after 999999999999999999999 seconds", now),
            None,
            "an oversized wait must not overflow"
        );
        assert_eq!(
            acp_usage_limit_reset("429 retry after 1 month", now),
            None,
            "an unknown unit is not bare seconds"
        );
        let fractional = chrono::DateTime::parse_from_rfc3339("2027-01-20T00:00:00.123Z")
            .unwrap()
            .timestamp();
        assert_eq!(
            acp_usage_limit_reset("quota exceeded; resets at 2027-01-20T00:00:00.123Z", now),
            Some(fractional),
            "fractional seconds keep their timezone"
        );
    }

    #[test]
    fn antigravity_retry_log_lines_classify_limits_overloads_and_connections() {
        let rate = antigravity_retry_log_line(
            "I1229 22:00:00.123456 123 machine_generate.go:456] Run: attempt 2 failed (HTTP 429 Too Many Requests), retrying in 3s",
        )
        .expect("rate limit line");
        assert_eq!(rate.0, RetryKind::RateLimited);
        assert_eq!(
            rate.1,
            "attempt 2, next try in 3s: HTTP 429 Too Many Requests"
        );

        let overload = antigravity_retry_log_line(
            "E0101 00:00:01.250000 122 machine_generate.go:599] Run: attempt 1 failed (transport error (HTTP 503): No capacity), retrying in 1m2.5s",
        )
        .expect("overload line");
        assert_eq!(overload.0, RetryKind::ServerError);
        assert_eq!(
            overload.1,
            "attempt 1, next try in 1m 2.5s: transport error (HTTP 503): No capacity"
        );

        let connection = antigravity_retry_log_line(
            "W1231 23:59:59.500000 122 machine_generate.go:599] Run: attempt 4 failed (stream reading error: unexpected EOF), retrying in 4s",
        )
        .expect("connection line");
        assert_eq!(connection.0, RetryKind::ConnectionError);

        let temporary = antigravity_retry_log_line(
            "I0101 00:00:02.000000 122 machine_generate.go:600] Run: attempt 1 failed (unexpected failure), retrying in 250ms",
        )
        .expect("temporary line");
        assert_eq!(temporary.0, RetryKind::Temporary);
        assert_eq!(
            temporary.1,
            "attempt 1, next try in 250ms: unexpected failure"
        );

        assert!(antigravity_retry_log_line(
            "I1229 22:00:00.123456 123 machine_generate.go:456] Run: completed"
        )
        .is_none());
        assert!(antigravity_retry_log_line("not a log line").is_none());
        assert!(antigravity_retry_log_line(
            "I1229 22:00:00.123456 123 machine_generate.go:456] Run: attempt 0 failed (HTTP 503), retrying in 1s"
        )
        .is_none());
    }

    #[test]
    fn antigravity_retry_log_reads_only_new_lines_and_survives_a_rewrite() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("acp-server-baton.log");
        std::fs::write(&path, "I1229 21:00:00.000000 1 startup.go:1] started\n").unwrap();
        let mut watch = AntigravityRetryLog::new(path.clone());
        assert!(watch.poll().is_empty());

        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"I1229 22:00:00.123456 123 machine_generate.go:456] Run: attempt 1 failed (HTTP 503 Service Unavailable), retrying in 2s")
            .unwrap();
        assert!(
            watch.poll().is_empty(),
            "a partial line waits for its newline"
        );
        file.write_all(b"\n").unwrap();
        let retries = watch.poll();
        assert_eq!(retries.len(), 1);
        assert_eq!(retries[0].0, RetryKind::ServerError);
        assert!(watch.poll().is_empty());

        std::fs::write(
            &path,
            "I1229 22:00:05.123456 124 machine_generate.go:457] Run: attempt 2 failed (HTTP 429 Too Many Requests), retrying in 8s\n",
        )
        .unwrap();
        let rewritten = watch.poll();
        assert_eq!(rewritten.len(), 1);
        assert_eq!(rewritten[0].0, RetryKind::RateLimited);
        assert_eq!(
            rewritten[0].1,
            "attempt 2, next try in 8s: HTTP 429 Too Many Requests"
        );
    }

    #[test]
    fn a_whole_reply_limit_notice_fails_only_when_short_and_resetting() {
        assert_eq!(
            acp_reply_limit_notice("429 rate limit exceeded; retry after 2"),
            Some("429 rate limit exceeded; retry after 2")
        );
        assert_eq!(acp_reply_limit_notice("429 rate limit exceeded"), None);
        assert_eq!(
            acp_reply_limit_notice("429 rate limit exceeded; retry after 2\nsecond line"),
            None
        );
        assert_eq!(
            acp_reply_limit_notice("A 429 is one status. Retry after 2 if it names one."),
            None
        );
        assert_eq!(
            acp_reply_limit_notice(
                "Rate limits return HTTP 429; retry after 2 seconds when instructed."
            ),
            None,
            "an explanatory answer is not a failure notice"
        );
        assert_eq!(
            acp_reply_limit_notice(&format!(
                "429 quota exceeded; retry after 2 {}",
                "x".repeat(2_048)
            )),
            None
        );
    }

    #[test]
    fn antigravity_failure_notices_are_matched_only_as_a_whole_message() {
        for notice in [
            "\n\u{26a0} NOT_FOUND (code 404): Requested entity was not found.\n",
            "\n\u{26a0} There was a network issue connecting to the server, please try again.\n",
            "\u{26a0} INVALID_ARGUMENT (code 400): * GenerateContentRequest.tools[0].function_declarations[0].parameters: invalid schema",
            "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
            "\u{26a0} agent executor error: timeout",
            "\u{26a0} request failed (code 429): quota",
            "\u{26a0} request failed with status 503: unavailable",
            "\u{26a0} request failed with empty body (code 500)",
            "Agent connection was lost and could not be re-established: Failed to rebuild agent: missing plan",
        ] {
            assert!(antigravity_failure_notice(notice).is_some(), "{notice:?}");
        }
        for reply in [
            "hello acp",
            "The log contained \u{26a0} NOT_FOUND (code 404): Requested entity was not found.",
            "\u{26a0} NOT_FOUND (code 404): Requested entity was not found.\n\nThis happens when the model handle expires.",
            "```\n\u{26a0} NOT_FOUND (code 404): Requested entity was not found.\n```",
            "> \u{26a0} INVALID_ARGUMENT (code 400): bad request",
            "\u{26a0} not a provider failure",
            "\u{26a0} NOT_FOUND (code 200): wrong range",
            "\u{26a0} request failed with status 5: not an HTTP status",
            "\u{26a0} request failed (code 5): not an HTTP status",
            "\u{26a0} NOT_FOUND (code 404): first line\n \nsecond paragraph",
            "The agent wrote: Agent connection was lost and could not be re-established: Failed to rebuild agent: missing",
        ] {
            assert!(antigravity_failure_notice(reply).is_none(), "{reply:?}");
        }
    }

    #[test]
    fn model_options_keeps_every_advertised_model() {
        let models: Vec<Value> = (0..300)
            .map(|index| serde_json::json!({"value": format!("model-{index}")}))
            .collect();
        let setup = serde_json::json!({
            "configOptions": [{
                "id": "model",
                "type": "select",
                "options": models,
            }]
        });
        let listed = model_options(&setup);
        assert_eq!(listed.len(), 300);
        assert_eq!(listed.first().map(String::as_str), Some("model-0"));
        assert_eq!(listed.last().map(String::as_str), Some("model-299"));
    }

    #[test]
    fn antigravity_model_families_strip_thinking_suffixes() {
        assert_eq!(
            antigravity_model_family("gemini-3.8-flash-high"),
            "gemini-3.8-flash"
        );
        assert_eq!(
            antigravity_model_family("gemini-4-hydrogen-xhigh"),
            "gemini-4-hydrogen"
        );
        assert_eq!(
            antigravity_model_family("gemini-3.7-flash"),
            "gemini-3.7-flash"
        );
        assert_eq!(
            antigravity_model_family("gemini-4-neon-high"),
            "gemini-4-neon"
        );
    }

    #[test]
    fn antigravity_model_levels_come_from_the_variant_suffix() {
        assert_eq!(antigravity_model_level("gemini-4-neon-high"), Some("high"));
        assert_eq!(
            antigravity_model_level("gemini-4-hydrogen-xhigh"),
            Some("xhigh")
        );
        assert_eq!(antigravity_model_level("gemini-3.7-flash-low"), Some("low"));
        assert_eq!(antigravity_model_level("gemini-3.7-flash"), None);
    }

    #[test]
    fn antigravity_effort_options_come_from_the_thought_level_category() {
        let setup = json!({
            "configOptions": [
                { "id": "model", "category": "model", "type": "select", "options": [] },
                {
                    "id": "thinking_level",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "high",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "high", "name": "High" },
                        { "value": "xhigh", "name": "XHigh" }
                    ]
                },
                { "id": "mode", "category": "mode", "type": "select", "options": [] }
            ]
        });
        assert_eq!(
            effort_option(&setup),
            Some(EffortOption {
                id: "thinking_level".to_string(),
                opening: Some("high".to_string()),
                applied: None,
                values: vec!["low".to_string(), "high".to_string(), "xhigh".to_string()],
            })
        );
        // A thought_level entry without an id is not usable; a later select
        // that names its id is.
        let fallback = json!({
            "configOptions": [
                { "category": "thought_level", "type": "select", "options": [] },
                {
                    "id": "effort",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "medium",
                    "options": [{ "value": "medium" }]
                }
            ]
        });
        assert_eq!(
            effort_option(&fallback).map(|option| option.id),
            Some("effort".to_string())
        );
        // A non-select or a category without a select is not an effort menu.
        let wrong_type = json!({
            "configOptions": [
                { "id": "thinking_level", "category": "thought_level", "type": "text" }
            ]
        });
        assert_eq!(effort_option(&wrong_type), None);
        assert_eq!(effort_option(&json!({ "configOptions": [] })), None);
        assert_eq!(effort_option(&json!({})), None);
    }

    async fn fake_antigravity_level_agent(
        read: tokio::io::DuplexStream,
        mut write: tokio::io::DuplexStream,
        frames: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
        current_level: std::sync::Arc<std::sync::Mutex<Option<String>>>,
        advertise_level: bool,
        refuse_level: bool,
    ) {
        use tokio::io::{AsyncBufReadExt, BufReader};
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
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "protocolVersion": 2 }
                        }),
                    )
                    .await;
                }
                "authenticate" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/new" => {
                    let mut config_options = vec![json!({
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "gemini-4-neon",
                        "options": [
                            { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
                        ]
                    })];
                    if advertise_level {
                        config_options.push(json!({
                            "id": "thinking_level",
                            "name": "Thinking Level",
                            "category": "thought_level",
                            "type": "select",
                            "currentValue": "high",
                            "options": [
                                { "value": "low", "name": "Low" },
                                { "value": "high", "name": "High" },
                                { "value": "xhigh", "name": "XHigh" }
                            ]
                        }));
                    }
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "sessionId": "level-session",
                                "configOptions": config_options
                            }
                        }),
                    )
                    .await;
                }
                "session/set_model" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/set_config_option" => {
                    let params = frame.get("params").cloned().unwrap_or(Value::Null);
                    let is_level = params.get("configId") == Some(&json!("thinking_level"));
                    frames.lock().unwrap().push(params);
                    if is_level && refuse_level {
                        send_fake(
                            &mut write,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32602, "message": "unsupported level" }
                            }),
                        )
                        .await;
                    } else {
                        if is_level {
                            let value = frame
                                .get("params")
                                .and_then(|params| params.get("value"))
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            *current_level.lock().unwrap() = value;
                        }
                        send_fake(
                            &mut write,
                            json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                        )
                        .await;
                    }
                }
                "session/resume" | "session/load" => {
                    let level = current_level
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| "high".to_string());
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "sessionId": "level-session",
                                "configOptions": [
                                    {
                                        "id": "model",
                                        "name": "Model",
                                        "category": "model",
                                        "type": "select",
                                        "currentValue": "gemini-4-neon",
                                        "options": [
                                            { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
                                        ]
                                    },
                                    {
                                        "id": "thinking_level",
                                        "name": "Thinking Level",
                                        "category": "thought_level",
                                        "type": "select",
                                        "currentValue": level,
                                        "options": [
                                            { "value": "low", "name": "Low" },
                                            { "value": "high", "name": "High" },
                                            { "value": "xhigh", "name": "XHigh" }
                                        ]
                                    }
                                ]
                            }
                        }),
                    )
                    .await;
                }
                "session/set_mode" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/prompt" => {
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "level-session",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "LEVEL_DONE" }
                                }
                            }
                        }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "level-session",
                                "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                            }
                        }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                }
                _ => {}
            }
        }
    }

    async fn run_level_turn(
        model: &str,
        advertise_level: bool,
        refuse_level: bool,
    ) -> (Vec<Value>, Vec<String>, Vec<String>) {
        use std::sync::Arc;

        let frames: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let frames_for = frames.clone();
        let current_level: Arc<std::sync::Mutex<Option<String>>> =
            Arc::new(std::sync::Mutex::new(None));
        let level_for = current_level.clone();
        let model = model.to_string();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_antigravity_level_agent(
                server_read,
                server_write,
                frames_for.clone(),
                level_for.clone(),
                advertise_level,
                refuse_level,
            ));
            Ok(halves)
        });
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("gemini");
        std::fs::create_dir_all(&profile).unwrap();
        let mut adapter = AcpAdapter::new_antigravity(spawner, PathBuf::from("agy"), profile);
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        tokio::time::timeout(
            Duration::from_secs(10),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model,
                    effort: None,
                    prompt: "hi".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            ),
        )
        .await
        .expect("level turn timed out")
        .expect("level turn failed");
        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        let notices = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let replies = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::AssistantText { text } | TurnEvent::TextDelta { text } => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect();
        let frames = frames.lock().unwrap().clone();
        adapter.dispose().await.unwrap();
        (frames, notices, replies)
    }

    async fn run_effort_turn(
        provider: &str,
        effort: Option<&str>,
        advertise_level: bool,
    ) -> (Vec<Value>, Vec<String>, Vec<String>) {
        use std::sync::Arc;

        let frames: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let frames_for = frames.clone();
        let current_level: Arc<std::sync::Mutex<Option<String>>> =
            Arc::new(std::sync::Mutex::new(None));
        let level_for = current_level.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_antigravity_level_agent(
                server_read,
                server_write,
                frames_for.clone(),
                level_for.clone(),
                advertise_level,
                false,
            ));
            Ok(halves)
        });
        let key = crate::types::ProviderKey::parse(provider).unwrap();
        let mut adapter = match key.builtin() {
            Some(provider) => AcpAdapter::new(provider, spawner),
            None => AcpAdapter::configured(key, spawner),
        };
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let started = tokio::time::timeout(
            Duration::from_secs(10),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "fake-model".into(),
                    effort: effort.map(str::to_string),
                    prompt: "hi".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            ),
        )
        .await;
        if started.is_err() {
            panic!(
                "{provider} effort turn timed out; frames: {:?}",
                frames.lock().unwrap()
            );
        }
        started
            .unwrap()
            .unwrap_or_else(|error| panic!("{provider} effort turn failed: {error}"));
        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        let notices = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let replies = events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::AssistantText { text } | TurnEvent::TextDelta { text } => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect();
        let frames = frames.lock().unwrap().clone();
        adapter.dispose().await.unwrap();
        (frames, notices, replies)
    }

    fn level_frames(frames: &[Value]) -> Vec<&Value> {
        frames
            .iter()
            .filter(|params| {
                matches!(
                    params.get("configId").and_then(Value::as_str),
                    Some("model") | Some("thinking_level")
                )
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_antigravity_leveled_model_applies_the_family_then_the_level() {
        let (frames, notices, replies) = run_level_turn("gemini-4-neon-xhigh", true, false).await;
        let selected = level_frames(&frames);
        assert_eq!(selected.len(), 2, "{frames:?}");
        assert_eq!(selected[0].get("configId"), Some(&json!("model")));
        assert_eq!(selected[0].get("value"), Some(&json!("gemini-4-neon")));
        assert_eq!(selected[1].get("configId"), Some(&json!("thinking_level")));
        assert_eq!(selected[1].get("value"), Some(&json!("xhigh")));
        for params in selected {
            assert_eq!(params.get("sessionId"), Some(&json!("level-session")));
        }
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(replies.concat(), "LEVEL_DONE");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_plain_antigravity_family_leaves_the_opening_level_in_place() {
        let (frames, notices, replies) = run_level_turn("gemini-4-neon", true, false).await;
        let selected = level_frames(&frames);
        assert_eq!(selected.len(), 1, "{frames:?}");
        assert_eq!(selected[0].get("configId"), Some(&json!("model")));
        assert_eq!(selected[0].get("value"), Some(&json!("gemini-4-neon")));
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(replies.concat(), "LEVEL_DONE");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_agent_receives_the_picked_thinking_level() {
        let (frames, notices, replies) = run_effort_turn("my-agent", Some("xhigh"), true).await;
        let selected = level_frames(&frames);
        assert_eq!(selected.len(), 1, "{frames:?}");
        assert_eq!(selected[0].get("configId"), Some(&json!("thinking_level")));
        assert_eq!(selected[0].get("value"), Some(&json!("xhigh")));
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(replies.concat(), "LEVEL_DONE");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cursor_and_grok_receive_the_picked_thinking_level() {
        for provider in ["cursor", "grok"] {
            let (frames, notices, replies) = run_effort_turn(provider, Some("high"), true).await;
            let selected = level_frames(&frames);
            assert_eq!(selected.len(), 1, "{provider}: {frames:?}");
            assert_eq!(selected[0].get("configId"), Some(&json!("thinking_level")));
            assert_eq!(selected[0].get("value"), Some(&json!("high")));
            assert!(notices.is_empty(), "{provider}: {notices:?}");
            assert_eq!(replies.concat(), "LEVEL_DONE", "{provider}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_agent_without_a_level_reports_a_notice() {
        let (frames, notices, replies) = run_effort_turn("my-agent", Some("high"), false).await;
        assert!(level_frames(&frames).is_empty(), "{frames:?}");
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("did not advertise a thinking level")),
            "{notices:?}"
        );
        assert_eq!(replies.concat(), "LEVEL_DONE");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_agent_refuses_a_level_it_does_not_advertise() {
        let (frames, notices, replies) = run_effort_turn("my-agent", Some("ultra"), true).await;
        assert!(level_frames(&frames).is_empty(), "{frames:?}");
        assert!(
            notices.iter().any(|notice| notice
                .contains("advertises thinking levels low, high, xhigh; ultra is not one of them")),
            "{notices:?}"
        );
        assert_eq!(replies.concat(), "LEVEL_DONE");
    }

    async fn fake_kept_model_agent(
        read: tokio::io::DuplexStream,
        mut write: tokio::io::DuplexStream,
        frames: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
        keep: bool,
    ) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let model_option = |current: &str| {
            json!({
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": current,
                "options": [
                    { "value": "agent", "name": "Current" },
                    { "value": "beta", "name": "Beta" }
                ]
            })
        };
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
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "protocolVersion": 2 }
                        }),
                    )
                    .await;
                }
                "authenticate" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/new" => {
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "sessionId": "kept-session",
                                "configOptions": [model_option("agent")]
                            }
                        }),
                    )
                    .await;
                }
                "session/set_config_option" => {
                    let params = frame.get("params").cloned().unwrap_or(Value::Null);
                    frames.lock().unwrap().push(params);
                    let applied = !keep;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "configOptions": [model_option(if applied { "beta" } else { "agent" })]
                            }
                        }),
                    )
                    .await;
                }
                "session/set_model" => {
                    let params = frame.get("params").cloned().unwrap_or(Value::Null);
                    frames.lock().unwrap().push(params);
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/set_mode" => {
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    )
                    .await;
                }
                "session/prompt" => {
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "kept-session",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "KEPT_DONE" }
                                }
                            }
                        }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "kept-session",
                                "update": { "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }
                            }
                        }),
                    )
                    .await;
                    send_fake(
                        &mut write,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    )
                    .await;
                }
                _ => {}
            }
        }
    }

    async fn run_kept_model_turn(keep: bool) -> (Vec<Value>, Vec<TurnEvent>) {
        use std::sync::Arc;

        let frames: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let frames_for = frames.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_kept_model_agent(
                server_read,
                server_write,
                frames_for.clone(),
                keep,
            ));
            Ok(halves)
        });
        let key = crate::types::ProviderKey::parse("my-agent").unwrap();
        let mut adapter = AcpAdapter::configured(key, spawner);
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        tokio::time::timeout(
            Duration::from_secs(10),
            adapter.start_turn(
                crate::adapters::TurnStartInput {
                    turn: 1,
                    thread_id: "thread".into(),
                    cwd: "/work".into(),
                    model: "beta".into(),
                    effort: None,
                    prompt: "hi".into(),
                    permission_mode: PermissionMode::Default,
                    auth_env: vec![],
                    prompt_suggestions: false,
                },
                None,
                event_sender,
            ),
        )
        .await
        .expect("kept-model turn timed out")
        .expect("kept-model turn failed");
        let events: Vec<TurnEvent> = event_receiver.try_iter().collect();
        let frames = frames.lock().unwrap().clone();
        adapter.dispose().await.unwrap();
        (frames, events)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_model_the_agent_keeps_is_reported_instead_of_replayed() {
        let (frames, events) = run_kept_model_turn(true).await;
        let selected: Vec<&Value> = frames
            .iter()
            .filter(|frame| frame.get("configId") == Some(&json!("model")))
            .collect();
        assert_eq!(selected.len(), 1, "{frames:?}");
        assert_eq!(selected[0].get("value"), Some(&json!("beta")));
        assert!(
            !frames.iter().any(|frame| frame.get("modelId").is_some()),
            "an advertised model uses the config option, not set_model: {frames:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, TurnEvent::ModelKept { model } if model == "agent")),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                TurnEvent::Notice { text }
                    if text.contains("kept the model agent") && text.contains("beta")
            )),
            "{events:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_model_the_agent_applies_is_not_reported_as_kept() {
        let (frames, events) = run_kept_model_turn(false).await;
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame.get("configId") == Some(&json!("model")))
                .count(),
            1,
            "{frames:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TurnEvent::ModelKept { .. })),
            "{events:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_plain_family_after_a_resume_restores_the_opening_level() {
        use std::sync::Arc;

        let frames: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let current_level: Arc<std::sync::Mutex<Option<String>>> =
            Arc::new(std::sync::Mutex::new(None));
        let frames_for = frames.clone();
        let level_for = current_level.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            tokio::spawn(fake_antigravity_level_agent(
                server_read,
                server_write,
                frames_for.clone(),
                level_for.clone(),
                true,
                false,
            ));
            Ok(halves)
        });
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("gemini");
        std::fs::create_dir_all(&profile).unwrap();
        let mut adapter = AcpAdapter::new_antigravity(spawner, PathBuf::from("agy"), profile);
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let input = |model: &str| crate::adapters::TurnStartInput {
            turn: 1,
            thread_id: "thread".into(),
            cwd: "/work".into(),
            model: model.to_string(),
            effort: None,
            prompt: "hi".into(),
            permission_mode: PermissionMode::Default,
            auth_env: vec![],
            prompt_suggestions: false,
        };
        tokio::time::timeout(
            Duration::from_secs(10),
            adapter.start_turn(input("gemini-4-neon-xhigh"), None, event_sender.clone()),
        )
        .await
        .expect("leveled turn timed out")
        .expect("leveled turn failed");
        tokio::time::timeout(
            Duration::from_secs(10),
            adapter.start_turn(
                input("gemini-4-neon"),
                Some(NativeSessionRef {
                    native_session_id: "level-session".into(),
                    rollout_path: None,
                }),
                event_sender,
            ),
        )
        .await
        .expect("resumed turn timed out")
        .expect("resumed turn failed");
        let frames = frames.lock().unwrap().clone();
        let selected = level_frames(&frames);
        assert_eq!(selected.len(), 4, "{frames:?}");
        assert_eq!(selected[2].get("configId"), Some(&json!("model")));
        assert_eq!(selected[2].get("value"), Some(&json!("gemini-4-neon")));
        assert_eq!(selected[3].get("configId"), Some(&json!("thinking_level")));
        assert_eq!(
            selected[3].get("value"),
            Some(&json!("high")),
            "the resume response must not replace the opening level"
        );
        adapter.dispose().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_level_pick_without_an_advertised_option_reports_a_notice() {
        let (frames, notices, _replies) = run_level_turn("gemini-4-neon-xhigh", false, false).await;
        let selected = level_frames(&frames);
        assert_eq!(selected.len(), 1, "{frames:?}");
        assert_eq!(selected[0].get("configId"), Some(&json!("model")));
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("did not advertise a thinking level")),
            "{notices:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_level_reports_a_notice_and_the_turn_continues() {
        let (frames, notices, replies) = run_level_turn("gemini-4-neon-xhigh", true, true).await;
        let selected = level_frames(&frames);
        assert_eq!(selected.len(), 2, "{frames:?}");
        assert_eq!(selected[0].get("configId"), Some(&json!("model")));
        assert_eq!(selected[0].get("value"), Some(&json!("gemini-4-neon")));
        assert_eq!(selected[1].get("configId"), Some(&json!("thinking_level")));
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("refused the xhigh thinking level")),
            "{notices:?}"
        );
        assert_eq!(replies.concat(), "LEVEL_DONE");
    }

    #[test]
    fn permission_choices_keep_the_provider_labels_and_ids() {
        let options = vec![
            json!({ "optionId": "opt-allow", "name": "Allow", "kind": "allow_once" }),
            json!({ "optionId": "opt-always", "name": "Always allow", "kind": "allow_always" }),
            json!({ "optionId": "opt-reject", "name": "Reject", "kind": "reject_once" }),
        ];
        let choices = permission_choices(&options);
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[0].id, "opt-allow");
        assert_eq!(choices[0].label, "Allow");
        assert_eq!(choices[1].kind, "allow_always");
        assert_eq!(choices[2].label, "Reject");
    }

    #[test]
    fn approval_summary_adds_the_command_and_path() {
        let command = json!({
            "title": "Run command",
            "rawInput": { "command": "touch approval.txt" }
        });
        assert_eq!(
            approval_summary(Some(&command)),
            "Run command\ntouch approval.txt"
        );
        let path = json!({
            "title": "Edit file",
            "locations": [{ "path": "src/lib.rs" }]
        });
        assert_eq!(approval_summary(Some(&path)), "Edit file\nsrc/lib.rs");
        let named = json!({
            "title": "touch approval.txt",
            "rawInput": { "command": "touch approval.txt" }
        });
        assert_eq!(approval_summary(Some(&named)), "touch approval.txt");
        assert_eq!(
            approval_summary(Some(&json!({ "title": "Generic" }))),
            "Generic"
        );
    }

    #[test]
    fn an_id_only_permission_card_uses_the_remembered_tool_call() {
        let mut calls = std::collections::HashMap::new();
        remember_tool_call(
            &mut calls,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-1",
                "title": "Run command",
                "rawInput": { "command": "touch approval.txt" }
            }),
        );
        remember_tool_call(
            &mut calls,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-1",
                "status": "in_progress"
            }),
        );
        let request = json!({ "toolCallId": "tc-1" });
        let merged = merged_tool_call(Some(&request), calls.get("tc-1"));
        assert_eq!(
            approval_summary(merged.as_ref()),
            "Run command\ntouch approval.txt"
        );

        let blank = json!({ "toolCallId": "tc-1", "title": "   " });
        let merged = merged_tool_call(Some(&blank), calls.get("tc-1"));
        assert_eq!(
            approval_summary(merged.as_ref()),
            "Run command\ntouch approval.txt",
            "a blank request title falls back to the announced one"
        );

        assert!(merged_tool_call(Some(&json!({})), None).is_none());
        assert_eq!(
            approval_summary(merged_tool_call(None, None).as_ref()),
            "agent requests permission"
        );
    }

    #[test]
    fn antigravity_interactions_become_question_prompts() {
        let params = json!({
            "sessionId": "session-1",
            "toolCall": {
                "toolCallId": "interaction_9960062f",
                "title": "Which database should the service use?"
            },
            "options": [
                { "optionId": "opt-postgres", "name": "Postgres", "kind": "allow_once" },
                { "optionId": "opt-sqlite", "name": "SQLite", "kind": "allow_once" },
                { "optionId": "opt-cancel", "name": "Cancel", "kind": "reject_once" }
            ]
        });
        let questions = antigravity_question_prompts(&params);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].id, "interaction_9960062f");
        assert_eq!(
            questions[0].question,
            "Which database should the service use?"
        );
        assert_eq!(questions[0].options.len(), 3);
        assert_eq!(questions[0].options[1].label, "SQLite");
        assert!(!questions[0].allow_custom);

        let permission = json!({
            "toolCall": { "toolCallId": "tc-1", "title": "bash rm" },
            "options": [{ "optionId": "opt-allow", "name": "Allow" }]
        });
        assert!(antigravity_question_prompts(&permission).is_empty());
    }

    #[test]
    fn antigravity_question_response_maps_a_unique_label_to_its_option_id() {
        let params = json!({
            "options": [
                { "optionId": "opt-postgres", "name": "Postgres" },
                { "optionId": "opt-sqlite", "name": "SQLite" }
            ]
        });
        let questions = vec![QuestionPrompt {
            id: "interaction_1".into(),
            header: "Question".into(),
            question: "Which database?".into(),
            options: Vec::new(),
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "interaction_1".into(),
            answers: vec!["SQLite".into()],
        }];
        let response = antigravity_question_response(&params, &questions, &answers);
        assert_eq!(response["outcome"]["outcome"], "selected");
        assert_eq!(response["outcome"]["optionId"], "opt-sqlite");

        let by_id = vec![QuestionAnswer {
            id: "interaction_1".into(),
            answers: vec!["opt-sqlite".into()],
        }];
        let id_response = antigravity_question_response(&params, &questions, &by_id);
        assert_eq!(id_response["outcome"]["outcome"], "selected");
        assert_eq!(id_response["outcome"]["optionId"], "opt-sqlite");

        let unknown = vec![QuestionAnswer {
            id: "interaction_1".into(),
            answers: vec!["MySQL".into()],
        }];
        assert_eq!(
            antigravity_question_response(&params, &questions, &unknown)["outcome"]["outcome"],
            "cancelled"
        );
    }

    #[test]
    fn antigravity_duplicate_names_get_distinct_labels_and_select_the_right_option() {
        let params = json!({
            "sessionId": "session-1",
            "toolCall": {
                "toolCallId": "interaction_dup",
                "title": "Pick one"
            },
            "options": [
                { "optionId": "opt-one", "name": "Same label" },
                { "optionId": "opt-two", "name": "Same label" },
                { "optionId": "opt-three", "name": "Same label [opt-one]" }
            ]
        });
        let questions = antigravity_question_prompts(&params);
        assert_eq!(
            questions[0]
                .options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Same label [opt-one]",
                "Same label [opt-two]",
                "Same label [opt-one] #2"
            ]
        );

        let answers = vec![QuestionAnswer {
            id: "interaction_dup".into(),
            answers: vec!["Same label [opt-two]".into()],
        }];
        let response = antigravity_question_response(&params, &questions, &answers);
        assert_eq!(response["outcome"]["outcome"], "selected");
        assert_eq!(response["outcome"]["optionId"], "opt-two");

        let bare = vec![QuestionAnswer {
            id: "interaction_dup".into(),
            answers: vec!["Same label".into()],
        }];
        assert_eq!(
            antigravity_question_response(&params, &questions, &bare)["outcome"]["outcome"],
            "cancelled"
        );
    }

    #[test]
    fn antigravity_shared_option_ids_stay_cancelled() {
        let params = json!({
            "options": [
                { "optionId": "duplicate", "name": "First" },
                { "optionId": "duplicate", "name": "Second" }
            ]
        });
        let questions = vec![QuestionPrompt {
            id: "interaction_1".into(),
            header: "Question".into(),
            question: "Pick".into(),
            options: Vec::new(),
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "interaction_1".into(),
            answers: vec!["duplicate".into()],
        }];
        assert_eq!(
            antigravity_question_response(&params, &questions, &answers)["outcome"]["outcome"],
            "cancelled"
        );
    }

    #[test]
    fn antigravity_label_match_wins_over_an_unrelated_option_id() {
        let params = json!({
            "sessionId": "session-1",
            "toolCall": {
                "toolCallId": "interaction_collision",
                "title": "Pick one"
            },
            "options": [
                { "optionId": "opt-one", "name": "Same label" },
                { "optionId": "Same label [opt-one]", "name": "Other" },
                { "optionId": "opt-two", "name": "Same label" }
            ]
        });
        let questions = antigravity_question_prompts(&params);
        assert_eq!(questions[0].options[0].label, "Same label [opt-one]");

        let answers = vec![QuestionAnswer {
            id: "interaction_collision".into(),
            answers: vec!["Same label [opt-one]".into()],
        }];
        let response = antigravity_question_response(&params, &questions, &answers);
        assert_eq!(response["outcome"]["outcome"], "selected");
        assert_eq!(response["outcome"]["optionId"], "opt-one");
    }

    #[test]
    fn antigravity_question_response_resolves_a_stable_option_id() {
        let params = json!({
            "toolCall": { "toolCallId": "interaction_1", "title": "Pick" },
            "options": [
                { "optionId": "A", "name": "Alpha" },
                { "optionId": "B", "name": "Beta" }
            ]
        });
        let questions = antigravity_question_prompts(&params);
        let answers = vec![QuestionAnswer {
            id: "interaction_1".into(),
            answers: vec!["option-1".into()],
        }];
        let response = antigravity_question_response(&params, &questions, &answers);
        assert_eq!(response["outcome"]["optionId"], "B");
    }

    #[test]
    fn antigravity_question_response_refuses_an_ambiguous_label() {
        let params = json!({
            "options": [
                { "optionId": "opt-one", "name": "Same label" },
                { "optionId": "opt-two", "name": "Same label" }
            ]
        });
        let questions = vec![QuestionPrompt {
            id: "interaction_1".into(),
            header: "Question".into(),
            question: "Pick".into(),
            options: Vec::new(),
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "interaction_1".into(),
            answers: vec!["Same label".into()],
        }];
        assert_eq!(
            antigravity_question_response(&params, &questions, &answers)["outcome"]["outcome"],
            "cancelled"
        );
    }

    fn elicitation_params() -> Value {
        json!({
            "mode": "form",
            "message": "2 questions",
            "requestedSchema": {
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "Which approach?",
                        "oneOf": [
                            { "const": "1", "title": "Simple", "description": "fewer parts" },
                            { "const": "2", "title": "Safe" }
                        ]
                    },
                    "q1_other": { "type": "string", "title": "Other" },
                    "q2": {
                        "type": "array",
                        "title": "Pick files",
                        "items": {
                            "anyOf": [
                                { "const": "a", "title": "A" },
                                { "const": "b", "title": "B" }
                            ]
                        }
                    },
                    "q2_other": { "type": "string", "title": "Other" }
                }
            }
        })
    }

    #[test]
    fn antigravity_elicitation_form_maps_titles_to_values() {
        let form = antigravity_elicitation_form(&elicitation_params()).expect("form");
        assert_eq!(form.questions.len(), 2);
        let first = &form.questions[0];
        assert_eq!(first.id, "q1");
        assert_eq!(first.header, "Question 1");
        assert_eq!(first.question, "Which approach?");
        assert_eq!(first.options[0].id, "1");
        assert_eq!(first.options[0].label, "Simple");
        assert_eq!(first.options[0].description, "fewer parts");
        assert_eq!(first.options[1].id, "2");
        assert!(first.allow_custom);
        assert!(!first.multi_select);
        let second = &form.questions[1];
        assert_eq!(second.header, "Question 2");
        assert_eq!(second.question, "Pick files");
        assert!(second.multi_select);
        assert!(second.allow_custom);
    }

    fn capped_elicitation_params(max_items: Value) -> Value {
        json!({
            "mode": "form",
            "message": "Pick one tool",
            "requestedSchema": {
                "properties": {
                    "q1": {
                        "type": "array",
                        "title": "Pick one tool",
                        "maxItems": max_items,
                        "items": {
                            "anyOf": [
                                { "const": "a", "title": "A" },
                                { "const": "b", "title": "B" },
                                { "const": "c", "title": "C" }
                            ]
                        }
                    },
                    "q2": {
                        "type": "string",
                        "title": "Which approach?",
                        "oneOf": [
                            { "const": "1", "title": "Simple" },
                            { "const": "2", "title": "Safe" }
                        ]
                    }
                }
            }
        })
    }

    #[test]
    fn antigravity_elicitation_form_reads_max_items_for_a_multi_choice_field() {
        let capped =
            antigravity_elicitation_form(&capped_elicitation_params(json!(1))).expect("form");
        assert_eq!(capped.questions[0].max_selections, Some(1));
        assert!(capped.questions[0].multi_select);
        assert_eq!(
            capped.questions[1].max_selections, None,
            "a single-select field has no selection cap"
        );

        let wide =
            antigravity_elicitation_form(&capped_elicitation_params(json!(3))).expect("form");
        assert_eq!(
            wide.questions[0].max_selections, None,
            "maxItems equal to the option count is no cap"
        );

        let unlimited = antigravity_elicitation_form(&capped_elicitation_params(Value::Null));
        assert_eq!(unlimited.expect("form").questions[0].max_selections, None);

        assert!(
            antigravity_elicitation_form(&capped_elicitation_params(json!(0))).is_none(),
            "maxItems 0 leaves no answer, so the form is declined"
        );
    }

    #[test]
    fn elicitation_form_response_maps_consts_and_other() {
        let form = antigravity_elicitation_form(&elicitation_params()).expect("form");
        let answers = vec![
            QuestionAnswer {
                id: "q1".into(),
                answers: vec!["2".into()],
            },
            QuestionAnswer {
                id: "q2".into(),
                answers: vec!["a".into(), "b".into(), "custom".into()],
            },
        ];
        let response = elicitation_form_response(&form.shapes, &answers);
        assert_eq!(response["action"], "accept");
        assert_eq!(response["content"]["q1"], "2");
        assert_eq!(response["content"]["q2"], json!(["a", "b"]));
        assert_eq!(response["content"]["q2_other"], "custom");

        let custom_only = vec![QuestionAnswer {
            id: "q1".into(),
            answers: vec!["my own answer".into()],
        }];
        let response = elicitation_form_response(&form.shapes, &custom_only);
        assert_eq!(response["action"], "accept");
        assert_eq!(response["content"]["q1_other"], "my own answer");
        assert!(response["content"].get("q1").is_none());
    }

    #[test]
    fn elicitation_form_response_cancels_without_answers() {
        let form = antigravity_elicitation_form(&elicitation_params()).expect("form");
        assert_eq!(
            elicitation_form_response(&form.shapes, &[])["action"],
            "cancel"
        );
    }

    #[test]
    fn antigravity_elicitation_form_declines_other_shapes() {
        assert!(antigravity_elicitation_form(&json!({ "mode": "url" })).is_none());
        assert!(antigravity_elicitation_form(&json!({
            "mode": "form",
            "requestedSchema": { "properties": {} }
        }))
        .is_none());
        assert!(antigravity_elicitation_form(&json!({
            "mode": "form",
            "requestedSchema": { "properties": { "q1": { "type": "number" } } }
        }))
        .is_none());
        assert!(antigravity_elicitation_form(&json!({
            "mode": "form",
            "requestedSchema": { "properties": { "q1": { "type": "string", "oneOf": [] } } }
        }))
        .is_none());
    }

    #[test]
    fn antigravity_elicitation_form_free_text_fields_are_single_line() {
        let params = json!({
            "mode": "form",
            "message": "2 questions",
            "requestedSchema": { "properties": {
                "q1": { "type": "string", "title": "Task name?" },
                "q2": { "type": "string", "title": "Notes?", "default": "seed" }
            }}
        });
        let form = antigravity_elicitation_form(&params).expect("form");
        assert_eq!(form.questions.len(), 2);
        let name = &form.questions[0];
        assert_eq!(name.header, "Question 1");
        assert_eq!(name.question, "Task name?");
        assert!(name.options.is_empty());
        assert!(name.allow_custom);
        assert!(
            name.single_line,
            "a plain string field is a one-line answer"
        );
        let notes = &form.questions[1];
        assert_eq!(notes.question, "Notes?");
        assert!(notes.allow_custom);
        assert!(
            !notes.single_line,
            "a string default marks a multiline answer"
        );
        let response = elicitation_form_response(
            &form.shapes,
            &[
                QuestionAnswer {
                    id: "q1".into(),
                    answers: vec!["Ship it".into()],
                },
                QuestionAnswer {
                    id: "q2".into(),
                    answers: vec!["line one\nline two".into()],
                },
            ],
        );
        assert_eq!(response["action"], "accept");
        assert_eq!(response["content"]["q1"], "Ship it");
        assert_eq!(response["content"]["q2"], "line one\nline two");
        assert!(response["content"].get("q1_other").is_none());
    }

    #[test]
    fn elicitation_form_disambiguates_duplicate_labels() {
        let params = json!({
            "mode": "form",
            "requestedSchema": { "properties": {
                "q1": {
                    "type": "string",
                    "title": "Pick",
                    "oneOf": [
                        { "const": "1", "title": "Same" },
                        { "const": "2", "title": "Same" }
                    ]
                }
            }}
        });
        let form = antigravity_elicitation_form(&params).expect("form");
        let labels: Vec<&str> = form.questions[0]
            .options
            .iter()
            .map(|option| option.label.as_str())
            .collect();
        assert_eq!(labels, vec!["Same (1)", "Same (2)"]);
        assert_eq!(form.questions[0].options[0].id, "1");
    }

    #[test]
    fn a_typed_choice_must_be_one_of_the_offered_options() {
        let options = vec![
            json!({ "optionId": "opt-allow", "name": "Allow", "kind": "allow_once" }),
            json!({ "optionId": "opt-reject", "name": "Reject", "kind": "reject_once" }),
        ];
        assert_eq!(
            pick_permission_option(
                &options,
                Some(ApprovalDecision::Choose("opt-reject".into()))
            ),
            Some("opt-reject".into())
        );
        assert_eq!(
            pick_permission_option(
                &options,
                Some(ApprovalDecision::Choose("opt-unknown".into()))
            ),
            None
        );
        assert_eq!(
            pick_permission_option(&options, Some(ApprovalDecision::Accept)),
            Some("opt-allow".into())
        );
    }

    #[test]
    fn xai_question_prompts_keep_labels_and_fallbacks() {
        let direct = json!({
            "sessionId": "session-1",
            "toolCallId": "tool-call-1",
            "mode": "default",
            "questions": [{
                "id": "scope",
                "question": "Which scope should Grok use?",
                "multiSelect": true,
                "options": [
                    { "label": "Workspace", "description": "Use the current workspace" },
                    { "label": "Session", "description": "Only use this session" }
                ]
            }]
        });
        let questions = xai_question_prompts(&direct);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].id, "scope");
        assert_eq!(questions[0].header, "Question");
        assert_eq!(questions[0].options[0].label, "Workspace");
        assert_eq!(questions[0].options[1].description, "Only use this session");
        assert!(questions[0].allow_custom);
        assert!(questions[0].multi_select);

        let wrapped = json!({
            "method": "_x.ai/ask_user_question",
            "params": {
                "sessionId": "session-1",
                "toolCallId": "tool-call-2",
                "mode": "plan",
                "questions": [{ "question": "Pick one", "options": [] }]
            }
        });
        let questions = xai_question_prompts(&wrapped);
        assert_eq!(questions[0].id, "Pick one");
        assert_eq!(questions[0].options[0].label, "OK");
        assert!(!questions[0].multi_select);
    }

    #[test]
    fn xai_question_response_uses_question_text_keys() {
        let questions = vec![QuestionPrompt {
            id: "scope".into(),
            header: "Question".into(),
            question: "Which scope should Grok use?".into(),
            options: Vec::new(),
            allow_custom: true,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "scope".into(),
            answers: vec!["Workspace".into()],
        }];
        let response = xai_question_response(&questions, &answers);
        assert_eq!(response["outcome"], "accepted");
        assert_eq!(
            response["answers"]["Which scope should Grok use?"][0],
            "Workspace"
        );
        let cancelled = xai_question_response(&questions, &[]);
        assert_eq!(cancelled["outcome"], "cancelled");
    }

    #[test]
    fn xai_question_response_resolves_a_stable_option_id() {
        let questions = vec![QuestionPrompt {
            id: "scope".into(),
            header: "Question".into(),
            question: "Which scope?".into(),
            options: vec![QuestionOption::with_id("option-0", "Workspace", "")],
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "scope".into(),
            answers: vec!["option-0".into()],
        }];
        let response = xai_question_response(&questions, &answers);
        assert_eq!(response["answers"]["Which scope?"][0], "Workspace");
    }

    #[test]
    fn xai_multi_select_response_keeps_every_choice() {
        let questions = vec![QuestionPrompt {
            id: "features".into(),
            header: "Question".into(),
            question: "Which features?".into(),
            options: Vec::new(),
            allow_custom: true,
            multi_select: true,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "features".into(),
            answers: vec!["CI".into(), "Installer".into()],
        }];
        let response = xai_question_response(&questions, &answers);
        assert_eq!(response["outcome"], "accepted");
        assert_eq!(response["answers"]["Which features?"][0], "CI");
        assert_eq!(response["answers"]["Which features?"][1], "Installer");
    }

    #[test]
    fn xai_question_prompts_make_prompt_ids_unique() {
        let params = json!({
            "sessionId": "session-1",
            "toolCallId": "tool-call-1",
            "mode": "default",
            "questions": [
                { "id": "Pick one", "question": "First question" },
                { "question": "Pick one" }
            ]
        });
        let questions = xai_question_prompts(&params);
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].id, "Pick one");
        assert_eq!(questions[1].id, "Pick one:2");
    }
}
