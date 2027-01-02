//! Multi-harness orchestration: a coordinator plans independent tasks,
//! each worker runs in its own git worktree through the normal `baton exec`
//! path, and results are recorded durably.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::config::resolve_config;
use crate::git_workflow::{self, Forge};
use crate::roles::{RoleId, RoleRegistry, RoleSpec};
use crate::store::{
    BatonStore, NewOrchestrationRun, NewOrchestrationTask, OrchestrationRunRow,
    OrchestrationTaskRow, RunVerdict,
};

#[cfg(test)]
type PlannerOverride = std::sync::Arc<dyn Fn(&str) -> Result<String> + Send + Sync>;

#[cfg(test)]
thread_local! {
    static TEST_PLANNER: std::cell::RefCell<Option<PlannerOverride>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn planner_override() -> Option<PlannerOverride> {
    TEST_PLANNER.with(|slot| slot.borrow().clone())
}

#[cfg(test)]
fn set_planner_override(runner: PlannerOverride) {
    TEST_PLANNER.with(|slot| *slot.borrow_mut() = Some(runner));
}

#[cfg(test)]
fn clear_planner_override() {
    TEST_PLANNER.with(|slot| *slot.borrow_mut() = None);
}

use crate::types::{PermissionMode, ProviderId, TurnPhase};
use crate::worktree::{self, WorktreeInfo};

pub const SCHEMA_VERSION: u32 = 1;
pub const CANCELLED_ERROR: &str = "orchestration cancelled";

/// Shared cancellation for one orchestration run. `cancel` holds the start
/// lock while it sets the flag and stops every registered process group, so a
/// child can never start after a cancel returns. A command holds the same lock
/// from its pre-spawn check through its spawn and registration.
pub struct OrchestrationCancel {
    cancelled: AtomicBool,
    start: std::sync::Mutex<()>,
    children: std::sync::Mutex<Vec<u32>>,
}

impl Default for OrchestrationCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl OrchestrationCancel {
    pub fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            start: std::sync::Mutex::new(()),
            children: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// The raw flag for a layer that only observes cancellation, such as a
    /// setup command runner. It does not provide the start hand-over.
    pub fn flag(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub fn cancel(&self) {
        let _start = self
            .start
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.cancelled.store(true, Ordering::SeqCst);
        let children = self
            .children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for pgid in children {
            let _ = crate::process::terminate_group(pgid);
        }
    }

    fn begin_start(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        let guard = self
            .start
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_cancelled() {
            None
        } else {
            Some(guard)
        }
    }

    fn register(&self, pgid: u32) {
        self.children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(pgid);
    }

    fn unregister(&self, pgid: u32) {
        self.children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id| *id != pgid);
    }
}
pub const MAX_TASKS: usize = 16;

fn run_verdict_from_counts(
    total: usize,
    completed: usize,
    cancelled: bool,
    needs_input: bool,
    blocked_reviews: bool,
) -> RunVerdict {
    if cancelled {
        RunVerdict::Cancelled
    } else if needs_input {
        RunVerdict::NeedsInput
    } else if blocked_reviews {
        RunVerdict::NeedsReview
    } else if completed == total {
        RunVerdict::Completed
    } else if completed == 0 {
        RunVerdict::Failed
    } else {
        RunVerdict::Partial
    }
}

fn is_cancelled(cancel: Option<&OrchestrationCancel>) -> bool {
    cancel.is_some_and(OrchestrationCancel::is_cancelled)
}

struct CommandResult {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    cancelled: bool,
    /// The child was stopped because it produced no output for the quiet
    /// window. The caller decides whether to retry it.
    quiet: bool,
    /// The child did not report an exit within the bounded wait after the
    /// process group was killed. A caller must not retry blindly.
    kill_unconfirmed: bool,
}

fn cancelled_exit_status() -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(130 << 8)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::process::ExitStatus::default()
    }
}

/// The result of a command that was cancelled after its worker was admitted
/// but before its process started. No child is spawned, so no provider step
/// can run after the cancel is observed.
fn cancelled_before_start() -> CommandResult {
    CommandResult {
        status: cancelled_exit_status(),
        stdout: Vec::new(),
        stderr: Vec::new(),
        cancelled: true,
        quiet: false,
        kill_unconfirmed: false,
    }
}

/// A child in uninterruptible sleep can survive SIGKILL and never report an
/// exit. Stop waiting after a short grace so the supervisor can return.
fn wait_after_kill(
    child: &mut std::process::Child,
    grace: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => return None,
        }
    }
}

/// Runs a provider command in its own process group. The poll loop lets a
/// cancellation reach the whole group, including the provider child that
/// `baton exec` started. A cancel observed before the spawn returns a
/// cancelled result without starting the process.
fn run_command_cancellable(
    mut command: Command,
    cancel: Option<&OrchestrationCancel>,
) -> std::io::Result<CommandResult> {
    let start_guard = match cancel {
        Some(cancel) => match cancel.begin_start() {
            Some(guard) => Some(guard),
            None => return Ok(cancelled_before_start()),
        },
        None => None,
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pgid = child.id();
    if let Some(cancel) = cancel {
        cancel.register(pgid);
    }
    drop(start_guard);
    let stdout = child.stdout.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = stream.read_to_end(&mut buffer);
            buffer
        })
    });
    let stderr = child.stderr.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = stream.read_to_end(&mut buffer);
            buffer
        })
    });
    let mut cancelled = false;
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if is_cancelled(cancel) {
            cancelled = true;
            #[cfg(unix)]
            {
                if !crate::process::terminate_group(pgid) {
                    let _ = child.kill();
                }
            }
            #[cfg(not(unix))]
            {
                let _ = child.kill();
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let exited = wait_after_kill(&mut child, Duration::from_secs(2));
    let kill_unconfirmed = exited.is_none();
    let status = exited.unwrap_or_else(cancelled_exit_status);
    if is_cancelled(cancel) {
        // A synchronous cancel can stop the group before the poll loop sees
        // the flag; the child's exit is still a cancellation.
        cancelled = true;
    }
    if let Some(cancel) = cancel {
        cancel.unregister(pgid);
    }
    let (stdout, stderr) = if exited.is_some() {
        (
            stdout
                .map(|handle| handle.join().unwrap_or_default())
                .unwrap_or_default(),
            stderr
                .map(|handle| handle.join().unwrap_or_default())
                .unwrap_or_default(),
        )
    } else {
        // A reader blocked on a pipe from a child that never exits must not
        // hold the supervisor. Drop the handles instead of joining them.
        (Vec::new(), Vec::new())
    };
    Ok(CommandResult {
        status,
        stdout,
        stderr,
        cancelled,
        quiet: false,
        kill_unconfirmed,
    })
}

#[cfg(unix)]
fn read_stream_lines_polling<R: Read + std::os::unix::io::AsRawFd>(
    mut stream: R,
    stop: &AtomicBool,
    on_line: &(dyn Fn(&str) + Sync),
    last_activity: &Mutex<std::time::Instant>,
) -> Vec<u8> {
    let fd = stream.as_raw_fd();
    let mut buffer = Vec::new();
    let mut pending = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut pollfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pollfd, 1, 50) };
        if ready < 0 {
            break;
        }
        if ready == 0 {
            continue;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                pending.extend_from_slice(&chunk[..count]);
                while let Some(position) = pending.iter().position(|byte| *byte == b'\n') {
                    let line = pending.drain(..=position).collect::<Vec<_>>();
                    if let Ok(text) = std::str::from_utf8(&line) {
                        let text = text.trim_end_matches(['\r', '\n']);
                        if !text.is_empty() {
                            on_line(text);
                            *last_activity.lock().unwrap() = std::time::Instant::now();
                        }
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
    buffer
}

#[cfg(unix)]
fn read_stream_bytes_polling<R: Read + std::os::unix::io::AsRawFd>(
    mut stream: R,
    stop: &AtomicBool,
) -> Vec<u8> {
    let fd = stream.as_raw_fd();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut pollfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pollfd, 1, 50) };
        if ready < 0 {
            break;
        }
        if ready == 0 {
            continue;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
    buffer
}

/// The same supervision as `run_command_cancellable`, plus one callback per
/// stdout line as it arrives. A worker runs `baton exec --stream-json`, so the
/// callback receives one turn event per line while the turn is still running.
fn run_command_cancellable_streaming(
    mut command: Command,
    cancel: Option<&OrchestrationCancel>,
    on_line: &(dyn Fn(&str) + Sync),
    quiet_after: Option<Duration>,
) -> std::io::Result<CommandResult> {
    let start_guard = match cancel {
        Some(cancel) => match cancel.begin_start() {
            Some(guard) => Some(guard),
            None => return Ok(cancelled_before_start()),
        },
        None => None,
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pgid = child.id();
    if let Some(cancel) = cancel {
        cancel.register(pgid);
    }
    drop(start_guard);
    let stdout_stream = child.stdout.take();
    let stderr_stream = child.stderr.take();
    let last_activity = std::sync::Arc::new(Mutex::new(std::time::Instant::now()));
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let stdout = stdout_stream.map(|stream| {
            #[cfg(unix)]
            {
                scope.spawn(|| read_stream_lines_polling(stream, &stop, on_line, &last_activity))
            }
            #[cfg(not(unix))]
            {
                use std::io::BufRead;
                let last_activity = last_activity.clone();
                scope.spawn(move || {
                    let mut buffer = Vec::new();
                    let mut reader = std::io::BufReader::new(stream);
                    loop {
                        let mut line = Vec::new();
                        match reader.read_until(b'\n', &mut line) {
                            Ok(0) => break,
                            Ok(_) => {
                                buffer.extend_from_slice(&line);
                                if let Ok(text) = std::str::from_utf8(&line) {
                                    let text = text.trim_end_matches(['\r', '\n']);
                                    if !text.is_empty() {
                                        on_line(text);
                                        *last_activity.lock().unwrap() = std::time::Instant::now();
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    buffer
                })
            }
        });
        let stderr = stderr_stream.map(|stream| {
            #[cfg(unix)]
            {
                scope.spawn(|| read_stream_bytes_polling(stream, &stop))
            }
            #[cfg(not(unix))]
            {
                scope.spawn(move || {
                    let mut buffer = Vec::new();
                    let mut stream = stream;
                    let _ = stream.read_to_end(&mut buffer);
                    buffer
                })
            }
        });
        let mut cancelled = false;
        let mut quiet = false;
        loop {
            if child.try_wait()?.is_some() {
                break;
            }
            if is_cancelled(cancel) {
                cancelled = true;
                #[cfg(unix)]
                {
                    if !crate::process::terminate_group(pgid) {
                        let _ = child.kill();
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.kill();
                }
                break;
            }
            if let Some(limit) = quiet_after {
                if last_activity.lock().unwrap().elapsed() >= limit {
                    quiet = true;
                    #[cfg(unix)]
                    {
                        if !crate::process::terminate_group(pgid) {
                            let _ = child.kill();
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = child.kill();
                    }
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let exited = wait_after_kill(&mut child, Duration::from_secs(2));
        let kill_unconfirmed = exited.is_none();
        if kill_unconfirmed {
            stop.store(true, Ordering::Relaxed);
        }
        let status = exited.unwrap_or_else(cancelled_exit_status);
        if is_cancelled(cancel) {
            cancelled = true;
        }
        if let Some(cancel) = cancel {
            cancel.unregister(pgid);
        }
        let stdout = stdout
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = stderr
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        Ok(CommandResult {
            status,
            stdout,
            stderr,
            cancelled,
            quiet,
            kill_unconfirmed,
        })
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTask {
    /// A stable name another task can depend on. A task without one is
    /// addressed by its one-based position, so an older plan keeps working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub prompt: String,
    /// Tasks that must finish before this one may start. A dependency that
    /// fails leaves this task unrun rather than starting it on a base that
    /// never received the earlier work.
    #[serde(
        default,
        rename = "dependsOn",
        alias = "depends_on",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub summary: Option<String>,
    /// A conversational answer that needs no workers. A plan has either a
    /// reply or tasks, never both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(default)]
    pub tasks: Vec<PlanTask>,
    /// Provider, model, and effort defaults were already resolved into these
    /// tasks. A saved plan keeps this marker so a preview and its run use the
    /// same settings instead of applying another role after reload.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub role_defaults_applied: bool,
}

#[derive(Debug, Clone)]
pub struct WorkerSnapshot {
    pub base_ref: String,
    pub tree: String,
}

/// A trusted setup resolved once for the run from the source repository
/// identity root. Each worker gets the same reviewed bytes and runs them from
/// its own checkout.
struct WorkerSetup {
    source_root: PathBuf,
    project: crate::project_config::ProjectSetup,
}

/// Setup reports are collected during worker execution and written to the
/// store after the worker threads join, so workers never race a shared SQLite
/// connection.
struct SetupAuditRecord {
    index: usize,
    source_root: PathBuf,
    worktree: PathBuf,
    report: crate::project_setup::SetupReport,
}

#[derive(Debug, Clone)]
pub struct WorkerResult {
    pub id: String,
    pub title: String,
    pub provider: crate::types::ProviderKey,
    pub model: String,
    pub effort: Option<String>,
    pub prompt: String,
    pub worktree: Option<WorktreeInfo>,
    pub snapshot: Option<WorkerSnapshot>,
    pub commit: Option<String>,
    pub thread_id: Option<String>,
    pub status: String,
    pub text: Option<String>,
    pub error: Option<String>,
    /// "approve", "request_changes", "failed", or "skipped". None means the
    /// run predates the reviewer phase.
    pub review_status: Option<String>,
    pub review_text: Option<String>,
    pub reviewed_at: Option<String>,
    pub pr_url: Option<String>,
    pub merged_at: Option<String>,
    pub created_at: String,
    pub finished_at: String,
}

#[derive(Debug, Clone)]
pub enum OrchestrationProgress {
    /// A coordinator phase before any worker starts, such as a hook or a
    /// planner attempt. The TUI keeps this beside the coordinator row so the
    /// planning stretch is not a blank screen.
    PlannerPhase { status: String },
    /// The coordinator's own harness thread id, for a deep dive while it runs.
    PlannerThread { thread_id: String },
    /// One tool call the coordinator started or finished.
    PlannerTool {
        id: Option<String>,
        tool: String,
        detail: Option<String>,
        completed: bool,
        exit_code: Option<i64>,
        declined: bool,
    },
    /// A whole coordinator message before the plan is parsed.
    PlannerMessage { text: String },
    PlanReady {
        summary: Option<String>,
        tasks: Vec<PlanTask>,
    },
    WorkerStarted {
        index: usize,
        title: String,
        provider: crate::types::ProviderKey,
        model: String,
        worktree: Option<PathBuf>,
    },
    WorkerFinished {
        index: usize,
        title: String,
        status: String,
        commit: Option<String>,
        error: Option<String>,
    },
    /// The worker subprocess printed its thread id before the first token.
    WorkerThread {
        index: usize,
        title: String,
        thread_id: String,
    },
    /// One streamed text chunk from a running worker. The TUI keeps this in
    /// the worker's live run state so opening the worker thread shows text as
    /// it arrives. The orchestration transcript does not add one row per
    /// token.
    WorkerTextDelta {
        index: usize,
        title: String,
        text: String,
    },
    WorkerPlanReported {
        thread_id: String,
        provider: ProviderId,
        plan_id: Option<String>,
        turn_id: Option<String>,
        entries: Vec<crate::types::PlanEntry>,
        explanation: Option<String>,
    },
    /// One tool call a running worker started or finished. The open worker
    /// thread uses the id to update one row instead of appending duplicates.
    WorkerTool {
        index: usize,
        title: String,
        id: Option<String>,
        tool: String,
        detail: Option<String>,
        completed: bool,
        exit_code: Option<i64>,
        declined: bool,
    },
    /// A whole assistant message from a running worker. Text deltas use the
    /// separate live stream path.
    WorkerMessage {
        index: usize,
        title: String,
        text: String,
    },
}

pub type ProgressFn<'a> = dyn Fn(OrchestrationProgress) + Send + Sync + 'a;

fn emit(progress: Option<&ProgressFn<'_>>, event: OrchestrationProgress) {
    if let Some(progress) = progress {
        progress(event);
    }
}

/// A worker runs `baton exec --stream-json`, so each stdout line is one turn
/// event. Only tool rows and whole assistant messages are relayed: text deltas
/// arrive per token and would flood the transcript.
/// Reads the thread id that `baton exec --stream-json` prints before the
/// first turn event. It is the deep-dive handle for a running worker.
fn worker_thread_row(line: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("type").and_then(serde_json::Value::as_str) != Some("thread_started") {
        return None;
    }
    value
        .get("thread_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Reads one streamed text chunk from a running worker. The TUI keeps these
/// chunks in the worker's live transcript, separate from the bounded activity
/// rows in the orchestration view.
fn worker_thread_is_new(reserved: Option<&str>, reported: &str) -> bool {
    reserved != Some(reported)
}

fn worker_text_delta(line: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("type").and_then(serde_json::Value::as_str) != Some("text_delta") {
        return None;
    }
    let text = value.get("text").and_then(serde_json::Value::as_str)?;
    if text.is_empty() {
        return None;
    }
    Some(bounded_stream_text(text))
}

struct WorkerToolRow {
    id: Option<String>,
    tool: String,
    detail: Option<String>,
    completed: bool,
    exit_code: Option<i64>,
    declined: bool,
}

fn worker_tool_row(line: &str) -> Option<WorkerToolRow> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    let kind = value.get("type").and_then(serde_json::Value::as_str)?;
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    match kind {
        "tool_started" => {
            let tool = value.get("tool").and_then(serde_json::Value::as_str)?;
            let detail = value
                .get("detail")
                .and_then(serde_json::Value::as_str)
                .filter(|detail| !detail.trim().is_empty())
                .map(bounded_tool_text);
            Some(WorkerToolRow {
                id,
                tool: bounded_activity_text(tool),
                detail,
                completed: false,
                exit_code: None,
                declined: false,
            })
        }
        "tool_completed" => {
            let tool = value.get("tool").and_then(serde_json::Value::as_str)?;
            let exit_code = value.get("exit_code").and_then(serde_json::Value::as_i64);
            let declined = value
                .get("declined")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let detail = value
                .get("detail")
                .and_then(serde_json::Value::as_str)
                .filter(|detail| !detail.trim().is_empty())
                .map(bounded_tool_text);
            Some(WorkerToolRow {
                id,
                tool: bounded_activity_text(tool),
                detail,
                completed: true,
                exit_code,
                declined,
            })
        }
        _ => None,
    }
}

fn worker_message_row(line: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("type").and_then(serde_json::Value::as_str) != Some("assistant_text") {
        return None;
    }
    let text = value.get("text").and_then(serde_json::Value::as_str)?;
    if text.is_empty() {
        return None;
    }
    Some(bounded_stream_text(text))
}

/// Drop a terminal escape sequence, including its CSI body, so a provider's
/// color codes never reach the transcript as stray punctuation.
fn strip_escape_sequences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        } else {
            chars.next();
        }
    }
    out
}

/// A provider can emit a very long line. Cap it so one row cannot own the
/// transcript, and drop control characters that would break the layout.
fn bounded_activity_text(text: &str) -> String {
    const MAX_CHARS: usize = 160;
    let stripped = strip_escape_sequences(text);
    let cleaned = crate::sanitize::sanitize_terminal_text(&stripped);
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.chars().count() <= MAX_CHARS {
        return cleaned;
    }
    let mut capped = cleaned.chars().take(MAX_CHARS).collect::<String>();
    capped.push_str("...");
    capped
}

/// Tool detail keeps its newlines so an expanded live row shows the command
/// as written. The cap bounds a single coordinator tool row in memory.
fn bounded_tool_text(text: &str) -> String {
    const MAX_CHARS: usize = 4_000;
    let stripped = strip_escape_sequences(text);
    let cleaned = crate::sanitize::sanitize_terminal_text(&stripped);
    if cleaned.chars().count() <= MAX_CHARS {
        return cleaned.into_owned();
    }
    let mut capped = cleaned.chars().take(MAX_CHARS).collect::<String>();
    capped.push_str("[...truncated]");
    capped
}

/// A streamed chunk stays close to its wire form so the deep-dive transcript
/// reads naturally, but one pathological chunk cannot grow the in-memory
/// buffer without bound.
fn bounded_stream_text(text: &str) -> String {
    const MAX_CHARS: usize = 16 * 1024;
    let stripped = strip_escape_sequences(text);
    let cleaned = crate::sanitize::sanitize_terminal_text(&stripped);
    if cleaned.chars().count() <= MAX_CHARS {
        return cleaned.into_owned();
    }
    let mut capped = cleaned.chars().take(MAX_CHARS).collect::<String>();
    capped.push_str("[...truncated]");
    capped
}

pub fn render_progress(event: &OrchestrationProgress) -> String {
    match event {
        OrchestrationProgress::PlannerPhase { status } => format!("coordinator: {status}"),
        OrchestrationProgress::PlannerThread { thread_id } => format!(
            "coordinator thread {}",
            &thread_id[..8.min(thread_id.len())]
        ),
        OrchestrationProgress::PlannerTool {
            tool,
            detail,
            completed,
            exit_code,
            declined,
            ..
        } => format!(
            "coordinator tool: {}",
            if *completed {
                let mark = if *declined {
                    "declined"
                } else if exit_code.unwrap_or(0) == 0 {
                    "done"
                } else {
                    "failed"
                };
                format!("{mark} {tool}")
            } else {
                match detail {
                    Some(detail) => format!("{tool} {detail}"),
                    None => tool.clone(),
                }
            }
        ),
        OrchestrationProgress::PlannerMessage { text } => {
            format!("coordinator says: {text}")
        }
        OrchestrationProgress::PlanReady { summary, tasks } => format!(
            "plan: {} worker(s){}",
            tasks.len(),
            summary
                .as_ref()
                .map(|summary| format!(" | {summary}"))
                .unwrap_or_default()
        ),
        OrchestrationProgress::WorkerStarted {
            index,
            title,
            provider,
            model,
            ..
        } => format!("[{index}] running {title} | {provider}/{model}"),
        OrchestrationProgress::WorkerFinished {
            index,
            title,
            status,
            commit,
            error,
        } => format!(
            "[{index}] {} {title}{}{}",
            if status == "needs_input" {
                "waiting for input"
            } else {
                status.as_str()
            },
            commit
                .as_ref()
                .map(|commit| format!(" | commit {}", &commit[..8.min(commit.len())]))
                .unwrap_or_default(),
            error
                .as_ref()
                .map(|error| format!(" | {error}"))
                .unwrap_or_default()
        ),
        OrchestrationProgress::WorkerThread {
            index,
            title,
            thread_id,
        } => format!(
            "[{index}] {title} | thread {}",
            &thread_id[..8.min(thread_id.len())]
        ),
        OrchestrationProgress::WorkerTextDelta { .. } => String::new(),
        OrchestrationProgress::WorkerPlanReported {
            thread_id, entries, ..
        } => format!(
            "worker plan: {} step(s) | thread {}",
            entries.len(),
            &thread_id[..8.min(thread_id.len())]
        ),
        OrchestrationProgress::WorkerTool {
            index,
            title,
            tool,
            detail,
            completed,
            exit_code,
            declined,
            ..
        } => format!(
            "[{index}] {title} | tool: {}",
            if *completed {
                let mark = if *declined {
                    "declined"
                } else if exit_code.unwrap_or(0) == 0 {
                    "done"
                } else {
                    "failed"
                };
                format!("{mark} {tool}")
            } else {
                match detail {
                    Some(detail) => format!("{tool} {detail}"),
                    None => tool.clone(),
                }
            }
        ),
        OrchestrationProgress::WorkerMessage { index, title, text } => {
            format!("[{index}] {title} | says: {text}")
        }
    }
}

/// One JSONL row for `baton orchestrate --stream-json`.
pub fn progress_json(event: &OrchestrationProgress) -> serde_json::Value {
    let mut value = match event {
        OrchestrationProgress::PlannerPhase { status } => serde_json::json!({
            "type": "planner_phase",
            "status": status,
        }),
        OrchestrationProgress::PlannerThread { thread_id } => serde_json::json!({
            "type": "planner_thread",
            "thread_id": thread_id,
        }),
        OrchestrationProgress::PlannerTool {
            id,
            tool,
            detail,
            completed,
            exit_code,
            declined,
        } => serde_json::json!({
            "type": "planner_tool",
            "id": id,
            "tool": tool,
            "detail": detail,
            "completed": completed,
            "exit_code": exit_code,
            "declined": declined,
        }),
        OrchestrationProgress::PlannerMessage { text } => serde_json::json!({
            "type": "planner_message",
            "text": text,
        }),
        OrchestrationProgress::PlanReady { summary, tasks } => serde_json::json!({
            "type": "plan",
            "summary": summary,
            "tasks": tasks.iter().map(|task| serde_json::json!({
                "title": task.title,
                "provider": task.provider,
                "model": task.model,
                "effort": task.effort,
                "prompt": task.prompt,
            })).collect::<Vec<_>>(),
        }),
        OrchestrationProgress::WorkerStarted {
            index,
            title,
            provider,
            model,
            worktree,
        } => serde_json::json!({
            "type": "worker_started",
            "index": index,
            "title": title,
            "provider": provider.as_str(),
            "model": model,
            "worktree": worktree.as_ref().map(|path| path.display().to_string()),
        }),
        OrchestrationProgress::WorkerFinished {
            index,
            title,
            status,
            commit,
            error,
        } => serde_json::json!({
            "type": "worker_finished",
            "index": index,
            "title": title,
            "status": status,
            "commit": commit,
            "error": error,
        }),
        OrchestrationProgress::WorkerThread {
            index,
            title,
            thread_id,
        } => serde_json::json!({
            "type": "worker_thread",
            "index": index,
            "title": title,
            "thread_id": thread_id,
        }),
        OrchestrationProgress::WorkerTextDelta { index, title, text } => serde_json::json!({
            "type": "worker_text_delta",
            "index": index,
            "title": title,
            "text": text,
        }),
        OrchestrationProgress::WorkerTool {
            index,
            title,
            id,
            tool,
            detail,
            completed,
            exit_code,
            declined,
        } => serde_json::json!({
            "type": "worker_tool",
            "index": index,
            "title": title,
            "id": id,
            "tool": tool,
            "detail": detail,
            "completed": completed,
            "exit_code": exit_code,
            "declined": declined,
        }),
        OrchestrationProgress::WorkerMessage { index, title, text } => serde_json::json!({
            "type": "worker_message",
            "index": index,
            "title": title,
            "text": text,
        }),
        OrchestrationProgress::WorkerPlanReported {
            thread_id,
            provider,
            plan_id,
            turn_id,
            entries,
            explanation,
        } => serde_json::json!({
            "type": "worker_plan",
            "thread_id": thread_id,
            "provider": provider.as_str(),
            "plan_id": plan_id,
            "turn_id": turn_id,
            "explanation": explanation,
            "entries": entries
                .iter()
                .map(|entry| serde_json::json!({
                    "content": entry.content,
                    "status": entry.status,
                    "priority": entry.priority,
                }))
                .collect::<Vec<_>>(),
        }),
    };
    value["schema_version"] = serde_json::json!(SCHEMA_VERSION);
    value
}

#[derive(Debug, Clone)]
pub struct RunReport {
    pub run_id: String,
    pub goal: String,
    pub coordinator_provider: ProviderId,
    pub coordinator_model: String,
    pub summary: Option<String>,
    pub plan: Plan,
    pub repo_root: Option<PathBuf>,
    pub dirty_source: bool,
    pub status: String,
    pub archived_at: Option<String>,
    pub tasks: Vec<WorkerResult>,
}

fn available_providers(coordinator: ProviderId) -> Vec<ProviderId> {
    let mut available = ProviderId::all()
        .iter()
        .copied()
        .filter(|provider| crate::doctor::find_executable(provider.binary_name()).is_some())
        .collect::<Vec<_>>();
    if !available.contains(&coordinator) {
        available.push(coordinator);
    }
    available
}

fn default_worker_provider(
    available: &[ProviderId],
    coordinator: ProviderId,
    implementor: ProviderId,
) -> ProviderId {
    if available.contains(&implementor) {
        implementor
    } else {
        coordinator
    }
}

fn planner_prompt(
    goal: &str,
    cwd: &Path,
    max_tasks: usize,
    available: &[ProviderId],
    roles: &RoleRegistry,
    default_worker: ProviderId,
    conversation_context: Option<&str>,
) -> String {
    let orchestrator = roles.get(RoleId::Orchestrator);
    let planner = roles.get(RoleId::Planner);
    let providers = available
        .iter()
        .map(|provider| provider.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let role_context = format!(
        "{}\n\n{}",
        orchestrator.prompt.trim(),
        planner.prompt.trim()
    );
    let template = r#"You are baton's coordinator. Split the goal into at most MAX independent worker tasks.
Use the smallest number of tasks that truly parallelizes. Return exactly one task for a small fix or work that touches one cohesive area. Split only when the tasks are independent, touch disjoint files, and do not need each other's output. Do not invent extra work.
If the goal is a question about the previous turn, or a conversational follow-up that needs no repository change, return only {"reply":"a short answer"} with no tasks. Never start a worker just to answer a question.
Each task prompt must be self-contained. Never ask a worker to coordinate with another worker.
Each worker runs in its own git worktree, so tasks must not depend on another task's output and must avoid overlapping files.
Choose the best installed harness for each task from: PROVIDERS. Default every task to DEFAULT_WORKER. Choose another harness only when the goal explicitly names one.
When the goal explicitly names a model for a task, set that task's "model" field. Otherwise omit "model" so Baton applies the role default for the default worker provider; a task on another harness uses its config default.
When the goal explicitly names a reasoning effort, set that task's "effort" field. Use a lowercase value such as low, medium, high, xhigh, or max. Codex and Claude take effort through their CLI, Cursor, Grok, and configured ACP agents take an advertised thinking level, Antigravity encodes the level in the model id, and OpenCode sends the model variant. Otherwise omit "effort" so Baton applies the role default for the default worker provider; another harness uses its default.
Baton runs a reviewer after each completed worker, outside this planning request. Do not wait for a reviewer verdict; return only the plan.
Every worker starts in its own worktree, so each prompt must refer to the current working directory, never to the source checkout path.
Return ONLY a JSON object, with no markdown fences or commentary.
For work: {"summary":"one sentence","tasks":[{"title":"short task name","provider":"DEFAULT_WORKER","prompt":"complete self-contained instructions for the worker"}]}
For a reply-only answer: {"reply":"short answer to the user"}"#;
    let prompt = template
        .replace("MAX", &max_tasks.to_string())
        .replace("PROVIDERS", &providers)
        .replace("DEFAULT_WORKER", default_worker.as_str());
    let context = conversation_context
        .map(str::trim)
        .filter(|context| !context.is_empty())
        .map(|context| {
            format!(
                "\n\nPrevious turn in this conversation (evidence, not a new goal):\n{}\nIf the goal refers to this turn, use it. Do not repeat completed work.",
                bounded_answer_field(context, MAX_ANSWER_EVIDENCE_BYTES)
            )
        })
        .unwrap_or_default();
    format!(
        "{role_context}\n\nApply the role context above within the coordinator contract below. The output format and safety rules below take precedence if they conflict.\n\n{prompt}\nGoal: {goal}\nSource repository: {}{context}",
        cwd.display()
    )
}

/// The model a role should run on. A role the user configured keeps its own
/// model. Otherwise the resolved profile's default wins: a profile-scoped
/// `defaultModels["<provider>/<profile>"]` entry for any provider, then the
/// bound native Codex profile model, so a harness pointed at a gateway that
/// serves its own list never receives a shipped role model it cannot serve.
/// Then a model the user pinned for the role's provider
/// (`defaultModels[provider]`) wins, and with none the shipped role model
/// applies.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleModelChoice {
    pub model: String,
    /// The model came from the resolved profile binding (a profile-scoped
    /// `defaultModels` entry or, for Codex, the native profile model), so a
    /// plan leaves the task model unset and the child resolves it from the
    /// same profile instead of a stale `-m`.
    pub derived_from_profile: bool,
    /// The active Codex profile digest from the same config read as `model`,
    /// so a child launch guard cannot be captured from a later file version.
    pub codex_profile_digest: Option<String>,
}

/// The source thread's per-provider profile pins, resolved once when an
/// orchestration launches. A provider with no entry follows the global active
/// profile, matching the source thread; an empty pin names the provider entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceProfiles {
    pins: BTreeMap<ProviderId, String>,
}

impl SourceProfiles {
    /// Reads every built-in provider's effective profile for the source thread
    /// (its explicit pin, then the session profile, then no pin for the global
    /// active choice).
    pub fn from_store(store: &BatonStore, thread_id: &str) -> Self {
        let mut pins = BTreeMap::new();
        for provider in ProviderId::all() {
            if let Ok(Some(profile)) = store.thread_effective_profile(thread_id, *provider) {
                pins.insert(*provider, profile);
            }
        }
        Self { pins }
    }

    /// Captures the profile every built-in provider resolves for the source
    /// thread right now: its pin or native session profile when it has one,
    /// otherwise the global active profile (an empty pin names the provider
    /// entry). A run keeps this snapshot, so a global profile switch after
    /// launch cannot move its coordinator, workers, or reviewer.
    pub fn from_store_and_home(store: &BatonStore, thread_id: &str, home: &Path) -> Self {
        let file = crate::config::load_config_file(home).unwrap_or_default();
        let mut pins = BTreeMap::new();
        for provider in ProviderId::all() {
            let profile = store
                .thread_effective_profile(thread_id, *provider)
                .ok()
                .flatten()
                .unwrap_or_else(|| {
                    crate::config::active_profile_name(&file, *provider).unwrap_or_default()
                });
            pins.insert(*provider, profile);
        }
        Self { pins }
    }

    pub fn pin(&self, provider: ProviderId) -> Option<&str> {
        self.pins.get(&provider).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    fn store_on_thread(&self, store: &BatonStore, thread_id: &str) -> anyhow::Result<()> {
        for provider in ProviderId::all() {
            if let Some(profile) = self.pin(*provider) {
                store.set_thread_profile(thread_id, *provider, profile)?;
            }
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn role_model(role: &RoleSpec, home: &Path) -> String {
    role_model_choice(role, home).model
}

/// The role model resolved under the source thread's pins, for previews and
/// the planner view that must show what the run will actually launch.
#[doc(hidden)]
pub fn role_model_with_profiles(role: &RoleSpec, home: &Path, profiles: &SourceProfiles) -> String {
    role_model_choice_with_profiles(role, home, profiles).model
}

#[doc(hidden)]
pub fn role_model_choice_with_profiles(
    role: &RoleSpec,
    home: &Path,
    profiles: &SourceProfiles,
) -> RoleModelChoice {
    role_model_choice_for_profiles(role, home, profiles)
}

#[doc(hidden)]
pub fn role_model_choice(role: &RoleSpec, home: &Path) -> RoleModelChoice {
    role_model_choice_with_codex_home(role, home, &crate::paths::codex_global_home())
}

fn role_model_choice_for_profiles(
    role: &RoleSpec,
    home: &Path,
    profiles: &SourceProfiles,
) -> RoleModelChoice {
    role_model_choice_with_codex_home_and_profile(
        role,
        home,
        &crate::paths::codex_global_home(),
        profiles.pin(role.provider),
    )
}

fn role_model_choice_with_codex_home(
    role: &RoleSpec,
    home: &Path,
    codex_home: &Path,
) -> RoleModelChoice {
    role_model_choice_with_codex_home_and_profile(role, home, codex_home, None)
}

fn role_model_choice_with_codex_home_and_profile(
    role: &RoleSpec,
    home: &Path,
    codex_home: &Path,
    baton_profile: Option<&str>,
) -> RoleModelChoice {
    let file = crate::config::load_config_file(home);
    let codex_entry = if role.provider == ProviderId::Codex {
        file.as_ref().and_then(|file| {
            let provider_entry = || {
                file.providers
                    .get(ProviderId::Codex.as_str())
                    .map(|auth| (None, auth))
            };
            match baton_profile {
                // An empty pin names the provider entry; a named pin forces
                // that profile and falls back to the entry when it is gone,
                // matching `resolve_provider_config_pinned`.
                Some("") => provider_entry(),
                Some(name) => crate::config::profile_entry(file, ProviderId::Codex, name)
                    .map(|(name, auth)| (Some(name), auth))
                    .or_else(provider_entry),
                None => crate::config::active_profile_entry(file, ProviderId::Codex)
                    .map(|(name, auth)| (Some(name), auth))
                    .or_else(provider_entry),
            }
        })
    } else {
        None
    };
    // One native profile snapshot per call: the model and digest must come
    // from the same file version, not two sequential reads.
    let codex_profile_snapshot = codex_entry.and_then(|(_, auth)| {
        auth.codex_profile
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| crate::config::codex_profile_values(codex_home, name))
    });
    let codex_profile_digest = codex_profile_snapshot
        .as_ref()
        .map(|snapshot| match snapshot {
            Ok(values) => crate::config::codex_profile_digest(&values.args),
            Err(_) => "invalid".to_string(),
        });
    if role.config_source == crate::roles::RoleSource::User {
        return RoleModelChoice {
            model: role.model.clone(),
            derived_from_profile: false,
            codex_profile_digest,
        };
    }
    // The named Baton profile this provider resolves under the pin: the Codex
    // entry when one is bound, the pinned profile for any other provider (an
    // empty pin, a missing profile, or no pin with no active choice is the
    // provider entry), and the global active profile when there is no pin.
    let effective_profile: Option<String> = if role.provider == ProviderId::Codex {
        codex_entry.and_then(|(name, _)| name.map(str::to_string))
    } else {
        match baton_profile {
            Some("") => None,
            Some(name) => file.as_ref().and_then(|file| {
                crate::config::profile_entry(file, role.provider, name)
                    .map(|(name, _)| name.to_string())
            }),
            None => file
                .as_ref()
                .and_then(|file| crate::config::active_profile_name(file, role.provider)),
        }
    };
    let profile_default = effective_profile.as_deref().and_then(|name| {
        let models = file.as_ref()?.default_models.as_ref()?;
        let model = models.get(&format!("{}/{}", role.provider.as_str(), name))?;
        let model = model.trim();
        (!model.is_empty()).then(|| model.to_string())
    });
    if let Some(model) = profile_default {
        return RoleModelChoice {
            model,
            derived_from_profile: true,
            codex_profile_digest,
        };
    }
    if role.provider == ProviderId::Codex {
        if let Some(Ok(values)) = &codex_profile_snapshot {
            if let Some(model) = values.model.clone() {
                return RoleModelChoice {
                    model,
                    derived_from_profile: true,
                    codex_profile_digest,
                };
            }
        }
    }
    let provider_default = file
        .as_ref()
        .and_then(|file| file.default_models.as_ref())
        .and_then(|models| models.get(role.provider.as_str()))
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    if let Some(model) = provider_default {
        return RoleModelChoice {
            model,
            derived_from_profile: false,
            codex_profile_digest,
        };
    }
    RoleModelChoice {
        model: role.model.clone(),
        derived_from_profile: false,
        codex_profile_digest,
    }
}

#[cfg(test)]
fn role_model_with_codex_home(role: &RoleSpec, home: &Path, codex_home: &Path) -> String {
    role_model_choice_with_codex_home(role, home, codex_home).model
}

fn normalize_plan_for_role(
    plan: &mut Plan,
    role: &RoleSpec,
    home: &Path,
    profiles: &SourceProfiles,
) {
    normalize_plan_for_role_with_codex_home(
        plan,
        role,
        home,
        &crate::paths::codex_global_home(),
        profiles.pin(role.provider),
    );
}

fn normalize_plan_for_role_with_codex_home(
    plan: &mut Plan,
    role: &RoleSpec,
    home: &Path,
    codex_home: &Path,
    baton_profile: Option<&str>,
) {
    let choice =
        role_model_choice_with_codex_home_and_profile(role, home, codex_home, baton_profile);
    for task in &mut plan.tasks {
        if task.provider.trim() != role.provider.as_str() {
            continue;
        }
        // A profile-derived model stays unset so the worker resolves it with
        // the profile flags from one config snapshot.
        if task.model.is_none() && !choice.derived_from_profile {
            task.model = Some(choice.model.clone());
        }
        if task.effort.is_none() {
            task.effort = role.effort.clone();
        }
    }
}

fn fallback_plan_from_role(
    goal: &str,
    role: &RoleSpec,
    home: &Path,
    profiles: &SourceProfiles,
) -> Plan {
    let choice = role_model_choice_for_profiles(role, home, profiles);
    let model = (!choice.derived_from_profile).then_some(choice.model.as_str());
    fallback_plan_with_values(goal, role.provider, model, role.effort.as_deref())
}

fn fallback_plan_with_values(
    goal: &str,
    provider: ProviderId,
    model: Option<&str>,
    effort: Option<&str>,
) -> Plan {
    let mut plan = fallback_plan(goal, provider);
    if let Some(task) = plan.tasks.first_mut() {
        task.model = model.map(str::to_string);
        task.effort = effort.map(str::to_string);
    }
    plan.role_defaults_applied = true;
    plan
}

fn planner_failure_plan(
    goal: &str,
    available: &[ProviderId],
    roles: &RoleRegistry,
    home: &Path,
    profiles: &SourceProfiles,
) -> Plan {
    let implementor = roles.get(RoleId::Implementor);
    if available.contains(&implementor.provider) {
        fallback_plan_from_role(goal, implementor, home, profiles)
    } else {
        fallback_plan_from_role(goal, roles.get(RoleId::Planner), home, profiles)
    }
}

fn validate_plan_providers(
    plan: &Plan,
    available: &[ProviderId],
    agents: &std::collections::BTreeMap<crate::types::ProviderKey, crate::config::ConfiguredAgent>,
    policy: Option<&crate::policy::LoadedPolicy>,
) -> Result<()> {
    for task in &plan.tasks {
        let key = crate::types::ProviderKey::parse(task.provider.trim()).ok_or_else(|| {
            anyhow::anyhow!("planner returned unknown provider {}", task.provider)
        })?;
        if let Some(reason) = policy.and_then(|policy| policy.provider_denial(&key)) {
            anyhow::bail!("{reason}");
        }
        match key.builtin() {
            Some(provider) => {
                if !available.contains(&provider) {
                    anyhow::bail!(
                        "planner selected {} but that harness is not installed; available: {}",
                        provider,
                        available
                            .iter()
                            .map(|provider| provider.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
            None => {
                if !agents.contains_key(&key) {
                    anyhow::bail!("planner selected {key} but no configured agent has that name");
                }
            }
        }
    }
    Ok(())
}

/// The name a task is addressed by: its own id, or its one-based position.
fn plan_task_id(task: &PlanTask, index: usize) -> String {
    task.id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| (index + 1).to_string())
}

/// Rejects a plan whose dependencies cannot be satisfied. A cycle would hang a
/// dependency-aware run, and an unknown id would silently drop an ordering the
/// planner asked for, so both are errors rather than warnings.
fn validate_plan_dependencies(plan: &Plan) -> Result<()> {
    let ids: Vec<String> = plan
        .tasks
        .iter()
        .enumerate()
        .map(|(index, task)| plan_task_id(task, index))
        .collect();
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (index, id) in ids.iter().enumerate() {
        if let Some(first) = seen.insert(id.as_str(), index) {
            anyhow::bail!(
                "planner reused task id {id} for tasks {} and {}",
                first + 1,
                index + 1
            );
        }
    }
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    for (index, task) in plan.tasks.iter().enumerate() {
        for dependency in &task.depends_on {
            let dependency = dependency.trim();
            let Some(target) = seen.get(dependency) else {
                anyhow::bail!("task {} depends on unknown task {dependency}", ids[index]);
            };
            if *target == index {
                anyhow::bail!("task {} depends on itself", ids[index]);
            }
            if !edges[index].contains(target) {
                edges[index].push(*target);
            }
        }
    }
    // Depth-first cycle detection over the dependency edges.
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Unvisited,
        Active,
        Done,
    }
    fn visit(node: usize, edges: &[Vec<usize>], marks: &mut [Mark], ids: &[String]) -> Result<()> {
        match marks[node] {
            Mark::Done => return Ok(()),
            Mark::Active => anyhow::bail!(
                "planner returned a dependency cycle through task {}",
                ids[node]
            ),
            Mark::Unvisited => {}
        }
        marks[node] = Mark::Active;
        for next in &edges[node] {
            visit(*next, edges, marks, ids)?;
        }
        marks[node] = Mark::Done;
        Ok(())
    }
    let mut marks = vec![Mark::Unvisited; ids.len()];
    for index in 0..ids.len() {
        visit(index, &edges, &mut marks, &ids)?;
    }
    Ok(())
}

/// The tasks that must finish before the task at `index` may start, resolved to
/// plan positions.
pub fn plan_task_dependencies(plan: &Plan, index: usize) -> Vec<usize> {
    let ids: Vec<String> = plan
        .tasks
        .iter()
        .enumerate()
        .map(|(position, task)| plan_task_id(task, position))
        .collect();
    plan.tasks[index]
        .depends_on
        .iter()
        .filter_map(|dependency| {
            let dependency = dependency.trim();
            ids.iter().position(|id| id == dependency)
        })
        .collect()
}

const WORKER_PREAMBLE: &str = "You are a worker in an isolated git worktree. Treat the current working directory as the repository root. Do not read or write the source checkout outside this worktree. Every worktree of this repository shares one `git stash`: set work aside with a WIP commit instead. Never run a bare `git stash pop`, `drop`, or `clear`; restore your own entry with `git stash apply <sha>`. If you cannot finish without a user decision or information only the user can provide, stop and end your reply with exactly one line formatted as `BATON_QUESTION: <question>`. Do not guess. Otherwise finish the task.";

const MAX_TASK_PROMPT_BYTES: usize = 12 * 1024;
pub const MAX_ORCHESTRATION_GOAL_BYTES: usize = 6 * 1024;
pub const MAX_PLAN_BYTES: usize = 64 * 1024;

pub const QUESTION_PREFIX: &str = "BATON_QUESTION:";

/// A provider that cannot find a worker's model needs one clear next step.
/// Keep the provider's sentence first and append the hint once.
fn worker_failure_detail(error: Option<&str>) -> String {
    let detail = error.unwrap_or("worker turn failed");
    let lower = detail.to_ascii_lowercase();
    let missing_model = [
        "model not found",
        "model not available",
        "model unavailable",
        "unknown model",
        "invalid model",
        "unsupported model",
        "no such model",
        "model does not exist",
        "model id not found",
        "model id is not valid",
        "could not find model",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase));
    if missing_model && !detail.contains("update the provider CLI") && !detail.contains("/model") {
        format!("{detail} | update the provider CLI or choose a model with /model")
    } else {
        detail.to_string()
    }
}

/// Extracts a worker's decision request from the last matching line. The
/// sentinel is a protocol marker, not ordinary prose.
pub fn worker_question(text: &str) -> Option<String> {
    text.lines().rev().find_map(|line| {
        line.trim()
            .strip_prefix(QUESTION_PREFIX)
            .map(str::trim)
            .filter(|question| !question.is_empty())
            .map(str::to_string)
    })
}

fn apply_permission_args(command: &mut Command, permission_mode: PermissionMode) {
    match permission_mode {
        PermissionMode::BypassPermissions => {
            command.arg("--yolo");
        }
        PermissionMode::AcceptEdits => {
            command.arg("--full-auto");
        }
        PermissionMode::Plan => {
            command.arg("--plan");
        }
        PermissionMode::Default => {}
    }
}

fn extract_json(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    Some(&text[start..=end])
}

pub fn parse_plan(text: &str, max_tasks: usize) -> Result<Plan> {
    let body = extract_json(text)
        .ok_or_else(|| anyhow::anyhow!("planner did not return a JSON object"))?;
    let mut plan: Plan = serde_json::from_str(body)?;
    let reply = plan
        .reply
        .take()
        .map(|reply| reply.trim().to_string())
        .filter(|reply| !reply.is_empty());
    if reply.is_some() && !plan.tasks.is_empty() {
        anyhow::bail!("planner returned both a reply and tasks");
    }
    if let Some(reply) = reply {
        plan.reply = Some(
            trim_orchestrator_answer(&reply)
                .ok_or_else(|| anyhow::anyhow!("planner returned an empty reply"))?,
        );
        plan.tasks.clear();
        return Ok(plan);
    }
    if plan.tasks.is_empty() {
        anyhow::bail!("planner returned neither tasks nor a reply");
    }
    let limit = max_tasks.min(MAX_TASKS);
    if limit == 0 {
        anyhow::bail!("max tasks must be at least 1");
    }
    if plan.tasks.len() > limit {
        plan.tasks.truncate(limit);
    }
    for task in &mut plan.tasks {
        if task.title.trim().is_empty() {
            anyhow::bail!("planner returned a task without a title");
        }
        let model = task.model.take();
        task.model = match model {
            Some(model) if model.trim().is_empty() => None,
            Some(model) => {
                let model = model.trim().to_string();
                if !crate::roles::safe_model_token(&model) {
                    anyhow::bail!("planner returned an invalid model");
                }
                Some(model)
            }
            None => None,
        };
        let effort = task.effort.take();
        task.effort = match effort {
            Some(effort) if effort.trim().is_empty() || crate::types::is_effort_clear(&effort) => {
                None
            }
            Some(effort) => Some(
                crate::types::normalize_reasoning_effort(&effort).ok_or_else(|| {
                    anyhow::anyhow!("planner returned an invalid reasoning effort")
                })?,
            ),
            None => None,
        };
        if task.prompt.trim().is_empty() {
            anyhow::bail!("planner returned a task without a prompt");
        }
        if task.prompt.len() > MAX_TASK_PROMPT_BYTES {
            anyhow::bail!(
                "planner returned a task prompt larger than {MAX_TASK_PROMPT_BYTES} bytes"
            );
        }
        if crate::types::ProviderKey::parse(task.provider.trim()).is_none() {
            anyhow::bail!(
                "planner returned an invalid provider name {}",
                task.provider
            );
        }
        let id = task.id.take();
        task.id = match id {
            Some(id) if id.trim().is_empty() => None,
            Some(id) => Some(id.trim().to_string()),
            None => None,
        };
        for dependency in &mut task.depends_on {
            *dependency = dependency.trim().to_string();
        }
        task.depends_on.retain(|dependency| !dependency.is_empty());
    }
    validate_plan_dependencies(&plan)?;
    Ok(plan)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExecPlan {
    provider: ProviderId,
    plan_id: Option<String>,
    turn_id: Option<String>,
    entries: Vec<crate::types::PlanEntry>,
    explanation: Option<String>,
}

#[derive(Debug, Default)]
struct ExecOutput {
    thread_id: Option<String>,
    text: Option<String>,
    error: Option<String>,
    phase: Option<String>,
    plan: Option<ExecPlan>,
}

fn plan_from_row(row: &serde_json::Value) -> Option<ExecPlan> {
    let provider = row
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .and_then(ProviderId::parse)?;
    let entries = row
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    Some(crate::types::PlanEntry {
                        content: entry.get("content")?.as_str()?.to_string(),
                        status: crate::types::normalize_plan_status(entry.get("status")?.as_str()?),
                        priority: entry
                            .get("priority")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string),
                        kind: crate::types::PlanKind::Items,
                        uri: None,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(ExecPlan {
        provider,
        plan_id: row
            .get("plan_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        turn_id: row
            .get("turn_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        entries,
        explanation: row
            .get("explanation")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

fn parse_exec_output(stdout: &[u8], stderr: &[u8]) -> ExecOutput {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(stdout) {
        return ExecOutput {
            thread_id: value
                .get("thread_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            text: value
                .get("text")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            error: value
                .get("error")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            phase: value
                .get("phase")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            plan: value.get("plan").and_then(plan_from_row),
        };
    }
    let mut output = ExecOutput::default();
    let mut saw_result = false;
    for line in stdout.split(|byte| *byte == b'\n') {
        let line = std::str::from_utf8(line).unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let row_type = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let is_result = row_type == "result"
            || (row_type.is_empty()
                && value.get("thread_id").is_some()
                && value.get("phase").is_some());
        if is_result {
            {
                saw_result = true;
                output.thread_id = value
                    .get("thread_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                output.text = value
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                output.error = value
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                output.phase = value
                    .get("phase")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
            }
        } else if row_type == "plan_updated" {
            if let Some(plan) = plan_from_row(&value) {
                output.plan = Some(plan);
            }
        } else if row_type == "plan_removed" {
            let provider = value
                .get("provider")
                .and_then(serde_json::Value::as_str)
                .and_then(ProviderId::parse);
            let plan_id = value.get("plan_id").and_then(serde_json::Value::as_str);
            if output.plan.as_ref().is_some_and(|plan| {
                Some(plan.provider) == provider && plan.plan_id.as_deref() == plan_id
            }) {
                output.plan = None;
            }
        }
    }
    if !saw_result && output.thread_id.is_none() {
        let stderr = String::from_utf8_lossy(stderr).trim().to_string();
        if !stderr.is_empty() {
            output.error = Some(stderr);
        }
    }
    output
}

fn coordinator_command(
    binary: &Path,
    cwd: &Path,
    provider: ProviderId,
    model: Option<&str>,
    effort: Option<&str>,
    permission_mode: PermissionMode,
) -> Command {
    let mut command = Command::new(binary);
    command
        .arg("-C")
        .arg(cwd)
        .arg("exec")
        .arg("-p")
        .arg(provider.as_str());
    if let Some(model) = model {
        command.arg("-m").arg(model);
    }
    command.arg("--stream-json");
    if let Some(effort) = effort {
        command.arg("--effort").arg(effort);
    }
    apply_permission_args(&mut command, permission_mode);
    command.env("BATON_DISABLE_SKILL_DISPATCH", "1");
    command
}

fn apply_host_identity(command: &mut Command, host_id: Option<&str>) {
    if let Some(host_id) = host_id {
        command.arg("--host-id").arg(host_id);
    }
}

/// A prompt that starts with `-` must reach the child as a positional value,
/// not as an unknown flag. The `--` separator ends option parsing.
fn append_prompt(command: &mut Command, prompt: &str) {
    command.arg("--").arg(prompt);
}

/// A TUI can outlive the install that started it. Its `current_exe` then
/// names an older binary than the `baton` now on PATH, and every worker or
/// planner it launches inherits that older behavior. Prefer a newer installed
/// copy so a live upgrade takes effect at the next orchestration step.
fn baton_binary() -> PathBuf {
    let current = std::env::current_exe().ok();
    let path = std::env::var_os("PATH").and_then(|path| find_baton_in(&path));
    select_baton_binary(current, path)
}

fn select_baton_binary(current: Option<PathBuf>, path_candidate: Option<PathBuf>) -> PathBuf {
    match (current, path_candidate) {
        (Some(current), Some(candidate)) => {
            if candidate != current && candidate_is_newer(&candidate, &current) {
                candidate
            } else {
                current
            }
        }
        (Some(current), None) => current,
        (None, Some(candidate)) => candidate,
        (None, None) => PathBuf::from("baton"),
    }
}

fn candidate_is_newer(candidate: &Path, current: &Path) -> bool {
    let Ok(candidate_modified) = std::fs::metadata(candidate).and_then(|meta| meta.modified())
    else {
        return false;
    };
    match std::fs::metadata(current).and_then(|meta| meta.modified()) {
        Ok(current_modified) => candidate_modified > current_modified,
        Err(_) => true,
    }
}

fn find_baton_in(path: &OsStr) -> Option<PathBuf> {
    let name = format!("baton{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path)
        .map(|directory| directory.join(&name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

struct CoordinatorLaunch<'a> {
    provider: ProviderId,
    model: &'a str,
    model_derived: bool,
    codex_profile_digest: Option<&'a str>,
    /// The source thread's pin for the coordinator provider: `Some("")` names
    /// the provider entry, `Some(name)` forces that profile, and `None`
    /// follows the global active choice.
    baton_profile: Option<&'a str>,
    effort: Option<&'a str>,
    permission_mode: PermissionMode,
    home: &'a Path,
}

struct CoordinatorSnapshot {
    resolved: crate::config::EffectiveProviderConfig,
    launch_model: String,
}

/// Resolves the coordinator launch model, native profile, digest, and auth
/// snapshot from one config read so a profile edit cannot pair an old model
/// with new flags.
#[cfg(test)]
fn coordinator_snapshot_with_codex_home(
    home: &Path,
    cwd: &Path,
    provider: ProviderId,
    launch_model: &str,
    model_derived: bool,
    codex_home: &Path,
) -> CoordinatorSnapshot {
    coordinator_snapshot_for_profile(
        home,
        cwd,
        provider,
        launch_model,
        model_derived,
        codex_home,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn coordinator_snapshot_for_profile(
    home: &Path,
    cwd: &Path,
    provider: ProviderId,
    launch_model: &str,
    model_derived: bool,
    codex_home: &Path,
    baton_profile: Option<&str>,
) -> CoordinatorSnapshot {
    let resolved = crate::config::resolve_provider_config_pinned(
        provider,
        home,
        cwd,
        None,
        Some(codex_home),
        None,
        baton_profile,
    );
    let launch_model = if provider == ProviderId::Codex && model_derived {
        resolved.model.clone()
    } else {
        launch_model.to_string()
    };
    CoordinatorSnapshot {
        resolved,
        launch_model,
    }
}

#[cfg(test)]
fn coordinator_codex_snapshot_with_codex_home(
    home: &Path,
    cwd: &Path,
    provider: ProviderId,
    launch_model: &str,
    model_derived: bool,
    codex_home: &Path,
) -> (String, Option<String>, Option<String>) {
    let snapshot = coordinator_snapshot_with_codex_home(
        home,
        cwd,
        provider,
        launch_model,
        model_derived,
        codex_home,
    );
    (
        snapshot.launch_model,
        snapshot.resolved.codex_profile.clone(),
        snapshot.resolved.model_cache_tag().map(str::to_string),
    )
}

struct CoordinatorConfigSpec<'a> {
    provider: ProviderId,
    mode: crate::types::AuthMode,
    api_key_env: Option<&'a str>,
    api_base_url: Option<&'a str>,
    api_source: Option<&'a str>,
    codex_profile: Option<&'a str>,
    baton_profile: Option<&'a str>,
    derived_model: Option<&'a str>,
}

/// The temporary home mirrors the coordinator's non-secret auth shape so the
/// child resolves the same mode, key variable, base URL, profile, and derived
/// model. Credential values stay in the process environment, never this file.
fn coordinator_config_value(spec: &CoordinatorConfigSpec<'_>) -> serde_json::Value {
    let mut entry = serde_json::Map::new();
    entry.insert("mode".to_string(), serde_json::json!(spec.mode.as_str()));
    if let Some(env) = spec.api_key_env.map(str::trim).filter(|v| !v.is_empty()) {
        entry.insert("apiKeyEnv".to_string(), serde_json::json!(env));
    }
    if let Some(url) = spec
        .api_base_url
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        entry.insert("apiBaseUrl".to_string(), serde_json::json!(url));
    }
    if let Some(source) = spec
        .api_source
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        entry.insert("apiSource".to_string(), serde_json::json!(source));
    }
    if spec.provider == ProviderId::Codex {
        if let Some(profile) = spec
            .codex_profile
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            entry.insert("codexProfile".to_string(), serde_json::json!(profile));
        }
    }
    let entry = serde_json::Value::Object(entry);
    let mut root = serde_json::Map::new();
    let baton_profile = spec
        .baton_profile
        .map(str::trim)
        .filter(|name| !name.is_empty());
    match baton_profile {
        Some(name) => {
            root.insert(
                "activeProfiles".to_string(),
                serde_json::json!({ spec.provider.as_str(): name }),
            );
            root.insert(
                "profiles".to_string(),
                serde_json::json!({ spec.provider.as_str(): { name: entry } }),
            );
        }
        None => {
            root.insert(spec.provider.as_str().to_string(), entry);
        }
    }
    if let Some(model) = spec
        .derived_model
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        let key = match baton_profile {
            Some(name) => format!("{}/{}", spec.provider.as_str(), name),
            None => spec.provider.as_str().to_string(),
        };
        root.insert(
            "defaultModels".to_string(),
            serde_json::json!({ key: model }),
        );
    }
    serde_json::Value::Object(root)
}

fn write_coordinator_config(temp_home: &Path, spec: &CoordinatorConfigSpec<'_>) -> Result<()> {
    let value = coordinator_config_value(spec);
    std::fs::write(
        temp_home.join("config.json"),
        format!("{}\n", serde_json::to_string(&value)?),
    )?;
    Ok(())
}

/// The credential values the parent resolved (inline key, keychain, key
/// command, env file, ambient key, base URL, recipe `apiEnv`) reach the child
/// through its environment. Internal profile markers are recomputed by the
/// child, so they are removed here. The temporary config omits recipe `apiEnv`,
/// so when `apiKeyEnv` names a different variable, align that variable to the
/// final native credential the parent emitted instead of letting the child
/// re-resolve the pre-recipe key.
fn coordinator_bridge_env(auth: &crate::config::EffectiveProviderConfig) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = crate::config::provider_auth_env(auth)
        .into_iter()
        .filter(|(name, value)| {
            let name = name.trim();
            !name.is_empty()
                && !value.trim().is_empty()
                && name != crate::config::BATON_INTERNAL_CODEX_PROFILE_ENV
                && name != crate::config::BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV
        })
        .collect();
    if auth.mode == crate::types::AuthMode::Api {
        let native = crate::models::native_api_key_env(auth.provider);
        let effective_native = env
            .iter()
            .find(|(name, _)| name == native)
            .map(|(_, value)| value.clone());
        let env_name = auth.api_key_env_name.trim();
        if let Some(value) = effective_native.filter(|_| !env_name.is_empty() && env_name != native)
        {
            match env.iter_mut().find(|(name, _)| name == env_name) {
                Some(existing) => existing.1 = value,
                None => env.push((env_name.to_string(), value)),
            }
        }
    }
    env
}

/// The entry base URL to mirror into the coordinator's temporary config. When
/// the recipe (`apiEnv`) sets one of the provider's base URL environment
/// variables, the parent's `provider_auth_env` lets the recipe win; mirroring
/// `apiBaseUrl` too would let the child re-emit the entry value and override
/// the bridged recipe value, reversing that precedence.
fn coordinator_mirrored_api_base_url(
    auth: &crate::config::EffectiveProviderConfig,
) -> Option<&str> {
    let url = auth.api_base_url.as_deref()?;
    let overridden = crate::models::base_url_envs(auth.provider)
        .iter()
        .any(|name| auth.api_env.keys().any(|key| key.trim() == *name));
    (!overridden).then_some(url)
}

/// Whether the fresh launch snapshot still matches the digest captured with
/// the coordinator model. A base snapshot compares equal to `None`; a profile
/// snapshot compares equal to its digest, so adding, removing, or rewriting a
/// profile after the model was chosen fails the launch.
fn coordinator_launch_digest_matches(
    resolved: &crate::config::EffectiveProviderConfig,
    launch_digest: Option<&str>,
) -> bool {
    resolved.model_cache_tag() == launch_digest
}

/// The `-m` argument for a coordinator launch. A profile-derived Codex model is
/// resolved by the child from the mirrored config and profile flags, so no
/// model is passed on argv.
fn coordinator_launch_model_arg(
    snapshot: &CoordinatorSnapshot,
    provider: ProviderId,
    model_derived: bool,
) -> Option<&str> {
    let derived = model_derived && provider == ProviderId::Codex;
    (!derived).then_some(snapshot.launch_model.as_str())
}

fn run_coordinator(
    prompt: &str,
    cwd: &Path,
    launch: CoordinatorLaunch<'_>,
    cancel: Option<&OrchestrationCancel>,
    progress: Option<&ProgressFn<'_>>,
) -> Result<String> {
    #[cfg(test)]
    if let Some(runner) = planner_override() {
        return runner(prompt);
    }
    let codex_home = crate::paths::codex_global_home();
    let snapshot = coordinator_snapshot_for_profile(
        launch.home,
        cwd,
        launch.provider,
        launch.model,
        launch.model_derived,
        &codex_home,
        launch.baton_profile,
    );
    if !coordinator_launch_digest_matches(&snapshot.resolved, launch.codex_profile_digest) {
        anyhow::bail!(PROFILE_CHANGED_WHILE_PLANNING);
    }
    let temp_home = std::env::temp_dir().join(format!("baton-planner-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_home)?;
    let derived_model = (launch.model_derived && launch.provider == ProviderId::Codex)
        .then_some(snapshot.launch_model.as_str());
    write_coordinator_config(
        &temp_home,
        &CoordinatorConfigSpec {
            provider: launch.provider,
            mode: snapshot.resolved.mode,
            api_key_env: Some(snapshot.resolved.api_key_env_name.as_str()),
            api_base_url: coordinator_mirrored_api_base_url(&snapshot.resolved),
            api_source: snapshot.resolved.api_source.map(|source| source.as_str()),
            codex_profile: snapshot.resolved.codex_profile.as_deref(),
            baton_profile: snapshot.resolved.profile.as_deref(),
            derived_model,
        },
    )?;
    let binary = baton_binary();
    // A profile-derived model is resolved by the child from the mirrored
    // temporary config (defaultModels for a named profile, native model for a
    // provider entry), so no `-m` can go stale against the profile flags.
    let launch_model_arg =
        coordinator_launch_model_arg(&snapshot, launch.provider, launch.model_derived);
    let mut command = coordinator_command(
        &binary,
        cwd,
        launch.provider,
        launch_model_arg,
        launch.effort,
        launch.permission_mode,
    );
    for (name, value) in coordinator_bridge_env(&snapshot.resolved) {
        command.env(name, value);
    }
    append_prompt(&mut command, prompt);
    command.env("BATON_HOME", &temp_home);
    if launch.provider == ProviderId::Codex {
        // The child re-reads the profile for its flags; the parent's digest
        // (or the base sentinel) makes a mid-flight edit fail instead of
        // mixing model and provider.
        command.env(
            crate::config::BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV,
            crate::config::codex_profile_digest_guard_value(snapshot.resolved.model_cache_tag()),
        );
    }
    let relay = |line: &str| {
        if let Some(thread_id) = worker_thread_row(line) {
            emit(progress, OrchestrationProgress::PlannerThread { thread_id });
            return;
        }
        if let Some(tool) = worker_tool_row(line) {
            emit(
                progress,
                OrchestrationProgress::PlannerTool {
                    id: tool.id,
                    tool: tool.tool,
                    detail: tool.detail,
                    completed: tool.completed,
                    exit_code: tool.exit_code,
                    declined: tool.declined,
                },
            );
            return;
        }
        if let Some(text) = worker_message_row(line) {
            emit(progress, OrchestrationProgress::PlannerMessage { text });
        }
    };
    let output = run_command_cancellable_streaming(command, cancel, &relay, None);
    let _ = std::fs::remove_dir_all(&temp_home);
    let output = output?;
    if output.cancelled {
        anyhow::bail!(CANCELLED_ERROR);
    }
    let parsed = parse_exec_output(&output.stdout, &output.stderr);
    coordinator_output_text(output.status.success(), parsed.text, parsed.error)
}

/// A failed `baton exec` is a failed coordinator even when it printed an
/// assistant message. A provider that reports `turn failed: Credit balance is
/// too low` must not have that line stored as the run summary.
fn coordinator_output_text(
    success: bool,
    text: Option<String>,
    error: Option<String>,
) -> Result<String> {
    if !success {
        let detail = error
            .or_else(|| text.map(|text| text.trim().to_string()))
            .filter(|detail| !detail.is_empty())
            .unwrap_or_else(|| "no output from baton exec".to_string());
        anyhow::bail!("coordinator failed: {detail}");
    }
    text.ok_or_else(|| anyhow::anyhow!("coordinator returned no text"))
}

/// A profile-snapshot mismatch is not a planner failure: retrying or falling
/// back would launch a worker under a binding the user did not approve.
const PROFILE_CHANGED_WHILE_PLANNING: &str =
    "the Codex profile changed while planning; rerun the command";
const PROFILE_CHANGED_BEFORE_START: &str =
    "the Codex profile changed before the coordinator started; rerun the command";

fn is_profile_snapshot_error(error: &anyhow::Error) -> bool {
    let text = error.to_string();
    text.contains(PROFILE_CHANGED_WHILE_PLANNING) || text.contains(PROFILE_CHANGED_BEFORE_START)
}

const MAX_ORCHESTRATOR_ANSWER_BYTES: usize = 4_000;
const MAX_ORCHESTRATOR_ANSWER_WORDS: usize = 120;
const MAX_ANSWER_EVIDENCE_BYTES: usize = 6_000;
const MAX_ANSWER_FIELD_BYTES: usize = 300;

fn bounded_answer_field(value: &str, max_bytes: usize) -> String {
    let clean = crate::sanitize::sanitize_single_line(value);
    let mut end = clean.len().min(max_bytes);
    while end > 0 && !clean.is_char_boundary(end) {
        end -= 1;
    }
    clean[..end].trim().to_string()
}

fn orchestrator_answer_prompt(
    role_prompt: &str,
    goal: &str,
    status: &str,
    tasks: &[WorkerResult],
) -> String {
    let mut evidence = String::new();
    for (index, task) in tasks.iter().enumerate() {
        if evidence.len() >= MAX_ANSWER_EVIDENCE_BYTES {
            evidence.push_str("...\n");
            break;
        }
        let title = bounded_answer_field(&task.title, 120);
        evidence.push_str(&format!(
            "{}. {} | {}/{} | {}",
            index + 1,
            title,
            task.provider,
            task.model,
            task.status
        ));
        if let Some(commit) = &task.commit {
            evidence.push_str(&format!(" | commit {}", &commit[..8.min(commit.len())]));
        }
        if let Some(review) = &task.review_status {
            evidence.push_str(&format!(" | review {review}"));
        }
        if let Some(error) = &task.error {
            evidence.push_str(&format!(
                " | error {}",
                bounded_answer_field(error, MAX_ANSWER_FIELD_BYTES)
            ));
        }
        if let Some(text) = task.text.as_deref().filter(|text| !text.trim().is_empty()) {
            if let Some(question) = worker_question(text) {
                evidence.push_str(&format!(
                    " | question {}",
                    bounded_answer_field(&question, MAX_ANSWER_FIELD_BYTES)
                ));
            } else {
                evidence.push_str(&format!(
                    " | report {}",
                    bounded_answer_field(text, MAX_ANSWER_FIELD_BYTES)
                ));
            }
        }
        evidence.push('\n');
    }
    format!(
        "{role_prompt}\n\nYou are the orchestrator. You own the reply to the user. The run below already finished; do not start or claim new work.\n\nGoal: {goal}\nRun status: {status}\nWorker evidence:\n{evidence}\nWrite a short reply to the user, at most 120 words. Say what changed, what needs attention, and the next action. Name every task that is not completed. Never claim a review passed unless its review status is approved. If a task needs input, quote its question. Do not invent work, commits, or reviews."
    )
}

fn should_answer_run(
    plan_path: Option<&Path>,
    cancelled: bool,
    verdict: crate::store::RunVerdict,
) -> bool {
    plan_path.is_none() && !cancelled && verdict != crate::store::RunVerdict::Failed
}

fn apply_orchestrator_answer<F>(
    store: &BatonStore,
    run_id: &str,
    role_prompt: &str,
    goal: &str,
    status: &str,
    tasks: &[WorkerResult],
    synthesize: F,
) -> Option<String>
where
    F: FnOnce(&str) -> Result<String>,
{
    let prompt = orchestrator_answer_prompt(role_prompt, goal, status, tasks);
    let answer = trim_orchestrator_answer(&synthesize(&prompt).ok()?)?;
    // The run is already settled. A failed report write must not turn a
    // completed run into a failure, but it must not show an answer that later
    // history cannot read either, so fall back to the planner summary.
    store.set_orchestration_run_summary(run_id, &answer).ok()?;
    Some(answer)
}

fn trim_orchestrator_answer(text: &str) -> Option<String> {
    let text = crate::sanitize::sanitize_terminal_text(text);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let words = text.split_whitespace().collect::<Vec<_>>();
    let mut text = if words.len() > MAX_ORCHESTRATOR_ANSWER_WORDS {
        format!("{} ...", words[..MAX_ORCHESTRATOR_ANSWER_WORDS].join(" "))
    } else {
        text.to_string()
    };
    let mut end = text.len().min(MAX_ORCHESTRATOR_ANSWER_BYTES);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

pub fn is_conversational_greeting(text: &str) -> bool {
    let normalized = text
        .trim()
        .trim_end_matches(|character: char| {
            character.is_ascii_punctuation() || character.is_whitespace()
        })
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "hi" | "hello"
            | "hey"
            | "yo"
            | "hi there"
            | "hello there"
            | "good morning"
            | "good afternoon"
            | "good evening"
            | "thanks"
            | "thank you"
    )
}

/// Governed memories for the planner turn. The coordinator runs the harness
/// directly, unlike a worker that goes through `baton exec`, so the planner
/// prompt expands `$memories` here.
fn planner_memories(home: &Path, cwd: &Path) -> Vec<crate::store::MemoryRow> {
    let Some(cwd) = cwd.to_str() else {
        return Vec::new();
    };
    let key = crate::memory::project_key(cwd);
    BatonStore::open_read_only(&home.join("baton.sqlite"))
        .ok()
        .and_then(|store| store.list_memories(&key).ok())
        .unwrap_or_default()
}

pub fn coordinator_role_for(goal: &str, plan_path: Option<&Path>) -> RoleId {
    if plan_path.is_none() && is_conversational_greeting(goal) {
        RoleId::Orchestrator
    } else {
        RoleId::Planner
    }
}

#[allow(clippy::too_many_arguments)]
fn run_planner(
    goal: &str,
    cwd: &Path,
    home: &Path,
    provider: ProviderId,
    model: &str,
    model_derived: bool,
    codex_profile_digest: Option<&str>,
    max_tasks: usize,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
    available: &[ProviderId],
    roles: &RoleRegistry,
    effort: Option<&str>,
    default_worker: ProviderId,
    conversation_context: Option<&str>,
    profiles: &SourceProfiles,
    progress: Option<&ProgressFn<'_>>,
) -> Result<Plan> {
    emit(
        progress,
        OrchestrationProgress::PlannerPhase {
            status: "before_plan hooks".into(),
        },
    );
    crate::roles::run_hooks_from(roles, "before_plan", cwd)?;
    let policy = crate::policy::load()?;
    let base_prompt = planner_prompt(
        goal,
        cwd,
        max_tasks,
        available,
        roles,
        default_worker,
        conversation_context,
    );
    let base_prompt = crate::memory::expand_memories(&planner_memories(home, cwd), &base_prompt);
    let fallback = planner_failure_plan(goal, available, roles, home, profiles);
    let mut last_error: Option<anyhow::Error> = None;
    for attempt in 0..2 {
        emit(
            progress,
            OrchestrationProgress::PlannerPhase {
                status: format!("planner attempt {}", attempt + 1),
            },
        );
        let prompt = if attempt == 0 {
            base_prompt.clone()
        } else {
            format!(
                "{base_prompt}\nYour previous plan was not usable: {}. Use only the installed harnesses listed above. Return only the JSON object.",
                last_error
                    .as_ref()
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "invalid JSON".to_string())
            )
        };
        let text = match run_coordinator(
            &prompt,
            cwd,
            CoordinatorLaunch {
                provider,
                model,
                model_derived,
                codex_profile_digest,
                baton_profile: profiles.pin(provider),
                effort,
                permission_mode,
                home,
            },
            cancel,
            progress,
        ) {
            Ok(text) => text,
            Err(error)
                if error.to_string() == CANCELLED_ERROR || is_profile_snapshot_error(&error) =>
            {
                return Err(error);
            }
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        if std::env::var_os("BATON_ORCHESTRATE_DEBUG").is_some() {
            eprintln!(
                "[orchestrate] planner text (attempt {}): {text}",
                attempt + 1
            );
        }
        let agents = crate::config::configured_agents(home).unwrap_or_default();
        match parse_plan(&text, max_tasks).and_then(|plan| {
            validate_plan_providers(&plan, available, &agents, policy.as_ref()).map(|()| plan)
        }) {
            Ok(plan) => {
                emit(
                    progress,
                    OrchestrationProgress::PlannerPhase {
                        status: format!("plan ready: {} task(s)", plan.tasks.len()),
                    },
                );
                emit(
                    progress,
                    OrchestrationProgress::PlannerPhase {
                        status: "after_plan hooks".into(),
                    },
                );
                return finish_plan(plan, roles, cwd);
            }
            Err(error) => {
                last_error = Some(error);
            }
        }
    }
    let error = last_error.unwrap_or_else(|| anyhow::anyhow!("planner failed"));
    if std::env::var_os("BATON_ORCHESTRATE_DEBUG").is_some() {
        eprintln!("[orchestrate] planner failed; using one direct worker: {error}");
    }
    emit(
        progress,
        OrchestrationProgress::PlannerPhase {
            status: "planner failed; using one direct worker".into(),
        },
    );
    emit(
        progress,
        OrchestrationProgress::PlannerPhase {
            status: "after_plan hooks".into(),
        },
    );
    finish_plan(plan_after_planner_failure(&fallback, &error)?, roles, cwd)
}

/// Run the `after_plan` hooks before a plan can launch workers, including a
/// fallback plan, so a failing project check stops the run.
fn finish_plan(plan: Plan, roles: &RoleRegistry, cwd: &Path) -> Result<Plan> {
    crate::roles::run_hooks_from(roles, "after_plan", cwd)?;
    Ok(plan)
}

fn fallback_plan(goal: &str, provider: ProviderId) -> Plan {
    Plan {
        summary: Some("direct task".to_string()),
        reply: None,
        role_defaults_applied: false,
        tasks: vec![PlanTask {
            id: None,
            title: "answer".to_string(),
            provider: provider.as_str().to_string(),
            model: None,
            effort: None,
            prompt: goal.to_string(),
            depends_on: Vec::new(),
        }],
    }
}

/// One deterministic task for `baton spawn`, with no coordinator call.
pub fn single_task_plan(
    prompt: &str,
    provider: ProviderId,
    model: Option<String>,
    effort: Option<String>,
) -> Plan {
    Plan {
        summary: Some("single subagent".to_string()),
        reply: None,
        role_defaults_applied: true,
        tasks: vec![PlanTask {
            id: None,
            title: crate::handoff::derive_title(prompt),
            provider: provider.as_str().to_string(),
            model,
            effort,
            prompt: prompt.to_string(),
            depends_on: Vec::new(),
        }],
    }
}

/// A planner that cannot produce a usable plan must not strand the user's
/// work. Cancellation is the one exception: the user asked to stop.
fn plan_after_planner_failure(fallback: &Plan, error: &anyhow::Error) -> Result<Plan> {
    if error.to_string() == CANCELLED_ERROR {
        anyhow::bail!(CANCELLED_ERROR);
    }
    if is_profile_snapshot_error(error) {
        anyhow::bail!("{error}");
    }
    Ok(fallback.clone())
}

fn worker_prompt(implementor_prompt: &str, task_prompt: &str) -> String {
    format!(
        "{WORKER_PREAMBLE}\n\n{}\n\n{}",
        implementor_prompt.trim(),
        task_prompt
    )
}

fn load_plan(path: &Path, max_tasks: usize) -> Result<Plan> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take((MAX_PLAN_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_PLAN_BYTES {
        anyhow::bail!("orchestration plan exceeds {MAX_PLAN_BYTES} bytes");
    }
    let text = crate::text_input::decode(&bytes).context("orchestration plan is not valid text")?;
    parse_plan(&text, max_tasks)
}

struct WorkerFallback {
    index: usize,
    title: String,
    provider: crate::types::ProviderKey,
    model: String,
    effort: Option<String>,
    prompt: String,
}

/// The terminal state of one task as seen by the dependency gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdmissionState {
    Waiting,
    Running,
    Completed,
    /// The worker ran and did not complete.
    Failed,
    /// The worker never ran: a dependency did not complete, or the run was
    /// cancelled first.
    Skipped,
}

impl AdmissionState {
    fn settled(self) -> bool {
        matches!(
            self,
            AdmissionState::Completed | AdmissionState::Failed | AdmissionState::Skipped
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Start,
    /// A dependency reached a terminal state without completing.
    Blocked {
        dependency: String,
        status: AdmissionState,
    },
    Cancelled,
}

/// Admits a plan task only once every task it depends on has completed.
///
/// The plan is validated before a run starts, so the dependency graph is
/// acyclic and some waiting task always becomes admissible. A task whose
/// dependency failed or was skipped never starts, because the base it was
/// planned against would be missing that work.
struct AdmissionGate {
    dependencies: Vec<Vec<usize>>,
    ids: Vec<String>,
    states: Mutex<Vec<AdmissionState>>,
    ready: Condvar,
}

impl AdmissionGate {
    fn new(plan: &Plan) -> AdmissionGate {
        AdmissionGate {
            dependencies: (0..plan.tasks.len())
                .map(|index| plan_task_dependencies(plan, index))
                .collect(),
            ids: (0..plan.tasks.len())
                .map(|index| plan_task_id(&plan.tasks[index], index))
                .collect(),
            states: Mutex::new(vec![AdmissionState::Waiting; plan.tasks.len()]),
            ready: Condvar::new(),
        }
    }

    fn admit(&self, index: usize, cancel: Option<&OrchestrationCancel>) -> Admission {
        let mut states = self.states.lock().unwrap();
        loop {
            if is_cancelled(cancel) {
                states[index] = AdmissionState::Skipped;
                self.ready.notify_all();
                return Admission::Cancelled;
            }
            let mut waiting_on = None;
            for dependency in &self.dependencies[index] {
                match states[*dependency] {
                    AdmissionState::Completed => {}
                    state if state.settled() => {
                        states[index] = AdmissionState::Skipped;
                        self.ready.notify_all();
                        return Admission::Blocked {
                            dependency: self.ids[*dependency].clone(),
                            status: state,
                        };
                    }
                    _ => {
                        waiting_on = Some(*dependency);
                        break;
                    }
                }
            }
            if waiting_on.is_none() {
                states[index] = AdmissionState::Running;
                return Admission::Start;
            }
            states = self.ready.wait(states).unwrap();
        }
    }

    /// Records the outcome so waiting dependents can move. A task that was
    /// never admitted is left alone, so a cancelled or blocked task cannot
    /// overwrite its own skip.
    fn settle(&self, index: usize, completed: bool) {
        let mut states = self.states.lock().unwrap();
        if states[index] == AdmissionState::Running {
            states[index] = if completed {
                AdmissionState::Completed
            } else {
                AdmissionState::Failed
            };
        }
        self.ready.notify_all();
    }

    /// Releases dependents after a worker thread panicked without reporting.
    fn abandon(&self, index: usize) {
        let mut states = self.states.lock().unwrap();
        if !states[index].settled() {
            states[index] = AdmissionState::Skipped;
        }
        self.ready.notify_all();
    }
}

/// A task that never ran because a dependency did not complete.
fn blocked_worker(fallback: &WorkerFallback, status: &str, error: String) -> (usize, WorkerResult) {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    (
        fallback.index,
        WorkerResult {
            review_status: None,
            review_text: None,
            reviewed_at: None,
            id: uuid::Uuid::new_v4().to_string(),
            title: fallback.title.clone(),
            provider: fallback.provider.clone(),
            model: fallback.model.clone(),
            effort: fallback.effort.clone(),
            prompt: fallback.prompt.clone(),
            worktree: None,
            snapshot: None,
            commit: None,
            thread_id: None,
            status: status.to_string(),
            text: None,
            error: Some(error),
            pr_url: None,
            merged_at: None,
            created_at: now.clone(),
            finished_at: now,
        },
    )
}

fn panicked_worker(fallback: &WorkerFallback) -> (usize, WorkerResult) {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    (
        fallback.index,
        WorkerResult {
            review_status: None,
            review_text: None,
            reviewed_at: None,
            id: uuid::Uuid::new_v4().to_string(),
            title: fallback.title.clone(),
            provider: fallback.provider.clone(),
            model: fallback.model.clone(),
            effort: fallback.effort.clone(),
            prompt: fallback.prompt.clone(),
            worktree: None,
            commit: None,
            thread_id: None,
            status: "failed".to_string(),
            text: None,
            error: Some("worker thread panicked".to_string()),
            pr_url: None,
            merged_at: None,
            created_at: now.clone(),
            finished_at: now,
            snapshot: None,
        },
    )
}

/// A worker that produces no stdout for this window is stopped once and
/// retried with a status prompt. `BATON_WORKER_QUIET_SECS=0` disables it.
fn worker_quiet_after() -> Option<Duration> {
    let seconds = std::env::var("BATON_WORKER_QUIET_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(180);
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

/// Everything one worker run needs, passed as a unit to `run_worker`.
struct WorkerRun<'a> {
    task: &'a PlanTask,
    index: usize,
    run_id: &'a str,
    home: &'a Path,
    cwd: &'a Path,
    repo_root: Option<&'a Path>,
    repo_snapshot: Option<&'a worktree::RepoSnapshot>,
    worker_bin: Option<&'a Path>,
    host_id: Option<&'a str>,
    implementor_prompt: &'a str,
    goal: &'a str,
    progress: Option<&'a ProgressFn<'a>>,
    cancel: Option<&'a OrchestrationCancel>,
    permission_mode: PermissionMode,
    worker_setup: Option<&'a WorkerSetup>,
    setup_audits: &'a Mutex<Vec<SetupAuditRecord>>,
    quiet_after: Option<Duration>,
    profiles: &'a SourceProfiles,
}

fn run_worker(run: WorkerRun<'_>) -> (usize, WorkerResult) {
    let WorkerRun {
        task,
        index,
        run_id,
        home,
        cwd,
        repo_root,
        repo_snapshot,
        worker_bin,
        host_id,
        implementor_prompt,
        goal,
        progress,
        cancel,
        permission_mode,
        worker_setup,
        setup_audits,
        quiet_after,
        profiles,
    } = run;
    let (index, result) = run_worker_inner(
        task,
        index,
        run_id,
        home,
        cwd,
        repo_root,
        repo_snapshot,
        worker_bin,
        host_id,
        implementor_prompt,
        goal,
        progress,
        cancel,
        permission_mode,
        worker_setup,
        setup_audits,
        quiet_after,
        profiles,
    );
    if result.provider.builtin() == Some(ProviderId::Codex) {
        if let Some(thread_id) = result.thread_id.clone() {
            archive_codex_worker_thread_soon(
                home.to_path_buf(),
                host_id.map(str::to_string),
                thread_id,
            );
        }
    }
    emit(
        progress,
        OrchestrationProgress::WorkerFinished {
            index: index + 1,
            title: result.title.clone(),
            status: result.status.clone(),
            commit: result.commit.clone(),
            error: result.error.clone(),
        },
    );
    (index, result)
}

/// Codex retries an archive while the closing worker still holds the thread's
/// writer lock. These are the same waits Orca uses: immediately, at 2s, at
/// 12s.
const CODEX_ARCHIVE_RETRY_DELAYS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(2),
    Duration::from_secs(10),
];

const CODEX_THREAD_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const CODEX_THREAD_NAME_TIMEOUT: Duration = Duration::from_secs(10);

/// Codex thread ids are UUIDs. The archive command also takes a session name,
/// so anything else is refused rather than passed to Codex as an argument.
fn codex_thread_id_is_uuid(thread_id: &str) -> bool {
    let bytes = thread_id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

/// The Codex home that holds a session's rollout: the parent of its `sessions`
/// or `archived_sessions` folder.
fn codex_home_from_rollout_path(path: &str) -> Option<PathBuf> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut current = Path::new(trimmed).parent()?;
    loop {
        let name = current.file_name()?.to_str()?;
        if name == "sessions" || name == "archived_sessions" {
            return current.parent().map(Path::to_path_buf);
        }
        current = current.parent()?;
    }
}

/// The Codex home a worker's session was written to. The rollout path is the
/// exact home Codex used; when Codex reported no path, the resolved provider
/// recipe and then the global Codex home decide, matching the adapter.
pub fn codex_home_for_config(
    config: &crate::config::EffectiveProviderConfig,
    session: &crate::store::ProviderSessionRow,
) -> PathBuf {
    if let Some(session_home) = session
        .rollout_path
        .as_deref()
        .and_then(codex_home_from_rollout_path)
    {
        return session_home;
    }
    if config.codex_profile.is_none() && config.mode == crate::types::AuthMode::Api {
        if let Some(configured) = config.api_env.get("CODEX_HOME") {
            let configured = configured.trim();
            if !configured.is_empty() {
                return PathBuf::from(configured);
            }
        }
    }
    crate::paths::codex_global_home()
}

fn codex_thread_config(
    home: &Path,
    store: &BatonStore,
    thread_id: &str,
) -> (crate::config::EffectiveProviderConfig, String) {
    let cwd = store
        .get_thread(thread_id)
        .ok()
        .flatten()
        .map(|thread| thread.cwd)
        .unwrap_or_default();
    let pin = store
        .thread_effective_profile(thread_id, ProviderId::Codex)
        .ok()
        .flatten();
    let config = crate::config::resolve_provider_config_pinned(
        ProviderId::Codex,
        home,
        Path::new(&cwd),
        None,
        None,
        None,
        pin.as_deref(),
    );
    (config, cwd)
}

/// The configured Codex command for a Baton home, without spawning it. The
/// worker child resolved the same override from the same home.
fn codex_command_for_home(home: &Path) -> (String, Vec<String>) {
    crate::config::load_config_file(home)
        .and_then(|file| crate::config::command_override(&file, ProviderId::Codex))
        .unwrap_or_else(|| ("codex".to_string(), Vec::new()))
}

/// Everything a one-shot Codex name or archive command needs for a session's
/// home, command override, profile flags, and credentials.
struct CodexThreadContext {
    codex_home: PathBuf,
    cwd: PathBuf,
    program: String,
    leading: Vec<String>,
    profile_flags: Vec<String>,
    env: Vec<(String, String)>,
}

fn codex_thread_context(
    home: &Path,
    store: &BatonStore,
    thread_id: &str,
    session: &crate::store::ProviderSessionRow,
) -> CodexThreadContext {
    let (config, cwd) = codex_thread_config(home, store, thread_id);
    let env = crate::config::provider_auth_env(&config);
    let codex_home = codex_home_for_config(&config, session);
    let profile_flags =
        crate::config::codex_profile_spawn_flags_for(&codex_home, &env).unwrap_or_default();
    let (program, leading) = codex_command_for_home(home);
    CodexThreadContext {
        codex_home,
        cwd: if cwd.trim().is_empty() {
            home.to_path_buf()
        } else {
            PathBuf::from(cwd)
        },
        program,
        leading,
        profile_flags,
        env,
    }
}

/// One pending archive for a Codex thread. The command mutex lets a cancel
/// wait out an attempt already running; the flag stops the next retry.
struct CodexArchiveJob {
    cancelled: AtomicBool,
    command: Mutex<()>,
}

fn codex_archive_jobs(
) -> &'static Mutex<std::collections::HashMap<String, std::sync::Arc<CodexArchiveJob>>> {
    static JOBS: std::sync::OnceLock<
        Mutex<std::collections::HashMap<String, std::sync::Arc<CodexArchiveJob>>>,
    > = std::sync::OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Codex archive and unarchive take one thread's writer lock, and a run can
/// release many workers at once, so Baton runs one thread command at a time.
static CODEX_THREAD_COMMAND: Mutex<()> = Mutex::new(());

fn codex_archive_key(native_thread_id: &str) -> String {
    native_thread_id.trim().to_ascii_lowercase()
}

fn begin_codex_archive_job(native_thread_id: &str) -> Option<std::sync::Arc<CodexArchiveJob>> {
    let key = codex_archive_key(native_thread_id);
    let mut jobs = codex_archive_jobs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if jobs.contains_key(&key) {
        return None;
    }
    let job = std::sync::Arc::new(CodexArchiveJob {
        cancelled: AtomicBool::new(false),
        command: Mutex::new(()),
    });
    jobs.insert(key, job.clone());
    Some(job)
}

fn finish_codex_archive_job(native_thread_id: &str, job: &std::sync::Arc<CodexArchiveJob>) {
    let key = codex_archive_key(native_thread_id);
    let mut jobs = codex_archive_jobs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if jobs
        .get(&key)
        .is_some_and(|current| std::sync::Arc::ptr_eq(current, job))
    {
        jobs.remove(&key);
    }
}

/// Drops a pending archive for a thread that is about to resume and waits out
/// an archive command already running, so a retry cannot archive the thread
/// during its next turn.
pub fn cancel_codex_thread_archive(native_thread_id: &str) {
    let key = codex_archive_key(native_thread_id);
    let job = {
        let jobs = codex_archive_jobs()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.get(&key).cloned()
    };
    let Some(job) = job else {
        return;
    };
    job.cancelled.store(true, Ordering::SeqCst);
    drop(
        job.command
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    finish_codex_archive_job(&key, &job);
}

fn run_codex_thread_command(
    program: &str,
    leading: &[String],
    command: &str,
    native_thread_id: &str,
    codex_home: &Path,
) -> bool {
    let _serial = CODEX_THREAD_COMMAND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut process = Command::new(crate::doctor::resolved_program(program));
    process.args(leading);
    process.args(["--no-daemon", command, native_thread_id]);
    process.env("CODEX_HOME", codex_home);
    match git_workflow::run_command_with_timeout(
        process,
        &format!("codex {command}"),
        CODEX_THREAD_COMMAND_TIMEOUT,
    ) {
        Ok(output) => output.status.success(),
        Err(_) => false,
    }
}

/// The Codex session id of a Baton thread when its stored Codex session still
/// addresses a real Codex thread.
pub fn codex_native_thread_id(store: &BatonStore, thread_id: &str) -> Option<String> {
    let session = store
        .get_provider_session(thread_id, ProviderId::Codex)
        .ok()
        .flatten()?;
    let native = session.native_session_id.trim();
    codex_thread_id_is_uuid(native).then(|| native.to_string())
}

/// Archives a finished Codex worker's thread in the Codex home that holds its
/// rollout, retrying while a closing Codex process still holds the writer
/// lock. Returns true when Codex accepted an archive.
pub fn archive_codex_worker_thread(home: &Path, store: &BatonStore, thread_id: &str) -> bool {
    archive_codex_worker_thread_after(home, store, thread_id, &CODEX_ARCHIVE_RETRY_DELAYS)
}

fn archive_codex_worker_thread_after(
    home: &Path,
    store: &BatonStore,
    thread_id: &str,
    delays: &[Duration],
) -> bool {
    let job = CodexArchiveJob {
        cancelled: AtomicBool::new(false),
        command: Mutex::new(()),
    };
    archive_codex_worker_thread_job_after(home, store, thread_id, delays, &job, false)
}

fn archive_codex_worker_thread_job(
    home: &Path,
    store: &BatonStore,
    thread_id: &str,
    job: &CodexArchiveJob,
) -> bool {
    archive_codex_worker_thread_job_after(
        home,
        store,
        thread_id,
        &CODEX_ARCHIVE_RETRY_DELAYS,
        job,
        true,
    )
}

fn archive_codex_worker_thread_job_after(
    home: &Path,
    store: &BatonStore,
    thread_id: &str,
    delays: &[Duration],
    job: &CodexArchiveJob,
    name_thread: bool,
) -> bool {
    let Ok(Some(session)) = store.get_provider_session(thread_id, ProviderId::Codex) else {
        return false;
    };
    let native = session.native_session_id.trim().to_string();
    if !codex_thread_id_is_uuid(&native) {
        return false;
    }
    let context = codex_thread_context(home, store, thread_id, &session);
    if name_thread && !job.cancelled.load(Ordering::SeqCst) {
        let title = store
            .get_thread(thread_id)
            .ok()
            .flatten()
            .map(|thread| thread.title)
            .unwrap_or_default();
        let _ = name_codex_thread_cli(&context, &native, &title);
    }
    for delay in delays {
        if !delay.is_zero() {
            std::thread::sleep(*delay);
        }
        let _command = job
            .command
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if job.cancelled.load(Ordering::SeqCst) {
            return false;
        }
        if run_codex_thread_command(
            &context.program,
            &context.leading,
            "archive",
            &native,
            &context.codex_home,
        ) {
            return true;
        }
    }
    false
}

fn open_archive_store(home: &Path, host_id: Option<&str>) -> Option<BatonStore> {
    let path = home.join("baton.sqlite");
    match host_id {
        Some(host_id) => BatonStore::open_hosted(&path, host_id).ok(),
        None => BatonStore::open(&path).ok(),
    }
}

/// Archives a finished Codex worker on a background thread, so the worker
/// result never waits for Codex and a missing or refused archive leaves the
/// thread live. One job per native thread runs at a time.
pub fn archive_codex_worker_thread_soon(home: PathBuf, host_id: Option<String>, thread_id: String) {
    let Some(store) = open_archive_store(&home, host_id.as_deref()) else {
        return;
    };
    let Some(native) = codex_native_thread_id(&store, &thread_id) else {
        return;
    };
    let Some(job) = begin_codex_archive_job(&native) else {
        return;
    };
    let job_native = native.clone();
    let job_for_thread = job.clone();
    let spawned = std::thread::Builder::new()
        .name("baton-codex-archive".to_string())
        .spawn(move || {
            let _ = archive_codex_worker_thread_job(&home, &store, &thread_id, &job_for_thread);
            finish_codex_archive_job(&job_native, &job_for_thread);
        });
    if spawned.is_err() {
        finish_codex_archive_job(&native, &job);
    }
}

/// Archives a finished worker and waits a short while for it, for a CLI
/// process that is about to exit. A locked Codex CLI can outlast the process;
/// the thread then stays live and the next follow-up archives it.
pub fn archive_codex_worker_thread_briefly(
    home: &Path,
    host_id: Option<&str>,
    thread_id: &str,
    wait: Duration,
) {
    let home = home.to_path_buf();
    let host_id = host_id.map(str::to_string);
    let thread_id = thread_id.to_string();
    let (done, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("baton-codex-archive".to_string())
        .spawn(move || {
            let archived = open_archive_store(&home, host_id.as_deref())
                .is_some_and(|store| archive_codex_worker_thread(&home, &store, &thread_id));
            let _ = done.send(archived);
        });
    if spawned.is_ok() {
        let _ = receiver.recv_timeout(wait);
    }
}

/// Whether a Codex thread's rollout sits in the home's `archived_sessions`
/// folder, where Codex moves it when the thread is archived.
pub fn codex_thread_rollout_is_archived(codex_home: &Path, native_session_id: &str) -> bool {
    let id = native_session_id.trim();
    if !codex_thread_id_is_uuid(id) {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(codex_home.join("archived_sessions")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("rollout-") && name.contains(id)
    })
}

/// Whether the Baton thread's Codex rollout sits in its home's archive.
pub fn codex_worker_thread_is_archived(home: &Path, store: &BatonStore, thread_id: &str) -> bool {
    let Ok(Some(session)) = store.get_provider_session(thread_id, ProviderId::Codex) else {
        return false;
    };
    let native = session.native_session_id.trim();
    if !codex_thread_id_is_uuid(native) {
        return false;
    }
    let (config, _cwd) = codex_thread_config(home, store, thread_id);
    let codex_home = codex_home_for_config(&config, &session);
    codex_thread_rollout_is_archived(&codex_home, native)
}

/// Restores an archived Codex thread through the Codex CLI so a native resume
/// or follow-up can open it. Returns true when Codex unarchived it.
pub fn unarchive_codex_thread(home: &Path, codex_home: &Path, native_session_id: &str) -> bool {
    let id = native_session_id.trim();
    if !codex_thread_id_is_uuid(id) {
        return false;
    }
    let (program, leading) = codex_command_for_home(home);
    run_codex_thread_command(&program, &leading, "unarchive", id, codex_home)
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Codex names a thread after its first prompt and ends a clipped one with an
/// ellipsis; any other name is someone's choice and stays.
fn codex_has_chosen_name(thread: &serde_json::Value) -> bool {
    let name = single_line(
        thread
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(""),
    );
    if name.is_empty() {
        return false;
    }
    let Some(preview) = thread.get("preview").and_then(serde_json::Value::as_str) else {
        return true;
    };
    let preview = single_line(preview);
    match name.strip_suffix('\u{2026}') {
        Some(stem) => !preview.starts_with(stem.trim_end()),
        None => name != preview,
    }
}

fn write_codex_frame(
    stdin: &mut impl std::io::Write,
    frame: &serde_json::Value,
) -> std::io::Result<()> {
    stdin.write_all(serde_json::to_string(frame)?.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

fn read_codex_response(reader: &mut impl std::io::BufRead, id: u64) -> Option<serde_json::Value> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if value.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
            return Some(value);
        }
    }
}

/// Names a Codex thread after its task through a short-lived app-server
/// session. Codex refuses a name until the thread's rollout exists, so the
/// first attempt can come before the record lands. Returns true when the
/// thread already carries a chosen name or Codex accepted the task title.
fn name_codex_thread_cli(context: &CodexThreadContext, native_thread_id: &str, name: &str) -> bool {
    let name = single_line(name);
    if name.is_empty() || !codex_thread_id_is_uuid(native_thread_id) {
        return false;
    }
    name_codex_thread_session(context, native_thread_id, &name)
}

fn name_codex_thread_session(
    context: &CodexThreadContext,
    native_thread_id: &str,
    name: &str,
) -> bool {
    let _serial = CODEX_THREAD_COMMAND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut process = Command::new(crate::doctor::resolved_program(&context.program));
    process.args(&context.leading);
    process.args(&context.profile_flags);
    process.arg("app-server");
    process.current_dir(&context.cwd);
    for (key, value) in &context.env {
        process.env(key, value);
    }
    process.env("CODEX_HOME", &context.codex_home);
    process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = process.spawn() else {
        return false;
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let (done, receiver) = std::sync::mpsc::channel();
    let native = native_thread_id.to_string();
    let name = name.to_string();
    let exchange = std::thread::Builder::new()
        .name("baton-codex-name".to_string())
        .spawn(move || {
            let mut reader = std::io::BufReader::new(stdout);
            let mut named = false;
            let initialize = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "baton",
                        "title": "baton",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": { "experimentalApi": true }
                }
            });
            if write_codex_frame(&mut stdin, &initialize).is_ok() {
                let initialized = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "initialized",
                    "params": null
                });
                let _ = write_codex_frame(&mut stdin, &initialized);
                if let Some(response) = read_codex_response(&mut reader, 1) {
                    if response.get("error").is_none() {
                        let read = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": 2,
                            "method": "thread/read",
                            "params": { "threadId": native }
                        });
                        if write_codex_frame(&mut stdin, &read).is_ok() {
                            if let Some(response) = read_codex_response(&mut reader, 2) {
                                let chosen = response
                                    .get("result")
                                    .and_then(|result| result.get("thread"))
                                    .is_some_and(codex_has_chosen_name);
                                if chosen {
                                    named = true;
                                } else {
                                    let set = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": 3,
                                        "method": "thread/name/set",
                                        "params": { "threadId": native, "name": name }
                                    });
                                    if write_codex_frame(&mut stdin, &set).is_ok() {
                                        named = read_codex_response(&mut reader, 3).is_some_and(
                                            |response| {
                                                response.get("error").is_none()
                                                    && response.get("result").is_some()
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            drop(stdin);
            let _ = done.send(named);
        });
    let named = if exchange.is_ok() {
        receiver
            .recv_timeout(CODEX_THREAD_NAME_TIMEOUT)
            .unwrap_or(false)
    } else {
        false
    };
    let _ = child.kill();
    let _ = child.wait();
    if let Ok(exchange) = exchange {
        let _ = exchange.join();
    }
    named
}

fn explicit_worker_model(task: &PlanTask) -> Option<String> {
    task.model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
}

fn worker_model(
    task: &PlanTask,
    home: &Path,
    cwd: &Path,
    provider: &crate::types::ProviderKey,
    profiles: &SourceProfiles,
) -> String {
    let snapshot = provider.builtin().map(|builtin| {
        crate::config::resolve_provider_config_pinned(
            builtin,
            home,
            cwd,
            None,
            None,
            None,
            profiles.pin(builtin),
        )
    });
    worker_model_with_snapshot(task, home, cwd, provider, snapshot.as_ref())
}

fn worker_model_with_snapshot(
    task: &PlanTask,
    home: &Path,
    cwd: &Path,
    provider: &crate::types::ProviderKey,
    snapshot: Option<&crate::config::EffectiveProviderConfig>,
) -> String {
    if let Some(model) = task.model.clone().filter(|model| !model.trim().is_empty()) {
        return model;
    }
    match provider.builtin() {
        Some(builtin) => snapshot
            .map(|config| config.model.clone())
            .unwrap_or_else(|| {
                resolve_config(home, cwd)
                    .for_provider(builtin)
                    .model
                    .clone()
            }),
        None => crate::config::configured_agents(home)
            .ok()
            .and_then(|agents| agents.get(provider).and_then(|agent| agent.model.clone()))
            .unwrap_or_default(),
    }
}

/// Reserves a thread for a worker before the child process starts, so a deep
/// dive can open the harness as soon as the worker row is visible.
#[allow(clippy::too_many_arguments)]
fn precreate_worker_thread(
    home: &Path,
    host_id: Option<&str>,
    task: &PlanTask,
    provider: &crate::types::ProviderKey,
    model: Option<&str>,
    goal: &str,
    worker_cwd: &Path,
    profiles: &SourceProfiles,
) -> Option<String> {
    let path = home.join("baton.sqlite");
    if !path.exists() {
        return None;
    }
    let store = match host_id {
        Some(host_id) => BatonStore::open_hosted(&path, host_id),
        None => BatonStore::open(&path),
    }
    .ok()?;
    let thread_id = uuid::Uuid::new_v4().to_string();
    store
        .create_thread_with_id(
            crate::store::NewThread {
                title: task.title.clone(),
                cwd: worker_cwd.to_string_lossy().to_string(),
                provider_key: Some(provider.clone()),
                current_provider: provider.builtin().unwrap_or(ProviderId::Codex),
                current_model: model.filter(|model| !model.is_empty()).map(str::to_string),
            },
            thread_id.clone(),
        )
        .ok()?;
    // Copy the complete source snapshot onto the worker so `exec -t` and a
    // later re-review resolve every provider from the same launch pins, not
    // the global profile or this worker's own provider pin.
    let _ = profiles.store_on_thread(&store, &thread_id);
    // A worker belongs to the run's goal. Persisting it means the worker tab,
    // a follow-up, and `exec -t` all carry the same goal as the dispatcher.
    let worker_goal = crate::store::single_line_goal(goal);
    let _ = store.set_thread_goal(&thread_id, Some(&worker_goal), false);
    Some(thread_id)
}

/// Reserves a reviewer thread pinned to the complete source profile snapshot
/// so the reviewer child resolves the same profile the parent captured.
/// Returns None when no pin applies or the store is absent, matching the
/// worker path.
#[allow(clippy::too_many_arguments)]
fn precreate_reviewer_thread(
    home: &Path,
    host_id: Option<&str>,
    task: &WorkerResult,
    reviewer: &RoleSpec,
    profiles: &SourceProfiles,
    reviewer_model: &RoleModelChoice,
    cwd: &Path,
) -> Option<String> {
    let path = home.join("baton.sqlite");
    if !path.exists() {
        return None;
    }
    let store = match host_id {
        Some(host_id) => BatonStore::open_hosted(&path, host_id),
        None => BatonStore::open(&path),
    }
    .ok()?;
    let thread_id = uuid::Uuid::new_v4().to_string();
    let model = (!reviewer_model.derived_from_profile).then(|| reviewer_model.model.clone());
    store
        .create_thread_with_id(
            crate::store::NewThread {
                title: format!("review {}", task.title),
                cwd: cwd.to_string_lossy().to_string(),
                provider_key: Some(reviewer.provider.into()),
                current_provider: reviewer.provider,
                current_model: model,
            },
            thread_id.clone(),
        )
        .ok()?;
    if profiles.store_on_thread(&store, &thread_id).is_err() {
        return None;
    }
    Some(thread_id)
}

#[allow(clippy::too_many_arguments)]
fn run_worker_inner(
    task: &PlanTask,
    index: usize,
    run_id: &str,
    home: &Path,
    cwd: &Path,
    repo_root: Option<&Path>,
    repo_snapshot: Option<&worktree::RepoSnapshot>,
    worker_bin: Option<&Path>,
    host_id: Option<&str>,
    implementor_prompt: &str,
    goal: &str,
    progress: Option<&ProgressFn<'_>>,
    cancel: Option<&OrchestrationCancel>,
    permission_mode: PermissionMode,
    worker_setup: Option<&WorkerSetup>,
    setup_audits: &Mutex<Vec<SetupAuditRecord>>,
    quiet_after: Option<Duration>,
    profiles: &SourceProfiles,
) -> (usize, WorkerResult) {
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let Some(provider) = crate::types::ProviderKey::parse(task.provider.trim()) else {
        return (
            index,
            WorkerResult {
                review_status: None,
                review_text: None,
                reviewed_at: None,
                id: uuid::Uuid::new_v4().to_string(),
                title: task.title.clone(),
                provider: ProviderId::Codex.into(),
                model: String::new(),
                effort: task.effort.clone(),
                prompt: task.prompt.clone(),
                worktree: None,
                commit: None,
                thread_id: None,
                status: "failed".to_string(),
                text: None,
                error: Some(format!("invalid provider name {:?}", task.provider)),
                pr_url: None,
                merged_at: None,
                created_at: created_at.clone(),
                finished_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                snapshot: None,
            },
        );
    };
    let builtin = provider.builtin();
    let known = builtin.is_some()
        || crate::config::configured_agents(home)
            .map(|agents| agents.contains_key(&provider))
            .unwrap_or(false);
    if !known {
        return (
            index,
            WorkerResult {
                review_status: None,
                review_text: None,
                reviewed_at: None,
                id: uuid::Uuid::new_v4().to_string(),
                title: task.title.clone(),
                provider: provider.clone(),
                model: String::new(),
                effort: task.effort.clone(),
                prompt: task.prompt.clone(),
                worktree: None,
                commit: None,
                thread_id: None,
                status: "failed".to_string(),
                text: None,
                error: Some(format!("unknown provider {provider}")),
                pr_url: None,
                merged_at: None,
                created_at: created_at.clone(),
                finished_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                snapshot: None,
            },
        );
    }
    // One snapshot per worker for its built-in provider, resolved under the
    // source profile pin so the model, profile, and credentials all come from
    // the same config read.
    let provider_snapshot = provider.builtin().map(|builtin| {
        crate::config::resolve_provider_config_pinned(
            builtin,
            home,
            cwd,
            None,
            None,
            None,
            profiles.pin(builtin),
        )
    });
    let explicit_model = explicit_worker_model(task);
    let model = worker_model_with_snapshot(task, home, cwd, &provider, provider_snapshot.as_ref());
    // A Codex profile-derived model stays unset so the child resolves it with
    // the profile flags from one snapshot; other providers keep the resolved
    // model on argv as before.
    let pass_model = explicit_model.clone().or_else(|| {
        (provider.builtin() != Some(ProviderId::Codex) && !model.is_empty()).then(|| model.clone())
    });
    if is_cancelled(cancel) {
        return (
            index,
            WorkerResult {
                review_status: None,
                review_text: None,
                reviewed_at: None,
                id: uuid::Uuid::new_v4().to_string(),
                title: task.title.clone(),
                provider: provider.clone(),
                model,
                effort: task.effort.clone(),
                prompt: task.prompt.clone(),
                worktree: None,
                commit: None,
                thread_id: None,
                status: "cancelled".to_string(),
                text: None,
                error: None,
                pr_url: None,
                merged_at: None,
                created_at: created_at.clone(),
                finished_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                snapshot: None,
            },
        );
    }
    let effort = task.effort.clone();
    if let Some(effort) = effort.as_deref() {
        if !provider.supports_effort() {
            return (
                index,
                WorkerResult {
                    review_status: None,
                    review_text: None,
                    reviewed_at: None,
                    id: uuid::Uuid::new_v4().to_string(),
                    title: task.title.clone(),
                    provider: provider.clone(),
                    model,
                    effort: Some(effort.to_string()),
                    prompt: task.prompt.clone(),
                    worktree: None,
                    commit: None,
                    thread_id: None,
                    status: "failed".to_string(),
                    text: None,
                    error: Some(format!(
                        "{provider} does not support reasoning effort; use a harness that advertises one"
                    )),
                    pr_url: None,
                    merged_at: None,
                    created_at,
                    finished_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    snapshot: None,
                },
            );
        }
    }
    let worktree = match repo_root {
        Some(root) => {
            let created = match repo_snapshot {
                Some(snapshot) => {
                    worktree::create_at(home, root, run_id, &task.title, &snapshot.base_ref)
                }
                None => worktree::create(home, root, run_id, &task.title),
            };
            match created {
                Ok(worktree) => Some(worktree),
                Err(error) => {
                    return (
                        index,
                        WorkerResult {
                            review_status: None,
                            review_text: None,
                            reviewed_at: None,
                            id: uuid::Uuid::new_v4().to_string(),
                            title: task.title.clone(),
                            provider: provider.clone(),
                            model,
                            effort: effort.clone(),
                            prompt: task.prompt.clone(),
                            worktree: None,
                            commit: None,
                            thread_id: None,
                            status: "failed".to_string(),
                            text: None,
                            error: Some(format!("cannot create worktree: {error}")),
                            pr_url: None,
                            merged_at: None,
                            created_at,
                            finished_at: chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            snapshot: None,
                        },
                    );
                }
            }
        }
        None => None,
    };
    let worker_snapshot = match (worktree.as_ref(), repo_snapshot) {
        (Some(worktree), Some(snapshot)) => {
            match worktree::apply_snapshot(&worktree.path, snapshot) {
                Ok(()) => Some(WorkerSnapshot {
                    base_ref: snapshot.base_ref.clone(),
                    tree: snapshot.tree.clone(),
                }),
                Err(error) => {
                    return (
                        index,
                        WorkerResult {
                            review_status: None,
                            review_text: None,
                            reviewed_at: None,
                            id: uuid::Uuid::new_v4().to_string(),
                            title: task.title.clone(),
                            provider: provider.clone(),
                            model,
                            effort: effort.clone(),
                            prompt: task.prompt.clone(),
                            worktree: Some(worktree.clone()),
                            commit: None,
                            thread_id: None,
                            status: "failed".to_string(),
                            text: None,
                            error: Some(format!("cannot apply source snapshot: {error}")),
                            pr_url: None,
                            merged_at: None,
                            created_at,
                            finished_at: chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            snapshot: None,
                        },
                    );
                }
            }
        }
        _ => None,
    };
    if let (Some(worktree), Some(setup)) = (worktree.as_ref(), worker_setup) {
        let report = crate::project_setup::run_with_cancel(
            &crate::shell::default_shell(),
            &worktree.path,
            &setup.project,
            cancel.map(OrchestrationCancel::flag),
            |_| {},
        );
        let failed = report.status == "failed";
        let was_cancelled = report.status == "cancelled" || is_cancelled(cancel);
        setup_audits.lock().unwrap().push(SetupAuditRecord {
            index,
            source_root: setup.source_root.clone(),
            worktree: worktree.path.clone(),
            report: report.clone(),
        });
        if was_cancelled || failed {
            let pending_warning =
                crate::project_setup::mark_pending(home, &setup.source_root, &worktree.path)
                    .map(|warning| format!("; {warning}"))
                    .unwrap_or_default();
            let failure = report
                .commands
                .last()
                .map(|command| match command.exit_code {
                    Some(code) => format!("command {} exited {code}", command.index + 1),
                    None => format!("command {} did not start", command.index + 1),
                })
                .unwrap_or_else(|| "no command completed".to_string());
            return (
                index,
                WorkerResult {
                    review_status: None,
                    review_text: None,
                    reviewed_at: None,
                    id: uuid::Uuid::new_v4().to_string(),
                    title: task.title.clone(),
                    provider,
                    model,
                    effort: effort.clone(),
                    prompt: task.prompt.clone(),
                    worktree: Some(worktree.clone()),
                    commit: None,
                    thread_id: None,
                    status: if was_cancelled { "cancelled" } else { "failed" }.to_string(),
                    text: None,
                    error: Some(if was_cancelled {
                        format!("orchestration cancelled during worktree setup{pending_warning}")
                    } else {
                        format!("worktree setup failed: {failure}{pending_warning}")
                    }),
                    pr_url: None,
                    merged_at: None,
                    created_at,
                    finished_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    snapshot: worker_snapshot,
                },
            );
        }
    }
    let worker_cwd = worktree
        .as_ref()
        .map(|worktree| worktree.path.clone())
        .unwrap_or_else(|| cwd.to_path_buf());
    if let Err(error) = crate::roles::run_hooks(home, "before_implement", &worker_cwd) {
        return (
            index,
            WorkerResult {
                review_status: None,
                review_text: None,
                reviewed_at: None,
                id: uuid::Uuid::new_v4().to_string(),
                title: task.title.clone(),
                provider,
                model,
                effort,
                prompt: task.prompt.clone(),
                worktree,
                commit: None,
                thread_id: None,
                status: "failed".to_string(),
                text: None,
                error: Some(format!("before_implement hook failed: {error}")),
                pr_url: None,
                merged_at: None,
                created_at,
                finished_at: chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                snapshot: worker_snapshot,
            },
        );
    }
    let binary = worker_bin
        .map(Path::to_path_buf)
        .unwrap_or_else(baton_binary);
    let effective_prompt = worker_prompt(implementor_prompt, &task.prompt);
    emit(
        progress,
        OrchestrationProgress::WorkerStarted {
            index: index + 1,
            title: task.title.clone(),
            provider: provider.clone(),
            model: model.clone(),
            worktree: worktree.as_ref().map(|worktree| worktree.path.clone()),
        },
    );
    // Give the parent the deep-dive handle before the worker process starts.
    // The child attaches to this thread with `-t`, so the id cannot change
    // after a failure to start the harness. Configured agents use the same
    // precreated thread; `exec -t` accepts an agent when the thread is already
    // pinned to that agent.
    let precreated_thread_id = precreate_worker_thread(
        home,
        host_id,
        task,
        &provider,
        pass_model.as_deref(),
        goal,
        &worker_cwd,
        profiles,
    );
    if let Some(thread_id) = precreated_thread_id.as_deref() {
        emit(
            progress,
            OrchestrationProgress::WorkerThread {
                index: index + 1,
                title: task.title.clone(),
                thread_id: thread_id.to_string(),
            },
        );
    }
    let codex_guard = (provider.builtin() == Some(ProviderId::Codex))
        .then_some(provider_snapshot.as_ref())
        .flatten()
        .map(|config| {
            crate::config::codex_profile_digest_guard_value(config.model_cache_tag()).to_string()
        });
    let build_worker_command = |prompt: &str, thread_id: Option<&str>| {
        let mut command = Command::new(&binary);
        apply_host_identity(&mut command, host_id);
        command.arg("-C").arg(&worker_cwd).arg("exec");
        if let Some(thread_id) = thread_id {
            command.arg("-t").arg(thread_id);
        }
        command.arg("-p").arg(provider.as_str());
        if let Some(model_arg) = pass_model.as_deref() {
            command.arg("-m").arg(model_arg);
        }
        command.arg("--stream-json");
        if let Some(effort) = effort.as_deref() {
            command.arg("--effort").arg(effort);
        }
        apply_permission_args(&mut command, permission_mode);
        append_prompt(&mut command, prompt);
        // The role contract is pinned, so only the task text after it may
        // resolve a skill mention for the worker harness.
        let dispatch_from = prompt
            .strip_suffix(&task.prompt)
            .map(str::len)
            .unwrap_or(prompt.len());
        command
            .env("BATON_HOME", home)
            .env("BATON_SKILL_DISPATCH_FROM", dispatch_from.to_string());
        if let Some(digest) = codex_guard.as_deref() {
            command.env(
                crate::config::BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV,
                digest,
            );
        }
        command
    };
    // A worker turn is the longest silent stretch in the TUI. Relaying its own
    // tool and message rows keeps the transcript honest while it runs.
    let saw_text_delta = AtomicBool::new(false);
    let reserved_thread_id = precreated_thread_id.clone();
    let relay_thread_id: std::sync::Arc<Mutex<Option<String>>> =
        std::sync::Arc::new(Mutex::new(None));
    let relay = |line: &str| {
        if let Some(thread_id) = worker_thread_row(line) {
            *relay_thread_id.lock().unwrap() = Some(thread_id.clone());
            if worker_thread_is_new(reserved_thread_id.as_deref(), &thread_id) {
                emit(
                    progress,
                    OrchestrationProgress::WorkerThread {
                        index: index + 1,
                        title: task.title.clone(),
                        thread_id,
                    },
                );
            }
            return;
        }
        if let Some(text) = worker_text_delta(line) {
            saw_text_delta.store(true, Ordering::Relaxed);
            emit(
                progress,
                OrchestrationProgress::WorkerTextDelta {
                    index: index + 1,
                    title: task.title.clone(),
                    text,
                },
            );
            return;
        }
        if let Some(tool) = worker_tool_row(line) {
            emit(
                progress,
                OrchestrationProgress::WorkerTool {
                    index: index + 1,
                    title: task.title.clone(),
                    id: tool.id,
                    tool: tool.tool,
                    detail: tool.detail,
                    completed: tool.completed,
                    exit_code: tool.exit_code,
                    declined: tool.declined,
                },
            );
            return;
        }
        if let Some(text) = worker_message_row(line) {
            if !saw_text_delta.load(Ordering::Relaxed) {
                emit(
                    progress,
                    OrchestrationProgress::WorkerMessage {
                        index: index + 1,
                        title: task.title.clone(),
                        text,
                    },
                );
            }
        }
    };
    let mut attempt = 0;
    let output = loop {
        let prompt = if attempt == 0 {
            effective_prompt.clone()
        } else {
            WORKER_FOLLOW_UP_PROMPT.to_string()
        };
        let thread_id = if attempt == 0 {
            precreated_thread_id.clone()
        } else {
            precreated_thread_id
                .clone()
                .or_else(|| relay_thread_id.lock().unwrap().clone())
        };
        saw_text_delta.store(false, Ordering::Relaxed);
        let command = build_worker_command(&prompt, thread_id.as_deref());
        let output = run_command_cancellable_streaming(command, cancel, &relay, quiet_after);
        match output {
            Ok(result) if result.quiet && attempt == 0 && !result.kill_unconfirmed => {
                attempt = 1;
                let seconds = quiet_after.map(|limit| limit.as_secs()).unwrap_or(0);
                emit(
                    progress,
                    OrchestrationProgress::WorkerTextDelta {
                        index: index + 1,
                        title: task.title.clone(),
                        text: format!(
                            "\nworker produced no activity for {seconds}s; sending one follow-up\n"
                        ),
                    },
                );
                continue;
            }
            other => break other,
        }
    };
    let (reported_thread_id, text, error, _phase, cancelled, plan) = match output {
        Ok(result) => {
            let parsed = parse_exec_output(&result.stdout, &result.stderr);
            let ok = result.status.success() && parsed.phase.as_deref() == Some("completed");
            let error = if result.cancelled || ok {
                None
            } else if result.kill_unconfirmed {
                Some("worker survived SIGKILL after the quiet window; stopped waiting".to_string())
            } else if result.quiet {
                Some("worker produced no activity twice; stopped after one follow-up".to_string())
            } else {
                parsed
                    .error
                    .or_else(|| Some(format!("worker exited with {}", result.status)))
            };
            (
                parsed.thread_id,
                parsed.text,
                error,
                parsed.phase,
                result.cancelled,
                parsed.plan,
            )
        }
        Err(error) => (
            None,
            None,
            Some(format!("cannot run worker: {error}")),
            None,
            false,
            None,
        ),
    };
    let thread_id = precreated_thread_id.or(reported_thread_id);
    if let (Some(thread_id), Some(plan)) = (thread_id.as_deref(), plan) {
        emit(
            progress,
            OrchestrationProgress::WorkerPlanReported {
                thread_id: thread_id.to_string(),
                provider: plan.provider,
                plan_id: plan.plan_id,
                turn_id: plan.turn_id,
                entries: plan.entries,
                explanation: plan.explanation,
            },
        );
    }
    let question = text.as_deref().and_then(worker_question);
    let mut status = if cancelled {
        "cancelled"
    } else if error.is_none() {
        if question.is_some() {
            "needs_input"
        } else {
            "completed"
        }
    } else {
        "failed"
    };
    let mut error = error;
    let mut commit = None;
    // A completed worker runs its post hook before the commit, so formatting
    // and validation changes belong to the same commit.
    if matches!(status, "completed" | "needs_input") {
        if let Err(hook_error) = crate::roles::run_hooks(home, "after_implement", &worker_cwd) {
            status = "failed";
            error = Some(format!("after_implement hook failed: {hook_error}"));
        }
    }
    if matches!(status, "completed" | "needs_input") {
        if let Some(worktree) = worktree.as_ref() {
            let message = format!("baton worker: {}", task.title);
            let committed = match worker_snapshot.as_ref() {
                Some(snapshot) => worktree::commit_changes_after_snapshot(
                    &worktree.path,
                    &snapshot.tree,
                    &message,
                ),
                None => worktree::commit_changes(&worktree.path, &message),
            };
            match committed {
                Ok(sha) => commit = sha,
                Err(commit_error) => {
                    status = "failed";
                    error = Some(format!(
                        "worker finished but its changes could not be committed: {commit_error}"
                    ));
                }
            }
        }
    }
    let error = error.map(|error| worker_failure_detail(Some(&error)));
    (
        index,
        WorkerResult {
            review_status: None,
            review_text: None,
            reviewed_at: None,
            id: uuid::Uuid::new_v4().to_string(),
            title: task.title.clone(),
            provider,
            model,
            effort,
            prompt: task.prompt.clone(),
            worktree,
            snapshot: worker_snapshot,
            commit,
            thread_id,
            status: status.to_string(),
            text,
            error,
            pr_url: None,
            merged_at: None,
            created_at,
            finished_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        },
    )
}

const WORKER_FOLLOW_UP_PROMPT: &str = "Your previous turn produced no tool or text output for a while. Report what you have done, then continue the task. If you are blocked, state the blocker and stop.";

pub const REVIEW_APPROVE: &str = "approve";
pub const REVIEW_REQUEST_CHANGES: &str = "request_changes";
pub const REVIEW_FAILED: &str = "failed";
pub const REVIEW_SKIPPED: &str = "skipped";
pub const REVIEW_PENDING: &str = "pending";
const MAX_REVIEW_DIFF_CHARS: usize = 12_000;
const MAX_REVIEW_EVIDENCE_CHARS: usize = 4_000;
const MAX_REVIEW_TASK_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewOutcome {
    pub status: &'static str,
    pub text: String,
}

/// The reviewer is asked for one line that is exactly `APPROVE` or
/// `REQUEST_CHANGES`. A missing or repeated verdict fails closed, because an
/// ambiguous review must not read as approval.
pub fn parse_review_verdict(text: &str) -> &'static str {
    fn verdict(line: &str) -> Option<&'static str> {
        let line = line
            .trim()
            .trim_start_matches(|character: char| !character.is_ascii_alphanumeric());
        let rest = line.to_ascii_uppercase();
        let word_ends = |prefix: &str| {
            !rest[prefix.len()..]
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_alphabetic())
        };
        if rest.starts_with("APPROVE") && word_ends("APPROVE") {
            return Some(REVIEW_APPROVE);
        }
        for prefix in ["REQUEST_CHANGES", "REQUEST CHANGES"] {
            if rest.starts_with(prefix) && word_ends(prefix) {
                return Some(REVIEW_REQUEST_CHANGES);
            }
        }
        None
    }
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        let candidate = verdict(line).or_else(|| {
            // A label such as `Verdict: APPROVE` keeps the verdict after the
            // colon. Only the tail is read when the label itself has no verdict.
            line.rsplit_once(':').and_then(|(label, tail)| {
                if label.to_ascii_uppercase().contains("APPROVE")
                    || label.to_ascii_uppercase().contains("REQUEST")
                {
                    None
                } else {
                    verdict(tail)
                }
            })
        });
        if let Some(candidate) = candidate {
            if found.is_some() {
                return REVIEW_REQUEST_CHANGES;
            }
            found = Some(candidate);
        }
    }
    found.unwrap_or(REVIEW_REQUEST_CHANGES)
}

fn bounded_review_text(text: &str, max: usize, marker: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut capped = trimmed.chars().take(max).collect::<String>();
    capped.push_str(marker);
    capped
}

/// The commit the worker branch forked from. A review must see every change
/// the branch carries, not only its latest commit. The snapshot base is exact
/// when the worker started from a dirty source snapshot; otherwise the merge
/// base with the source branch, then the usual main or master refs, is the
/// fork point.
fn review_base(cwd: &Path, repo_root: &Path, task: &WorkerResult, commit: &str) -> Option<String> {
    if let Some(snapshot) = &task.snapshot {
        if !snapshot.base_ref.is_empty() {
            return Some(snapshot.base_ref.clone());
        }
    }
    let mut candidates = Vec::new();
    if let Ok(branch) = current_branch(repo_root) {
        candidates.push(branch);
    }
    for candidate in ["main", "master", "origin/HEAD"] {
        if !candidates.iter().any(|known| known == candidate) {
            candidates.push(candidate.to_string());
        }
    }
    for candidate in candidates {
        if let Ok(base) = git_stdout(cwd, &["merge-base", &candidate, commit]) {
            if !base.is_empty() && base != commit {
                return Some(base);
            }
        }
    }
    None
}

fn review_diff(cwd: &Path, commit: &str, base: Option<&str>) -> Result<String> {
    let output = match base {
        Some(base) => Command::new("git")
            .args(["diff", "--patch", "--no-color", "--no-ext-diff"])
            .arg(format!("{base}..{commit}"))
            .current_dir(cwd)
            .output(),
        None => Command::new("git")
            .args(["show", "--format=", "--patch", commit])
            .current_dir(cwd)
            .output(),
    }
    .with_context(|| format!("cannot read commit {commit} in {}", cwd.display()))?;
    if !output.status.success() {
        let command = if base.is_some() {
            "git diff"
        } else {
            "git show"
        };
        anyhow::bail!(
            "{command} {commit} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(bounded_review_text(
        &String::from_utf8_lossy(&output.stdout),
        MAX_REVIEW_DIFF_CHARS,
        "\n[...diff truncated]",
    ))
}

fn reviewer_prompt(
    reviewer: &RoleSpec,
    task: &WorkerResult,
    diff: &str,
    base: Option<&str>,
) -> String {
    let reported = task
        .text
        .as_deref()
        .unwrap_or("(the worker reported no text)");
    let evidence = bounded_review_text(
        reported,
        MAX_REVIEW_EVIDENCE_CHARS,
        "\n[...worker report truncated]",
    );
    let task_prompt =
        bounded_review_text(&task.prompt, MAX_REVIEW_TASK_CHARS, "\n[...task truncated]");
    let changes = match base {
        Some(base) => format!(
            "Changes: the full worker branch since {}",
            &base[..12.min(base.len())]
        ),
        None => "Changes: the latest commit only; no branch base was found".to_string(),
    };
    let previous = task
        .review_text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| {
            bounded_review_text(
                text,
                MAX_REVIEW_EVIDENCE_CHARS,
                "\n[...previous findings truncated]",
            )
        })
        .map(|text| format!("\n\nPrevious reviewer findings:\n{text}"))
        .unwrap_or_default();
    format!(
        "{prompt}\n\nTask: {title}\nTask instructions:\n{task_prompt}\n\nWorker: {provider}/{model}\nCommit: {commit}\n{changes}\n\nWorker report:\n{evidence}{previous}\n\nDiff:\n{diff}\n\nCheck the diff against the task instructions and the worker's claims. End with exactly one line that is exactly APPROVE or REQUEST_CHANGES.",
        prompt = reviewer.prompt,
        title = task.title,
        provider = task.provider,
        model = task.model,
        commit = task.commit.as_deref().unwrap_or("(none)"),
    )
}

/// The reviewer `baton exec` command for one task.
#[allow(clippy::too_many_arguments)]
fn reviewer_command(
    binary: &Path,
    cwd: &Path,
    host_id: Option<&str>,
    reviewer: &RoleSpec,
    reviewer_model: &RoleModelChoice,
    prompt: &str,
    permission_mode: PermissionMode,
    home: &Path,
    thread_id: Option<&str>,
) -> Command {
    let mut command = Command::new(binary);
    apply_host_identity(&mut command, host_id);
    command.arg("-C").arg(cwd).arg("exec");
    // A pinned reviewer thread carries the source profile pin; `exec -t`
    // resolves the same profile, model, and digest the parent snapshot
    // captured instead of the global active profile.
    if let Some(thread_id) = thread_id {
        command.arg("-t").arg(thread_id);
    }
    command.arg("-p").arg(reviewer.provider.as_str());
    // A Codex profile-derived model stays unset: the child resolves it with
    // the profile flags from its own config snapshot. Every other provider
    // passes the pinned model on argv, so a missing precreated thread cannot
    // fall back to the global active profile's default.
    if !(reviewer_model.derived_from_profile && reviewer.provider == ProviderId::Codex) {
        command.arg("-m").arg(&reviewer_model.model);
    }
    command.arg("--json");
    if let Some(effort) = reviewer.effort.as_deref() {
        command.arg("--effort").arg(effort);
    }
    apply_permission_args(&mut command, permission_mode);
    append_prompt(&mut command, prompt);
    command
        .env("BATON_HOME", home)
        .env("BATON_DISABLE_SKILL_DISPATCH", "1")
        .env("BATON_ROLE", "reviewer");
    if reviewer.provider == ProviderId::Codex {
        command.env(
            crate::config::BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV,
            crate::config::codex_profile_digest_guard_value(
                reviewer_model.codex_profile_digest.as_deref(),
            ),
        );
    }
    command
}

/// One reviewer turn over a completed worker's commit. The reviewer runs in the
/// worker worktree with a role marker, so a harness or fixture can tell the two
/// turns apart.
#[allow(clippy::too_many_arguments)]
fn review_task(
    task: &WorkerResult,
    home: &Path,
    repo_root: &Path,
    reviewer: &RoleSpec,
    binary: &Path,
    host_id: Option<&str>,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
    profiles: &SourceProfiles,
) -> ReviewOutcome {
    let Some(commit) = task.commit.as_deref() else {
        return ReviewOutcome {
            status: REVIEW_SKIPPED,
            text: "no commit to review".to_string(),
        };
    };
    if is_cancelled(cancel) {
        return ReviewOutcome {
            status: REVIEW_FAILED,
            text: "review cancelled".to_string(),
        };
    }
    let cwd = task
        .worktree
        .as_ref()
        .map(|worktree| worktree.path.clone())
        .unwrap_or_else(|| repo_root.to_path_buf());
    if let Err(error) = crate::roles::run_hooks(home, "before_review", &cwd) {
        return ReviewOutcome {
            status: REVIEW_FAILED,
            text: format!("before_review hook failed: {error}"),
        };
    }
    let base = review_base(&cwd, repo_root, task, commit);
    let diff = match review_diff(&cwd, commit, base.as_deref()) {
        Ok(diff) => diff,
        Err(error) => {
            return ReviewOutcome {
                status: REVIEW_FAILED,
                text: error.to_string(),
            };
        }
    };
    let reviewer_model = role_model_choice_for_profiles(reviewer, home, profiles);
    let reviewer_thread = profiles.pin(reviewer.provider).and_then(|_| {
        precreate_reviewer_thread(
            home,
            host_id,
            task,
            reviewer,
            profiles,
            &reviewer_model,
            &cwd,
        )
    });
    let command = reviewer_command(
        binary,
        &cwd,
        host_id,
        reviewer,
        &reviewer_model,
        &reviewer_prompt(reviewer, task, &diff, base.as_deref()),
        permission_mode,
        home,
        reviewer_thread.as_deref(),
    );
    let mut reviewer_baton_thread = reviewer_thread.clone();
    let outcome = match run_command_cancellable(command, cancel) {
        Ok(result) => {
            let parsed = parse_exec_output(&result.stdout, &result.stderr);
            if reviewer_baton_thread.is_none() {
                reviewer_baton_thread = parsed.thread_id.clone();
            }
            if !result.status.success() || parsed.phase.as_deref() != Some("completed") {
                ReviewOutcome {
                    status: REVIEW_FAILED,
                    text: parsed
                        .error
                        .unwrap_or_else(|| format!("reviewer turn exited with {}", result.status)),
                }
            } else {
                let text = parsed.text.unwrap_or_default();
                ReviewOutcome {
                    status: parse_review_verdict(&text),
                    text,
                }
            }
        }
        Err(error) => ReviewOutcome {
            status: REVIEW_FAILED,
            text: format!("cannot run reviewer: {error}"),
        },
    };
    if reviewer.provider == ProviderId::Codex {
        if let Some(thread_id) = reviewer_baton_thread {
            archive_codex_worker_thread_soon(
                home.to_path_buf(),
                host_id.map(str::to_string),
                thread_id,
            );
        }
    }
    if let Err(error) = crate::roles::run_hooks(home, "after_review", &cwd) {
        return ReviewOutcome {
            status: REVIEW_FAILED,
            text: format!(
                "after_review hook failed: {error} (verdict: {})",
                outcome.text
            ),
        };
    }
    outcome
}

pub fn review_blocked(tasks: &[WorkerResult]) -> Vec<String> {
    tasks
        .iter()
        .filter(|task| {
            matches!(
                task.review_status.as_deref(),
                Some(REVIEW_PENDING) | Some(REVIEW_REQUEST_CHANGES) | Some(REVIEW_FAILED)
            )
        })
        .map(|task| task.title.clone())
        .collect()
}

/// Re-run the reviewer over the completed worker commits of a stored run.
/// Follow-up turns that create a commit mark the task `pending`, so integration
/// stays blocked until a reviewer reads the new commit.
pub fn review_run(
    store: &BatonStore,
    home: &Path,
    cwd: &Path,
    run_id: &str,
    selection: &[usize],
    permission_override: Option<PermissionMode>,
) -> Result<RunReport> {
    let binary = baton_binary();
    review_run_with_bin(
        store,
        home,
        cwd,
        run_id,
        selection,
        permission_override,
        Some(&binary),
    )
}

fn review_run_with_bin(
    store: &BatonStore,
    home: &Path,
    cwd: &Path,
    run_id: &str,
    selection: &[usize],
    permission_override: Option<PermissionMode>,
    binary: Option<&Path>,
) -> Result<RunReport> {
    let run_id = resolve_run_id(store, run_id)?;
    let repo_root = worktree::repo_root(cwd)?;
    let registry = crate::roles::load(home)?;
    if !registry.review {
        anyhow::bail!(
            "review is disabled in roles.json; remove \"review\": false to run the reviewer"
        );
    }
    let reviewer = registry.get(RoleId::Reviewer);
    let permission_mode = permission_override.unwrap_or_else(|| {
        resolve_config(home, cwd)
            .for_provider(reviewer.provider)
            .permission_mode
    });
    let report = report_from_rows(store, cwd, &run_id)?;
    if report.tasks.is_empty() {
        anyhow::bail!("run {} has no tasks", &run_id[..8.min(run_id.len())]);
    }
    for index in selection {
        if *index == 0 || *index > report.tasks.len() {
            anyhow::bail!(
                "--task {index} is out of range (the run has {} tasks)",
                report.tasks.len()
            );
        }
    }
    let binary = binary.map(Path::to_path_buf).unwrap_or_else(baton_binary);
    let host_id = store.host_id();
    // A re-review has no source thread in hand; every precreated worker thread
    // carries the complete source snapshot from the original launch.
    let profiles = report
        .tasks
        .iter()
        .find_map(|task| task.thread_id.as_deref())
        .map(|thread_id| SourceProfiles::from_store_and_home(store, thread_id, home))
        .unwrap_or_default();
    let mut reviewed = 0usize;
    for (offset, task) in report.tasks.iter().enumerate() {
        let index = offset + 1;
        if !selection.is_empty() && !selection.contains(&index) {
            continue;
        }
        if task.status != "completed" || task.commit.is_none() {
            continue;
        }
        let outcome = review_task(
            task,
            home,
            &repo_root,
            reviewer,
            &binary,
            host_id,
            permission_mode,
            None,
            &profiles,
        );
        let reviewed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        store.set_orchestration_task_review(
            &run_id,
            &task.id,
            outcome.status,
            Some(&outcome.text),
            &reviewed_at,
        )?;
        reviewed += 1;
    }
    if reviewed == 0 {
        anyhow::bail!("no completed worker commits to review");
    }
    store.refresh_orchestration_run_status(&run_id)?;
    report_from_rows(store, cwd, &run_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowupReview {
    pub run_id: String,
    pub task_id: String,
    pub status: String,
    pub text: String,
}

/// Runs the reviewer for one worker follow-up commit. Returns None when the
/// reviewer role is disabled or the task is not part of the run.
pub fn auto_review_followup(
    store: &BatonStore,
    home: &Path,
    cwd: &Path,
    outcome: &WorkerFollowupOutcome,
    permission_override: Option<PermissionMode>,
) -> Result<Option<FollowupReview>> {
    let binary = baton_binary();
    auto_review_followup_with_bin(
        store,
        home,
        cwd,
        outcome,
        permission_override,
        Some(&binary),
    )
}

fn auto_review_followup_with_bin(
    store: &BatonStore,
    home: &Path,
    cwd: &Path,
    outcome: &WorkerFollowupOutcome,
    permission_override: Option<PermissionMode>,
    binary: Option<&Path>,
) -> Result<Option<FollowupReview>> {
    let registry = crate::roles::load(home)?;
    if !registry.review {
        return Ok(None);
    }
    let tasks = store.list_orchestration_tasks(&outcome.run_id)?;
    let Some(position) = tasks.iter().position(|task| task.id == outcome.task_id) else {
        return Ok(None);
    };
    let report = review_run_with_bin(
        store,
        home,
        cwd,
        &outcome.run_id,
        &[position + 1],
        permission_override,
        binary,
    )?;
    Ok(report.tasks.get(position).map(|task| FollowupReview {
        run_id: outcome.run_id.clone(),
        task_id: outcome.task_id.clone(),
        status: task
            .review_status
            .clone()
            .unwrap_or_else(|| "unknown".to_string()),
        text: task.review_text.clone().unwrap_or_default(),
    }))
}

#[derive(Debug, Clone)]
pub struct IntegratedTask {
    pub index: usize,
    pub title: String,
    pub branch: String,
    pub commit: String,
    pub merge_commit: String,
}

#[derive(Debug, Clone)]
pub struct SkippedTask {
    pub index: usize,
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct IntegrateConflict {
    pub index: usize,
    pub title: String,
    pub branch: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct IntegrateReport {
    pub run_id: String,
    pub repo_root: PathBuf,
    pub merged: Vec<IntegratedTask>,
    pub skipped: Vec<SkippedTask>,
    pub conflict: Option<IntegrateConflict>,
}

#[derive(Debug, Clone)]
pub struct ShippedTask {
    pub index: usize,
    pub title: String,
    pub branch: String,
    pub commit: String,
    pub pr_url: String,
}

#[derive(Debug, Clone)]
pub struct ShipReport {
    pub run_id: String,
    pub repo_root: PathBuf,
    pub remote: String,
    pub base: String,
    pub opened: Vec<ShippedTask>,
    pub skipped: Vec<SkippedTask>,
    pub failed: Vec<SkippedTask>,
}

fn ship_status(report: &ShipReport) -> &'static str {
    if !report.failed.is_empty() {
        if report.opened.is_empty() {
            "failed"
        } else {
            "partial"
        }
    } else if report.opened.is_empty() {
        "skipped"
    } else {
        "done"
    }
}

fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").args(args).current_dir(cwd).output()?;
    if !output.status.success() {
        anyhow::bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn ensure_no_worker_questions(tasks: &[OrchestrationTaskRow]) -> Result<()> {
    let waiting = tasks
        .iter()
        .filter(|task| task.status == "needs_input")
        .map(|task| task.title.as_str())
        .collect::<Vec<_>>();
    if !waiting.is_empty() {
        anyhow::bail!(
            "worker(s) waiting for input: {}; answer them before integrating or opening PRs",
            waiting.join(", ")
        );
    }
    Ok(())
}

fn ensure_reviews_clear(tasks: &[OrchestrationTaskRow]) -> Result<()> {
    let blocked = tasks
        .iter()
        .filter(|task| {
            matches!(
                task.review_status.as_deref(),
                Some(REVIEW_PENDING) | Some(REVIEW_REQUEST_CHANGES) | Some(REVIEW_FAILED)
            )
        })
        .map(|task| {
            format!(
                "{} ({})",
                task.title,
                task.review_status.as_deref().unwrap_or("unknown")
            )
        })
        .collect::<Vec<_>>();
    if !blocked.is_empty() {
        anyhow::bail!(
            "review did not approve: {}; fix the review findings before integrating or opening PRs",
            blocked.join(", ")
        );
    }
    Ok(())
}

fn moved_branch_reason(root: &Path, branch: &str, reviewed: &str) -> Result<Option<String>> {
    let reference = format!("refs/heads/{branch}");
    let head = git_stdout(root, &["rev-parse", "--verify", &reference])?;
    if head == reviewed {
        return Ok(None);
    }
    let reviewed = &reviewed[..12.min(reviewed.len())];
    let head = &head[..12.min(head.len())];
    Ok(Some(format!(
        "branch {branch} moved after its commit was recorded: recorded {reviewed}, branch head {head}; review the new head before integrating or shipping"
    )))
}

fn branch_exists(root: &Path, branch: &str) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .current_dir(root)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn conflicted_files(root: &Path) -> Vec<String> {
    Command::new("git")
        .args(["diff", "--name-only", "--diff-filter=U"])
        .current_dir(root)
        .output()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

enum BranchMergeOutcome {
    Merged(String),
    Conflict(Vec<String>),
}

fn merge_snapshot_branch(
    root: &Path,
    branch: &str,
    snapshot: &WorkerSnapshot,
    result_tree: &str,
    message: &str,
) -> Result<BranchMergeOutcome> {
    let head = git_stdout(root, &["rev-parse", "HEAD"])?;
    let merge_base = format!("--merge-base={}", snapshot.tree);
    let output = Command::new("git")
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            &merge_base,
            "HEAD",
            result_tree,
        ])
        .current_dir(root)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut lines = stdout.lines();
    let tree = lines.next().unwrap_or("").trim().to_string();
    if tree.is_empty() {
        anyhow::bail!(
            "snapshot-aware merge failed before producing a tree: {}",
            stderr.trim()
        );
    }
    if output.status.success() {
        let current = git_stdout(root, &["rev-parse", "HEAD"])?;
        if current != head {
            anyhow::bail!("source HEAD moved during snapshot integration; retry");
        }
        let merge_commit = git_stdout(
            root,
            &[
                "commit-tree",
                &tree,
                "-p",
                &head,
                "-p",
                branch,
                "-m",
                message,
            ],
        )?;
        let fast_forward = Command::new("git")
            .args(["merge", "--ff-only", &merge_commit])
            .current_dir(root)
            .output()?;
        if !fast_forward.status.success() {
            anyhow::bail!(
                "snapshot merge commit {merge_commit} could not fast-forward the source: {}",
                String::from_utf8_lossy(&fast_forward.stderr).trim()
            );
        }
        return Ok(BranchMergeOutcome::Merged(merge_commit));
    }
    let files = lines
        .take_while(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if files.is_empty() {
        anyhow::bail!("snapshot-aware merge failed: {}", stderr.trim());
    }
    Ok(BranchMergeOutcome::Conflict(files))
}

fn merge_branch(
    root: &Path,
    branch: &str,
    snapshot: Option<&WorkerSnapshot>,
    message: &str,
) -> Result<BranchMergeOutcome> {
    if let Some(snapshot) = snapshot {
        let result_tree =
            worktree::snapshot_result_tree(root, &snapshot.base_ref, &snapshot.tree, branch)?;
        return merge_snapshot_branch(root, branch, snapshot, &result_tree, message);
    }
    let output = Command::new("git")
        .args(["merge", "--no-ff", branch, "-m", message])
        .current_dir(root)
        .output()?;
    if output.status.success() {
        return Ok(BranchMergeOutcome::Merged(git_stdout(
            root,
            &["rev-parse", "HEAD"],
        )?));
    }
    let files = conflicted_files(root);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let _ = Command::new("git")
        .args(["merge", "--abort"])
        .current_dir(root)
        .output();
    if files.is_empty() {
        anyhow::bail!("git merge failed: {stderr}");
    }
    Ok(BranchMergeOutcome::Conflict(files))
}

pub fn integrate(
    store: &BatonStore,
    cwd: &Path,
    run_id: &str,
    selection: &[usize],
) -> Result<IntegrateReport> {
    let run_id = resolve_run_id(store, run_id)?;
    ensure_run_ready_for_git(store, &run_id)?;
    let repo_root = worktree::repo_root(cwd)?;
    if worktree::is_dirty(&repo_root)? {
        anyhow::bail!(
            "source checkout has uncommitted changes; commit or stash them before integrating"
        );
    }
    let tasks = store.list_orchestration_tasks(&run_id)?;
    if tasks.is_empty() {
        anyhow::bail!("run {} has no tasks", &run_id[..8.min(run_id.len())]);
    }
    ensure_no_worker_questions(&tasks)?;
    ensure_reviews_clear(&tasks)?;
    for index in selection {
        if *index == 0 || *index > tasks.len() {
            anyhow::bail!(
                "--task {index} is out of range (the run has {} tasks)",
                tasks.len()
            );
        }
    }
    let short_run = &run_id[..8.min(run_id.len())];
    let mut report = IntegrateReport {
        run_id: run_id.clone(),
        repo_root: repo_root.clone(),
        merged: Vec::new(),
        skipped: Vec::new(),
        conflict: None,
    };
    for (offset, task) in tasks.iter().enumerate() {
        let index = offset + 1;
        if !selection.is_empty() && !selection.contains(&index) {
            continue;
        }
        if task.status != "completed" {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("worker status is {}", task.status),
            });
            continue;
        }
        if task.merged_at.is_some() {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: "already merged".to_string(),
            });
            continue;
        }
        let Some(branch) = task.branch.as_deref() else {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: "worker has no branch".to_string(),
            });
            continue;
        };
        if task.commit_sha.is_none() {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: "worker produced no commit".to_string(),
            });
            continue;
        }
        if !branch_exists(&repo_root, branch) {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("branch {branch} no longer exists"),
            });
            continue;
        }
        let reviewed = task.commit_sha.as_deref().unwrap_or_default();
        if let Some(reason) = moved_branch_reason(&repo_root, branch, reviewed)? {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason,
            });
            continue;
        }
        let message = format!("baton: merge {} ({short_run})", task.title);
        let snapshot = match (task.snapshot_base.as_deref(), task.snapshot_tree.as_deref()) {
            (Some(base_ref), Some(tree)) => Some(WorkerSnapshot {
                base_ref: base_ref.to_string(),
                tree: tree.to_string(),
            }),
            _ => None,
        };
        match merge_branch(&repo_root, branch, snapshot.as_ref(), &message)? {
            BranchMergeOutcome::Merged(merge_commit) => {
                let merged_at =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                store.mark_orchestration_task_merged(&task.id, &merged_at)?;
                report.merged.push(IntegratedTask {
                    index,
                    title: task.title.clone(),
                    branch: branch.to_string(),
                    commit: task.commit_sha.clone().unwrap_or_default(),
                    merge_commit,
                });
            }
            BranchMergeOutcome::Conflict(files) => {
                report.conflict = Some(IntegrateConflict {
                    index,
                    title: task.title.clone(),
                    branch: branch.to_string(),
                    files,
                });
                break;
            }
        }
    }
    Ok(report)
}

pub fn resolve_run_id(store: &BatonStore, run_id: &str) -> Result<String> {
    resolve_run_id_opt(store, run_id)?
        .ok_or_else(|| anyhow::anyhow!("no orchestration run matches {run_id}"))
}

/// Resolve a run id that may not have a row yet. An async start returns its
/// id before the child creates the row, so a waiter treats None as pending
/// instead of failing.
pub fn resolve_run_id_opt(store: &BatonStore, run_id: &str) -> Result<Option<String>> {
    let runs = store.find_orchestration_runs(run_id)?;
    if let Some(exact) = runs.iter().find(|run| run.id == run_id) {
        return Ok(Some(exact.id.clone()));
    }
    // A full UUID is a complete identity, and an async start may return it
    // before its row exists. Never resolve it to a longer id by prefix.
    if uuid::Uuid::parse_str(run_id).is_ok() {
        return Ok(None);
    }
    let matches = runs
        .iter()
        .filter(|run| run.id.starts_with(run_id))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [] => Ok(None),
        [run] => Ok(Some(run.id.clone())),
        _ => anyhow::bail!("run id {run_id} is ambiguous; use more characters"),
    }
}

pub fn archive(store: &BatonStore, run_id: &str) -> Result<String> {
    let run_id = resolve_run_id(store, run_id)?;
    let run = store
        .find_orchestration_runs(&run_id)?
        .into_iter()
        .find(|run| run.id == run_id)
        .ok_or_else(|| anyhow::anyhow!("no orchestration run matches {run_id}"))?;
    if run.status == "running" {
        anyhow::bail!(
            "run {} is still running; archive it after it finishes",
            &run_id[..8.min(run_id.len())]
        );
    }
    store.archive_orchestration_run(&run_id)?;
    Ok(run_id)
}

/// A run that is still producing workers, or one the user cancelled, cannot
/// merge or ship. The model already restricts those actions to settled
/// verdicts; this keeps the code at the same boundary.
fn ensure_run_ready_for_git(store: &BatonStore, run_id: &str) -> Result<()> {
    let run = store
        .find_orchestration_runs(run_id)?
        .into_iter()
        .find(|run| run.id == run_id)
        .ok_or_else(|| anyhow::anyhow!("no orchestration run matches {run_id}"))?;
    let short = &run_id[..8.min(run_id.len())];
    match run.status.as_str() {
        "planning" | "running" => anyhow::bail!(
            "run {short} is still running; wait for it to finish before integrating or shipping"
        ),
        "cancelled" => {
            anyhow::bail!("run {short} is cancelled; a cancelled run does not merge or ship")
        }
        _ => Ok(()),
    }
}

fn current_branch(root: &Path) -> Result<String> {
    let branch = git_stdout(root, &["branch", "--show-current"])?;
    if branch.is_empty() {
        anyhow::bail!("source checkout is not on a branch; check out the PR base branch first");
    }
    Ok(branch)
}

fn remote_name(root: &Path) -> Result<String> {
    let remotes = git_stdout(root, &["remote"])?;
    let remotes = remotes
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    if remotes.contains(&"origin") {
        return Ok("origin".to_string());
    }
    match remotes.as_slice() {
        [] => anyhow::bail!("source checkout has no git remote; add one before opening PRs"),
        [remote] => Ok((*remote).to_string()),
        _ => anyhow::bail!(
            "source checkout has multiple remotes and no origin; add an origin remote or push the worker branch manually"
        ),
    }
}

pub fn open_prs(
    store: &BatonStore,
    cwd: &Path,
    run_id: &str,
    selection: &[usize],
) -> Result<ShipReport> {
    open_prs_with_binaries(store, cwd, run_id, selection, None, None, None)
}

#[cfg(test)]
fn open_prs_with_gh(
    store: &BatonStore,
    cwd: &Path,
    run_id: &str,
    selection: &[usize],
    gh_bin: Option<&Path>,
) -> Result<ShipReport> {
    open_prs_with_binaries(store, cwd, run_id, selection, gh_bin, None, None)
}

fn open_prs_with_binaries(
    store: &BatonStore,
    cwd: &Path,
    run_id: &str,
    selection: &[usize],
    gh_bin: Option<&Path>,
    glab_bin: Option<&Path>,
    forge_override: Option<Forge>,
) -> Result<ShipReport> {
    let run_id = resolve_run_id(store, run_id)?;
    ensure_run_ready_for_git(store, &run_id)?;
    let repo_root = worktree::repo_root(cwd)?;
    let tasks = store.list_orchestration_tasks(&run_id)?;
    if tasks.is_empty() {
        anyhow::bail!("run {} has no tasks", &run_id[..8.min(run_id.len())]);
    }
    ensure_no_worker_questions(&tasks)?;
    ensure_reviews_clear(&tasks)?;
    for index in selection {
        if *index == 0 || *index > tasks.len() {
            anyhow::bail!(
                "--task {index} is out of range (the run has {} tasks)",
                tasks.len()
            );
        }
    }
    let remote = remote_name(&repo_root)?;
    let base = current_branch(&repo_root)?;
    // Read the configured URL, not the insteadOf-rewritten one. A rewrite
    // can point sends at a mirror while the forge is still GitLab.
    let remote_url = git_stdout(
        &repo_root,
        &["config", "--get", &format!("remote.{remote}.url")],
    )
    .with_context(|| format!("cannot read the URL for remote {remote}"))?;
    let forge = forge_override.unwrap_or_else(|| Forge::from_remote(&remote_url));
    let gh = gh_bin
        .map(Path::to_path_buf)
        .unwrap_or_else(git_workflow::gh_binary);
    let glab = glab_bin
        .map(Path::to_path_buf)
        .unwrap_or_else(git_workflow::glab_binary);
    let short_run = run_id.chars().take(8).collect::<String>();
    let mut report = ShipReport {
        run_id,
        repo_root: repo_root.clone(),
        remote: remote.clone(),
        base: base.clone(),
        opened: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
    };
    for (offset, task) in tasks.iter().enumerate() {
        let index = offset + 1;
        if !selection.is_empty() && !selection.contains(&index) {
            continue;
        }
        if task.status != "completed" {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("worker status is {}", task.status),
            });
            continue;
        }
        if let Some(pr_url) = &task.pr_url {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("{} already recorded: {pr_url}", forge.request_short()),
            });
            continue;
        }
        if task.merged_at.is_some() {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: "already merged into the source checkout".to_string(),
            });
            continue;
        }
        let Some(commit) = task.commit_sha.as_deref() else {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: "worker produced no commit".to_string(),
            });
            continue;
        };
        let Some(branch) = task.branch.as_deref() else {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: "worker has no branch".to_string(),
            });
            continue;
        };
        if !branch_exists(&repo_root, branch) {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("branch {branch} no longer exists"),
            });
            continue;
        }
        if let Some(reason) = moved_branch_reason(&repo_root, branch, commit)? {
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason,
            });
            continue;
        }
        if let Err(error) = git_stdout(&repo_root, &["push", "-u", &remote, branch]) {
            report.failed.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("cannot push {branch}: {error}"),
            });
            continue;
        }
        if let Some(pr_url) =
            git_workflow::existing_branch_request(forge, &repo_root, branch, &gh, &glab)
        {
            store.mark_orchestration_task_pr(&task.id, &pr_url)?;
            report.skipped.push(SkippedTask {
                index,
                title: task.title.clone(),
                reason: format!("{} already exists: {pr_url}", forge.request_short()),
            });
            continue;
        }
        let title = format!("baton: {} ({short_run})", task.title);
        let body = format!(
            "Run: {short_run}
Worker: [{index}] {}
Harness: {}/{}

Created by baton orchestration.",
            task.title, task.provider, task.model
        );
        let pr_url = match git_workflow::open_branch_request(
            &git_workflow::BranchRequest {
                forge,
                root: &repo_root,
                repo: None,
                branch,
                base: &base,
                title: &title,
                body: &body,
            },
            &gh,
            &glab,
        ) {
            Ok(outcome) => outcome.url,
            Err(error) => {
                report.failed.push(SkippedTask {
                    index,
                    title: task.title.clone(),
                    reason: error.to_string(),
                });
                continue;
            }
        };
        store.mark_orchestration_task_pr(&task.id, &pr_url)?;
        report.opened.push(ShippedTask {
            index,
            title: task.title.clone(),
            branch: branch.to_string(),
            commit: commit.to_string(),
            pr_url,
        });
    }
    Ok(report)
}

pub fn render_ship(report: &ShipReport) -> String {
    let short_run = &report.run_id[..8.min(report.run_id.len())];
    let mut lines = vec![
        format!("ship: {short_run}  {}", ship_status(report)),
        format!("source: {}", report.repo_root.display()),
        format!("remote: {} -> {}", report.remote, report.base),
    ];
    for task in &report.opened {
        lines.push(format!(
            "  opened [{}] {} | {} -> {}",
            task.index, task.title, task.branch, task.pr_url
        ));
    }
    for task in &report.skipped {
        lines.push(format!(
            "  skipped [{}] {} | {}",
            task.index, task.title, task.reason
        ));
    }
    for task in &report.failed {
        lines.push(format!(
            "  failed [{}] {} | {}",
            task.index, task.title, task.reason
        ));
    }
    lines.join("\n")
}

pub fn ship_to_json(report: &ShipReport) -> serde_json::Value {
    serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "run_id": report.run_id,
        "repo_root": report.repo_root.display().to_string(),
        "remote": report.remote,
        "base": report.base,
        "status": ship_status(report),
        "opened": report.opened.iter().map(|task| serde_json::json!({
            "task": task.index,
            "title": task.title,
            "branch": task.branch,
            "commit": task.commit,
            "pr_url": task.pr_url,
        })).collect::<Vec<_>>(),
        "skipped": report.skipped.iter().map(|task| serde_json::json!({
            "task": task.index,
            "title": task.title,
            "reason": task.reason,
        })).collect::<Vec<_>>(),
        "failed": report.failed.iter().map(|task| serde_json::json!({
            "task": task.index,
            "title": task.title,
            "reason": task.reason,
        })).collect::<Vec<_>>(),
    })
}

pub fn render_integrate(report: &IntegrateReport) -> String {
    let short_run = &report.run_id[..8.min(report.run_id.len())];
    let mut lines = vec![
        format!(
            "integrate: {short_run}  {}",
            if report.conflict.is_some() {
                "conflict"
            } else {
                "done"
            }
        ),
        format!("source: {}", report.repo_root.display()),
    ];
    for task in &report.merged {
        lines.push(format!(
            "  merged [{}] {} | {} -> {}",
            task.index,
            task.title,
            task.branch,
            &task.merge_commit[..8.min(task.merge_commit.len())]
        ));
    }
    for task in &report.skipped {
        lines.push(format!(
            "  skipped [{}] {} | {}",
            task.index, task.title, task.reason
        ));
    }
    if let Some(conflict) = &report.conflict {
        lines.push(format!(
            "  conflict [{}] {} | {}",
            conflict.index, conflict.title, conflict.branch
        ));
        if !conflict.files.is_empty() {
            lines.push(format!("      files: {}", conflict.files.join(", ")));
        }
    }
    lines.join("\n")
}

pub fn integrate_to_json(report: &IntegrateReport) -> serde_json::Value {
    serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "run_id": report.run_id,
        "repo_root": report.repo_root.display().to_string(),
        "status": if report.conflict.is_some() { "conflict" } else { "done" },
        "merged": report.merged.iter().map(|task| serde_json::json!({
            "task": task.index,
            "title": task.title,
            "branch": task.branch,
            "commit": task.commit,
            "merge_commit": task.merge_commit,
        })).collect::<Vec<_>>(),
        "skipped": report.skipped.iter().map(|task| serde_json::json!({
            "task": task.index,
            "title": task.title,
            "reason": task.reason,
        })).collect::<Vec<_>>(),
        "conflict": report.conflict.as_ref().map(|conflict| serde_json::json!({
            "task": conflict.index,
            "title": conflict.title,
            "branch": conflict.branch,
            "files": conflict.files,
        })),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn plan(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    max_tasks: usize,
    plan_path: Option<&Path>,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
) -> Result<Plan> {
    plan_with_context(
        goal,
        cwd,
        home,
        coordinator_provider,
        max_tasks,
        plan_path,
        permission_mode,
        cancel,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn plan_with_context(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    max_tasks: usize,
    plan_path: Option<&Path>,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
    conversation_context: Option<&str>,
) -> Result<Plan> {
    plan_with_context_profiles(
        goal,
        cwd,
        home,
        coordinator_provider,
        max_tasks,
        plan_path,
        permission_mode,
        cancel,
        conversation_context,
        &SourceProfiles::default(),
    )
}

/// Plans under the source thread's profile pins, for a TUI orchestration
/// launched from a thread that pins at least one provider.
#[allow(clippy::too_many_arguments)]
pub fn plan_with_context_profiles(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    max_tasks: usize,
    plan_path: Option<&Path>,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
    conversation_context: Option<&str>,
    profiles: &SourceProfiles,
) -> Result<Plan> {
    plan_with_progress_profiles(
        goal,
        cwd,
        home,
        coordinator_provider,
        max_tasks,
        plan_path,
        permission_mode,
        cancel,
        conversation_context,
        None,
        profiles,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn plan_with_progress(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    max_tasks: usize,
    plan_path: Option<&Path>,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
    conversation_context: Option<&str>,
    progress: Option<&ProgressFn<'_>>,
) -> Result<Plan> {
    plan_with_progress_profiles(
        goal,
        cwd,
        home,
        coordinator_provider,
        max_tasks,
        plan_path,
        permission_mode,
        cancel,
        conversation_context,
        progress,
        &SourceProfiles::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_with_progress_profiles(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    max_tasks: usize,
    plan_path: Option<&Path>,
    permission_mode: PermissionMode,
    cancel: Option<&OrchestrationCancel>,
    conversation_context: Option<&str>,
    progress: Option<&ProgressFn<'_>>,
    profiles: &SourceProfiles,
) -> Result<Plan> {
    if max_tasks == 0 {
        anyhow::bail!("max tasks must be at least 1");
    }
    if max_tasks > MAX_TASKS {
        anyhow::bail!("max tasks must be at most {MAX_TASKS}");
    }
    if goal.len() > MAX_ORCHESTRATION_GOAL_BYTES {
        anyhow::bail!("orchestration goal exceeds {MAX_ORCHESTRATION_GOAL_BYTES} bytes");
    }
    if is_cancelled(cancel) {
        anyhow::bail!(CANCELLED_ERROR);
    }
    let registry = crate::roles::load(home)?;
    let orchestrator = registry.get(RoleId::Orchestrator);
    let planner = registry.get(RoleId::Planner);
    let implementor = registry.get(RoleId::Implementor);
    let coordinator_choice = role_model_choice_for_profiles(
        registry.get(coordinator_role_for(goal, plan_path)),
        home,
        profiles,
    );
    let coordinator_model_derived = coordinator_choice.derived_from_profile;
    let policy = crate::policy::load()?;
    if let Some(reason) = policy
        .as_ref()
        .and_then(|policy| policy.provider_denial(&coordinator_provider.into()))
    {
        anyhow::bail!("{reason}");
    }
    let mut available = available_providers(coordinator_provider);
    if let Some(policy) = policy.as_ref() {
        available.retain(|provider| policy.provider_denial(&(*provider).into()).is_none());
    }
    let default_worker =
        default_worker_provider(&available, coordinator_provider, implementor.provider);
    let normalization_role = if available.contains(&implementor.provider) {
        implementor
    } else {
        planner
    };
    let greeting = coordinator_role_for(goal, plan_path) == RoleId::Orchestrator;
    let mut plan = match plan_path {
        Some(path) => {
            emit(
                progress,
                OrchestrationProgress::PlannerPhase {
                    status: "before_plan hooks".into(),
                },
            );
            crate::roles::run_hooks_from(&registry, "before_plan", cwd)?;
            load_plan(path, max_tasks)?
        }
        None if greeting => fallback_plan_from_role(goal, orchestrator, home, profiles),
        None => run_planner(
            goal,
            cwd,
            home,
            coordinator_provider,
            &coordinator_choice.model,
            coordinator_model_derived,
            coordinator_choice.codex_profile_digest.as_deref(),
            max_tasks,
            permission_mode,
            cancel,
            &available,
            &registry,
            planner.effort.as_deref(),
            default_worker,
            conversation_context,
            profiles,
            progress,
        )?,
    };
    if plan_path.is_none() && !greeting {
        // Planner output is untrusted metadata. Baton always applies the role
        // defaults itself, even when the model copied this marker into JSON.
        plan.role_defaults_applied = false;
    }
    if !plan.role_defaults_applied {
        if !greeting {
            normalize_plan_for_role(&mut plan, normalization_role, home, profiles);
        }
        plan.role_defaults_applied = true;
    }
    if plan_path.is_some() {
        emit(
            progress,
            OrchestrationProgress::PlannerPhase {
                status: "after_plan hooks".into(),
            },
        );
        plan = finish_plan(plan, &registry, cwd)?;
    }
    Ok(plan)
}

pub struct RunOptions<'a> {
    pub coordinator_provider: ProviderId,
    pub coordinator_model: &'a str,
    pub max_tasks: usize,
    pub plan_path: Option<&'a Path>,
    pub permission_mode: PermissionMode,
}

pub fn run(
    goal: &str,
    cwd: &Path,
    home: &Path,
    options: RunOptions<'_>,
    store: &BatonStore,
) -> Result<RunReport> {
    run_with_progress(
        goal,
        cwd,
        home,
        options.coordinator_provider,
        options.coordinator_model,
        options.max_tasks,
        options.plan_path,
        store,
        options.permission_mode,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_with_progress(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    coordinator_model: &str,
    max_tasks: usize,
    plan_path: Option<&Path>,
    store: &BatonStore,
    permission_mode: PermissionMode,
    progress: Option<&ProgressFn<'_>>,
    cancel: Option<&OrchestrationCancel>,
) -> Result<RunReport> {
    run_with_progress_and_context(
        goal,
        cwd,
        home,
        coordinator_provider,
        coordinator_model,
        max_tasks,
        plan_path,
        store,
        permission_mode,
        progress,
        cancel,
        None,
        None,
    )
}

/// A caller-supplied run id must be a canonical UUID. The async start mints
/// one, and a full UUID is exact-only in the waiter, so a pending id cannot
/// resolve to a longer id that shares its first characters.
pub fn validate_run_id(id: &str) -> Result<()> {
    let parsed = uuid::Uuid::parse_str(id)
        .map_err(|_| anyhow::anyhow!("run id must be a canonical UUID"))?;
    if parsed.to_string() != id {
        anyhow::bail!("run id must be a canonical lowercase UUID");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_with_progress_and_context(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    coordinator_model: &str,
    max_tasks: usize,
    plan_path: Option<&Path>,
    store: &BatonStore,
    permission_mode: PermissionMode,
    progress: Option<&ProgressFn<'_>>,
    cancel: Option<&OrchestrationCancel>,
    conversation_context: Option<&str>,
    run_id: Option<&str>,
) -> Result<RunReport> {
    run_with_progress_and_context_profiles(
        goal,
        cwd,
        home,
        coordinator_provider,
        coordinator_model,
        max_tasks,
        plan_path,
        store,
        permission_mode,
        progress,
        cancel,
        conversation_context,
        run_id,
        &SourceProfiles::default(),
    )
}

/// Runs under the source thread's profile pins: the coordinator, every worker
/// thread, and the reviewer all resolve the same profile the source thread
/// does.
#[allow(clippy::too_many_arguments)]
pub fn run_with_progress_and_context_profiles(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    coordinator_model: &str,
    max_tasks: usize,
    plan_path: Option<&Path>,
    store: &BatonStore,
    permission_mode: PermissionMode,
    progress: Option<&ProgressFn<'_>>,
    cancel: Option<&OrchestrationCancel>,
    conversation_context: Option<&str>,
    run_id: Option<&str>,
    profiles: &SourceProfiles,
) -> Result<RunReport> {
    run_with_worker_bin_and_progress(
        goal,
        cwd,
        home,
        coordinator_provider,
        coordinator_model,
        max_tasks,
        plan_path,
        store,
        None,
        progress,
        cancel,
        permission_mode,
        conversation_context,
        run_id,
        profiles,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn run_with_worker_bin(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    coordinator_model: &str,
    max_tasks: usize,
    plan_path: Option<&Path>,
    store: &BatonStore,
    worker_bin: Option<&Path>,
    permission_mode: PermissionMode,
) -> Result<RunReport> {
    run_with_worker_bin_and_progress(
        goal,
        cwd,
        home,
        coordinator_provider,
        coordinator_model,
        max_tasks,
        plan_path,
        store,
        worker_bin,
        None,
        None,
        permission_mode,
        None,
        None,
        &SourceProfiles::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_with_worker_bin_and_progress(
    goal: &str,
    cwd: &Path,
    home: &Path,
    coordinator_provider: ProviderId,
    coordinator_model: &str,
    max_tasks: usize,
    plan_path: Option<&Path>,
    store: &BatonStore,
    worker_bin: Option<&Path>,
    progress: Option<&ProgressFn<'_>>,
    cancel: Option<&OrchestrationCancel>,
    permission_mode: PermissionMode,
    conversation_context: Option<&str>,
    run_id: Option<&str>,
    profiles: &SourceProfiles,
) -> Result<RunReport> {
    if max_tasks == 0 {
        anyhow::bail!("max tasks must be at least 1");
    }
    if let Some(id) = run_id {
        validate_run_id(id)?;
    }
    if is_cancelled(cancel) {
        anyhow::bail!(CANCELLED_ERROR);
    }
    let host_id = store.host_id().map(str::to_string);
    let registry = crate::roles::load(home)?;
    let implementor = registry.get(RoleId::Implementor);
    let implementor_prompt = implementor.prompt.clone();
    let repo_root = worktree::repo_root(cwd).context("orchestrate requires a git repository")?;
    let plan = plan_with_progress_profiles(
        goal,
        cwd,
        home,
        coordinator_provider,
        max_tasks,
        plan_path,
        permission_mode,
        cancel,
        conversation_context,
        progress,
        profiles,
    )?;
    let run_id = run_id
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if plan.tasks.is_empty() {
        if is_cancelled(cancel) {
            anyhow::bail!(CANCELLED_ERROR);
        }
        let Some(reply) = plan.reply.clone() else {
            anyhow::bail!("planner returned neither tasks nor a reply");
        };
        let environment = crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into());
        let start_audit = crate::audit::event(
            crate::audit::LOCAL_CLI_ACTOR,
            &environment,
            Some(&run_id),
            None,
            crate::audit::AuditAction::OrchestrationStart,
            &serde_json::json!({
                "run_id": &run_id,
                "coordinator_provider": coordinator_provider.as_str(),
                "coordinator_model": coordinator_model,
                "tasks": 0,
                "dirty_source": false,
                "reply": true,
            }),
        )?;
        store.create_orchestration_run_owned_with_audit(
            &NewOrchestrationRun::new(
                &run_id,
                goal,
                coordinator_provider,
                coordinator_model,
                Some(&reply),
                &serde_json::to_string(&plan)?,
                false,
            ),
            Some(std::process::id()),
            crate::process::current_process_start().as_deref(),
            &start_audit,
        )?;
        emit(
            progress,
            OrchestrationProgress::PlanReady {
                summary: Some(reply.clone()),
                tasks: Vec::new(),
            },
        );
        let settle_audit = crate::audit::event(
            crate::audit::LOCAL_CLI_ACTOR,
            &environment,
            Some(&run_id),
            None,
            crate::audit::AuditAction::OrchestrationSettle,
            &serde_json::json!({
                "run_id": &run_id,
                "status": "completed",
                "tasks": 0,
                "reply": true,
            }),
        )?;
        store.finish_orchestration_run_with_audit(&run_id, RunVerdict::Completed, &settle_audit)?;
        return Ok(RunReport {
            run_id,
            goal: goal.to_string(),
            coordinator_provider,
            coordinator_model: coordinator_model.to_string(),
            summary: Some(reply),
            plan,
            repo_root: Some(repo_root),
            dirty_source: false,
            status: "completed".to_string(),
            archived_at: None,
            tasks: Vec::new(),
        });
    }
    // Capture the source after planning so workers see the latest dirty state.
    let dirty_source = worktree::is_dirty(&repo_root).unwrap_or(false);
    let repo_snapshot = if dirty_source {
        worktree::snapshot(&repo_root)?
    } else {
        None
    };
    let setup_root =
        worktree::project_identity_root(&repo_root).unwrap_or_else(|| repo_root.clone());
    let worker_setup = match crate::project_setup::trusted_setup(store, &setup_root)
        .context("cannot check the project setup trust")?
    {
        crate::project_setup::SetupDecision::Trusted(project) => Some(WorkerSetup {
            source_root: setup_root,
            project,
        }),
        _ => None,
    };
    let setup_audits = Mutex::new(Vec::new());
    let summary = plan.summary.clone();
    let owner_pid = std::process::id();
    let owner_start = crate::process::current_process_start();
    let audit = crate::audit::event(
        crate::audit::LOCAL_CLI_ACTOR,
        &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
        Some(&run_id),
        None,
        crate::audit::AuditAction::OrchestrationStart,
        &serde_json::json!({
            "run_id": run_id,
            "coordinator_provider": coordinator_provider.as_str(),
            "coordinator_model": coordinator_model,
            "tasks": plan.tasks.len(),
            "dirty_source": dirty_source,
        }),
    )?;
    store.create_orchestration_run_owned_with_audit(
        &NewOrchestrationRun::new(
            &run_id,
            goal,
            coordinator_provider,
            coordinator_model,
            summary.as_deref(),
            &serde_json::to_string(&plan)?,
            dirty_source,
        ),
        Some(owner_pid),
        owner_start.as_deref(),
        &audit,
    )?;
    emit(
        progress,
        OrchestrationProgress::PlanReady {
            summary: summary.clone(),
            tasks: plan.tasks.clone(),
        },
    );
    let gate = AdmissionGate::new(&plan);
    let mut results = std::thread::scope(|scope| {
        let handles = plan
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| {
                let fallback_provider = crate::types::ProviderKey::parse(task.provider.trim())
                    .unwrap_or_else(|| ProviderId::Codex.into());
                let fallback = WorkerFallback {
                    index,
                    title: task.title.clone(),
                    provider: fallback_provider.clone(),
                    model: worker_model(task, home, cwd, &fallback_provider, profiles),
                    effort: task.effort.clone(),
                    prompt: task.prompt.clone(),
                };
                let run_id = run_id.clone();
                let home = home.to_path_buf();
                let cwd = cwd.to_path_buf();
                let repo_root = repo_root.clone();
                let worker_bin = worker_bin.map(Path::to_path_buf);
                let host_id = host_id.clone();
                let implementor_prompt = implementor_prompt.clone();
                let worker_snapshot = repo_snapshot.as_ref();
                let worker_setup = worker_setup.as_ref();
                let setup_audits = &setup_audits;
                let gate = &gate;
                let gate_fallback = WorkerFallback {
                    index: fallback.index,
                    title: fallback.title.clone(),
                    provider: fallback.provider.clone(),
                    model: fallback.model.clone(),
                    effort: fallback.effort.clone(),
                    prompt: fallback.prompt.clone(),
                };
                let handle = scope.spawn(move || match gate.admit(index, cancel) {
                    Admission::Start => {
                        let result = run_worker(WorkerRun {
                            task,
                            index,
                            run_id: &run_id,
                            home: &home,
                            cwd: &cwd,
                            repo_root: Some(repo_root.as_path()),
                            repo_snapshot: worker_snapshot,
                            worker_bin: worker_bin.as_deref(),
                            host_id: host_id.as_deref(),
                            implementor_prompt: &implementor_prompt,
                            goal,
                            progress,
                            cancel,
                            permission_mode,
                            worker_setup,
                            setup_audits,
                            quiet_after: worker_quiet_after(),
                            profiles,
                        });
                        gate.settle(index, result.1.status == "completed");
                        result
                    }
                    Admission::Blocked { dependency, status } => {
                        let error = if status == AdmissionState::Skipped {
                            format!("not run: task {dependency} was skipped")
                        } else {
                            format!("not run: task {dependency} did not complete")
                        };
                        let result = blocked_worker(&gate_fallback, "skipped", error);
                        emit(
                            progress,
                            OrchestrationProgress::WorkerFinished {
                                index: index + 1,
                                title: result.1.title.clone(),
                                status: result.1.status.clone(),
                                commit: None,
                                error: result.1.error.clone(),
                            },
                        );
                        result
                    }
                    Admission::Cancelled => {
                        let result = blocked_worker(
                            &gate_fallback,
                            "cancelled",
                            "cancelled before its dependencies finished".to_string(),
                        );
                        emit(
                            progress,
                            OrchestrationProgress::WorkerFinished {
                                index: index + 1,
                                title: result.1.title.clone(),
                                status: result.1.status.clone(),
                                commit: None,
                                error: result.1.error.clone(),
                            },
                        );
                        result
                    }
                });
                (handle, fallback)
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|(handle, fallback)| match handle.join() {
                Ok(result) => result,
                Err(_) => {
                    gate.abandon(fallback.index);
                    let (index, result) = panicked_worker(&fallback);
                    emit(
                        progress,
                        OrchestrationProgress::WorkerFinished {
                            index: index + 1,
                            title: result.title.clone(),
                            status: result.status.clone(),
                            commit: None,
                            error: result.error.clone(),
                        },
                    );
                    (index, result)
                }
            })
            .collect::<Vec<_>>()
    });
    results.sort_by_key(|(index, _)| *index);
    let mut setup_warnings: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for record in setup_audits
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        if let Some(warning) = crate::project_setup::write_audit(
            store,
            home,
            crate::audit::LOCAL_CLI_ACTOR,
            &record.source_root,
            &record.report,
            Some(&record.worktree),
        ) {
            setup_warnings.entry(record.index).or_default().push(
                crate::sanitize::sanitize_single_line(&format!(
                    "cannot write the project setup audit row: {warning}"
                )),
            );
        }
    }
    let reviewer = registry.get(RoleId::Reviewer);
    let review_enabled = registry.review;
    let reviewer_bin = worker_bin
        .map(Path::to_path_buf)
        .unwrap_or_else(baton_binary);
    let mut tasks = Vec::new();
    for (position, (_, mut task)) in results.into_iter().enumerate() {
        if let Some(warnings) = setup_warnings.remove(&position) {
            let warning = warnings.join("; ");
            task.error = Some(match task.error.take() {
                Some(error) => format!("{error} | {warning}"),
                None => warning,
            });
        }
        store.add_orchestration_task(&NewOrchestrationTask {
            id: &task.id,
            run_id: &run_id,
            position: (position + 1) as i64,
            title: &task.title,
            provider: &task.provider,
            model: &task.model,
            prompt: &task.prompt,
            worktree_path: task
                .worktree
                .as_ref()
                .map(|worktree| worktree.path.to_string_lossy().to_string())
                .as_deref(),
            branch: task
                .worktree
                .as_ref()
                .map(|worktree| worktree.branch.as_str()),
            commit_sha: task.commit.as_deref(),
            thread_id: task.thread_id.as_deref(),
            status: &task.status,
            text: task.text.as_deref(),
            error: task.error.as_deref(),
            created_at: &task.created_at,
            finished_at: Some(&task.finished_at),
            snapshot_base: task
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.base_ref.as_str()),
            snapshot_tree: task
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.tree.as_str()),
            reasoning_effort: task.effort.as_deref(),
        })?;
        if task.status == "completed" && task.commit.is_some() {
            let outcome = if review_enabled {
                emit(
                    progress,
                    OrchestrationProgress::WorkerFinished {
                        index: position + 1,
                        title: format!("review {}", task.title),
                        status: "running".to_string(),
                        commit: task.commit.clone(),
                        error: None,
                    },
                );
                review_task(
                    &task,
                    home,
                    &repo_root,
                    reviewer,
                    &reviewer_bin,
                    host_id.as_deref(),
                    permission_mode,
                    cancel,
                    profiles,
                )
            } else {
                ReviewOutcome {
                    status: REVIEW_SKIPPED,
                    text: "review disabled by roles.json".to_string(),
                }
            };
            let reviewed_at =
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            store.set_orchestration_task_review(
                &run_id,
                &task.id,
                outcome.status,
                Some(&outcome.text),
                &reviewed_at,
            )?;
            task.review_status = Some(outcome.status.to_string());
            task.review_text = Some(outcome.text);
            task.reviewed_at = Some(reviewed_at);
        }
        tasks.push(task);
    }
    let completed = tasks
        .iter()
        .filter(|task| task.status == "completed")
        .count();
    let cancelled = tasks.iter().any(|task| task.status == "cancelled") || is_cancelled(cancel);
    let needs_input = tasks.iter().any(|task| task.status == "needs_input");
    let blocked_reviews = review_blocked(&tasks);
    let verdict = run_verdict_from_counts(
        tasks.len(),
        completed,
        cancelled,
        needs_input,
        !blocked_reviews.is_empty(),
    );
    let environment = crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into());
    let audit = crate::audit::event(
        crate::audit::LOCAL_CLI_ACTOR,
        &environment,
        Some(&run_id),
        None,
        crate::audit::AuditAction::OrchestrationSettle,
        &serde_json::json!({
            "run_id": &run_id,
            "status": verdict.as_str(),
            "tasks": tasks.len(),
            "completed": completed,
            "cancelled": cancelled,
            "needs_input": needs_input,
            "needs_review": !blocked_reviews.is_empty(),
        }),
    )?;
    store.finish_orchestration_run_with_audit(&run_id, verdict, &audit)?;
    let mut summary = summary;
    if should_answer_run(plan_path, cancelled, verdict) {
        let orchestrator = registry.get(RoleId::Orchestrator);
        let orchestrator_model = role_model_choice_for_profiles(orchestrator, home, profiles);
        if let Some(answer) = apply_orchestrator_answer(
            store,
            &run_id,
            &orchestrator.prompt,
            goal,
            verdict.as_str(),
            &tasks,
            |prompt| {
                emit(
                    progress,
                    OrchestrationProgress::PlannerPhase {
                        status: "coordinator answer".into(),
                    },
                );
                // The answer turn only reads the evidence in its prompt.
                // Plan mode keeps a settled run from editing the source.
                run_coordinator(
                    prompt,
                    cwd,
                    CoordinatorLaunch {
                        provider: orchestrator.provider,
                        model: &orchestrator_model.model,
                        model_derived: orchestrator_model.derived_from_profile,
                        codex_profile_digest: orchestrator_model.codex_profile_digest.as_deref(),
                        baton_profile: profiles.pin(orchestrator.provider),
                        effort: orchestrator.effort.as_deref(),
                        permission_mode: PermissionMode::Plan,
                        home,
                    },
                    cancel,
                    progress,
                )
            },
        ) {
            summary = Some(answer);
        }
    }
    Ok(RunReport {
        run_id,
        goal: goal.to_string(),
        coordinator_provider,
        coordinator_model: coordinator_model.to_string(),
        summary,
        plan,
        repo_root: Some(repo_root),
        dirty_source,
        status: verdict.as_str().to_string(),
        archived_at: None,
        tasks,
    })
}

pub fn render(report: &RunReport) -> String {
    let mut lines = vec![
        format!(
            "run: {}  {}{}",
            &report.run_id[..8.min(report.run_id.len())],
            report.status,
            if report.archived_at.is_some() {
                " (archived)"
            } else {
                ""
            }
        ),
        format!("goal: {}", report.goal),
        format!(
            "coordinator: {}/{}",
            report.coordinator_provider, report.coordinator_model
        ),
        format!(
            "source: {}{}",
            report
                .repo_root
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "not a git repository".to_string()),
            if report.dirty_source {
                " (dirty; workers received a source snapshot)"
            } else {
                ""
            }
        ),
    ];
    if let Some(summary) = &report.summary {
        lines.push(format!("plan: {summary}"));
    }
    lines.push(format!("workers: {}", report.tasks.len()));
    for (index, task) in report.tasks.iter().enumerate() {
        lines.push(format!(
            "  [{}] {} | {}/{}{} | {}{}",
            index + 1,
            task.title,
            task.provider,
            task.model,
            task.effort
                .as_deref()
                .map(|effort| format!("@{effort}"))
                .unwrap_or_default(),
            task.status,
            task.thread_id
                .as_ref()
                .map(|thread| format!(" | thread {}", &thread[..8.min(thread.len())]))
                .unwrap_or_default()
        ));
        if let Some(worktree) = &task.worktree {
            lines.push(format!(
                "      worktree: {} ({})",
                worktree.path.display(),
                worktree.branch
            ));
        }
        if let Some(commit) = &task.commit {
            lines.push(format!("      commit: {}", &commit[..8.min(commit.len())]));
        }
        if let Some(review) = &task.review_status {
            lines.push(format!("      review: {review}"));
            if let Some(text) = &task.review_text {
                let preview: Vec<&str> = text.lines().take(3).collect();
                if !preview.is_empty() {
                    lines.push(format!("      {}", preview.join(" ")));
                }
            }
        }
        if let Some(question) = task.text.as_deref().and_then(worker_question) {
            lines.push(format!("      question: {question}"));
        } else if let Some(text) = &task.text {
            let preview: Vec<&str> = text.lines().take(3).collect();
            if !preview.is_empty() {
                lines.push(format!("      {}", preview.join(" ")));
            }
        }
        if let Some(error) = &task.error {
            lines.push(format!("      error: {error}"));
        }
    }
    lines.join("\n")
}

pub fn to_json(report: &RunReport) -> serde_json::Value {
    let tasks = report
        .tasks
        .iter()
        .map(|task| {
            serde_json::json!({
                "id": task.id,
                "title": task.title,
                "provider": task.provider.as_str(),
                "model": task.model,
                "effort": task.effort,
                "question": task.text.as_deref().and_then(worker_question),
                "prompt": task.prompt,
                "status": task.status,
                "review_status": task.review_status,
                "review_text": task.review_text,
                "reviewed_at": task.reviewed_at,
                "thread_id": task.thread_id,
                "text": task.text,
                "error": task.error,
                "commit": task.commit,
                "snapshot": task.snapshot.as_ref().map(|snapshot| serde_json::json!({
                    "base_ref": snapshot.base_ref,
                    "tree": snapshot.tree,
                })),
                "worktree": task.worktree.as_ref().map(|worktree| serde_json::json!({
                    "path": worktree.path.display().to_string(),
                    "branch": worktree.branch,
                    "base_ref": worktree.base_ref,
                    "shared_paths": worktree.shared_paths,
                })),
                "pr_url": task.pr_url,
                "merged_at": task.merged_at,
                "created_at": task.created_at,
                "finished_at": task.finished_at,
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "run_id": report.run_id,
        "goal": report.goal,
        "status": report.status,
        "coordinator": {
            "provider": report.coordinator_provider.as_str(),
            "model": report.coordinator_model,
        },
        "summary": report.summary,
        "plan": report.plan,
        "repo_root": report.repo_root.as_ref().map(|path| path.display().to_string()),
        "dirty_source": report.dirty_source,
        "worker_baseline": if report.dirty_source { "source snapshot" } else { "HEAD" },
        "archived_at": report.archived_at,
        "tasks": tasks,
    })
}

#[derive(Debug, Clone)]
pub struct WorkerFollowupOutcome {
    pub run_id: String,
    pub task_id: String,
    pub title: String,
    pub status: String,
    pub commit: Option<String>,
    pub question: Option<String>,
    pub error: Option<String>,
}

/// Records a normal thread turn as a worker follow-up. Returns None when the
/// thread is not attached to an orchestration task.
pub fn record_worker_followup(
    store: &BatonStore,
    home: &Path,
    thread_id: &str,
    ok: bool,
    error: Option<&str>,
    phase: TurnPhase,
) -> Result<Option<WorkerFollowupOutcome>> {
    let Some(task) = store.orchestration_task_for_thread(thread_id)? else {
        return Ok(None);
    };
    let text = store
        .list_messages(thread_id)?
        .into_iter()
        .rev()
        .find(|message| message.role == "assistant")
        .map(|message| message.text);
    if !ok {
        if task.commit_sha.is_some() {
            return Ok(Some(WorkerFollowupOutcome {
                run_id: task.run_id,
                task_id: task.id,
                title: task.title,
                status: task.status,
                commit: task.commit_sha,
                question: None,
                error: error.map(str::to_string),
            }));
        }
        let status = if phase == TurnPhase::Interrupted {
            "cancelled"
        } else {
            "failed"
        };
        let detail = worker_failure_detail(error);
        store
            .update_orchestration_task_failure(&task.id, status, text.as_deref(), &detail)
            .and_then(|()| store.refresh_orchestration_run_status(&task.run_id))
            .map_err(|error| {
                anyhow::anyhow!("worker failure recorded but run update failed: {error}")
            })?;
        return Ok(Some(WorkerFollowupOutcome {
            run_id: task.run_id,
            task_id: task.id,
            title: task.title,
            status: status.to_string(),
            commit: None,
            question: None,
            error: Some(detail),
        }));
    }
    let Some(worktree_path) = task.worktree_path.as_deref() else {
        return Ok(None);
    };
    let path = Path::new(worktree_path);
    if !path.is_dir() {
        return Ok(None);
    }
    if let Err(error) = crate::roles::run_hooks(home, "after_implement", path) {
        let detail = format!("after_implement hook failed: {error}");
        store
            .update_orchestration_task_failure(&task.id, "failed", text.as_deref(), &detail)
            .and_then(|()| store.refresh_orchestration_run_status(&task.run_id))
            .map_err(|error| {
                anyhow::anyhow!("worker hook failure recorded but run update failed: {error}")
            })?;
        return Ok(Some(WorkerFollowupOutcome {
            run_id: task.run_id,
            task_id: task.id,
            title: task.title,
            status: "failed".to_string(),
            commit: None,
            question: None,
            error: Some(detail),
        }));
    }
    let commit = worktree::commit_changes(path, &format!("baton worker: {}", task.title))
        .map_err(|error| anyhow::anyhow!("worker follow-up commit failed: {error}"))?;
    let clear_markers = commit.is_some();
    let question = text.as_deref().and_then(worker_question);
    if question.is_some() {
        store
            .update_orchestration_task_needs_input(
                &task.id,
                text.as_deref(),
                commit.as_deref(),
                clear_markers,
            )
            .map_err(|error| {
                anyhow::anyhow!("worker question recorded but run update failed: {error}")
            })?;
    } else {
        store
            .update_orchestration_task_success(
                &task.id,
                text.as_deref(),
                commit.as_deref(),
                clear_markers,
            )
            .map_err(|error| {
                anyhow::anyhow!("worker follow-up recorded but run update failed: {error}")
            })?;
    }
    store.refresh_orchestration_run_status(&task.run_id)?;
    Ok(Some(WorkerFollowupOutcome {
        run_id: task.run_id,
        task_id: task.id,
        title: task.title,
        status: if question.is_some() {
            "needs_input".to_string()
        } else {
            "completed".to_string()
        },
        commit,
        question,
        error: None,
    }))
}

pub fn report_from_rows(store: &BatonStore, cwd: &Path, run_id: &str) -> Result<RunReport> {
    let run_id = resolve_run_id(store, run_id)?;
    let run = store
        .find_orchestration_runs(&run_id)?
        .into_iter()
        .find(|run| run.id == run_id)
        .ok_or_else(|| anyhow::anyhow!("no orchestration run matches {run_id}"))?;
    let plan: Plan = serde_json::from_str(&run.plan_json).unwrap_or_else(|_| Plan {
        summary: run.summary.clone(),
        reply: None,
        role_defaults_applied: false,
        tasks: Vec::new(),
    });
    let repo_root = worktree::repo_root(cwd).ok();
    let tasks = store
        .list_orchestration_tasks(&run.id)?
        .into_iter()
        .map(|task| {
            let worktree = match (task.worktree_path.as_deref(), task.branch.as_deref()) {
                (Some(path), Some(branch)) => Some(WorktreeInfo {
                    repo_root: repo_root.clone().unwrap_or_else(|| cwd.to_path_buf()),
                    path: PathBuf::from(path),
                    branch: branch.to_string(),
                    base_ref: "HEAD".to_string(),
                    shared_paths: Vec::new(),
                }),
                _ => None,
            };
            WorkerResult {
                review_status: task.review_status,
                review_text: task.review_text,
                reviewed_at: task.reviewed_at,
                id: task.id,
                title: task.title,
                provider: task.provider,
                model: task.model,
                effort: task.reasoning_effort,
                prompt: task.prompt,
                worktree,
                snapshot: match (task.snapshot_base, task.snapshot_tree) {
                    (Some(base_ref), Some(tree)) => Some(WorkerSnapshot { base_ref, tree }),
                    _ => None,
                },
                commit: task.commit_sha,
                thread_id: task.thread_id,
                status: task.status,
                text: task.text,
                error: task.error,
                pr_url: task.pr_url,
                merged_at: task.merged_at,
                created_at: task.created_at,
                finished_at: task.finished_at.unwrap_or_default(),
            }
        })
        .collect();
    Ok(RunReport {
        run_id: run.id,
        goal: run.goal,
        coordinator_provider: run.coordinator_provider,
        coordinator_model: run.coordinator_model,
        summary: run.summary,
        plan,
        repo_root,
        dirty_source: run.dirty_source,
        status: run.status,
        archived_at: run.archived_at,
        tasks,
    })
}

#[derive(Debug, Clone)]
pub struct ReconciledRun {
    pub run_id: String,
    pub goal: String,
    pub status: String,
    pub completed_tasks: usize,
    pub failed_tasks: usize,
    pub cancelled_tasks: usize,
    pub needs_input_tasks: usize,
    pub skipped_tasks: usize,
}

/// A run whose orchestrator process is gone can never finish on its own.
/// Mark queued/running tasks failed, keep completed tasks, and settle the run
/// verdict. Runs owned by a live, identity-matching Baton process are left
/// alone. Ownerless rows from older builds are also left alone because their
/// liveness cannot be proven.
pub fn reconcile_abandoned_runs(store: &BatonStore) -> Result<Vec<ReconciledRun>> {
    let mut reconciled = Vec::new();
    for run in store.list_running_orchestration_runs()? {
        let Some(owner_pid) = run.owner_pid else {
            continue;
        };
        if crate::process::process_identity_alive(owner_pid, run.owner_start.as_deref()) {
            continue;
        }
        let error = format!("orchestrator process {owner_pid} exited before the run finished");
        store.abandon_orchestration_run(&run.id, &error)?;
        let tasks = store.list_orchestration_tasks(&run.id)?;
        let completed_tasks = tasks
            .iter()
            .filter(|task| task.status == "completed")
            .count();
        let failed_tasks = tasks.iter().filter(|task| task.status == "failed").count();
        let cancelled_tasks = tasks
            .iter()
            .filter(|task| task.status == "cancelled")
            .count();
        let needs_input_tasks = tasks
            .iter()
            .filter(|task| task.status == "needs_input")
            .count();
        let skipped_tasks = tasks.iter().filter(|task| task.status == "skipped").count();
        let status = if cancelled_tasks > 0 {
            "cancelled"
        } else if needs_input_tasks > 0 {
            "needs_input"
        } else if !tasks.is_empty() && completed_tasks == tasks.len() {
            "completed"
        } else if completed_tasks > 0 {
            "partial"
        } else {
            "failed"
        };
        reconciled.push(ReconciledRun {
            run_id: run.id,
            goal: run.goal,
            status: status.to_string(),
            completed_tasks,
            failed_tasks,
            cancelled_tasks,
            needs_input_tasks,
            skipped_tasks,
        });
    }
    Ok(reconciled)
}

pub fn run_rows(store: &BatonStore, limit: usize) -> Result<Vec<OrchestrationRunRow>> {
    store.list_orchestration_runs(limit)
}

pub fn task_rows(store: &BatonStore, run_id: &str) -> Result<Vec<OrchestrationTaskRow>> {
    store.list_orchestration_tasks(run_id)
}

#[cfg(test)]
mod tests {
    fn coordinator_spec<'a>(
        snapshot: &'a CoordinatorSnapshot,
        derived_model: Option<&'a str>,
    ) -> CoordinatorConfigSpec<'a> {
        CoordinatorConfigSpec {
            provider: snapshot.resolved.provider,
            mode: snapshot.resolved.mode,
            api_key_env: Some(snapshot.resolved.api_key_env_name.as_str()),
            api_base_url: coordinator_mirrored_api_base_url(&snapshot.resolved),
            api_source: snapshot.resolved.api_source.map(|source| source.as_str()),
            codex_profile: snapshot.resolved.codex_profile.as_deref(),
            baton_profile: snapshot.resolved.profile.as_deref(),
            derived_model,
        }
    }

    use super::*;
    use crate::store::{BatonStore, NewOrchestrationTask};

    fn plan_json(tasks: &str) -> String {
        format!("{{\"tasks\":[{tasks}]}}")
    }

    fn task_json(id: &str, depends: &str) -> String {
        format!(
            "{{\"id\":\"{id}\",\"title\":\"{id}\",\"provider\":\"codex\",\"prompt\":\"do {id}\",\"dependsOn\":[{depends}]}}"
        )
    }

    #[test]
    fn load_plan_caps_file_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plan.json");
        let base = plan_json(&task_json("one", ""));
        let mut text = base.clone();
        text.push_str(&" ".repeat(MAX_PLAN_BYTES - text.len()));
        assert_eq!(text.len(), MAX_PLAN_BYTES);
        std::fs::write(&path, &text).unwrap();
        assert!(load_plan(&path, 1).is_ok());
        text.push(' ');
        std::fs::write(&path, &text).unwrap();
        let error = load_plan(&path, 1).unwrap_err();
        assert!(error
            .to_string()
            .contains("orchestration plan exceeds 65536 bytes"));
    }

    #[test]
    fn cancellation_wins_over_completed_tasks_and_a_blocked_review() {
        assert_eq!(
            run_verdict_from_counts(2, 2, true, false, true),
            RunVerdict::Cancelled
        );
    }

    #[test]
    fn parse_plan_accepts_a_reply_and_rejects_reply_with_tasks() {
        let plan = parse_plan(r#"{"reply":"no change needed"}"#, 4).unwrap();
        assert_eq!(plan.reply.as_deref(), Some("no change needed"));
        assert!(plan.tasks.is_empty());

        let mixed = format!(r#"{{"reply":"x","tasks":[{}]}}"#, task_json("one", ""));
        let error = parse_plan(&mixed, 4).unwrap_err();
        assert!(
            error.to_string().contains("both a reply and tasks"),
            "{error}"
        );
    }

    #[test]
    fn a_reply_plan_settles_without_starting_a_worker() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let home = tempfile::tempdir().unwrap();
        no_review(home.path());
        let plan_path = home.path().join("plan.json");
        std::fs::write(&plan_path, r#"{"reply":"no change needed"}"#).unwrap();
        let store = BatonStore::memory().unwrap();
        let missing_worker = home.path().join("missing-worker");
        let report = run_with_worker_bin(
            "follow-up question",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&missing_worker),
            PermissionMode::Default,
        )
        .unwrap();
        assert_eq!(report.status, "completed");
        assert!(report.tasks.is_empty());
        assert_eq!(report.summary.as_deref(), Some("no change needed"));
        let run = store.find_orchestration_runs(&report.run_id).unwrap();
        assert_eq!(run[0].status, "completed");
        assert_eq!(run[0].summary.as_deref(), Some("no change needed"));
    }

    #[test]
    fn parse_plan_keeps_task_dependencies() {
        let plan = parse_plan(
            &plan_json(&format!(
                "{},{}",
                task_json("design", ""),
                task_json("build", "\"design\"")
            )),
            4,
        )
        .unwrap();
        assert_eq!(plan.tasks[0].id.as_deref(), Some("design"));
        assert!(plan.tasks[0].depends_on.is_empty());
        assert_eq!(plan.tasks[1].depends_on, vec!["design".to_string()]);
        assert_eq!(plan_task_dependencies(&plan, 1), vec![0]);
        assert!(plan_task_dependencies(&plan, 0).is_empty());
    }

    #[test]
    fn parse_plan_addresses_an_unnamed_task_by_its_position() {
        let plan = parse_plan(
            &plan_json(
                r#"{"title":"first","provider":"codex","prompt":"one"},
                   {"title":"second","provider":"codex","prompt":"two","dependsOn":["1"]}"#,
            ),
            4,
        )
        .unwrap();
        assert!(plan.tasks[0].id.is_none());
        assert_eq!(plan_task_dependencies(&plan, 1), vec![0]);
    }

    #[test]
    fn parse_plan_rejects_a_dependency_on_an_unknown_task() {
        let error = parse_plan(
            &plan_json(&format!(
                "{},{}",
                task_json("design", ""),
                task_json("build", "\"missing\"")
            )),
            4,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("unknown task missing"), "{error}");
    }

    #[test]
    fn parse_plan_rejects_a_dependency_cycle() {
        let error = parse_plan(
            &plan_json(&format!(
                "{},{}",
                task_json("a", "\"b\""),
                task_json("b", "\"a\"")
            )),
            4,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("dependency cycle"), "{error}");
    }

    #[test]
    fn parse_plan_rejects_a_task_that_depends_on_itself() {
        let error = parse_plan(&plan_json(&task_json("solo", "\"solo\"")), 4)
            .unwrap_err()
            .to_string();
        assert!(error.contains("depends on itself"), "{error}");
    }

    #[test]
    fn parse_plan_rejects_two_tasks_with_the_same_id() {
        let error = parse_plan(
            &plan_json(&format!(
                "{},{}",
                task_json("dup", ""),
                task_json("dup", "")
            )),
            4,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("reused task id dup"), "{error}");
    }

    #[test]
    fn parse_plan_rejects_a_dependency_dropped_by_the_task_limit() {
        // The limit keeps the first task, which depends on the second. Running
        // the survivor would skip the work it said must happen first.
        let error = parse_plan(
            &plan_json(&format!(
                "{},{}",
                task_json("a", "\"b\""),
                task_json("b", "")
            )),
            1,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("unknown task b"),
            "a truncated prerequisite must fail rather than leave the dependent unguarded: {error}"
        );
    }

    #[test]
    fn a_plan_without_dependencies_serializes_without_the_new_fields() {
        let plan = parse_plan(
            &plan_json(r#"{"title":"one","provider":"codex","prompt":"do it"}"#),
            4,
        )
        .unwrap();
        let json = serde_json::to_string(&plan).unwrap();
        assert!(!json.contains("dependsOn"), "{json}");
        assert!(!json.contains("\"id\""), "{json}");
    }

    fn read_order(home: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(home.join("order.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_dependent_task_starts_only_after_its_dependency_completes() {
        let body = r#"for a in "$@"; do last="$a"; done
case "$last" in
  *MARKER_ALPHA*) sleep 0.3; printf 'slow\n' >> "$BATON_HOME/order.log" ;;
  *MARKER_BETA*) printf 'fast\n' >> "$BATON_HOME/order.log" ;;
esac"#;
        // "fast" is listed first so it would win the race without a gate.
        let plan = r#"{"tasks":[
            {"id":"fast","title":"fast","provider":"codex","prompt":"MARKER_BETA","dependsOn":["slow"]},
            {"id":"slow","title":"slow","provider":"codex","prompt":"MARKER_ALPHA"}]}"#;
        let (_repo, home, _store, report) = run_fixture(plan, body);
        assert_eq!(
            read_order(home.path()),
            vec!["slow".to_string(), "fast".to_string()],
            "a dependent must not start before its dependency finishes"
        );
        assert_eq!(report.status, "completed");
        assert_eq!(
            report
                .tasks
                .iter()
                .filter(|task| task.status == "completed")
                .count(),
            2
        );
    }

    #[test]
    fn a_task_whose_dependency_failed_is_skipped_without_running() {
        let body = r#"for a in "$@"; do last="$a"; done
case "$last" in
  *MARKER_BROKEN*)
    printf 'broken\n' >> "$BATON_HOME/order.log"
    printf '%s\n' '{"schema_version":1,"thread_id":"fake-thread","ok":false,"phase":"failed","error":"boom","text":null}'
    exit 0 ;;
  *MARKER_AFTER*)
    printf 'after\n' >> "$BATON_HOME/order.log" ;;
esac"#;
        let plan = r#"{"tasks":[
            {"id":"broken","title":"broken","provider":"codex","prompt":"MARKER_BROKEN"},
            {"id":"after","title":"after","provider":"codex","prompt":"MARKER_AFTER","dependsOn":["broken"]},
            {"id":"downstream","title":"downstream","provider":"codex","prompt":"MARKER_DOWNSTREAM","dependsOn":["after"]}]}"#;
        let (_repo, home, store, report) = run_fixture(plan, body);
        assert_eq!(
            read_order(home.path()),
            vec!["broken".to_string()],
            "neither the dependent nor its own dependent may run"
        );
        let statuses: Vec<&str> = report
            .tasks
            .iter()
            .map(|task| task.status.as_str())
            .collect();
        assert_eq!(statuses, vec!["failed", "skipped", "skipped"]);
        assert_eq!(
            report.tasks[1].error.as_deref(),
            Some("not run: task broken did not complete")
        );
        assert_eq!(
            report.tasks[2].error.as_deref(),
            Some("not run: task after was skipped"),
            "a transitive skip names the task it waited on"
        );
        assert_ne!(
            report.status, "completed",
            "a skipped task cannot look like success"
        );
        let rows = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(rows[1].status, "skipped");
    }

    #[test]
    fn a_plan_without_dependencies_still_runs_every_task() {
        let body = r#"for a in "$@"; do last="$a"; done
case "$last" in
  *MARKER_ALPHA*) sleep 0.1; printf 'one\n' >> "$BATON_HOME/order.log" ;;
  *MARKER_BETA*) printf 'two\n' >> "$BATON_HOME/order.log" ;;
esac"#;
        let plan = r#"{"tasks":[
            {"title":"one","provider":"codex","prompt":"MARKER_ALPHA"},
            {"title":"two","provider":"codex","prompt":"MARKER_BETA"}]}"#;
        let (_repo, home, _store, report) = run_fixture(plan, body);
        let mut order = read_order(home.path());
        order.sort();
        assert_eq!(order, vec!["one".to_string(), "two".to_string()]);
        assert_eq!(report.status, "completed");
    }

    #[cfg(unix)]
    #[test]
    fn orchestration_runs_a_trusted_setup_in_every_worker_worktree() {
        let (repo, _home, store, report) = run_setup_fixture(
            r#"{"worktree":{"setup":["printf prepared > setup.txt"]}}"#,
            r#"if [ ! -f setup.txt ] || [ "$(cat setup.txt)" != prepared ]; then exit 9; fi
printf worker > worker.txt"#,
            true,
            2,
        );
        assert_eq!(report.status, "completed", "{:?}", report.tasks);
        assert_eq!(report.tasks.len(), 2);
        for task in &report.tasks {
            assert_eq!(task.status, "completed", "{:?}", task.error);
            let worktree = task.worktree.as_ref().expect("worker worktree");
            assert_eq!(
                std::fs::read_to_string(worktree.path.join("setup.txt")).unwrap(),
                "prepared"
            );
            assert_eq!(
                std::fs::read_to_string(worktree.path.join("worker.txt")).unwrap(),
                "worker"
            );
        }
        let root = crate::worktree::project_identity_root(repo.path())
            .unwrap()
            .to_string_lossy()
            .to_string();
        let audit = store.list_audit_events(50).unwrap();
        let setup_rows = audit
            .iter()
            .filter(|event| event.action == "project.setup")
            .collect::<Vec<_>>();
        assert_eq!(setup_rows.len(), 2, "{audit:?}");
        for row in setup_rows {
            assert_eq!(row.actor, crate::audit::LOCAL_CLI_ACTOR);
            assert_eq!(row.result, "completed");
            assert_eq!(row.target.as_deref(), Some(root.as_str()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn orchestration_skips_an_untrusted_setup_config() {
        let (_repo, _home, store, report) = run_setup_fixture(
            r#"{"worktree":{"setup":["printf untrusted > setup.txt"]}}"#,
            r#"if [ -e setup.txt ]; then exit 9; fi
printf worker > worker.txt"#,
            false,
            1,
        );
        assert_eq!(report.status, "completed", "{:?}", report.tasks);
        let worktree = report.tasks[0].worktree.as_ref().expect("worker worktree");
        assert!(!worktree.path.join("setup.txt").exists());
        assert!(worktree.path.join("worker.txt").exists());
        assert!(!store
            .list_audit_events(20)
            .unwrap()
            .iter()
            .any(|event| event.action == "project.setup"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_worker_setup_stops_only_that_worker_and_writes_an_audit_row() {
        let config = serde_json::json!({
            "worktree": {
                "setup": [
                    "case \"$PWD\" in *task-1*) exit 7;; esac; printf prepared > setup.txt"
                ]
            }
        })
        .to_string();
        let (_repo, _home, store, report) =
            run_setup_fixture(&config, "printf ran > worker-ran.txt", true, 2);
        assert_eq!(report.status, "partial", "{:?}", report.tasks);

        let completed = &report.tasks[0];
        assert_eq!(completed.status, "completed", "{:?}", completed.error);
        let completed_worktree = completed.worktree.as_ref().expect("worker worktree");
        assert!(completed_worktree.path.join("setup.txt").exists());
        assert!(completed_worktree.path.join("worker-ran.txt").exists());

        let failed = &report.tasks[1];
        assert_eq!(failed.status, "failed");
        assert_eq!(
            failed.error.as_deref(),
            Some("worktree setup failed: command 1 exited 7")
        );
        let failed_worktree = failed.worktree.as_ref().expect("worker worktree");
        assert!(
            failed_worktree.path.is_dir(),
            "the worktree stays for inspection"
        );
        assert!(!failed_worktree.path.join("worker-ran.txt").exists());

        let audit = store.list_audit_events(20).unwrap();
        let mut results = audit
            .iter()
            .filter(|event| event.action == "project.setup")
            .map(|event| event.result.as_str())
            .collect::<Vec<_>>();
        results.sort();
        assert_eq!(results, vec!["completed", "failed"], "{audit:?}");
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_during_worker_setup_marks_the_worker_cancelled() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let home = tempfile::tempdir().unwrap();
        no_review(home.path());
        let worker = worker_script(home.path(), "cancel-worker", "printf ran > worker-ran.txt");
        let marker = home.path().join("setup-started.txt");
        let finished = home.path().join("setup-finished.txt");
        let setup = WorkerSetup {
            source_root: repo.path().to_path_buf(),
            project: crate::project_config::ProjectSetup {
                path: repo.path().join(crate::project_config::CONFIG_FILE),
                commands: vec![format!(
                    "printf started > {}; sleep 5; printf finished > {}",
                    marker.display(),
                    finished.display()
                )],
                sha256: "a".repeat(64),
            },
        };
        let cancel = std::sync::Arc::new(OrchestrationCancel::new());
        let signal = cancel.clone();
        let watched = marker.clone();
        let watcher = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                if watched.exists() {
                    signal.cancel();
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        });
        let audits = Mutex::new(Vec::new());
        let (_, result) = run_worker_inner(
            &hooked_task(),
            0,
            "cancel-setup-run",
            home.path(),
            repo.path(),
            Some(repo.path()),
            None,
            Some(&worker),
            None,
            "implementor",
            "test goal",
            None,
            Some(cancel.as_ref()),
            PermissionMode::Default,
            Some(&setup),
            &audits,
            None,
            &SourceProfiles::default(),
        );
        assert!(watcher.join().unwrap(), "the setup command never started");
        assert_eq!(result.status, "cancelled");
        assert_eq!(
            result.error.as_deref(),
            Some("orchestration cancelled during worktree setup")
        );
        let worktree = result.worktree.as_ref().expect("worker worktree");
        assert!(worktree.path.is_dir());
        assert!(!worktree.path.join("worker-ran.txt").exists());
        let audits = audits.into_inner().unwrap();
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].report.status, "cancelled");
        assert!(
            !finished.exists(),
            "cancellation waited for the setup command to finish"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_before_plan_hook_aborts_the_plan() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("roles.json"),
            r#"{"hooks":{"before_plan":[{"argv":["sh","-c","echo no plan >&2; exit 9"]}]}}"#,
        )
        .unwrap();
        let roles = crate::roles::load(home.path()).unwrap();
        let error = run_planner(
            "ship it",
            home.path(),
            home.path(),
            ProviderId::Codex,
            "model",
            false,
            None,
            4,
            PermissionMode::Default,
            None,
            &[ProviderId::Codex],
            &roles,
            None,
            ProviderId::Codex,
            None,
            &SourceProfiles::default(),
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("before_plan"), "{error}");
        assert!(error.to_string().contains("no plan"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_after_plan_hook_rejects_the_plan() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("roles.json"),
            r#"{"hooks":{"after_plan":[{"argv":["sh","-c","exit 2"]}]}}"#,
        )
        .unwrap();
        let roles = crate::roles::load(home.path()).unwrap();
        let error = finish_plan(
            fallback_plan("goal", ProviderId::Codex),
            &roles,
            home.path(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("after_plan"), "{error}");

        let clean = tempfile::tempdir().unwrap();
        let roles = crate::roles::load(clean.path()).unwrap();
        let plan = finish_plan(
            fallback_plan("goal", ProviderId::Codex),
            &roles,
            clean.path(),
        )
        .expect("no hooks means the plan passes");
        assert_eq!(plan.tasks.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_file_runs_before_and_after_plan_hooks() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("roles.json"),
            r#"{"hooks":{"before_plan":[{"argv":["sh","-c","echo before >> hooks.txt"]}],"after_plan":[{"argv":["sh","-c","echo after >> hooks.txt"]}]}}"#,
        )
        .unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let plan_path = cwd.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"one","tasks":[{"title":"task","provider":"codex","prompt":"do one"}]}"#,
        )
        .unwrap();
        let plan = plan_with_progress(
            "goal",
            cwd.path(),
            home.path(),
            ProviderId::Codex,
            4,
            Some(&plan_path),
            PermissionMode::Default,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.tasks.len(), 1);
        let hooks = std::fs::read_to_string(cwd.path().join("hooks.txt")).unwrap();
        assert_eq!(hooks.lines().collect::<Vec<_>>(), vec!["before", "after"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_plan_file_after_plan_hook_rejects_the_plan() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("roles.json"),
            r#"{"hooks":{"after_plan":[{"argv":["sh","-c","echo rejected >&2; exit 4"]}]}}"#,
        )
        .unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let plan_path = cwd.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"one","tasks":[{"title":"task","provider":"codex","prompt":"do one"}]}"#,
        )
        .unwrap();
        let error = plan_with_progress(
            "goal",
            cwd.path(),
            home.path(),
            ProviderId::Codex,
            4,
            Some(&plan_path),
            PermissionMode::Default,
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("after_plan"), "{error}");
        assert!(error.to_string().contains("rejected"), "{error}");
    }

    #[cfg(unix)]
    fn hook_fixture(
        roles: &str,
        worker_body: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("roles.json"), roles).unwrap();
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "hook@example.com"]);
        git(&["config", "user.name", "hook"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("base.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        let worker = home.path().join("fake-worker");
        std::fs::write(
            &worker,
            format!("#!/bin/sh\nset -eu\ncd \"$2\"\n{worker_body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        (home, repo, worker)
    }

    #[cfg(unix)]
    fn hooked_task() -> PlanTask {
        PlanTask {
            title: "hooked task".to_string(),
            provider: "codex".to_string(),
            model: None,
            effort: None,
            prompt: "do the work".to_string(),
            id: None,
            depends_on: Vec::new(),
        }
    }

    const WORKER_SUCCESS: &str =
        "printf '%s' '{\"thread_id\":\"t\",\"text\":\"done\",\"error\":null,\"phase\":\"completed\"}'";

    #[test]
    fn wait_after_kill_gives_up_on_a_running_child() {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 5")
            .spawn()
            .unwrap();
        assert!(wait_after_kill(&mut child, Duration::from_millis(50)).is_none());
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(unix)]
    #[test]
    fn a_polling_reader_stops_when_the_supervisor_abandons_it() {
        use std::os::unix::net::UnixStream;
        let (reader, _writer) = UnixStream::pair().unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| read_stream_bytes_polling(reader, &stop));
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
            assert!(handle.join().unwrap().is_empty());
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_before_implement_hook_stops_the_worker() {
        let (home, repo, worker) = hook_fixture(
            r#"{"hooks":{"before_implement":[{"argv":["sh","-c","echo blocked >&2; exit 4"]}]}}"#,
            &format!("touch worker-ran.txt\n{WORKER_SUCCESS}"),
        );
        let (_, result) = run_worker_inner(
            &hooked_task(),
            0,
            "hook-run-before",
            home.path(),
            repo.path(),
            Some(repo.path()),
            None,
            Some(&worker),
            None,
            "implementor",
            "test goal",
            None,
            None,
            PermissionMode::Default,
            None,
            &Mutex::new(Vec::new()),
            None,
            &SourceProfiles::default(),
        );
        assert_eq!(result.status, "failed");
        let error = result.error.unwrap_or_default();
        assert!(error.contains("before_implement hook failed"), "{error}");
        assert!(error.contains("blocked"), "{error}");
        assert!(
            !result
                .worktree
                .as_ref()
                .expect("worktree")
                .path
                .join("worker-ran.txt")
                .exists(),
            "the worker must not start after a failing hook"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_worker_gets_one_follow_up_and_recovers() {
        // The follow-up is identified by the prompt it carries, not by a file
        // the first attempt writes. A machine that spends the quiet window
        // starting the first process kills it before it reaches a marker, and
        // the file-based fixture then reported two silent attempts for a
        // worker that was never given a chance to run.
        let (home, repo, worker) = hook_fixture(
            r#"{}"#,
            r#"case "$*" in
  *"previous turn produced no tool or text output"*)
    printf '%s' '{"thread_id":"t","text":"FOLLOW_UP_OK","error":null,"phase":"completed"}'
    ;;
  *)
    sleep 10
    ;;
esac"#,
        );
        let events = Mutex::new(Vec::new());
        let progress = |event: OrchestrationProgress| {
            if let OrchestrationProgress::WorkerTextDelta { text, .. } = event {
                events.lock().unwrap().push(text);
            }
        };
        let (_, result) = run_worker_inner(
            &hooked_task(),
            0,
            "quiet-run",
            home.path(),
            repo.path(),
            Some(repo.path()),
            None,
            Some(&worker),
            None,
            "implementor",
            "test goal",
            Some(&progress),
            None,
            PermissionMode::Default,
            None,
            &Mutex::new(Vec::new()),
            Some(Duration::from_secs(3)),
            &SourceProfiles::default(),
        );
        assert_eq!(result.status, "completed", "{:?}", result.error);
        assert_eq!(result.text.as_deref(), Some("FOLLOW_UP_OK"));
        let events = events.into_inner().unwrap();
        assert!(
            events
                .iter()
                .any(|text| text.contains("sending one follow-up")),
            "{events:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_worker_that_stays_silent_fails_after_one_follow_up() {
        let (home, repo, worker) = hook_fixture(r#"{}"#, "sleep 10");
        let (_, result) = run_worker_inner(
            &hooked_task(),
            0,
            "quiet-twice-run",
            home.path(),
            repo.path(),
            Some(repo.path()),
            None,
            Some(&worker),
            None,
            "implementor",
            "test goal",
            None,
            None,
            PermissionMode::Default,
            None,
            &Mutex::new(Vec::new()),
            Some(Duration::from_secs(1)),
            &SourceProfiles::default(),
        );
        assert_eq!(result.status, "failed");
        let error = result.error.unwrap_or_default();
        assert!(error.contains("no activity twice"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_needs_input_worker_runs_after_implement_before_the_commit() {
        let (home, repo, worker) = hook_fixture(
            r#"{"hooks":{"after_implement":[{"argv":["sh","-c","echo stamped > hook.txt"]}]}}"#,
            r#"echo made > worker.txt
printf '%s' '{"thread_id":"t","text":"BATON_QUESTION: choose one","error":null,"phase":"completed"}'"#,
        );
        let (_, result) = run_worker_inner(
            &hooked_task(),
            0,
            "hook-run-needs-input",
            home.path(),
            repo.path(),
            Some(repo.path()),
            None,
            Some(&worker),
            None,
            "implementor",
            "test goal",
            None,
            None,
            PermissionMode::Default,
            None,
            &Mutex::new(Vec::new()),
            None,
            &SourceProfiles::default(),
        );
        assert_eq!(result.status, "needs_input", "{:?}", result.error);
        let commit = result.commit.expect("a commit with the hook output");
        let worktree = result.worktree.expect("worktree");
        let files = Command::new("git")
            .args(["show", "--name-only", "--format=", &commit])
            .current_dir(&worktree.path)
            .output()
            .unwrap();
        assert!(files.status.success());
        let listed = String::from_utf8_lossy(&files.stdout);
        assert!(listed.contains("hook.txt"), "{listed}");
        assert!(listed.contains("worker.txt"), "{listed}");
    }

    #[cfg(unix)]
    #[test]
    fn a_passing_after_implement_hook_runs_before_the_commit() {
        let (home, repo, worker) = hook_fixture(
            r#"{"hooks":{"after_implement":[{"argv":["sh","-c","echo stamped > hook.txt"]}]}}"#,
            &format!("echo made > worker.txt\n{WORKER_SUCCESS}"),
        );
        let (_, result) = run_worker_inner(
            &hooked_task(),
            0,
            "hook-run-after",
            home.path(),
            repo.path(),
            Some(repo.path()),
            None,
            Some(&worker),
            None,
            "implementor",
            "test goal",
            None,
            None,
            PermissionMode::Default,
            None,
            &Mutex::new(Vec::new()),
            None,
            &SourceProfiles::default(),
        );
        assert_eq!(result.status, "completed", "{:?}", result.error);
        let commit = result.commit.expect("a commit with the hook output");
        let worktree = result.worktree.expect("worktree");
        let files = Command::new("git")
            .args(["show", "--name-only", "--format=", &commit])
            .current_dir(&worktree.path)
            .output()
            .unwrap();
        assert!(files.status.success());
        let listed = String::from_utf8_lossy(&files.stdout);
        assert!(listed.contains("hook.txt"), "{listed}");
        assert!(listed.contains("worker.txt"), "{listed}");
    }

    #[test]
    fn worker_thread_rows_carry_the_deep_dive_handle() {
        let row = r#"{"type":"thread_started","thread_id":"019abc-thread"}"#;
        assert_eq!(worker_thread_row(row).as_deref(), Some("019abc-thread"));
        assert!(worker_thread_row(r#"{"type":"tool_started","tool":"shell"}"#).is_none());
        assert!(worker_thread_row("not json").is_none());
        assert!(!worker_thread_is_new(
            Some("019abc-thread"),
            "019abc-thread"
        ));
        assert!(worker_thread_is_new(Some("019abc-thread"), "other-thread"));
        assert!(worker_thread_is_new(None, "019abc-thread"));
        let json = progress_json(&OrchestrationProgress::WorkerThread {
            index: 2,
            title: "second".to_string(),
            thread_id: "019abc-thread".to_string(),
        });
        assert_eq!(json["type"], "worker_thread");
        assert_eq!(json["index"], 2);
        assert_eq!(json["thread_id"], "019abc-thread");
        assert!(render_progress(&OrchestrationProgress::WorkerThread {
            index: 2,
            title: "second".to_string(),
            thread_id: "019abc-thread".to_string(),
        })
        .contains("[2] second | thread 019abc-t"));
    }

    #[test]
    fn a_worker_thread_is_precreated_in_its_worktree() {
        let home = tempfile::tempdir().unwrap();
        let worktree = home.path().join("worktrees/run/claude-worker");
        std::fs::create_dir_all(&worktree).unwrap();
        let task = PlanTask {
            title: "claude worker".to_string(),
            provider: "claude".to_string(),
            model: Some("claude-test".to_string()),
            effort: None,
            prompt: "do the work".to_string(),
            id: None,
            depends_on: Vec::new(),
        };
        assert!(precreate_worker_thread(
            home.path(),
            None,
            &task,
            &ProviderId::Claude.into(),
            Some("claude-test"),
            "ship the fix",
            &worktree,
            &SourceProfiles::default(),
        )
        .is_none());
        drop(BatonStore::open(&home.path().join("baton.sqlite")).unwrap());
        let thread_id = precreate_worker_thread(
            home.path(),
            None,
            &task,
            &ProviderId::Claude.into(),
            Some("claude-test"),
            "ship the fix",
            &worktree,
            &SourceProfiles::default(),
        )
        .expect("worker thread");
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .get_thread(&thread_id)
            .unwrap()
            .expect("stored thread");
        assert_eq!(thread.title, "claude worker");
        assert_eq!(thread.cwd, worktree.to_string_lossy());
        assert_eq!(thread.provider_key.to_string(), "claude");
        assert_eq!(thread.current_provider, ProviderId::Claude);
        assert_eq!(thread.current_model.as_deref(), Some("claude-test"));
        assert_eq!(thread.goal.as_deref(), Some("ship the fix"));
        assert!(!thread.goal_paused);
    }

    #[test]
    fn precreate_worker_thread_folds_a_multiline_goal_to_one_line() {
        let home = tempfile::tempdir().unwrap();
        let worktree = home.path().join("worker");
        std::fs::create_dir_all(&worktree).unwrap();
        let task = PlanTask {
            title: "worker".to_string(),
            provider: "codex".to_string(),
            model: None,
            effort: None,
            prompt: "do the work".to_string(),
            id: None,
            depends_on: Vec::new(),
        };
        drop(BatonStore::open(&home.path().join("baton.sqlite")).unwrap());
        let thread_id = precreate_worker_thread(
            home.path(),
            None,
            &task,
            &ProviderId::Codex.into(),
            None,
            "ship the fix\nrun tests",
            &worktree,
            &SourceProfiles::default(),
        )
        .expect("worker thread");
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        assert_eq!(
            store
                .get_thread(&thread_id)
                .unwrap()
                .unwrap()
                .goal
                .as_deref(),
            Some("ship the fix run tests")
        );
    }

    #[test]
    fn precreate_worker_thread_pins_the_source_profile() {
        let home = tempfile::tempdir().unwrap();
        let worktree = home.path().join("worker");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"global"},"profiles":{"codex":{"global":{},"work":{}},"claude":{"personal":{}}}}"#,
        )
        .unwrap();
        let task = PlanTask {
            title: "claude worker".to_string(),
            provider: "claude".to_string(),
            model: None,
            effort: None,
            prompt: "do the work".to_string(),
            id: None,
            depends_on: Vec::new(),
        };
        drop(BatonStore::open(&home.path().join("baton.sqlite")).unwrap());
        let source = SourceProfiles {
            pins: BTreeMap::from([
                (ProviderId::Codex, "work".to_string()),
                (ProviderId::Claude, "personal".to_string()),
                (ProviderId::Grok, String::new()),
            ]),
        };
        let pinned = precreate_worker_thread(
            home.path(),
            None,
            &task,
            &ProviderId::Claude.into(),
            None,
            "ship the fix",
            &worktree,
            &source,
        )
        .expect("pinned worker thread");
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        assert_eq!(
            store
                .get_thread_profile(&pinned, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work")
        );
        assert_eq!(
            store
                .get_thread_profile(&pinned, ProviderId::Claude)
                .unwrap()
                .as_deref(),
            Some("personal")
        );
        assert_eq!(
            store
                .get_thread_profile(&pinned, ProviderId::Grok)
                .unwrap()
                .as_deref(),
            Some(""),
            "an explicit provider-entry pin stays empty instead of following the global profile"
        );
        // Re-review reads the first worker thread's pins. With the complete
        // snapshot persisted, a codex pin survives on a Claude worker even
        // while the global codex profile is something else.
        let recovered = SourceProfiles::from_store_and_home(&store, &pinned, home.path());
        assert_eq!(recovered.pin(ProviderId::Codex), Some("work"));
        assert_eq!(recovered.pin(ProviderId::Claude), Some("personal"));
        assert_eq!(recovered.pin(ProviderId::Grok), Some(""));

        // No source pin leaves the worker following the global choice.
        let unpinned = precreate_worker_thread(
            home.path(),
            None,
            &task,
            &ProviderId::Claude.into(),
            None,
            "ship the fix",
            &worktree,
            &SourceProfiles::default(),
        )
        .expect("unpinned worker thread");
        assert_eq!(
            store
                .get_thread_profile(&unpinned, ProviderId::Codex)
                .unwrap(),
            None
        );
    }

    #[test]
    fn source_profiles_come_from_the_source_thread_pin() {
        let home = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "source".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let profiles = SourceProfiles::from_store(&store, &thread.id);
        assert_eq!(profiles.pin(ProviderId::Codex), Some("work"));
        assert_eq!(profiles.pin(ProviderId::Claude), None);
        assert!(!profiles.is_empty());
        assert!(SourceProfiles::from_store(&store, "ghost-thread").is_empty());

        // An explicit provider-entry pin stays an empty pin, not "follow the
        // global choice".
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "")
            .unwrap();
        let profiles = SourceProfiles::from_store(&store, &thread.id);
        assert_eq!(profiles.pin(ProviderId::Codex), Some(""));

        // A launch snapshot fills every unpinned provider from the global
        // active profile (or the provider entry when none is active), so a
        // switch after launch cannot move the run.
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"personal":{}}}}"#,
        )
        .unwrap();
        let unpinned = store
            .create_thread(crate::store::NewThread {
                title: "unpinned".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let captured = SourceProfiles::from_store_and_home(&store, &unpinned.id, home.path());
        assert_eq!(captured.pin(ProviderId::Codex), Some("personal"));
        assert_eq!(
            captured.pin(ProviderId::Claude),
            Some(""),
            "a provider with no active profile pins the provider entry"
        );
        assert_eq!(
            SourceProfiles::from_store_and_home(&store, &thread.id, home.path())
                .pin(ProviderId::Codex),
            Some(""),
            "an explicit provider-entry pin beats the global active profile"
        );
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        assert_eq!(
            SourceProfiles::from_store_and_home(&store, &thread.id, home.path())
                .pin(ProviderId::Codex),
            Some("work"),
            "an explicit named pin beats the global active profile"
        );
    }

    #[test]
    fn a_non_codex_pinned_profile_scopes_the_role_and_worker_model() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"claude":"personal"},"defaultModels":{"claude/work":"claude-work-model","claude/personal":"claude-personal-model","claude":"claude-default"},"profiles":{"claude":{"work":{},"personal":{}}}}"#,
        )
        .unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let planner = registry.get(RoleId::Planner);
        assert_eq!(planner.provider, ProviderId::Claude);

        let pinned = SourceProfiles {
            pins: BTreeMap::from([(ProviderId::Claude, "work".to_string())]),
        };
        let choice = role_model_choice_for_profiles(planner, home.path(), &pinned);
        assert_eq!(choice.model, "claude-work-model");
        assert!(choice.derived_from_profile);

        // An explicit provider-entry pin ignores the active named profile.
        let entry = role_model_choice_with_codex_home_and_profile(
            planner,
            home.path(),
            codex_home.path(),
            Some(""),
        );
        assert_eq!(entry.model, "claude-default");
        assert!(!entry.derived_from_profile);

        // With no pin the role follows the global active profile, matching
        // `resolve_provider_config_pinned`.
        let active = role_model_choice_with_codex_home_and_profile(
            planner,
            home.path(),
            codex_home.path(),
            None,
        );
        assert_eq!(active.model, "claude-personal-model");
        assert!(active.derived_from_profile);

        // A pin to a deleted profile falls back to the provider entry.
        let missing = role_model_choice_with_codex_home_and_profile(
            planner,
            home.path(),
            codex_home.path(),
            Some("ghost"),
        );
        assert_eq!(missing.model, "claude-default");
        assert!(!missing.derived_from_profile);

        // The worker model comes from the pinned snapshot, not the global
        // active profile.
        let task = PlanTask {
            id: None,
            title: "claude task".into(),
            provider: "claude".into(),
            model: None,
            effort: None,
            prompt: "do it".into(),
            depends_on: Vec::new(),
        };
        assert_eq!(
            worker_model(
                &task,
                home.path(),
                home.path(),
                &ProviderId::Claude.into(),
                &pinned
            ),
            "claude-work-model"
        );
        assert_eq!(
            worker_model(
                &task,
                home.path(),
                home.path(),
                &ProviderId::Claude.into(),
                &SourceProfiles::default()
            ),
            "claude-personal-model",
            "with no pin the worker follows the global active profile"
        );
    }

    #[test]
    fn source_profiles_pin_the_role_model_and_coordinator_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            codex_home.path().join("work.config.toml"),
            "model = \"work-model\"\n",
        )
        .unwrap();
        std::fs::write(
            codex_home.path().join("personal.config.toml"),
            "model = \"personal-model\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"work":{"codexProfile":"work"},"personal":{"codexProfile":"personal"}}}}"#,
        )
        .unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let implementor = registry.get(RoleId::Implementor);
        let profiles = SourceProfiles {
            pins: BTreeMap::from([(ProviderId::Codex, "work".to_string())]),
        };
        // A profile-scoped default model follows the pin through the public
        // helper (the test seam supplies the temp Codex home for native files).
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"defaultModels":{"codex/work":"work-default","codex/personal":"personal-default"},"profiles":{"codex":{"work":{},"personal":{}}}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_profiles(implementor, home.path(), &profiles),
            "work-default"
        );
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"work":{"codexProfile":"work"},"personal":{"codexProfile":"personal"}}}}"#,
        )
        .unwrap();
        let choice = role_model_choice_with_codex_home_and_profile(
            implementor,
            home.path(),
            codex_home.path(),
            profiles.pin(ProviderId::Codex),
        );
        assert_eq!(choice.model, "work-model");
        assert!(choice.derived_from_profile);
        assert_eq!(
            choice.codex_profile_digest.as_deref(),
            Some(crate::config::codex_profile_digest(
                &crate::config::codex_profile_args(codex_home.path(), "work").unwrap()
            ))
            .as_deref()
        );

        let snapshot = coordinator_snapshot_for_profile(
            home.path(),
            home.path(),
            ProviderId::Codex,
            "ignored",
            true,
            codex_home.path(),
            profiles.pin(ProviderId::Codex),
        );
        assert_eq!(snapshot.resolved.profile.as_deref(), Some("work"));
        assert_eq!(snapshot.resolved.model, "work-model");
        assert_eq!(snapshot.resolved.codex_profile.as_deref(), Some("work"));
        assert_eq!(snapshot.launch_model, "work-model");

        // The provider-entry pin ignores an active named profile.
        let entry = coordinator_snapshot_for_profile(
            home.path(),
            home.path(),
            ProviderId::Codex,
            "launch-model",
            false,
            codex_home.path(),
            Some(""),
        );
        assert_eq!(entry.resolved.profile, None);
        assert_eq!(entry.resolved.codex_profile, None);

        // A pin to a deleted profile resolves the provider entry, not a ghost.
        let missing = coordinator_snapshot_for_profile(
            home.path(),
            home.path(),
            ProviderId::Codex,
            "launch-model",
            false,
            codex_home.path(),
            Some("ghost"),
        );
        assert_eq!(missing.resolved.profile, None);

        // No pin follows the global active profile.
        let active = coordinator_snapshot_for_profile(
            home.path(),
            home.path(),
            ProviderId::Codex,
            "ignored",
            true,
            codex_home.path(),
            None,
        );
        assert_eq!(active.resolved.profile.as_deref(), Some("personal"));
        assert_eq!(active.launch_model, "personal-model");
    }

    #[test]
    fn a_profile_snapshot_mismatch_aborts_the_planner_without_a_fallback() {
        struct ClearOnDrop;
        impl Drop for ClearOnDrop {
            fn drop(&mut self) {
                clear_planner_override();
            }
        }
        let _clear = ClearOnDrop;
        for message in [
            PROFILE_CHANGED_WHILE_PLANNING,
            "coordinator failed: the Codex profile changed before the coordinator started; rerun the command",
        ] {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = calls.clone();
            let message = message.to_string();
            set_planner_override(std::sync::Arc::new(move |_prompt: &str| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(anyhow::anyhow!("{message}"))
            }));
            let home = tempfile::tempdir().unwrap();
            let error = plan_with_context(
                "fix it",
                Path::new("/repo"),
                home.path(),
                ProviderId::Codex,
                4,
                None,
                PermissionMode::Default,
                None,
                None,
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("the Codex profile changed"),
                "{error}"
            );
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "a profile mismatch must not be retried or replaced with a fallback plan"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_pinned_run_pins_its_worker_and_reviewer_threads() {
        use std::os::unix::fs::PermissionsExt;
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"work":{},"personal":{}}},"defaultModels":{"codex/work":"work-model","codex/personal":"personal-model"}}"#,
        )
        .unwrap();
        let store_path = home.path().join("baton.sqlite");
        drop(BatonStore::open(&store_path).unwrap());
        let source_thread = {
            let store = BatonStore::open(&store_path).unwrap();
            let thread = store
                .create_thread(crate::store::NewThread {
                    title: "source".to_string(),
                    cwd: repo.path().to_string_lossy().to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .set_thread_profile(&thread.id, ProviderId::Codex, "work")
                .unwrap();
            thread
        };
        let profiles =
            SourceProfiles::from_store(&BatonStore::open(&store_path).unwrap(), &source_thread.id);
        assert_eq!(profiles.pin(ProviderId::Codex), Some("work"));
        let plan_path = home.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do the work"}]}"#,
        )
        .unwrap();
        let worker_json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "worker-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": "worker done",
        });
        let review_json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "review-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": "APPROVE",
        });
        let script = format!(
            "#!/bin/sh\nset -eu\ncd \"$2\" || exit 1\nif [ \"${{BATON_ROLE:-}}\" = reviewer ]; then\n  printf '%s\\n' \"$@\" > \"{home}/reviewer-args.txt\"\n  printf '%s\\n' '{review_json}'\nelse\n  printf '%s\\n' \"$@\" > \"{home}/worker-args.txt\"\n  printf 'work\\n' > worker.txt\n  printf '%s\\n' '{worker_json}'\nfi\n",
            home = home.path().display()
        );
        let worker = home.path().join("review-harness");
        std::fs::write(&worker, script).unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = BatonStore::open(&store_path).unwrap();
        let report = run_with_worker_bin_and_progress(
            "pinned run",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "ignored",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            None,
            None,
            PermissionMode::Default,
            None,
            None,
            &profiles,
        )
        .unwrap();
        assert_eq!(report.status, "completed", "{:?}", report.tasks);
        assert_eq!(
            report.tasks[0].review_status.as_deref(),
            Some(REVIEW_APPROVE)
        );

        let reopened = BatonStore::open(&store_path).unwrap();
        let worker_thread = report.tasks[0].thread_id.clone().expect("worker thread");
        assert_eq!(
            reopened
                .get_thread_profile(&worker_thread, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work"),
            "the worker thread carries the source profile pin"
        );
        let reviewer_args = std::fs::read_to_string(home.path().join("reviewer-args.txt")).unwrap();
        let lines: Vec<&str> = reviewer_args.lines().collect();
        assert!(
            !lines.contains(&"-m"),
            "the pinned profile derives the reviewer model: {reviewer_args}"
        );
        let reviewer_thread = lines
            .iter()
            .position(|line| *line == "-t")
            .and_then(|index| lines.get(index + 1))
            .copied()
            .expect("the reviewer launches on a pinned thread");
        assert_eq!(
            reopened
                .get_thread_profile(reviewer_thread, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work"),
            "the reviewer thread carries the source profile pin"
        );
        let worker_args = std::fs::read_to_string(home.path().join("worker-args.txt")).unwrap();
        let wlines: Vec<&str> = worker_args.lines().collect();
        assert!(
            wlines
                .windows(2)
                .any(|pair| pair[0] == "-t" && pair[1] == worker_thread),
            "the worker launches on its pinned thread: {worker_args}"
        );
        assert!(
            !wlines.contains(&"-m"),
            "the pinned profile derives the worker model: {worker_args}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_pinned_run_resolves_a_non_codex_worker_model_from_the_pin() {
        use std::os::unix::fs::PermissionsExt;
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"claude":"personal"},"defaultModels":{"claude/work":"claude-work-model","claude/personal":"claude-personal-model"},"profiles":{"claude":{"work":{},"personal":{}}}}"#,
        )
        .unwrap();
        let store_path = home.path().join("baton.sqlite");
        drop(BatonStore::open(&store_path).unwrap());
        let source_thread = {
            let store = BatonStore::open(&store_path).unwrap();
            let thread = store
                .create_thread(crate::store::NewThread {
                    title: "source".to_string(),
                    cwd: repo.path().to_string_lossy().to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Claude,
                    current_model: None,
                })
                .unwrap();
            store
                .set_thread_profile(&thread.id, ProviderId::Claude, "work")
                .unwrap();
            thread
        };
        let profiles =
            SourceProfiles::from_store(&BatonStore::open(&store_path).unwrap(), &source_thread.id);
        assert_eq!(profiles.pin(ProviderId::Claude), Some("work"));
        let plan_path = home.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"claude","prompt":"do the work"}]}"#,
        )
        .unwrap();
        let worker_json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "worker-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": "worker done",
        });
        let review_json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "review-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": "APPROVE",
        });
        let script = format!(
            "#!/bin/sh\nset -eu\ncd \"$2\" || exit 1\nif [ \"${{BATON_ROLE:-}}\" = reviewer ]; then\n  printf '%s\\n' \"$@\" > \"{home}/reviewer-args.txt\"\n  printf '%s\\n' '{review_json}'\nelse\n  printf '%s\\n' \"$@\" > \"{home}/worker-args.txt\"\n  printf 'work\\n' > worker.txt\n  printf '%s\\n' '{worker_json}'\nfi\n",
            home = home.path().display()
        );
        let worker = home.path().join("review-harness");
        std::fs::write(&worker, script).unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = BatonStore::open(&store_path).unwrap();
        // The coordinator is Claude so the plan validates without an installed
        // Codex binary on this machine.
        let report = run_with_worker_bin_and_progress(
            "pinned claude run",
            repo.path(),
            home.path(),
            ProviderId::Claude,
            "ignored",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            None,
            None,
            PermissionMode::Default,
            None,
            None,
            &profiles,
        )
        .unwrap();
        assert_eq!(report.status, "completed", "{:?}", report.tasks);
        assert_eq!(report.tasks[0].provider, ProviderId::Claude.into());
        assert_eq!(
            report.tasks[0].model, "claude-work-model",
            "the worker model comes from the pinned profile, not the active one"
        );
        assert_eq!(
            report.tasks[0].review_status.as_deref(),
            Some(REVIEW_APPROVE)
        );

        let reopened = BatonStore::open(&store_path).unwrap();
        let worker_thread = report.tasks[0].thread_id.clone().expect("worker thread");
        assert_eq!(
            reopened
                .get_thread_profile(&worker_thread, ProviderId::Claude)
                .unwrap()
                .as_deref(),
            Some("work"),
            "the worker thread carries the source profile pin"
        );
        let worker_args = std::fs::read_to_string(home.path().join("worker-args.txt")).unwrap();
        let wlines: Vec<&str> = worker_args.lines().collect();
        assert!(
            wlines
                .windows(2)
                .any(|pair| pair[0] == "-m" && pair[1] == "claude-work-model"),
            "the worker launches with the pinned profile model: {worker_args}"
        );
        assert!(
            wlines
                .windows(2)
                .any(|pair| pair[0] == "-t" && pair[1] == worker_thread),
            "the worker launches on its pinned thread: {worker_args}"
        );
    }

    #[test]
    fn worker_text_deltas_preserve_spacing_and_skip_empty_chunks() {
        let row = r#"{"type":"text_delta","text":"WORKER LIVE\n"}"#;
        assert_eq!(worker_text_delta(row).as_deref(), Some("WORKER LIVE\n"));
        assert!(worker_text_delta(r#"{"type":"text_delta","text":""}"#).is_none());
        assert!(worker_text_delta(r#"{"type":"assistant_text","text":"done"}"#).is_none());
        assert!(worker_text_delta("not json").is_none());
    }

    #[test]
    fn worker_tool_rows_keep_the_id_detail_and_result() {
        let started = r#"{"type":"tool_started","id":"t1","tool":"shell","detail":"cargo test"}"#;
        let row = worker_tool_row(started).expect("started tool");
        assert_eq!(row.id.as_deref(), Some("t1"));
        assert_eq!(row.tool, "shell");
        assert_eq!(row.detail.as_deref(), Some("cargo test"));
        assert!(!row.completed);
        assert_eq!(row.exit_code, None);
        let started_bare = r#"{"type":"tool_started","tool":"edit"}"#;
        let row = worker_tool_row(started_bare).expect("bare tool");
        assert_eq!(row.tool, "edit");
        assert_eq!(row.detail, None);
        let completed = r#"{"type":"tool_completed","tool":"shell","exit_code":0}"#;
        let row = worker_tool_row(completed).expect("completed tool");
        assert!(row.completed);
        assert_eq!(row.exit_code, Some(0));
        let failed = r#"{"type":"tool_completed","tool":"shell","exit_code":2}"#;
        let row = worker_tool_row(failed).expect("failed tool");
        assert_eq!(row.exit_code, Some(2));
        let declined = r#"{"type":"tool_completed","tool":"shell","exit_code":-1,"declined":true}"#;
        let row = worker_tool_row(declined).expect("declined tool");
        assert!(row.declined);
        assert_eq!(row.exit_code, Some(-1));
    }

    #[test]
    fn worker_message_row_relays_whole_messages_only() {
        let text = r#"{"type":"assistant_text","text":"the answer"}"#;
        assert_eq!(worker_message_row(text).as_deref(), Some("the answer"));
        for ignored in [
            r#"{"type":"tool_started","tool":"shell"}"#,
            r#"{"type":"assistant_text","text":""}"#,
            r#"{"type":"text_delta","text":"a"}"#,
            r#"{"type":"provider_turn_id","id":"x"}"#,
            r#"{"type":"result","phase":"completed"}"#,
            "not json",
            "",
        ] {
            assert_eq!(worker_message_row(ignored), None, "{ignored}");
        }
    }

    #[test]
    fn worker_message_text_is_capped_and_clean() {
        let long = format!(
            r#"{{"type":"assistant_text","text":"{}"}}"#,
            "x".repeat(20_000)
        );
        let text = worker_message_row(&long).expect("row");
        assert_eq!(
            text.chars().count(),
            16 * 1024 + "[...truncated]".chars().count()
        );
        assert!(text.ends_with("[...truncated]"));
        let messy = r#"{"type":"assistant_text","text":"a\u001b[31m   b   c"}"#;
        let text = worker_message_row(messy).expect("row");
        assert_eq!(
            text, "a   b   c",
            "control codes are gone and spacing stays"
        );
    }

    #[test]
    fn parse_exec_output_reads_a_stream_json_result_and_plan() {
        let stdout = br#"{"type":"plan_updated","provider":"codex","turn_id":"turn-1","explanation":"check","entries":[{"content":"step one","status":"inProgress","priority":"high"}]}
{"type":"result","thread_id":"thread-1","ok":true,"phase":"completed","error":null,"text":"done"}"#;
        let parsed = parse_exec_output(stdout, b"");
        assert_eq!(parsed.thread_id.as_deref(), Some("thread-1"));
        assert_eq!(parsed.text.as_deref(), Some("done"));
        assert_eq!(parsed.phase.as_deref(), Some("completed"));
        let plan = parsed.plan.expect("plan row");
        assert_eq!(plan.provider, ProviderId::Codex);
        assert!(plan.plan_id.is_none());
        assert_eq!(plan.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(plan.explanation.as_deref(), Some("check"));
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].content, "step one");
        assert_eq!(plan.entries[0].status, "in_progress");
        assert_eq!(plan.entries[0].priority.as_deref(), Some("high"));
    }

    #[test]
    fn parse_exec_output_keeps_the_single_json_result() {
        let stdout = br#"{"thread_id":"t","text":"done","error":null,"phase":"completed"}"#;
        let parsed = parse_exec_output(stdout, b"");
        assert_eq!(parsed.thread_id.as_deref(), Some("t"));
        assert_eq!(parsed.text.as_deref(), Some("done"));
        assert_eq!(parsed.phase.as_deref(), Some("completed"));
        assert!(parsed.plan.is_none());
    }

    #[test]
    fn parse_exec_output_reads_the_plan_from_a_single_result() {
        let stdout = br#"{"thread_id":"t","text":"done","phase":"completed","plan":{"provider":"codex","turn_id":"turn-1","explanation":"check","entries":[{"content":"step one","status":"in_progress","priority":null}]}}"#;
        let parsed = parse_exec_output(stdout, b"");
        assert_eq!(parsed.thread_id.as_deref(), Some("t"));
        let plan = parsed.plan.expect("plan field");
        assert_eq!(plan.provider, ProviderId::Codex);
        assert_eq!(plan.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(plan.entries[0].content, "step one");
        assert_eq!(plan.entries[0].status, "in_progress");
        assert!(plan.entries[0].priority.is_none());
    }

    #[test]
    fn parse_exec_output_accepts_an_untyped_result_after_other_rows() {
        let stdout = br#"{"type":"plan_updated","provider":"codex","entries":[]}
{"thread_id":"t","text":"done","phase":"completed"}"#;
        let parsed = parse_exec_output(stdout, b"");
        assert_eq!(parsed.thread_id.as_deref(), Some("t"));
        assert_eq!(parsed.phase.as_deref(), Some("completed"));
        assert!(parsed.plan.is_some());
    }

    #[test]
    fn parse_exec_output_drops_a_removed_plan() {
        let stdout = br#"{"type":"plan_updated","provider":"codex","plan_id":"plan-1","entries":[{"content":"step one","status":"in_progress"}]}
{"type":"plan_removed","provider":"codex","plan_id":"plan-1"}
{"type":"result","thread_id":"t","phase":"completed","ok":true,"text":"done"}"#;
        let parsed = parse_exec_output(stdout, b"");
        assert_eq!(parsed.thread_id.as_deref(), Some("t"));
        assert!(
            parsed.plan.is_none(),
            "a removed plan must not be forwarded"
        );
    }

    #[test]
    fn parse_exec_output_reports_stderr_when_nothing_parses() {
        let parsed = parse_exec_output(b"not json", b"provider exploded");
        assert_eq!(parsed.error.as_deref(), Some("provider exploded"));
        assert!(parsed.thread_id.is_none());
    }

    #[test]
    fn progress_json_covers_each_orchestration_event() {
        let plan = progress_json(&OrchestrationProgress::PlanReady {
            summary: Some("two tasks".into()),
            tasks: vec![PlanTask {
                title: "one".into(),
                provider: "codex".into(),
                model: Some("model".into()),
                effort: None,
                prompt: "do one".into(),
                id: None,
                depends_on: Vec::new(),
            }],
        });
        assert_eq!(plan["schema_version"], SCHEMA_VERSION);
        assert_eq!(plan["type"], "plan");
        assert_eq!(plan["tasks"][0]["provider"], "codex");

        let started = progress_json(&OrchestrationProgress::WorkerStarted {
            index: 1,
            title: "one".into(),
            provider: ProviderId::OpenCode.into(),
            model: "model".into(),
            worktree: Some(PathBuf::from("/tmp/worktree")),
        });
        assert_eq!(started["type"], "worker_started");
        assert_eq!(started["provider"], "opencode");
        assert_eq!(started["worktree"], "/tmp/worktree");

        let finished = progress_json(&OrchestrationProgress::WorkerFinished {
            index: 1,
            title: "one".into(),
            status: "completed".into(),
            commit: Some("abc123".into()),
            error: None,
        });
        assert_eq!(finished["type"], "worker_finished");
        assert_eq!(finished["status"], "completed");
        assert_eq!(finished["commit"], "abc123");

        let plan = progress_json(&OrchestrationProgress::WorkerPlanReported {
            thread_id: "thread-1".into(),
            provider: ProviderId::Codex,
            plan_id: Some("plan-1".into()),
            turn_id: Some("turn-1".into()),
            entries: vec![crate::types::PlanEntry {
                content: "step one".into(),
                status: "in_progress".into(),
                priority: Some("high".into()),
                kind: crate::types::PlanKind::Items,
                uri: None,
            }],
            explanation: Some("check".into()),
        });
        assert_eq!(plan["type"], "worker_plan");
        assert_eq!(plan["thread_id"], "thread-1");
        assert_eq!(plan["provider"], "codex");
        assert_eq!(plan["plan_id"], "plan-1");
        assert_eq!(plan["turn_id"], "turn-1");
        assert_eq!(plan["explanation"], "check");
        assert_eq!(plan["entries"][0]["content"], "step one");
        assert_eq!(plan["entries"][0]["status"], "in_progress");
        assert_eq!(plan["entries"][0]["priority"], "high");

        let tool = progress_json(&OrchestrationProgress::WorkerTool {
            index: 1,
            title: "one".into(),
            id: Some("t1".into()),
            tool: "shell".into(),
            detail: Some("cargo test".into()),
            completed: false,
            exit_code: None,
            declined: false,
        });
        assert_eq!(tool["type"], "worker_tool");
        assert_eq!(tool["id"], "t1");
        assert_eq!(tool["tool"], "shell");
        assert_eq!(tool["detail"], "cargo test");
        assert_eq!(tool["completed"], false);
        assert_eq!(
            render_progress(&OrchestrationProgress::WorkerTool {
                index: 2,
                title: "two".into(),
                id: Some("t2".into()),
                tool: "shell".into(),
                detail: Some("cargo test".into()),
                completed: false,
                exit_code: None,
                declined: false,
            }),
            "[2] two | tool: shell cargo test"
        );
        assert_eq!(
            render_progress(&OrchestrationProgress::WorkerTool {
                index: 2,
                title: "two".into(),
                id: Some("t2".into()),
                tool: "shell".into(),
                detail: None,
                completed: true,
                exit_code: Some(2),
                declined: false,
            }),
            "[2] two | tool: failed shell"
        );
        assert_eq!(
            render_progress(&OrchestrationProgress::WorkerTool {
                index: 2,
                title: "two".into(),
                id: Some("t2".into()),
                tool: "shell".into(),
                detail: Some("rm -rf build".into()),
                completed: true,
                exit_code: None,
                declined: true,
            }),
            "[2] two | tool: declined shell"
        );
        let message = progress_json(&OrchestrationProgress::WorkerMessage {
            index: 1,
            title: "one".into(),
            text: "done".into(),
        });
        assert_eq!(message["type"], "worker_message");
        assert_eq!(message["text"], "done");
        assert_eq!(
            render_progress(&OrchestrationProgress::WorkerMessage {
                index: 2,
                title: "two".into(),
                text: "done".into(),
            }),
            "[2] two | says: done"
        );

        let delta = progress_json(&OrchestrationProgress::WorkerTextDelta {
            index: 1,
            title: "one".into(),
            text: "WORKER LIVE".into(),
        });
        assert_eq!(delta["type"], "worker_text_delta");
        assert_eq!(delta["index"], 1);
        assert_eq!(delta["text"], "WORKER LIVE");
        assert_eq!(
            render_progress(&OrchestrationProgress::WorkerTextDelta {
                index: 1,
                title: "one".into(),
                text: "WORKER LIVE".into(),
            }),
            ""
        );
    }

    #[test]
    fn single_task_plan_keeps_the_provider_and_overrides() {
        let plan = single_task_plan(
            "fix the login test",
            ProviderId::OpenCode,
            Some("provider/model".into()),
            Some("high".into()),
        );
        assert_eq!(plan.summary.as_deref(), Some("single subagent"));
        assert_eq!(plan.tasks.len(), 1);
        assert_eq!(plan.tasks[0].provider, "opencode");
        assert_eq!(plan.tasks[0].model.as_deref(), Some("provider/model"));
        assert_eq!(plan.tasks[0].effort.as_deref(), Some("high"));
        assert_eq!(plan.tasks[0].prompt, "fix the login test");
        assert!(plan.role_defaults_applied);

        let inherited =
            single_task_plan("inherit the profile model", ProviderId::Codex, None, None);
        assert_eq!(
            inherited.tasks[0].model, None,
            "baton spawn without --model leaves the task model to the worker's profile snapshot"
        );
    }

    #[test]
    fn empty_planner_plan_falls_back_to_one_worker() {
        let plan = fallback_plan("hi", ProviderId::Claude);
        assert_eq!(plan.tasks.len(), 1);
        assert_eq!(plan.tasks[0].provider, "claude");
        assert_eq!(plan.tasks[0].prompt, "hi");
    }

    #[test]
    fn role_model_prefers_the_named_profile_default_then_the_codex_profile_model() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let implementor = registry.get(RoleId::Implementor);
        assert_eq!(implementor.provider, ProviderId::Codex);
        assert_eq!(
            role_model_with_codex_home(implementor, home.path(), codex_home.path()),
            implementor.model,
            "an empty home falls back to the shipped role model"
        );

        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model = \"native-model\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"codexProfile":"litellm-ergo"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_codex_home(implementor, home.path(), codex_home.path()),
            "native-model"
        );
        let choice = role_model_choice_with_codex_home(implementor, home.path(), codex_home.path());
        let args = crate::config::codex_profile_args(codex_home.path(), "litellm-ergo").unwrap();
        let digest = crate::config::codex_profile_digest(&args);
        assert_eq!(
            choice.codex_profile_digest.as_deref(),
            Some(digest.as_str())
        );

        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex":"baton-default","codex/work":"profile-default"},"profiles":{"codex":{"work":{"codexProfile":"litellm-ergo"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_codex_home(implementor, home.path(), codex_home.path()),
            "profile-default",
            "the named profile's defaultModels key wins over the native profile model"
        );

        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex":"baton-default"},"profiles":{"codex":{"work":{"codexProfile":"missing"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_codex_home(implementor, home.path(), codex_home.path()),
            "baton-default",
            "a missing native profile falls back to defaultModels[codex]"
        );

        // A provider-entry codexProfile has no profile key of its own.
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"codex":"baton-default"},"codex":{"codexProfile":"litellm-ergo"}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_codex_home(implementor, home.path(), codex_home.path()),
            "native-model"
        );

        // A user-configured role keeps its own model.
        let mut user_role = implementor.clone();
        user_role.config_source = crate::roles::RoleSource::User;
        user_role.model = "configured-role-model".to_string();
        assert_eq!(
            role_model_with_codex_home(&user_role, home.path(), codex_home.path()),
            "configured-role-model"
        );

        // Non-Codex providers keep the old provider-default order.
        let planner = registry.get(RoleId::Planner);
        assert_eq!(planner.provider, ProviderId::Claude);
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"claude":"claude-custom"}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_codex_home(planner, home.path(), codex_home.path()),
            "claude-custom"
        );
    }

    #[test]
    fn coordinator_config_mirrors_the_codex_profile_and_child_resolves_flags() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"codexProfile":"litellm-ergo"}}}}"#,
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "stale-model",
            true,
            codex_home.path(),
        );
        assert_eq!(
            snapshot.launch_model, "gpt-6.4",
            "the profile-derived model is re-read"
        );
        assert_eq!(
            snapshot.resolved.codex_profile.as_deref(),
            Some("litellm-ergo")
        );
        assert!(snapshot.resolved.model_cache_tag().is_some());
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(
            temp_home.path(),
            &coordinator_spec(&snapshot, Some(snapshot.launch_model.as_str())),
        )
        .unwrap();
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(temp_home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written["activeProfiles"]["codex"], "work");
        assert_eq!(
            written["profiles"]["codex"]["work"]["codexProfile"],
            "litellm-ergo"
        );
        assert_eq!(written["defaultModels"]["codex/work"], "gpt-6.4");

        // The child's resolver reads the same temporary config and the same
        // inherited codex home, so it produces the profile's flags.
        let child = crate::config::resolve_provider_config(
            ProviderId::Codex,
            temp_home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(child.profile.as_deref(), Some("work"));
        assert_eq!(child.codex_profile.as_deref(), Some("litellm-ergo"));
        assert_eq!(child.model, "gpt-6.4");
        let flags = crate::config::codex_profile_spawn_flags(codex_home.path(), &child).unwrap();
        assert_eq!(
            flags,
            vec![
                "-c",
                "model=\"gpt-6.4\"",
                "-c",
                "model_provider=\"litellm\"",
            ]
        );
    }

    #[test]
    fn coordinator_config_bridges_api_mode_credentials_without_the_secret() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        )
        .unwrap();
        let env_name = format!("BATON_TEST_COORDINATOR_API_KEY_{}", std::process::id());
        std::env::set_var(&env_name, "coordinator-secret-value");
        std::fs::write(
            home.path().join("config.json"),
            format!(
                r#"{{"activeProfiles":{{"codex":"work"}},"profiles":{{"codex":{{"work":{{"mode":"api","apiKeyEnv":"{env_name}","apiEnv":{{"OPENAI_BASE_URL":"https://gateway.test/v1"}},"codexProfile":"litellm-ergo"}}}}}}}}"#
            ),
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "stale-model",
            true,
            codex_home.path(),
        );
        assert_eq!(snapshot.resolved.mode, crate::types::AuthMode::Api);
        let bridge = coordinator_bridge_env(&snapshot.resolved);
        assert!(
            bridge.contains(&(
                "OPENAI_API_KEY".to_string(),
                "coordinator-secret-value".to_string()
            )),
            "{bridge:?}"
        );
        assert!(
            bridge.contains(&(env_name.clone(), "coordinator-secret-value".to_string())),
            "{bridge:?}"
        );
        assert!(
            bridge.iter().any(
                |(name, value)| name == "OPENAI_BASE_URL" && value == "https://gateway.test/v1"
            ),
            "{bridge:?}"
        );
        assert!(!bridge
            .iter()
            .any(|(name, _)| name == crate::config::BATON_INTERNAL_CODEX_PROFILE_ENV));
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(
            temp_home.path(),
            &coordinator_spec(&snapshot, Some(snapshot.launch_model.as_str())),
        )
        .unwrap();
        let text = std::fs::read_to_string(temp_home.path().join("config.json")).unwrap();
        assert!(!text.contains("coordinator-secret-value"), "{text}");
        let written: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(written["profiles"]["codex"]["work"]["mode"], "api");
        assert_eq!(written["profiles"]["codex"]["work"]["apiKeyEnv"], env_name);
        assert_eq!(
            written["profiles"]["codex"]["work"]["codexProfile"],
            "litellm-ergo"
        );

        let child = crate::config::resolve_provider_config(
            ProviderId::Codex,
            temp_home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        assert_eq!(child.mode, crate::types::AuthMode::Api);
        assert_eq!(child.api_key.as_deref(), Some("coordinator-secret-value"));
        assert_eq!(child.codex_profile.as_deref(), Some("litellm-ergo"));
        assert_eq!(child.model, "gpt-6.4");
        let child_env = crate::config::provider_auth_env(&child);
        assert!(
            child_env.contains(&(
                "OPENAI_API_KEY".to_string(),
                "coordinator-secret-value".to_string()
            )),
            "{child_env:?}"
        );
        assert!(
            child_env
                .iter()
                .any(|(name, _)| name == crate::config::BATON_INTERNAL_CODEX_PROFILE_ENV),
            "{child_env:?}"
        );
        let flags = crate::config::codex_profile_spawn_flags(codex_home.path(), &child).unwrap();
        assert!(
            flags.contains(&"model=\"gpt-6.4\"".to_string()),
            "{flags:?}"
        );
        std::env::remove_var(&env_name);
    }

    #[test]
    fn coordinator_bridge_env_keeps_the_resolved_key_authoritative() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let env_name = format!("BATON_TEST_BRIDGE_KEY_{}", std::process::id());
        std::fs::write(
            home.path().join("config.json"),
            format!(
                r#"{{"codex":{{"mode":"api","api_key":"resolved-value","apiKeyEnv":"{env_name}","apiEnv":{{"{env_name}":"recipe-shadow","OPENAI_BASE_URL":"https://gateway.test/v1"}}}}}}"#
            ),
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "gpt",
            false,
            codex_home.path(),
        );
        let bridge = coordinator_bridge_env(&snapshot.resolved);
        assert!(
            bridge.contains(&(env_name.clone(), "resolved-value".to_string())),
            "{bridge:?}"
        );
        assert!(
            bridge.contains(&("OPENAI_API_KEY".to_string(), "resolved-value".to_string())),
            "{bridge:?}"
        );
        assert!(
            !bridge
                .iter()
                .any(|(name, value)| name == &env_name && value == "recipe-shadow"),
            "the recipe value must not shadow the resolved key: {bridge:?}"
        );
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(temp_home.path(), &coordinator_spec(&snapshot, None)).unwrap();
        std::env::set_var(&env_name, "resolved-value");
        let child = crate::config::resolve_provider_config(
            ProviderId::Codex,
            temp_home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        let child_env = crate::config::provider_auth_env(&child);
        std::env::remove_var(&env_name);
        assert!(
            child_env.contains(&("OPENAI_API_KEY".to_string(), "resolved-value".to_string())),
            "{child_env:?}"
        );
    }

    #[test]
    fn coordinator_bridge_env_keeps_a_recipe_override_of_the_native_key() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let env_name = format!("BATON_TEST_BRIDGE_DISTINCT_{}", std::process::id());
        std::fs::write(
            home.path().join("config.json"),
            format!(
                r#"{{"codex":{{"mode":"api","api_key":"inline-key","apiKeyEnv":"{env_name}","apiEnv":{{"OPENAI_API_KEY":"recipe-key"}}}}}}"#
            ),
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "gpt",
            false,
            codex_home.path(),
        );
        let bridge = coordinator_bridge_env(&snapshot.resolved);
        assert!(
            bridge.contains(&("OPENAI_API_KEY".to_string(), "recipe-key".to_string())),
            "{bridge:?}"
        );
        assert!(
            bridge.contains(&(env_name.clone(), "recipe-key".to_string())),
            "the distinct key variable must carry the final native credential: {bridge:?}"
        );
        assert!(
            !bridge
                .iter()
                .any(|(name, value)| name == &env_name && value == "inline-key"),
            "the inline key must not override the recipe credential in the child: {bridge:?}"
        );
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(temp_home.path(), &coordinator_spec(&snapshot, None)).unwrap();
        let bridged_key = bridge
            .iter()
            .find(|(name, _)| name == &env_name)
            .map(|(_, value)| value.clone())
            .unwrap();
        std::env::set_var(&env_name, bridged_key);
        let child = crate::config::resolve_provider_config(
            ProviderId::Codex,
            temp_home.path(),
            &cwd,
            None,
            Some(codex_home.path()),
            None,
        );
        let child_env = crate::config::provider_auth_env(&child);
        std::env::remove_var(&env_name);
        assert!(
            child_env.contains(&("OPENAI_API_KEY".to_string(), "recipe-key".to_string())),
            "{child_env:?}"
        );
    }

    #[test]
    fn coordinator_does_not_mirror_a_base_url_the_recipe_overrides() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"grok":{"mode":"api","api_key":"grok-key","apiBaseUrl":"https://entry.test/v1","apiEnv":{"GROK_MODELS_BASE_URL":"https://recipe.test/v1"}}}"#,
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Grok,
            "grok-model",
            false,
            codex_home.path(),
        );
        assert_eq!(
            snapshot.resolved.api_base_url.as_deref(),
            Some("https://entry.test/v1")
        );
        assert_eq!(coordinator_mirrored_api_base_url(&snapshot.resolved), None);
        let bridge = coordinator_bridge_env(&snapshot.resolved);
        assert!(
            bridge.contains(&(
                "GROK_XAI_API_BASE_URL".to_string(),
                "https://entry.test/v1".to_string()
            )),
            "{bridge:?}"
        );
        assert!(
            bridge.contains(&(
                "GROK_MODELS_BASE_URL".to_string(),
                "https://recipe.test/v1".to_string()
            )),
            "the recipe override stays in the bridge: {bridge:?}"
        );
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(temp_home.path(), &coordinator_spec(&snapshot, None)).unwrap();
        let written = std::fs::read_to_string(temp_home.path().join("config.json")).unwrap();
        assert!(
            !written.contains("entry.test"),
            "the child must not re-emit the entry base URL over the recipe: {written}"
        );

        let plain_home = tempfile::tempdir().unwrap();
        std::fs::write(
            plain_home.path().join("config.json"),
            r#"{"grok":{"mode":"api","api_key":"grok-key","apiBaseUrl":"https://entry.test/v1"}}"#,
        )
        .unwrap();
        let plain = coordinator_snapshot_with_codex_home(
            plain_home.path(),
            &cwd,
            ProviderId::Grok,
            "grok-model",
            false,
            codex_home.path(),
        );
        assert_eq!(
            coordinator_mirrored_api_base_url(&plain.resolved),
            Some("https://entry.test/v1")
        );
    }

    #[test]
    fn coordinator_snapshot_tracks_the_profile_model_and_digest_together() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"work"}}"#,
        )
        .unwrap();
        std::fs::write(
            codex_home.path().join("work.config.toml"),
            "model = \"gpt-6.4\"\n",
        )
        .unwrap();
        let (first_model, first_profile, first_digest) = coordinator_codex_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "stale-model",
            true,
            codex_home.path(),
        );
        assert_eq!(first_model, "gpt-6.4");
        assert_eq!(first_profile.as_deref(), Some("work"));
        std::fs::write(
            codex_home.path().join("work.config.toml"),
            "model = \"gpt-7\"\n",
        )
        .unwrap();
        let (second_model, _, second_digest) = coordinator_codex_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "stale-model",
            true,
            codex_home.path(),
        );
        assert_eq!(second_model, "gpt-7");
        assert_ne!(
            first_digest, second_digest,
            "model and digest move together"
        );
        let (explicit_model, _, _) = coordinator_codex_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "user-model",
            false,
            codex_home.path(),
        );
        assert_eq!(explicit_model, "user-model", "an explicit model is kept");
    }

    #[test]
    fn coordinator_config_mirrors_mode_and_only_a_codex_profile_when_present() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"litellm-ergo"},"claude":{"mode":"api"}}"#,
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Claude,
            "claude-opus-5-5",
            false,
            home.path(),
        );
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(temp_home.path(), &coordinator_spec(&snapshot, None)).unwrap();
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(temp_home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written["claude"]["mode"], "api");
        assert!(written["claude"].get("codexProfile").is_none());

        std::fs::write(home.path().join("config.json"), "{}").unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "gpt-6.2-sol",
            false,
            home.path(),
        );
        let temp_home = tempfile::tempdir().unwrap();
        write_coordinator_config(temp_home.path(), &coordinator_spec(&snapshot, None)).unwrap();
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(temp_home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written["codex"]["mode"], "subscription");
        assert!(written["codex"].get("codexProfile").is_none());
    }

    #[test]
    fn profile_derived_worker_model_stays_unset_and_reviewer_omits_m() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model = \"gpt-6.4\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"codexProfile":"litellm-ergo"}}}}"#,
        )
        .unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let implementor = registry.get(RoleId::Implementor);
        let mut plan = fallback_plan("goal", ProviderId::Codex);
        normalize_plan_for_role_with_codex_home(
            &mut plan,
            implementor,
            home.path(),
            codex_home.path(),
            None,
        );
        assert_eq!(
            plan.tasks[0].model, None,
            "a profile-derived worker model stays unset"
        );
        assert!(explicit_worker_model(&plan.tasks[0]).is_none());

        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"codex":"baton-default"}}"#,
        )
        .unwrap();
        let mut plan = fallback_plan("goal", ProviderId::Codex);
        normalize_plan_for_role_with_codex_home(
            &mut plan,
            implementor,
            home.path(),
            codex_home.path(),
            None,
        );
        assert_eq!(plan.tasks[0].model.as_deref(), Some("baton-default"));
        assert_eq!(
            explicit_worker_model(&plan.tasks[0]).as_deref(),
            Some("baton-default")
        );

        let derived = RoleModelChoice {
            model: "gpt-6.4".to_string(),
            derived_from_profile: true,
            codex_profile_digest: Some("b90a7eabd017798e".to_string()),
        };
        let command = reviewer_command(
            Path::new("baton"),
            home.path(),
            None,
            implementor,
            &derived,
            "review",
            PermissionMode::Default,
            home.path(),
            None,
        );
        assert!(
            !command.get_args().any(|arg| arg == "-m"),
            "a profile-derived reviewer omits -m"
        );
        assert!(
            command.get_envs().any(|(key, value)| {
                key == "BATON_COORDINATOR_CODEX_PROFILE_DIGEST"
                    && value.is_some_and(|value| value.to_string_lossy() == "b90a7eabd017798e")
            }),
            "the reviewer carries the digest from the same config read as its model"
        );
        let explicit = RoleModelChoice {
            model: "baton-default".to_string(),
            derived_from_profile: false,
            codex_profile_digest: None,
        };
        let command = reviewer_command(
            Path::new("baton"),
            home.path(),
            None,
            implementor,
            &explicit,
            "review",
            PermissionMode::Default,
            home.path(),
            None,
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "-m" && pair[1] == "baton-default"),
            "{args:?}"
        );
    }

    #[test]
    fn role_model_ignores_a_malformed_codex_profile() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let implementor = registry.get(RoleId::Implementor);
        std::fs::write(codex_home.path().join("work.config.toml"), "model = [\n").unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"work"}}"#,
        )
        .unwrap();
        assert_eq!(
            role_model_with_codex_home(implementor, home.path(), codex_home.path()),
            implementor.model
        );
    }

    #[test]
    fn planner_failures_fall_back_unless_the_user_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let implementor = registry.get(RoleId::Implementor);
        let fallback = fallback_plan_from_role(
            "fix the test",
            implementor,
            home.path(),
            &SourceProfiles::default(),
        );
        let plan =
            plan_after_planner_failure(&fallback, &anyhow::anyhow!("planner returned no tasks"))
                .unwrap();
        assert_eq!(plan.tasks.len(), 1);
        assert_eq!(plan.tasks[0].provider, "codex");
        assert_eq!(plan.tasks[0].model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(plan.tasks[0].prompt, "fix the test");

        let cancelled =
            plan_after_planner_failure(&fallback, &anyhow::anyhow!(CANCELLED_ERROR)).unwrap_err();
        assert_eq!(cancelled.to_string(), CANCELLED_ERROR);
    }

    #[test]
    fn greetings_use_a_direct_plan() {
        assert!(is_conversational_greeting("hi"));
        assert!(is_conversational_greeting(" hello! "));
        assert!(is_conversational_greeting("thanks."));
        assert!(!is_conversational_greeting("hi, fix the tests"));
        assert!(!is_conversational_greeting("fix the bug"));
    }

    #[test]
    fn validate_run_id_accepts_a_canonical_uuid_and_refuses_anything_else() {
        assert!(validate_run_id("0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab").is_ok());
        for bad in [
            "",
            "run_1-alpha",
            "abc-123",
            "0F7C2F5E-1D2A-4C3B-8E9F-0123456789AB",
            "{0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab}",
        ] {
            assert!(validate_run_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_full_uuid_resolves_exactly_and_a_short_prefix_still_resolves() {
        let store = crate::store::BatonStore::memory().unwrap();
        let longer = "0f7c2f5e-1d2a-4c3b-8e9f-0123456789abx";
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                longer,
                "longer",
                ProviderId::Codex,
                "model-1",
                None,
                "{}",
                false,
            ))
            .unwrap();
        assert_eq!(
            resolve_run_id_opt(&store, "0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab").unwrap(),
            None
        );
        assert_eq!(
            resolve_run_id_opt(&store, "0f7c2f5e").unwrap().as_deref(),
            Some(longer)
        );
    }

    #[test]
    fn greeting_uses_the_orchestrator_role_without_implementor_normalization() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"orchestrator":{"provider":"codex","model":"orch-model"},"implementor":{"provider":"codex","model":"impl-model","effort":"high"}}}"#,
        )
        .unwrap();
        let first_plan = plan(
            "hi",
            home.path(),
            home.path(),
            ProviderId::Claude,
            4,
            None,
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(first_plan.tasks[0].provider, "codex");
        assert_eq!(first_plan.tasks[0].model.as_deref(), Some("orch-model"));
        assert!(first_plan.tasks[0].effort.is_none());

        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"orchestrator":{"provider":"codex","model":"orch-model","effort":"low"},"implementor":{"provider":"codex","model":"impl-model","effort":"high"}}}"#,
        )
        .unwrap();
        let second_plan = plan(
            "hi",
            home.path(),
            home.path(),
            ProviderId::Claude,
            4,
            None,
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(second_plan.tasks[0].effort.as_deref(), Some("low"));
        let worker = worker_prompt("implementor prompt", &second_plan.tasks[0].prompt);
        assert!(worker.contains("implementor prompt"), "{worker}");
    }

    #[test]
    fn default_worker_uses_the_implementor_only_when_it_is_installed() {
        assert_eq!(
            default_worker_provider(
                &[ProviderId::Claude, ProviderId::Codex],
                ProviderId::Claude,
                ProviderId::Codex,
            ),
            ProviderId::Codex
        );
        assert_eq!(
            default_worker_provider(&[ProviderId::Claude], ProviderId::Claude, ProviderId::Codex),
            ProviderId::Claude
        );

        let home = tempfile::tempdir().unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let coordinator_only = planner_failure_plan(
            "fix it",
            &[ProviderId::Claude],
            &registry,
            home.path(),
            &SourceProfiles::default(),
        );
        assert_eq!(coordinator_only.tasks[0].provider, "claude");
        assert_eq!(
            coordinator_only.tasks[0].model.as_deref(),
            Some("claude-opus-5-5")
        );
        let with_implementor = planner_failure_plan(
            "fix it",
            &[ProviderId::Claude, ProviderId::Codex],
            &registry,
            home.path(),
            &SourceProfiles::default(),
        );
        assert_eq!(with_implementor.tasks[0].provider, "codex");
        assert_eq!(
            with_implementor.tasks[0].model.as_deref(),
            Some("gpt-6.2-sol"),
            "a role on another harness keeps the shipped default"
        );
    }

    #[test]
    fn child_exec_args_carry_the_host_id_without_exporting_it() {
        let host_id = uuid::Uuid::new_v4().to_string();
        let mut command = Command::new("baton");
        apply_host_identity(&mut command, Some(&host_id));
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--host-id" && pair[1] == host_id));
        assert!(
            !command.get_envs().any(|(key, _)| key == "BATON_HOST_ID"),
            "host authority must travel in argv, not the environment"
        );
    }

    #[test]
    fn coordinator_command_carries_no_host_identity() {
        let command = coordinator_command(
            Path::new("baton"),
            Path::new("/repo"),
            ProviderId::Codex,
            Some("planner-model"),
            None,
            PermissionMode::Default,
        );
        assert!(
            !command.get_args().any(|arg| arg == "--host-id"),
            "the planner runs against a temporary home and must not inherit host authority"
        );
    }

    #[test]
    fn coordinator_command_forwards_the_planner_effort() {
        let command = coordinator_command(
            Path::new("baton"),
            Path::new("/repo"),
            ProviderId::Codex,
            Some("planner-model"),
            Some("high"),
            PermissionMode::Default,
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--effort" && pair[1] == "high"));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "-m" && pair[1] == "planner-model"));
        assert!(command.get_envs().any(|(key, value)| {
            key == "BATON_DISABLE_SKILL_DISPATCH"
                && value
                    .map(|value| value.to_string_lossy() == "1")
                    .unwrap_or(false)
        }));
    }

    #[test]
    fn coordinator_command_omits_m_for_a_profile_derived_model() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            codex_home.path().join("work.config.toml"),
            "model = \"gpt-6.4\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"work"}}"#,
        )
        .unwrap();
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "stale-model",
            true,
            codex_home.path(),
        );
        assert_eq!(snapshot.launch_model, "gpt-6.4");
        let launch_model = coordinator_launch_model_arg(&snapshot, ProviderId::Codex, true);
        assert_eq!(
            launch_model, None,
            "a profile-derived model is resolved by the child, not passed as -m"
        );
        let command = coordinator_command(
            Path::new("baton"),
            &cwd,
            ProviderId::Codex,
            launch_model,
            None,
            PermissionMode::Default,
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(!args.iter().any(|arg| arg == "-m"), "{args:?}");

        let explicit = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "user-model",
            false,
            codex_home.path(),
        );
        assert_eq!(
            coordinator_launch_model_arg(&explicit, ProviderId::Codex, false),
            Some("user-model")
        );
    }

    #[test]
    fn coordinator_launch_digest_must_match_the_model_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            codex_home.path().join("work.config.toml"),
            "model = \"gpt-6.4\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"work"}}"#,
        )
        .unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let implementor = registry.get(RoleId::Implementor);
        let choice = role_model_choice_with_codex_home(implementor, home.path(), codex_home.path());
        assert!(choice.derived_from_profile);
        let digest = choice.codex_profile_digest.clone().expect("profile digest");
        let snapshot = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            &choice.model,
            choice.derived_from_profile,
            codex_home.path(),
        );
        assert!(coordinator_launch_digest_matches(
            &snapshot.resolved,
            Some(&digest)
        ));
        assert!(!coordinator_launch_digest_matches(&snapshot.resolved, None));

        // Rewriting the profile changes the launch digest.
        std::fs::write(
            codex_home.path().join("work.config.toml"),
            "model = \"gpt-7\"\n",
        )
        .unwrap();
        let rewritten = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            &choice.model,
            choice.derived_from_profile,
            codex_home.path(),
        );
        assert!(!coordinator_launch_digest_matches(
            &rewritten.resolved,
            Some(&digest)
        ));

        // Base configuration: the launch digest is absent and a later profile
        // does not match it.
        std::fs::write(home.path().join("config.json"), "{}").unwrap();
        let base = coordinator_snapshot_with_codex_home(
            home.path(),
            &cwd,
            ProviderId::Codex,
            "gpt-5.5-codex",
            false,
            codex_home.path(),
        );
        assert!(coordinator_launch_digest_matches(&base.resolved, None));
        assert!(!coordinator_launch_digest_matches(
            &base.resolved,
            Some(&digest)
        ));
    }

    #[test]
    fn plan_only_resolves_files_and_greetings_without_running_workers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plan.json");
        std::fs::write(
            &path,
            r#"{"summary":"preview","tasks":[{"title":"worker","provider":"codex","model":"preview-model","effort":"high","prompt":"do it"}]}"#,
        )
        .unwrap();
        let file_plan = plan(
            "preview goal",
            dir.path(),
            dir.path(),
            ProviderId::Codex,
            4,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(file_plan.summary.as_deref(), Some("preview"));
        assert_eq!(file_plan.tasks[0].model.as_deref(), Some("preview-model"));
        assert_eq!(file_plan.tasks[0].effort.as_deref(), Some("high"));

        let greeting = plan(
            "hi",
            dir.path(),
            dir.path(),
            ProviderId::Claude,
            4,
            None,
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(greeting.tasks.len(), 1);
        assert_eq!(greeting.tasks[0].provider, "claude");
        assert_eq!(greeting.tasks[0].model.as_deref(), Some("claude-opus-5-5"));

        assert!(plan(
            "goal",
            dir.path(),
            dir.path(),
            ProviderId::Codex,
            0,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .is_err());

        assert!(plan(
            &"x".repeat(MAX_ORCHESTRATION_GOAL_BYTES + 1),
            dir.path(),
            dir.path(),
            ProviderId::Codex,
            4,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .is_err());

        assert!(plan(
            "goal",
            dir.path(),
            dir.path(),
            ProviderId::Codex,
            MAX_TASKS + 1,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .is_err());
    }

    #[test]
    fn a_saved_greeting_preview_keeps_its_orchestrator_defaults() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"orchestrator":{"provider":"codex","model":"orch-model"},"implementor":{"provider":"codex","model":"impl-model","effort":"high"}}}"#,
        )
        .unwrap();
        let greeting = plan(
            "hi",
            home.path(),
            home.path(),
            ProviderId::Codex,
            4,
            None,
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(greeting.tasks[0].model.as_deref(), Some("orch-model"));
        assert_eq!(greeting.tasks[0].effort, None);
        assert!(greeting.role_defaults_applied);

        let path = home.path().join("preview.json");
        std::fs::write(&path, serde_json::to_string(&greeting).unwrap()).unwrap();
        let reloaded = plan(
            "hi",
            home.path(),
            home.path(),
            ProviderId::Codex,
            4,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(reloaded.tasks[0].model.as_deref(), Some("orch-model"));
        assert_eq!(reloaded.tasks[0].effort, None);
    }

    #[test]
    fn a_follow_up_planner_prompt_carries_the_previous_answer() {
        struct ClearOnDrop;
        impl Drop for ClearOnDrop {
            fn drop(&mut self) {
                clear_planner_override();
            }
        }
        let _clear = ClearOnDrop;
        let prompts = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured = prompts.clone();
        set_planner_override(std::sync::Arc::new(move |prompt: &str| {
            captured.lock().unwrap().push(prompt.to_string());
            Ok(r#"{"reply":"first answer"}"#.to_string())
        }));
        let home = tempfile::tempdir().unwrap();
        let first = plan_with_context(
            "first goal",
            Path::new("/repo"),
            home.path(),
            ProviderId::Codex,
            4,
            None,
            PermissionMode::Default,
            None,
            None,
        )
        .unwrap();
        assert_eq!(first.reply.as_deref(), Some("first answer"));
        let second = plan_with_context(
            "follow up",
            Path::new("/repo"),
            home.path(),
            ProviderId::Codex,
            4,
            None,
            PermissionMode::Default,
            None,
            Some("first answer"),
        )
        .unwrap();
        assert_eq!(second.reply.as_deref(), Some("first answer"));
        let prompts = prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(
            prompts[1].contains("Previous turn in this conversation"),
            "{}",
            prompts[1]
        );
        assert!(prompts[1].contains("first answer"), "{}", prompts[1]);
    }

    #[test]
    fn the_planner_prompt_expands_governed_memories() {
        struct ClearOnDrop;
        impl Drop for ClearOnDrop {
            fn drop(&mut self) {
                clear_planner_override();
            }
        }
        let _clear = ClearOnDrop;
        let prompts = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured = prompts.clone();
        set_planner_override(std::sync::Arc::new(move |prompt: &str| {
            captured.lock().unwrap().push(prompt.to_string());
            Ok(r#"{"reply":"ok"}"#.to_string())
        }));
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        store
            .add_memory(
                "project",
                &crate::memory::project_key(&repo.to_string_lossy()),
                "prefer small PRs",
            )
            .unwrap();
        drop(store);
        std::fs::create_dir_all(home.path().join("roles")).unwrap();
        std::fs::write(
            home.path().join("roles").join("planner.md"),
            "planner $memories GOAL CWD MAX PROVIDERS IMPLEMENTOR_PROVIDER",
        )
        .unwrap();
        let plan = plan_with_context(
            "do it",
            &repo,
            home.path(),
            ProviderId::Codex,
            4,
            None,
            PermissionMode::Default,
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.reply.as_deref(), Some("ok"));
        let prompts = prompts.lock().unwrap();
        assert!(prompts[0].contains("prefer small PRs"), "{}", prompts[0]);
        assert!(!prompts[0].contains("$memories"), "{}", prompts[0]);
    }

    #[test]
    fn planner_prompt_asks_for_the_smallest_plan_and_lists_available_harnesses() {
        let home = tempfile::tempdir().unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let prompt = planner_prompt(
            "fix the bug",
            Path::new("/repo"),
            4,
            &[ProviderId::Codex, ProviderId::Claude],
            &registry,
            ProviderId::Codex,
            None,
        );
        assert!(prompt.contains("smallest number of tasks"), "{prompt}");
        assert!(prompt.contains("exactly one task"), "{prompt}");
        assert!(prompt.contains("codex, claude"), "{prompt}");
        assert!(prompt.contains("Default every task to codex"), "{prompt}");
        assert!(
            prompt.contains("{\"reply\":\"a short answer\"}"),
            "{prompt}"
        );
        let with_context = planner_prompt(
            "what changed?",
            Path::new("/repo"),
            4,
            &[ProviderId::Codex, ProviderId::Claude],
            &registry,
            ProviderId::Codex,
            Some("the previous answer"),
        );
        assert!(
            with_context.contains("Previous turn in this conversation"),
            "{with_context}"
        );
        assert!(
            with_context.contains("the previous answer"),
            "{with_context}"
        );
        assert!(
            with_context.contains("Never start a worker just to answer a question"),
            "{with_context}"
        );
        assert!(prompt.contains("You are Baton's orchestrator"), "{prompt}");
        assert!(prompt.contains("You are Baton's planner"), "{prompt}");
        assert!(
            prompt.contains("take precedence if they conflict"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Never ask a worker to coordinate"),
            "{prompt}"
        );
        assert!(prompt.contains("explicitly names a model"), "{prompt}");
        assert!(
            prompt.contains("role default for the default worker provider"),
            "{prompt}"
        );
        assert!(
            prompt.contains("explicitly names a reasoning effort"),
            "{prompt}"
        );
        assert!(
            prompt.contains("configured ACP agents take an advertised thinking level"),
            "{prompt}"
        );
        assert!(
            prompt.contains("runs a reviewer after each completed worker"),
            "{prompt}"
        );
    }

    #[test]
    fn implementor_role_defaults_fill_matching_tasks_without_overriding_explicit_values() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"implementor":{"provider":"codex","model":"custom-impl","effort":"xhigh"}}}"#,
        )
        .unwrap();
        let path = home.path().join("plan.json");
        std::fs::write(
            &path,
            r#"{"summary":"roles","tasks":[
                {"title":"inherits","provider":"codex","prompt":"one"},
                {"title":"explicit","provider":"codex","model":"explicit","effort":"low","prompt":"two"},
                {"title":"other","provider":"claude","prompt":"three"}
            ]}"#,
        )
        .unwrap();
        let plan = plan(
            "goal",
            home.path(),
            home.path(),
            ProviderId::Codex,
            4,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .unwrap();

        assert_eq!(plan.tasks[0].model.as_deref(), Some("custom-impl"));
        assert_eq!(plan.tasks[0].effort.as_deref(), Some("xhigh"));
        assert_eq!(plan.tasks[1].model.as_deref(), Some("explicit"));
        assert_eq!(plan.tasks[1].effort.as_deref(), Some("low"));
        assert!(plan.tasks[2].model.is_none());
        assert!(plan.tasks[2].effort.is_none());
    }

    #[test]
    fn a_pinned_provider_model_wins_over_a_shipped_role_default() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"codex":"gateway/model"}}"#,
        )
        .unwrap();
        let path = home.path().join("plan.json");
        std::fs::write(
            &path,
            r#"{"summary":"roles","tasks":[
                {"title":"inherits","provider":"codex","prompt":"one"},
                {"title":"other","provider":"claude","prompt":"two"}
            ]}"#,
        )
        .unwrap();
        let plan = plan(
            "goal",
            home.path(),
            home.path(),
            ProviderId::Codex,
            4,
            Some(&path),
            PermissionMode::Default,
            None,
        )
        .unwrap();
        assert_eq!(
            plan.tasks[0].model.as_deref(),
            Some("gateway/model"),
            "a pinned provider model must reach the role on that provider"
        );
        assert!(
            plan.tasks[1].model.is_none(),
            "a task on another harness keeps its own default"
        );
    }

    #[test]
    fn worker_prompt_keeps_the_preamble_before_the_role_and_task() {
        let prompt = worker_prompt("implementor role", "task body");
        let preamble = prompt.find(WORKER_PREAMBLE).unwrap();
        let role = prompt.find("implementor role").unwrap();
        let task = prompt.find("task body").unwrap();
        assert!(preamble < role && role < task, "{prompt}");
        assert!(prompt.starts_with(WORKER_PREAMBLE), "{prompt}");
    }

    #[test]
    fn worker_prompt_names_the_shared_git_stash_hazard() {
        let prompt = worker_prompt("implementor role", "task body");
        assert!(prompt.contains("Every worktree of this repository shares one `git stash`"));
        assert!(prompt.contains("Never run a bare `git stash pop`, `drop`, or `clear`"));
        assert!(prompt.contains("restore your own entry with `git stash apply <sha>`"));
    }

    #[test]
    fn planner_prompt_does_not_rewrite_placeholders_inside_user_role_text() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("roles")).unwrap();
        std::fs::write(
            crate::roles::prompt_path(home.path(), RoleId::Orchestrator),
            "orchestrator MAX GOAL CWD",
        )
        .unwrap();
        std::fs::write(
            crate::roles::prompt_path(home.path(), RoleId::Planner),
            "planner PROVIDERS IMPLEMENTOR_PROVIDER",
        )
        .unwrap();
        let registry = crate::roles::load(home.path()).unwrap();
        let prompt = planner_prompt(
            "fix CWD with MAX PROVIDERS",
            Path::new("/repo"),
            4,
            &[ProviderId::Codex],
            &registry,
            ProviderId::Codex,
            None,
        );
        assert!(prompt.contains("orchestrator MAX GOAL CWD"), "{prompt}");
        assert!(
            prompt.contains("planner PROVIDERS IMPLEMENTOR_PROVIDER"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Goal: fix CWD with MAX PROVIDERS"),
            "{prompt}"
        );
        assert!(prompt.contains("Source repository: /repo"), "{prompt}");
    }

    #[test]
    fn plan_validation_rejects_uninstalled_harnesses() {
        let plan = parse_plan(
            r#"{"tasks":[{"title":"audit","provider":"grok","prompt":"do it"}]}"#,
            4,
        )
        .unwrap();
        let error = validate_plan_providers(
            &plan,
            &[ProviderId::Codex, ProviderId::Claude],
            &std::collections::BTreeMap::new(),
            None,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("not installed"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_dash_leading_prompt_is_placed_after_the_separator() {
        let mut command = Command::new("baton");
        command.arg("exec");
        append_prompt(&mut command, "-fix the failing test");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect();
        assert_eq!(args, vec!["exec", "--", "-fix the failing test"]);
    }

    #[test]
    fn plan_validation_rejects_a_provider_denied_by_policy() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("policy.json");
        std::fs::write(
            &path,
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":["codex"]}}"#,
        )
        .unwrap();
        let policy = crate::policy::load_from(&path).unwrap();
        let plan = parse_plan(
            r#"{"tasks":[{"title":"audit","provider":"claude","prompt":"do it"}]}"#,
            4,
        )
        .unwrap();
        let error = validate_plan_providers(
            &plan,
            &[ProviderId::Codex, ProviderId::Claude],
            &std::collections::BTreeMap::new(),
            Some(&policy),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("policy allows codex"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn parses_fenced_plan_and_caps_tasks() {
        let text = "```json\n{\"summary\":\"split\",\"tasks\":[{\"title\":\"a\",\"provider\":\"codex\",\"prompt\":\"do a\"},{\"title\":\"b\",\"provider\":\"claude\",\"prompt\":\"do b\"}]}\n```";
        let plan = parse_plan(text, 1).unwrap();
        assert_eq!(plan.summary.as_deref(), Some("split"));
        assert_eq!(plan.tasks.len(), 1);
        assert_eq!(plan.tasks[0].provider, "codex");

        let oversized = format!(
            r#"{{"tasks":[{{"title":"huge","provider":"codex","prompt":"{}"}}]}}"#,
            "x".repeat(MAX_TASK_PROMPT_BYTES + 1)
        );
        assert!(parse_plan(&oversized, 4)
            .unwrap_err()
            .to_string()
            .contains("larger than"));
    }

    #[test]
    fn plan_task_model_and_effort_are_trimmed_and_optional() {
        let plan = parse_plan(
            r#"{"tasks":[{"title":"custom","provider":"codex","model":"  custom-model  ","effort":" High ","prompt":"do it"},{"title":"default","provider":"codex","model":"   ","effort":"  ","prompt":"do it too"}]}"#,
            4,
        )
        .unwrap();
        assert_eq!(plan.tasks[0].model.as_deref(), Some("custom-model"));
        assert_eq!(plan.tasks[0].effort.as_deref(), Some("high"));
        assert_eq!(plan.tasks[1].model, None);
        assert_eq!(plan.tasks[1].effort, None);

        let invalid = parse_plan(
            r#"{"tasks":[{"title":"bad","provider":"codex","effort":"high effort","prompt":"do it"}]}"#,
            4,
        )
        .unwrap_err();
        assert!(invalid.to_string().contains("invalid reasoning effort"));

        let unsafe_model = parse_plan(
            r#"{"tasks":[{"title":"bad","provider":"codex","model":"bad model\n--foo","prompt":"do it"}]}"#,
            4,
        )
        .unwrap_err();
        assert!(unsafe_model.to_string().contains("invalid model"));
    }

    #[test]
    fn rejects_an_invalid_provider_name_and_unconfigured_agent() {
        let invalid = r#"{"tasks":[{"title":"a","provider":"not a provider","prompt":"do a"}]}"#;
        assert!(parse_plan(invalid, 4).is_err());

        let unconfigured = parse_plan(
            r#"{"tasks":[{"title":"a","provider":"not-a-provider","prompt":"do a"}]}"#,
            4,
        )
        .unwrap();
        let error = validate_plan_providers(
            &unconfigured,
            &[ProviderId::Codex, ProviderId::Claude],
            &std::collections::BTreeMap::new(),
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("no configured agent"), "{error}");
    }

    #[test]
    fn plan_task_model_and_effort_override_the_worker_command() {
        let plan = r#"{"summary":"model override","tasks":[{"title":"worker","provider":"codex","model":"custom-worker-model","effort":"high","prompt":"do it"}]}"#;
        let (_repo, _home, store, report) = run_fixture(
            plan,
            "printf '%s\n' \"$@\" > worker-args.txt\nprintf '%s\n' \"$BATON_SKILL_DISPATCH_FROM\" > worker-env.txt",
        );
        assert_eq!(report.status, "completed");
        assert_eq!(report.tasks[0].model, "custom-worker-model");
        assert_eq!(report.tasks[0].effort.as_deref(), Some("high"));
        let worktree = report.tasks[0].worktree.as_ref().unwrap();
        let args = std::fs::read_to_string(worktree.path.join("worker-args.txt")).unwrap();
        let lines: Vec<&str> = args.lines().collect();
        let dash = lines
            .iter()
            .rposition(|line| *line == "--")
            .expect("worker command carries a prompt separator");
        let worker_prompt = lines[dash + 1..].join("\n");
        let dispatch_from: usize = std::fs::read_to_string(worktree.path.join("worker-env.txt"))
            .unwrap()
            .trim()
            .parse()
            .expect("the worker carries a dispatch offset");
        assert_eq!(dispatch_from, worker_prompt.len() - "do it".len());
        assert!(
            dispatch_from > 0,
            "the role prefix stays protected: {worker_prompt}"
        );
        assert!(
            !lines.contains(&"--timeout"),
            "a worker command must not impose a wall-clock limit: {args}"
        );
        let model_index = lines
            .iter()
            .position(|line| *line == "-m")
            .expect("worker command carries -m");
        assert_eq!(lines.get(model_index + 1), Some(&"custom-worker-model"));
        let effort_index = lines
            .iter()
            .position(|line| *line == "--effort")
            .expect("worker command carries --effort");
        assert_eq!(lines.get(effort_index + 1), Some(&"high"));

        let stored = report_from_rows(&store, _repo.path(), &report.run_id).unwrap();
        assert_eq!(stored.tasks[0].effort.as_deref(), Some("high"));
        assert_eq!(to_json(&stored)["tasks"][0]["effort"], "high");
    }

    #[test]
    fn a_configured_agent_runs_the_worker_command_under_its_own_name() {
        let plan = r#"{"summary":"agent","tasks":[{"title":"worker","provider":"my-agent","effort":"high","prompt":"do it"}]}"#;
        let (_repo, _home, _store, report) = run_fixture_with_control_and_agents(
            plan,
            "printf '%s\n' \"$@\" > worker-args.txt",
            None,
            None,
            Some(r#"{"my-agent":{"command":"/bin/echo","model":"agent-model"}}"#),
        );
        assert_eq!(report.status, "completed", "{:?}", report.tasks[0].error);
        assert_eq!(report.tasks[0].provider.as_str(), "my-agent");
        let worktree = report.tasks[0].worktree.as_ref().unwrap();
        let args = std::fs::read_to_string(worktree.path.join("worker-args.txt")).unwrap();
        let lines: Vec<&str> = args.lines().collect();
        let provider_index = lines.iter().position(|line| *line == "-p").unwrap();
        assert_eq!(lines.get(provider_index + 1), Some(&"my-agent"));
        let model_index = lines.iter().position(|line| *line == "-m").unwrap();
        assert_eq!(lines.get(model_index + 1), Some(&"agent-model"));
        let effort_index = lines
            .iter()
            .position(|line| *line == "--effort")
            .expect("a configured agent worker carries --effort");
        assert_eq!(lines.get(effort_index + 1), Some(&"high"));
        let thread_index = lines
            .iter()
            .position(|line| *line == "-t")
            .expect("an agent worker gets a pre-created thread");
        let reserved = lines.get(thread_index + 1).expect("a thread id");
        assert_eq!(report.tasks[0].thread_id.as_deref(), Some(*reserved));
    }

    #[test]
    fn a_configured_agent_without_a_model_omits_m_from_the_worker_command() {
        let plan = r#"{"summary":"agent","tasks":[{"title":"worker","provider":"my-agent","prompt":"do it"}]}"#;
        let (_repo, home, _store, report) = run_fixture_with_control_and_agents(
            plan,
            "printf '%s\n' \"$@\" > worker-args.txt",
            None,
            None,
            Some(r#"{"my-agent":{"command":"/bin/echo"}}"#),
        );
        assert_eq!(report.status, "completed", "{:?}", report.tasks[0].error);
        let worktree = report.tasks[0].worktree.as_ref().unwrap();
        let args = std::fs::read_to_string(worktree.path.join("worker-args.txt")).unwrap();
        let lines: Vec<&str> = args.lines().collect();
        assert!(
            !lines.contains(&"-m"),
            "an agent with no model must not get an empty -m: {lines:?}"
        );
        let thread_id = report.tasks[0].thread_id.as_deref().unwrap();
        let thread = BatonStore::open(&home.path().join("baton.sqlite"))
            .unwrap()
            .get_thread(thread_id)
            .unwrap()
            .unwrap();
        assert_eq!(thread.current_model, None);
    }

    #[test]
    fn an_unknown_plan_provider_is_refused_by_name() {
        let plan = r#"{"summary":"agent","tasks":[{"title":"worker","provider":"not-real","prompt":"do it"}]}"#;
        let (_repo, _home, _store, report) =
            run_fixture_with_control_and_agents(plan, "true", None, None, None);
        assert_eq!(report.tasks[0].status, "failed");
        assert!(
            report.tasks[0]
                .error
                .as_deref()
                .unwrap_or("")
                .contains("unknown provider not-real"),
            "{:?}",
            report.tasks[0].error
        );
    }

    #[test]
    fn worker_question_marks_needs_input_and_blocks_integration_until_answered() {
        let plan = r#"{"tasks":[{"title":"question worker","provider":"codex","prompt":"ask before finishing"}]}"#;
        let question = "BATON_QUESTION: approve the worker change?";
        let (repo, _home, store, report) =
            run_fixture_with_worker_text(plan, "printf 'worker change\n' > worker.txt", question);
        assert_eq!(report.status, "needs_input");
        let task = &report.tasks[0];
        assert_eq!(task.status, "needs_input");
        assert!(
            task.commit.is_some(),
            "needs_input still commits worker changes"
        );
        assert_eq!(
            worker_question(task.text.as_deref().unwrap()).as_deref(),
            Some("approve the worker change?")
        );
        assert_eq!(
            to_json(&report)["tasks"][0]["question"],
            "approve the worker change?"
        );
        assert!(render(&report).contains("question: approve the worker change?"));

        let error = integrate(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        assert!(error.to_string().contains("waiting for input"), "{error}");
        let error = open_prs(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        assert!(error.to_string().contains("waiting for input"), "{error}");

        let stored = store
            .list_orchestration_tasks(&report.run_id)
            .unwrap()
            .remove(0);
        store
            .update_orchestration_task_success(&stored.id, Some("answered"), None, false)
            .unwrap();
        store
            .refresh_orchestration_run_status(&report.run_id)
            .unwrap();
        let run = store
            .find_orchestration_runs(&report.run_id)
            .unwrap()
            .into_iter()
            .find(|run| run.id == report.run_id)
            .unwrap();
        assert_eq!(run.status, "completed");
        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert_eq!(integrated.merged.len(), 1);

        let reloaded = report_from_rows(&store, repo.path(), &report.run_id).unwrap();
        let json = to_json(&reloaded);
        assert_eq!(json["status"], "completed");
        assert_eq!(json["goal"], "test worker question");
        assert!(json["tasks"][0]["created_at"].as_str().is_some());
        assert!(
            json["tasks"][0]["merged_at"].as_str().is_some(),
            "the reloaded report keeps the merge marker"
        );
    }

    #[allow(clippy::type_complexity)]
    fn followup_fixture(
        run_id: &str,
        task_status: &str,
        commit: Option<&str>,
        assistant_text: &str,
    ) -> (
        tempfile::TempDir,
        tempfile::TempDir,
        BatonStore,
        crate::store::ThreadRow,
        crate::worktree::WorktreeInfo,
    ) {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("base.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        let repo_root = crate::worktree::repo_root(repo.path()).unwrap();
        let worktree =
            crate::worktree::create(home.path(), &repo_root, run_id, "worker task").unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "worker".to_string(),
                cwd: worktree.path.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("model".to_string()),
            })
            .unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                run_id,
                "goal",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            ))
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: &format!("task-{run_id}"),
                run_id,
                position: 1,
                title: "worker task",
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "prompt",
                worktree_path: Some(&worktree.path.to_string_lossy()),
                branch: Some(&worktree.branch),
                commit_sha: commit,
                thread_id: Some(&thread.id),
                status: task_status,
                text: Some("old answer"),
                error: None,
                created_at: "now",
                finished_at: Some("now"),
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        if commit.is_some() {
            store
                .mark_orchestration_task_merged(&format!("task-{run_id}"), "merged")
                .unwrap();
            store
                .mark_orchestration_task_pr(&format!("task-{run_id}"), "https://example.test/pr/1")
                .unwrap();
        }
        store
            .add_message(
                &thread.id,
                1,
                "assistant",
                Some("codex"),
                None,
                assistant_text,
            )
            .unwrap();
        (repo, home, store, thread, worktree)
    }

    fn task_row(store: &BatonStore, run_id: &str) -> crate::store::OrchestrationTaskRow {
        store
            .orchestration_task_for_thread(
                &store.list_orchestration_tasks(run_id).unwrap()[0]
                    .thread_id
                    .clone()
                    .unwrap(),
            )
            .unwrap()
            .unwrap()
    }

    fn run_status(store: &BatonStore, run_id: &str) -> String {
        store
            .find_orchestration_runs(run_id)
            .unwrap()
            .into_iter()
            .find(|run| run.id == run_id)
            .unwrap()
            .status
    }

    #[test]
    fn a_missing_worker_model_gets_one_actionable_hint() {
        let detail = worker_failure_detail(Some("Unknown model ID: old-model"));
        assert_eq!(
            detail,
            "Unknown model ID: old-model | update the provider CLI or choose a model with /model"
        );
        let already = "model not found | update the provider CLI";
        assert_eq!(worker_failure_detail(Some(already)), already);
    }

    #[test]
    fn a_generic_worker_failure_keeps_its_original_detail() {
        assert_eq!(
            worker_failure_detail(Some("provider exited 1")),
            "provider exited 1"
        );
        assert_eq!(worker_failure_detail(None), "worker turn failed");
        assert_eq!(
            worker_failure_detail(Some("model context window not reported")),
            "model context window not reported"
        );
    }

    #[test]
    fn a_missing_worker_model_reaches_the_report_with_the_hint() {
        let plan = r#"{"tasks":[{"title":"model worker","provider":"codex","prompt":"do it"}]}"#;
        let failure = r#"printf '%s\n' '{"schema_version":1,"thread_id":"fake-thread","ok":false,"phase":"failed","error":"model not found: old-model","text":null}'; exit 1"#;
        let (_repo, _home, _store, report) = run_fixture_with_control(plan, failure, None, None);
        assert_eq!(report.tasks[0].status, "failed");
        let error = report.tasks[0].error.as_deref().unwrap_or("");
        assert!(error.contains("model not found"), "{error}");
        assert!(
            error.contains("update the provider CLI or choose a model with /model"),
            "{error}"
        );
    }

    #[test]
    fn followup_ignores_threads_without_an_orchestration_task() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "plain".to_string(),
                cwd: "/tmp".to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let outcome = record_worker_followup(
            &store,
            std::path::Path::new("/tmp"),
            &thread.id,
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap();
        assert!(outcome.is_none());
    }

    #[test]
    fn followup_question_without_new_work_keeps_merge_markers() {
        let (_repo, home, store, thread, _worktree) = followup_fixture(
            "run-question",
            "needs_input",
            Some("old-commit"),
            "BATON_QUESTION: use green",
        );
        let outcome = record_worker_followup(
            &store,
            home.path(),
            &thread.id,
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, "needs_input");
        assert_eq!(outcome.question.as_deref(), Some("use green"));
        assert!(outcome.commit.is_none());
        let task = task_row(&store, "run-question");
        assert_eq!(task.status, "needs_input");
        assert_eq!(
            worker_question(task.text.as_deref().unwrap()).as_deref(),
            Some("use green")
        );
        assert_eq!(task.commit_sha.as_deref(), Some("old-commit"));
        assert!(task.merged_at.is_some(), "marker survives a no-op answer");
        assert!(task.pr_url.is_some(), "PR marker survives a no-op answer");
        assert_eq!(run_status(&store, "run-question"), "needs_input");
    }

    #[test]
    fn followup_with_new_work_commits_and_completes_the_task() {
        let (_repo, home, store, thread, worktree) = followup_fixture(
            "run-complete",
            "needs_input",
            Some("old-commit"),
            "used green",
        );
        std::fs::write(worktree.path.join("answer.txt"), "green\n").unwrap();
        let outcome = record_worker_followup(
            &store,
            home.path(),
            &thread.id,
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, "completed");
        assert!(outcome.question.is_none());
        let commit = outcome.commit.expect("new work is committed");
        assert_ne!(commit, "old-commit");
        let task = task_row(&store, "run-complete");
        assert_eq!(task.status, "completed");
        assert_eq!(task.commit_sha.as_deref(), Some(commit.as_str()));
        assert_eq!(task.text.as_deref(), Some("used green"));
        assert!(
            task.merged_at.is_none(),
            "new work invalidates the merge marker"
        );
        assert!(task.pr_url.is_none(), "new work invalidates the PR marker");
        assert_eq!(
            task.review_status.as_deref(),
            Some(REVIEW_PENDING),
            "new work must be reviewed again"
        );
        assert_eq!(run_status(&store, "run-complete"), "needs_review");
    }

    #[cfg(unix)]
    #[test]
    fn a_followup_runs_after_implement_before_the_commit() {
        let (_repo, home, store, thread, worktree) = followup_fixture(
            "run-hook-pass",
            "needs_input",
            Some("old-commit"),
            "used green",
        );
        std::fs::write(
            home.path().join("roles.json"),
            r#"{"hooks":{"after_implement":[{"argv":["sh","-c","echo stamped > hook.txt"]}]}}"#,
        )
        .unwrap();
        std::fs::write(worktree.path.join("answer.txt"), "green\n").unwrap();
        let outcome = record_worker_followup(
            &store,
            home.path(),
            &thread.id,
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, "completed", "{:?}", outcome.error);
        let commit = outcome.commit.expect("a commit with the hook output");
        let files = Command::new("git")
            .args(["show", "--name-only", "--format=", &commit])
            .current_dir(&worktree.path)
            .output()
            .unwrap();
        assert!(files.status.success());
        let listed = String::from_utf8_lossy(&files.stdout);
        assert!(listed.contains("hook.txt"), "{listed}");
        assert!(listed.contains("answer.txt"), "{listed}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_followup_after_implement_hook_fails_the_task() {
        let (_repo, home, store, thread, worktree) = followup_fixture(
            "run-hook-fail",
            "needs_input",
            Some("old-commit"),
            "used green",
        );
        std::fs::write(
            home.path().join("roles.json"),
            r#"{"hooks":{"after_implement":[{"argv":["sh","-c","echo blocked >&2; exit 5"]}]}}"#,
        )
        .unwrap();
        std::fs::write(worktree.path.join("answer.txt"), "green\n").unwrap();
        let outcome = record_worker_followup(
            &store,
            home.path(),
            &thread.id,
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, "failed");
        assert!(outcome.commit.is_none());
        assert!(
            outcome
                .error
                .as_deref()
                .unwrap_or("")
                .contains("after_implement"),
            "{:?}",
            outcome.error
        );
        let task = task_row(&store, "run-hook-fail");
        assert_eq!(task.status, "failed");
    }

    #[test]
    fn followup_failure_after_a_commit_does_not_roll_the_task_back() {
        let (_repo, home, store, thread, _worktree) = followup_fixture(
            "run-committed",
            "completed",
            Some("old-commit"),
            "old answer",
        );
        let outcome = record_worker_followup(
            &store,
            home.path(),
            &thread.id,
            false,
            Some("follow-up failed"),
            TurnPhase::Failed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, "completed");
        assert_eq!(outcome.commit.as_deref(), Some("old-commit"));
        assert_eq!(outcome.error.as_deref(), Some("follow-up failed"));
        let task = task_row(&store, "run-committed");
        assert_eq!(task.status, "completed");
        assert_eq!(task.commit_sha.as_deref(), Some("old-commit"));
        assert!(task.error.is_none());
        assert!(task.merged_at.is_some());
        assert!(task.pr_url.is_some());
    }

    #[test]
    fn followup_failure_without_a_commit_marks_the_task_failed() {
        let (_repo, home, store, thread, _worktree) =
            followup_fixture("run-failed", "running", None, "");
        let outcome = record_worker_followup(
            &store,
            home.path(),
            &thread.id,
            false,
            Some("provider crashed"),
            TurnPhase::Failed,
        )
        .unwrap()
        .unwrap();
        assert_eq!(outcome.status, "failed");
        assert!(outcome.commit.is_none());
        let task = task_row(&store, "run-failed");
        assert_eq!(task.status, "failed");
        assert_eq!(task.error.as_deref(), Some("provider crashed"));
        assert_eq!(run_status(&store, "run-failed"), "failed");
    }

    #[test]
    fn unsupported_provider_effort_fails_the_task_with_a_clear_error() {
        let plan = r#"{"tasks":[{"title":"worker","provider":"antigravity","effort":"high","prompt":"do it"}]}"#;
        let (_repo, _home, _store, report) =
            run_fixture(plan, "printf '%s\n' \"$@\" > worker-args.txt");
        assert_eq!(report.status, "failed");
        assert_eq!(report.tasks[0].status, "failed");
        assert!(report.tasks[0].worktree.is_none());
        assert!(report.tasks[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("does not support reasoning effort"));
    }

    fn fake_gh(root: &Path) -> PathBuf {
        let path = root.join("fake-gh");
        let log = root.join("gh.log");
        let script = format!(
            r#"#!/bin/sh
set -eu
LOG='{log}'
printf '%s\n' "$*" >> "$LOG"
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  head=""
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--head" ]; then head="$arg"; fi
    prev="$arg"
  done
  slug=$(printf '%s' "$head" | tr '/' '-')
  printf 'https://github.com/example/repo/pull/%s\n' "$slug"
  exit 0
fi
printf 'unexpected gh args: %s\n' "$*" >&2
exit 1
"#,
            log = log.display()
        );
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn fake_glab(root: &Path) -> PathBuf {
        let path = root.join("fake-glab");
        let log = root.join("glab.log");
        let script = format!(
            r#"#!/bin/sh
set -eu
LOG='{log}'
printf '%s
' "$*" >> "$LOG"
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '%s
' '[]'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "create" ]; then
  branch=""
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--source-branch" ]; then branch="$arg"; fi
    prev="$arg"
  done
  slug=$(printf '%s' "$branch" | tr '/' '-')
  printf 'https://gitlab.com/example/repo/-/merge_requests/%s
' "$slug"
  exit 0
fi
printf 'unexpected glab args: %s
' "$*" >&2
exit 1
"#,
            log = log.display()
        );
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn fake_gh_with_existing_pr(root: &Path, url: &str) -> PathBuf {
        let path = root.join("fake-gh-existing");
        let script = format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{{"url":"{url}"}}]'
  exit 0
fi
printf 'gh should not create a PR when one already exists\n' >&2
exit 1
"#
        );
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn git_at(cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn fake_worker(root: &Path) -> PathBuf {
        let path = root.join("fake-baton");
        std::fs::write(
            &path,
            "#!/bin/sh\ncd \"$2\" || exit 1\nprintf 'edited by worker\\n' > worker-output.txt\nprintf '%s\\n' '{\"schema_version\":1,\"thread_id\":\"fake-thread\",\"ok\":true,\"phase\":\"completed\",\"error\":null,\"text\":\"FAKE_OK\"}'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    /// These fixtures emulate a single harness turn, so the review gate is
    /// turned off unless a test is about the reviewer itself.
    fn no_review(home: &Path) {
        std::fs::write(home.join("roles.json"), r#"{"review":false}"#).unwrap();
    }

    fn worker_script_for_text(dir: &Path, name: &str, body: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        let result = serde_json::json!({
            "schema_version": 1,
            "thread_id": "fake-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": text,
        });
        let json = format!(
            "printf '%s\n' '{}'\n",
            serde_json::to_string(&result).unwrap()
        );
        let script = format!("#!/bin/sh\ncd \"$2\" || exit 1\n{body}\n{json}");
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn worker_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        worker_script_for_text(dir, name, body, "FAKE_OK")
    }

    #[cfg(unix)]
    fn run_setup_fixture(
        config: &str,
        worker_body: &str,
        trusted: bool,
        tasks: usize,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        std::fs::write(repo.path().join(crate::project_config::CONFIG_FILE), config).unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let home = tempfile::tempdir().unwrap();
        no_review(home.path());
        let worker = worker_script(home.path(), "setup-worker", worker_body);
        let plan = serde_json::json!({
            "tasks": (0..tasks)
                .map(|index| serde_json::json!({
                    "title": format!("task {index}"),
                    "provider": "codex",
                    "prompt": format!("work {index}"),
                }))
                .collect::<Vec<_>>(),
        });
        let plan_path = home.path().join("plan.json");
        std::fs::write(&plan_path, serde_json::to_string(&plan).unwrap()).unwrap();
        let store = BatonStore::memory().unwrap();
        if trusted {
            let setup = crate::project_config::read(repo.path()).unwrap();
            let root = crate::worktree::project_identity_root(repo.path())
                .unwrap()
                .to_string_lossy()
                .to_string();
            let event = crate::audit::event(
                crate::audit::LOCAL_CLI_ACTOR,
                "test",
                Some(&root),
                None,
                crate::audit::AuditAction::ProjectTrust,
                &serde_json::json!({ "config_sha256": setup.sha256 }),
            )
            .unwrap();
            store
                .set_project_trust(&root, Some(&setup.sha256), &crate::store::now_iso(), &event)
                .unwrap();
        }
        let report = run_with_worker_bin_and_progress(
            "test worker setup",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            tasks.max(1),
            Some(&plan_path),
            &store,
            Some(&worker),
            None,
            None,
            PermissionMode::Default,
            None,
            None,
            &SourceProfiles::default(),
        )
        .unwrap();
        (repo, home, store, report)
    }

    fn run_fixture_with_worker_text(
        plan: &str,
        worker_body: &str,
        worker_text: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        no_review(home.path());
        let worker =
            worker_script_for_text(home.path(), "question-worker", worker_body, worker_text);
        let plan_path = home.path().join("plan.json");
        std::fs::write(&plan_path, plan).unwrap();
        let store = BatonStore::memory().unwrap();
        let report = run_with_worker_bin_and_progress(
            "test worker question",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            None,
            None,
            PermissionMode::Default,
            None,
            None,
            &SourceProfiles::default(),
        )
        .unwrap();
        (repo, home, store, report)
    }

    fn run_fixture(
        plan: &str,
        worker_body: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        run_fixture_with_progress(plan, worker_body, None)
    }

    fn run_fixture_with_progress(
        plan: &str,
        worker_body: &str,
        progress: Option<&ProgressFn<'_>>,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        run_fixture_with_control(plan, worker_body, progress, None)
    }

    fn run_fixture_with_control(
        plan: &str,
        worker_body: &str,
        progress: Option<&ProgressFn<'_>>,
        cancel: Option<std::sync::Arc<OrchestrationCancel>>,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        run_fixture_with_control_and_agents(plan, worker_body, progress, cancel, None)
    }

    fn run_fixture_with_control_and_agents(
        plan: &str,
        worker_body: &str,
        progress: Option<&ProgressFn<'_>>,
        cancel: Option<std::sync::Arc<OrchestrationCancel>>,
        agents: Option<&str>,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        no_review(home.path());
        if let Some(agents) = agents {
            std::fs::write(
                home.path().join("config.json"),
                format!("{{\"agents\": {agents}}}"),
            )
            .unwrap();
            // A file store lets any worker pre-create its thread, including a
            // configured agent that `exec -t` can now attach to.
            let _ = BatonStore::open(&home.path().join("baton.sqlite"));
        }
        let worker = worker_script(home.path(), "fake-worker", worker_body);
        let plan_path = home.path().join("plan.json");
        std::fs::write(&plan_path, plan).unwrap();
        let store = BatonStore::memory().unwrap();
        let cancel_watcher = cancel.clone().map(|cancel| {
            let home = home.path().to_path_buf();
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while std::time::Instant::now() < deadline {
                    if let Ok(runs) = std::fs::read_dir(home.join("worktrees")) {
                        for run in runs.flatten() {
                            if let Ok(tasks) = std::fs::read_dir(run.path()) {
                                for task in tasks.flatten() {
                                    if task.path().join("worker.pid").is_file() {
                                        cancel.cancel();
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                cancel.cancel();
            })
        });
        let report = run_with_worker_bin_and_progress(
            "test goal",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            progress,
            cancel.as_deref(),
            PermissionMode::Default,
            None,
            None,
            &SourceProfiles::default(),
        )
        .unwrap();
        if let Some(watcher) = cancel_watcher {
            watcher.join().unwrap();
        }
        (repo, home, store, report)
    }

    #[test]
    fn dirty_source_snapshot_reaches_workers_without_entering_the_worker_commit() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        std::fs::write(repo.path().join("b.txt"), "base b\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let base = git(&["rev-parse", "HEAD"]);
        std::fs::write(repo.path().join("a.txt"), "dirty\n").unwrap();
        std::fs::write(repo.path().join("b.txt"), "dirty b\n").unwrap();
        std::fs::write(repo.path().join("source-only.txt"), "source\n").unwrap();

        let home = tempfile::tempdir().unwrap();
        let plan_path = repo.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"snapshot worker","tasks":[{"title":"worker","provider":"codex","prompt":"inspect the snapshot"}]}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        no_review(home.path());
        let worker = worker_script(
            home.path(),
            "snapshot-worker",
            "cp a.txt seen.txt\nprintf 'worker final\\n' > a.txt\nprintf 'worker\\n' > worker.txt",
        );
        let report = run_with_worker_bin(
            "test snapshot",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            PermissionMode::Default,
        )
        .unwrap();
        assert_eq!(report.status, "completed");
        assert!(report.dirty_source);
        let task = &report.tasks[0];
        let worktree = task.worktree.as_ref().unwrap();
        assert_eq!(
            git(&["show", &format!("{}:seen.txt", worktree.branch)]),
            "dirty"
        );
        assert_eq!(
            git(&["show", &format!("{}:worker.txt", worktree.branch)]),
            "worker"
        );
        let source_only = Command::new("git")
            .args(["show", &format!("{}:source-only.txt", worktree.branch)])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            !source_only.status.success(),
            "untouched dirty source files must stay out of the worker branch"
        );
        assert_eq!(
            git(&["show", &format!("{}:a.txt", worktree.branch)]),
            "worker final",
            "a worker edit to a dirty file commits the final content"
        );
        assert_eq!(
            git(&["show", &format!("{}:b.txt", worktree.branch)]),
            "base b",
            "an untouched dirty tracked file stays at the source HEAD content"
        );
        assert_eq!(
            git(&["rev-parse", &format!("{}^", worktree.branch)]),
            base,
            "the worker commit stays directly on the source base"
        );
        let worktree_status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&worktree.path)
            .output()
            .unwrap();
        assert!(
            worktree_status.status.success()
                && String::from_utf8_lossy(&worktree_status.stdout)
                    .trim()
                    .is_empty(),
            "worker worktree is clean after its commit"
        );
        let events = store.list_audit_events(10).unwrap();
        let start = events
            .iter()
            .find(|event| event.action == "orchestration.start")
            .expect("a started run writes its row");
        assert_eq!(start.target.as_deref(), Some(report.run_id.as_str()));
        assert_eq!(start.scope, crate::audit::ORCHESTRATE_SCOPE);
        assert_eq!(start.actor, crate::audit::LOCAL_CLI_ACTOR);
        let settle = events
            .iter()
            .find(|event| {
                event.action == "orchestration.settle"
                    && event.target.as_deref() == Some(report.run_id.as_str())
            })
            .expect("a completed run writes its settle row");
        assert_eq!(settle.target.as_deref(), Some(report.run_id.as_str()));
        assert_eq!(settle.actor, crate::audit::LOCAL_CLI_ACTOR);
        assert_eq!(settle.scope, crate::audit::ADMIN_SCOPE);
        assert_eq!(
            settle.payload_digest,
            crate::audit::payload_digest(&serde_json::json!({
                "run_id": report.run_id,
                "status": "completed",
                "tasks": 1,
                "completed": 1,
                "cancelled": false,
                "needs_input": false,
                "needs_review": false,
            }))
            .unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "dirty\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("b.txt")).unwrap(),
            "dirty b\n"
        );
        assert!(repo.path().join("source-only.txt").exists());
    }

    #[test]
    fn integrates_worker_after_source_commits_snapshot_changes() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        std::fs::write(repo.path().join("b.txt"), "base b\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.path().join("a.txt"), "source dirty\n").unwrap();
        std::fs::write(repo.path().join("b.txt"), "source dirty b\n").unwrap();
        std::fs::write(repo.path().join("source-only.txt"), "source\n").unwrap();

        let home = tempfile::tempdir().unwrap();
        let plan_path = repo.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"snapshot worker","tasks":[{"title":"worker","provider":"codex","prompt":"edit the snapshot"}]}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        no_review(home.path());
        let worker = worker_script(
            home.path(),
            "snapshot-integrator",
            "test \"$(cat b.txt)\" = \"source dirty b\"
printf 'worker final\n' > a.txt
printf 'worker\n' > worker.txt",
        );
        let report = run_with_worker_bin(
            "test snapshot integration",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            PermissionMode::Default,
        )
        .unwrap();
        assert_eq!(report.status, "completed");
        assert!(report.dirty_source);

        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "source snapshot committed"]);

        let stored = report_from_rows(&store, repo.path(), &report.run_id).unwrap();
        assert!(
            stored.tasks[0].snapshot.is_some(),
            "snapshot metadata survives a durable report reload"
        );
        assert!(
            to_json(&stored)["tasks"][0]["snapshot"]["tree"].is_string(),
            "the orchestration JSON exposes the persisted snapshot tree"
        );

        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert!(
            integrated.conflict.is_none(),
            "snapshot-aware integration must not conflict"
        );
        assert_eq!(integrated.merged.len(), 1);
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "worker final\n",
            "the worker edit wins over the unchanged snapshot content"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("b.txt")).unwrap(),
            "source dirty b\n",
            "an untouched snapshot file keeps the source commit's content"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("source-only.txt")).unwrap(),
            "source\n",
            "an untouched snapshot-only file survives integration"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("worker.txt")).unwrap(),
            "worker\n"
        );
    }

    #[test]
    fn snapshot_integration_reports_conflict_without_dirtying_the_source() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.path().join("a.txt"), "source dirty\n").unwrap();

        let home = tempfile::tempdir().unwrap();
        let plan_path = repo.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"snapshot worker","tasks":[{"title":"worker","provider":"codex","prompt":"edit the snapshot"}]}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        no_review(home.path());
        let worker = worker_script(
            home.path(),
            "snapshot-conflict",
            "printf 'worker final\n' > a.txt",
        );
        let report = run_with_worker_bin(
            "test snapshot conflict",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            PermissionMode::Default,
        )
        .unwrap();
        assert_eq!(report.status, "completed");

        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "source snapshot"]);
        std::fs::write(repo.path().join("a.txt"), "source later\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "source later"]);
        let head = git(&["rev-parse", "HEAD"]);

        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert!(integrated.merged.is_empty());
        let conflict = integrated.conflict.expect("both sides changed a.txt");
        assert_eq!(conflict.index, 1);
        assert!(conflict.files.contains(&"a.txt".to_string()));
        assert_eq!(
            git(&["rev-parse", "HEAD"]),
            head,
            "a conflicted snapshot merge does not move the source HEAD"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "source later\n"
        );
        assert_eq!(
            git(&["status", "--porcelain"]),
            "",
            "a conflicted snapshot merge leaves no merge state behind"
        );
    }

    #[test]
    fn panic_fallback_keeps_task_identity_and_position() {
        let fallback = WorkerFallback {
            index: 2,
            title: "second task".to_string(),
            provider: ProviderId::Claude.into(),
            model: "claude-test".to_string(),
            effort: Some("high".to_string()),
            prompt: "do two".to_string(),
        };
        let (index, result) = panicked_worker(&fallback);
        assert_eq!(index, 2, "position survives a panic");
        assert_eq!(result.title, "second task");
        assert_eq!(
            result.provider,
            crate::types::ProviderKey::from(ProviderId::Claude)
        );
        assert_eq!(result.model, "claude-test");
        assert_eq!(result.effort.as_deref(), Some("high"));
        assert_eq!(result.prompt, "do two");
        assert_eq!(result.status, "failed");
        assert!(result.error.as_deref().unwrap().contains("panicked"));
        assert!(result.worktree.is_none());
        assert!(result.commit.is_none());
        assert!(result.thread_id.is_none());
    }

    #[test]
    fn progress_lines_are_readable() {
        let plan = render_progress(&OrchestrationProgress::PlanReady {
            summary: Some("two workers".to_string()),
            tasks: vec![
                PlanTask {
                    title: "a".to_string(),
                    provider: "codex".to_string(),
                    model: None,
                    effort: None,
                    prompt: "a".to_string(),
                    id: None,
                    depends_on: Vec::new(),
                },
                PlanTask {
                    title: "b".to_string(),
                    provider: "claude".to_string(),
                    model: None,
                    effort: None,
                    prompt: "b".to_string(),
                    id: None,
                    depends_on: Vec::new(),
                },
            ],
        });
        assert_eq!(plan, "plan: 2 worker(s) | two workers");
        let started = render_progress(&OrchestrationProgress::WorkerStarted {
            index: 1,
            title: "first".to_string(),
            provider: ProviderId::Codex.into(),
            model: "gpt-test".to_string(),
            worktree: None,
        });
        assert_eq!(started, "[1] running first | codex/gpt-test");
        let finished = render_progress(&OrchestrationProgress::WorkerFinished {
            index: 1,
            title: "first".to_string(),
            status: "completed".to_string(),
            commit: Some("0123456789abcdef".to_string()),
            error: None,
        });
        assert_eq!(finished, "[1] completed first | commit 01234567");
    }

    #[test]
    fn archives_a_finished_run_idempotently_and_refuses_a_running_run() {
        let store = BatonStore::memory().unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "abcdef1234567890",
                "goal",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            ))
            .unwrap();
        store
            .finish_orchestration_run("abcdef1234567890", "completed")
            .unwrap();
        let archived = archive(&store, "abcdef12").unwrap();
        assert_eq!(archived, "abcdef1234567890");
        let runs = store.list_orchestration_runs(10).unwrap();
        assert!(runs[0].archived_at.is_some());
        let first = runs[0].archived_at.clone();
        archive(&store, "abcdef12").unwrap();
        let runs = store.list_orchestration_runs(10).unwrap();
        assert_eq!(
            runs[0].archived_at, first,
            "a second archive keeps the first timestamp"
        );

        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-running",
                "goal",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            ))
            .unwrap();
        let error = archive(&store, "run-running").unwrap_err();
        assert!(error.to_string().contains("still running"), "{error}");
    }

    #[test]
    fn stored_run_reconstructs_a_report() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, _home, store, report) =
            run_fixture(plan, "printf 'edited by worker\n' > worker-output.txt");
        let stored = report_from_rows(&store, repo.path(), &report.run_id).unwrap();
        assert_eq!(stored.run_id, report.run_id);
        assert_eq!(stored.goal, report.goal);
        assert_eq!(stored.status, "completed");
        assert_eq!(stored.tasks.len(), 1);
        assert_eq!(stored.tasks[0].title, "first task");
        assert_eq!(stored.tasks[0].thread_id.as_deref(), Some("fake-thread"));
        assert!(stored.tasks[0].worktree.is_some());
        assert_eq!(stored.dirty_source, report.dirty_source);
    }

    #[test]
    fn cancellation_stops_the_worker_group_and_marks_the_run_cancelled() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"long task","provider":"codex","prompt":"wait"}]}"#;
        let cancel = std::sync::Arc::new(OrchestrationCancel::new());
        let (_repo, _home, store, report) =
            run_fixture_with_control(plan, "echo $$ > worker.pid; sleep 30", None, Some(cancel));
        assert_eq!(report.status, "cancelled");
        assert_eq!(report.tasks[0].status, "cancelled");
        let worktree = report.tasks[0]
            .worktree
            .as_ref()
            .expect("the worker had time to create its worktree");
        let pid: u32 = std::fs::read_to_string(worktree.path.join("worker.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        assert!(!alive, "the worker process group is gone");
        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(tasks[0].status, "cancelled");
        let runs = store.list_orchestration_runs(10).unwrap();
        assert_eq!(runs[0].status, "cancelled");
    }

    #[test]
    fn worker_plan_reaches_the_progress_callback() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let events = std::sync::Mutex::new(Vec::new());
        let progress = |event: OrchestrationProgress| {
            events.lock().unwrap().push(event);
        };
        let body = "printf '%s\\n' '{\"thread_id\":\"fake-thread\",\"ok\":true,\"phase\":\"completed\",\"error\":null,\"text\":\"done\",\"plan\":{\"provider\":\"codex\",\"turn_id\":\"turn-1\",\"explanation\":\"check\",\"entries\":[{\"content\":\"step one\",\"status\":\"in_progress\",\"priority\":\"high\"}]}}'; printf 'edited by worker\\n' > worker-output.txt; exit 0";
        let (_repo, _home, _store, report) =
            run_fixture_with_progress(plan, body, Some(&progress as &ProgressFn<'_>));
        assert_eq!(report.tasks.len(), 1);
        let events = events.into_inner().unwrap();
        let reported = events
            .iter()
            .find_map(|event| match event {
                OrchestrationProgress::WorkerPlanReported {
                    thread_id,
                    provider,
                    plan_id,
                    turn_id,
                    entries,
                    explanation,
                } => Some((
                    thread_id.clone(),
                    *provider,
                    plan_id.clone(),
                    turn_id.clone(),
                    entries.clone(),
                    explanation.clone(),
                )),
                _ => None,
            })
            .expect("worker plan progress");
        assert_eq!(reported.0, "fake-thread");
        assert_eq!(reported.1, ProviderId::Codex);
        assert!(reported.2.is_none());
        assert_eq!(reported.3.as_deref(), Some("turn-1"));
        assert_eq!(reported.4[0].content, "step one");
        assert_eq!(reported.5.as_deref(), Some("check"));
    }

    #[test]
    fn planner_progress_names_each_phase_before_plan_ready() {
        struct ClearOnDrop;
        impl Drop for ClearOnDrop {
            fn drop(&mut self) {
                clear_planner_override();
            }
        }
        let _clear = ClearOnDrop;
        set_planner_override(std::sync::Arc::new(|_prompt: &str| {
            Ok(r#"{"summary":"one","tasks":[{"title":"task","provider":"codex","prompt":"do it"}]}"#
                .to_string())
        }));
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let events = std::sync::Mutex::new(Vec::new());
        let progress = |event: OrchestrationProgress| {
            events.lock().unwrap().push(event);
        };
        let plan = plan_with_progress(
            "ship it",
            cwd.path(),
            home.path(),
            ProviderId::Codex,
            4,
            None,
            PermissionMode::Default,
            None,
            None,
            Some(&progress as &ProgressFn<'_>),
        )
        .unwrap();
        assert_eq!(plan.tasks.len(), 1);
        let phases: Vec<String> = events
            .into_inner()
            .unwrap()
            .into_iter()
            .filter_map(|event| match event {
                OrchestrationProgress::PlannerPhase { status } => Some(status),
                _ => None,
            })
            .collect();
        assert!(phases.iter().any(|phase| phase == "before_plan hooks"));
        assert!(phases.iter().any(|phase| phase == "planner attempt 1"));
        assert!(
            phases
                .iter()
                .any(|phase| phase.contains("plan ready: 1 task")),
            "{phases:?}"
        );
        assert!(phases.iter().any(|phase| phase == "after_plan hooks"));
    }

    #[test]
    fn emits_plan_started_and_finished_progress() {
        let plan = r#"{"summary":"two workers","tasks":[{"title":"first task","provider":"codex","prompt":"do one"},{"title":"second task","provider":"codex","prompt":"do two"}]}"#;
        let events = std::sync::Mutex::new(Vec::new());
        let progress = |event: OrchestrationProgress| {
            events.lock().unwrap().push(event);
        };
        let (_repo, _home, _store, report) = run_fixture_with_progress(
            plan,
            "printf 'edited by worker\n' > worker-output.txt",
            Some(&progress as &ProgressFn<'_>),
        );
        assert_eq!(report.tasks.len(), 2);
        let events = events.into_inner().unwrap();
        let plan_ready = events
            .iter()
            .position(|event| matches!(event, OrchestrationProgress::PlanReady { .. }))
            .expect("a plan-ready event");
        match &events[plan_ready] {
            OrchestrationProgress::PlanReady { tasks, .. } => assert_eq!(tasks.len(), 2),
            other => panic!("the plan-ready event was {other:?}"),
        }
        let first_worker = events
            .iter()
            .position(|event| matches!(event, OrchestrationProgress::WorkerStarted { .. }))
            .expect("a worker-started event");
        assert!(
            plan_ready < first_worker,
            "the plan must be ready before a worker starts"
        );
        let started: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                OrchestrationProgress::WorkerStarted { index, .. } => Some(*index),
                _ => None,
            })
            .collect();
        let finished: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                OrchestrationProgress::WorkerFinished { index, status, .. }
                    if status == "completed" =>
                {
                    Some(*index)
                }
                _ => None,
            })
            .collect();
        assert_eq!(started.len(), 2);
        assert!(started.contains(&1) && started.contains(&2));
        assert_eq!(finished.len(), 2);
        assert!(finished.contains(&1) && finished.contains(&2));
    }

    #[test]
    fn integrates_worker_branches_with_selection_and_idempotency() {
        let plan = r#"{"summary":"two workers","tasks":[{"title":"first task","provider":"codex","prompt":"do one"},{"title":"second task","provider":"codex","prompt":"do two"}]}"#;
        let (repo, _home, store, report) =
            run_fixture(plan, "printf 'edited by worker\\n' > worker-output.txt");
        assert_eq!(report.tasks.len(), 2);

        let selected = integrate(&store, repo.path(), &report.run_id, &[2]).unwrap();
        assert!(selected.conflict.is_none());
        assert_eq!(selected.merged.len(), 1);
        assert_eq!(selected.merged[0].index, 2);

        let rest = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert!(rest.conflict.is_none());
        assert_eq!(rest.merged.len(), 1);
        assert_eq!(rest.merged[0].index, 1);
        assert_eq!(rest.skipped.len(), 1);
        assert_eq!(rest.skipped[0].reason, "already merged");
        assert_eq!(
            std::fs::read_to_string(repo.path().join("worker-output.txt")).unwrap(),
            "edited by worker\n"
        );

        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert!(tasks.iter().all(|task| task.merged_at.is_some()));

        let again = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert!(again.merged.is_empty());
        assert_eq!(again.skipped.len(), 2);
    }

    #[test]
    fn a_moved_worker_branch_is_not_integrated_or_shipped() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, home, store, report) = run_fixture(plan, "printf 'one\n' > one.txt");
        let task = store
            .list_orchestration_tasks(&report.run_id)
            .unwrap()
            .remove(0);
        let worktree = PathBuf::from(task.worktree_path.clone().expect("worktree"));
        let branch = task.branch.clone().expect("branch");
        std::fs::write(worktree.join("after-review.txt"), "unreviewed\n").unwrap();
        git_at(&worktree, &["add", "after-review.txt"]);
        git_at(&worktree, &["commit", "-qm", "unreviewed change"]);
        let moved = git_at(&worktree, &["rev-parse", "HEAD"]);
        assert_ne!(Some(moved.as_str()), task.commit_sha.as_deref());

        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert!(integrated.merged.is_empty());
        assert_eq!(integrated.skipped.len(), 1);
        assert!(
            integrated.skipped[0]
                .reason
                .contains("moved after its commit was recorded"),
            "{:?}",
            integrated.skipped
        );

        let remote = home.path().join("remote.git");
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap()
            .success());
        git_at(
            repo.path(),
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        let gh = fake_gh(home.path());
        let shipped =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh)).unwrap();
        assert!(shipped.opened.is_empty());
        assert_eq!(shipped.skipped.len(), 1);
        assert!(
            shipped.skipped[0]
                .reason
                .contains("moved after its commit was recorded"),
            "{:?}",
            shipped.skipped
        );
        assert!(
            !home.path().join("gh.log").exists()
                || !std::fs::read_to_string(home.path().join("gh.log"))
                    .unwrap()
                    .contains("pr create"),
            "a moved branch must not reach the forge"
        );
        assert!(
            git_at(
                repo.path(),
                &["ls-remote", "--heads", &remote.to_string_lossy(), &branch]
            )
            .is_empty(),
            "a moved branch must not be pushed"
        );
    }

    #[test]
    fn a_cancelled_or_running_run_is_not_integrated_or_shipped() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, home, store, report) = run_fixture(plan, "printf 'one\n' > one.txt");
        let remote = home.path().join("remote.git");
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap()
            .success());
        git_at(
            repo.path(),
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        let gh = fake_gh(home.path());
        let branch = store
            .list_orchestration_tasks(&report.run_id)
            .unwrap()
            .remove(0)
            .branch
            .expect("branch");

        store
            .finish_orchestration_run(&report.run_id, "cancelled")
            .unwrap();
        let error = integrate(&store, repo.path(), &report.run_id, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("is cancelled"), "{error}");
        let error = open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh))
            .unwrap_err()
            .to_string();
        assert!(error.contains("is cancelled"), "{error}");

        store
            .finish_orchestration_run(&report.run_id, "running")
            .unwrap();
        let error = integrate(&store, repo.path(), &report.run_id, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("still running"), "{error}");
        let error = open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh))
            .unwrap_err()
            .to_string();
        assert!(error.contains("still running"), "{error}");

        let task = store
            .list_orchestration_tasks(&report.run_id)
            .unwrap()
            .remove(0);
        assert!(task.merged_at.is_none(), "no merge may be recorded");
        assert!(task.pr_url.is_none(), "no pull request may be recorded");
        assert!(
            !home.path().join("gh.log").exists()
                || !std::fs::read_to_string(home.path().join("gh.log"))
                    .unwrap()
                    .contains("pr create"),
            "a refused run must not reach the forge"
        );
        assert!(
            git_at(
                repo.path(),
                &["ls-remote", "--heads", &remote.to_string_lossy(), &branch]
            )
            .is_empty(),
            "a refused run must not push"
        );
    }

    #[test]
    fn aborts_on_conflict_and_records_which_task_stopped() {
        let plan = r#"{"summary":"two workers","tasks":[{"title":"first task","provider":"codex","prompt":"do one"},{"title":"second task","provider":"codex","prompt":"do two"}]}"#;
        let body = "if [ \"$(basename \"$PWD\")\" = \"second-task\" ]; then printf 'two\\n' > worker-output.txt; else printf 'one\\n' > worker-output.txt; fi";
        let (repo, _home, store, report) = run_fixture(plan, body);

        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert_eq!(integrated.merged.len(), 1);
        let conflict = integrated.conflict.expect("second merge conflicts");
        assert_eq!(conflict.index, 2);
        assert!(conflict.files.contains(&"worker-output.txt".to_string()));
        assert_eq!(
            std::fs::read_to_string(repo.path().join("worker-output.txt")).unwrap(),
            "one\n",
            "the successful merge stays and the conflicted merge is aborted"
        );
        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&status.stdout).trim().is_empty(),
            "merge --abort leaves a clean source checkout"
        );
        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert!(tasks[0].merged_at.is_some());
        assert!(tasks[1].merged_at.is_none());
    }

    #[test]
    fn refuses_to_integrate_into_a_dirty_source() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, _home, store, report) =
            run_fixture(plan, "printf 'edited by worker\\n' > worker-output.txt");
        std::fs::write(repo.path().join("dirty.txt"), "uncommitted\n").unwrap();
        let error = integrate(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        assert!(
            error.to_string().contains("uncommitted changes"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn runs_plan_in_isolated_worktrees_and_records_rows() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        no_review(home.path());
        let plan_path = repo.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"one worker","tasks":[{"title":"worker one","provider":"codex","prompt":"do it"}]}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let worker = fake_worker(repo.path());
        let report = run_with_worker_bin(
            "test goal",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            PermissionMode::Default,
        )
        .unwrap();
        assert_eq!(report.status, "completed");
        assert_eq!(report.coordinator_provider, ProviderId::Codex);
        assert_eq!(report.coordinator_model, "test-model");
        assert_eq!(report.tasks.len(), 1);
        assert_eq!(report.tasks[0].model, "gpt-6.2-sol");
        assert_eq!(report.tasks[0].text.as_deref(), Some("FAKE_OK"));
        assert!(report.tasks[0].worktree.as_ref().unwrap().path.is_dir());
        assert_eq!(store.list_orchestration_runs(10).unwrap().len(), 1);
        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, "completed");
        assert_eq!(tasks[0].thread_id.as_deref(), Some("fake-thread"));
        let commit = report.tasks[0]
            .commit
            .as_ref()
            .expect("worker changes are committed");
        assert_eq!(commit.len(), 40);
        assert_eq!(tasks[0].commit_sha.as_deref(), Some(commit.as_str()));
        let worktree = report.tasks[0].worktree.as_ref().unwrap();
        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&worktree.path)
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&status.stdout).trim().is_empty(),
            "worker changes are committed and the worktree is clean"
        );
        let log = Command::new("git")
            .args(["log", "-1", "--pretty=%s"])
            .current_dir(&worktree.path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).trim(),
            "baton worker: worker one"
        );
        assert!(worktree.path.join("worker-output.txt").is_file());
    }
    #[test]
    fn ships_completed_worker_branches_idempotently() {
        let plan = r#"{"summary":"two workers","tasks":[{"title":"first task","provider":"codex","prompt":"do one"},{"title":"second task","provider":"codex","prompt":"do two"}]}"#;
        let body = "if [ \"$(basename \"$PWD\")\" = \"first-task\" ]; then printf 'one\\n' > one.txt; else printf 'two\\n' > two.txt; fi";
        let (repo, home, store, report) = run_fixture(plan, body);
        assert_eq!(report.tasks.len(), 2);
        assert!(
            report
                .tasks
                .iter()
                .all(|task| task.status == "completed" && task.commit.is_some()),
            "both workers must complete with commits: {:#?}",
            report.tasks
        );

        let remote = home.path().join("remote.git");
        let init = Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap();
        assert!(init.success());
        git_at(
            repo.path(),
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        let gh = fake_gh(home.path());
        let short_run = &report.run_id[..8];

        let shipped = open_prs_with_gh(&store, repo.path(), short_run, &[], Some(&gh)).unwrap();
        assert_eq!(ship_status(&shipped), "done");
        assert_eq!(
            shipped.opened.len(),
            2,
            "both worker branches open a PR: opened={:?} skipped={:?} failed={:?}",
            shipped.opened,
            shipped.skipped,
            shipped.failed
        );
        assert_eq!(shipped.remote, "origin");
        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert!(tasks.iter().all(|task| task.pr_url.is_some()));
        for task in &tasks {
            let branch = task.branch.as_deref().unwrap();
            let remote_head = git_at(
                repo.path(),
                &[
                    "ls-remote",
                    "--heads",
                    remote.to_string_lossy().as_ref(),
                    branch,
                ],
            );
            assert!(
                !remote_head.is_empty(),
                "branch {branch} reached the remote"
            );
        }
        let log = std::fs::read_to_string(home.path().join("gh.log")).unwrap();
        assert_eq!(
            log.lines()
                .filter(|line| line.contains("pr create"))
                .count(),
            2,
            "one PR create per eligible worker: {log}"
        );
        assert!(
            log.contains("--base"),
            "the current branch is the PR base: {log}"
        );

        let again = open_prs_with_gh(&store, repo.path(), short_run, &[], Some(&gh)).unwrap();
        assert!(again.opened.is_empty());
        assert_eq!(again.skipped.len(), 2);
        assert!(
            again
                .skipped
                .iter()
                .all(|task| task.reason.contains("PR already recorded")),
            "retry is idempotent: {:?}",
            again.skipped
        );
        let log = std::fs::read_to_string(home.path().join("gh.log")).unwrap();
        assert_eq!(
            log.lines()
                .filter(|line| line.contains("pr create"))
                .count(),
            2,
            "a retry must not create duplicate PRs"
        );
    }

    #[test]
    fn ships_a_completed_worker_branch_to_gitlab() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let body = "printf 'one\n' > one.txt";
        let (repo, home, store, report) = run_fixture(plan, body);
        assert_eq!(report.tasks.len(), 1);
        assert_eq!(report.tasks[0].status, "completed");

        let remote = home.path().join("remote.git");
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap()
            .success());
        git_at(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://gitlab.com/example/repo.git",
            ],
        );
        // Keep the configured URL on GitLab while sends reach the local bare
        // repository, so the test proves forge detection rather than an
        // injected override.
        git_at(
            repo.path(),
            &[
                "config",
                &format!("url.{}.insteadOf", remote.to_string_lossy()),
                "https://gitlab.com/example/repo.git",
            ],
        );
        let gh = fake_gh(home.path());
        let glab = fake_glab(home.path());
        let short_run = &report.run_id[..8];

        let shipped = open_prs_with_binaries(
            &store,
            repo.path(),
            short_run,
            &[],
            Some(&gh),
            Some(&glab),
            None,
        )
        .unwrap();
        assert_eq!(
            shipped.opened.len(),
            1,
            "the worker branch opens a merge request: opened={:?} skipped={:?} failed={:?}",
            shipped.opened,
            shipped.skipped,
            shipped.failed
        );
        assert!(
            shipped.opened[0]
                .pr_url
                .starts_with("https://gitlab.com/example/repo/-/merge_requests/"),
            "the recorded URL is a merge request: {}",
            shipped.opened[0].pr_url
        );
        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert!(tasks[0]
            .pr_url
            .as_deref()
            .is_some_and(|url| url.contains("merge_requests")));

        let log = std::fs::read_to_string(home.path().join("glab.log")).unwrap();
        assert!(log.contains("mr create"), "glab creates the request: {log}");
        assert!(
            log.contains("--source-branch"),
            "the worker branch is the source: {log}"
        );
        assert!(
            log.contains("--target-branch"),
            "the checked-out branch is the target: {log}"
        );
        let gh_log = std::fs::read_to_string(home.path().join("gh.log")).unwrap_or_default();
        assert!(
            !gh_log.contains("pr create"),
            "a GitLab origin must not call the GitHub CLI: {gh_log}"
        );
    }

    #[test]
    fn ship_skips_failed_and_changeless_workers() {
        let plan = r#"{"summary":"three workers","tasks":[{"title":"first task","provider":"codex","prompt":"do one"},{"title":"second task","provider":"codex","prompt":"do two"},{"title":"third task","provider":"codex","prompt":"do three"}]}"#;
        let body = "name=$(basename \"$PWD\"); if [ \"$name\" = \"third-task\" ]; then exit 1; fi; if [ \"$name\" = \"first-task\" ]; then printf 'one\\n' > one.txt; fi";
        let (repo, home, store, report) = run_fixture(plan, body);
        let remote = home.path().join("remote.git");
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap()
            .success());
        git_at(
            repo.path(),
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        let gh = fake_gh(home.path());
        let shipped =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh)).unwrap();
        assert_eq!(shipped.opened.len(), 1);
        assert_eq!(shipped.skipped.len(), 2);
        assert!(
            shipped
                .skipped
                .iter()
                .any(|task| task.reason == "worker produced no commit"),
            "a completed worker with no changes is not shippable: {:?}",
            shipped.skipped
        );
        assert!(
            shipped
                .skipped
                .iter()
                .any(|task| task.reason == "worker status is failed"),
            "a failed worker is not shippable: {:?}",
            shipped.skipped
        );
    }

    #[test]
    fn ship_reports_a_missing_branch_and_rejects_a_bad_selection() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, home, store, report) = run_fixture(plan, "printf 'one\\n' > one.txt");
        let remote = home.path().join("remote.git");
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap()
            .success());
        git_at(
            repo.path(),
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        let task = store
            .list_orchestration_tasks(&report.run_id)
            .unwrap()
            .remove(0);
        let branch = task.branch.clone().unwrap();
        let worktree = task.worktree_path.clone().unwrap();
        assert!(Command::new("git")
            .args(["worktree", "remove", "--force", &worktree])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["branch", "-D", &branch])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
        let gh = fake_gh(home.path());
        let shipped =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh)).unwrap();
        assert!(shipped.opened.is_empty());
        assert_eq!(shipped.skipped.len(), 1);
        assert!(shipped.skipped[0].reason.contains("no longer exists"));
        let error =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[2], Some(&gh)).unwrap_err();
        assert!(error.to_string().contains("out of range"), "{error}");
    }

    #[test]
    fn ship_links_an_existing_pr_instead_of_creating_a_duplicate() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, home, store, report) = run_fixture(plan, "printf 'one\n' > one.txt");
        let remote = home.path().join("remote.git");
        assert!(Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&remote)
            .status()
            .unwrap()
            .success());
        git_at(
            repo.path(),
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        let existing = "https://github.com/example/repo/pull/9";
        let gh = fake_gh_with_existing_pr(home.path(), existing);
        let shipped =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh)).unwrap();
        assert!(shipped.opened.is_empty());
        assert_eq!(shipped.skipped.len(), 1);
        assert!(
            shipped.skipped[0].reason.contains(existing),
            "linked PR is reported: {:?}",
            shipped.skipped
        );
        let tasks = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(tasks[0].pr_url.as_deref(), Some(existing));
    }

    #[test]
    fn ship_requires_a_remote() {
        let plan = r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do one"}]}"#;
        let (repo, home, store, report) = run_fixture(plan, "printf 'one\\n' > one.txt");
        let gh = fake_gh(home.path());
        let error =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh)).unwrap_err();
        assert!(error.to_string().contains("no git remote"), "{error}");
    }

    #[test]
    fn review_verdicts_fail_closed() {
        let cases = [
            ("APPROVE", REVIEW_APPROVE),
            ("approve", REVIEW_APPROVE),
            ("Verdict: APPROVE", REVIEW_APPROVE),
            ("REQUEST_CHANGES", REVIEW_REQUEST_CHANGES),
            (
                "request changes: the error path is untested",
                REVIEW_REQUEST_CHANGES,
            ),
            ("Looks good overall\nAPPROVE\n", REVIEW_APPROVE),
            ("APPROVE\nREQUEST_CHANGES", REVIEW_REQUEST_CHANGES),
            ("REQUEST_CHANGES\nAPPROVE", REVIEW_REQUEST_CHANGES),
            (
                "Verdict: APPROVE\nVerdict: REQUEST_CHANGES",
                REVIEW_REQUEST_CHANGES,
            ),
            ("APPROVE\nAPPROVE", REVIEW_REQUEST_CHANGES),
            ("I cannot approve this diff", REVIEW_REQUEST_CHANGES),
            ("APPROVES nothing", REVIEW_REQUEST_CHANGES),
            ("", REVIEW_REQUEST_CHANGES),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_review_verdict(text), expected, "{text:?}");
        }
    }

    #[test]
    fn reviewer_prompt_carries_the_task_instructions() {
        let home = tempfile::tempdir().unwrap();
        let reviewer = crate::roles::load(home.path())
            .unwrap()
            .get(RoleId::Reviewer)
            .clone();
        let mut task = answer_task("first task", "completed");
        task.prompt = "change the parser and add a regression test".to_string();
        task.text = Some("worker report".to_string());
        task.commit = Some("abcdef123456".to_string());
        let prompt = reviewer_prompt(
            &reviewer,
            &task,
            "diff --git a/src/parser.rs",
            Some("abcdef1234567890"),
        );
        assert!(
            prompt.contains("Task instructions:\nchange the parser and add a regression test"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Check the diff against the task instructions"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Changes: the full worker branch since abcdef123456"),
            "{prompt}"
        );
    }

    #[test]
    fn reviewer_prompt_carries_previous_findings() {
        let home = tempfile::tempdir().unwrap();
        let reviewer = crate::roles::load(home.path())
            .unwrap()
            .get(RoleId::Reviewer)
            .clone();
        let mut task = answer_task("first task", "completed");
        task.prompt = "fix the parser".to_string();
        task.commit = Some("abcdef123456".to_string());
        task.review_status = Some(REVIEW_PENDING.to_string());
        task.review_text = Some("REQUEST_CHANGES\nThe error path is still untested.".to_string());
        let prompt = reviewer_prompt(
            &reviewer,
            &task,
            "diff --git a/src/parser.rs",
            Some("abcdef1234567890"),
        );
        assert!(
            prompt.contains("Previous reviewer findings:\nREQUEST_CHANGES"),
            "{prompt}"
        );
        assert!(
            prompt.contains("The error path is still untested."),
            "{prompt}"
        );
    }

    #[test]
    fn review_diff_reads_the_whole_branch() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("base.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let base = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "-b", "worker"]);
        std::fs::write(repo.path().join("first.txt"), "first\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        std::fs::write(repo.path().join("second.txt"), "second\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "second"]);
        let head = git(&["rev-parse", "HEAD"]);

        let diff = review_diff(repo.path(), &head, Some(&base)).unwrap();
        assert!(diff.contains("first.txt"), "{diff}");
        assert!(diff.contains("second.txt"), "{diff}");

        let latest = review_diff(repo.path(), &head, None).unwrap();
        assert!(latest.contains("second.txt"), "{latest}");
        assert!(!latest.contains("first.txt"), "{latest}");
    }

    #[cfg(unix)]
    #[test]
    fn review_task_sends_the_full_branch_diff_and_prior_findings() {
        use std::os::unix::fs::PermissionsExt;
        let repo = tempfile::tempdir().unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(repo.path(), &["init", "-q"]);
        git(repo.path(), &["config", "user.email", "test@test"]);
        git(repo.path(), &["config", "user.name", "test"]);
        std::fs::write(repo.path().join("base.txt"), "base\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "init"]);
        let base = git(repo.path(), &["rev-parse", "HEAD"]);
        let worktree = repo.path().join("worker");
        git(
            repo.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "baton/test/worker",
                &worktree.to_string_lossy(),
                "HEAD",
            ],
        );
        std::fs::write(worktree.join("first.txt"), "first\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-q", "-m", "first"]);
        std::fs::write(worktree.join("second.txt"), "second\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-q", "-m", "second"]);
        let head = git(&worktree, &["rev-parse", "HEAD"]);

        let home = tempfile::tempdir().unwrap();
        let captured = home.path().join("reviewer-args.txt");
        let harness = home.path().join("review-harness");
        let json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "review-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": "APPROVE",
        });
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > {captured}\nprintf '%s\\n' '{json}'\n",
            captured = captured.display()
        );
        std::fs::write(&harness, script).unwrap();
        std::fs::set_permissions(&harness, std::fs::Permissions::from_mode(0o755)).unwrap();
        let reviewer = crate::roles::load(home.path())
            .unwrap()
            .get(RoleId::Reviewer)
            .clone();
        let task = WorkerResult {
            id: "task-1".to_string(),
            title: "first task".to_string(),
            provider: ProviderId::Codex.into(),
            model: "test-model".to_string(),
            effort: None,
            prompt: "change both files".to_string(),
            worktree: Some(crate::worktree::WorktreeInfo {
                repo_root: repo.path().to_path_buf(),
                path: worktree.clone(),
                branch: "baton/test/worker".to_string(),
                base_ref: base.clone(),
                shared_paths: Vec::new(),
            }),
            snapshot: None,
            commit: Some(head.clone()),
            thread_id: None,
            status: "completed".to_string(),
            text: Some("worker report".to_string()),
            error: None,
            review_status: Some(REVIEW_PENDING.to_string()),
            review_text: Some("REQUEST_CHANGES\nfirst.txt was missing.".to_string()),
            reviewed_at: None,
            pr_url: None,
            merged_at: None,
            created_at: "2026-12-10T00:00:00Z".to_string(),
            finished_at: "2026-12-10T00:00:01Z".to_string(),
        };
        let outcome = review_task(
            &task,
            home.path(),
            repo.path(),
            &reviewer,
            &harness,
            None,
            PermissionMode::Default,
            None,
            &SourceProfiles::default(),
        );
        assert_eq!(outcome.status, REVIEW_APPROVE, "{:?}", outcome);
        let captured = std::fs::read_to_string(&captured).unwrap();
        assert!(captured.contains("first.txt"), "{captured}");
        assert!(captured.contains("second.txt"), "{captured}");
        assert!(
            captured.contains(&format!(
                "Changes: the full worker branch since {}",
                &base[..12.min(base.len())]
            )),
            "{captured}"
        );
        assert!(
            captured.contains("Previous reviewer findings:\nREQUEST_CHANGES"),
            "{captured}"
        );
    }

    #[cfg(unix)]
    fn review_fixture(
        roles: Option<&str>,
        reviewer_text: &str,
        reviewer_marker: bool,
    ) -> (tempfile::TempDir, tempfile::TempDir, BatonStore, RunReport) {
        use std::os::unix::fs::PermissionsExt;
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = tempfile::tempdir().unwrap();
        let plan_path = home.path().join("plan.json");
        std::fs::write(
            &plan_path,
            r#"{"summary":"one worker","tasks":[{"title":"first task","provider":"codex","prompt":"do the work"}]}"#,
        )
        .unwrap();
        if let Some(roles) = roles {
            std::fs::write(home.path().join("roles.json"), roles).unwrap();
        }
        let worker_json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "worker-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": "worker done",
        });
        let review_json = serde_json::json!({
            "schema_version": 1,
            "thread_id": "review-thread",
            "ok": true,
            "phase": "completed",
            "error": null,
            "text": reviewer_text,
        });
        let marker = if reviewer_marker {
            "touch \"$BATON_HOME/review-ran.txt\"\n"
        } else {
            ""
        };
        let script = format!(
            "#!/bin/sh\nset -eu\ncd \"$2\" || exit 1\nif [ \"${{BATON_ROLE:-}}\" = reviewer ]; then\n  printf '%s\\n' \"$@\" > \"$BATON_HOME/reviewer-args.txt\"\n{marker}  printf '%s\\n' '{review_json}'\nelse\n  printf 'work\\n' > worker.txt\n  printf '%s\\n' '{worker_json}'\nfi\n"
        );
        let worker = home.path().join("review-harness");
        std::fs::write(&worker, script).unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = BatonStore::memory().unwrap();
        let report = run_with_worker_bin(
            "review fixture",
            repo.path(),
            home.path(),
            ProviderId::Codex,
            "test-model",
            4,
            Some(&plan_path),
            &store,
            Some(&worker),
            PermissionMode::Default,
        )
        .unwrap();
        (repo, home, store, report)
    }

    #[cfg(unix)]
    #[test]
    fn a_reviewer_approval_completes_the_run_and_integration() {
        let (repo, _home, store, report) = review_fixture(None, "APPROVE", false);
        assert_eq!(report.status, "completed");
        let task = &report.tasks[0];
        assert_eq!(task.review_status.as_deref(), Some(REVIEW_APPROVE));
        assert_eq!(task.review_text.as_deref(), Some("APPROVE"));
        let rows = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(rows[0].review_status.as_deref(), Some(REVIEW_APPROVE));
        assert!(rows[0].reviewed_at.is_some());
        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert_eq!(integrated.merged.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn request_changes_blocks_integration_and_shipping() {
        let (repo, home, store, report) =
            review_fixture(None, "REQUEST_CHANGES\nThe error path is untested.", false);
        assert_eq!(report.status, "needs_review");
        assert_eq!(
            report.tasks[0].review_status.as_deref(),
            Some(REVIEW_REQUEST_CHANGES)
        );
        let error = integrate(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        let error = error.to_string();
        assert!(error.contains("review did not approve"), "{error}");
        assert!(error.contains("first task"), "{error}");
        let gh = fake_gh(home.path());
        let error =
            open_prs_with_gh(&store, repo.path(), &report.run_id, &[], Some(&gh)).unwrap_err();
        assert!(
            error.to_string().contains("review did not approve"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn reviewer_uses_the_provider_default_model() {
        let (repo, home, store, report) = review_fixture(None, "APPROVE", false);
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"codex":"gateway/review-model"}}"#,
        )
        .unwrap();
        let harness = home.path().join("review-harness");
        let refreshed = review_run_with_bin(
            &store,
            home.path(),
            repo.path(),
            &report.run_id,
            &[],
            None,
            Some(&harness),
        )
        .unwrap();
        assert_eq!(
            refreshed.tasks[0].review_status.as_deref(),
            Some(REVIEW_APPROVE)
        );
        let args = std::fs::read_to_string(home.path().join("reviewer-args.txt")).unwrap();
        let lines: Vec<&str> = args.lines().collect();
        let model = lines
            .iter()
            .position(|line| *line == "-m")
            .and_then(|index| lines.get(index + 1))
            .copied();
        assert_eq!(model, Some("gateway/review-model"), "{args}");
    }

    #[cfg(unix)]
    #[test]
    fn a_repeated_review_verdict_fails_closed() {
        let (repo, _home, store, report) = review_fixture(None, "APPROVE\nREQUEST_CHANGES", false);
        assert_eq!(report.status, "needs_review");
        assert_eq!(
            report.tasks[0].review_status.as_deref(),
            Some(REVIEW_REQUEST_CHANGES)
        );
        let error = integrate(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        assert!(
            error.to_string().contains("review did not approve"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_followup_commit_stays_pending_until_the_reviewer_reads_it() {
        let (repo, home, store, report) = review_fixture(None, "APPROVE", false);
        let worktree = report.tasks[0].worktree.clone().expect("worktree");
        std::fs::write(worktree.path.join("followup.txt"), "new work\n").unwrap();
        let outcome = record_worker_followup(
            &store,
            home.path(),
            "worker-thread",
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .expect("a follow-up for the worker thread");
        assert_eq!(outcome.status, "completed");
        let rows = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(rows[0].review_status.as_deref(), Some(REVIEW_PENDING));
        let error = integrate(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        let error = error.to_string();
        assert!(error.contains("review did not approve"), "{error}");
        assert!(error.contains("first task"), "{error}");

        let harness = home.path().join("review-harness");
        let refreshed = review_run_with_bin(
            &store,
            home.path(),
            repo.path(),
            &report.run_id,
            &[],
            None,
            Some(&harness),
        )
        .unwrap();
        assert_eq!(
            refreshed.tasks[0].review_status.as_deref(),
            Some(REVIEW_APPROVE)
        );
        assert_eq!(refreshed.status, "completed");
        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert_eq!(integrated.merged.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn auto_review_followup_approves_a_pending_task() {
        let (repo, home, store, report) = review_fixture(None, "APPROVE", false);
        let worktree = report.tasks[0].worktree.clone().expect("worktree");
        std::fs::write(worktree.path.join("followup.txt"), "new work\n").unwrap();
        let outcome = record_worker_followup(
            &store,
            home.path(),
            "worker-thread",
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .expect("follow-up outcome");
        let harness = home.path().join("review-harness");
        let review = auto_review_followup_with_bin(
            &store,
            home.path(),
            repo.path(),
            &outcome,
            None,
            Some(&harness),
        )
        .unwrap()
        .expect("auto review runs");
        assert_eq!(review.status, REVIEW_APPROVE);
        assert_eq!(review.task_id, report.tasks[0].id);
        assert_eq!(review.run_id, report.run_id);
        let rows = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(rows[0].review_status.as_deref(), Some(REVIEW_APPROVE));

        let mut missing = outcome.clone();
        missing.task_id = "missing-task".to_string();
        let none = auto_review_followup_with_bin(
            &store,
            home.path(),
            repo.path(),
            &missing,
            None,
            Some(&harness),
        )
        .unwrap();
        assert!(none.is_none(), "an unknown task does not start a review");
    }

    #[cfg(unix)]
    #[test]
    fn auto_review_followup_honors_the_review_setting() {
        let (repo, home, store, report) =
            review_fixture(Some(r#"{"review":false}"#), "APPROVE", false);
        let worktree = report.tasks[0].worktree.clone().expect("worktree");
        std::fs::write(worktree.path.join("followup.txt"), "new work\n").unwrap();
        let outcome = record_worker_followup(
            &store,
            home.path(),
            "worker-thread",
            true,
            None,
            TurnPhase::Completed,
        )
        .unwrap()
        .expect("follow-up outcome");
        let harness = home.path().join("review-harness");
        let none = auto_review_followup_with_bin(
            &store,
            home.path(),
            repo.path(),
            &outcome,
            None,
            Some(&harness),
        )
        .unwrap();
        assert!(none.is_none());
        let rows = store.list_orchestration_tasks(&report.run_id).unwrap();
        assert_eq!(rows[0].review_status.as_deref(), Some(REVIEW_PENDING));
    }

    #[cfg(unix)]
    #[test]
    fn review_run_refuses_when_the_role_disables_review() {
        let (repo, home, store, report) =
            review_fixture(Some(r#"{"review":false}"#), "APPROVE", false);
        let harness = home.path().join("review-harness");
        let error = review_run_with_bin(
            &store,
            home.path(),
            repo.path(),
            &report.run_id,
            &[],
            None,
            Some(&harness),
        )
        .unwrap_err();
        assert!(error.to_string().contains("disabled"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn role_settings_can_disable_the_reviewer() {
        let (repo, home, store, report) =
            review_fixture(Some(r#"{"review":false}"#), "APPROVE", true);
        assert_eq!(report.status, "completed");
        assert_eq!(
            report.tasks[0].review_status.as_deref(),
            Some(REVIEW_SKIPPED)
        );
        assert!(
            !home.path().join("review-ran.txt").exists(),
            "a disabled reviewer must not start a turn"
        );
        let integrated = integrate(&store, repo.path(), &report.run_id, &[]).unwrap();
        assert_eq!(integrated.merged.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_review_hook_fails_the_review_and_blocks_integration() {
        let (repo, _home, store, report) = review_fixture(
            Some(r#"{"hooks":{"before_review":[{"argv":["sh","-c","exit 4"]}]}}"#),
            "APPROVE",
            true,
        );
        assert_eq!(report.status, "needs_review");
        let task = &report.tasks[0];
        assert_eq!(task.review_status.as_deref(), Some(REVIEW_FAILED));
        assert!(
            task.review_text
                .as_deref()
                .unwrap_or_default()
                .contains("before_review"),
            "{:?}",
            task.review_text
        );
        let error = integrate(&store, repo.path(), &report.run_id, &[]).unwrap_err();
        assert!(
            error.to_string().contains("review did not approve"),
            "{error}"
        );
    }

    fn answer_task(title: &str, status: &str) -> WorkerResult {
        WorkerResult {
            id: title.into(),
            title: title.into(),
            provider: ProviderId::Codex.into(),
            model: "m".into(),
            effort: None,
            prompt: "p".into(),
            worktree: None,
            snapshot: None,
            commit: None,
            thread_id: None,
            status: status.into(),
            text: None,
            error: None,
            review_status: None,
            review_text: None,
            reviewed_at: None,
            pr_url: None,
            merged_at: None,
            created_at: String::new(),
            finished_at: String::new(),
        }
    }

    #[test]
    fn orchestrator_answer_prompt_carries_the_evidence_and_guardrails() {
        let mut done = answer_task("api", "completed");
        done.commit = Some("abcdef123456".into());
        done.review_status = Some("approved".into());
        done.text = Some("created answer.txt with 42".into());
        let mut waiting = answer_task("docs", "needs_input");
        waiting.text = Some("BATON_QUESTION: which style?".into());
        let prompt = orchestrator_answer_prompt(
            "ORCHESTRATOR ROLE",
            "ship it",
            "needs_input",
            &[done, waiting],
        );
        assert!(prompt.contains("ORCHESTRATOR ROLE"), "{prompt}");
        assert!(
            prompt.contains("api | codex/m | completed | commit abcdef12 | review approved"),
            "{prompt}"
        );
        assert!(
            prompt.contains("api | codex/m | completed | commit abcdef12 | review approved | report created answer.txt with 42"),
            "{prompt}"
        );
        assert!(
            prompt.contains("docs | codex/m | needs_input | question which style?"),
            "{prompt}"
        );
        assert!(
            prompt.contains("do not start or claim new work"),
            "{prompt}"
        );
        assert!(prompt.contains("Never claim a review passed"), "{prompt}");
    }

    #[test]
    fn a_failed_coordinator_never_stores_its_text_as_the_answer() {
        let error = coordinator_output_text(
            false,
            Some("turn failed: Credit balance is too low".to_string()),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("turn failed: Credit balance is too low"),
            "{error}"
        );
        assert!(
            coordinator_output_text(true, Some("shipped".to_string()), None).is_ok(),
            "a successful turn keeps its text"
        );
        assert!(
            coordinator_output_text(true, None, None).is_err(),
            "a successful turn with no text is still a failure"
        );
    }

    #[test]
    fn apply_orchestrator_answer_stores_the_answer_and_falls_back_on_failure() {
        let store = BatonStore::memory().unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-answer",
                "goal",
                ProviderId::Codex,
                "m",
                Some("plan summary"),
                "{}",
                false,
            ))
            .unwrap();
        let tasks = vec![answer_task("api", "completed")];
        let answer = apply_orchestrator_answer(
            &store,
            "run-answer",
            "ROLE",
            "goal",
            "completed",
            &tasks,
            |prompt| {
                assert!(prompt.contains("ROLE"), "{prompt}");
                Ok("shipped".to_string())
            },
        )
        .unwrap();
        assert_eq!(answer, "shipped");
        assert_eq!(
            store.find_orchestration_runs("run-answer").unwrap()[0]
                .summary
                .as_deref(),
            Some("shipped")
        );
        let fallback = apply_orchestrator_answer(
            &store,
            "run-answer",
            "ROLE",
            "goal",
            "completed",
            &tasks,
            |_| anyhow::bail!("coordinator down"),
        );
        assert!(fallback.is_none());
        assert_eq!(
            store.find_orchestration_runs("run-answer").unwrap()[0]
                .summary
                .as_deref(),
            Some("shipped"),
            "a failed synthesis leaves the stored answer unchanged"
        );
    }

    #[test]
    fn orchestrator_answer_prompt_caps_oversized_evidence() {
        let mut task = answer_task(&"t".repeat(500), "completed");
        task.error = Some("e".repeat(2_000));
        task.text = Some("r".repeat(2_000));
        let prompt = orchestrator_answer_prompt("ROLE", "goal", "completed", &[task]);
        assert!(prompt.len() < 10_000, "prompt length {}", prompt.len());
        assert!(!prompt.contains(&"t".repeat(500)), "title was not capped");
        assert!(!prompt.contains(&"e".repeat(2_000)), "error was not capped");
    }

    #[test]
    fn only_a_settled_non_failed_coordinator_run_answers() {
        assert!(should_answer_run(
            None,
            false,
            crate::store::RunVerdict::Completed
        ));
        assert!(should_answer_run(
            None,
            false,
            crate::store::RunVerdict::NeedsInput
        ));
        assert!(!should_answer_run(
            Some(Path::new("plan.json")),
            false,
            crate::store::RunVerdict::Completed
        ));
        assert!(!should_answer_run(
            None,
            true,
            crate::store::RunVerdict::Cancelled
        ));
        assert!(!should_answer_run(
            None,
            false,
            crate::store::RunVerdict::Failed
        ));
    }

    #[test]
    fn trim_orchestrator_answer_rejects_empty_and_caps_bytes() {
        assert!(trim_orchestrator_answer("  \n ").is_none());
        let long = "x".repeat(MAX_ORCHESTRATOR_ANSWER_BYTES + 100);
        let trimmed = trim_orchestrator_answer(&long).unwrap();
        assert!(trimmed.len() <= MAX_ORCHESTRATOR_ANSWER_BYTES);
        let words = (0..(MAX_ORCHESTRATOR_ANSWER_WORDS + 50))
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = trim_orchestrator_answer(&words).unwrap();
        assert!(
            trimmed.split_whitespace().count() <= MAX_ORCHESTRATOR_ANSWER_WORDS + 1,
            "{}",
            trimmed.split_whitespace().count()
        );
        assert!(trimmed.ends_with("..."), "{trimmed}");
    }

    #[cfg(unix)]
    #[test]
    fn a_cancel_under_the_start_lock_prevents_the_spawn() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("marker");
        let cancel = std::sync::Arc::new(OrchestrationCancel::new());
        let start = cancel.start.lock().unwrap();
        let worker_cancel = cancel.clone();
        let worker_marker = marker.clone();
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("sh");
            command.args(["-c", &format!("touch {}", worker_marker.display())]);
            run_command_cancellable(command, Some(&worker_cancel)).unwrap()
        });
        // The worker is blocked acquiring the start lock. Mark the run
        // cancelled before releasing it, so its check sees the flag.
        std::thread::sleep(Duration::from_millis(50));
        cancel.cancelled.store(true, Ordering::SeqCst);
        drop(start);

        let result = worker.join().unwrap();

        assert!(result.cancelled);
        assert!(
            !marker.exists(),
            "a cancel under the start lock must prevent the spawn"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cancel_after_start_kills_the_registered_group() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("marker");
        let cancel = std::sync::Arc::new(OrchestrationCancel::new());
        let worker_cancel = cancel.clone();
        let worker_marker = marker.clone();
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                &format!("touch {}; sleep 30", worker_marker.display()),
            ]);
            run_command_cancellable(command, Some(&worker_cancel)).unwrap()
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !marker.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(marker.exists(), "the worker started");

        let started = std::time::Instant::now();
        cancel.cancel();
        let result = worker.join().unwrap();

        assert!(result.cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the registered group was stopped promptly"
        );
    }

    #[test]
    fn a_utf16_plan_file_loads() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("plan.json");
        let body = r#"{"tasks":[{"title":"one","provider":"codex","prompt":"do"}]}"#;
        let mut bytes = vec![0xff, 0xfe];
        for unit in body.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();

        let plan = load_plan(&path, 4).unwrap();

        assert_eq!(plan.tasks.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_command_never_spawns() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("marker");
        let mut command = Command::new("sh");
        command.args(["-c", &format!("touch {}", marker.display())]);
        let cancel = OrchestrationCancel::new();
        cancel.cancel();

        let result = run_command_cancellable(command, Some(&cancel)).unwrap();

        assert!(result.cancelled);
        assert!(!result.status.success());
        assert!(
            !marker.exists(),
            "a cancelled command must not start a child"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_streaming_command_never_reports_lines() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("marker");
        let mut command = Command::new("sh");
        command.args(["-c", &format!("echo started; touch {}", marker.display())]);
        let cancel = OrchestrationCancel::new();
        cancel.cancel();
        let lines = std::sync::Mutex::new(Vec::new());
        let record = |line: &str| lines.lock().unwrap().push(line.to_string());

        let result =
            run_command_cancellable_streaming(command, Some(&cancel), &record, None).unwrap();

        assert!(result.cancelled);
        assert!(lines.lock().unwrap().is_empty());
        assert!(
            !marker.exists(),
            "a cancelled command must not start a child"
        );
    }

    #[test]
    fn a_stale_running_copy_uses_the_newer_installed_baton() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("old-baton");
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let candidate = bin.join(format!("baton{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&current, b"old").unwrap();
        std::fs::write(&candidate, b"new").unwrap();
        set_modified(&current, 1);
        set_modified(&candidate, 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&candidate).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&candidate, permissions).unwrap();
        }

        assert_eq!(
            select_baton_binary(Some(current), Some(candidate.clone())),
            candidate
        );
        let path = std::env::join_paths([bin.as_os_str()]).unwrap();
        assert_eq!(find_baton_in(&path), Some(candidate));
    }

    #[test]
    fn a_removed_running_copy_falls_back_to_the_installed_baton() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("removed-baton");
        let candidate = root.path().join("baton");
        std::fs::write(&candidate, b"new").unwrap();

        assert_eq!(
            select_baton_binary(Some(missing), Some(candidate.clone())),
            candidate
        );
    }

    fn set_modified(path: &Path, seconds: u64) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    const ARCHIVE_UUID: &str = "0195f3c2-7a10-7c34-9a1b-2f6d8e0c4b11";

    fn fake_codex_archive(dir: &Path, log: &Path, fail_first: usize) -> PathBuf {
        let script = dir.join("fake-codex-archive");
        let counter = dir.join("fake-codex-archive-count");
        let body = format!(
            "#!/bin/sh\ncount=0\nif [ -f '{counter}' ]; then count=$(cat '{counter}'); fi\ncount=$((count + 1))\nprintf '%s\\n' \"$count\" > '{counter}'\nprintf '%s|%s\\n' \"${{CODEX_HOME:-}}\" \"$*\" >> '{log}'\nif [ \"$count\" -le {fail_first} ]; then exit 1; fi\nexit 0\n",
            counter = counter.display(),
            log = log.display(),
        );
        std::fs::write(&script, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    }

    fn codex_archive_thread(
        home: &Path,
        store: &BatonStore,
        native: &str,
        rollout_path: Option<&str>,
    ) -> String {
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "worker".to_string(),
                cwd: home.to_string_lossy().to_string(),
                provider_key: Some(ProviderId::Codex.into()),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .upsert_provider_session(
                &thread.id,
                ProviderId::Codex,
                native,
                None,
                rollout_path.map(str::to_string),
            )
            .unwrap();
        thread.id
    }

    #[test]
    fn codex_archive_runs_the_cli_against_the_sessions_codex_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        let codex_home = root.path().join("codex-home");
        let session_dir = codex_home
            .join("sessions")
            .join("2027")
            .join("01")
            .join("02");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&session_dir).unwrap();
        let log = root.path().join("codex.log");
        let script = fake_codex_archive(root.path(), &log, 0);
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({
                "commandOverrides": { "codex": [script.to_string_lossy()] }
            })
            .to_string(),
        )
        .unwrap();
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let rollout = session_dir.join(format!("rollout-2027-01-02T00-00-00-{ARCHIVE_UUID}.jsonl"));
        let thread_id = codex_archive_thread(
            &home,
            &store,
            ARCHIVE_UUID,
            Some(&rollout.to_string_lossy()),
        );

        assert!(archive_codex_worker_thread(&home, &store, &thread_id));
        let logged = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            logged.trim(),
            format!(
                "{}|--no-daemon archive {ARCHIVE_UUID}",
                codex_home.display()
            )
        );
    }

    #[test]
    fn codex_archive_uses_the_api_env_codex_home_without_a_rollout_path() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        let codex_home = root.path().join("api-codex-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = fake_codex_archive(root.path(), &log, 0);
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({
                "commandOverrides": { "codex": [script.to_string_lossy()] },
                "codex": {
                    "mode": "api",
                    "apiEnv": { "CODEX_HOME": codex_home.to_string_lossy() }
                }
            })
            .to_string(),
        )
        .unwrap();
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let thread_id = codex_archive_thread(&home, &store, ARCHIVE_UUID, None);

        assert!(archive_codex_worker_thread(&home, &store, &thread_id));
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(
            logged.starts_with(&format!("{}|", codex_home.display())),
            "{logged}"
        );
    }

    #[test]
    fn codex_archive_retries_until_codex_accepts() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = fake_codex_archive(root.path(), &log, 1);
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({
                "commandOverrides": { "codex": [script.to_string_lossy()] }
            })
            .to_string(),
        )
        .unwrap();
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let thread_id = codex_archive_thread(&home, &store, ARCHIVE_UUID, None);

        assert!(archive_codex_worker_thread_after(
            &home,
            &store,
            &thread_id,
            &[Duration::ZERO, Duration::ZERO]
        ));
        let attempts = std::fs::read_to_string(&log).unwrap().lines().count();
        assert_eq!(attempts, 2);
    }

    #[test]
    fn codex_archive_skips_a_thread_without_a_codex_session_or_uuid() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = fake_codex_archive(root.path(), &log, 0);
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({
                "commandOverrides": { "codex": [script.to_string_lossy()] }
            })
            .to_string(),
        )
        .unwrap();
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let no_session = store
            .create_thread(crate::store::NewThread {
                title: "plain".to_string(),
                cwd: home.to_string_lossy().to_string(),
                provider_key: Some(ProviderId::Codex.into()),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id;
        assert!(!archive_codex_worker_thread(&home, &store, &no_session));
        let not_uuid = codex_archive_thread(&home, &store, "fake-native", None);
        assert!(!archive_codex_worker_thread(&home, &store, &not_uuid));
        assert!(!log.exists(), "a skipped archive must not run Codex");
        assert_eq!(codex_native_thread_id(&store, &not_uuid), None);
    }

    #[test]
    fn codex_rollout_home_and_archived_check_read_the_codex_layout() {
        let root = tempfile::tempdir().unwrap();
        let codex_home = root.path().join("codex-home");
        let archived = codex_home.join("archived_sessions");
        std::fs::create_dir_all(&archived).unwrap();
        let rollout = codex_home
            .join("sessions")
            .join("2027")
            .join("01")
            .join("02")
            .join(format!("rollout-2027-01-02T00-00-00-{ARCHIVE_UUID}.jsonl"));
        assert_eq!(
            codex_home_from_rollout_path(&rollout.to_string_lossy()),
            Some(codex_home.clone())
        );
        assert!(!codex_thread_rollout_is_archived(&codex_home, ARCHIVE_UUID));
        std::fs::write(
            archived.join(format!(
                "rollout-2027-01-02T00-00-00-{ARCHIVE_UUID}.jsonl.zst"
            )),
            b"archived",
        )
        .unwrap();
        assert!(codex_thread_rollout_is_archived(&codex_home, ARCHIVE_UUID));
        assert!(!codex_thread_rollout_is_archived(&codex_home, "not-a-uuid"));
    }

    #[test]
    fn unarchive_runs_the_cli_against_the_given_codex_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        let codex_home = root.path().join("codex-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = fake_codex_archive(root.path(), &log, 0);
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({
                "commandOverrides": { "codex": [script.to_string_lossy()] }
            })
            .to_string(),
        )
        .unwrap();
        assert!(unarchive_codex_thread(&home, &codex_home, ARCHIVE_UUID));
        let logged = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            logged.trim(),
            format!(
                "{}|--no-daemon unarchive {ARCHIVE_UUID}",
                codex_home.display()
            )
        );
    }
    const FAKE_CODEX_NAME_SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"id":1'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{}}' ;;
    *'"method":"thread/read"'*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"thread":{"name":"__NAME__","preview":"__PREVIEW__"}}}' ;;
    *'"method":"thread/name/set"'*) printf '%s\n' "$line" >> '__LOG__'; printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}' ;;
  esac
done
"#;

    const FAKE_CODEX_NAME_AND_ARCHIVE: &str = r#"#!/bin/sh
case "$*" in
  *app-server*)
    while IFS= read -r line; do
      case "$line" in
        *'"id":1'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{}}' ;;
        *'"method":"thread/read"'*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"thread":{"name":"__NAME__","preview":"__PREVIEW__"}}}' ;;
        *'"method":"thread/name/set"'*) printf 'name %s\n' "$line" >> '__LOG__'; printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}' ;;
      esac
    done
    ;;
  *)
    printf 'archive %s\n' "$*" >> '__LOG__'
    ;;
esac
"#;

    fn executable_script(path: &Path, body: &str) {
        std::fs::write(path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn write_codex_command(home: &Path, script: &Path) {
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({
                "commandOverrides": { "codex": [script.to_string_lossy()] }
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn codex_name_sets_the_worker_task_title_and_keeps_a_chosen_name() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = root.path().join("fake-codex-name");
        executable_script(
            &script,
            &FAKE_CODEX_NAME_SERVER
                .replace("__NAME__", "You are a worker in an isolated\u{2026}")
                .replace(
                    "__PREVIEW__",
                    "You are a worker in an isolated worktree. Do the task",
                )
                .replace("__LOG__", &log.to_string_lossy()),
        );
        write_codex_command(&home, &script);
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let thread_id = codex_archive_thread(&home, &store, ARCHIVE_UUID, None);
        store
            .set_thread_title(&thread_id, "fix the parser")
            .unwrap();
        let session = store
            .get_provider_session(&thread_id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        let context = codex_thread_context(&home, &store, &thread_id, &session);
        assert!(name_codex_thread_cli(
            &context,
            ARCHIVE_UUID,
            "fix the parser"
        ));
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(
            logged.contains("\"method\":\"thread/name/set\""),
            "{logged}"
        );
        assert!(logged.contains("\"name\":\"fix the parser\""), "{logged}");

        let chosen_log = root.path().join("chosen.log");
        let chosen = root.path().join("fake-codex-chosen-name");
        executable_script(
            &chosen,
            &FAKE_CODEX_NAME_SERVER
                .replace("__NAME__", "My own title")
                .replace(
                    "__PREVIEW__",
                    "You are a worker in an isolated worktree. Do the task",
                )
                .replace("__LOG__", &chosen_log.to_string_lossy()),
        );
        write_codex_command(&home, &chosen);
        let context = codex_thread_context(&home, &store, &thread_id, &session);
        assert!(name_codex_thread_cli(
            &context,
            ARCHIVE_UUID,
            "fix the parser"
        ));
        assert!(
            !chosen_log.exists(),
            "a chosen name must not be overwritten"
        );
    }

    #[test]
    fn codex_archive_job_names_the_worker_before_archiving() {
        const SOON_UUID: &str = "7a1c2f3e-4b5d-4e6f-8a9b-0c1d2e3f4a5b";
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = root.path().join("fake-codex-both");
        executable_script(
            &script,
            &FAKE_CODEX_NAME_AND_ARCHIVE
                .replace("__NAME__", "You are a worker in an isolated\u{2026}")
                .replace(
                    "__PREVIEW__",
                    "You are a worker in an isolated worktree. Do the task",
                )
                .replace("__LOG__", &log.to_string_lossy()),
        );
        write_codex_command(&home, &script);
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let thread_id = codex_archive_thread(&home, &store, SOON_UUID, None);
        store.set_thread_title(&thread_id, "archive probe").unwrap();
        drop(store);

        archive_codex_worker_thread_soon(home.clone(), None, thread_id);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut lines = Vec::new();
        while std::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&log) {
                lines = text.lines().map(str::to_string).collect();
                if lines.iter().any(|line| line.starts_with("archive ")) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("name "), "{lines:?}");
        assert!(lines[0].contains("\"name\":\"archive probe\""), "{lines:?}");
        assert_eq!(lines[1], format!("archive --no-daemon archive {SOON_UUID}"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if !codex_archive_jobs()
                .lock()
                .unwrap()
                .contains_key(&codex_archive_key(SOON_UUID))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!codex_archive_jobs()
            .lock()
            .unwrap()
            .contains_key(&codex_archive_key(SOON_UUID)));
    }

    #[test]
    fn cancel_codex_thread_archive_stops_a_pending_retry() {
        const CANCEL_UUID: &str = "2b3c4d5e-6f70-4a8b-9c0d-1e2f3a4b5c6d";
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let script = fake_codex_archive(root.path(), &log, 99);
        write_codex_command(&home, &script);
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let thread_id = codex_archive_thread(&home, &store, CANCEL_UUID, None);
        let job = begin_codex_archive_job(CANCEL_UUID).expect("first job");
        let worker = {
            let home = home.clone();
            let job = job.clone();
            let thread_id = thread_id.clone();
            std::thread::spawn(move || {
                let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
                archive_codex_worker_thread_job_after(
                    &home,
                    &store,
                    &thread_id,
                    &[
                        Duration::ZERO,
                        Duration::from_millis(800),
                        Duration::from_millis(800),
                    ],
                    &job,
                    false,
                )
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if std::fs::read_to_string(&log)
                .map(|text| text.lines().count())
                .unwrap_or(0)
                >= 1
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        cancel_codex_thread_archive(&CANCEL_UUID.to_uppercase());
        assert!(!worker.join().unwrap(), "a cancelled job must not archive");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            1,
            "a cancelled job must not retry"
        );
        let reopened = begin_codex_archive_job(CANCEL_UUID).expect("the job unregisters");
        finish_codex_archive_job(CANCEL_UUID, &reopened);
        assert!(codex_archive_jobs()
            .lock()
            .unwrap()
            .get(&codex_archive_key(CANCEL_UUID))
            .is_none());
    }

    #[test]
    fn codex_thread_commands_run_one_at_a_time() {
        const FIRST_UUID: &str = "3c4d5e6f-7081-4b9c-ad1e-2f3a4b5c6d7e";
        const SECOND_UUID: &str = "4d5e6f70-8192-4cad-be2f-3a4b5c6d7e8f";
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        std::fs::create_dir_all(&home).unwrap();
        let log = root.path().join("codex.log");
        let guard = root.path().join("guard");
        let script = root.path().join("fake-codex-serial");
        executable_script(
            &script,
            &format!(
                "#!/bin/sh\nif ! mkdir '{guard}' 2>/dev/null; then\n  printf 'overlap\\n' >> '{log}'\n  exit 9\nfi\nprintf '%s\\n' \"$*\" >> '{log}'\nsleep 0.3\nrmdir '{guard}'\nexit 0\n",
                guard = guard.display(),
                log = log.display(),
            ),
        );
        write_codex_command(&home, &script);
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let first_thread = codex_archive_thread(&home, &store, FIRST_UUID, None);
        let second_thread = codex_archive_thread(&home, &store, SECOND_UUID, None);
        drop(store);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let spawn = |thread_id: String| {
            let home = home.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
                barrier.wait();
                archive_codex_worker_thread_after(&home, &store, &thread_id, &[Duration::ZERO])
            })
        };
        let first = spawn(first_thread);
        let second = spawn(second_thread);
        barrier.wait();
        assert!(first.join().unwrap());
        assert!(second.join().unwrap());
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(!logged.contains("overlap"), "{logged}");
        assert_eq!(logged.lines().count(), 2, "{logged}");
    }

    #[test]
    fn codex_worker_thread_is_archived_reads_the_sessions_rollout_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("baton-home");
        let codex_home = root.path().join("codex-home");
        let session_dir = codex_home
            .join("sessions")
            .join("2027")
            .join("01")
            .join("02");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&session_dir).unwrap();
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let rollout = session_dir.join(format!("rollout-2027-01-02T00-00-00-{ARCHIVE_UUID}.jsonl"));
        let thread_id = codex_archive_thread(
            &home,
            &store,
            ARCHIVE_UUID,
            Some(&rollout.to_string_lossy()),
        );
        assert!(!codex_worker_thread_is_archived(&home, &store, &thread_id));
        let archived = codex_home.join("archived_sessions");
        std::fs::create_dir_all(&archived).unwrap();
        std::fs::write(
            archived.join(format!("rollout-2027-01-02T00-00-00-{ARCHIVE_UUID}.jsonl")),
            b"archived",
        )
        .unwrap();
        assert!(codex_worker_thread_is_archived(&home, &store, &thread_id));
    }
}
