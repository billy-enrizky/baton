use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, Mutex as AsyncMutex};

use crate::adapters::{
    emit_tool_started, standard_approval_choices, tool_input_json, ActiveTurn, AdapterLifecycle,
    AdapterTurnGuard, BatonAdapter, CompactSessionInput, ForkSessionInput, LateTurnEventSender,
    LineReader, LineWriter, ModelListInput, RetryKind, RevertSessionInput, SteerFuture,
    SteerHandle, SteerOutcome, SteerRequest, TransportHalves, TurnEvent, TurnEventSender,
    TurnStartInput,
};
use crate::config::auth_signature;
use crate::types::{
    ApprovalDecision, GoalStatus, NativeSessionRef, PermissionMode, ProviderId, QuestionAnswer,
    QuestionOption, QuestionPrompt, TurnUsage,
};

struct CodexRuntime {
    reader: AsyncMutex<Box<dyn LineReader>>,
    writer: AsyncMutex<Box<dyn LineWriter>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Result<Value, String>>>>,
    notifications: tokio::sync::mpsc::UnboundedSender<(String, Value)>,
    current_emit: AsyncMutex<Option<TurnEventSender>>,
    /// The baton turn and native ids published as one value so steering and
    /// interrupts never read a pair from two different turns.
    active_turn: AsyncMutex<Option<ActiveTurn>>,
    /// The initialize handshake runs once per process, not once per turn.
    initialized: AtomicBool,
    /// The native thread this session runs on, set as soon as thread/start or
    /// thread/resume answers. A question can arrive in the same read burst as
    /// the turn/start response, before the active turn is registered, and it
    /// still belongs to this thread rather than a child.
    session_thread: AsyncMutex<Option<String>>,
}

/// Sends one JSON-RPC request and waits for its response. Free so the steer
/// handle can use it without borrowing the adapter.
async fn request_on(
    runtime: &Arc<CodexRuntime>,
    next_id: &AtomicU32,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value> {
    let id = next_id.fetch_add(1, Ordering::SeqCst);
    let (sender, receiver) = oneshot::channel();
    runtime.pending.lock().unwrap().insert(id, sender);
    let frame = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    {
        let mut writer = runtime.writer.lock().await;
        writer.write_line(&serde_json::to_string(&frame)?).await?;
    }
    match tokio::time::timeout(timeout, receiver).await {
        Ok(Ok(Ok(value))) => Ok(value),
        Ok(Ok(Err(error))) => anyhow::bail!("codex app-server error: {error}"),
        _ => anyhow::bail!("codex app-server request timed out: {method}"),
    }
}

/// Codex reports `session <id> is archived. Run codex unarchive ...`
/// when a request that needs the rollout meets an archived one.
fn codex_error_is_archived(error: &anyhow::Error) -> bool {
    error
        .to_string()
        .to_ascii_lowercase()
        .contains("is archived")
}

fn codex_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Codex names a thread after its first prompt and ends a clipped one with an
/// ellipsis; any other name is someone's choice and stays.
fn codex_has_chosen_name(thread: &Value) -> bool {
    let name = codex_single_line(thread.get("name").and_then(Value::as_str).unwrap_or(""));
    if name.is_empty() {
        return false;
    }
    let Some(preview) = thread.get("preview").and_then(Value::as_str) else {
        return true;
    };
    let preview = codex_single_line(preview);
    match name.strip_suffix('\u{2026}') {
        Some(stem) => !preview.starts_with(stem.trim_end()),
        None => name != preview,
    }
}

pub type HalvesSpawner = Arc<dyn Fn(&[(String, String)]) -> Result<TransportHalves> + Send + Sync>;

/// Identifies the Codex CLI file a runtime was spawned from. A package upgrade
/// replaces the file, so the next turn retires the old app-server child.
pub type CliIdentity = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub struct CodexAdapter {
    spawner: HalvesSpawner,
    cli_identity: CliIdentity,
    runtime: Arc<AsyncMutex<Option<Arc<CodexRuntime>>>>,
    notification_receiver: Option<tokio::sync::mpsc::UnboundedReceiver<(String, Value)>>,
    next_id: Arc<AtomicU32>,
    auth_signature: Arc<Mutex<Option<String>>>,
    spawned_identity: Arc<Mutex<Option<String>>>,
    /// The newest Baton turn begun per thread. A `thread/sample` sent after a
    /// turn may finish after a newer turn for the same thread started, so the
    /// sample carries its turn and is dropped once this map has moved on.
    latest_turn: Arc<Mutex<HashMap<String, i64>>>,
    /// The runtime's redacting sender for events after `start_turn` returns.
    late_events: Option<LateTurnEventSender>,
    lifecycle: AdapterLifecycle,
}

/// How long a thread/sample request may wait before it is abandoned. The
/// sample is best effort: a slow or missing answer just means no suggestion.
const CODEX_SAMPLE_TIMEOUT: Duration = Duration::from_secs(10);

fn spawn_reader(runtime: Arc<CodexRuntime>) {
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
                    let _ = runtime
                        .notifications
                        .send((method, frame.get("params").cloned().unwrap_or(Value::Null)));
                }
                _ => {
                    if let Some(id) = response_id.and_then(|id| id.as_i64()) {
                        let mut pending = runtime.pending.lock().unwrap();
                        if let Some(sender) = pending.remove(&(id as u32)) {
                            let result = match frame.get("error") {
                                Some(error) => Err(error
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown error")
                                    .to_string()),
                                None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = sender.send(result);
                        }
                    }
                }
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApprovalKind {
    Command,
    FileChange,
    Permissions,
}

fn steer_debug(message: &str) {
    if std::env::var_os("BATON_DEBUG_STEER").is_some() {
        eprintln!("baton steer: {message}");
    }
}

fn codex_goal_status(status: &str) -> Option<GoalStatus> {
    match status {
        "active" => Some(GoalStatus::Active),
        "paused" => Some(GoalStatus::Paused),
        "blocked" => Some(GoalStatus::Blocked),
        "usageLimited" | "usage_limited" | "limited" => Some(GoalStatus::UsageLimited),
        "budgetLimited" | "budget_limited" => Some(GoalStatus::BudgetLimited),
        "complete" => Some(GoalStatus::Complete),
        _ => None,
    }
}

fn approval_kind(method: &str) -> Option<ApprovalKind> {
    match method {
        "item/commandExecution/requestApproval" => Some(ApprovalKind::Command),
        "item/fileChange/requestApproval" => Some(ApprovalKind::FileChange),
        "item/permissions/requestApproval" => Some(ApprovalKind::Permissions),
        _ => None,
    }
}

/// Builds the response payload for a Codex approval request.
///
/// The command and file-change unions use `accept`, `acceptForSession`,
/// `decline`, and `cancel`. The permissions request is a different shape:
/// it returns the granted profile plus the grant scope.
fn approval_response(method: &str, params: &Value, decision: ApprovalDecision) -> Value {
    match approval_kind(method) {
        Some(ApprovalKind::Command) | Some(ApprovalKind::FileChange) => {
            let decision = match &decision {
                ApprovalDecision::Accept => "accept",
                ApprovalDecision::AcceptAlways => "acceptForSession",
                ApprovalDecision::Deny | ApprovalDecision::Choose(_) => "decline",
            };
            json!({ "decision": decision })
        }
        Some(ApprovalKind::Permissions) => {
            let granted = if matches!(
                &decision,
                ApprovalDecision::Accept | ApprovalDecision::AcceptAlways
            ) {
                params
                    .get("permissions")
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            } else {
                json!({})
            };
            let scope = if decision == ApprovalDecision::AcceptAlways {
                "session"
            } else {
                "turn"
            };
            json!({ "permissions": granted, "scope": scope })
        }
        None => json!({}),
    }
}

async fn handle_server_request(
    runtime: &Arc<CodexRuntime>,
    id: Value,
    method: &str,
    params: Value,
) {
    if method == "item/tool/requestUserInput" {
        handle_user_input_request(runtime, id, &params).await;
        return;
    }
    let kind = match approval_kind(method) {
        Some(kind) => kind,
        None => {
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
    };
    let summary = params
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            params
                .get("changes")
                .and_then(Value::as_array)
                .map(|changes| {
                    changes
                        .iter()
                        .filter_map(|change| change.get("path").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|value| !value.is_empty())
        })
        .or_else(|| {
            params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| {
            let label = match kind {
                ApprovalKind::Command => "command",
                ApprovalKind::FileChange => "fileChange",
                ApprovalKind::Permissions => "permissions",
            };
            format!("codex requests {label} approval")
        });
    let request_id = format!(
        "{}:{}",
        method,
        params
            .get("approvalId")
            .or_else(|| params.get("itemId"))
            .and_then(Value::as_str)
            .unwrap_or("")
    );
    let (respond, receiver) = oneshot::channel::<ApprovalDecision>();
    {
        let emit = runtime.current_emit.lock().await;
        if let Some(emit) = emit.as_ref() {
            let label = match kind {
                ApprovalKind::Command => "command",
                ApprovalKind::FileChange => "fileChange",
                ApprovalKind::Permissions => "permissions",
            };
            let _ = emit.send(TurnEvent::ApprovalRequest {
                id: request_id,
                kind: label.to_string(),
                summary,
                choices: standard_approval_choices(),
                respond,
            });
        }
    }
    let runtime = runtime.clone();
    let method = method.to_string();
    tokio::spawn(async move {
        let decision = receiver.await.unwrap_or(ApprovalDecision::Deny);
        let result = approval_response(&method, &params, decision);
        let response = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        });
        if let Ok(serialized) = serde_json::to_string(&response) {
            let mut writer = runtime.writer.lock().await;
            let _ = writer.write_line(&serialized).await;
        }
    });
}

async fn handle_user_input_request(runtime: &Arc<CodexRuntime>, id: Value, params: &Value) {
    let questions = question_prompts(params);
    if questions.is_empty() {
        send_server_result(runtime, id, json!({ "answers": {} })).await;
        return;
    }
    let request_id = format!(
        "codex:{}",
        params.get("itemId").and_then(Value::as_str).unwrap_or("")
    );
    let source = {
        let active = runtime.active_turn.lock().await;
        let session = runtime.session_thread.lock().await;
        let current = active
            .as_ref()
            .map(|turn| turn.native_thread_id.as_str())
            .or(session.as_deref());
        question_source(params, current)
    };
    let (respond, receiver) = oneshot::channel::<Vec<QuestionAnswer>>();
    {
        let emit = runtime.current_emit.lock().await;
        if let Some(emit) = emit.as_ref() {
            let _ = emit.send(TurnEvent::QuestionRequest {
                id: request_id,
                questions: questions.clone(),
                source,
                respond,
            });
        }
    }
    let runtime = runtime.clone();
    tokio::spawn(async move {
        let answers = receiver.await.unwrap_or_default();
        send_server_result(&runtime, id, question_response(&questions, &answers)).await;
    });
}

async fn send_server_result(runtime: &Arc<CodexRuntime>, id: Value, result: Value) {
    let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    if let Ok(serialized) = serde_json::to_string(&response) {
        let mut writer = runtime.writer.lock().await;
        let _ = writer.write_line(&serialized).await;
    }
}

/// Turns the composer's image markers into Codex `localImage` inputs and its
/// file markers into `mention` inputs. The marker lines are removed from the
/// text so the model sees each attachment once.
fn codex_turn_input(prompt: &str) -> anyhow::Result<Value> {
    let (text, images) = crate::attachments::split_image_markers(prompt);
    let (text, files) = crate::attachments::split_file_markers(&text);
    let mut input = vec![json!({ "type": "text", "text": text })];
    for path in images {
        crate::attachments::validate_image_path(&path)?;
        input.push(json!({ "type": "localImage", "path": path }));
    }
    for path in files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file");
        input.push(json!({
            "type": "mention",
            "name": name,
            "path": path.to_string_lossy(),
        }));
    }
    Ok(json!(input))
}

/// A question from a native child thread names that child; a question from
/// the turn's own thread has no source.
fn question_source(params: &Value, active_thread: Option<&str>) -> Option<String> {
    let asked = params.get("threadId").and_then(Value::as_str)?;
    if active_thread == Some(asked) {
        None
    } else {
        Some(asked.to_string())
    }
}

fn question_prompts(params: &Value) -> Vec<QuestionPrompt> {
    let Some(questions) = params.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    questions
        .iter()
        .enumerate()
        .filter_map(|(index, question)| {
            let text = question.get("question").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let id = question
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("question-{}", index + 1));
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
            let allow_custom = question
                .get("isOther")
                .and_then(Value::as_bool)
                .unwrap_or(true)
                || options.is_empty();
            Some(QuestionPrompt {
                id,
                header,
                question: text.to_string(),
                options,
                allow_custom,
                multi_select: question
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                max_selections: None,
                secret: question
                    .get("isSecret")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                single_line: false,
            })
        })
        .collect()
}

fn question_response(questions: &[QuestionPrompt], answers: &[QuestionAnswer]) -> Value {
    let mut map = serde_json::Map::new();
    for prompt in questions {
        if let Some(answer) = answers.iter().find(|answer| answer.id == prompt.id) {
            if !answer.answers.is_empty() {
                let values: Vec<String> = answer
                    .answers
                    .iter()
                    .map(|value| prompt.answer_with_description(value))
                    .collect();
                map.insert(prompt.id.clone(), json!({ "answers": values }));
            }
        }
    }
    json!({ "answers": map })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CodexUsageCounters {
    input: i64,
    cached_input: i64,
    cache_creation: Option<i64>,
    output: i64,
}

impl CodexUsageCounters {
    fn read(usage: &Value) -> Self {
        let read = |key: &str| usage.get(key).and_then(Value::as_i64).unwrap_or(0);
        Self {
            input: read("inputTokens"),
            cached_input: read("cachedInputTokens"),
            cache_creation: usage.get("cacheWriteInputTokens").and_then(Value::as_i64),
            output: read("outputTokens"),
        }
    }

    fn regressed(self, previous: Self) -> bool {
        self.input < previous.input
            || self.cached_input < previous.cached_input
            || self.output < previous.output
    }

    fn delta(self, previous: Self) -> Self {
        Self {
            input: self.input - previous.input,
            cached_input: self.cached_input - previous.cached_input,
            cache_creation: match (self.cache_creation, previous.cache_creation) {
                (Some(current), Some(previous)) if current >= previous => Some(current - previous),
                _ => None,
            },
            output: self.output - previous.output,
        }
    }
}

/// Sums one turn's usage across every model response. Codex reports the
/// thread total and the newest response; the first report contributes its
/// newest response, later totals contribute their delta, and a regressed
/// total falls back to the newest response.
#[derive(Debug, Default)]
struct CodexUsageAccumulator {
    baseline: Option<CodexUsageCounters>,
    input: i64,
    cached_input: i64,
    cache_creation: Option<i64>,
    output: i64,
    latest: Option<TurnUsage>,
}

impl CodexUsageAccumulator {
    fn record(&mut self, token_usage: &Value) -> Option<TurnUsage> {
        let total = CodexUsageCounters::read(token_usage.get("total").unwrap_or(token_usage));
        let last = CodexUsageCounters::read(token_usage.get("last").unwrap_or(token_usage));
        let delta = match self.baseline {
            Some(previous) if !total.regressed(previous) => total.delta(previous),
            _ => last,
        };
        self.baseline = Some(total);
        self.input += delta.input;
        self.cached_input += delta.cached_input;
        self.cache_creation = match (self.cache_creation, delta.cache_creation) {
            (Some(total), Some(delta)) => Some(total + delta),
            (_, None) => None,
            (None, Some(delta)) => Some(delta),
        };
        self.output += delta.output;
        if self.input == 0
            && self.cached_input == 0
            && self.output == 0
            && self.cache_creation.unwrap_or(0) == 0
        {
            return self.latest;
        }
        self.latest = Some(TurnUsage {
            input_tokens: (self.input - self.cached_input).max(0),
            output_tokens: self.output,
            cache_read_tokens: self.cached_input,
            cache_creation_tokens: self.cache_creation.unwrap_or(0),
            cost_usd: None,
        });
        self.latest
    }

    fn finish(self) -> Option<TurnUsage> {
        self.latest
    }
}

struct NotificationContext<'a> {
    active_thread: &'a str,
    active_turn: Option<&'a str>,
    turn_usage: &'a mut CodexUsageAccumulator,
    final_text: &'a mut String,
    /// The newest reported context size, kept so a compaction row can name
    /// the drop it just observed.
    latest_context_used: &'a mut Option<i64>,
    /// The context size when each running compaction item started.
    compaction_usage: &'a mut HashMap<String, Option<i64>>,
    /// The row label for each running MCP call, so a progress notice can
    /// update it without repeating the server and tool name.
    mcp_tool_names: &'a mut HashMap<String, String>,
}

impl CodexAdapter {
    pub fn new(spawner: HalvesSpawner) -> Self {
        Self::with_identity(spawner, Arc::new(|| None))
    }

    pub fn with_identity(spawner: HalvesSpawner, cli_identity: CliIdentity) -> Self {
        CodexAdapter {
            spawner,
            cli_identity,
            runtime: Arc::new(AsyncMutex::new(None)),
            notification_receiver: None,
            next_id: Arc::new(AtomicU32::new(1)),
            auth_signature: Arc::new(Mutex::new(None)),
            spawned_identity: Arc::new(Mutex::new(None)),
            latest_turn: Arc::new(Mutex::new(HashMap::new())),
            late_events: None,
            lifecycle: AdapterLifecycle::new(),
        }
    }

    async fn ensure_runtime(&mut self, auth_env: &[(String, String)]) -> Result<Arc<CodexRuntime>> {
        steer_debug(&format!(
            "ensure adapter={:x} slot={:x}",
            self as *const Self as usize,
            Arc::as_ptr(&self.runtime) as usize
        ));
        let signature = auth_signature(auth_env);
        let identity = (self.cli_identity)();
        let signature_changed =
            self.auth_signature.lock().unwrap().as_deref() != Some(signature.as_str());
        let identity_changed = {
            let spawned = self.spawned_identity.lock().unwrap();
            matches!(
                (identity.as_deref(), spawned.as_deref()),
                (Some(current), Some(spawned)) if current != spawned
            )
        };
        if signature_changed || identity_changed {
            let mut slot = self.runtime.lock().await;
            if let Some(runtime) = slot.as_ref() {
                let mut writer = runtime.writer.lock().await;
                let _ = writer.shutdown().await;
            }
            let (reader, writer) = match (self.spawner)(auth_env) {
                Ok(halves) => halves,
                Err(error) => {
                    // The previous runtime is shut down, so the slot, the
                    // signature, and the spawned identity must not let a later
                    // call reuse it. Restoring the previous profile respawns.
                    *slot = None;
                    self.notification_receiver = None;
                    *self.auth_signature.lock().unwrap() = None;
                    *self.spawned_identity.lock().unwrap() = None;
                    return Err(error);
                }
            };
            let (notification_sender, notification_receiver) =
                tokio::sync::mpsc::unbounded_channel();
            let runtime = Arc::new(CodexRuntime {
                reader: AsyncMutex::new(reader),
                writer: AsyncMutex::new(writer),
                pending: Mutex::new(HashMap::new()),
                notifications: notification_sender,
                current_emit: AsyncMutex::new(None),
                active_turn: AsyncMutex::new(None),
                initialized: AtomicBool::new(false),
                session_thread: AsyncMutex::new(None),
            });
            spawn_reader(runtime.clone());
            *slot = Some(runtime.clone());
            steer_debug(&format!(
                "runtime spawned adapter={:x} slot={:x} runtime={:p}",
                self as *const Self as usize,
                Arc::as_ptr(&self.runtime) as usize,
                Arc::as_ptr(&runtime)
            ));
            self.notification_receiver = Some(notification_receiver);
            *self.auth_signature.lock().unwrap() = Some(signature);
            *self.spawned_identity.lock().unwrap() = identity;
        }
        Ok(self
            .runtime
            .lock()
            .await
            .clone()
            .expect("codex runtime spawned"))
    }

    async fn request(
        &self,
        runtime: &Arc<CodexRuntime>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        request_on(
            runtime,
            &self.next_id,
            method,
            params,
            Duration::from_secs(60),
        )
        .await
    }

    async fn name_session(
        &self,
        runtime: &Arc<CodexRuntime>,
        native_session_id: &str,
        name: &str,
    ) -> Result<bool> {
        let name = codex_single_line(name);
        if name.is_empty() {
            return Ok(false);
        }
        let read = self
            .request(
                runtime,
                "thread/read",
                json!({ "threadId": native_session_id }),
            )
            .await?;
        if read.get("thread").is_some_and(codex_has_chosen_name) {
            return Ok(true);
        }
        self.request(
            runtime,
            "thread/name/set",
            json!({ "threadId": native_session_id, "name": name }),
        )
        .await?;
        Ok(true)
    }

    /// A finished orchestrate worker is archived so the harness history stops
    /// listing it. Codex refuses to resume, fork, revert, or compact an
    /// archived rollout, so restore it once and retry the request. When the
    /// thread is live or the restore is refused, the retry reports Codex's own
    /// answer instead of hiding it.
    async fn request_resuming_thread(
        &self,
        runtime: &Arc<CodexRuntime>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        // A pending worker archive retries in the background; a resume owns
        // the thread now, so drop that job and wait out an attempt already
        // running before Codex is asked to open the thread.
        if let Some(thread_id) = params.get("threadId").and_then(Value::as_str) {
            let thread_id = thread_id.to_string();
            let _ = tokio::task::spawn_blocking(move || {
                crate::orchestrate::cancel_codex_thread_archive(&thread_id)
            })
            .await;
        }
        match self.request(runtime, method, params.clone()).await {
            Err(error) if codex_error_is_archived(&error) => {
                if let Some(thread_id) = params.get("threadId").and_then(Value::as_str) {
                    let _ = self
                        .request(
                            runtime,
                            "thread/unarchive",
                            json!({ "threadId": thread_id }),
                        )
                        .await;
                }
                self.request(runtime, method, params).await
            }
            other => other,
        }
    }

    /// A failed request can leave the app-server child holding the turn's
    /// pipes. Clear the runtime so the next turn starts a fresh child and the
    /// current process can exit.
    async fn retire_runtime(&mut self) {
        let runtime = self.runtime.lock().await.take();
        self.notification_receiver = None;
        *self.auth_signature.lock().unwrap() = None;
        *self.spawned_identity.lock().unwrap() = None;
        if let Some(runtime) = runtime {
            *runtime.active_turn.lock().await = None;
            let mut writer = runtime.writer.lock().await;
            let _ = writer.shutdown().await;
        }
    }

    async fn ensure_initialized(&self, runtime: &Arc<CodexRuntime>) -> Result<()> {
        if runtime.initialized.load(Ordering::Acquire) {
            return Ok(());
        }
        let params = json!({
            "clientInfo": { "name": "baton", "title": "baton", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true }
        });
        if let Err(error) = self.request(runtime, "initialize", params).await {
            if !error.to_string().contains("Already initialized") {
                return Err(error);
            }
        }
        let frame = json!({ "jsonrpc": "2.0", "method": "initialized", "params": null });
        let mut writer = runtime.writer.lock().await;
        writer.write_line(&serde_json::to_string(&frame)?).await?;
        runtime.initialized.store(true, Ordering::Release);
        Ok(())
    }

    fn handle_notification(
        &self,
        method: &str,
        params: &Value,
        emit: &TurnEventSender,
        context: &mut NotificationContext<'_>,
    ) {
        if method == "account/rateLimits/updated" {
            if let Some(info) = rate_limit_info(params.get("rateLimits")) {
                let _ = emit.send(TurnEvent::RateLimits {
                    provider: ProviderId::Codex,
                    key: ProviderId::Codex.into(),
                    info: Box::new(info),
                    profile: crate::adapters::TurnProfileSnapshot::Unspecified,
                    codex_profile_digest: None,
                });
            }
            return;
        }
        let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or("");
        if method == "thread/tokenUsage/updated" {
            // v2 nests the newest response under `last` and the thread total
            // under `total`. Older servers sent the breakdown at the top level.
            let token_usage = params.get("tokenUsage").cloned().unwrap_or(Value::Null);
            let notification_turn = params.get("turnId").and_then(Value::as_str);
            let stale_turn = matches!(
                (notification_turn, context.active_turn),
                (Some(notification), Some(active)) if notification != active
            );
            if thread_id == context.active_thread && !stale_turn {
                if let Some(usage) = context.turn_usage.record(&token_usage) {
                    let _ = emit.send(TurnEvent::Usage { usage });
                }
                if let Some(tokens) = token_usage
                    .get("modelContextWindow")
                    .and_then(Value::as_i64)
                {
                    let _ = emit.send(TurnEvent::ContextWindow { tokens });
                }
                let breakdown = token_usage.get("last").unwrap_or(&token_usage);
                if let Some(tokens) = breakdown.get("totalTokens").and_then(Value::as_i64) {
                    *context.latest_context_used = Some(tokens);
                    let _ = emit.send(TurnEvent::ContextUsed { tokens });
                }
            }
            return;
        }
        if thread_id != context.active_thread {
            return;
        }
        if method == "thread/goal/updated" || method == "thread/goal/cleared" {
            if method == "thread/goal/cleared" {
                let _ = emit.send(TurnEvent::ThreadGoal {
                    goal: None,
                    status: GoalStatus::Active,
                });
                return;
            }
            let Some(goal) = params.get("goal") else {
                return;
            };
            let Some(objective) = goal
                .get("objective")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|objective| !objective.is_empty())
            else {
                return;
            };
            let Some(status) = goal
                .get("status")
                .and_then(Value::as_str)
                .and_then(codex_goal_status)
            else {
                return;
            };
            let _ = emit.send(TurnEvent::ThreadGoal {
                goal: Some(objective.to_string()),
                status,
            });
            return;
        }
        if method == "item/mcpToolCall/progress" {
            let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or("");
            let message = params
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty());
            if let (Some(message), Some(name)) = (message, context.mcp_tool_names.get(item_id)) {
                let _ = emit.send(TurnEvent::ToolProgress {
                    id: Some(item_id.to_string()),
                    label: format!("{name} {message}"),
                });
            }
            return;
        }
        if method == "hook/completed" {
            for notice in hook_notices(params) {
                let _ = emit.send(TurnEvent::Notice { text: notice });
            }
            return;
        }
        if method == "turn/plan/updated" {
            let entries = params
                .get("plan")
                .and_then(Value::as_array)
                .map(|steps| {
                    steps
                        .iter()
                        .filter_map(|step| {
                            Some(crate::types::PlanEntry {
                                content: step.get("step")?.as_str()?.to_string(),
                                status: crate::types::normalize_plan_status(
                                    step.get("status")?.as_str()?,
                                ),
                                priority: None,
                                kind: crate::types::PlanKind::Items,
                                uri: None,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let explanation = params
                .get("explanation")
                .and_then(Value::as_str)
                .map(str::to_string);
            let _ = emit.send(TurnEvent::PlanUpdated {
                provider: crate::types::ProviderId::Codex.into(),
                plan_id: None,
                turn_id: params
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                entries,
                explanation,
            });
            return;
        }
        match method {
            "item/agentMessage/delta" => {
                if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                    if !delta.is_empty() {
                        let _ = emit.send(TurnEvent::TextDelta {
                            text: delta.to_string(),
                        });
                    }
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                    if !delta.is_empty() {
                        let _ = emit.send(TurnEvent::ReasoningDelta {
                            text: delta.to_string(),
                        });
                    }
                }
            }
            "item/started" | "item/completed" => {
                let item = params.get("item").cloned().unwrap_or(Value::Null);
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                let completed = method == "item/completed";
                match item_type {
                    "agentMessage" => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                *context.final_text = text.to_string();
                                if completed {
                                    let _ = emit.send(TurnEvent::AssistantText {
                                        text: text.to_string(),
                                    });
                                }
                            }
                        }
                    }
                    "commandExecution" => {
                        let raw_command = item.get("command").and_then(Value::as_str).unwrap_or("");
                        let command = crate::adapters::tidy_command(raw_command);
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        if !completed {
                            let input = json!({
                                "command": raw_command,
                                "cwd": item.get("cwd").and_then(Value::as_str),
                            });
                            emit_tool_started(
                                emit,
                                call_id,
                                "shell".into(),
                                Some(command),
                                tool_input_json(&input),
                            );
                        } else {
                            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
                            if status == "completed" || status == "failed" || status == "declined" {
                                let declined = status == "declined";
                                let exit_code = item
                                    .get("exitCode")
                                    .and_then(Value::as_i64)
                                    .filter(|_| !declined);
                                let failed =
                                    status == "failed" || exit_code.is_some_and(|code| code != 0);
                                let output = item.get("aggregatedOutput").and_then(Value::as_str);
                                if !declined {
                                    if let Some(output) =
                                        output.filter(|text| !text.trim().is_empty())
                                    {
                                        let _ = emit.send(TurnEvent::ToolOutput {
                                            id: call_id.clone(),
                                            output: output.to_string(),
                                        });
                                    }
                                }
                                let _ = emit.send(TurnEvent::ToolCompleted {
                                    id: call_id,
                                    tool: "shell".into(),
                                    detail: Some(crate::adapters::detail_with_failure(
                                        &command, failed, output,
                                    )),
                                    exit_code,
                                    declined,
                                });
                            }
                        }
                    }
                    "collabAgentToolCall" => {
                        let tool = item.get("tool").and_then(Value::as_str).unwrap_or("");
                        if tool == "spawnAgent" {
                            let call_id = item
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|id| !id.is_empty())
                                .map(str::to_string);
                            let name = item
                                .get("model")
                                .and_then(Value::as_str)
                                .filter(|model| !model.is_empty())
                                .unwrap_or("spawnAgent")
                                .to_string();
                            let detail = item
                                .get("prompt")
                                .and_then(Value::as_str)
                                .map(|prompt| prompt.chars().take(200).collect::<String>());
                            let effort = item_reasoning_effort(&item);
                            if completed {
                                let status = item
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .unwrap_or("completed");
                                let status = match status {
                                    "failed" => "failed",
                                    "interrupted" => "interrupted",
                                    _ => "done",
                                };
                                let _ = emit.send(TurnEvent::SubagentFinished {
                                    id: call_id,
                                    name,
                                    status: status.to_string(),
                                    detail,
                                    effort,
                                });
                            } else {
                                let _ = emit.send(TurnEvent::SubagentStarted {
                                    id: call_id,
                                    name,
                                    detail,
                                    effort,
                                });
                            }
                        }
                    }
                    "dynamicToolCall" => {
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        let namespace = item.get("namespace").and_then(Value::as_str).unwrap_or("");
                        let name = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
                        let tool = if namespace.is_empty() {
                            format!("tool {name}")
                        } else {
                            format!("tool {namespace}/{name}")
                        };
                        let detail = item
                            .get("arguments")
                            .and_then(|arguments| tool_arguments_detail(arguments, 160));
                        let input = item.get("arguments").and_then(tool_input_json);
                        if completed {
                            let success = item.get("success").and_then(Value::as_bool);
                            let exit_code = Some(if success == Some(false) { 1 } else { 0 });
                            let _ = emit.send(TurnEvent::ToolCompleted {
                                id: call_id,
                                tool,
                                detail,
                                exit_code,
                                declined: false,
                            });
                        } else {
                            emit_tool_started(emit, call_id, tool, detail, input);
                        }
                    }
                    "imageView" => {
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        let path = item
                            .get("path")
                            .and_then(Value::as_str)
                            .map(|path| path.chars().take(120).collect::<String>());
                        let input = path
                            .as_deref()
                            .map(|path| json!({ "path": path }))
                            .and_then(|input| tool_input_json(&input));
                        if completed {
                            let _ = emit.send(TurnEvent::ToolCompleted {
                                id: call_id,
                                tool: "image".into(),
                                detail: path,
                                exit_code: Some(0),
                                declined: false,
                            });
                        } else {
                            emit_tool_started(emit, call_id, "image".into(), path, input);
                        }
                    }
                    "enteredReviewMode" => {
                        let _ = emit.send(TurnEvent::ToolStarted {
                            id: None,
                            tool: "review".into(),
                            detail: Some("code review".into()),
                        });
                    }
                    "exitedReviewMode" => {
                        let _ = emit.send(TurnEvent::ToolCompleted {
                            id: None,
                            tool: "review".into(),
                            detail: Some("code review".into()),
                            exit_code: Some(0),
                            declined: false,
                        });
                    }
                    "webSearch" => {
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        let query = item
                            .get("query")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let tool = "web search".to_string();
                        let input = tool_input_json(&json!({ "query": &query }));
                        if completed {
                            let _ = emit.send(TurnEvent::ToolCompleted {
                                id: call_id,
                                tool,
                                detail: Some(query),
                                exit_code: Some(0),
                                declined: false,
                            });
                        } else {
                            emit_tool_started(emit, call_id, tool, Some(query), input);
                        }
                    }
                    "mcpToolCall" => {
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        let server = item.get("server").and_then(Value::as_str).unwrap_or("");
                        let name = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
                        let tool = if server.is_empty() {
                            format!("mcp {name}")
                        } else {
                            format!("mcp {server}/{name}")
                        };
                        let detail = item
                            .get("arguments")
                            .and_then(|arguments| tool_arguments_detail(arguments, 160));
                        let input = item.get("arguments").and_then(tool_input_json);
                        if !completed {
                            if let Some(id) = call_id.as_ref() {
                                context.mcp_tool_names.insert(id.clone(), tool.clone());
                            }
                        }
                        if completed {
                            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
                            let exit_code = Some(if status == "failed" { 1 } else { 0 });
                            let _ = emit.send(TurnEvent::ToolCompleted {
                                id: call_id,
                                tool,
                                detail,
                                exit_code,
                                declined: false,
                            });
                        } else {
                            emit_tool_started(emit, call_id, tool, detail, input);
                        }
                    }
                    "contextCompaction" => {
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        if completed {
                            let before = call_id
                                .as_ref()
                                .and_then(|id| context.compaction_usage.remove(id))
                                .flatten();
                            let after = *context.latest_context_used;
                            let detail = match (before, after) {
                                (Some(before), Some(after)) if after < before => format!(
                                    "context compacted | {} -> {} tokens",
                                    crate::usage::format_token_count(before),
                                    crate::usage::format_token_count(after)
                                ),
                                _ => "context compacted".to_string(),
                            };
                            let _ = emit.send(TurnEvent::ToolCompleted {
                                id: call_id,
                                tool: "compact".into(),
                                detail: Some(detail),
                                exit_code: Some(0),
                                declined: false,
                            });
                        } else {
                            if let Some(id) = call_id.as_ref() {
                                context
                                    .compaction_usage
                                    .insert(id.clone(), *context.latest_context_used);
                            }
                            let _ = emit.send(TurnEvent::ToolStarted {
                                id: call_id,
                                tool: "compact".into(),
                                detail: Some("compacting context".into()),
                            });
                        }
                    }
                    "subAgentActivity" => {
                        let id = item
                            .get("agentThreadId")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string);
                        let name = item
                            .get("agentPath")
                            .and_then(Value::as_str)
                            .filter(|path| !path.is_empty())
                            .unwrap_or("subagent")
                            .to_string();
                        // The activity names what the child resolved to at
                        // creation, so the row shows its model and effort the
                        // same way a completed spawn call does.
                        let effort = item_reasoning_effort(&item);
                        let detail = item
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|model| !model.is_empty())
                            .map(|model| match effort.as_deref() {
                                Some(effort) => format!("{model}@{effort}"),
                                None => model.to_string(),
                            });
                        match item.get("kind").and_then(Value::as_str).unwrap_or("") {
                            "started" => {
                                let _ = emit.send(TurnEvent::SubagentStarted {
                                    id,
                                    name,
                                    detail,
                                    effort,
                                });
                            }
                            "completed" | "interrupted" => {
                                let status = if item.get("kind").and_then(Value::as_str)
                                    == Some("interrupted")
                                {
                                    "interrupted"
                                } else {
                                    "done"
                                };
                                let _ = emit.send(TurnEvent::SubagentFinished {
                                    id,
                                    name,
                                    status: status.to_string(),
                                    detail,
                                    effort,
                                });
                            }
                            _ => {}
                        }
                    }
                    "fileChange" => {
                        let changes = item
                            .get("changes")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let paths = changes
                            .iter()
                            .filter_map(|change| change.get("path").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let tool = file_change_tool(&changes);
                        let declined =
                            item.get("status").and_then(Value::as_str) == Some("declined");
                        if !declined {
                            if let Some(text) = codex_file_patch(&changes) {
                                let _ = emit.send(TurnEvent::DiffPatch {
                                    text,
                                    fallback: false,
                                });
                            }
                        }
                        let call_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                        if !completed {
                            let _ = emit.send(TurnEvent::ToolStarted {
                                id: call_id,
                                tool: tool.into(),
                                detail: Some(paths),
                            });
                        } else {
                            let _ = emit.send(TurnEvent::ToolCompleted {
                                id: call_id,
                                tool: tool.into(),
                                detail: Some(paths),
                                exit_code: None,
                                declined,
                            });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The unified patches a Codex file change reported, joined with the Git
/// headers the review renderer needs. Added and deleted files arrive as raw
/// contents, so they are wrapped in one hunk.
fn codex_file_patch(changes: &[Value]) -> Option<String> {
    let mut text = String::new();
    for change in changes {
        let Some(path) = change.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(kind) = change.get("kind") else {
            continue;
        };
        let Some(kind_type) = kind.get("type").and_then(Value::as_str) else {
            continue;
        };
        let move_path = kind.get("move_path").and_then(Value::as_str);
        let diff = change.get("diff").and_then(Value::as_str).unwrap_or("");
        let new_path = if kind_type == "update" {
            move_path.unwrap_or(path)
        } else {
            path
        };
        text.push_str(&format!("diff --git a/{path} b/{new_path}\n"));
        if new_path != path {
            let similarity = if diff.starts_with("@@") { 0 } else { 100 };
            text.push_str(&format!(
                "similarity index {similarity}%\nrename from {path}\nrename to {new_path}\n"
            ));
        }
        match kind_type {
            "update" => {
                if !diff.starts_with("diff --git ") && !diff.starts_with("--- ") {
                    text.push_str(&format!("--- a/{path}\n+++ b/{new_path}\n"));
                }
                text.push_str(diff);
            }
            "add" | "delete" => {
                let added = kind_type == "add";
                text.push_str(if added {
                    "new file mode 100644\n"
                } else {
                    "deleted file mode 100644\n"
                });
                let before = if added {
                    "/dev/null".to_string()
                } else {
                    format!("a/{path}")
                };
                let after = if added {
                    format!("b/{path}")
                } else {
                    "/dev/null".to_string()
                };
                text.push_str(&format!("--- {before}\n+++ {after}\n"));
                let lines: Vec<&str> = diff.lines().collect();
                if !lines.is_empty() {
                    let sign = if added { "+" } else { "-" };
                    let range = format!("1,{}", lines.len());
                    let old = if added { "0,0" } else { &range };
                    let new = if added { &range } else { "0,0" };
                    text.push_str(&format!("@@ -{old} +{new} @@\n"));
                    for line in lines {
                        text.push_str(sign);
                        text.push_str(line);
                        text.push('\n');
                    }
                }
            }
            _ => {}
        }
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

/// A file change names a creation or a deletion when every changed file agrees,
/// so the activity row can say created or deleted instead of an ambiguous edit.
fn file_change_tool(changes: &[Value]) -> &'static str {
    let mut kinds = changes.iter().filter_map(|change| {
        let kind = change.get("kind")?;
        kind.get("type")
            .or_else(|| (kind.is_string()).then_some(kind))
            .and_then(Value::as_str)
    });
    match kinds.next() {
        Some("add") if kinds.all(|kind| kind == "add") => "created",
        Some("delete") if kinds.all(|kind| kind == "delete") => "deleted",
        _ => "edit",
    }
}

/// The reasoning efforts a `model/list` entry advertises. The app-server
/// sends camelCase `supportedReasoningEfforts`; a model catalog file uses the
/// snake_case `supported_reasoning_levels` with an `effort` field.
fn model_efforts(model: &Value) -> Vec<String> {
    let entries = model
        .get("supportedReasoningEfforts")
        .or_else(|| model.get("supported_reasoning_levels"))
        .and_then(Value::as_array);
    let Some(entries) = entries else {
        return Vec::new();
    };
    let mut efforts: Vec<String> = Vec::new();
    for entry in entries {
        let level = entry
            .get("reasoningEffort")
            .or_else(|| entry.get("reasoning_effort"))
            .or_else(|| entry.get("effort"))
            .and_then(Value::as_str);
        let Some(level) = level.and_then(crate::types::normalize_reasoning_effort) else {
            continue;
        };
        if !efforts.iter().any(|known| known == &level) {
            efforts.push(level);
        }
        if efforts.len() == 16 {
            break;
        }
    }
    efforts
}

/// The default reasoning effort a `model/list` entry reports, under any of
/// the camelCase or snake_case keys Codex has used for it.
fn model_default_effort(model: &Value) -> Option<String> {
    [
        "defaultReasoningEffort",
        "default_reasoning_effort",
        "default_reasoning_level",
    ]
    .into_iter()
    .find_map(|key| model.get(key).and_then(Value::as_str))
    .and_then(crate::types::normalize_reasoning_effort)
}

/// The configured reasoning effort an item reports, when it names one. Newer
/// app-servers use `reasoningEffort`; older records carried the snake_case key.
/// A transient provider error the app server says it will retry. The kind
/// comes from the structured `codexErrorInfo` first and the HTTP status
/// second, so a 429 is never reported as a generic temporary error.
fn retry_activity(params: &Value) -> Option<(RetryKind, String)> {
    if !params
        .get("willRetry")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let message = params
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(|message| message.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| "the harness is retrying".to_string());
    let message = message.chars().take(280).collect::<String>();
    let info = params.pointer("/error/codexErrorInfo");
    let variant = info
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            info.and_then(Value::as_object)
                .and_then(|object| object.keys().next().cloned())
        });
    let status = info
        .and_then(Value::as_object)
        .and_then(|object| object.values().next())
        .and_then(|value| value.get("httpStatusCode"))
        .and_then(Value::as_u64);
    let kind = match variant.as_deref() {
        Some("rateLimitExceeded") => RetryKind::RateLimited,
        Some("serverOverloaded" | "internalServerError") => RetryKind::ServerError,
        Some(
            "httpConnectionFailed"
            | "responseStreamConnectionFailed"
            | "responseStreamDisconnected",
        ) => RetryKind::ConnectionError,
        _ if status == Some(429) => RetryKind::RateLimited,
        _ if status.is_some_and(|status| (500..600).contains(&status)) => RetryKind::ServerError,
        _ => RetryKind::Temporary,
    };
    Some((kind, message))
}

/// Renders tool call arguments as `key: value` parts for the tool row. A
/// string keeps its text, an array of strings renders inline as JSON, and any
/// other value renders as JSON. Arguments that are not an object have no
/// keyed form, and the whole detail is capped so one call stays one row.
fn tool_arguments_detail(arguments: &Value, limit: usize) -> Option<String> {
    let object = arguments.as_object()?;
    let mut detail = String::new();
    let mut truncated = false;
    for (key, value) in object {
        if value.is_null() {
            continue;
        }
        let text = value
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string());
        let separator = if detail.is_empty() { "" } else { ", " };
        let projected = detail.chars().count()
            + separator.chars().count()
            + key.chars().count()
            + 2
            + text.chars().count();
        if projected > limit {
            truncated = true;
            break;
        }
        detail.push_str(separator);
        detail.push_str(key);
        detail.push_str(": ");
        detail.push_str(&text);
    }
    if detail.is_empty() {
        // The first entry alone is longer than the cap. Keep a readable prefix
        // instead of dropping every argument.
        let (key, value) = object.iter().find(|(_, value)| !value.is_null())?;
        let text = value
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string());
        let head = crate::sanitize::sanitize_single_line(&format!("{key}: {text}"));
        let head: String = head.trim().chars().take(limit.saturating_sub(1)).collect();
        return Some(format!("{head}…"));
    }
    let mut detail = crate::sanitize::sanitize_single_line(&detail)
        .trim()
        .to_string();
    if detail.is_empty() {
        return None;
    }
    if truncated {
        if detail.chars().count() >= limit {
            detail = detail.chars().take(limit.saturating_sub(1)).collect();
        }
        detail.push('…');
    }
    Some(detail)
}

fn item_reasoning_effort(item: &Value) -> Option<String> {
    item.get("reasoningEffort")
        .or_else(|| item.get("reasoning_effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(|effort| crate::sanitize::sanitize_terminal_text(effort).into_owned())
}

fn hook_notices(params: &Value) -> Vec<String> {
    let Some(run) = params.get("run") else {
        return Vec::new();
    };
    let event = run
        .get("eventName")
        .and_then(Value::as_str)
        .unwrap_or("hook");
    let source = run.get("source").and_then(Value::as_str).unwrap_or("");
    let label = if source.is_empty() {
        format!("{event} hook")
    } else {
        format!("{event} hook ({source})")
    };
    let entry_text = |kind: &str| {
        run.get("entries")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| entry.get("kind").and_then(Value::as_str) == Some(kind))
                    .filter_map(|entry| entry.get("text").and_then(Value::as_str))
                    .map(crate::sanitize::strip_terminal_sequences)
                    .map(|text| {
                        crate::sanitize::sanitize_single_line(&text)
                            .trim()
                            .to_string()
                    })
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .unwrap_or_default()
    };
    let mut notices = Vec::new();
    let warning = entry_text("warning");
    if !warning.is_empty() {
        notices.push(format!("{label}: {warning}"));
    }
    if run.get("status").and_then(Value::as_str) == Some("stopped") {
        let reason = entry_text("stop");
        if !reason.is_empty() {
            notices.push(format!("{label} stopped: {reason}"));
        }
    }
    notices
}

#[async_trait]
impl BatonAdapter for CodexAdapter {
    fn id(&self) -> crate::types::ProviderKey {
        ProviderId::Codex.into()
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
                    let active = runtime.active_turn.lock().await.clone();
                    let active = match active {
                        Some(active) => active,
                        None => return,
                    };
                    let turn_id = match active.native_turn_id {
                        Some(turn_id) => turn_id,
                        None => return,
                    };
                    let thread_id = active.native_thread_id;
                    let id = next_id.fetch_add(1, Ordering::SeqCst);
                    let frame = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "method": "turn/interrupt",
                        "params": { "threadId": thread_id, "turnId": turn_id }
                    });
                    if let Ok(serialized) = serde_json::to_string(&frame) {
                        let mut writer = runtime.writer.lock().await;
                        let _ = writer.write_line(&serialized).await;
                    }
                });
            }
        })
    }

    fn steer_handle(&self) -> Option<SteerHandle> {
        let runtime = self.runtime.clone();
        let next_id = self.next_id.clone();
        Some(Arc::new(move |request: SteerRequest| -> SteerFuture {
            let runtime = runtime.clone();
            let next_id = next_id.clone();
            Box::pin(async move {
                let runtime = match runtime.try_lock() {
                    Ok(slot) => slot.clone(),
                    Err(_) => return SteerOutcome::Unavailable("codex adapter is busy".into()),
                };
                let Some(runtime) = runtime else {
                    return SteerOutcome::Unavailable("codex is not running".into());
                };
                let active = match runtime.active_turn.try_lock() {
                    Ok(active) => active.clone(),
                    Err(_) => return SteerOutcome::StaleTurn,
                };
                let Some(active) = active else {
                    return SteerOutcome::StaleTurn;
                };
                if active.thread_id != request.thread_id || active.turn != request.turn {
                    return SteerOutcome::StaleTurn;
                }
                let Some(native_turn_id) = active.native_turn_id else {
                    return SteerOutcome::StaleTurn;
                };
                let params = json!({
                    "threadId": active.native_thread_id,
                    "expectedTurnId": native_turn_id,
                    "input": [ { "type": "text", "text": request.text } ]
                });
                match request_on(
                    &runtime,
                    &next_id,
                    "turn/steer",
                    params,
                    Duration::from_secs(10),
                )
                .await
                {
                    Ok(_) => SteerOutcome::Delivered,
                    Err(error) => SteerOutcome::Unavailable(error.to_string()),
                }
            })
        }))
    }

    async fn list_models(
        &mut self,
        input: ModelListInput,
    ) -> Result<Vec<crate::models::ModelListing>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("model-list");
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        let mut models: Vec<crate::models::ModelListing> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({ "limit": 200 });
            if let Some(cursor) = cursor.as_ref() {
                params["cursor"] = json!(cursor);
            }
            let response = self.request(&runtime, "model/list", params).await?;
            if let Some(data) = response.get("data").and_then(Value::as_array) {
                for model in data {
                    if model
                        .get("hidden")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let slug = model
                        .get("model")
                        .or_else(|| model.get("id"))
                        .and_then(Value::as_str)
                        .filter(|slug| !slug.is_empty());
                    if let Some(slug) = slug {
                        if !models.iter().any(|known| known.id == slug) {
                            models.push(crate::models::ModelListing {
                                id: slug.to_string(),
                                efforts: model_efforts(model),
                                default_effort: model_default_effort(model),
                            });
                        }
                    }
                }
            }
            let next = response
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|next| !next.is_empty())
                .map(str::to_string);
            match next {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                _ => break,
            }
        }
        Ok(models)
    }

    async fn read_rate_limits(
        &mut self,
        auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::RateLimitInfo>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("rate-limits");
        let runtime = self.ensure_runtime(auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        let response = self
            .request(&runtime, "account/rateLimits/read", Value::Null)
            .await?;
        Ok(rate_limit_response_info(&response))
    }

    async fn read_account_usage(
        &mut self,
        auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::AccountUsageInfo>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("account-usage");
        let runtime = self.ensure_runtime(auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        let response = self
            .request(&runtime, "account/usage/read", Value::Null)
            .await?;
        Ok(account_usage_response_info(&response))
    }

    async fn consume_rate_limit_reset_credit(
        &mut self,
        auth_env: &[(String, String)],
        idempotency_key: &str,
        credit_id: Option<&str>,
    ) -> Result<crate::types::RateLimitResetCreditOutcome> {
        if idempotency_key.trim().is_empty() {
            anyhow::bail!("idempotency key must not be empty");
        }
        if credit_id.is_some_and(|id| id.trim().is_empty()) {
            anyhow::bail!("credit id must not be empty");
        }
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("reset-credit");
        let runtime = self.ensure_runtime(auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        let mut params = json!({ "idempotencyKey": idempotency_key });
        if let Some(credit_id) = credit_id {
            params["creditId"] = json!(credit_id);
        }
        let response = request_on(
            &runtime,
            &self.next_id,
            "account/rateLimitResetCredit/consume",
            params,
            Duration::from_secs(15),
        )
        .await?;
        let raw = response
            .get("outcome")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("codex reset-credit response carried no outcome"))?;
        crate::types::RateLimitResetCreditOutcome::parse(raw)
            .ok_or_else(|| anyhow::anyhow!("codex returned an unknown reset-credit outcome: {raw}"))
    }

    async fn fork_session(&mut self, input: ForkSessionInput) -> Result<Option<String>> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("native-fork");
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        let mut params = json!({
            "threadId": input.session.native_session_id,
            "cwd": input.cwd,
            "model": input.model,
            "excludeTurns": true,
        });
        if let Some(last_turn_id) = input.last_turn_id {
            params["lastTurnId"] = json!(last_turn_id);
        }
        let response = self
            .request_resuming_thread(&runtime, "thread/fork", params)
            .await?;
        let forked = response
            .pointer("/thread/id")
            .or_else(|| response.get("threadId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        match forked {
            Some(id) if !id.is_empty() => Ok(Some(id)),
            _ => anyhow::bail!("codex thread/fork did not return a thread id"),
        }
    }

    async fn revert_session(&mut self, input: RevertSessionInput) -> Result<bool> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("native-revert");
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        self.request_resuming_thread(
            &runtime,
            "thread/resume",
            json!({
                "threadId": input.session.native_session_id,
                "excludeTurns": true
            }),
        )
        .await?;
        self.request(
            &runtime,
            "thread/revert",
            json!({
                "threadId": input.session.native_session_id,
                "beforeTurnId": input.before_turn_id
            }),
        )
        .await?;
        Ok(true)
    }

    async fn archive_session(
        &mut self,
        native_session_id: &str,
        name: Option<&str>,
    ) -> Result<bool> {
        let runtime = self.runtime.lock().await.clone();
        let Some(runtime) = runtime else {
            // Nothing loaded here holds the writer lock; the caller can use
            // the Codex CLI against the same home instead.
            return Ok(false);
        };
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting("native-archive");
        self.ensure_initialized(&runtime).await?;
        if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
            // Naming is cosmetic: a Codex that refuses a name still archives.
            let _ = self.name_session(&runtime, native_session_id, name).await;
        }
        // Codex answers an already archived thread with an empty archive
        // list, so repeating the archive succeeds.
        self.request(
            &runtime,
            "thread/archive",
            json!({ "threadId": native_session_id }),
        )
        .await?;
        Ok(true)
    }

    async fn warm(&mut self, input: crate::adapters::WarmInput) -> Result<()> {
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        self.ensure_initialized(&runtime).await
    }

    fn set_late_event_sender(&mut self, sender: LateTurnEventSender) {
        self.late_events = Some(sender);
    }

    async fn start_turn(
        &mut self,
        input: TurnStartInput,
        session: Option<NativeSessionRef>,
        emit: TurnEventSender,
    ) -> Result<()> {
        let _turn_guard = AdapterTurnGuard::new(self.lifecycle.clone());
        self.lifecycle.starting(&input.thread_id);
        let suggestion_thread_id = input.thread_id.clone();
        let suggestion_turn = input.turn;
        let suggestion_prompt = input.prompt.clone();
        let suggestion_enabled = input.prompt_suggestions;
        let late_events = self.late_events.clone();
        self.latest_turn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(suggestion_thread_id.clone(), suggestion_turn);
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        self.lifecycle.turn_running(&input.thread_id);
        *runtime.current_emit.lock().await = Some(emit.clone());

        let (thread_id, rollout_path) = match session {
            Some(session) => {
                let params = json!({ "threadId": session.native_session_id, "excludeTurns": true });
                self.request_resuming_thread(&runtime, "thread/resume", params)
                    .await?;
                (session.native_session_id, session.rollout_path)
            }
            None => {
                let params = json!({ "cwd": input.cwd, "model": input.model });
                let started = self.request(&runtime, "thread/start", params).await?;
                let thread = started
                    .get("thread")
                    .and_then(|thread| thread.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let path = started
                    .get("thread")
                    .and_then(|thread| thread.get("path"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                match thread {
                    Some(thread) => (thread, path),
                    None => anyhow::bail!("codex app-server did not return a thread id"),
                }
            }
        };
        let _ = emit.send(TurnEvent::ProviderSession {
            native_session_id: thread_id.clone(),
            rollout_path: rollout_path.clone(),
        });

        // Register the session thread before turn/start, so a question that
        // arrives in the same burst as its response is not mistaken for a
        // child thread.
        *runtime.session_thread.lock().await = Some(thread_id.clone());
        let (approval_policy, sandbox_policy) = match input.permission_mode {
            PermissionMode::BypassPermissions => {
                ("never".to_string(), json!({ "type": "dangerFullAccess" }))
            }
            PermissionMode::Plan => (
                "on-request".to_string(),
                json!({ "type": "readOnly", "networkAccess": false }),
            ),
            _ => (
                "on-request".to_string(),
                json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false }),
            ),
        };
        let turn_input = codex_turn_input(&input.prompt)?;
        let mut turn_params = json!({
            "threadId": thread_id,
            "cwd": input.cwd,
            "model": input.model,
            "input": turn_input,
            "approvalPolicy": approval_policy,
            "sandboxPolicy": sandbox_policy,
            "approvalsReviewer": "user",
            "summary": "detailed"
        });
        if let Some(effort) = input
            .effort
            .as_deref()
            .filter(|effort| !crate::types::is_effort_clear(effort))
        {
            turn_params["effort"] = json!(effort);
        }
        let started = match self.request(&runtime, "turn/start", turn_params).await {
            Ok(started) => started,
            Err(error) => {
                self.retire_runtime().await;
                return Err(error);
            }
        };
        let turn_id = started
            .get("turn")
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                started
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        *runtime.active_turn.lock().await = Some(ActiveTurn {
            thread_id: input.thread_id.clone(),
            turn: input.turn,
            native_thread_id: thread_id.clone(),
            native_turn_id: turn_id.clone(),
        });
        if let Some(turn_id) = turn_id.as_ref() {
            let _ = emit.send(TurnEvent::ProviderTurnId {
                id: turn_id.clone(),
            });
        }

        let mut receiver = match self.notification_receiver.take() {
            Some(receiver) => receiver,
            None => anyhow::bail!("codex notification receiver missing"),
        };
        let mut turn_usage = CodexUsageAccumulator::default();
        let mut current_turn_id = turn_id.clone();
        let mut final_text = String::new();
        let mut latest_context_used: Option<i64> = None;
        let mut compaction_usage: HashMap<String, Option<i64>> = HashMap::new();
        let mut mcp_tool_names: HashMap<String, String> = HashMap::new();
        let result: Result<()> = loop {
            let (method, params) = match receiver.recv().await {
                Some(event) => event,
                None => break Err(anyhow::anyhow!("codex app-server connection closed")),
            };
            match method.as_str() {
                "turn/started" => {
                    let started_thread =
                        params.get("threadId").and_then(Value::as_str).unwrap_or("");
                    if started_thread == thread_id {
                        if let Some(id) = params
                            .get("turn")
                            .and_then(|turn| turn.get("id"))
                            .and_then(Value::as_str)
                        {
                            let _ = emit.send(TurnEvent::ProviderTurnId { id: id.to_string() });
                            current_turn_id = Some(id.to_string());
                            if let Some(active) = runtime.active_turn.lock().await.as_mut() {
                                if active.native_thread_id == started_thread {
                                    active.native_turn_id = Some(id.to_string());
                                }
                            }
                        }
                    }
                }
                "turn/completed" => {
                    let completed_thread =
                        params.get("threadId").and_then(Value::as_str).unwrap_or("");
                    if completed_thread == thread_id {
                        let turn = params.get("turn").cloned().unwrap_or(Value::Null);
                        let status = turn
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("completed");
                        let error = turn
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        if let Some(id) = turn.get("id").and_then(Value::as_str) {
                            current_turn_id = Some(id.to_string());
                            if let Some(active) = runtime.active_turn.lock().await.as_mut() {
                                if active.native_thread_id == completed_thread {
                                    active.native_turn_id = Some(id.to_string());
                                }
                            }
                        }
                        match status {
                            "completed" => {
                                let final_message = turn
                                    .get("items")
                                    .and_then(Value::as_array)
                                    .and_then(|items| {
                                        items.iter().rev().find(|item| {
                                            item.get("type").and_then(Value::as_str)
                                                == Some("agentMessage")
                                        })
                                    })
                                    .and_then(|item| item.get("text"))
                                    .and_then(Value::as_str)
                                    .map(str::to_string);
                                let text = final_message.unwrap_or_else(|| final_text.clone());
                                let _ = emit.send(TurnEvent::TurnCompleted {
                                    final_text: text,
                                    usage: turn_usage.finish(),
                                    native_session_id: Some(thread_id.clone()),
                                    rollout_path: rollout_path.clone(),
                                });
                                break Ok(());
                            }
                            "interrupted" => {
                                let reason = error;
                                let message = reason
                                    .clone()
                                    .unwrap_or_else(|| "turn interrupted".to_string());
                                let _ = emit.send(TurnEvent::TurnInterrupted { reason });
                                break Err(anyhow::anyhow!(message));
                            }
                            "failed" => {
                                let message =
                                    error.unwrap_or_else(|| "codex turn failed".to_string());
                                let _ = emit.send(TurnEvent::TurnFailed {
                                    error: message.clone(),
                                });
                                break Err(anyhow::anyhow!(message));
                            }
                            other => {
                                let message = format!("codex turn ended with status {other}");
                                let _ = emit.send(TurnEvent::TurnFailed {
                                    error: message.clone(),
                                });
                                break Err(anyhow::anyhow!(message));
                            }
                        }
                    }
                }
                "error" => {
                    let error_thread = params.get("threadId").and_then(Value::as_str).unwrap_or("");
                    if error_thread == thread_id {
                        if let Some((kind, message)) = retry_activity(&params) {
                            let _ = emit.send(TurnEvent::RetryActivity { kind, message });
                        }
                    }
                }
                "turn/failed" => {
                    let failed_thread =
                        params.get("threadId").and_then(Value::as_str).unwrap_or("");
                    if failed_thread == thread_id {
                        let error = params
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .or_else(|| params.get("error").and_then(Value::as_str))
                            .unwrap_or("codex turn failed");
                        let _ = emit.send(TurnEvent::TurnFailed {
                            error: error.to_string(),
                        });
                        break Err(anyhow::anyhow!("{error}"));
                    }
                }
                _ => {
                    self.handle_notification(
                        &method,
                        &params,
                        &emit,
                        &mut NotificationContext {
                            active_thread: &thread_id,
                            active_turn: current_turn_id.as_deref(),
                            turn_usage: &mut turn_usage,
                            final_text: &mut final_text,
                            latest_context_used: &mut latest_context_used,
                            compaction_usage: &mut compaction_usage,
                            mcp_tool_names: &mut mcp_tool_names,
                        },
                    );
                }
            }
        };
        self.notification_receiver = Some(receiver);
        *runtime.current_emit.lock().await = None;
        *runtime.active_turn.lock().await = None;
        if result.is_ok() && suggestion_enabled {
            if let (Some(late), Some(native_turn_id)) =
                (late_events, current_turn_id.clone())
            {
                let runtime = runtime.clone();
                let next_id = self.next_id.clone();
                let latest_turn = self.latest_turn.clone();
                let native_thread_id = thread_id.clone();
                tokio::spawn(async move {
                    let params = json!({
                        "threadId": native_thread_id,
                        "expectedTurnId": native_turn_id,
                        "turnTrigger": "automation",
                        "prompt": crate::prompt_suggestion::PROMPT_SUGGESTION_INSTRUCTION,
                        "effort": "low",
                    });
                    // Best effort: older Codex lacks thread/sample, and the
                    // server refuses a sample once the user sends again.
                    let Ok(response) = request_on(
                        &runtime,
                        &next_id,
                        "thread/sample",
                        params,
                        CODEX_SAMPLE_TIMEOUT,
                    )
                    .await
                    else {
                        return;
                    };
                    let Some(text) = response.get("text").and_then(Value::as_str) else {
                        return;
                    };
                    let Some(text) = crate::prompt_suggestion::offerable_prompt_suggestion(
                        text,
                        &suggestion_prompt,
                    ) else {
                        return;
                    };
                    let current = latest_turn
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .get(&suggestion_thread_id)
                        .copied()
                        == Some(suggestion_turn);
                    if current {
                        late(TurnEvent::PromptSuggestion { text });
                    }
                });
            }
        }
        result
    }

    async fn compact_session(
        &mut self,
        input: CompactSessionInput,
    ) -> Result<crate::adapters::CompactOutcome> {
        let runtime = self.ensure_runtime(&input.auth_env).await?;
        self.ensure_initialized(&runtime).await?;
        if runtime.active_turn.lock().await.is_some() {
            anyhow::bail!("cannot compact while a codex turn is running");
        }
        self.request_resuming_thread(
            &runtime,
            "thread/resume",
            json!({ "threadId": input.native_session_id, "excludeTurns": true }),
        )
        .await?;
        self.request(
            &runtime,
            "thread/compact/start",
            json!({ "threadId": input.native_session_id }),
        )
        .await?;
        let mut receiver = match self.notification_receiver.take() {
            Some(receiver) => receiver,
            None => anyhow::bail!("codex notification receiver missing"),
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let mut latest_context_used: Option<i64> = None;
        let mut before: Option<i64> = None;
        let mut after: Option<i64> = None;
        let result: Result<crate::adapters::CompactOutcome> = loop {
            let wait = tokio::time::timeout_at(deadline, receiver.recv()).await;
            let (method, params) = match wait {
                Ok(Some(event)) => event,
                Ok(None) => break Err(anyhow::anyhow!("codex app-server connection closed")),
                Err(_) => {
                    break Err(anyhow::anyhow!(
                        "codex compaction did not finish within 120 seconds"
                    ))
                }
            };
            let thread = params.get("threadId").and_then(Value::as_str).unwrap_or("");
            if thread != input.native_session_id {
                continue;
            }
            match method.as_str() {
                "turn/completed" => {
                    let status = params
                        .pointer("/turn/status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed");
                    let error = params
                        .pointer("/turn/error/message")
                        .and_then(Value::as_str);
                    match status {
                        "completed" => {
                            break Ok(crate::adapters::CompactOutcome {
                                compacted: true,
                                before,
                                after,
                            })
                        }
                        "interrupted" => {
                            break Err(anyhow::anyhow!("codex compaction was interrupted"))
                        }
                        "failed" => {
                            break Err(anyhow::anyhow!(
                                "{}",
                                error.unwrap_or("codex compaction failed")
                            ))
                        }
                        other => {
                            break Err(anyhow::anyhow!(
                                "codex compaction ended with status {other}"
                            ))
                        }
                    }
                }
                "turn/failed" => {
                    let error = params
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .or_else(|| params.get("error").and_then(Value::as_str))
                        .unwrap_or("codex compaction failed");
                    break Err(anyhow::anyhow!("{error}"));
                }
                "thread/tokenUsage/updated" => {
                    let breakdown = params
                        .pointer("/tokenUsage/last")
                        .unwrap_or_else(|| params.get("tokenUsage").unwrap_or(&Value::Null));
                    if let Some(tokens) = breakdown.get("totalTokens").and_then(Value::as_i64) {
                        latest_context_used = Some(tokens);
                    }
                }
                "item/started"
                    if params.pointer("/item/type").and_then(Value::as_str)
                        == Some("contextCompaction") =>
                {
                    before = latest_context_used;
                }
                "item/completed"
                    if params.pointer("/item/type").and_then(Value::as_str)
                        == Some("contextCompaction") =>
                {
                    after = latest_context_used;
                }
                "turn/started" | "item/started" | "item/completed" => {}
                _ => {}
            }
        };
        self.notification_receiver = Some(receiver);
        result
    }

    async fn dispose(&mut self) -> Result<()> {
        self.lifecycle.disposing();
        let runtime = self.runtime.lock().await.clone();
        if let Some(runtime) = runtime {
            let mut writer = runtime.writer.lock().await;
            let _ = writer.shutdown().await;
        }
        self.lifecycle.disposed();
        Ok(())
    }
}

fn rate_limit_window(value: Option<&Value>) -> Option<crate::types::RateLimitWindow> {
    let value = value?;
    let used = value.get("usedPercent")?;
    // The protocol sends an integer, but older servers can send a fraction.
    let used_percent = used
        .as_i64()
        .or_else(|| used.as_f64().map(|value| value.round() as i64))?;
    Some(crate::types::RateLimitWindow {
        used_percent,
        window_duration_mins: value.get("windowDurationMins").and_then(Value::as_i64),
        resets_at: value.get("resetsAt").and_then(Value::as_i64),
    })
}

fn rate_limit_amount(value: Option<&Value>) -> Option<String> {
    let amount = value?.as_str()?.trim();
    if amount == "unlimited"
        || (!amount.is_empty()
            && amount
                .chars()
                .all(|character| character.is_ascii_digit() || character == '.'))
    {
        Some(amount.to_string())
    } else {
        None
    }
}

fn rate_limit_spend(value: &Value) -> Option<crate::types::RateLimitSpend> {
    let spend = value.get("individualLimit")?;
    let unit = if spend.get("unit").and_then(Value::as_str) == Some("usd") {
        "usd"
    } else {
        "credit"
    };
    Some(crate::types::RateLimitSpend {
        unit: unit.to_string(),
        limit: rate_limit_amount(spend.get("limit"))?,
        used: rate_limit_amount(spend.get("used"))?,
        remaining_percent: spend
            .get("remainingPercent")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 100),
        resets_at: spend
            .get("resetsAt")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0),
        reached: value.get("spendControlReached").and_then(Value::as_bool),
    })
}

fn rate_limit_info(value: Option<&Value>) -> Option<crate::types::RateLimitInfo> {
    let value = value?;
    let credits = value.get("credits");
    let info = crate::types::RateLimitInfo {
        plan_type: value
            .get("planType")
            .and_then(Value::as_str)
            .or_else(|| value.get("limitName").and_then(Value::as_str))
            .map(str::to_string),
        primary: rate_limit_window(value.get("primary")),
        secondary: rate_limit_window(value.get("secondary")),
        credits_balance: credits
            .and_then(|credits| credits.get("balance"))
            .and_then(Value::as_str)
            .map(str::to_string),
        credits_unlimited: credits
            .and_then(|credits| credits.get("unlimited"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        windows: Vec::new(),
        spend: rate_limit_spend(value),
        local_usage: None,
        reset_credits: None,
        reported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    };
    (info.primary.is_some()
        || info.secondary.is_some()
        || info.credits_balance.is_some()
        || info.plan_type.is_some()
        || !info.windows.is_empty()
        || info.spend.is_some())
    .then_some(info)
}

/// Reads the member usage summary and daily buckets. A response with no
/// value in either place reads as None so the caller can say the account
/// reports nothing instead of painting zeros.
fn account_usage_response_info(response: &Value) -> Option<crate::types::AccountUsageInfo> {
    let summary = response.get("summary");
    let value = |key: &str| {
        summary
            .and_then(|summary| summary.get(key))
            .and_then(Value::as_i64)
    };
    let daily = response
        .get("dailyUsageBuckets")
        .and_then(Value::as_array)
        .map(|buckets| {
            buckets
                .iter()
                .filter_map(|bucket| {
                    let date = bucket.get("startDate").and_then(Value::as_str)?;
                    let tokens = bucket.get("tokens").and_then(Value::as_i64)?;
                    Some(crate::types::AccountUsageDay {
                        date: date.to_string(),
                        tokens,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let info = crate::types::AccountUsageInfo {
        lifetime_tokens: value("lifetimeTokens"),
        peak_daily_tokens: value("peakDailyTokens"),
        longest_turn_secs: value("longestRunningTurnSec"),
        current_streak_days: value("currentStreakDays"),
        longest_streak_days: value("longestStreakDays"),
        daily,
    };
    (info.lifetime_tokens.is_some()
        || info.peak_daily_tokens.is_some()
        || info.longest_turn_secs.is_some()
        || info.current_streak_days.is_some()
        || info.longest_streak_days.is_some()
        || !info.daily.is_empty())
    .then_some(info)
}

/// Banked reset credits from an `account/rateLimits/read` response. The list
/// can be capped by the backend, so `availableCount` is authoritative; detail
/// rows keep the available credits for the picker and the earliest expiry.
fn rate_limit_reset_credits(value: &Value) -> Option<crate::types::RateLimitResetCredits> {
    let summary = value.get("rateLimitResetCredits")?;
    if summary.is_null() {
        return None;
    }
    let available_count = summary
        .get("availableCount")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let credits = summary
        .get("credits")
        .and_then(Value::as_array)
        .map(|credits| {
            credits
                .iter()
                .filter(|credit| credit.get("status").and_then(Value::as_str) == Some("available"))
                .filter_map(|credit| {
                    let id = credit.get("id").and_then(Value::as_str)?.trim();
                    if id.is_empty() {
                        return None;
                    }
                    Some(crate::types::RateLimitResetCredit {
                        id: id.to_string(),
                        expires_at: credit
                            .get("expiresAt")
                            .and_then(Value::as_i64)
                            .filter(|stamp| *stamp > 0),
                        title: credit
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|title| !title.is_empty())
                            .map(str::to_string),
                        description: credit
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|description| !description.is_empty())
                            .map(str::to_string),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let next_expires_at = credits.iter().filter_map(|credit| credit.expires_at).min();
    Some(crate::types::RateLimitResetCredits {
        available_count,
        next_expires_at,
        credits,
    })
}

/// The read response carries both a default snapshot and per-limit snapshots.
/// Prefer the `codex` limit when present, then fall back to the default.
fn rate_limit_response_info(response: &Value) -> Option<crate::types::RateLimitInfo> {
    let reset_credits = rate_limit_reset_credits(response);
    let mut info = rate_limit_info(
        response
            .get("rateLimitsByLimitId")
            .and_then(|limits| limits.get("codex")),
    )
    .or_else(|| rate_limit_info(response.get("rateLimits")));
    if info.is_none() {
        // An explicit summary, including a zero count, replaces the stored
        // banked count. Only a missing or null summary stays absent.
        reset_credits.as_ref()?;
        info = Some(crate::types::RateLimitInfo {
            plan_type: None,
            primary: None,
            secondary: None,
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            reset_credits: None,
            local_usage: None,
            reported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        });
    }
    let mut info = info?;
    if info.reset_credits.is_none() {
        info.reset_credits = reset_credits;
    }
    Some(info)
}

#[cfg(test)]
mod hook_tests {
    use super::*;

    #[test]
    fn hook_warnings_strip_terminal_sequences_and_stay_readable() {
        let params = serde_json::json!({
            "threadId": "thread",
            "turnId": "turn",
            "run": {
                "id": "run",
                "eventName": "postToolUse",
                "source": "project",
                "status": "completed",
                "entries": [
                    {"kind": "warning", "text": "\u{1b}[31m[catellect]\u{1b}[0m hook failed\nsecond line"},
                    {"kind": "stop", "text": "not used"}
                ]
            }
        });
        assert_eq!(
            hook_notices(&params),
            vec!["postToolUse hook (project): [catellect] hook failed second line"]
        );
    }

    #[test]
    fn a_stopped_hook_reports_its_reason_after_a_warning() {
        let params = serde_json::json!({
            "run": {
                "id": "run",
                "eventName": "preToolUse",
                "status": "stopped",
                "entries": [
                    {"kind": "warning", "text": "careful"},
                    {"kind": "stop", "text": "\u{1b}[33mdenied\u{1b}[0m"}
                ]
            }
        });
        assert_eq!(
            hook_notices(&params),
            vec![
                "preToolUse hook: careful",
                "preToolUse hook stopped: denied"
            ]
        );
    }
}

#[cfg(test)]
mod reasoning_effort_tests {
    use super::*;

    #[test]
    fn item_effort_reads_the_new_and_legacy_keys() {
        let camel = serde_json::json!({ "reasoningEffort": "xhigh" });
        assert_eq!(item_reasoning_effort(&camel).as_deref(), Some("xhigh"));
        let snake = serde_json::json!({ "reasoning_effort": " persistent " });
        assert_eq!(item_reasoning_effort(&snake).as_deref(), Some("persistent"));
        assert!(item_reasoning_effort(&serde_json::json!({})).is_none());
        assert!(item_reasoning_effort(&serde_json::json!({ "reasoningEffort": "  " })).is_none());
    }

    #[test]
    fn item_effort_replaces_terminal_control_characters() {
        let hostile = serde_json::json!({ "reasoningEffort": "high\u{1b}[2J" });
        let effort = item_reasoning_effort(&hostile).expect("effort kept");
        assert!(
            !effort.contains('\u{1b}'),
            "raw escape survived: {effort:?}"
        );
        assert!(effort.starts_with("high"));
    }
}

#[cfg(test)]
mod rate_limit_tests {
    use super::*;

    #[test]
    fn rate_limit_notification_parses_windows_and_credits() {
        let value = serde_json::json!({
            "planType": "plus",
            "primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1_767_000_000},
            "secondary": {"usedPercent": 48, "windowDurationMins": 10_080, "resetsAt": null},
            "credits": {"hasCredits": true, "unlimited": false, "balance": "12.50"}
        });
        let info = rate_limit_info(Some(&value)).expect("parsed");
        assert_eq!(info.plan_type.as_deref(), Some("plus"));
        let primary = info.primary.expect("primary");
        assert_eq!(primary.used_percent, 12);
        assert_eq!(primary.window_duration_mins, Some(300));
        assert_eq!(primary.resets_at, Some(1_767_000_000));
        let secondary = info.secondary.expect("secondary");
        assert_eq!(secondary.used_percent, 48);
        assert_eq!(secondary.resets_at, None);
        assert_eq!(info.credits_balance.as_deref(), Some("12.50"));
        assert!(!info.credits_unlimited);
    }

    #[test]
    fn a_fractional_used_percent_is_rounded() {
        let value = serde_json::json!({"primary": {"usedPercent": 12.6}});
        let info = rate_limit_info(Some(&value)).expect("parsed");
        assert_eq!(info.primary.expect("primary").used_percent, 13);
    }

    #[test]
    fn gateway_spend_uses_usd_name_and_reached_state() {
        let response = serde_json::json!({
            "rateLimits": {
                "limitName": "Gateway",
                "individualLimit": {
                    "unit": "usd",
                    "limit": "25000",
                    "used": "8000",
                    "remainingPercent": 68,
                    "resetsAt": 1_767_000_000
                },
                "spendControlReached": true
            }
        });
        let info = rate_limit_response_info(&response).expect("parsed");
        assert_eq!(info.plan_type.as_deref(), Some("Gateway"));
        let spend = info.spend.expect("spend");
        assert_eq!(spend.unit, "usd");
        assert_eq!(spend.limit, "25000");
        assert_eq!(spend.used, "8000");
        assert_eq!(spend.remaining_percent, 68);
        assert_eq!(spend.resets_at, Some(1_767_000_000));
        assert_eq!(spend.reached, Some(true));
    }

    #[test]
    fn gateway_spend_defaults_to_credits_and_can_be_unlimited() {
        let value = serde_json::json!({
            "individualLimit": {
                "limit": "unlimited",
                "used": "12",
                "remainingPercent": 100,
                "resetsAt": 0
            }
        });
        let info = rate_limit_info(Some(&value)).expect("parsed");
        let spend = info.spend.expect("spend");
        assert_eq!(spend.unit, "credit");
        assert_eq!(spend.limit, "unlimited");
        assert_eq!(spend.used, "12");
        assert_eq!(spend.resets_at, None);
        assert_eq!(spend.reached, None);
    }

    #[test]
    fn account_usage_reads_the_summary_and_daily_buckets() {
        let response = serde_json::json!({
            "summary": {
                "lifetimeTokens": 1_234_567,
                "peakDailyTokens": 45_678,
                "longestRunningTurnSec": 754,
                "currentStreakDays": 3,
                "longestStreakDays": 12
            },
            "dailyUsageBuckets": [
                {"startDate": "2026-12-18", "tokens": 12_345},
                {"startDate": "2026-12-19", "tokens": 0},
                {"startDate": "2026-12-20", "tokens": 900}
            ]
        });
        let info = account_usage_response_info(&response).expect("parsed");
        assert_eq!(info.lifetime_tokens, Some(1_234_567));
        assert_eq!(info.peak_daily_tokens, Some(45_678));
        assert_eq!(info.longest_turn_secs, Some(754));
        assert_eq!(info.current_streak_days, Some(3));
        assert_eq!(info.longest_streak_days, Some(12));
        assert_eq!(info.daily.len(), 3);
        assert_eq!(info.daily[0].date, "2026-12-18");
        assert_eq!(info.daily[0].tokens, 12_345);
        assert_eq!(info.daily[2].tokens, 900);
    }

    #[test]
    fn empty_account_usage_payloads_are_ignored() {
        assert!(account_usage_response_info(&serde_json::json!({})).is_none());
        assert!(account_usage_response_info(&serde_json::json!({"summary": {}})).is_none());
        assert!(account_usage_response_info(&serde_json::json!(null)).is_none());
        let skips_bad_buckets = serde_json::json!({
            "dailyUsageBuckets": [
                {"startDate": "2026-12-20"},
                {"tokens": 5},
                {"startDate": "2026-12-19", "tokens": 7}
            ]
        });
        let info = account_usage_response_info(&skips_bad_buckets).expect("one good bucket");
        assert_eq!(info.daily.len(), 1);
        assert_eq!(info.daily[0].date, "2026-12-19");
    }

    #[test]
    fn empty_rate_limit_payloads_are_ignored() {
        assert!(rate_limit_info(None).is_none());
        assert!(rate_limit_info(Some(&serde_json::json!({}))).is_none());
        let unknown = serde_json::json!({"primary": {"windowDurationMins": 300}});
        assert!(rate_limit_info(Some(&unknown)).is_none());
    }

    #[test]
    fn rate_limit_response_reads_banked_reset_credits() {
        let response = serde_json::json!({
            "rateLimits": { "planType": "plus" },
            "rateLimitsByLimitId": { "codex": { "planType": "plus", "primary": { "usedPercent": 100 } } },
            "rateLimitResetCredits": {
                "availableCount": 2,
                "credits": [
                    {"id": "a", "status": "available", "expiresAt": 1_767_003_600},
                    {"id": "b", "status": "redeemed", "expiresAt": 1_767_000_000},
                    {"id": "c", "status": "available", "expiresAt": 1_767_007_200}
                ]
            }
        });
        let info = rate_limit_response_info(&response).expect("parsed");
        let credits = info.reset_credits.expect("reset credits");
        assert_eq!(credits.available_count, 2);
        assert_eq!(credits.next_expires_at, Some(1_767_003_600));
    }

    #[test]
    fn reset_credit_details_keep_only_available_rows_with_ids() {
        let response = serde_json::json!({
            "rateLimits": {},
            "rateLimitResetCredits": {
                "availableCount": 1,
                "credits": [
                    {
                        "id": "  earliest  ",
                        "status": "available",
                        "expiresAt": 1_767_003_600,
                        "title": "  Full reset  ",
                        "description": "  Reset your current usage limits  "
                    },
                    {"id": "spent", "status": "redeemed", "expiresAt": 1_767_000_000},
                    {"id": "pending", "status": "redeeming", "expiresAt": 1_767_004_000},
                    {"id": "  ", "status": "available", "expiresAt": 1_767_005_000},
                    {
                        "id": "never-expires",
                        "status": "available",
                        "expiresAt": 0,
                        "title": "   ",
                        "description": ""
                    }
                ]
            }
        });
        let info = rate_limit_response_info(&response).expect("parsed");
        let credits = info.reset_credits.expect("reset credits");
        assert_eq!(credits.available_count, 1);
        assert_eq!(credits.next_expires_at, Some(1_767_003_600));
        assert_eq!(credits.credits.len(), 2);
        assert_eq!(credits.credits[0].id, "earliest");
        assert_eq!(credits.credits[0].expires_at, Some(1_767_003_600));
        assert_eq!(credits.credits[0].title.as_deref(), Some("Full reset"));
        assert_eq!(
            credits.credits[0].description.as_deref(),
            Some("Reset your current usage limits")
        );
        assert_eq!(credits.credits[1].id, "never-expires");
        assert_eq!(credits.credits[1].expires_at, None);
        assert_eq!(credits.credits[1].title, None);
        assert_eq!(credits.credits[1].description, None);
    }

    #[test]
    fn reset_credit_outcomes_parse_the_codex_strings() {
        use crate::types::RateLimitResetCreditOutcome;
        assert_eq!(
            RateLimitResetCreditOutcome::parse("reset"),
            Some(RateLimitResetCreditOutcome::Reset)
        );
        assert_eq!(
            RateLimitResetCreditOutcome::parse("nothingToReset"),
            Some(RateLimitResetCreditOutcome::NothingToReset)
        );
        assert_eq!(
            RateLimitResetCreditOutcome::parse("noCredit"),
            Some(RateLimitResetCreditOutcome::NoCredit)
        );
        assert_eq!(
            RateLimitResetCreditOutcome::parse("alreadyRedeemed"),
            Some(RateLimitResetCreditOutcome::AlreadyRedeemed)
        );
        assert_eq!(RateLimitResetCreditOutcome::parse("unexpected"), None);
        assert_eq!(RateLimitResetCreditOutcome::parse(""), None);
        assert_eq!(
            serde_json::to_value(RateLimitResetCreditOutcome::NothingToReset).unwrap(),
            serde_json::json!("nothingToReset")
        );
    }

    #[test]
    fn a_reset_credit_summary_without_an_available_expiry_keeps_no_expiry() {
        let response = serde_json::json!({
            "rateLimits": {},
            "rateLimitResetCredits": {
                "availableCount": 1,
                "credits": [{"id": "a", "status": "redeemed", "expiresAt": 1_767_000_000}]
            }
        });
        let info = rate_limit_response_info(&response).expect("reset credits count");
        let credits = info.reset_credits.expect("reset credits");
        assert_eq!(credits.available_count, 1);
        assert_eq!(credits.next_expires_at, None);
    }

    #[test]
    fn an_empty_reset_credit_summary_without_a_snapshot_clears_the_banked_count() {
        let response = serde_json::json!({
            "rateLimits": {},
            "rateLimitResetCredits": { "availableCount": 0, "credits": [] }
        });
        let info = rate_limit_response_info(&response).expect("explicit zero summary");
        let credits = info.reset_credits.expect("reset credits");
        assert_eq!(credits.available_count, 0);
        assert_eq!(credits.next_expires_at, None);

        let missing = serde_json::json!({ "rateLimits": {} });
        assert!(
            rate_limit_response_info(&missing).is_none(),
            "a missing summary stays absent"
        );
        let null = serde_json::json!({ "rateLimits": {}, "rateLimitResetCredits": null });
        assert!(
            rate_limit_response_info(&null).is_none(),
            "a null summary stays absent"
        );
    }

    #[test]
    fn a_rate_limit_read_prefers_the_codex_snapshot() {
        let response = serde_json::json!({
            "rateLimits": { "planType": "plus", "primary": { "usedPercent": 12 } },
            "rateLimitsByLimitId": {
                "codex": { "planType": "pro", "primary": { "usedPercent": 34 } }
            }
        });
        let info = rate_limit_response_info(&response).expect("parsed");
        assert_eq!(info.plan_type.as_deref(), Some("pro"));
        assert_eq!(info.primary.expect("primary").used_percent, 34);
    }

    #[test]
    fn a_rate_limit_read_falls_back_to_the_default_snapshot() {
        let response = serde_json::json!({
            "rateLimits": { "planType": "plus", "primary": { "usedPercent": 12 } },
            "rateLimitsByLimitId": { "other": { "planType": "team" } }
        });
        let info = rate_limit_response_info(&response).expect("parsed");
        assert_eq!(info.plan_type.as_deref(), Some("plus"));
        assert_eq!(info.primary.expect("primary").used_percent, 12);
    }
}

#[cfg(test)]
mod tests {

    fn usage_update(total: [i64; 4], last: [i64; 4]) -> Value {
        json!({
            "total": {
                "inputTokens": total[0],
                "cachedInputTokens": total[1],
                "cacheWriteInputTokens": total[2],
                "outputTokens": total[3],
                "totalTokens": total[0] + total[3]
            },
            "last": {
                "inputTokens": last[0],
                "cachedInputTokens": last[1],
                "cacheWriteInputTokens": last[2],
                "outputTokens": last[3],
                "totalTokens": last[0] + last[3]
            },
            "modelContextWindow": 4096
        })
    }

    #[test]
    fn codex_usage_accumulates_every_response_in_a_turn() {
        let mut usage = CodexUsageAccumulator::default();
        let first = usage
            .record(&usage_update([1000, 400, 0, 100], [1000, 400, 0, 100]))
            .expect("the first response reports usage");
        assert_eq!(first.input_tokens, 600);
        assert_eq!(first.cache_read_tokens, 400);
        assert_eq!(first.output_tokens, 100);
        let turn = usage
            .record(&usage_update([1600, 700, 0, 250], [600, 300, 0, 150]))
            .expect("the second response reports usage");
        assert_eq!(turn.input_tokens, 900);
        assert_eq!(turn.cache_read_tokens, 700);
        assert_eq!(turn.output_tokens, 250);
        assert_eq!(turn.cache_creation_tokens, 0);
        assert_eq!(usage.finish().unwrap().output_tokens, 250);
    }

    #[test]
    fn a_regressed_total_falls_back_to_the_newest_response() {
        let mut usage = CodexUsageAccumulator::default();
        usage.record(&usage_update([2000, 800, 0, 400], [200, 80, 0, 40]));
        let turn = usage
            .record(&usage_update([100, 50, 0, 20], [100, 50, 0, 20]))
            .expect("the newest response reports usage");
        assert_eq!(turn.input_tokens, 170);
        assert_eq!(turn.cache_read_tokens, 130);
        assert_eq!(turn.output_tokens, 60);
    }

    #[test]
    fn cache_creation_accumulates_when_both_sides_report_it() {
        let mut usage = CodexUsageAccumulator::default();
        usage.record(&usage_update([100, 0, 10, 5], [100, 0, 10, 5]));
        let turn = usage
            .record(&usage_update([200, 50, 30, 15], [100, 50, 20, 10]))
            .expect("the second response reports usage");
        assert_eq!(turn.input_tokens, 150);
        assert_eq!(turn.cache_read_tokens, 50);
        assert_eq!(turn.cache_creation_tokens, 30);
        assert_eq!(turn.output_tokens, 15);
    }

    #[test]
    fn a_duplicate_snapshot_is_counted_once() {
        let mut usage = CodexUsageAccumulator::default();
        let first = usage_update([600, 500, 0, 70], [550, 500, 0, 20]);
        usage.record(&first);
        usage.record(&first);
        let turn = usage
            .record(&usage_update([1200, 1000, 0, 140], [600, 500, 0, 70]))
            .expect("the second response reports usage");
        assert_eq!(turn.input_tokens, 150);
        assert_eq!(turn.cache_read_tokens, 1000);
        assert_eq!(turn.output_tokens, 90);
    }

    #[test]
    fn an_unobserved_turn_reports_no_usage() {
        let mut usage = CodexUsageAccumulator::default();
        usage.record(&usage_update([1000, 0, 0, 100], [0, 0, 0, 0]));
        assert_eq!(usage.finish(), None);
    }

    use super::*;

    #[tokio::test]
    async fn a_changed_auth_signature_restarts_the_codex_runtime() {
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
        let mut adapter = CodexAdapter::new(spawner);
        let first = vec![("OPENAI_API_KEY".to_string(), "first".to_string())];
        let second = vec![("OPENAI_API_KEY".to_string(), "second".to_string())];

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
    }

    #[tokio::test]
    async fn a_failed_spawn_clears_the_runtime_signature() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let calls = Arc::new(AtomicUsize::new(0));
        let fail_next = Arc::new(AtomicBool::new(false));
        let peers: Arc<Mutex<Vec<(tokio::io::DuplexStream, tokio::io::DuplexStream)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let calls_for = calls.clone();
        let fail_for = fail_next.clone();
        let peers_for = peers.clone();
        let spawner: HalvesSpawner = Arc::new(move |_auth_env| {
            let call = calls_for.fetch_add(1, Ordering::SeqCst) + 1;
            if fail_for.load(Ordering::SeqCst) {
                anyhow::bail!("spawn failed {call}");
            }
            let (halves, server_read, server_write) = crate::adapters::duplex_halves(64 * 1024);
            peers_for.lock().unwrap().push((server_read, server_write));
            Ok(halves)
        });
        let mut adapter = CodexAdapter::new(spawner);
        let first = vec![
            (
                "BATON_INTERNAL_CODEX_PROFILE".to_string(),
                "work".to_string(),
            ),
            (
                "BATON_INTERNAL_CODEX_PROFILE_DIGEST".to_string(),
                "cbf29ce484222325".to_string(),
            ),
        ];
        let second = vec![
            (
                "BATON_INTERNAL_CODEX_PROFILE".to_string(),
                "other".to_string(),
            ),
            (
                "BATON_INTERNAL_CODEX_PROFILE_DIGEST".to_string(),
                "b90a7eabd017798e".to_string(),
            ),
        ];

        adapter.ensure_runtime(&first).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        fail_next.store(true, Ordering::SeqCst);
        let error = adapter
            .ensure_runtime(&second)
            .await
            .err()
            .expect("spawn fails");
        assert!(error.to_string().contains("spawn failed"), "{error}");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        fail_next.store(false, Ordering::SeqCst);
        adapter.ensure_runtime(&first).await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "restoring the previous profile respawns instead of reusing the shut-down runtime"
        );
        adapter.ensure_runtime(&first).await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "the restored runtime is stable"
        );

        let immediate_failure: HalvesSpawner = Arc::new(|_| anyhow::bail!("no child"));
        let mut adapter = CodexAdapter::new(immediate_failure);
        assert!(adapter.ensure_runtime(&first).await.is_err());
        assert!(
            adapter.ensure_runtime(&first).await.is_err(),
            "a failed spawn is never cached as a runtime"
        );
    }

    #[tokio::test]
    async fn codex_profile_runtime_respawns_when_the_profile_changes() {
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
        let mut adapter = CodexAdapter::new(spawner);
        let first = vec![
            (
                crate::config::BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
                "work".to_string(),
            ),
            (
                crate::config::BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV.to_string(),
                "b90a7eabd017798e".to_string(),
            ),
        ];
        let second = vec![
            (
                crate::config::BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
                "work".to_string(),
            ),
            (
                crate::config::BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV.to_string(),
                "0123456789abcdef".to_string(),
            ),
        ];
        adapter.ensure_runtime(&first).await.unwrap();
        adapter.ensure_runtime(&first).await.unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        adapter.ensure_runtime(&second).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "a changed profile digest respawns the app server"
        );
        adapter.ensure_runtime(&second).await.unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_upgraded_codex_cli_restarts_the_codex_runtime() {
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
        let identity = Arc::new(Mutex::new(Some("codex-1".to_string())));
        let identity_for = identity.clone();
        let mut adapter = CodexAdapter::with_identity(
            spawner,
            Arc::new(move || identity_for.lock().unwrap().clone()),
        );
        let auth = vec![("OPENAI_API_KEY".to_string(), "key".to_string())];

        adapter.ensure_runtime(&auth).await.unwrap();
        adapter.ensure_runtime(&auth).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            1,
            "a stable CLI identity reuses the runtime"
        );

        *identity.lock().unwrap() = Some("codex-2".to_string());
        adapter.ensure_runtime(&auth).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "an upgraded CLI respawns the app server"
        );
        adapter.ensure_runtime(&auth).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "the new CLI identity is stable"
        );

        *identity.lock().unwrap() = None;
        adapter.ensure_runtime(&auth).await.unwrap();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "an unreadable CLI identity keeps the live runtime"
        );
    }

    #[test]
    fn command_and_file_approvals_use_v2_decisions() {
        let params = json!({ "command": "cargo test" });
        let accept = approval_response(
            "item/commandExecution/requestApproval",
            &params,
            ApprovalDecision::Accept,
        );
        assert_eq!(accept["decision"], "accept");
        let always = approval_response(
            "item/fileChange/requestApproval",
            &params,
            ApprovalDecision::AcceptAlways,
        );
        assert_eq!(always["decision"], "acceptForSession");
        let deny = approval_response(
            "item/commandExecution/requestApproval",
            &params,
            ApprovalDecision::Deny,
        );
        assert_eq!(
            deny["decision"], "decline",
            "deny is not a v2 decision value"
        );
    }

    #[test]
    fn user_input_questions_keep_labels_custom_and_secret() {
        let params = json!({
            "questions": [
                {
                    "id": "schema_preference",
                    "header": "Fixture",
                    "question": "Strict schemas or UI flexibility?",
                    "isOther": true,
                    "isSecret": false,
                    "options": [
                        { "label": "Strict schemas", "description": "Tight validation" },
                        { "label": "UI flexibility", "description": "Looser validation" }
                    ]
                },
                {
                    "header": "Secret",
                    "question": "Token?",
                    "isOther": false,
                    "isSecret": true,
                    "options": [
                        { "label": "Use token", "description": "Continue with the token" }
                    ]
                }
            ]
        });
        let questions = question_prompts(&params);
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].id, "schema_preference");
        assert_eq!(questions[0].options[0].label, "Strict schemas");
        assert_eq!(questions[0].options[1].description, "Looser validation");
        assert!(questions[0].allow_custom);
        assert!(!questions[0].multi_select);
        assert!(!questions[1].allow_custom);
        assert!(questions[1].secret);
        assert_eq!(questions[1].id, "question-2");
    }

    #[test]
    fn user_input_response_resolves_a_stable_option_id() {
        let questions = vec![QuestionPrompt {
            id: "pick".into(),
            header: "One".into(),
            question: "Pick".into(),
            options: vec![QuestionOption::with_id("option-0", "Strict", "Tight")],
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        }];
        let answers = vec![QuestionAnswer {
            id: "pick".into(),
            answers: vec!["option-0".into()],
        }];
        let response = question_response(&questions, &answers);
        assert_eq!(
            response["answers"]["pick"]["answers"][0],
            "Strict \u{2014} Tight"
        );
    }

    #[test]
    fn file_markers_become_mention_inputs() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("notes.txt");
        std::fs::write(&file, "notes").unwrap();
        let prompt = format!("read this\n{}", crate::attachments::file_marker(&file));
        let input = codex_turn_input(&prompt).unwrap();
        assert_eq!(input[0]["type"], "text");
        assert_eq!(input[0]["text"], "read this");
        assert_eq!(input[1]["type"], "mention");
        assert_eq!(input[1]["name"], "notes.txt");
        assert_eq!(input[1]["path"], file.to_string_lossy().as_ref());
    }

    #[test]
    fn a_relative_file_marker_becomes_a_relative_mention() {
        let input = codex_turn_input("read\n[file: notes.txt]").unwrap();
        assert_eq!(input[0]["type"], "text");
        assert_eq!(input[0]["text"], "read");
        assert_eq!(input[1]["type"], "mention");
        assert_eq!(input[1]["name"], "notes.txt");
        assert_eq!(input[1]["path"], "notes.txt");
    }

    #[test]
    fn image_markers_become_local_image_inputs() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("shot.png");
        std::fs::write(&image, b"png").unwrap();
        let prompt = format!(
            "describe this\n{}",
            crate::attachments::image_marker(&image)
        );
        let input = codex_turn_input(&prompt).unwrap();
        assert_eq!(input[0]["type"], "text");
        assert_eq!(input[0]["text"], "describe this");
        assert_eq!(input[1]["type"], "localImage");
        assert_eq!(input[1]["path"], image.to_string_lossy().as_ref());
        assert!(codex_turn_input("[image: /missing.png]").is_err());
    }

    #[test]
    fn question_source_names_a_child_thread() {
        let params = json!({ "threadId": "child-thread" });
        assert_eq!(
            question_source(&params, Some("main-thread")),
            Some("child-thread".to_string())
        );
        assert_eq!(question_source(&params, Some("child-thread")), None);
        assert_eq!(
            question_source(&params, None),
            Some("child-thread".to_string())
        );
        assert_eq!(question_source(&json!({}), Some("main-thread")), None);
    }

    #[test]
    fn user_input_question_ids_keep_surrounding_whitespace() {
        let params = json!({
            "questions": [
                { "id": " choice ", "header": "One", "question": "Pick", "isOther": false }
            ]
        });
        let questions = question_prompts(&params);
        assert_eq!(questions[0].id, " choice ");
        assert!(
            questions[0].allow_custom,
            "an empty option list needs the custom row"
        );
    }

    #[test]
    fn user_input_response_maps_native_ids_and_custom_answers() {
        let questions = vec![
            QuestionPrompt {
                id: "first".into(),
                header: "One".into(),
                question: "Pick".into(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            },
            QuestionPrompt {
                id: "second".into(),
                header: "Two".into(),
                question: "Pick again".into(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            },
        ];
        let answers = vec![
            QuestionAnswer {
                id: "first".into(),
                answers: vec!["option one".into()],
            },
            QuestionAnswer {
                id: "second".into(),
                answers: vec!["custom answer".into()],
            },
        ];
        let response = question_response(&questions, &answers);
        assert_eq!(response["answers"]["first"]["answers"][0], "option one");
        assert_eq!(response["answers"]["second"]["answers"][0], "custom answer");
    }

    #[test]
    fn permissions_approval_returns_granted_profile_and_scope() {
        let params = json!({
            "permissions": {
                "network": { "enabled": true },
                "fileSystem": { "read": ["/tmp"], "write": [] }
            }
        });
        let accept = approval_response(
            "item/permissions/requestApproval",
            &params,
            ApprovalDecision::Accept,
        );
        assert_eq!(accept["permissions"], params["permissions"]);
        assert_eq!(accept["scope"], "turn");
        assert!(accept.get("decision").is_none());

        let always = approval_response(
            "item/permissions/requestApproval",
            &params,
            ApprovalDecision::AcceptAlways,
        );
        assert_eq!(always["scope"], "session");

        let deny = approval_response(
            "item/permissions/requestApproval",
            &params,
            ApprovalDecision::Deny,
        );
        assert_eq!(deny["permissions"], json!({}));
        assert_eq!(deny["scope"], "turn");
    }

    #[test]
    fn a_failed_command_appends_its_last_output_line() {
        assert_eq!(
            crate::adapters::detail_with_failure(
                "cargo test",
                true,
                Some("Compiling\nerror: boom\n")
            ),
            "cargo test | error: boom"
        );
        assert_eq!(
            crate::adapters::detail_with_failure("cargo test", false, Some("error: unrelated")),
            "cargo test"
        );
        assert_eq!(
            crate::adapters::detail_with_failure("cargo test", true, None),
            "cargo test"
        );
        assert_eq!(
            crate::adapters::detail_with_failure("cargo test", true, Some("   \n  ")),
            "cargo test"
        );
    }

    #[test]
    fn a_file_change_reports_a_reviewable_patch() {
        let changes = vec![
            json!({"path": "new.txt", "kind": {"type": "add"}, "diff": "one\ntwo\n"}),
            json!({"path": "old.txt", "kind": {"type": "delete"}, "diff": "gone\n"}),
            json!({"path": "edit.txt", "kind": {"type": "update"}, "diff": "@@ -1 +1 @@\n-a\n+b\n"}),
            json!({"path": "move.txt", "kind": {"type": "update", "move_path": "moved.txt"}, "diff": "@@ -1 +1 @@\n-a\n+b\n"}),
        ];
        let text = codex_file_patch(&changes).unwrap();
        assert!(
            text.contains("diff --git a/new.txt b/new.txt\nnew file mode 100644\n"),
            "{text}"
        );
        assert!(
            text.contains("+++ b/new.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n"),
            "{text}"
        );
        assert!(text.contains("deleted file mode 100644\n"), "{text}");
        assert!(text.contains("@@ -1,1 +0,0 @@\n-gone\n"), "{text}");
        assert!(
            text.contains("--- a/edit.txt\n+++ b/edit.txt\n@@ -1 +1 @@\n"),
            "{text}"
        );
        assert!(
            text.contains("rename from move.txt\nrename to moved.txt\n"),
            "{text}"
        );
    }

    #[test]
    fn a_file_change_names_a_creation_or_deletion() {
        let change = |kind: &str| json!({"path": "a.rs", "kind": {"type": kind}});
        assert_eq!(file_change_tool(&[change("add")]), "created");
        assert_eq!(file_change_tool(&[change("delete")]), "deleted");
        assert_eq!(file_change_tool(&[change("update")]), "edit");
        assert_eq!(file_change_tool(&[change("add"), change("update")]), "edit");
        assert_eq!(file_change_tool(&[]), "edit");
    }

    #[test]
    fn a_failed_command_sanitizes_and_caps_the_output_line() {
        let escaped =
            crate::adapters::detail_with_failure("run", true, Some("\u{1b}[31mboom\u{1b}[0m"));
        assert!(!escaped.contains('\u{1b}'), "{escaped}");
        assert!(escaped.ends_with("boom"), "{escaped}");
        let long = "x".repeat(400);
        let capped = crate::adapters::detail_with_failure("run", true, Some(&long));
        assert_eq!(capped.chars().count(), "run | ".chars().count() + 161);
        assert!(capped.ends_with('…'));
    }

    #[test]
    fn tool_arguments_render_keys_and_string_arrays_inline() {
        let detail = tool_arguments_detail(
            &json!({"query": "docs", "include": ["src/a.rs", "src/b.rs"], "limit": 5}),
            160,
        )
        .expect("detail");
        assert_eq!(
            detail,
            "include: [\"src/a.rs\",\"src/b.rs\"], limit: 5, query: docs"
        );
    }

    #[test]
    fn tool_arguments_skip_null_and_cap_one_long_value() {
        let long = format!("{}{}", "x".repeat(300), "");
        let detail =
            tool_arguments_detail(&json!({ "body": long, "empty": null }), 40).expect("detail");
        assert!(detail.starts_with("body: xxx"), "{detail}");
        assert!(detail.ends_with('…'), "{detail}");
        assert!(detail.chars().count() <= 41, "{detail}");
        assert!(!detail.contains("empty"), "{detail}");
    }

    #[test]
    fn tool_arguments_without_an_object_have_no_keyed_detail() {
        assert!(tool_arguments_detail(&json!({}), 160).is_none());
        assert!(tool_arguments_detail(&json!("plain"), 160).is_none());
        assert!(tool_arguments_detail(&json!({"only": null}), 160).is_none());
    }

    #[test]
    fn model_efforts_reads_camel_and_snake_levels_and_drops_invalid_entries() {
        let camel = json!({
            "supportedReasoningEfforts": [
                { "reasoningEffort": "low" },
                { "reasoningEffort": " HIGH " },
                { "reasoningEffort": "low" },
                { "reasoningEffort": "bad level" },
                { "description": "missing level" }
            ]
        });
        assert_eq!(model_efforts(&camel), vec!["low", "high"]);
        let snake = json!({
            "supported_reasoning_levels": [
                { "effort": "medium" },
                { "effort": "none" }
            ]
        });
        assert_eq!(model_efforts(&snake), vec!["medium", "none"]);
        assert!(model_efforts(&json!({ "model": "plain" })).is_empty());
        assert!(model_efforts(&json!({ "supportedReasoningEfforts": "low" })).is_empty());
    }
}
