//! Newline-delimited JSON protocol for `baton serve` and `--stdio`.
//!
//! Stdout carries protocol responses only. Diagnostics stay on stderr.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use sha2::Digest;
#[cfg(unix)]
use std::os::unix::net::UnixListener as StdUnixListener;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener as TokioUnixListener, UnixStream};

use crate::store::{BatonStore, HostClaimRow};

pub const PROTOCOL_VERSION: u64 = 1;

/// Coalesced live text per thread: text, last update instant, generation.
type PendingLiveText =
    Arc<Mutex<std::collections::HashMap<String, (String, std::time::Instant, u64)>>>;

/// Stops this host generation's provider children, settles work whose owner
/// stopped, and releases the claim. The server loop result is returned after
/// cleanup, so a loop error cannot leave the store claimed by an exiting
/// process.
pub fn finish_host(store: &BatonStore, host_id: &str, loop_result: Result<()>) -> Result<()> {
    let _ = store.clear_live_replies();
    match crate::process::terminate_host_children(store, host_id) {
        Ok(report) => {
            if !report.reaped.is_empty() {
                eprintln!(
                    "baton: stopped {} provider child(ren) for this host",
                    report.reaped.len()
                );
            }
            for error in &report.errors {
                eprintln!("baton: child shutdown: {error}");
            }
        }
        Err(error) => eprintln!("baton: child shutdown failed: {error}"),
    }
    // Children stop first so a provider cannot overwrite a settled turn.
    // A deliberate host stop then cancels the work this host owns with the
    // signed host reason, and reports the worktrees it leaves in place.
    match store.get_host_claim() {
        Ok(Some(claim)) if claim.host_id == host_id => {
            match store.cancel_host_work(claim.pid, Some(&claim.process_start), "host shut down") {
                Ok(settled) => {
                    if settled.turns + settled.tasks + settled.runs.len() > 0 {
                        eprintln!(
                            "baton: cancelled {} host turn(s), {} task(s), and {} run(s)",
                            settled.turns,
                            settled.tasks,
                            settled.runs.len()
                        );
                    }
                    let mut worktrees = Vec::new();
                    for run_id in &settled.runs {
                        match store.list_orchestration_tasks(run_id) {
                            Ok(tasks) => worktrees
                                .extend(tasks.into_iter().filter_map(|task| task.worktree_path)),
                            Err(error) => {
                                eprintln!("baton: worktree report failed for {run_id}: {error}")
                            }
                        }
                    }
                    if !worktrees.is_empty() {
                        eprintln!("baton: left {} worktree(s) in place", worktrees.len());
                        for path in worktrees {
                            eprintln!("baton: worktree {path}");
                        }
                    }
                }
                Err(error) => eprintln!("baton: host work cancellation failed: {error}"),
            }
        }
        Ok(_) => {}
        Err(error) => eprintln!("baton: host claim read failed: {error}"),
    }
    // Then settle work whose owner stopped while this host was running, so a
    // client cannot open the store to a turn or run that only looks live.
    match store.reconcile_running_turns(None) {
        Ok(turns) => {
            if !turns.is_empty() {
                eprintln!(
                    "baton: settled {} unfinished turn(s) on shutdown",
                    turns.len()
                );
            }
        }
        Err(error) => eprintln!("baton: turn shutdown settlement failed: {error}"),
    }
    match crate::orchestrate::reconcile_abandoned_runs(store) {
        Ok(runs) => {
            if !runs.is_empty() {
                eprintln!("baton: settled {} abandoned run(s) on shutdown", runs.len());
            }
        }
        Err(error) => eprintln!("baton: run shutdown settlement failed: {error}"),
    }
    if !store.release_host_claim(host_id)? {
        anyhow::bail!("host claim disappeared before shutdown");
    }
    loop_result
}

#[cfg(unix)]
pub fn socket_path(home: &Path) -> PathBuf {
    home.join("serve.sock")
}

/// Binds the host socket. A stale socket is replaced; any other kind of file
/// at the path is refused, so the host never deletes something it did not
/// create.
#[cfg(unix)]
pub fn bind_socket(path: &Path) -> Result<StdUnixListener> {
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        use std::os::unix::fs::FileTypeExt;
        if metadata.file_type().is_symlink() || !metadata.file_type().is_socket() {
            anyhow::bail!(
                "refusing to replace {}: the path is not a socket",
                path.display()
            );
        }
        std::fs::remove_file(path)
            .with_context(|| format!("remove stale socket {}", path.display()))?;
    }
    if let Some(parent) = path.parent() {
        crate::claim::create_private_dir(parent)?;
    }
    let listener =
        StdUnixListener::bind(path).with_context(|| format!("bind {}", path.display()))?;
    listener.set_nonblocking(true)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("set mode on {}", path.display()))?;
    }
    Ok(listener)
}

/// Stable 64-bit FNV-1a hash for a Windows pipe name. The user name and home
/// path are lowercased so a pipe and the same home always resolve to one name.
#[cfg(any(windows, test))]
fn pipe_name_hash(user: &str, label: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in user
        .bytes()
        .chain([0_u8])
        .chain(label.to_ascii_lowercase().bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A Windows host socket is a per-user named pipe. The pipe name hashes the
/// user and the home path, so two users on one machine never share a pipe and
/// the same home always resolves to the same pipe.
#[cfg(windows)]
pub fn socket_path(home: &Path) -> PathBuf {
    windows_pipe_path(&home.to_string_lossy())
}

/// Names the per-user host pipe for one Windows user and home label.
#[cfg(any(windows, test))]
fn windows_pipe_name(user: &str, label: &str) -> String {
    format!(r"\\.\pipe\baton-serve-{:016x}", pipe_name_hash(user, label))
}

/// Resolves a host socket argument to a Windows pipe name. A value that is
/// already a pipe name is kept; any other path or label hashes to a stable
/// per-user pipe so `--socket <path>` keeps its meaning on Windows.
#[cfg(windows)]
pub fn windows_pipe_path(label: &str) -> PathBuf {
    if label.starts_with(r"\\.\pipe\") {
        return PathBuf::from(label);
    }
    let user = std::env::var("USERNAME").unwrap_or_default();
    PathBuf::from(windows_pipe_name(&user, label))
}

/// On Windows the pipe instance is created on the runtime inside
/// `socket_loop`; binding resolves the pipe name so `main` and the loop agree
/// on the path it logs and removes.
#[cfg(windows)]
pub fn bind_socket(path: &Path) -> Result<PathBuf> {
    Ok(windows_pipe_path(&path.to_string_lossy()))
}

#[cfg(not(any(unix, windows)))]
pub fn socket_path(home: &Path) -> PathBuf {
    home.join("serve.sock")
}

#[cfg(not(any(unix, windows)))]
pub fn bind_socket(_path: &Path) -> Result<()> {
    anyhow::bail!("the host socket is not supported on this platform")
}

struct PendingApproval {
    id: String,
    thread_id: String,
    kind: String,
    summary: String,
    choices: Vec<crate::types::ApprovalChoice>,
    respond: tokio::sync::oneshot::Sender<crate::types::ApprovalDecision>,
    sequence: u64,
}

struct TakenApproval {
    pending: PendingApproval,
    choice: crate::types::ApprovalChoice,
}

struct PendingQuestion {
    id: String,
    thread_id: String,
    questions: Vec<crate::types::QuestionPrompt>,
    respond: tokio::sync::oneshot::Sender<Vec<crate::types::QuestionAnswer>>,
    sequence: u64,
}

struct TakenQuestion {
    pending: PendingQuestion,
    answers: Vec<crate::types::QuestionAnswer>,
}

enum QuestionTakeError {
    NotFound,
    Invalid(String),
}

/// Questions wait here until a paired client answers or the turn ends.
#[derive(Default)]
struct RemoteQuestions {
    pending: BTreeMap<String, PendingQuestion>,
    next_sequence: u64,
}

impl RemoteQuestions {
    fn insert(
        &mut self,
        thread_id: String,
        id: String,
        questions: Vec<crate::types::QuestionPrompt>,
        respond: tokio::sync::oneshot::Sender<Vec<crate::types::QuestionAnswer>>,
    ) {
        self.next_sequence += 1;
        let sequence = self.next_sequence;
        self.pending.insert(
            id.clone(),
            PendingQuestion {
                id,
                thread_id,
                questions,
                respond,
                sequence,
            },
        );
    }

    fn list(&mut self, thread: Option<&str>) -> Vec<Value> {
        self.pending
            .retain(|_, question| !question.respond.is_closed());
        let mut rows: Vec<&PendingQuestion> = self
            .pending
            .values()
            .filter(|question| thread.is_none_or(|thread| question.thread_id == thread))
            .collect();
        rows.sort_by_key(|question| question.sequence);
        rows.into_iter()
            .map(|question| {
                json!({
                    "request_id": question.id,
                    "thread_id": question.thread_id,
                    "questions": question.questions.iter().map(|prompt| json!({
                        "id": prompt.id,
                        "header": prompt.header,
                        "question": prompt.question,
                        "options": prompt.options.iter().map(|option| json!({
                            "id": option.id,
                            "label": option.label,
                            "description": option.description,
                        })).collect::<Vec<_>>(),
                        "allow_custom": prompt.allow_custom,
                        "multi_select": prompt.multi_select,
                        "max_selections": prompt.max_selections,
                        "secret": prompt.secret,
                        "single_line": prompt.single_line,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    fn take(
        &mut self,
        request: &str,
        answers: &[crate::types::QuestionAnswer],
    ) -> std::result::Result<TakenQuestion, QuestionTakeError> {
        let pending = self
            .pending
            .get(request)
            .ok_or(QuestionTakeError::NotFound)?;
        if pending.respond.is_closed() {
            self.pending.remove(request);
            return Err(QuestionTakeError::NotFound);
        }
        if answers.len() != pending.questions.len() {
            return Err(QuestionTakeError::Invalid(format!(
                "answer every prompt: expected {} answers, got {}",
                pending.questions.len(),
                answers.len()
            )));
        }
        let mut seen = Vec::with_capacity(answers.len());
        for answer in answers {
            if seen.contains(&answer.id) {
                return Err(QuestionTakeError::Invalid(format!(
                    "prompt {} is answered twice",
                    answer.id
                )));
            }
            seen.push(answer.id.clone());
            let Some(prompt) = pending
                .questions
                .iter()
                .find(|prompt| prompt.id == answer.id)
            else {
                return Err(QuestionTakeError::Invalid(format!(
                    "no prompt matches {}",
                    answer.id
                )));
            };
            if !prompt.accepts(&answer.answers) {
                return Err(QuestionTakeError::Invalid(format!(
                    "prompt {} does not accept that answer",
                    answer.id
                )));
            }
        }
        let pending = self
            .pending
            .remove(request)
            .ok_or(QuestionTakeError::NotFound)?;
        Ok(TakenQuestion {
            pending,
            answers: answers.to_vec(),
        })
    }

    fn put_back(&mut self, taken: TakenQuestion) {
        self.pending.insert(taken.pending.id.clone(), taken.pending);
    }

    fn clear_thread(&mut self, thread_id: &str) {
        self.pending
            .retain(|_, question| question.thread_id != thread_id);
    }
}

/// Approvals wait here until a paired client answers or the turn ends. A
/// dropped sender is a denial, so a closed entry is pruned instead of listed.
#[derive(Default)]
struct RemoteApprovals {
    pending: BTreeMap<String, PendingApproval>,
    next_sequence: u64,
}

impl RemoteApprovals {
    fn insert(
        &mut self,
        thread_id: String,
        id: String,
        kind: String,
        summary: String,
        choices: Vec<crate::types::ApprovalChoice>,
        respond: tokio::sync::oneshot::Sender<crate::types::ApprovalDecision>,
    ) {
        self.next_sequence += 1;
        let choices = if choices.is_empty() {
            crate::adapters::standard_approval_choices()
        } else {
            choices
        };
        let sequence = self.next_sequence;
        self.pending.insert(
            id.clone(),
            PendingApproval {
                id,
                thread_id,
                kind,
                summary,
                choices,
                respond,
                sequence,
            },
        );
    }

    fn list(&mut self, thread: Option<&str>) -> Vec<Value> {
        self.pending
            .retain(|_, approval| !approval.respond.is_closed());
        let mut rows: Vec<&PendingApproval> = self
            .pending
            .values()
            .filter(|approval| thread.is_none_or(|thread| approval.thread_id == thread))
            .collect();
        rows.sort_by_key(|approval| approval.sequence);
        rows.into_iter()
            .map(|approval| {
                json!({
                    "request_id": approval.id,
                    "thread_id": approval.thread_id,
                    "kind": approval.kind,
                    "summary": approval.summary,
                    "choices": approval.choices.iter().map(|choice| json!({
                        "id": choice.id,
                        "label": choice.label,
                        "kind": choice.kind,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    fn take(&mut self, request: &str, choice: &str) -> Option<TakenApproval> {
        let pending = self.pending.get(request)?;
        if pending.respond.is_closed() {
            self.pending.remove(request);
            return None;
        }
        let choice = pending
            .choices
            .iter()
            .find(|item| item.id == choice)?
            .clone();
        let pending = self.pending.remove(request)?;
        Some(TakenApproval { pending, choice })
    }

    fn put_back(&mut self, taken: TakenApproval) {
        self.pending.insert(taken.pending.id.clone(), taken.pending);
    }

    fn clear_thread(&mut self, thread_id: &str) {
        self.pending
            .retain(|_, approval| approval.thread_id != thread_id);
    }
}

#[cfg(test)]
const MAX_LIVE_TEXT_BYTES: usize = BatonStore::MAX_LIVE_TEXT_BYTES;

#[derive(Default)]
struct LiveReply {
    text: String,
    reasoning: String,
    tool_started: bool,
}

#[derive(Default)]
struct LiveReplies {
    by_thread: std::collections::HashMap<String, LiveReply>,
}

impl LiveReplies {
    fn append(&mut self, thread_id: &str, text: &str) {
        let entry = self.by_thread.entry(thread_id.to_string()).or_default();
        if !entry.tool_started {
            entry.reasoning.clear();
        }
        entry.text.push_str(text);
        crate::store::trim_live_text(&mut entry.text);
    }

    fn append_reasoning(&mut self, thread_id: &str, text: &str) {
        let entry = self.by_thread.entry(thread_id.to_string()).or_default();
        entry.reasoning.push_str(text);
        crate::store::trim_live_text(&mut entry.reasoning);
    }

    /// The runtime persists a pre-tool thought before the first answer delta
    /// or tool start and sends that boundary event right after the write. Clear
    /// the live copy there so polling does not show the stored row and the live
    /// row twice; post-tool thoughts stay live until the turn-end write.
    fn mark_tool_started(&mut self, thread_id: &str) {
        let entry = self.by_thread.entry(thread_id.to_string()).or_default();
        if !entry.tool_started {
            entry.reasoning.clear();
            entry.tool_started = true;
        }
    }

    fn set(&mut self, thread_id: &str, text: &str) {
        let entry = self.by_thread.entry(thread_id.to_string()).or_default();
        entry.text.clear();
        entry.text.push_str(text);
        crate::store::trim_live_text(&mut entry.text);
    }

    fn clear(&mut self, thread_id: &str) {
        self.by_thread.remove(thread_id);
    }

    fn get(&self, thread_id: &str) -> Option<String> {
        self.by_thread
            .get(thread_id)
            .filter(|reply| !reply.text.is_empty())
            .map(|reply| reply.text.clone())
    }

    fn get_reasoning(&self, thread_id: &str) -> Option<String> {
        self.by_thread
            .get(thread_id)
            .filter(|reply| !reply.reasoning.is_empty())
            .map(|reply| reply.reasoning.clone())
    }

    /// Reads both live fields from one entry so a flush boundary cannot be
    /// observed halfway, which would report neither the cleared reasoning nor
    /// the answer that replaced it.
    fn snapshot(&self, thread_id: &str) -> (Option<String>, Option<String>) {
        (self.get(thread_id), self.get_reasoning(thread_id))
    }
}

/// The handle a socket client uses to submit work to the host engine.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SteerOutcomeRecord {
    thread_id: String,
    text: String,
    delivered: bool,
    reason: Option<String>,
}

type SteerOutcomes = Arc<Mutex<Vec<SteerOutcomeRecord>>>;

/// One drained turn in flight. The host assigns a unique id so a late
/// `UserEcho` or `TurnRejected` from an earlier submission with the same text
/// cannot clear or restore the wrong drain. The value keeps the queued row's
/// original text: the goal prefix is applied at drain time, so a refused drain
/// must restore the original text or the next drain would prefix it a second
/// time.
#[derive(Debug, Clone)]
struct PendingDrain {
    thread_id: String,
    queued_text: String,
}

type PendingDrains = Arc<Mutex<std::collections::HashMap<u64, PendingDrain>>>;

/// One host-wide counter for queued-drain identities so no two pending drains
/// share an id.
static NEXT_DRAIN_ID: AtomicU64 = AtomicU64::new(1);

/// The most recent turn the engine refused before a turn record existed.
/// `messages` exposes it so a client stops waiting for a turn that will never
/// produce activity and shows the refusal instead.
#[derive(Debug, Clone)]
struct TurnRejectionRecord {
    seq: u64,
    reason: String,
    retry: bool,
}

type TurnRejections = Arc<Mutex<std::collections::HashMap<String, TurnRejectionRecord>>>;

/// One host-wide counter so a client comparing sequences across projects and
/// engine links never mistakes a fresh rejection for an older one.
static NEXT_TURN_REJECTION_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct EngineLink {
    sender: tokio::sync::mpsc::UnboundedSender<crate::runtime::EngineCommand>,
    home: std::path::PathBuf,
    root: std::path::PathBuf,
    approvals: Arc<Mutex<RemoteApprovals>>,
    questions: Arc<Mutex<RemoteQuestions>>,
    live: Arc<Mutex<LiveReplies>>,
    /// Incremented on every clear. A publication captured before the clear
    /// must not restore the text after it.
    live_generation: Arc<AtomicU64>,
    steer_outcomes: SteerOutcomes,
    pending_drains: PendingDrains,
    turn_rejections: TurnRejections,
}

impl EngineLink {
    #[cfg(test)]
    fn new(
        sender: tokio::sync::mpsc::UnboundedSender<crate::runtime::EngineCommand>,
        home: std::path::PathBuf,
        root: std::path::PathBuf,
        approvals: Arc<Mutex<RemoteApprovals>>,
        questions: Arc<Mutex<RemoteQuestions>>,
    ) -> EngineLink {
        Self::with_live(
            sender,
            home,
            root,
            approvals,
            questions,
            Arc::new(Mutex::new(LiveReplies::default())),
            Arc::new(AtomicU64::new(0)),
        )
    }

    fn with_live(
        sender: tokio::sync::mpsc::UnboundedSender<crate::runtime::EngineCommand>,
        home: std::path::PathBuf,
        root: std::path::PathBuf,
        approvals: Arc<Mutex<RemoteApprovals>>,
        questions: Arc<Mutex<RemoteQuestions>>,
        live: Arc<Mutex<LiveReplies>>,
        live_generation: Arc<AtomicU64>,
    ) -> EngineLink {
        EngineLink {
            sender,
            home,
            root,
            approvals,
            questions,
            live,
            live_generation,
            steer_outcomes: SteerOutcomes::default(),
            pending_drains: PendingDrains::default(),
            turn_rejections: TurnRejections::default(),
        }
    }

    pub fn live_snapshot(&self, thread: &str) -> Option<(Option<String>, Option<String>)> {
        self.live.lock().ok().map(|live| live.snapshot(thread))
    }

    fn clear_live(&self, thread: &str) {
        self.live_generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut live) = self.live.lock() {
            live.clear(thread);
        }
    }

    fn clear_turn_rejection(&self, thread: &str) {
        if let Ok(mut rejections) = self.turn_rejections.lock() {
            rejections.remove(thread);
        }
    }

    fn last_turn_rejection(&self, thread: &str) -> Option<TurnRejectionRecord> {
        self.turn_rejections
            .lock()
            .ok()
            .and_then(|rejections| rejections.get(thread).cloned())
    }

    pub fn list_approvals(&self, thread: Option<&str>) -> Vec<Value> {
        self.approvals
            .lock()
            .map(|mut approvals| approvals.list(thread))
            .unwrap_or_default()
    }

    fn take_approval(&self, request: &str, choice: &str) -> Option<TakenApproval> {
        self.approvals
            .lock()
            .ok()
            .and_then(|mut approvals| approvals.take(request, choice))
    }

    fn put_back_approval(&self, taken: TakenApproval) {
        if let Ok(mut approvals) = self.approvals.lock() {
            approvals.put_back(taken);
        }
    }

    pub fn list_questions(&self, thread: Option<&str>) -> Vec<Value> {
        self.questions
            .lock()
            .map(|mut questions| questions.list(thread))
            .unwrap_or_default()
    }

    fn take_question(
        &self,
        request: &str,
        answers: &[crate::types::QuestionAnswer],
    ) -> std::result::Result<TakenQuestion, QuestionTakeError> {
        self.questions
            .lock()
            .map_err(|_| QuestionTakeError::NotFound)?
            .take(request, answers)
    }

    fn put_back_question(&self, taken: TakenQuestion) {
        if let Ok(mut questions) = self.questions.lock() {
            questions.put_back(taken);
        }
    }

    pub fn submit(
        &self,
        thread_id: &str,
        text: &str,
        permission_mode: crate::types::PermissionMode,
    ) -> bool {
        self.submit_with_handoff(thread_id, text, permission_mode, false)
    }

    pub fn submit_with_handoff(
        &self,
        thread_id: &str,
        text: &str,
        permission_mode: crate::types::PermissionMode,
        skip_handoff: bool,
    ) -> bool {
        self.submit_command(thread_id, text, permission_mode, skip_handoff, false, false)
    }

    /// Submits a turn started by the scheduler or an automatic resume. It is
    /// never a human prompt, so the turn never asks for a predicted next
    /// prompt.
    pub fn submit_automatic(
        &self,
        thread_id: &str,
        text: &str,
        permission_mode: crate::types::PermissionMode,
    ) -> bool {
        self.submit_command(thread_id, text, permission_mode, false, false, true)
    }

    fn submit_command(
        &self,
        thread_id: &str,
        text: &str,
        permission_mode: crate::types::PermissionMode,
        skip_handoff: bool,
        retry: bool,
        automatic: bool,
    ) -> bool {
        self.clear_live(thread_id);
        self.clear_turn_rejection(thread_id);
        self.sender
            .send(crate::runtime::EngineCommand::Submit {
                display_text: None,
                thread_id: thread_id.to_string(),
                text: text.to_string(),
                permission_mode,
                skip_handoff,
                handoff_declined: skip_handoff,
                expected_provider: None,
                retry,
                automatic,
                drain_queued: false,
                drain_id: None,
            })
            .is_ok()
    }

    /// Submits the stored prompt of a failed or unverified turn through the
    /// host engine, pinned to the thread's current harness.
    pub fn submit_retry(
        &self,
        thread_id: &str,
        text: &str,
        permission_mode: crate::types::PermissionMode,
        expected_provider: crate::types::ProviderKey,
        skip_handoff: bool,
    ) -> bool {
        self.clear_live(thread_id);
        self.clear_turn_rejection(thread_id);
        self.sender
            .send(crate::runtime::EngineCommand::Submit {
                display_text: None,
                thread_id: thread_id.to_string(),
                text: text.to_string(),
                permission_mode,
                skip_handoff,
                handoff_declined: false,
                expected_provider: Some(expected_provider),
                retry: true,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .is_ok()
    }

    /// Whether the engine command channel is still open. A drain checks this
    /// before it removes the queue row, so a dead engine leaves the queue
    /// intact instead of consuming a follow-up it cannot run.
    pub fn is_running(&self) -> bool {
        !self.sender.is_closed()
    }

    /// Delivers a steer to the running turn. The result arrives as an engine
    /// event, so the caller polls `take_steer_outcome` for the verdict.
    pub fn steer(&self, thread_id: &str, text: &str) -> bool {
        self.sender
            .send(crate::runtime::EngineCommand::Steer {
                thread_id: thread_id.to_string(),
                text: text.to_string(),
            })
            .is_ok()
    }

    pub fn interrupt(&self, thread_id: &str) -> bool {
        self.sender
            .send(crate::runtime::EngineCommand::Interrupt {
                thread_id: thread_id.to_string(),
            })
            .is_ok()
    }

    fn cancel_pending_drain(&self, drain_id: u64) {
        if let Ok(mut pending) = self.pending_drains.lock() {
            pending.remove(&drain_id);
        }
    }

    /// Removes and returns the verdict for one steer. Matching includes the
    /// text so a stale verdict for an earlier identical steer is consumed
    /// first, in order.
    pub fn take_steer_outcome(
        &self,
        thread_id: &str,
        text: &str,
    ) -> Option<(bool, Option<String>)> {
        let mut outcomes = self.steer_outcomes.lock().ok()?;
        let index = outcomes
            .iter()
            .position(|row| row.thread_id == thread_id && row.text == text)?;
        let row = outcomes.remove(index);
        Some((row.delivered, row.reason))
    }

    /// Sends the next queued follow-up. The caller removed the queue row
    /// first, matching the TUI drain path, and `drain_queued` lets the engine
    /// admit the turn while other queue rows remain.
    pub fn submit_queued(
        &self,
        thread_id: &str,
        delivered_text: &str,
        queued_text: &str,
        permission_mode: crate::types::PermissionMode,
    ) -> Option<u64> {
        self.clear_live(thread_id);
        self.clear_turn_rejection(thread_id);
        let drain_id = NEXT_DRAIN_ID.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut pending) = self.pending_drains.lock() {
            pending.insert(
                drain_id,
                PendingDrain {
                    thread_id: thread_id.to_string(),
                    queued_text: queued_text.to_string(),
                },
            );
        }
        let sent = self
            .sender
            .send(crate::runtime::EngineCommand::Submit {
                display_text: None,
                thread_id: thread_id.to_string(),
                text: delivered_text.to_string(),
                permission_mode,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: true,
                drain_id: Some(drain_id),
            })
            .is_ok();
        if sent {
            Some(drain_id)
        } else {
            self.cancel_pending_drain(drain_id);
            None
        }
    }

    pub fn environment(&self) -> String {
        crate::claim::installation_id(&self.home).unwrap_or_else(|| "unclaimed".into())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// One provider engine per canonical project root. Engines start lazily when a
/// thread in that project is first used; the initial serve directory starts
/// eagerly so readiness includes a working engine.
#[derive(Clone)]
pub struct EnginePool {
    inner: Arc<Mutex<PoolState>>,
}

struct PoolState {
    store: Option<Arc<Mutex<BatonStore>>>,
    home: PathBuf,
    engines: BTreeMap<PathBuf, PooledEngine>,
    stopped: bool,
}

struct PooledEngine {
    link: EngineLink,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl EnginePool {
    fn new(store: Arc<Mutex<BatonStore>>, home: &Path) -> EnginePool {
        EnginePool {
            inner: Arc::new(Mutex::new(PoolState {
                store: Some(store),
                home: home.to_path_buf(),
                engines: BTreeMap::new(),
                stopped: false,
            })),
        }
    }

    #[cfg(test)]
    fn from_link(link: EngineLink) -> EnginePool {
        EnginePool::from_links(vec![link])
    }

    #[cfg(test)]
    fn from_links(links: Vec<EngineLink>) -> EnginePool {
        let home = links
            .first()
            .map(|link| link.home.clone())
            .unwrap_or_default();
        let mut engines = BTreeMap::new();
        for link in links {
            let root = link
                .root
                .canonicalize()
                .unwrap_or_else(|_| link.root.clone());
            engines.insert(root, PooledEngine { link, thread: None });
        }
        EnginePool {
            inner: Arc::new(Mutex::new(PoolState {
                store: None,
                home,
                engines,
                stopped: false,
            })),
        }
    }

    /// The environment name comes from the host home, so a queue-delete audit
    /// row is attributed even when no provider engine was started.
    pub(crate) fn environment(&self) -> String {
        let home = self
            .inner
            .lock()
            .ok()
            .map(|state| state.home.clone())
            .unwrap_or_default();
        crate::claim::installation_id(&home).unwrap_or_else(|| "unclaimed".into())
    }

    fn live_snapshot(
        &self,
        grant: Option<&crate::store::GrantSummary>,
        thread: &str,
    ) -> Option<(Option<String>, Option<String>)> {
        let state = self.inner.lock().ok()?;
        for (root, engine) in &state.engines {
            if grant
                .is_some_and(|grant| !crate::grants::allows_project(&grant.project_allowlist, root))
            {
                continue;
            }
            if let Some((text, reasoning)) = engine.link.live_snapshot(thread) {
                if text.is_some() || reasoning.is_some() {
                    return Some((text, reasoning));
                }
            }
        }
        None
    }

    fn last_turn_rejection(
        &self,
        grant: Option<&crate::store::GrantSummary>,
        thread: &str,
    ) -> Option<TurnRejectionRecord> {
        let state = self.inner.lock().ok()?;
        for (root, engine) in &state.engines {
            if grant
                .is_some_and(|grant| !crate::grants::allows_project(&grant.project_allowlist, root))
            {
                continue;
            }
            if let Some(rejection) = engine.link.last_turn_rejection(thread) {
                return Some(rejection);
            }
        }
        None
    }

    fn engine_for(&self, project: &Path) -> Result<EngineLink> {
        let project = project
            .canonicalize()
            .with_context(|| format!("resolve project {}", project.display()))?;
        if !project.is_dir() {
            anyhow::bail!("project {} is not a directory", project.display());
        }
        let mut state = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("engine pool lock poisoned"))?;
        if state.stopped {
            anyhow::bail!("engine pool is stopped");
        }
        if let Some(engine) = state.engines.get(&project) {
            return Ok(engine.link.clone());
        }
        let Some(store) = state.store.clone() else {
            anyhow::bail!("no engine is registered for {}", project.display());
        };
        let home = state.home.clone();
        let (link, thread) = start_engine(store, &home, &project);
        state.engines.insert(
            project,
            PooledEngine {
                link: link.clone(),
                thread: Some(thread),
            },
        );
        Ok(link)
    }

    fn has_allowed_engine(&self, allowlist: &[String]) -> bool {
        let Ok(state) = self.inner.lock() else {
            return false;
        };
        state
            .engines
            .keys()
            .any(|root| crate::grants::allows_project(allowlist, root))
    }

    fn list_approvals(&self, allowlist: &[String], thread: Option<&str>) -> Vec<Value> {
        let Ok(state) = self.inner.lock() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for (root, engine) in &state.engines {
            if crate::grants::allows_project(allowlist, root) {
                rows.extend(engine.link.list_approvals(thread));
            }
        }
        rows
    }

    fn take_approval(
        &self,
        allowlist: &[String],
        request: &str,
        choice: &str,
    ) -> Option<(EngineLink, TakenApproval)> {
        let state = self.inner.lock().ok()?;
        for (root, engine) in &state.engines {
            if !crate::grants::allows_project(allowlist, root) {
                continue;
            }
            if let Some(taken) = engine.link.take_approval(request, choice) {
                return Some((engine.link.clone(), taken));
            }
        }
        None
    }

    fn list_questions(&self, allowlist: &[String], thread: Option<&str>) -> Vec<Value> {
        let Ok(state) = self.inner.lock() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for (root, engine) in &state.engines {
            if crate::grants::allows_project(allowlist, root) {
                rows.extend(engine.link.list_questions(thread));
            }
        }
        rows
    }

    fn take_question(
        &self,
        allowlist: &[String],
        request: &str,
        answers: &[crate::types::QuestionAnswer],
    ) -> std::result::Result<(EngineLink, TakenQuestion), QuestionTakeError> {
        let state = self.inner.lock().map_err(|_| QuestionTakeError::NotFound)?;
        for (root, engine) in &state.engines {
            if !crate::grants::allows_project(allowlist, root) {
                continue;
            }
            match engine.link.take_question(request, answers) {
                Ok(taken) => return Ok((engine.link.clone(), taken)),
                Err(QuestionTakeError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Err(QuestionTakeError::NotFound)
    }

    fn quit_all(&self) {
        if let Ok(state) = self.inner.lock() {
            for engine in state.engines.values() {
                let _ = engine.link.sender.send(crate::runtime::EngineCommand::Quit);
            }
        }
    }

    fn stop_all(&self) {
        let engines = {
            let Ok(mut state) = self.inner.lock() else {
                return;
            };
            state.stopped = true;
            std::mem::take(&mut state.engines)
        };
        for (_, engine) in engines {
            let _ = engine.link.sender.send(crate::runtime::EngineCommand::Quit);
            if let Some(thread) = engine.thread {
                let _ = thread.join();
            }
        }
    }
}

/// The configured keys a host removes from every provider event before a
/// remote client sees it.
fn event_secrets(home: &Path, root: &Path) -> Vec<String> {
    let config = crate::config::resolve_config(home, root);
    let keys = crate::config::redaction_keys(home, &config);
    crate::redact::collect(keys.iter().map(String::as_str))
}

fn start_engine(
    store: Arc<Mutex<BatonStore>>,
    home: &Path,
    root: &Path,
) -> (EngineLink, std::thread::JoinHandle<()>) {
    let adapters = crate::runtime::build_adapters(&store, home, root);
    let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
    let (engine_event_sender, engine_event_receiver) = std::sync::mpsc::channel();
    let (turn_event_sender, turn_event_receiver) =
        std::sync::mpsc::channel::<(String, crate::adapters::TurnEvent)>();
    let approvals = Arc::new(Mutex::new(RemoteApprovals::default()));
    let questions = Arc::new(Mutex::new(RemoteQuestions::default()));
    let live = Arc::new(Mutex::new(LiveReplies::default()));
    let live_generation = Arc::new(AtomicU64::new(0));
    let event_secrets = event_secrets(home, root);
    let approval_sink = approvals.clone();
    let question_sink = questions.clone();
    let live_sink = live.clone();
    let live_store = store.clone();
    let sink_generation = live_generation.clone();
    let live_pending: PendingLiveText = Arc::new(Mutex::new(std::collections::HashMap::new()));
    let flush_pending = live_pending.clone();
    let flush_store = store.clone();
    let flush_generation = live_generation.clone();
    // Deltas are coalesced for 250 ms, and a timer publishes the last text
    // even when no further delta arrives, so a turn waiting on a tool or
    // approval does not leave MCP readers behind the socket view.
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let due: Vec<(String, String, u64)> = {
            let Ok(mut pending) = flush_pending.lock() else {
                continue;
            };
            let now = std::time::Instant::now();
            let ids: Vec<String> = pending
                .iter()
                .filter(|(_, (_, at, _))| *at <= now)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| {
                    pending
                        .remove(&id)
                        .map(|(text, _, generation)| (id, text, generation))
                })
                .collect()
        };
        for (thread_id, text, generation) in due {
            if generation != flush_generation.load(Ordering::SeqCst) {
                continue;
            }
            if let Ok(store) = flush_store.lock() {
                if generation == flush_generation.load(Ordering::SeqCst) {
                    let _ = store.set_live_reply(&thread_id, &text);
                }
            }
        }
    });
    std::thread::spawn(move || {
        for (thread_id, mut event) in turn_event_receiver {
            crate::runtime::redact_turn_event(&mut event, &event_secrets);
            match event {
                crate::adapters::TurnEvent::TextDelta { text } => {
                    let generation = sink_generation.load(Ordering::SeqCst);
                    let current = if let Ok(mut live) = live_sink.lock() {
                        live.append(thread_id.as_str(), &text);
                        live.get(thread_id.as_str())
                    } else {
                        None
                    };
                    if let Some(current) = current {
                        if let Ok(mut pending) = live_pending.lock() {
                            pending.insert(
                                thread_id.clone(),
                                (
                                    current,
                                    std::time::Instant::now()
                                        + std::time::Duration::from_millis(250),
                                    generation,
                                ),
                            );
                        }
                    }
                }
                crate::adapters::TurnEvent::ReasoningDelta { text } => {
                    if let Ok(mut live) = live_sink.lock() {
                        live.append_reasoning(thread_id.as_str(), &text);
                    }
                }
                crate::adapters::TurnEvent::ToolStarted { .. } => {
                    if let Ok(mut live) = live_sink.lock() {
                        live.mark_tool_started(thread_id.as_str());
                    }
                }
                crate::adapters::TurnEvent::AssistantText { text } => {
                    let generation = sink_generation.load(Ordering::SeqCst);
                    if let Ok(mut live) = live_sink.lock() {
                        live.set(thread_id.as_str(), &text);
                    }
                    if let Ok(mut pending) = live_pending.lock() {
                        pending.remove(&thread_id);
                    }
                    if let Ok(store) = live_store.lock() {
                        if generation == sink_generation.load(Ordering::SeqCst) {
                            let _ = store.set_live_reply(&thread_id, &text);
                        }
                    }
                }
                crate::adapters::TurnEvent::ApprovalRequest {
                    id,
                    kind,
                    summary,
                    choices,
                    respond,
                } => {
                    if let Ok(mut approvals) = approval_sink.lock() {
                        approvals.insert(thread_id, id, kind, summary, choices, respond);
                    }
                }
                crate::adapters::TurnEvent::QuestionRequest {
                    id,
                    questions,
                    source: _,
                    respond,
                } => {
                    if questions.is_empty() {
                        let _ = respond.send(Vec::new());
                    } else if let Ok(mut pending) = question_sink.lock() {
                        pending.insert(thread_id, id, questions, respond);
                    }
                }
                crate::adapters::TurnEvent::TurnCompleted { .. }
                | crate::adapters::TurnEvent::TurnFailed { .. }
                | crate::adapters::TurnEvent::TurnInterrupted { .. } => {
                    if let Ok(mut approvals) = approval_sink.lock() {
                        approvals.clear_thread(&thread_id);
                    }
                    if let Ok(mut questions) = question_sink.lock() {
                        questions.clear_thread(&thread_id);
                    }
                    sink_generation.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut live) = live_sink.lock() {
                        live.clear(thread_id.as_str());
                    }
                    if let Ok(mut pending) = live_pending.lock() {
                        pending.remove(&thread_id);
                    }
                    if let Ok(store) = live_store.lock() {
                        let _ = store.clear_live_reply(&thread_id);
                    }
                }
                _ => {}
            }
        }
    });
    let engine_store = store.clone();
    let engine_home = home.to_path_buf();
    let thread = std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("baton: engine runtime: {error}");
                return;
            }
        };
        let (interrupts, steers) = runtime.block_on(async {
            let mut interrupts = Vec::new();
            let mut steers = Vec::new();
            for adapter in &adapters {
                let adapter = adapter.lock().await;
                interrupts.push((adapter.id(), adapter.interrupt_handle()));
                if let Some(steer) = adapter.steer_handle() {
                    steers.push((adapter.id(), steer));
                }
            }
            (interrupts, steers)
        });
        if let Err(error) = runtime.block_on(crate::runtime::run_engine(
            engine_store,
            crate::runtime::EngineInput {
                home: engine_home,
                adapters,
                interrupt_handles: interrupts,
                steer_handles: steers,
                command_receiver,
                engine_event_sender,
                turn_event_sender,
            },
        )) {
            eprintln!("baton: engine stopped: {error}");
        }
    });
    let link = EngineLink::with_live(
        command_sender,
        home.to_path_buf(),
        root.to_path_buf(),
        approvals,
        questions,
        live,
        live_generation,
    );
    let sinks = EngineEventSinks {
        steer_outcomes: link.steer_outcomes.clone(),
        pending_drains: link.pending_drains.clone(),
        turn_rejections: link.turn_rejections.clone(),
        store: store.clone(),
        home: home.to_path_buf(),
    };
    // The host has no UI to consume engine events. Turn events are read to
    // keep remote interactions alive and to drop them when their turn ends.
    // Steer verdicts are kept for the request waiting on them. A queued
    // follow-up whose submit is rejected goes back to the queue here, because
    // the store can report the previous turn settled just before the engine
    // releases its in-memory active-thread claim. A refused direct submit is
    // kept as the thread's last rejection so `messages` can report it.
    std::thread::spawn(move || {
        for event in engine_event_receiver {
            handle_engine_event(&sinks, event);
        }
    });
    (link, thread)
}

/// The shared sinks the host's engine-event drain updates.
struct EngineEventSinks {
    steer_outcomes: SteerOutcomes,
    pending_drains: PendingDrains,
    turn_rejections: TurnRejections,
    store: Arc<Mutex<BatonStore>>,
    home: PathBuf,
}

fn push_steer_outcome(outcomes: &SteerOutcomes, record: SteerOutcomeRecord) {
    if let Ok(mut outcomes) = outcomes.lock() {
        outcomes.push(record);
        if outcomes.len() > 64 {
            let excess = outcomes.len() - 64;
            outcomes.drain(0..excess);
        }
    }
}

fn handle_engine_event(sinks: &EngineEventSinks, event: crate::runtime::EngineEvent) {
    match event {
        crate::runtime::EngineEvent::SteerDelivered { thread_id, text } => {
            push_steer_outcome(
                &sinks.steer_outcomes,
                SteerOutcomeRecord {
                    thread_id,
                    text,
                    delivered: true,
                    reason: None,
                },
            );
        }
        crate::runtime::EngineEvent::SteerRejected {
            thread_id,
            text,
            reason,
        } => {
            push_steer_outcome(
                &sinks.steer_outcomes,
                SteerOutcomeRecord {
                    thread_id,
                    text,
                    delivered: false,
                    reason: Some(reason),
                },
            );
        }
        crate::runtime::EngineEvent::UserEcho {
            drain_id: Some(drain_id),
            ..
        } => {
            if let Ok(mut pending) = sinks.pending_drains.lock() {
                pending.remove(&drain_id);
            }
        }
        crate::runtime::EngineEvent::TurnRejected {
            thread_id,
            text: _,
            reason,
            retry,
            drain_id,
        } => {
            let restored_text = drain_id.and_then(|drain_id| {
                let mut pending = sinks.pending_drains.lock().ok()?;
                match pending.get(&drain_id) {
                    Some(drain) if drain.thread_id == thread_id => {
                        pending.remove(&drain_id).map(|drain| drain.queued_text)
                    }
                    _ => None,
                }
            });
            if let Some(queued_text) = restored_text {
                if let Ok(store) = sinks.store.lock() {
                    let _ = store.enqueue_message(&thread_id, &queued_text);
                    let installation = crate::claim::installation_id(&sinks.home)
                        .unwrap_or_else(|| "unclaimed".into());
                    if let Ok(event) = crate::audit::event(
                        crate::audit::HOST_ENGINE_ACTOR,
                        &installation,
                        Some(&thread_id),
                        Some(&thread_id),
                        crate::audit::AuditAction::QueueAdd,
                        &json!({
                            "thread_id": thread_id,
                            "restored": true,
                            "reason": reason,
                        }),
                    ) {
                        let _ = store.append_audit_event(&event);
                    }
                }
            }
            let recorded = TurnRejectionRecord {
                seq: NEXT_TURN_REJECTION_SEQ.fetch_add(1, Ordering::SeqCst),
                reason,
                retry,
            };
            if let Ok(mut rejections) = sinks.turn_rejections.lock() {
                rejections.insert(thread_id, recorded);
            }
        }
        _ => {}
    }
}

/// The host's provider engines, one per project.
pub struct ServeEngine {
    pool: EnginePool,
}

impl ServeEngine {
    pub fn start(store: Arc<Mutex<BatonStore>>, home: &Path, root: &Path) -> Result<ServeEngine> {
        let pool = EnginePool::new(store, home);
        pool.engine_for(root)?;
        Ok(ServeEngine { pool })
    }

    pub fn pool(&self) -> EnginePool {
        self.pool.clone()
    }

    pub fn stop(&mut self) {
        self.pool.stop_all();
    }
}

impl Drop for ServeEngine {
    fn drop(&mut self) {
        self.pool.quit_all();
    }
}

/// Accepts same-user clients until a signal arrives. Every client task is
/// aborted before the socket file is removed, so the store lock can be
/// released and shutdown cannot race a request.
#[cfg(unix)]
pub async fn socket_loop(
    listener: StdUnixListener,
    store: Arc<Mutex<BatonStore>>,
    home: &Path,
    path: &Path,
    engine: Option<EnginePool>,
) -> Result<()> {
    let listener = TokioUnixListener::from_std(listener).context("register the host socket")?;
    let pty = crate::pty_host::PtyRegistry::default();
    let remote = crate::remote::RemoteHub::new(
        store.clone(),
        home.to_path_buf(),
        engine.clone(),
        pty.clone(),
    );
    remote.restore();
    let host_target = HostStoreTarget::from_store(&store);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    // The host terminal is the pairing surface. A daemonized host sees EOF
    // immediately and keeps serving with no host commands.
    let (host_sender, mut host_receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if host_sender.send(line).is_err() {
                break;
            }
        }
    });
    let mut stdin_open = true;
    let mut clients = Vec::new();
    let result = loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break Ok(()),
            _ = terminate.recv() => break Ok(()),
            line = host_receiver.recv(), if stdin_open => {
                match line {
                    Some(line) => {
                        let store = store.clone();
                        let home = home.to_path_buf();
                        if let Err(error) = tokio::task::spawn_blocking(move || {
                            handle_host_command(&store, &home, &line);
                        })
                        .await
                        {
                            eprintln!("baton: host command failed: {error}");
                        }
                    }
                    None => stdin_open = false,
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _address)) => {
                        let store = store.clone();
                            let engine = engine.clone();
                            let home = home.to_path_buf();
                            let pty = pty.clone();
                            let host_target = host_target.clone();
                            let remote = Some(remote.clone());
                            clients.push(tokio::spawn(async move {
                                if let Err(error) = serve_socket_client(
                                    store,
                                    stream,
                                    engine,
                                    home,
                                    pty,
                                    host_target,
                                    remote,
                                )
                                .await
                                {
                                eprintln!("baton: socket client ended: {error}");
                            }
                        }));
                    }
                    Err(error) => break Err(error).context("accept on the host socket"),
                }
            }
        }
    };
    remote.shutdown();
    for client in &clients {
        client.abort();
    }
    for client in clients {
        let _ = client.await;
    }
    drop(listener);
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("baton: socket cleanup: {error}"),
    }
    result
}

/// Accepts same-user clients on the per-user host pipe until Ctrl-C. The
/// default named-pipe ACL grants the creating user, SYSTEM, and administrators,
/// and remote clients are rejected, so every client runs as the host user like
/// the Unix socket's uid check. Each connected instance is replaced with a
/// fresh listening instance before the client is served.
#[cfg(windows)]
pub async fn socket_loop(
    pipe: PathBuf,
    store: Arc<Mutex<BatonStore>>,
    home: &Path,
    _path: &Path,
    engine: Option<EnginePool>,
) -> Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let pipe_name = pipe.to_string_lossy().to_string();
    let mut listener = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&pipe_name)
        .with_context(|| format!("create host pipe {pipe_name}"))?;
    let pty = crate::pty_host::PtyRegistry::default();
    let remote = crate::remote::RemoteHub::new(
        store.clone(),
        home.to_path_buf(),
        engine.clone(),
        pty.clone(),
    );
    remote.restore();
    let host_target = HostStoreTarget::from_store(&store);
    let mut clients = Vec::new();
    let result = loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break Ok(()),
            accepted = listener.connect() => {
                if let Err(error) = accepted {
                    break Err(error).context("accept on the host pipe");
                }
                let next = match ServerOptions::new().create(&pipe_name) {
                    Ok(next) => next,
                    Err(error) => break Err(error).context("create the next host pipe instance"),
                };
                let connected = std::mem::replace(&mut listener, next);
                let store = store.clone();
                let engine = engine.clone();
                let home = home.to_path_buf();
                let pty = pty.clone();
                let host_target = host_target.clone();
                let remote = Some(remote.clone());
                clients.push(tokio::spawn(async move {
                    if let Err(error) = serve_socket_client(
                        store,
                        connected,
                        engine,
                        home,
                        pty,
                        host_target,
                        remote,
                    )
                    .await
                    {
                        eprintln!("baton: pipe client ended: {error}");
                    }
                }));
            }
        }
    };
    remote.shutdown();
    for client in &clients {
        client.abort();
    }
    for client in clients {
        let _ = client.await;
    }
    drop(listener);
    result
}

#[cfg(not(any(unix, windows)))]
pub async fn socket_loop(
    _listener: (),
    _store: Arc<Mutex<BatonStore>>,
    _home: &Path,
    _path: &Path,
    _engine: Option<EnginePool>,
) -> Result<()> {
    anyhow::bail!("the host socket is not supported on this platform")
}

#[cfg(unix)]
fn handle_host_command(store: &Arc<Mutex<BatonStore>>, home: &Path, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let tokens = host_tokens(trimmed);
    let command = tokens.first().map(String::as_str).unwrap_or_default();
    match command {
        "help" => eprintln!(
            "baton: host commands: pair [--label <name>] [--scope <s>]... [--ceiling <mode>] [--project <path>]... [--expires-days N]; renew <id> [--days N]; schedule add --thread <id> --cron \"<expr>\" --prompt \"<text>\"; schedule list; schedule pause <id>; schedule resume <id>; schedule remove <id>; help"
        ),
        "pair" => match parse_pair(tokens.iter().skip(1).map(String::as_str).collect()) {
            Ok(request) => {
                let minted = {
                    let store = store.lock().unwrap();
                    crate::grants::mint(&store, home, &request)
                };
                match minted {
                    Ok(minted) => {
                        println!("{}", pair_url(&minted));
                        eprintln!(
                            "baton: paired {} with {} scopes, ceiling {}, projects {}, expires {}",
                            minted.summary.grant_id,
                            minted.summary.scopes.join(","),
                            minted.summary.permission_ceiling,
                            minted.summary.project_allowlist.len(),
                            minted.summary.expires_at
                        );
                    }
                    Err(error) => eprintln!("baton: pair failed: {error}"),
                }
            }
            Err(error) => eprintln!("baton: {error}"),
        },
        "renew" => match parse_renew(tokens.iter().skip(1).map(String::as_str).collect()) {
            Ok((grant_id, days)) => {
                let renewed = {
                    let store = store.lock().unwrap();
                    crate::grants::renew(&store, &grant_id, days)
                };
                match renewed {
                    Ok(crate::grants::RenewOutcome::Renewed(payload)) => eprintln!(
                        "baton: renewed {} until {} (was {})",
                        payload.grant.grant_id, payload.grant.expires_at, payload.previous_expires_at
                    ),
                    Ok(crate::grants::RenewOutcome::Missing) => {
                        eprintln!("baton: no grant matches {grant_id}")
                    }
                    Ok(crate::grants::RenewOutcome::Revoked) => {
                        eprintln!("baton: {grant_id} is revoked; pair the client again")
                    }
                    Err(error) => eprintln!("baton: renew failed: {error}"),
                }
            }
            Err(error) => eprintln!("baton: {error}"),
        },
        "schedule" => handle_host_schedule(store, home, &tokens[1..]),
        other => eprintln!("baton: unknown host command {other}; type help"),
    }
}

/// Splits a host-terminal line into tokens. A single or double quoted token may
/// contain spaces, and a backslash escapes the next character.
fn host_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in line.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(open) = quote {
            if character == open {
                quote = None;
            } else {
                current.push(character);
            }
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            continue;
        }
        if character.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
    }
    if escaped {
        current.push('\\');
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(unix)]
fn handle_host_schedule(store: &Arc<Mutex<BatonStore>>, home: &Path, args: &[String]) {
    let Some(action) = args.first().map(String::as_str) else {
        eprintln!("baton: use schedule add|list|remove");
        return;
    };
    match action {
        "add" => {
            let parsed = match parse_host_schedule_add(&args[1..]) {
                Ok(parsed) => parsed,
                Err(error) => {
                    eprintln!("baton: {error}");
                    return;
                }
            };
            let thread = {
                let guard = store.lock().unwrap();
                match guard.get_thread(&parsed.thread) {
                    Ok(Some(thread)) => thread,
                    Ok(None) => match guard
                        .list_threads(None)
                        .unwrap_or_default()
                        .into_iter()
                        .find(|thread| thread.id.starts_with(&parsed.thread))
                    {
                        Some(thread) => thread,
                        None => {
                            eprintln!("baton: no thread matches {}", parsed.thread);
                            return;
                        }
                    },
                    Err(error) => {
                        eprintln!("baton: cannot read thread: {error}");
                        return;
                    }
                }
            };
            let expression = match crate::schedule::parse(&parsed.cron) {
                Ok(expression) => expression,
                Err(error) => {
                    eprintln!("baton: {error}");
                    return;
                }
            };
            let next = match crate::schedule::next_after_in(&expression, chrono::Local::now()) {
                Ok(next) => next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                Err(error) => {
                    eprintln!("baton: {error}");
                    return;
                }
            };
            let row = {
                let guard = store.lock().unwrap();
                match guard.add_schedule(&thread.id, &parsed.prompt, &parsed.cron, &next) {
                    Ok(row) => row,
                    Err(error) => {
                        eprintln!("baton: cannot add schedule: {error}");
                        return;
                    }
                }
            };
            let audit = crate::audit::event(
                crate::audit::HOST_TERMINAL_ACTOR,
                &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
                Some(&row.id),
                Some(&thread.id),
                crate::audit::AuditAction::ScheduleAdd,
                &serde_json::json!({
                    "thread_id": thread.id,
                    "expression": row.expression,
                    "next_run_at": row.next_run_at,
                }),
            );
            let audit = match audit {
                Ok(audit) => audit,
                Err(error) => {
                    let _ = store.lock().unwrap().remove_schedule(&row.id);
                    eprintln!("baton: cannot audit schedule: {error}; not added");
                    return;
                }
            };
            if let Err(error) = store.lock().unwrap().append_audit_event(&audit) {
                let _ = store.lock().unwrap().remove_schedule(&row.id);
                eprintln!("baton: cannot audit schedule: {error}; not added");
                return;
            }
            eprintln!(
                "baton: schedule {} next {} thread {} {}",
                &row.id[..8.min(row.id.len())],
                row.next_run_at,
                &thread.id[..8.min(thread.id.len())],
                row.expression
            );
        }
        "list" => {
            let schedules = store.lock().unwrap().list_schedules().unwrap_or_default();
            if schedules.is_empty() {
                eprintln!("baton: schedules: empty");
            } else {
                for row in schedules {
                    let prompt: String = row.prompt.chars().take(60).collect();
                    eprintln!(
                        "baton: {} next {} thread {} {} {}",
                        &row.id[..8.min(row.id.len())],
                        row.next_run_at,
                        &row.thread_id[..8.min(row.thread_id.len())],
                        row.expression,
                        prompt
                    );
                }
            }
        }
        "pause" => {
            let Some(prefix) = args.get(1) else {
                eprintln!("baton: schedule pause needs an id");
                return;
            };
            let Some(row) = resolve_host_schedule(store, prefix) else {
                return;
            };
            let paused = store.lock().unwrap().pause_schedule(&row.id);
            match paused {
                Ok(true) => {
                    let audit = crate::audit::event(
                        crate::audit::HOST_TERMINAL_ACTOR,
                        &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
                        Some(&row.id),
                        Some(&row.thread_id),
                        crate::audit::AuditAction::SchedulePause,
                        &serde_json::json!({
                            "thread_id": row.thread_id,
                            "expression": row.expression,
                        }),
                    );
                    match audit.and_then(|audit| store.lock().unwrap().append_audit_event(&audit)) {
                        Ok(_) => {
                            eprintln!("baton: schedule {} paused", &row.id[..8.min(row.id.len())])
                        }
                        Err(error) => eprintln!("baton: schedule paused but audit failed: {error}"),
                    }
                }
                Ok(false) => eprintln!(
                    "baton: schedule {} is already paused",
                    &row.id[..8.min(row.id.len())]
                ),
                Err(error) => eprintln!("baton: cannot pause schedule: {error}"),
            }
        }
        "resume" => {
            let Some(prefix) = args.get(1) else {
                eprintln!("baton: schedule resume needs an id");
                return;
            };
            let Some(row) = resolve_host_schedule(store, prefix) else {
                return;
            };
            if row.enabled {
                eprintln!(
                    "baton: schedule {} is already running",
                    &row.id[..8.min(row.id.len())]
                );
                return;
            }
            let expression = match crate::schedule::parse(&row.expression) {
                Ok(expression) => expression,
                Err(error) => {
                    eprintln!("baton: {error}");
                    return;
                }
            };
            let next = match crate::schedule::next_after_in(&expression, chrono::Local::now()) {
                Ok(next) => next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                Err(error) => {
                    eprintln!("baton: {error}");
                    return;
                }
            };
            let resumed = store.lock().unwrap().resume_schedule(&row.id, &next);
            match resumed {
                Ok(true) => {
                    let audit = crate::audit::event(
                        crate::audit::HOST_TERMINAL_ACTOR,
                        &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
                        Some(&row.id),
                        Some(&row.thread_id),
                        crate::audit::AuditAction::ScheduleResume,
                        &serde_json::json!({
                            "thread_id": row.thread_id,
                            "expression": row.expression,
                            "next_run_at": next,
                        }),
                    );
                    match audit.and_then(|audit| store.lock().unwrap().append_audit_event(&audit)) {
                        Ok(_) => eprintln!(
                            "baton: schedule {} resumed next {next}",
                            &row.id[..8.min(row.id.len())]
                        ),
                        Err(error) => {
                            eprintln!("baton: schedule resumed but audit failed: {error}")
                        }
                    }
                }
                Ok(false) => eprintln!(
                    "baton: schedule {} is already running",
                    &row.id[..8.min(row.id.len())]
                ),
                Err(error) => eprintln!("baton: cannot resume schedule: {error}"),
            }
        }
        "remove" => {
            let Some(prefix) = args.get(1) else {
                eprintln!("baton: schedule remove needs an id");
                return;
            };
            let Some(row) = resolve_host_schedule(store, prefix) else {
                return;
            };
            if let Err(error) = store.lock().unwrap().remove_schedule(&row.id) {
                eprintln!("baton: cannot remove schedule: {error}");
                return;
            }
            let audit = crate::audit::event(
                crate::audit::HOST_TERMINAL_ACTOR,
                &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
                Some(&row.id),
                Some(&row.thread_id),
                crate::audit::AuditAction::ScheduleRemove,
                &serde_json::json!({ "thread_id": row.thread_id }),
            );
            match audit.and_then(|audit| store.lock().unwrap().append_audit_event(&audit)) {
                Ok(_) => eprintln!("baton: schedule {} removed", &row.id[..8.min(row.id.len())]),
                Err(error) => eprintln!("baton: schedule removed but audit failed: {error}"),
            }
        }
        other => eprintln!(
            "baton: unknown schedule action {other}; use add, list, pause, resume, or remove"
        ),
    }
}

#[cfg(unix)]
fn resolve_host_schedule(
    store: &Arc<Mutex<BatonStore>>,
    prefix: &str,
) -> Option<crate::store::ScheduleRow> {
    let schedules = store.lock().unwrap().list_schedules().unwrap_or_default();
    let matches: Vec<_> = schedules
        .into_iter()
        .filter(|row| row.id.starts_with(prefix))
        .collect();
    match matches.as_slice() {
        [] => {
            eprintln!("baton: no schedule matches {prefix}");
            None
        }
        [row] => Some(row.clone()),
        _ => {
            eprintln!("baton: schedule prefix {prefix} is ambiguous");
            None
        }
    }
}

#[cfg(unix)]
fn parse_host_schedule_add(args: &[String]) -> Result<HostScheduleAdd> {
    let mut thread = None;
    let mut cron = None;
    let mut prompt = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--thread" => {
                index += 1;
                thread = args.get(index).cloned();
                if thread.is_none() {
                    anyhow::bail!("--thread needs an id");
                }
            }
            "--cron" => {
                index += 1;
                cron = args.get(index).cloned();
                if cron.is_none() {
                    anyhow::bail!("--cron needs an expression");
                }
            }
            "--prompt" => {
                index += 1;
                prompt = args.get(index).cloned();
                if prompt.is_none() {
                    anyhow::bail!("--prompt needs text");
                }
            }
            other => anyhow::bail!("unknown schedule add option {other}"),
        }
        index += 1;
    }
    Ok(HostScheduleAdd {
        thread: thread.ok_or_else(|| anyhow::anyhow!("schedule add needs --thread"))?,
        cron: cron.ok_or_else(|| anyhow::anyhow!("schedule add needs --cron"))?,
        prompt: prompt.ok_or_else(|| anyhow::anyhow!("schedule add needs --prompt"))?,
    })
}

#[cfg(unix)]
struct HostScheduleAdd {
    thread: String,
    cron: String,
    prompt: String,
}

#[cfg(unix)]
fn parse_renew(args: Vec<&str>) -> Result<(String, i64)> {
    let mut grant_id = None;
    let mut days = crate::grants::DEFAULT_GRANT_DAYS;
    let mut index = 0;
    while index < args.len() {
        match args[index] {
            "--days" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--days needs a number"))?;
                days = value
                    .parse::<i64>()
                    .map_err(|_| anyhow::anyhow!("--days needs a number"))?;
            }
            other if other.starts_with("--") => {
                anyhow::bail!("unknown renew option {other}")
            }
            other => {
                if grant_id.replace(other.to_string()).is_some() {
                    anyhow::bail!("renew takes exactly one grant id");
                }
            }
        }
        index += 1;
    }
    let grant_id = grant_id.ok_or_else(|| anyhow::anyhow!("renew needs a grant id"))?;
    Ok((grant_id, days))
}

#[cfg(unix)]
fn parse_pair(args: Vec<&str>) -> Result<crate::grants::GrantRequest> {
    use crate::grants::{expiry_after_days, GrantRequest, Scope, DEFAULT_GRANT_DAYS};
    use crate::types::PermissionMode;

    let mut scopes = vec![Scope::Read, Scope::Operate];
    let mut scopes_set = false;
    let mut label = None;
    let mut ceiling = PermissionMode::Default;
    let mut projects = Vec::new();
    let mut expires_days = DEFAULT_GRANT_DAYS;
    let mut index = 0;
    while index < args.len() {
        match args[index] {
            "--label" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--label needs a name"))?;
                label = Some((*value).to_string());
            }
            "--scope" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--scope needs a scope"))?;
                let scope =
                    Scope::parse(value).ok_or_else(|| anyhow::anyhow!("unknown scope {value}"))?;
                if !scopes_set {
                    scopes.clear();
                    scopes_set = true;
                }
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            "--ceiling" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--ceiling needs a mode"))?;
                if *value == "bypassPermissions" {
                    anyhow::bail!("ceiling: bypassPermissions is not grantable");
                }
                ceiling = PermissionMode::parse(value)
                    .ok_or_else(|| anyhow::anyhow!("unknown ceiling {value}"))?;
            }
            "--project" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--project needs a path"))?;
                let path = Path::new(value);
                if !path.is_absolute() {
                    anyhow::bail!("--project must be absolute: {value}");
                }
                let canonical = path
                    .canonicalize()
                    .with_context(|| format!("resolve project {}", path.display()))?;
                let canonical = canonical.to_string_lossy().to_string();
                if !projects.contains(&canonical) {
                    projects.push(canonical);
                }
            }
            "--expires-days" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--expires-days needs a number"))?;
                expires_days = value
                    .parse::<i64>()
                    .map_err(|_| anyhow::anyhow!("--expires-days needs a number"))?;
                if expires_days <= 0 {
                    anyhow::bail!("--expires-days must be positive");
                }
            }
            other => anyhow::bail!("unknown pair option {other}"),
        }
        index += 1;
    }
    let mut request = GrantRequest::new(scopes);
    request.label = label;
    request.permission_ceiling = ceiling;
    request.project_allowlist = projects;
    request.expires_at = expiry_after_days(expires_days);
    Ok(request)
}

#[cfg(unix)]
fn pair_url(minted: &crate::grants::MintedGrant) -> String {
    format!(
        "baton://local#grant={}&secret={}",
        minted.summary.grant_id, minted.secret
    )
}

fn socket_line_command(line: &str) -> Option<String> {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value["command"].as_str().map(str::to_string))
}

/// The reply body every `ping` carries, whether it arrives on the host socket
/// or the native host's stdio loop.
fn ping_result() -> Value {
    json!({
        "pong": true,
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": PROTOCOL_VERSION,
        "commit": crate::version::COMMIT,
    })
}

/// Answers a `ping` line without the store lock or the socket reader loop.
/// A long git, task, provider, or import command can hold the store; a
/// readiness probe has to answer anyway or Chrome tears down a healthy native
/// messaging port. The envelope checks match `handle_socket_line_with_pty`:
/// a valid protocol version is enough, so an older client that omits `kind`
/// still gets a pong.
fn ping_line_response(line: &str) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return error_response(Value::Null, "malformed_line", "line is not JSON");
    };
    if value["v"].as_u64() != Some(PROTOCOL_VERSION) {
        return error_response(Value::Null, "bad_version", "unsupported protocol version");
    }
    response(value["id"].clone(), ping_result())
}

/// One client connection to the host. Unix streams verify the peer uid;
/// Windows named pipes rely on the default per-user pipe ACL.
trait HostClientStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static {
    fn check_peer(&self) -> std::result::Result<(), &'static str>;
}

#[cfg(unix)]
impl HostClientStream for tokio::net::UnixStream {
    fn check_peer(&self) -> std::result::Result<(), &'static str> {
        let peer = socket_peer_uid(self).map_err(|_| "cannot identify the client")?;
        let host = unsafe { libc::getuid() };
        if same_user(peer, host) {
            Ok(())
        } else {
            Err("the client does not run as the host user")
        }
    }
}

#[cfg(windows)]
impl HostClientStream for tokio::net::windows::named_pipe::NamedPipeServer {
    fn check_peer(&self) -> std::result::Result<(), &'static str> {
        // The named pipe's default ACL grants only this user, SYSTEM, and
        // administrators, and remote clients are rejected by Tokio.
        Ok(())
    }
}

/// File-backed store coordinates captured once when the host starts serving.
/// Boot, catalog, and chooser reads open a short-lived connection from these
/// instead of waiting behind the ordered worker's single `BatonStore` mutex.
#[derive(Clone)]
struct HostStoreTarget {
    db_path: PathBuf,
    host_id: Option<String>,
}

impl HostStoreTarget {
    fn from_store(store: &Mutex<BatonStore>) -> Option<Self> {
        let store = store.lock().unwrap();
        store.db_path().map(|path| Self {
            db_path: path.to_path_buf(),
            host_id: store.host_id().map(str::to_string),
        })
    }

    fn open(&self) -> Result<BatonStore> {
        BatonStore::open_host_connection(&self.db_path, self.host_id.as_deref())
    }
}

/// Runs `run` against a fresh host connection when the store is file-backed,
/// and otherwise falls back to the shared locked store (in-memory tests).
fn with_host_store<T>(
    shared: &Arc<Mutex<BatonStore>>,
    target: Option<&HostStoreTarget>,
    run: impl FnOnce(&BatonStore) -> T,
) -> T {
    if let Some(target) = target {
        if let Ok(store) = target.open() {
            return run(&store);
        }
    }
    let store = shared.lock().unwrap();
    run(&store)
}

/// Serves one client connection with precomputed file-backed store coordinates
/// so accepting a client never waits on the ordered worker's store mutex.
/// Unix passes a Unix stream and checks the peer uid; Windows passes a
/// connected named-pipe server whose default ACL already restricts the pipe to
/// this user.
async fn serve_socket_client<S>(
    store: Arc<Mutex<BatonStore>>,
    mut stream: S,
    engine: Option<EnginePool>,
    home: std::path::PathBuf,
    pty: crate::pty_host::PtyRegistry,
    host_target: Option<HostStoreTarget>,
    remote: Option<crate::remote::RemoteHub>,
) -> Result<()>
where
    S: HostClientStream,
{
    if let Err(message) = stream.check_peer() {
        let response = error_response(Value::Null, "peer_uid", message);
        let mut text = serde_json::to_string(&response)?;
        text.push('\n');
        let _ = stream.write_all(text.as_bytes()).await;
        return Ok(());
    }
    let (read, mut write) = tokio::io::split(stream);
    let (responses, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::spawn(async move {
        while let Some(mut text) = receiver.recv().await {
            text.push(b'\n');
            if write.write_all(&text).await.is_err() {
                break;
            }
        }
    });
    // Store-dependent requests run on one blocking worker in arrival order,
    // so a slow git, task, session, or provider command cannot finish after a
    // later selection (such as two back-to-back model changes) and overwrite
    // it. The reader loop stays free to answer pings while the worker waits.
    let (store_lines, mut store_lines_receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    let store_worker = {
        let store = store.clone();
        let engine = engine.clone();
        let home = home.clone();
        let pty = pty.clone();
        let remote = remote.clone();
        let responses = responses.clone();
        tokio::task::spawn_blocking(move || {
            while let Some(line) = store_lines_receiver.blocking_recv() {
                let response = {
                    let store = store.lock().unwrap();
                    handle_socket_line_full(
                        &store,
                        &home,
                        &line,
                        engine.as_ref(),
                        &pty,
                        remote.as_ref(),
                    )
                };
                if let Ok(text) = serde_json::to_vec(&response) {
                    if responses.send(text).is_err() {
                        break;
                    }
                }
            }
        })
    };
    let mut lines = BufReader::new(read).lines();
    let mut read_error = None;
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                read_error = Some(error);
                break;
            }
        };
        let command = socket_line_command(&line);
        if command.as_deref() == Some("ping") {
            // The Chrome native host multiplexes every extension request onto
            // one connection, and a readiness probe must answer even while a
            // git, task, provider, or import request holds the store.
            let text = serde_json::to_vec(&ping_line_response(&line))?;
            responses
                .send(text)
                .map_err(|_| anyhow::anyhow!("socket writer stopped"))?;
            continue;
        }
        if command.as_deref() == Some("local-import") {
            // The Chrome native host multiplexes every extension request onto
            // one connection, and a home directory scan can take seconds, so
            // local-import runs off the loop while the rest of the loop keeps
            // answering the requests queued behind it.
            let store = store.clone();
            let engine = engine.clone();
            let home = home.clone();
            let responses = responses.clone();
            let host_target = host_target.clone();
            tokio::task::spawn_blocking(move || {
                let response = handle_local_import_shared(
                    &store,
                    host_target.as_ref(),
                    &home,
                    &line,
                    engine.as_ref(),
                );
                if let Ok(text) = serde_json::to_vec(&response) {
                    let _ = responses.send(text);
                }
            });
            continue;
        }
        if matches!(
            command.as_deref(),
            Some(
                "harness-install-plan"
                    | "harness-install"
                    | "auth-test"
                    | "gateway-models-fetch"
                    | "update-check"
                    | "update-apply"
                    | "openbrowser-status"
                    | "openbrowser-ensure"
                    | "openbrowser-install"
                    | "speech-transcribe"
            )
        ) {
            // Installer planning probes the local binary, provider tests and
            // update downloads wait on the network, and OpenBrowser setup can
            // run an installer for up to five minutes. Verify the grant under
            // the store lock, then drop it so pings and other socket requests
            // stay responsive.
            let store = store.clone();
            let engine = engine.clone();
            let home = home.clone();
            let responses = responses.clone();
            let host_target = host_target.clone();
            tokio::task::spawn_blocking(move || {
                let response = handle_unlocked_onboarding_shared(
                    &store,
                    host_target.as_ref(),
                    &home,
                    engine.as_ref(),
                    &line,
                );
                if let Ok(text) = serde_json::to_vec(&response) {
                    let _ = responses.send(text);
                }
            });
            continue;
        }
        if matches!(
            command.as_deref(),
            Some(
                "status"
                    | "threads"
                    | "profiles"
                    | "harnesses"
                    | "models"
                    | "efforts"
                    | "auth-options"
                    | "project-list"
                    | "project-choice"
                    | "project-pick-folder"
                    | "project-pick-status"
            )
        ) {
            // The chooser and first-run setup fan out these requests together
            // with slow worker commands. Each opens its own short-lived store
            // connection so a held store lock cannot time out the setup page.
            let store = store.clone();
            let engine = engine.clone();
            let home = home.clone();
            let pty = pty.clone();
            let responses = responses.clone();
            let host_target = host_target.clone();
            tokio::task::spawn_blocking(move || {
                let response = with_host_store(&store, host_target.as_ref(), |fresh| {
                    handle_socket_line_with_pty(fresh, &home, &line, engine.as_ref(), &pty)
                });
                if let Ok(text) = serde_json::to_vec(&response) {
                    let _ = responses.send(text);
                }
            });
            continue;
        }
        // Credential probes, OS keychain calls, git and gh subprocesses,
        // browser-tool installs, session scans, attachment writes, and every
        // ordinary store request are handled in arrival order by the worker.
        if store_lines.send(line).is_err() {
            break;
        }
    }
    drop(store_lines);
    let _ = store_worker.await;
    drop(responses);
    let _ = writer.await;
    match read_error {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

/// Socket requests carry a grant id and secret. `ping` is the only request
/// answered without one, so a readiness probe needs no credential.
#[cfg(test)]
fn handle_socket_line(
    store: &BatonStore,
    home: &std::path::Path,
    line: &str,
    engine: Option<&EnginePool>,
) -> Value {
    handle_socket_line_with_pty(
        store,
        home,
        line,
        engine,
        &crate::pty_host::PtyRegistry::default(),
    )
}

fn schedule_run_json(row: &crate::store::ScheduleRunRow) -> Value {
    json!({
        "id": row.id,
        "schedule_id": row.schedule_id,
        "thread_id": row.thread_id,
        "trigger": row.trigger,
        "status": row.status,
        "fired_for": row.fired_for,
        "error": row.error,
        "created_at": row.created_at,
    })
}

fn schedule_socket_json(store: &BatonStore, row: &crate::store::ScheduleRow) -> Value {
    let thread_title = store
        .get_thread(&row.thread_id)
        .ok()
        .flatten()
        .map(|thread| thread.title);
    let last_run = store
        .list_schedule_runs(Some(&row.id), 1)
        .ok()
        .and_then(|runs| runs.into_iter().next())
        .map(|run| schedule_run_json(&run));
    json!({
        "id": row.id,
        "thread_id": row.thread_id,
        "thread_title": thread_title,
        "prompt": row.prompt,
        "expression": row.expression,
        "next_run_at": row.next_run_at,
        "last_run_at": row.last_run_at,
        "last_run": last_run,
        "created_at": row.created_at,
        "enabled": row.enabled,
        "claimed_at": row.claimed_at,
    })
}

fn mcp_harness_list(
    args: Option<&Map<String, Value>>,
    command: &str,
) -> std::result::Result<Vec<String>, String> {
    let Some(requested) = args
        .and_then(|args| args.get("harnesses"))
        .and_then(Value::as_array)
    else {
        return Err(format!(
            "{command} args.harnesses must be an array of harness names"
        ));
    };
    let mut harnesses: Vec<String> = Vec::new();
    for item in requested {
        let Some(name) = item.as_str() else {
            return Err(format!("{command} args.harnesses entries must be strings"));
        };
        if !crate::sync::MCP_SYNC_HARNESSES.contains(&name) {
            return Err(format!("unsupported MCP sync harness {name}"));
        }
        if !harnesses.iter().any(|existing| existing == name) {
            harnesses.push(name.to_string());
        }
    }
    if harnesses.is_empty() {
        return Err(format!(
            "{command} args.harnesses needs at least one harness"
        ));
    }
    Ok(harnesses)
}

fn find_socket_schedule(store: &BatonStore, id: &str) -> Result<crate::store::ScheduleRow, String> {
    store
        .list_schedules()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|row| row.id == id)
        .ok_or_else(|| "schedule was not found".to_string())
}

fn local_import_limit(args: Option<&Map<String, Value>>) -> usize {
    args.and_then(|args| args.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(crate::local_import::DEFAULT_IMPORT_LIMIT as u64)
        .min(crate::scanner::SESSION_SCAN_LIMIT as u64) as usize
}

fn same_skill_path(selected: &std::path::Path, resolved: &std::path::Path) -> bool {
    let canonical =
        |path: &std::path::Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(selected) == canonical(resolved)
}

fn next_socket_schedule_run(expression: &str) -> Result<String, String> {
    let parsed = crate::schedule::parse(expression).map_err(|error| error.to_string())?;
    let next = crate::schedule::next_after_in(&parsed, chrono::Local::now())
        .map_err(|error| error.to_string())?;
    Ok(next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// The grant scope a socket command needs. Anything not named here needs `read`.
fn socket_command_scope(command: &str) -> &'static str {
    match command {
        "submit"
        | "retry"
        | "queue-add"
        | "queue-clear"
        | "queue-delete"
        | "queue-edit"
        | "queue-drain"
        | "git-commit"
        | "git-switch-branch"
        | "git-push"
        | "git-pr-create"
        | "git-pr-review"
        | "git-pr-merge"
        | "steer"
        | "interrupt"
        | "session-import"
        | "trust-request"
        | "thread-create"
        | "thread-config"
        | "thread-permission"
        | "thread-goal"
        | "thread-archive"
        | "thread-unarchive"
        | "thread-delete"
        | "task-start"
        | "worker-keep-open"
        | "review-note-add"
        | "review-note-delete"
        | "review-notes-send"
        | "pty-open"
        | "pty-write"
        | "pty-close"
        | "pty-resize"
        | "attach-stage"
        | "local-import"
        | "mcp-sync"
        | "mcp-restore"
        | "skill-publish"
        | "openbrowser-install"
        | "openbrowser-ensure"
        | "harness-install"
        | "project-create"
        | "project-scratch"
        | "worktree-create"
        | "project-pick-folder"
        | "file-write"
        | "file-create"
        | "file-delete"
        | "schedule-add"
        | "schedule-trigger"
        | "schedule-pause"
        | "schedule-resume"
        | "schedule-remove"
        | "speech-transcribe" => "operate",
        "respond" | "answer" => "approve",
        "trust" => "trust",
        "auth-api-key"
        | "auth-save"
        | "auth-test"
        | "auth-login"
        | "auth-login-cancel"
        | "gateway-models-fetch"
        | "update-apply"
        | "tab-grant-create"
        | "tab-grant-revoke"
        | "git-settings-set"
        | "profile-use"
        | "remote-enable"
        | "remote-disable"
        | "remote-pair-code"
        | "remote-revoke" => "settings",
        "tab-action" | "tab-action-complete" | "tab-action-undo" | "tab-action-undo-complete" => {
            "operate"
        }
        _ => "read",
    }
}

/// Verifies the request's grant and required scope. Returns the verified
/// grant, `None` for `ping`, or the error response to send back.
fn verify_socket_grant(
    store: &BatonStore,
    value: &Value,
    command: &str,
    id: &Value,
) -> Result<Option<crate::store::GrantSummary>, Value> {
    if command == "ping" {
        return Ok(None);
    }
    let (Some(grant_id), Some(secret)) = (value["grant_id"].as_str(), value["secret"].as_str())
    else {
        return Err(error_response(
            id.clone(),
            "unauthenticated",
            "grant_id and secret are required",
        ));
    };
    let required = socket_command_scope(command);
    match crate::grants::verify(store, grant_id, secret) {
        Ok(verified) => {
            if !verified.scopes.iter().any(|scope| scope == required) {
                return Err(error_response(
                    id.clone(),
                    "not_permitted",
                    format!("the grant lacks the {required} scope"),
                ));
            }
            Ok(Some(verified))
        }
        Err(error) => {
            if let Some(refusal) = error.downcast_ref::<crate::grants::GrantRefusal>() {
                Err(error_response(
                    id.clone(),
                    refusal.code(),
                    refusal.to_string(),
                ))
            } else {
                Err(error_response(id.clone(), "internal", error.to_string()))
            }
        }
    }
}

fn bootstrap_label(value: &Value) -> String {
    let raw = value
        .get("args")
        .and_then(|args| args.get("label"))
        .and_then(Value::as_str)
        .unwrap_or("Chrome native host");
    let cleaned: String = raw
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "Chrome native host".to_string()
    } else {
        cleaned
    }
}

fn local_import_payload(report: &crate::local_import::LocalImportReport) -> Value {
    json!({
        "sessions_imported": report.sessions_imported,
        "sessions_failed": report.sessions_failed.len(),
        "mcp_servers_found": report.mcp_servers_found,
        "skills_found": report.skills_found,
    })
}

fn finish_local_import(
    id: Value,
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    engine: Option<&EnginePool>,
    result: anyhow::Result<crate::local_import::LocalImportReport>,
) -> Value {
    match result {
        Ok(report) => {
            let environment = engine
                .map(EnginePool::environment)
                .unwrap_or_else(|| "unclaimed".into());
            if let Ok(event) = crate::audit::grant_event(
                &grant.grant_id,
                &environment,
                None,
                None,
                crate::audit::AuditAction::LocalImport,
                &local_import_payload(&report),
            ) {
                let _ = store.append_audit_event(&event);
            }
            response(id, json!(report))
        }
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn openbrowser_status_response(home: &std::path::Path, id: Value, value: &Value) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let cwd = args
        .and_then(|args| args.get("cwd"))
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.to_path_buf());
    response(id, crate::openbrowser::status(&cwd))
}

fn run_openbrowser_ensure(value: &Value) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let cwd = args
        .and_then(|args| args.get("cwd"))
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::paths::user_home);
    let targets: Vec<String> = args
        .and_then(|args| args.get("targets"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    crate::openbrowser::ensure(&cwd, &targets)
}

fn record_openbrowser_ensure_audit(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    engine: Option<&EnginePool>,
    result: &Value,
) {
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let ok = result["ok"].as_bool().unwrap_or(false);
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        None,
        None,
        crate::audit::AuditAction::OpenBrowserInstall,
        &json!({"kind": "ensure", "ok": ok, "targets": result["mcp"]}),
    ) {
        let _ = store.append_audit_event(&event);
    }
}

fn run_openbrowser_install(
    home: &std::path::Path,
    value: &Value,
) -> std::result::Result<Value, (&'static str, String)> {
    let args = value.get("args").and_then(Value::as_object);
    let kind = args
        .and_then(|args| args.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let cwd = args
        .and_then(|args| args.get("cwd"))
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.to_path_buf());
    let internal = |error: anyhow::Error| ("internal", error.to_string());
    match kind {
        "cli" => crate::openbrowser::install_cli(&cwd).map_err(internal),
        "mcp" => {
            let target = args
                .and_then(|args| args.get("target"))
                .and_then(Value::as_str)
                .unwrap_or("claude");
            crate::openbrowser::install_mcp(&cwd, target).map_err(internal)
        }
        "skills" => crate::openbrowser::install_skills(&cwd).map_err(internal),
        _ => Err((
            "malformed_line",
            "unknown OpenBrowser install kind".to_string(),
        )),
    }
}

fn record_openbrowser_install_audit(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    engine: Option<&EnginePool>,
    request: &Value,
    result: &Value,
) {
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let kind = request
        .get("args")
        .and_then(|args| args.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let target = result.get("target").and_then(Value::as_str).unwrap_or("");
    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        None,
        None,
        crate::audit::AuditAction::OpenBrowserInstall,
        &json!({"kind": kind, "target": target, "ok": ok}),
    ) {
        let _ = store.append_audit_event(&event);
    }
}

/// Records one speech transcription request: the backend, the decoded size,
/// and the duration in readable metadata, the real outcome in the result
/// column, and never the audio or the recognized text.
fn record_speech_transcribe_audit(
    store: &crate::store::BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    audit: &crate::speech::SpeechAudit,
) {
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let metadata = audit.metadata_json();
    let event = match crate::audit::grant_event_with_result_and_metadata(
        &grant.grant_id,
        &environment,
        Some("speech"),
        None,
        crate::audit::AuditAction::SpeechTranscribe,
        &audit.payload_json(),
        audit.result(),
        Some(&metadata),
    ) {
        Ok(event) => event,
        Err(error) => {
            eprintln!("baton: speech transcription audit event not built: {error}");
            return;
        }
    };
    if let Err(error) = store.append_audit_event(&event) {
        eprintln!("baton: speech transcription audit row not saved: {error}");
    }
}

/// Runs install planning, provider connection probes, OpenBrowser setup, and
/// helper update checks off the socket loop without holding the store lock
/// during executable discovery, installer waits, version probes, or network
/// waits. The grant is checked under a short lock; audit rows and terminal
/// install jobs are recorded under another short lock before the response goes
/// out.
fn handle_unlocked_onboarding_shared(
    store: &Arc<Mutex<BatonStore>>,
    host_target: Option<&HostStoreTarget>,
    home: &std::path::Path,
    engine: Option<&EnginePool>,
    line: &str,
) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return error_response(Value::Null, "malformed_line", "line is not JSON");
    };
    if value["v"].as_u64() != Some(PROTOCOL_VERSION) {
        return error_response(Value::Null, "bad_version", "unsupported protocol version");
    }
    let id = value["id"].clone();
    let command = value["command"].as_str().unwrap_or_default();
    let grant = match with_host_store(store, host_target, |store| {
        verify_socket_grant(store, &value, command, &id)
    }) {
        Ok(Some(grant)) => grant,
        Ok(None) => return error_response(id, "not_permitted", format!("{command} needs a grant")),
        Err(response) => return response,
    };
    if command == "harness-install-plan" {
        return crate::host_commands::harness_install_plan(id, &value);
    }
    if command == "auth-test" {
        return crate::host_commands::auth_test(home, id, &value);
    }
    if command == "gateway-models-fetch" {
        return crate::host_commands::gateway_models_fetch(home, id, &value);
    }
    if command == "openbrowser-status" {
        return openbrowser_status_response(home, id, &value);
    }
    if command == "speech-transcribe" {
        let (response, audit) = crate::host_commands::speech_transcribe(home, id, &value);
        with_host_store(store, host_target, |store| {
            record_speech_transcribe_audit(store, engine, &grant, &audit);
        });
        return response;
    }
    if command == "openbrowser-ensure" {
        let result = run_openbrowser_ensure(&value);
        with_host_store(store, host_target, |store| {
            record_openbrowser_ensure_audit(store, &grant, engine, &result);
        });
        return response(id, result);
    }
    if command == "openbrowser-install" {
        return match run_openbrowser_install(home, &value) {
            Ok(result) => {
                with_host_store(store, host_target, |store| {
                    record_openbrowser_install_audit(store, &grant, engine, &value, &result);
                });
                response(id, result)
            }
            Err((code, message)) => error_response(id, code, message),
        };
    }
    if command == "update-check" {
        return crate::host_commands::update_check(id);
    }
    if command == "update-apply" {
        return crate::host_commands::update_apply(id);
    }
    let response = crate::host_commands::harness_install_inner(
        engine,
        &grant.grant_id,
        id,
        &value,
        crate::host_commands::onboarding_backend(),
    );
    if let Some(job_id) = response
        .get("result")
        .and_then(|result| result.get("job_id"))
        .and_then(Value::as_str)
    {
        with_host_store(store, host_target, |store| {
            crate::host_commands::finalize_onboarding_job_by_id(store, job_id);
        });
    }
    response
}

/// Runs one `local-import` line off the socket loop: verify the grant under
/// the store lock, scan and import without holding it, then write the audit
/// row under a short lock.
fn handle_local_import_shared(
    store: &Arc<Mutex<BatonStore>>,
    host_target: Option<&HostStoreTarget>,
    home: &std::path::Path,
    line: &str,
    engine: Option<&EnginePool>,
) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return error_response(Value::Null, "malformed_line", "line is not JSON");
    };
    if value["v"].as_u64() != Some(PROTOCOL_VERSION) {
        return error_response(Value::Null, "bad_version", "unsupported protocol version");
    }
    let id = value["id"].clone();
    let command = value["command"].as_str().unwrap_or_default();
    let grant = match with_host_store(store, host_target, |store| {
        verify_socket_grant(store, &value, command, &id)
    }) {
        Ok(Some(grant)) => grant,
        Ok(None) => return error_response(id, "not_permitted", "local-import needs a grant"),
        Err(response) => return response,
    };
    let args = value.get("args").and_then(Value::as_object);
    let cwd = args
        .and_then(|args| args.get("cwd"))
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.to_path_buf());
    let limit = local_import_limit(args);
    let sources = crate::local_import::LocalSources::from_environment();
    let result = crate::local_import::import_local_shared(store, home, &cwd, &sources, limit);
    with_host_store(store, host_target, |store| {
        finish_local_import(id, store, &grant, engine, result)
    })
}

/// A host-managed workspace for people who start without a folder. It lives
/// under Baton's private home and is reused across starts.
fn scratch_workspace_dir(baton_home: &std::path::Path) -> std::path::PathBuf {
    baton_home.join("scratch")
}

fn scratch_project_response(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    baton_home: &std::path::Path,
) -> Value {
    let scratch = scratch_workspace_dir(baton_home);
    let created = !scratch.is_dir();
    if let Err(error) = crate::claim::create_private_dir(&scratch) {
        return error_response(
            id,
            "invalid_project",
            format!("cannot create the scratch folder: {error}"),
        );
    }
    let root = match crate::projects::add_root(&scratch) {
        Ok(root) => root,
        Err(error) => return error_response(id, "invalid_project", error.to_string()),
    };
    let root_text = root.to_string_lossy().to_string();
    let name = crate::projects::project_name(&root_text);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let registered = match store.upsert_project(&root_text, &name, &now) {
        Ok(registered) => registered,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&root_text),
        None,
        crate::audit::AuditAction::ProjectCreate,
        &json!({
            "path": root_text,
            "name": name,
            "created": created,
            "registered": registered,
            "scratch": true,
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(
        id,
        json!({
            "path": root_text,
            "name": name,
            "created": created,
            "registered": registered,
        }),
    )
}

fn handle_socket_line_with_pty(
    store: &BatonStore,
    home: &std::path::Path,
    line: &str,
    engine: Option<&EnginePool>,
    pty: &crate::pty_host::PtyRegistry,
) -> Value {
    handle_socket_line_full(store, home, line, engine, pty, None)
}

fn handle_socket_line_full(
    store: &BatonStore,
    home: &std::path::Path,
    line: &str,
    engine: Option<&EnginePool>,
    pty: &crate::pty_host::PtyRegistry,
    remote: Option<&crate::remote::RemoteHub>,
) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return error_response(Value::Null, "malformed_line", "line is not JSON");
    };
    if value["v"].as_u64() != Some(PROTOCOL_VERSION) {
        return error_response(Value::Null, "bad_version", "unsupported protocol version");
    }
    let id = value["id"].clone();
    let command = value["command"].as_str().unwrap_or_default();
    // A same-uid native host can mint its own revocable grant. A same-uid
    // process can already read the grant files, so this adds no privilege.
    if command == "native-bootstrap" {
        let label = bootstrap_label(&value);
        let request = crate::grants::GrantRequest {
            label: Some(label),
            ..crate::grants::GrantRequest::new(vec![
                crate::grants::Scope::Read,
                crate::grants::Scope::Operate,
                crate::grants::Scope::Approve,
                crate::grants::Scope::Settings,
            ])
        };
        return match crate::grants::mint(store, home, &request) {
            Ok(minted) => response(
                id,
                json!({
                    "grant_id": minted.summary.grant_id,
                    "secret": minted.secret,
                }),
            ),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    let grant = match verify_socket_grant(store, &value, command, &id) {
        Ok(grant) => grant,
        Err(response) => return response,
    };
    if command == "auth-options" {
        return response(id, crate::host_commands::auth_options(home));
    }
    if command == "harnesses" {
        let cwd = value
            .get("args")
            .and_then(|args| args.get("cwd"))
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home.to_path_buf());
        return response(id, crate::host_catalog::harnesses(home, &cwd));
    }
    if command == "profiles" {
        let cwd = value
            .get("args")
            .and_then(|args| args.get("cwd"))
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home.to_path_buf());
        return response(id, crate::host_catalog::profiles(home, &cwd, store));
    }
    if command == "models" {
        let Some(provider) = value
            .get("args")
            .and_then(|args| args.get("provider"))
            .and_then(Value::as_str)
            .and_then(crate::types::ProviderId::parse)
        else {
            return error_response(id, "malformed_line", "models args.provider is required");
        };
        let profile = match value
            .get("args")
            .and_then(|args| args.get("profile"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(name) if name != "default" && !crate::config::is_safe_profile_name(name) => {
                return error_response(
                    id,
                    "malformed_line",
                    "models args.profile must be default or a safe profile name",
                );
            }
            other => other,
        };
        let cwd = value
            .get("args")
            .and_then(|args| args.get("cwd"))
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home.to_path_buf());
        return response(
            id,
            crate::host_catalog::models_for_profile(home, &cwd, provider, profile),
        );
    }
    if command == "efforts" {
        let Some(provider) = value
            .get("args")
            .and_then(|args| args.get("provider"))
            .and_then(Value::as_str)
            .and_then(crate::types::ProviderId::parse)
        else {
            return error_response(id, "malformed_line", "efforts args.provider is required");
        };
        return response(id, crate::host_catalog::efforts(provider));
    }
    if command == "openbrowser-status" {
        return openbrowser_status_response(home, id, &value);
    }
    if command == "openbrowser-ensure" {
        let grant = grant.expect("openbrowser-ensure requires a verified grant");
        let result = run_openbrowser_ensure(&value);
        record_openbrowser_ensure_audit(store, &grant, engine, &result);
        return response(id, result);
    }
    if command == "project-list" {
        let limit = value
            .get("args")
            .and_then(|args| args.get("limit"))
            .and_then(Value::as_u64)
            .map(|limit| limit as usize)
            .unwrap_or(crate::projects::DEFAULT_LIMIT);
        return match crate::projects::list(store, limit) {
            Ok(rows) => {
                let projects: Vec<Value> = rows
                    .into_iter()
                    .map(|row| {
                        json!({
                            "root": row.root,
                            "name": row.name,
                            "threads": row.threads,
                            "last_active": row.last_active,
                            "latest_thread": row.latest_thread,
                            "latest_title": row.latest_title,
                            "trusted": row.trusted,
                        })
                    })
                    .collect();
                response(id, json!({"projects": projects}))
            }
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "project-choice" {
        let args = value.get("args").and_then(Value::as_object);
        let input = args
            .and_then(|args| args.get("input"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let home_dir = crate::paths::user_home();
        return match crate::projects::resolve_choice(&home_dir, input) {
            Ok(choice) => response(
                id,
                json!({
                    "path": choice.path.to_string_lossy(),
                    "name": choice.name,
                    "exists": choice.exists,
                    "will_create": choice.will_create,
                    "is_git": choice.is_git,
                }),
            ),
            Err(message) => error_response(id, "invalid_project", message),
        };
    }
    if command == "project-pick-folder" {
        let grant = grant.expect("project-pick-folder requires a verified grant");
        return match crate::folder_picker::start("Choose a project folder") {
            Ok(pick_id) => {
                let environment = engine
                    .map(EnginePool::environment)
                    .unwrap_or_else(|| "unclaimed".into());
                if let Ok(event) = crate::audit::grant_event(
                    &grant.grant_id,
                    &environment,
                    None,
                    None,
                    crate::audit::AuditAction::FolderPick,
                    &json!({"pick_id": pick_id}),
                ) {
                    let _ = store.append_audit_event(&event);
                }
                response(id, json!({"pick_id": pick_id}))
            }
            Err(message) => error_response(id, "folder_picker_unavailable", message),
        };
    }
    if command == "project-pick-status" {
        let Some(pick_id) = value
            .get("args")
            .and_then(|args| args.get("pick_id"))
            .and_then(Value::as_str)
        else {
            return error_response(
                id,
                "malformed_line",
                "project-pick-status args.pick_id is required",
            );
        };
        return match crate::folder_picker::poll(pick_id) {
            Some(crate::folder_picker::PickOutcome::Pending) => {
                response(id, json!({"state": "pending"}))
            }
            Some(crate::folder_picker::PickOutcome::Done(path)) => {
                response(id, json!({"state": "done", "path": path}))
            }
            Some(crate::folder_picker::PickOutcome::Cancelled) => {
                response(id, json!({"state": "cancelled"}))
            }
            Some(crate::folder_picker::PickOutcome::Error(message)) => {
                response(id, json!({"state": "error", "message": message}))
            }
            None => error_response(id, "not_found", "folder pick is unknown or expired"),
        };
    }
    if command == "project-scratch" {
        let grant = grant.expect("project-scratch requires a verified grant");
        return scratch_project_response(store, engine, &grant, id, home);
    }
    if command == "project-create" {
        let grant = grant.expect("project-create requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let input = args
            .and_then(|args| args.get("input"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let home_dir = crate::paths::user_home();
        let choice = match crate::projects::resolve_choice(&home_dir, input) {
            Ok(choice) => choice,
            Err(message) => return error_response(id, "invalid_project", message),
        };
        let created = if choice.will_create {
            if let Err(error) = std::fs::create_dir_all(&choice.path) {
                return error_response(
                    id,
                    "invalid_project",
                    format!("cannot create {}: {error}", choice.path.display()),
                );
            }
            true
        } else {
            false
        };
        let root = match crate::projects::add_root(&choice.path) {
            Ok(root) => root,
            Err(error) => return error_response(id, "invalid_project", error.to_string()),
        };
        let root_text = root.to_string_lossy().to_string();
        let name = crate::projects::project_name(&root_text);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let registered = match store.upsert_project(&root_text, &name, &now) {
            Ok(registered) => registered,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&root_text),
            None,
            crate::audit::AuditAction::ProjectCreate,
            &json!({
                "path": root_text,
                "name": name,
                "created": created,
                "registered": registered,
            }),
        ) {
            let _ = store.append_audit_event(&event);
        }
        return response(
            id,
            json!({
                "path": root_text,
                "name": name,
                "created": created,
                "registered": registered,
            }),
        );
    }
    if command == "worktree-create" {
        let grant = grant.expect("worktree-create requires a verified grant");
        return worktree_create_request(store, home, engine, &grant, id, &value);
    }
    if command == "openbrowser-install" {
        let grant = grant.expect("openbrowser-install requires a verified grant");
        return match run_openbrowser_install(home, &value) {
            Ok(result) => {
                record_openbrowser_install_audit(store, &grant, engine, &value, &result);
                response(id, result)
            }
            Err((code, message)) => error_response(id, code, message),
        };
    }
    if command == "local-import" {
        let grant = grant.expect("local-import requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let cwd = args
            .and_then(|args| args.get("cwd"))
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home.to_path_buf());
        let limit = local_import_limit(args);
        let sources = crate::local_import::LocalSources::from_environment();
        let result = crate::local_import::import_local(store, home, &cwd, &sources, limit);
        return finish_local_import(id, store, &grant, engine, result);
    }
    if command == "skill-targets" {
        return response(id, json!({"targets": crate::local_import::skill_targets()}));
    }
    if command == "skill-publish" {
        let grant = grant.expect("skill-publish requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(skill) = args
            .and_then(|args| args.get("skill"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "skill-publish args.skill is required");
        };
        if !crate::skills::is_safe_skill_name(skill) {
            return error_response(
                id,
                "malformed_line",
                "skill-publish args.skill is not a safe skill name",
            );
        }
        let Some(from) = args
            .and_then(|args| args.get("from"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "skill-publish args.from is required");
        };
        let Some(to) = args
            .and_then(|args| args.get("to"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "skill-publish args.to is required");
        };
        if !crate::local_import::skill_targets()
            .iter()
            .any(|target| target.id == to)
        {
            return error_response(
                id,
                "malformed_line",
                format!("unsupported skill target {to}"),
            );
        }
        let cwd = args
            .and_then(|args| args.get("cwd"))
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home.to_path_buf());
        let replace = match args.and_then(|args| args.get("replace")) {
            Some(Value::Bool(replace)) => *replace,
            Some(Value::Null) | None => false,
            Some(_) => {
                return error_response(
                    id,
                    "malformed_line",
                    "skill-publish args.replace must be a boolean",
                )
            }
        };
        let selected_path = match args.and_then(|args| args.get("path")) {
            Some(Value::String(value)) if !value.trim().is_empty() => Some(value.clone()),
            Some(Value::Null) | None => None,
            Some(_) => {
                return error_response(
                    id,
                    "malformed_line",
                    "skill-publish args.path must be a string",
                )
            }
        };
        let sources = crate::local_import::LocalSources::from_environment();
        let Some(path) =
            crate::local_import::resolve_local_skill_at(Some(home), &cwd, &sources, skill, from)
        else {
            return error_response(
                id,
                "not_found",
                format!("skill {skill} from {from} was not found"),
            );
        };
        if let Some(selected) = selected_path {
            let selected = std::path::PathBuf::from(selected);
            let selected = if selected.is_absolute() {
                selected
            } else {
                cwd.join(selected)
            };
            if !same_skill_path(&selected, &path) {
                return error_response(
                    id,
                    "conflict",
                    format!(
                        "skill {skill} from {from} changed since it was listed; refresh and try again"
                    ),
                );
            }
        }
        return match crate::local_import::publish_local_skill(&path, from, to, replace) {
            Ok(report) => {
                let environment = engine
                    .map(EnginePool::environment)
                    .unwrap_or_else(|| "unclaimed".into());
                let payload = json!({
                    "skill": &report.skill,
                    "from": &report.from,
                    "to": &report.to,
                    "destination": &report.destination,
                    "published": report.published,
                    "already_published": report.already_published,
                    "updated": report.updated,
                });
                if let Ok(event) = crate::audit::grant_event(
                    &grant.grant_id,
                    &environment,
                    Some(&report.destination),
                    None,
                    crate::audit::AuditAction::SkillPublish,
                    &payload,
                ) {
                    let _ = store.append_audit_event(&event);
                }
                response(id, json!(report))
            }
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "mcp-sync" {
        let grant = grant.expect("mcp-sync requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let harnesses = match mcp_harness_list(args, "mcp-sync") {
            Ok(harnesses) => harnesses,
            Err(message) => return error_response(id, "malformed_line", message),
        };
        let registry = match crate::sync::load_mcp_registry(home) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        if registry.servers.is_empty() {
            return error_response(
                id,
                "conflict",
                "the Baton MCP registry is empty; run a local import before syncing",
            );
        }
        let outcome = crate::sync::sync_mcp_harnesses(&registry, &harnesses);
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let payload = json!({
            "harnesses": harnesses,
            "servers": outcome.servers,
            "changed": outcome
                .harnesses
                .iter()
                .filter(|entry| entry.changed)
                .map(|entry| entry.harness.clone())
                .collect::<Vec<_>>(),
            "backups": outcome
                .harnesses
                .iter()
                .filter_map(|entry| entry.backup.clone())
                .collect::<Vec<_>>(),
            "errors": outcome
                .harnesses
                .iter()
                .filter_map(|entry| {
                    entry
                        .error
                        .as_ref()
                        .map(|error| format!("{}: {error}", entry.harness))
                })
                .collect::<Vec<_>>(),
            "skipped": outcome
                .skipped
                .iter()
                .map(|server| format!("{}: {}", server.name, server.reason))
                .collect::<Vec<_>>(),
        });
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::McpSync,
            &payload,
        ) {
            let _ = store.append_audit_event(&event);
        }
        let failures: Vec<String> = outcome
            .harnesses
            .iter()
            .filter_map(|entry| {
                entry
                    .error
                    .as_ref()
                    .map(|error| format!("{}: {error}", entry.harness))
            })
            .collect();
        if !outcome.harnesses.is_empty() && failures.len() == outcome.harnesses.len() {
            return error_response(
                id,
                "internal",
                format!("MCP sync failed: {}", failures.join("; ")),
            );
        }
        return response(id, json!(outcome));
    }
    if command == "mcp-restore" {
        let grant = grant.expect("mcp-restore requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let harnesses = match mcp_harness_list(args, "mcp-restore") {
            Ok(harnesses) => harnesses,
            Err(message) => return error_response(id, "malformed_line", message),
        };
        let outcome = crate::sync::restore_mcp_backups(&harnesses);
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let payload = json!({
            "harnesses": harnesses,
            "restored": outcome
                .harnesses
                .iter()
                .filter(|entry| entry.restored)
                .map(|entry| entry.harness.clone())
                .collect::<Vec<_>>(),
            "errors": outcome
                .harnesses
                .iter()
                .filter_map(|entry| {
                    entry
                        .error
                        .as_ref()
                        .map(|error| format!("{}: {error}", entry.harness))
                })
                .collect::<Vec<_>>(),
        });
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::McpRestore,
            &payload,
        ) {
            let _ = store.append_audit_event(&event);
        }
        let failures: Vec<String> = outcome
            .harnesses
            .iter()
            .filter_map(|entry| {
                entry
                    .error
                    .as_ref()
                    .map(|error| format!("{}: {error}", entry.harness))
            })
            .collect();
        if !outcome.harnesses.is_empty() && failures.len() == outcome.harnesses.len() {
            return error_response(
                id,
                "internal",
                format!("MCP restore failed: {}", failures.join("; ")),
            );
        }
        return response(id, json!(outcome));
    }
    if command == "schedule-list" {
        return match store.list_schedules() {
            Ok(rows) => response(
                id,
                json!({
                    "schedules": rows
                        .iter()
                        .map(|row| schedule_socket_json(store, row))
                        .collect::<Vec<_>>()
                }),
            ),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "schedule-runs" {
        let args = value.get("args").and_then(Value::as_object);
        let schedule_id = args
            .and_then(|args| args.get("schedule"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let limit = args
            .and_then(|args| args.get("limit"))
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 50) as usize;
        return match store.list_schedule_runs(schedule_id, limit) {
            Ok(runs) => response(
                id,
                json!({
                    "runs": runs.iter().map(schedule_run_json).collect::<Vec<_>>(),
                }),
            ),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "schedule-trigger" {
        let grant = grant.expect("schedule-trigger requires a verified grant");
        let Some(engine) = engine else {
            return error_response(
                id,
                "not_implemented",
                "this host has no engine; start baton serve without --stdio",
            );
        };
        let args = value.get("args").and_then(Value::as_object);
        let Some(schedule_id) = args
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-trigger args.id is required");
        };
        let row = match find_socket_schedule(store, schedule_id) {
            Ok(row) => row,
            Err(error) => return error_response(id, "not_found", error),
        };
        let thread = match store.get_thread(&row.thread_id) {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                return error_response(
                    id,
                    "not_found",
                    format!("no thread matches {}", row.thread_id),
                )
            }
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        if thread.archived_at.is_some() {
            return error_response(id, "conflict", "the schedule thread is archived");
        }
        let link = match engine.engine_for(Path::new(&thread.cwd)) {
            Ok(link) => link,
            Err(error) => {
                return error_response(
                    id,
                    "wrong_project",
                    format!("cannot use project {}: {error}", thread.cwd),
                )
            }
        };
        let text = goal_prefixed_text(&thread, &row.prompt);
        let accepted = link.submit_automatic(&thread.id, &text, thread.permission_mode);
        let _ = store.clear_live_reply(&thread.id);
        if !accepted {
            return error_response(id, "conflict", "the engine refused the turn");
        }
        let run =
            match store.add_schedule_run(&row.id, &thread.id, "manual", "submitted", None, None) {
                Ok(run) => run,
                Err(error) => return error_response(id, "internal", error.to_string()),
            };
        let environment = engine.environment();
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&row.id),
            Some(&thread.id),
            crate::audit::AuditAction::ScheduleTrigger,
            &json!({
                "thread_id": &thread.id,
                "expression": &row.expression,
                "trigger": "manual",
                "run_id": &run.id,
            }),
        ) {
            let _ = store.append_audit_event(&event);
        }
        let _ = store.add_notification(
            &thread.id,
            "schedule",
            &format!("manual run: {}", row.expression),
        );
        return match find_socket_schedule(store, &row.id) {
            Ok(updated) => response(
                id,
                json!({
                    "run": schedule_run_json(&run),
                    "accepted": true,
                    "schedule": schedule_socket_json(store, &updated),
                }),
            ),
            Err(error) => error_response(id, "internal", error),
        };
    }
    if command == "schedule-add" {
        let grant = grant.expect("schedule-add requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(thread_id) = args
            .and_then(|args| args.get("thread"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-add args.thread is required");
        };
        let Some(cron) = args
            .and_then(|args| args.get("cron"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-add args.cron is required");
        };
        let Some(prompt) = args
            .and_then(|args| args.get("prompt"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-add args.prompt is required");
        };
        let thread = match store.get_thread(thread_id) {
            Ok(Some(thread)) => thread,
            Ok(None) => return error_response(id, "not_found", "thread was not found"),
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let next = match next_socket_schedule_run(cron) {
            Ok(next) => next,
            Err(error) => return error_response(id, "invalid_schedule", error),
        };
        let row = match store.add_schedule(&thread.id, prompt, cron, &next) {
            Ok(row) => row,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&row.id),
            Some(&thread.id),
            crate::audit::AuditAction::ScheduleAdd,
            &json!({
                "thread_id": &thread.id,
                "expression": &row.expression,
                "next_run_at": &row.next_run_at,
            }),
        ) {
            Ok(event) => event,
            Err(error) => {
                let _ = store.remove_schedule(&row.id);
                return error_response(id, "internal", format!("cannot audit schedule: {error}"));
            }
        };
        if let Err(error) = store.append_audit_event(&event) {
            let _ = store.remove_schedule(&row.id);
            return error_response(id, "internal", format!("cannot audit schedule: {error}"));
        }
        return response(id, json!({"schedule": schedule_socket_json(store, &row)}));
    }
    if command == "schedule-pause" {
        let grant = grant.expect("schedule-pause requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(schedule_id) = args
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-pause args.id is required");
        };
        let row = match find_socket_schedule(store, schedule_id) {
            Ok(row) => row,
            Err(error) => return error_response(id, "not_found", error),
        };
        if !row.enabled {
            return error_response(id, "conflict", "schedule is already paused");
        }
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&row.id),
            Some(&row.thread_id),
            crate::audit::AuditAction::SchedulePause,
            &json!({
                "thread_id": &row.thread_id,
                "expression": &row.expression,
            }),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        match store.pause_schedule_with_audit(&row.id, &event) {
            Ok(true) => {}
            Ok(false) => return error_response(id, "conflict", "schedule is already paused"),
            Err(error) => return error_response(id, "internal", error.to_string()),
        }
        return match find_socket_schedule(store, &row.id) {
            Ok(updated) => response(
                id,
                json!({"schedule": schedule_socket_json(store, &updated)}),
            ),
            Err(error) => error_response(id, "internal", error),
        };
    }
    if command == "schedule-resume" {
        let grant = grant.expect("schedule-resume requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(schedule_id) = args
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-resume args.id is required");
        };
        let row = match find_socket_schedule(store, schedule_id) {
            Ok(row) => row,
            Err(error) => return error_response(id, "not_found", error),
        };
        if row.enabled {
            return error_response(id, "conflict", "schedule is already running");
        }
        let next = match next_socket_schedule_run(&row.expression) {
            Ok(next) => next,
            Err(error) => return error_response(id, "invalid_schedule", error),
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&row.id),
            Some(&row.thread_id),
            crate::audit::AuditAction::ScheduleResume,
            &json!({
                "thread_id": &row.thread_id,
                "expression": &row.expression,
                "next_run_at": &next,
            }),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        match store.resume_schedule_with_audit(&row.id, &next, &event) {
            Ok(true) => {}
            Ok(false) => return error_response(id, "conflict", "schedule is already running"),
            Err(error) => return error_response(id, "internal", error.to_string()),
        }
        return match find_socket_schedule(store, &row.id) {
            Ok(updated) => response(
                id,
                json!({"schedule": schedule_socket_json(store, &updated)}),
            ),
            Err(error) => error_response(id, "internal", error),
        };
    }
    if command == "schedule-remove" {
        let grant = grant.expect("schedule-remove requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(schedule_id) = args
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(id, "malformed_line", "schedule-remove args.id is required");
        };
        let row = match find_socket_schedule(store, schedule_id) {
            Ok(row) => row,
            Err(error) => return error_response(id, "not_found", error),
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&row.id),
            Some(&row.thread_id),
            crate::audit::AuditAction::ScheduleRemove,
            &json!({"thread_id": row.thread_id}),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.remove_schedule_with_audit(&row.id, &event) {
            Ok(true) => response(id, json!({"removed": true, "id": row.id})),
            Ok(false) => error_response(id, "not_found", "schedule was not found"),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-action" {
        let grant = grant.expect("tab-action requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(kind) = args
            .and_then(|args| args.get("kind"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "tab-action args.kind is required");
        };
        if !matches!(
            kind,
            "open_url"
                | "open_search"
                | "new_tab"
                | "close_tab"
                | "close_tabs"
                | "close_tabs_matching"
                | "focus_tab"
                | "update_tab"
                | "rename_tab"
                | "move_tab"
                | "pin_tab"
                | "mute_tab"
                | "reload_tab"
                | "discard_tab"
                | "duplicate_tab"
                | "group_tabs"
                | "group_selected"
                | "update_group"
                | "move_to_group"
                | "ungroup_tabs"
                | "restore_closed_tab"
        ) {
            return error_response(id, "malformed_line", "unsupported tab action");
        }
        let approved = args
            .and_then(|args| args.get("approved"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if matches!(kind, "close_tab" | "close_tabs" | "close_tabs_matching") && !approved {
            return error_response(id, "approval_required", "closing a tab needs user approval");
        }
        let target = args
            .and_then(|args| args.get("target"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        if target.to_string().len() > 16 * 1024 {
            return error_response(id, "too_large", "tab action target exceeds 16 KiB");
        }
        let reason = args
            .and_then(|args| args.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(500)
            .collect::<String>();
        let turn = args
            .and_then(|args| args.get("turn"))
            .cloned()
            .unwrap_or(Value::Null);
        let action_id = uuid::Uuid::new_v4().to_string();
        let payload = json!({
            "id": &action_id,
            "kind": kind,
            "target": target,
            "reason": reason,
            "approved": approved,
            "turn": turn,
        });
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabAction,
            &payload,
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.insert_tab_action_with_audit(&action_id, kind, &payload, &event) {
            Ok(()) => response(id, json!({"actionId": action_id, "kind": kind})),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-action-complete" {
        let grant = grant.expect("tab-action-complete requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(action_id) = args
            .and_then(|args| args.get("actionId"))
            .and_then(Value::as_str)
        else {
            return error_response(
                id,
                "malformed_line",
                "tab-action-complete args.actionId is required",
            );
        };
        let result = args
            .and_then(|args| args.get("result"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let undo = args
            .and_then(|args| args.get("undo"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let payload = json!({"id": action_id, "result": &result, "undo": &undo});
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabActionComplete,
            &payload,
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.complete_tab_action_with_audit(action_id, &result, &undo, &event) {
            Ok(true) => response(id, json!({"ok": true})),
            Ok(false) => error_response(id, "not_found", "tab action is missing or complete"),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-action-undo" {
        let grant = grant.expect("tab-action-undo requires a verified grant");
        let Some(action_id) = value
            .get("args")
            .and_then(|args| args.get("actionId"))
            .and_then(Value::as_str)
        else {
            return error_response(
                id,
                "malformed_line",
                "tab-action-undo args.actionId is required",
            );
        };
        let (kind, undo) = match store.tab_action_for_undo(action_id) {
            Ok(Some(found)) => found,
            Ok(None) => return error_response(id, "not_found", "tab action cannot be undone"),
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabActionUndo,
            &json!({"id": action_id, "kind": &kind}),
        ) {
            let _ = store.append_audit_event(&event);
        }
        return response(
            id,
            json!({"actionId": action_id, "kind": kind, "undo": undo}),
        );
    }
    if command == "tab-action-undo-complete" {
        let grant = grant.expect("tab-action-undo-complete requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(action_id) = args
            .and_then(|args| args.get("actionId"))
            .and_then(Value::as_str)
        else {
            return error_response(
                id,
                "malformed_line",
                "tab-action-undo-complete args.actionId is required",
            );
        };
        let result = args
            .and_then(|args| args.get("result"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let payload = json!({"id": action_id, "result": &result});
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabActionUndoComplete,
            &payload,
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.mark_tab_action_undone_with_audit(action_id, &result, &event) {
            Ok(true) => response(id, json!({"ok": true})),
            Ok(false) => error_response(id, "not_found", "tab action was already undone"),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-grant-create" {
        let grant = grant.expect("tab-grant-create requires a verified grant");
        let Some(raw) = value
            .get("args")
            .and_then(|args| args.get("origin"))
            .and_then(Value::as_str)
        else {
            return error_response(
                id,
                "malformed_line",
                "tab-grant-create args.origin is required",
            );
        };
        let Some(origin) = crate::browser::http_origin(raw) else {
            return error_response(
                id,
                "malformed_line",
                "tab-grant-create origin must be an http(s) URL",
            );
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabGrantCreate,
            &json!({"origin": origin}),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.grant_browser_origin_with_audit(&origin, &event) {
            Ok(()) => response(id, json!({"origin": origin, "granted": true})),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-grant-revoke" {
        let grant = grant.expect("tab-grant-revoke requires a verified grant");
        let Some(raw) = value
            .get("args")
            .and_then(|args| args.get("origin"))
            .and_then(Value::as_str)
        else {
            return error_response(
                id,
                "malformed_line",
                "tab-grant-revoke args.origin is required",
            );
        };
        let Some(origin) = crate::browser::http_origin(raw) else {
            return error_response(
                id,
                "malformed_line",
                "tab-grant-revoke origin must be an http(s) URL",
            );
        };
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabGrantRevoke,
            &json!({"origin": origin}),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.revoke_browser_origin_with_audit(&origin, &event) {
            Ok(revoked) => response(id, json!({"origin": origin, "revoked": revoked})),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-grants" {
        return match store.list_browser_origins() {
            Ok(origins) => response(id, json!({"origins": origins})),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "tab-metadata-read" {
        let grant = grant
            .as_ref()
            .expect("tab-metadata-read verified its grant");
        let Some(tabs) = value
            .get("args")
            .and_then(|args| args.get("tabs"))
            .and_then(Value::as_array)
        else {
            return error_response(
                id,
                "malformed_line",
                "tab-metadata-read args.tabs is required",
            );
        };
        if tabs.len() > 2000 {
            return error_response(id, "too_many_tabs", "read at most 2000 tabs per request");
        }
        let mut windows = std::collections::BTreeSet::new();
        let mut origins = std::collections::BTreeSet::new();
        for tab in tabs {
            if let Some(window) = tab.get("windowId").and_then(Value::as_i64) {
                windows.insert(window);
            }
            if let Some(origin) = tab
                .get("url")
                .and_then(Value::as_str)
                .and_then(crate::browser::http_origin)
            {
                origins.insert(origin);
            }
        }
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabMetadataRead,
            &json!({
                "count": tabs.len(),
                "windows": windows.len(),
                "origins": origins.into_iter().collect::<Vec<_>>(),
            }),
        ) {
            let _ = store.append_audit_event(&event);
        }
        return response(id, json!({"count": tabs.len()}));
    }
    if command == "tab-snapshot" {
        let grant = grant.as_ref().expect("tab-snapshot verified its grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(url) = args
            .and_then(|args| args.get("url"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "tab-snapshot args.url is required");
        };
        let Some(origin) = crate::browser::http_origin(url) else {
            return error_response(id, "malformed_line", "tab-snapshot needs an http(s) URL");
        };
        let active_tab = args
            .and_then(|args| args.get("via"))
            .and_then(Value::as_str)
            == Some("activeTab");
        if !active_tab && !store.browser_origin_granted(&origin).unwrap_or(false) {
            return error_response(
                id,
                "not_permitted",
                format!("page reads for {origin} are not granted"),
            );
        }
        let title = args
            .and_then(|args| args.get("title"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let text = args
            .and_then(|args| args.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if text.len() > 4 * 1024 * 1024 {
            return error_response(id, "too_large", "tab snapshot text exceeds 4 MiB");
        }
        let secrets = event_secrets(home, home);
        let (title, _) = crate::browser::sanitize_snapshot_text(title, &secrets, 4096);
        let (text, truncated) = crate::browser::sanitize_snapshot_text(
            text,
            &secrets,
            crate::browser::MAX_SNAPSHOT_BYTES,
        );
        let injection_signals = crate::browser::injection_signals(&text);
        let url = url.chars().take(8192).collect::<String>();
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            None,
            None,
            crate::audit::AuditAction::TabSnapshotRead,
            &json!({
                "origin": origin,
                "url": url,
                "bytes": text.len(),
                "truncated": truncated,
                "injection_signals": injection_signals,
                "via": if active_tab { "activeTab" } else { "origin" },
            }),
        ) {
            let _ = store.append_audit_event(&event);
        }
        return response(
            id,
            json!({
                "origin": origin,
                "url": url,
                "title": title,
                "text": text,
                "bytes": text.len(),
                "truncated": truncated,
                "trust": "untrusted_page",
                "injection_signals": injection_signals,
                "via": if active_tab { "activeTab" } else { "origin" },
            }),
        );
    }
    if command == "pty-open" {
        let grant = grant.expect("pty-open requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let cwd = args
            .and_then(|args| args.get("cwd"))
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| crate::pty_host::default_cwd(home));
        if !cwd.is_dir() {
            return error_response(
                id,
                "wrong_project",
                format!("{} is not a directory", cwd.display()),
            );
        }
        let program = args
            .and_then(|args| args.get("program"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| crate::shell::default_shell().to_string_lossy().to_string());
        let program_args = args
            .and_then(|args| args.get("args"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let cols = args
            .and_then(|args| args.get("cols"))
            .and_then(Value::as_u64)
            .unwrap_or(80)
            .clamp(1, 500) as u16;
        let rows = args
            .and_then(|args| args.get("rows"))
            .and_then(Value::as_u64)
            .unwrap_or(24)
            .clamp(1, 200) as u16;
        return match pty.open(&program, &program_args, &cwd, cols, rows) {
            Ok(pty_id) => {
                let environment = engine
                    .map(EnginePool::environment)
                    .unwrap_or_else(|| "unclaimed".into());
                if let Ok(event) = crate::audit::grant_event(
                    &grant.grant_id,
                    &environment,
                    Some(&pty_id),
                    None,
                    crate::audit::AuditAction::PtyOpen,
                    &json!({"program": program, "cwd": cwd.to_string_lossy(), "cols": cols, "rows": rows}),
                ) {
                    let _ = store.append_audit_event(&event);
                }
                response(id, json!({"id": pty_id}))
            }
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "pty-write" {
        let grant = grant.expect("pty-write requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(pty_id) = args.and_then(|args| args.get("id")).and_then(Value::as_str) else {
            return error_response(id, "malformed_line", "pty-write args.id is required");
        };
        let Some(data) = args
            .and_then(|args| args.get("data"))
            .and_then(Value::as_str)
            .and_then(|data| {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.decode(data).ok()
            })
        else {
            return error_response(id, "malformed_line", "pty-write args.data must be base64");
        };
        return match pty.write(pty_id, &data) {
            Ok(command) => {
                if let Some(text) = command {
                    let environment = engine
                        .map(EnginePool::environment)
                        .unwrap_or_else(|| "unclaimed".into());
                    if let Ok(event) = crate::audit::grant_event(
                        &grant.grant_id,
                        &environment,
                        Some(pty_id),
                        None,
                        crate::audit::AuditAction::PtyWrite,
                        &json!({"pty": pty_id, "bytes": text.len(), "text": text}),
                    ) {
                        let _ = store.append_audit_event(&event);
                    }
                }
                response(id, json!({"id": pty_id, "written": data.len()}))
            }
            Err(error) => error_response(id, "not_found", error.to_string()),
        };
    }
    if command == "pty-resize" {
        let args = value.get("args").and_then(Value::as_object);
        let Some(pty_id) = args.and_then(|args| args.get("id")).and_then(Value::as_str) else {
            return error_response(id, "malformed_line", "pty-resize args.id is required");
        };
        let cols = args
            .and_then(|args| args.get("cols"))
            .and_then(Value::as_u64)
            .unwrap_or(80)
            .clamp(1, 500) as u16;
        let rows = args
            .and_then(|args| args.get("rows"))
            .and_then(Value::as_u64)
            .unwrap_or(24)
            .clamp(1, 200) as u16;
        return match pty.resize(pty_id, cols, rows) {
            Ok(()) => response(id, json!({"id": pty_id, "cols": cols, "rows": rows})),
            Err(error) => error_response(id, "not_found", error.to_string()),
        };
    }
    if command == "pty-snapshot" {
        let Some(pty_id) = value
            .get("args")
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "pty-snapshot args.id is required");
        };
        return match pty.snapshot(pty_id) {
            Ok(snapshot) => response(id, snapshot),
            Err(error) => error_response(id, "not_found", error.to_string()),
        };
    }
    if command == "pty-attach" {
        let Some(pty_id) = value
            .get("args")
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "pty-attach args.id is required");
        };
        return match pty.attach(pty_id) {
            Ok(snapshot) => response(id, snapshot),
            Err(error) => error_response(id, "not_found", error.to_string()),
        };
    }
    if command == "pty-close" {
        let grant = grant.expect("pty-close requires a verified grant");
        let Some(pty_id) = value
            .get("args")
            .and_then(|args| args.get("id"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "pty-close args.id is required");
        };
        return match pty.close(pty_id) {
            Ok(()) => {
                let environment = engine
                    .map(EnginePool::environment)
                    .unwrap_or_else(|| "unclaimed".into());
                if let Ok(event) = crate::audit::grant_event(
                    &grant.grant_id,
                    &environment,
                    Some(pty_id),
                    None,
                    crate::audit::AuditAction::PtyClose,
                    &json!({"pty": pty_id}),
                ) {
                    let _ = store.append_audit_event(&event);
                }
                response(id, json!({"id": pty_id, "closed": true}))
            }
            Err(error) => error_response(id, "not_found", error.to_string()),
        };
    }
    if command == "remote-status" {
        return match remote {
            Some(hub) => response(id, hub.status_with_devices(store)),
            None => response(id, crate::remote::disabled_status(store)),
        };
    }
    if command == "remote-devices" {
        let devices = remote.map(|hub| hub.devices(store)).unwrap_or_default();
        return response(id, json!({ "devices": devices }));
    }
    if command == "remote-enable" {
        let Some(hub) = remote else {
            return error_response(
                id,
                "not_implemented",
                "Remote access needs the running host. Start baton serve first.",
            );
        };
        let args = value.get("args").and_then(Value::as_object);
        let port = match args.and_then(|args| args.get("port")) {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_u64().filter(|port| *port <= u16::MAX as u64) {
                Some(port) => Some(port as u16),
                None => {
                    return error_response(
                        id,
                        "malformed_line",
                        "remote-enable args.port must be between 0 and 65535",
                    )
                }
            },
        };
        let bind = match args.and_then(|args| args.get("bind")) {
            None | Some(Value::Null) => None,
            Some(Value::String(bind)) if !bind.trim().is_empty() && bind.len() <= 64 => {
                Some(bind.trim().to_string())
            }
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "remote-enable args.bind must be an IP address",
                )
            }
        };
        return match hub.enable(bind.as_deref(), port) {
            Ok(mut value) => {
                value["devices"] = json!(hub.devices(store));
                response(id, value)
            }
            Err(error) => error_response(id, "remote_bind", error.to_string()),
        };
    }
    if command == "remote-disable" {
        return match remote {
            Some(hub) => match hub.disable() {
                Ok(mut value) => {
                    value["devices"] = json!(hub.devices(store));
                    response(id, value)
                }
                Err(error) => error_response(id, "remote_disable", error.to_string()),
            },
            None => response(id, crate::remote::disabled_status(store)),
        };
    }
    if command == "remote-pair-code" {
        let Some(hub) = remote else {
            return error_response(
                id,
                "not_implemented",
                "Remote access needs the running host. Start baton serve first.",
            );
        };
        return match hub.pairing_with_devices(store) {
            Ok(value) => response(id, value),
            Err(error) => error_response(id, "remote_off", error.to_string()),
        };
    }
    if command == "remote-revoke" {
        let grant = grant.expect("remote-revoke requires a verified grant");
        let raw = value
            .get("args")
            .and_then(|args| args.get("id").or_else(|| args.get("grant_id")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let Some(raw) = raw else {
            return error_response(id, "malformed_line", "remote-revoke args.id is required");
        };
        let rows = match store.list_grant_rows() {
            Ok(rows) => rows,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let mobile: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                row.revoked_at.is_none()
                    && row
                        .label
                        .as_deref()
                        .is_some_and(|label| label.starts_with("mobile:"))
            })
            .collect();
        let target = if crate::grants::valid_grant_id(raw) {
            mobile.iter().find(|row| row.grant_id == raw)
        } else {
            let matches: Vec<_> = mobile
                .iter()
                .filter(|row| row.grant_id.starts_with(raw))
                .collect();
            if matches.len() > 1 {
                return error_response(
                    id,
                    "malformed_line",
                    "that id matches more than one device",
                );
            }
            matches.first().copied()
        };
        let Some(target) = target else {
            return error_response(id, "not_found", "no paired device matches that id");
        };
        let label = target.label.clone().unwrap_or_default();
        let device = label
            .strip_prefix("mobile:")
            .unwrap_or(&label)
            .trim()
            .to_string();
        let environment = engine.map(EnginePool::environment).unwrap_or_else(|| {
            crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into())
        });
        let audit = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&target.grant_id),
            None,
            crate::audit::AuditAction::RemoteRevoke,
            &json!({
                "grant_id": target.grant_id,
                "device": device,
                "label": label,
            }),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match crate::grants::revoke_with_event(store, home, &target.grant_id, &audit) {
            Ok(true) => {
                if let Some(hub) = remote {
                    hub.forget_seen(&target.grant_id);
                }
                let devices = remote.map(|hub| hub.devices(store)).unwrap_or_default();
                response(
                    id,
                    json!({ "id": target.grant_id, "revoked": true, "devices": devices }),
                )
            }
            Ok(false) => error_response(id, "not_found", "no paired device matches that id"),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "auth-api-key" {
        let grant = grant.expect("auth-api-key requires a verified grant");
        return crate::host_commands::set_api_key(home, store, engine, &grant.grant_id, id, &value);
    }
    if command == "auth-save" {
        let grant = grant.expect("auth-save requires a verified grant");
        return crate::host_commands::auth_save(home, store, engine, &grant.grant_id, id, &value);
    }
    if command == "auth-test" {
        return crate::host_commands::auth_test(home, id, &value);
    }
    if command == "gateway-models-fetch" {
        return crate::host_commands::gateway_models_fetch(home, id, &value);
    }
    if command == "speech-transcribe" {
        let grant = grant.expect("speech-transcribe requires a verified grant");
        let (response, audit) = crate::host_commands::speech_transcribe(home, id, &value);
        record_speech_transcribe_audit(store, engine, &grant, &audit);
        return response;
    }
    if command == "auth-login" {
        let grant = grant.expect("auth-login requires a verified grant");
        return crate::host_commands::auth_login(home, store, engine, &grant.grant_id, id, &value);
    }
    if command == "auth-login-status" {
        return crate::host_commands::auth_login_status(store, id, &value);
    }
    if command == "auth-login-cancel" {
        return crate::host_commands::auth_login_cancel(store, id, &value);
    }
    if command == "harness-install-plan" {
        return crate::host_commands::harness_install_plan(id, &value);
    }
    if command == "harness-install" {
        let grant = grant.expect("harness-install requires a verified grant");
        return crate::host_commands::harness_install(store, engine, &grant.grant_id, id, &value);
    }
    if command == "harness-install-status" {
        return crate::host_commands::harness_install_status(store, id, &value);
    }
    if command == "update-check" {
        return crate::host_commands::update_check(id);
    }
    if command == "update-apply" {
        return crate::host_commands::update_apply(id);
    }
    if command == "git-settings" {
        return crate::host_commands::git_settings(id, &value);
    }
    if command == "git-workflow-status" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return crate::host_commands::git_workflow_status(store, grant, id, &value);
    }
    if command == "git-branches" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return crate::host_commands::git_branches(store, grant, id, &value);
    }
    if command == "git-switch-branch" {
        let grant = grant.expect("git-switch-branch requires a verified grant");
        return crate::host_commands::git_switch_branch(store, engine, &grant, id, &value);
    }
    if command == "git-checks" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return crate::host_commands::git_checks(store, grant, id, &value);
    }
    if command == "git-commit" {
        let grant = grant.expect("git-commit requires a verified grant");
        return crate::host_commands::git_commit(store, engine, &grant, id, &value);
    }
    if command == "git-push" {
        let grant = grant.expect("git-push requires a verified grant");
        return crate::host_commands::git_push(store, engine, &grant, id, &value);
    }
    if command == "git-pr-create" {
        let grant = grant.expect("git-pr-create requires a verified grant");
        return crate::host_commands::git_pr_create(store, engine, &grant, id, &value);
    }
    if command == "git-pr-review" {
        let grant = grant.expect("git-pr-review requires a verified grant");
        return crate::host_commands::git_pr_review(store, engine, &grant, id, &value);
    }
    if command == "git-pr-merge" {
        let grant = grant.expect("git-pr-merge requires a verified grant");
        return crate::host_commands::git_pr_merge(store, engine, &grant, id, &value);
    }
    if command == "git-settings-set" {
        let grant = grant.expect("git-settings-set requires a verified grant");
        return crate::host_commands::set_git_settings(store, engine, &grant.grant_id, id, &value);
    }
    if command == "profile-use" {
        let grant = grant.expect("profile-use requires a verified grant");
        return crate::host_commands::use_profile(home, store, engine, &grant.grant_id, id, &value);
    }
    if command == "tasks-list" {
        let grant = grant.expect("tasks-list requires a verified grant");
        return tasks_list_request(home, &grant, id, &value);
    }
    if command == "task-start" {
        let grant = grant.expect("task-start requires a verified grant");
        return task_start_request(store, home, engine, &grant, id, &value);
    }
    if command == "attach-stage" {
        let grant = grant.expect("attach-stage requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(name) = args
            .and_then(|args| args.get("name"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "attach-stage args.name is required");
        };
        let Some(data) = args
            .and_then(|args| args.get("data"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "malformed_line", "attach-stage args.data is required");
        };
        return match crate::attachments::stage_upload(home, name, data) {
            Ok(staged) => {
                let environment = engine
                    .map(EnginePool::environment)
                    .unwrap_or_else(|| "unclaimed".into());
                if let Ok(event) = crate::audit::grant_event(
                    &grant.grant_id,
                    &environment,
                    None,
                    None,
                    crate::audit::AuditAction::AttachmentStage,
                    &json!({
                        "name": staged.name,
                        "kind": staged.kind,
                        "bytes": staged.bytes,
                    }),
                ) {
                    let _ = store.append_audit_event(&event);
                }
                response(
                    id,
                    json!({
                        "path": staged.path.display().to_string(),
                        "name": staged.name,
                        "kind": staged.kind,
                        "bytes": staged.bytes,
                    }),
                )
            }
            Err(error) => error_response(id, "malformed_line", error.to_string()),
        };
    }
    if command == "thread-create" {
        let grant = grant.expect("thread-create requires a verified grant");
        return crate::host_commands::create_thread(home, store, engine, &grant, id, &value);
    }
    if command == "submit" {
        let grant = grant.expect("submit requires a verified grant");
        return submit_request(store, engine, &grant, id, &value);
    }
    if command == "thread-config" {
        let grant = grant.expect("thread-config requires a verified grant");
        return thread_config_request(store, home, engine, &grant, id, &value);
    }
    if command == "thread-permission" {
        let grant = grant.expect("thread-permission requires a verified grant");
        return thread_permission_request(store, engine, &grant, id, &value);
    }
    if command == "thread-goal" {
        let grant = grant.expect("thread-goal requires a verified grant");
        return thread_goal_request(store, engine, &grant, id, &value);
    }
    if command == "thread-archive" || command == "thread-unarchive" {
        let grant = grant.expect("thread archive requires a verified grant");
        let archive = command == "thread-archive";
        let args = value.get("args").and_then(Value::as_object);
        let Some(thread_id) = args
            .and_then(|args| args.get("thread"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(
                id,
                "malformed_line",
                if archive {
                    "thread-archive args.thread is required"
                } else {
                    "thread-unarchive args.thread is required"
                },
            );
        };
        let thread = match store.get_thread(thread_id) {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                return error_response(id, "not_found", format!("no thread matches {thread_id}"))
            }
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
        if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
            return error_response(
                id,
                "not_permitted",
                format!("the grant does not allow project {}", cwd.display()),
            );
        }
        let outcome = if archive {
            store.archive_thread(&thread.id)
        } else {
            store.unarchive_thread(&thread.id)
        };
        return match outcome {
            Ok(outcome) => {
                use crate::store::ArchiveOutcome;
                let (archived, changed) = match outcome {
                    ArchiveOutcome::Archived => (true, true),
                    ArchiveOutcome::Unarchived => (false, true),
                    ArchiveOutcome::AlreadyArchived => (true, false),
                    ArchiveOutcome::NotArchived => (false, false),
                    ArchiveOutcome::RunningTurn => {
                        return error_response(
                            id,
                            "conflict",
                            "a running thread cannot be archived",
                        )
                    }
                    ArchiveOutcome::NotFound => {
                        return error_response(
                            id,
                            "not_found",
                            format!("no thread matches {thread_id}"),
                        )
                    }
                };
                if changed {
                    let environment = engine
                        .map(EnginePool::environment)
                        .unwrap_or_else(|| "unclaimed".into());
                    let action = if archive {
                        crate::audit::AuditAction::ThreadArchive
                    } else {
                        crate::audit::AuditAction::ThreadUnarchive
                    };
                    if let Ok(event) = crate::audit::grant_event(
                        &grant.grant_id,
                        &environment,
                        Some(&thread.id),
                        Some(&thread.id),
                        action,
                        &json!({"archived": archived}),
                    ) {
                        let _ = store.append_audit_event(&event);
                    }
                }
                response(
                    id,
                    json!({
                        "thread": {"id": thread.id, "archived": archived},
                        "changed": changed,
                    }),
                )
            }
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "thread-delete" {
        let grant = grant.expect("thread-delete requires a verified grant");
        let args = value.get("args").and_then(Value::as_object);
        let Some(thread_id) = args
            .and_then(|args| args.get("thread"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return error_response(
                id,
                "malformed_line",
                "thread-delete args.thread is required",
            );
        };
        let thread = match store.get_thread(thread_id) {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                return error_response(id, "not_found", format!("no thread matches {thread_id}"))
            }
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
        if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
            return error_response(
                id,
                "not_permitted",
                format!("the grant does not allow project {}", cwd.display()),
            );
        }
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        let event = match crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&thread.id),
            Some(&thread.id),
            crate::audit::AuditAction::ThreadDelete,
            &json!({"title": thread.title}),
        ) {
            Ok(event) => event,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        return match store.delete_thread_with_audit(&thread.id, &event) {
            Ok(crate::store::DeleteOutcome::Deleted { ids }) => response(
                id,
                json!({
                    "thread_id": thread.id,
                    "deleted": true,
                    "deleted_threads": ids,
                }),
            ),
            Ok(crate::store::DeleteOutcome::NotFound) => {
                error_response(id, "not_found", format!("no thread matches {thread_id}"))
            }
            Ok(crate::store::DeleteOutcome::OpenWork(work)) => error_response(
                id,
                "conflict",
                format!("cannot delete thread: {}", work.delete_detail()),
            ),
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "trust" {
        let grant = grant.expect("trust requires a verified grant");
        return trust_request(store, home, &grant, id, &value);
    }
    if command == "trust-request" {
        let grant = grant.expect("trust-request requires a verified grant");
        return trust_approval_request(store, &grant, id, &value);
    }
    if command == "retry" {
        let grant = grant.expect("retry requires a verified grant");
        return retry_request(store, home, engine, &grant, id, &value);
    }
    if command == "respond" {
        let grant = grant.expect("respond requires a verified grant");
        return respond_request(store, engine, &grant, id, &value);
    }
    if command == "approvals" {
        let grant = grant.expect("approvals requires a verified grant");
        return approvals_request(engine, &grant, id, &value);
    }
    if command == "answer" {
        let grant = grant.expect("answer requires a verified grant");
        return answer_request(store, engine, &grant, id, &value);
    }
    if command == "questions" {
        let grant = grant.expect("questions requires a verified grant");
        return questions_request(engine, &grant, id, &value);
    }
    if command == "queue" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return queue_request(store, grant, id, &value);
    }
    if command == "queue-add" {
        let grant = grant.expect("queue-add requires a verified grant");
        return queue_add_request(store, engine, &grant, id, &value);
    }
    if command == "queue-clear" {
        let grant = grant.expect("queue-clear requires a verified grant");
        return queue_clear_request(store, engine, &grant, id, &value);
    }
    if command == "queue-delete" {
        let grant = grant.expect("queue-delete requires a verified grant");
        return queue_delete_request(store, engine, &grant, id, &value);
    }
    if command == "queue-edit" {
        let grant = grant.expect("queue-edit requires a verified grant");
        return queue_edit_request(store, engine, &grant, id, &value);
    }
    if command == "queue-drain" {
        let grant = grant.expect("queue-drain requires a verified grant");
        return queue_drain_request(store, engine, &grant, id, &value);
    }
    if command == "steer" {
        let grant = grant.expect("steer requires a verified grant");
        return steer_request(store, engine, &grant, id, &value);
    }
    if command == "steer-status" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return steer_status_request(store, engine, grant, id, &value);
    }
    if command == "retryable" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return retryable_request(store, grant, id, &value);
    }
    if command == "handoff-preview" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return handoff_preview_request(store, home, grant, id, &value);
    }
    if command == "subagents" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return subagents_request(store, grant, id, &value);
    }
    if command == "orchestration-runs" {
        return orchestration_runs_request(store, id, &value);
    }
    if command == "worker-keep-open" {
        let grant = grant.expect("worker-keep-open requires a verified grant");
        return worker_keep_open_request(store, engine, &grant, id, &value);
    }
    if command == "audit" {
        return audit_request(store, id, &value);
    }
    if command == "latest-diff" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return latest_diff_request(store, grant, id, &value);
    }
    if command == "review-notes" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return review_notes_request(store, grant, id, &value);
    }
    if command == "review-note-add" {
        let grant = grant.expect("review-note-add requires a verified grant");
        return review_note_add_request(store, engine, &grant, id, &value);
    }
    if command == "review-note-delete" {
        let grant = grant.expect("review-note-delete requires a verified grant");
        return review_note_delete_request(store, engine, &grant, id, &value);
    }
    if command == "review-notes-send" {
        let grant = grant.expect("review-notes-send requires a verified grant");
        return review_notes_send_request(store, engine, &grant, id, &value);
    }
    if command == "checkpoints" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return checkpoints_request(store, grant, id, &value);
    }
    if command == "checkpoint-diff" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return checkpoint_diff_request(store, grant, id, &value);
    }
    if command == "files" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return files_request(store, grant, id, &value);
    }
    if command == "grep" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return grep_request(store, grant, id, &value);
    }
    if command == "file-read" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return file_read_request(store, grant, id, &value);
    }
    if command == "file-write" {
        let grant = grant.expect("file-write requires a verified grant");
        return file_mutation_request(
            store,
            engine,
            &grant,
            id,
            &value,
            crate::audit::AuditAction::FileWrite,
        );
    }
    if command == "file-create" {
        let grant = grant.expect("file-create requires a verified grant");
        return file_mutation_request(
            store,
            engine,
            &grant,
            id,
            &value,
            crate::audit::AuditAction::FileCreate,
        );
    }
    if command == "file-delete" {
        let grant = grant.expect("file-delete requires a verified grant");
        return file_mutation_request(
            store,
            engine,
            &grant,
            id,
            &value,
            crate::audit::AuditAction::FileDelete,
        );
    }
    if command == "usage" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return usage_request(store, grant, id, &value);
    }
    if command == "worktrees" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return worktrees_request(store, grant, id, &value);
    }
    if command == "sessions" {
        let sources = crate::local_import::LocalSources::from_environment();
        return sessions_request(store, &sources, id, &value);
    }
    if command == "session-import" {
        let grant = grant.expect("session-import requires a verified grant");
        let sources = crate::local_import::LocalSources::from_environment();
        return session_import_request(store, home, &sources, engine, &grant, id, &value);
    }
    if command == "interrupt" {
        let grant = grant.expect("interrupt requires a verified grant");
        return interrupt_request(store, engine, &grant, id, &value);
    }
    if command == "threads" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        return match threads(store, home, grant, value.get("args"), engine) {
            Ok(mut response) => {
                response["id"] = id;
                response
            }
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    if command == "status" || command == "messages" {
        let grant = grant.as_ref().expect("a read command verified its grant");
        let result = if command == "status" {
            status(store, value.get("args"), Some(grant))
        } else {
            messages(store, value.get("args"), Some(grant), engine)
        };
        return match result {
            Ok(mut response) => {
                response["id"] = id;
                response
            }
            Err(error) => error_response(id, "internal", error.to_string()),
        };
    }
    handle_line(store, line).unwrap_or_else(|| {
        error_response(
            id,
            "not_implemented",
            format!("command {command} is not implemented"),
        )
    })
}

const SUBMIT_OPERATION: &str = "submit";
const RESPOND_OPERATION: &str = "respond";
const ANSWER_OPERATION: &str = "answer";
const QUEUE_ADD_OPERATION: &str = "queue-add";
const QUEUE_CLEAR_OPERATION: &str = "queue-clear";
const QUEUE_DELETE_OPERATION: &str = "queue-delete";
const QUEUE_EDIT_OPERATION: &str = "queue-edit";
const QUEUE_DRAIN_OPERATION: &str = "queue-drain";
const STEER_OPERATION: &str = "steer";
const INTERRUPT_OPERATION: &str = "interrupt";

fn parse_question_answers(
    args: &Map<String, Value>,
) -> std::result::Result<Vec<crate::types::QuestionAnswer>, String> {
    let Some(Value::Object(answers)) = args.get("answers") else {
        return Err("answer args.answers must be an object mapped by prompt id".into());
    };
    let mut parsed = Vec::with_capacity(answers.len());
    for (prompt_id, value) in answers {
        if prompt_id.is_empty()
            || prompt_id.chars().count() > 128
            || prompt_id.chars().any(char::is_control)
        {
            return Err(
                "answer prompt ids must be non-empty strings of at most 128 characters".into(),
            );
        }
        let values = match value {
            Value::String(text) => {
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![text.clone()]
                }
            }
            Value::Array(items) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "answer values must be strings".to_string())
                })
                .collect::<std::result::Result<Vec<_>, _>>()?,
            _ => return Err("answer values must be a string or an array of strings".into()),
        };
        for text in &values {
            if text.chars().count() > 4096 || text.chars().any(char::is_control) {
                return Err(
                    "answer text is at most 4096 characters and cannot contain control characters"
                        .into(),
                );
            }
        }
        parsed.push(crate::types::QuestionAnswer {
            id: prompt_id.clone(),
            answers: values,
        });
    }
    Ok(parsed)
}

fn request_key<'a>(args: &'a Map<String, Value>, id: &Value) -> Result<&'a str, Value> {
    match args.get("idempotency_key") {
        Some(Value::String(key))
            if !key.is_empty()
                && key.chars().count() <= 128
                && !key.chars().any(char::is_control) =>
        {
            Ok(key.as_str())
        }
        _ => Err(error_response(
            id.clone(),
            "malformed_line",
            "args.idempotency_key must be a non-empty string of at most 128 characters",
        )),
    }
}

/// A replay returns the original result with `replayed: true`, so a client can
/// tell that no second turn started.
fn replay_response(id: Value, stored: &str) -> Value {
    match serde_json::from_str::<Value>(stored) {
        Ok(mut body @ Value::Object(_)) => {
            body["replayed"] = json!(true);
            response(id, body)
        }
        Ok(_) => error_response(id, "internal", "stored response is not an object"),
        Err(error) => error_response(
            id,
            "internal",
            format!("stored response is not JSON: {error}"),
        ),
    }
}

/// Trusts a project's config hooks for the exact bytes on disk. The grant
/// must carry the trust scope and the project must be inside its allowlist.
/// The trust row and its audit event commit together.
fn trust_request(
    store: &BatonStore,
    home: &std::path::Path,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(project) = value
        .get("args")
        .and_then(|args| args.get("project"))
        .and_then(Value::as_str)
        .filter(|project| !project.trim().is_empty())
    else {
        return error_response(id, "malformed_line", "args.project is required");
    };
    let root = std::fs::canonicalize(project).unwrap_or_else(|_| std::path::PathBuf::from(project));
    if !root.is_dir() {
        return error_response(
            id,
            "wrong_project",
            format!("{} is not a directory", root.display()),
        );
    }
    if !crate::grants::allows_project(&grant.project_allowlist, &root) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", root.display()),
        );
    }
    let trust = match crate::project_config::read_trust(&root) {
        Ok(Some(trust)) => trust,
        Ok(None) => {
            return error_response(
                id,
                "not_found",
                format!(
                    "no {} at {}",
                    crate::project_config::CONFIG_FILE,
                    crate::project_config::config_path(&root).display()
                ),
            )
        }
        Err(error) => return error_response(id, "wrong_project", error.to_string()),
    };
    let root_text = root.to_string_lossy().to_string();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let environment =
        crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".to_string());
    let payload = json!({ "config_sha256": trust.sha256 });
    let event = match crate::audit::event(
        &grant.grant_id,
        &environment,
        Some(&root_text),
        None,
        crate::audit::AuditAction::ProjectTrust,
        &payload,
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.set_project_trust(&root_text, Some(&trust.sha256), &now, &event) {
        Ok(_) => response(
            id,
            json!({
                "trusted": true,
                "project": root_text,
                "config_sha256": trust.sha256,
                "setup": trust.setup,
                "teardown": trust.teardown,
            }),
        ),
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

/// Queues a trust request for a paired client that does not hold the trust
/// scope. The person decides it in the host TUI; this command never writes a
/// trust row. A repeat from the same grant returns the pending row.
fn trust_approval_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(project) = value
        .get("args")
        .and_then(|args| args.get("project"))
        .and_then(Value::as_str)
        .filter(|project| !project.trim().is_empty())
    else {
        return error_response(id, "malformed_line", "args.project is required");
    };
    let root = std::fs::canonicalize(project).unwrap_or_else(|_| std::path::PathBuf::from(project));
    if !root.is_dir() {
        return error_response(
            id,
            "wrong_project",
            format!("{} is not a directory", root.display()),
        );
    }
    if !crate::grants::allows_project(&grant.project_allowlist, &root) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", root.display()),
        );
    }
    let trust = match crate::project_config::read_trust(&root) {
        Ok(Some(trust)) => trust,
        Ok(None) => {
            return error_response(
                id,
                "not_found",
                format!(
                    "no {} at {}",
                    crate::project_config::CONFIG_FILE,
                    crate::project_config::config_path(&root).display()
                ),
            )
        }
        Err(error) => return error_response(id, "wrong_project", error.to_string()),
    };
    let root_text = root.to_string_lossy().to_string();
    let actor = match grant
        .label
        .as_deref()
        .filter(|label| !label.trim().is_empty())
    {
        Some(label) => format!("{} ({})", label.trim(), grant.grant_id),
        None => grant.grant_id.clone(),
    };
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    match store.queue_trust_request(&root_text, &trust.sha256, &grant.grant_id, &actor, &now) {
        Ok((row, created)) => response(
            id,
            json!({
                "requested": created,
                "id": row.id,
                "status": row.status,
                "project": row.project,
                "config_sha256": row.config_sha256,
            }),
        ),
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

/// Updates an existing thread's harness, model, and effort. Mirrors the TUI
/// `/switch`, `/model`, and `/effort` rules: a configured agent cannot take
/// over a thread that already has turns, an unset model falls back to the
/// provider's configured default, and `default`, `off`, `none`, or null clear
/// the effort.
fn thread_config_request(
    store: &BatonStore,
    home: &Path,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "thread-config args must be an object"),
    };
    let Some(thread_id) = args
        .get("thread")
        .and_then(Value::as_str)
        .filter(|thread| !thread.is_empty())
    else {
        return error_response(
            id,
            "malformed_line",
            "thread-config args.thread must be a non-empty string",
        );
    };
    let thread = match store.get_thread(thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return error_response(id, "not_found", format!("no thread matches {thread_id}"))
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    let provider_key = match args.get("provider") {
        Some(Value::String(provider)) if !provider.is_empty() => {
            match crate::types::ProviderKey::parse(provider) {
                Some(key) => key,
                None => {
                    return error_response(
                        id,
                        "malformed_line",
                        "thread-config args.provider is invalid",
                    )
                }
            }
        }
        Some(Value::Null) | None => thread.provider_key.clone(),
        Some(_) => {
            return error_response(
                id,
                "malformed_line",
                "thread-config args.provider is invalid",
            )
        }
    };
    let provider_changed = provider_key != thread.provider_key;
    if provider_key.builtin().is_none() {
        let configured = crate::config::configured_agents(home)
            .map(|agents| agents.contains_key(&provider_key))
            .unwrap_or(false);
        if !configured {
            return error_response(
                id,
                "not_found",
                format!("no configured agent named {provider_key}"),
            );
        }
        if provider_changed {
            let turns = store
                .list_turn_records(thread_id)
                .map(|rows| rows.len())
                .unwrap_or(0);
            if turns > 0 {
                return error_response(
                    id,
                    "conflict",
                    format!(
                        "{provider_key} can start a new thread; this thread already ran on {}",
                        thread.provider_key
                    ),
                );
            }
        }
    }
    // `Some(Some(model))` pins an explicit model, `Some(None)` clears the
    // stored model so the resolved profile or provider default applies, and
    // `None` leaves the thread's model and its provenance untouched.
    let model_update: Option<Option<String>> = match args.get("model") {
        Some(Value::String(model)) => {
            let model = model.trim();
            if model.is_empty() || model.chars().count() > 256 {
                return error_response(id, "malformed_line", "thread-config args.model is invalid");
            }
            Some(Some(model.to_string()))
        }
        // An explicit null clears the thread model so the resolved profile or
        // provider default applies, and a provider switch without a model
        // also inherits the new provider's default instead of carrying the old
        // harness's model.
        Some(Value::Null) => Some(None),
        None => {
            if provider_changed {
                Some(None)
            } else {
                None
            }
        }
        Some(_) => {
            return error_response(id, "malformed_line", "thread-config args.model is invalid")
        }
    };
    let model = match &model_update {
        Some(model) => model.clone(),
        None => thread.current_model.clone(),
    };
    let effort = match args.get("effort") {
        Some(Value::String(effort)) => {
            let effort = effort.trim().to_ascii_lowercase();
            if effort.is_empty() || crate::types::is_effort_clear(&effort) {
                None
            } else if !crate::types::effort_values(&provider_key).contains(&effort.as_str()) {
                return error_response(
                    id,
                    "malformed_line",
                    "thread-config args.effort is not offered by this harness",
                );
            } else if !provider_key.supports_effort() {
                return error_response(
                    id,
                    "malformed_line",
                    "this harness has no reasoning effort setting",
                );
            } else {
                Some(effort)
            }
        }
        Some(Value::Null) => None,
        None => {
            if provider_changed {
                None
            } else {
                thread.reasoning_effort.clone()
            }
        }
        Some(_) => {
            return error_response(id, "malformed_line", "thread-config args.effort is invalid")
        }
    };
    let applied = match &model_update {
        Some(model) => store.set_thread_provider(&thread.id, &provider_key, model.clone()),
        None => store.set_thread_provider_keep_model(&thread.id, &provider_key),
    };
    if let Err(error) = applied {
        return error_response(id, "internal", error.to_string());
    }
    if let Err(error) = store.set_thread_effort(&thread.id, effort.as_deref()) {
        return error_response(id, "internal", error.to_string());
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let payload = json!({
        "provider": provider_key.as_str(),
        "model": model,
        "effort": effort,
        "previous_provider": thread.provider_key.as_str(),
        "previous_model": thread.current_model,
        "previous_effort": thread.reasoning_effort,
    });
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::ThreadConfig,
        &payload,
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(
        id,
        json!({
            "thread": {
                "id": thread.id,
                "title": thread.title,
                "cwd": thread.cwd,
                "provider": provider_key.as_str(),
                "model": model,
                "effort": effort,
                "permission_mode": thread.permission_mode.as_str(),
                "goal": thread.goal.clone(),
                "goal_paused": thread.goal_paused,
                "goal_status": thread.goal_status.as_str(),
                "goal_started_at": thread.goal_started_at.clone(),
                "goal_paused_at": thread.goal_paused_at.clone(),
                "goal_checks": thread.goal_checks,
                "goal_last_check": thread.goal_last_check.clone(),
            }
        }),
    )
}

fn tasks_list_request(
    home: &Path,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let raw_cwd = args
        .and_then(|args| args.get("cwd"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty());
    let cwd = match raw_cwd {
        Some(cwd) => PathBuf::from(cwd),
        None => std::env::current_dir().unwrap_or_else(|_| home.to_path_buf()),
    };
    let cwd = match std::fs::canonicalize(&cwd) {
        Ok(cwd) if cwd.is_dir() => cwd,
        _ => {
            return error_response(
                id,
                "wrong_project",
                format!("{} is not a directory", cwd.display()),
            )
        }
    };
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    let limit = args
        .and_then(|args| args.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, crate::tasks::MAX_TASK_ISSUES as u64) as usize;
    let issue_json = |issue: &crate::tasks::Issue| {
        json!({
            "number": issue.number,
            "title": issue.title,
            "url": issue.url,
            "state": issue.state,
            "labels": issue.labels,
        })
    };
    let pull_request_json = |pull_request: &crate::tasks::PullRequest| {
        json!({
            "number": pull_request.number,
            "title": pull_request.title,
            "url": pull_request.url,
            "state": pull_request.state,
            "draft": pull_request.draft,
            "review": pull_request.review,
            "reviewers": pull_request.reviewers,
            "checks": pull_request.checks,
            "merge": pull_request.merge,
            "updated_at": pull_request.updated_at,
        })
    };
    let is_gitlab = crate::tasks::origin_is_gitlab(&cwd);
    let (forge_tasks, (linear, linear_error)) = std::thread::scope(|scope| {
        let forge_tasks =
            scope.spawn(|| crate::tasks::list_tasks_for_origin(&cwd, limit, is_gitlab));
        let linear = scope.spawn(|| {
            if crate::linear::is_configured(home) {
                match crate::linear::fetch_issues(home) {
                    Ok(rows) => (
                        rows.iter()
                            .map(|issue| {
                                json!({
                                    "identifier": issue.identifier,
                                    "title": issue.title,
                                    "url": issue.url,
                                    "state_name": issue.state_name,
                                    "state_type": issue.state_type,
                                })
                            })
                            .collect::<Vec<_>>(),
                        None,
                    ),
                    Err(error) => (Vec::new(), Some(error.to_string())),
                }
            } else {
                (
                    Vec::new(),
                    Some(
                        "Linear API key missing; set LINEAR_API_KEY or linear.apiKeyCommand"
                            .to_string(),
                    ),
                )
            }
        });
        (
            forge_tasks.join(),
            linear
                .join()
                .unwrap_or_else(|_| (Vec::new(), Some("Linear issue read panicked".to_string()))),
        )
    });
    let (repo, issues, github_error, gitlab, gitlab_error, pull_requests, pull_requests_error) =
        match forge_tasks {
            Ok(Ok(lists)) => {
                let (issues, github_error, gitlab, gitlab_error) = if is_gitlab {
                    let (gitlab, gitlab_error) = match lists.issues {
                        Ok(issues) => (issues.iter().map(issue_json).collect::<Vec<_>>(), None),
                        Err(error) => (Vec::new(), Some(error.to_string())),
                    };
                    (
                        Vec::new(),
                        Some("the origin remote is a GitLab repository".to_string()),
                        gitlab,
                        gitlab_error,
                    )
                } else {
                    let (issues, github_error) = match lists.issues {
                        Ok(issues) => (issues.iter().map(issue_json).collect::<Vec<_>>(), None),
                        Err(error) => (Vec::new(), Some(error.to_string())),
                    };
                    (
                        issues,
                        github_error,
                        Vec::new(),
                        Some("the origin remote is not a GitLab repository".to_string()),
                    )
                };
                let (pull_requests, pull_requests_error) = match lists.pull_requests {
                    Ok(pull_requests) => (
                        pull_requests
                            .iter()
                            .map(pull_request_json)
                            .collect::<Vec<_>>(),
                        None,
                    ),
                    Err(error) => (Vec::new(), Some(error.to_string())),
                };
                (
                    lists.repo,
                    issues,
                    github_error,
                    gitlab,
                    gitlab_error,
                    pull_requests,
                    pull_requests_error,
                )
            }
            Ok(Err(error)) => {
                let reason = error.to_string();
                let (github_error, gitlab_error) = if is_gitlab {
                    (
                        Some("the origin remote is a GitLab repository".to_string()),
                        Some(reason.clone()),
                    )
                } else {
                    (
                        Some(reason.clone()),
                        Some("the origin remote is not a GitLab repository".to_string()),
                    )
                };
                (
                    String::new(),
                    Vec::new(),
                    github_error,
                    Vec::new(),
                    gitlab_error,
                    Vec::new(),
                    Some(reason),
                )
            }
            Err(_) => {
                let reason = "the task forge read panicked".to_string();
                let (github_error, gitlab_error) = if is_gitlab {
                    (
                        Some("the origin remote is a GitLab repository".to_string()),
                        Some(reason.clone()),
                    )
                } else {
                    (
                        Some(reason.clone()),
                        Some("the origin remote is not a GitLab repository".to_string()),
                    )
                };
                (
                    String::new(),
                    Vec::new(),
                    github_error,
                    Vec::new(),
                    gitlab_error,
                    Vec::new(),
                    Some(reason),
                )
            }
        };
    response(
        id,
        json!({
            "cwd": cwd.display().to_string(),
            "repo": repo,
            "forge": if is_gitlab { "gitlab" } else { "github" },
            "issues": issues,
            "gitlab": gitlab,
            "pull_requests": pull_requests,
            "pull_requests_error": pull_requests_error,
            "linear": linear,
            "github_error": github_error,
            "gitlab_error": gitlab_error,
            "linear_error": linear_error,
        }),
    )
}

fn task_start_request(
    store: &BatonStore,
    home: &Path,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "task-start args must be an object"),
    };
    let Some(raw_cwd) = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
    else {
        return error_response(id, "malformed_line", "task-start args.cwd is required");
    };
    let cwd = match std::fs::canonicalize(raw_cwd) {
        Ok(cwd) if cwd.is_dir() => cwd,
        _ => return error_response(id, "wrong_project", format!("{raw_cwd} is not a directory")),
    };
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    let Some(provider_key) = args
        .get("provider")
        .and_then(Value::as_str)
        .and_then(crate::types::ProviderKey::parse)
    else {
        return error_response(id, "malformed_line", "task-start args.provider is required");
    };
    let number = args.get("number").and_then(Value::as_u64);
    let gitlab = args.get("gitlab").and_then(Value::as_u64);
    let linear = args
        .get("linear")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|identifier| !identifier.is_empty());
    let (root, branch, title, prompt) = if let Some(number) = number {
        match crate::tasks::plan_task(&cwd, number) {
            Ok(plan) => (
                plan.root,
                format!("issue-{}", plan.issue.number),
                format!("#{} {}", plan.issue.number, plan.issue.title),
                plan.issue.prompt(),
            ),
            Err(error) => {
                return error_response(
                    id,
                    "not_found",
                    format!("cannot read issue #{number}: {error}"),
                )
            }
        }
    } else if let Some(iid) = gitlab {
        match crate::tasks::plan_gitlab_task(&cwd, iid) {
            Ok(plan) => (
                plan.root,
                format!("gitlab-issue-{}", plan.issue.number),
                format!("#{} {}", plan.issue.number, plan.issue.title),
                plan.issue.prompt(),
            ),
            Err(error) => {
                return error_response(
                    id,
                    "not_found",
                    format!("cannot read GitLab issue #{iid}: {error}"),
                )
            }
        }
    } else if let Some(identifier) = linear {
        match crate::linear::fetch_issue(home, identifier) {
            Ok(issue) => {
                if issue.is_settled() {
                    return error_response(
                        id,
                        "conflict",
                        format!(
                            "Linear issue {} is settled; only open issues become tasks",
                            issue.identifier
                        ),
                    );
                }
                let root = match crate::worktree::repo_root(&cwd) {
                    Ok(root) => root,
                    Err(error) => {
                        return error_response(
                            id,
                            "wrong_project",
                            format!("task-start needs a git repository: {error}"),
                        )
                    }
                };
                (
                    root,
                    format!("linear-{}", issue.identifier.to_ascii_lowercase()),
                    format!("{} {}", issue.identifier, issue.title),
                    issue.prompt(),
                )
            }
            Err(error) => {
                return error_response(
                    id,
                    "not_found",
                    format!("cannot read Linear issue {identifier}: {error}"),
                )
            }
        }
    } else {
        return error_response(
            id,
            "malformed_line",
            "task-start needs args.number, args.gitlab, or args.linear",
        );
    };
    let worktree = match crate::tasks::create_branch_worktree(home, &root, &branch) {
        Ok(worktree) => worktree,
        Err(error) => {
            return error_response(
                id,
                "conflict",
                format!("cannot create task worktree: {error}"),
            )
        }
    };
    let builtin = provider_key.builtin();
    let model = match args.get("model").and_then(Value::as_str) {
        Some(model) if !model.is_empty() && model.chars().count() <= 256 => Some(model.to_string()),
        Some(_) => return error_response(id, "malformed_line", "task-start args.model is invalid"),
        // A built-in harness inherits the resolved profile/provider model;
        // only an explicit model (or a configured agent's own model) is stored.
        None if builtin.is_some() => None,
        None => crate::config::configured_agents(home)
            .ok()
            .and_then(|agents| {
                agents
                    .get(&provider_key)
                    .and_then(|agent| agent.model.clone())
            }),
    };
    let effort = match crate::host_commands::requested_effort(
        &provider_key,
        args.get("effort").and_then(Value::as_str),
        "task-start",
    ) {
        Ok(effort) => effort,
        Err(message) => return error_response(id, "malformed_line", message),
    };
    let thread = match store.create_thread(crate::store::NewThread {
        title: title.clone(),
        cwd: worktree.path.to_string_lossy().to_string(),
        current_provider: builtin.unwrap_or(crate::types::ProviderId::Codex),
        provider_key: Some(provider_key.clone()),
        current_model: model,
    }) {
        Ok(thread) => thread,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    if let Some(effort) = effort.as_deref() {
        if let Err(error) = store.set_thread_effort(&thread.id, Some(effort)) {
            return error_response(id, "internal", error.to_string());
        }
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::TaskStart,
        &json!({
            "provider": provider_key.as_str(),
            "number": number,
            "gitlab": gitlab,
            "linear": linear,
            "branch": worktree.branch,
            "path": worktree.path.display().to_string(),
            "title": title,
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    let mut thread = thread;
    thread.reasoning_effort = effort;
    response(
        id,
        json!({
            "thread": crate::host_commands::thread_json(&thread),
            "prompt": prompt,
            "branch": worktree.branch,
            "path": worktree.path.display().to_string(),
        }),
    )
}

fn thread_permission_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "thread-permission args must be an object",
            )
        }
    };
    let Some(thread_id) = args
        .get("thread")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|thread| !thread.is_empty())
    else {
        return error_response(
            id,
            "malformed_line",
            "thread-permission args.thread must be a non-empty string",
        );
    };
    let Some(mode) = args
        .get("mode")
        .and_then(Value::as_str)
        .and_then(crate::types::PermissionMode::parse)
    else {
        return error_response(
            id,
            "malformed_line",
            "thread-permission args.mode must be plan, default, acceptEdits, or bypassPermissions",
        );
    };
    let thread = match store.get_thread(thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return error_response(id, "not_found", format!("no thread matches {thread_id}"))
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    let Some(ceiling) = crate::types::PermissionMode::parse(&grant.permission_ceiling) else {
        return error_response(
            id,
            "ceiling",
            "the grant carries an unknown permission ceiling",
        );
    };
    if !mode.within_ceiling(ceiling) {
        return error_response(
            id,
            "ceiling",
            format!("{mode} is above the grant ceiling {ceiling}"),
        );
    }
    let previous = thread.permission_mode;
    let changed = previous != mode;
    if changed {
        if let Err(error) = store.set_thread_permission_mode(&thread.id, mode) {
            return error_response(id, "internal", error.to_string());
        }
        let environment = engine
            .map(EnginePool::environment)
            .unwrap_or_else(|| "unclaimed".into());
        if let Ok(event) = crate::audit::grant_event(
            &grant.grant_id,
            &environment,
            Some(&thread.id),
            Some(&thread.id),
            crate::audit::AuditAction::ThreadPermission,
            &json!({
                "thread_id": thread.id,
                "previous": previous.as_str(),
                "mode": mode.as_str(),
            }),
        ) {
            let _ = store.append_audit_event(&event);
        }
    }
    response(
        id,
        json!({
            "thread": {"id": thread.id, "permission_mode": mode.as_str()},
            "changed": changed,
        }),
    )
}

const MAX_GOAL_CHARS: usize = 2000;

/// Sets, pauses, resumes, or clears one thread's goal. Mirrors the TUI `/goal`
/// store rules: a new objective starts the clock, pause freezes it, resume
/// shifts the start forward by the paused span, and clear drops both instants.
fn thread_goal_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "thread-goal args must be an object"),
    };
    let Some(thread_id) = args
        .get("thread")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|thread| !thread.is_empty())
    else {
        return error_response(
            id,
            "malformed_line",
            "thread-goal args.thread must be a non-empty string",
        );
    };
    let Some(action) = args.get("action").and_then(Value::as_str) else {
        return error_response(
            id,
            "malformed_line",
            "thread-goal args.action must be set, pause, resume, or clear",
        );
    };
    if !matches!(action, "set" | "pause" | "resume" | "clear") {
        return error_response(
            id,
            "malformed_line",
            "thread-goal args.action must be set, pause, resume, or clear",
        );
    }
    let objective = if action == "set" {
        let Some(goal) = args.get("goal").and_then(Value::as_str).map(str::trim) else {
            return error_response(
                id,
                "malformed_line",
                "thread-goal args.goal must be a non-empty string",
            );
        };
        if goal.is_empty() {
            return error_response(
                id,
                "malformed_line",
                "thread-goal args.goal must be a non-empty string",
            );
        }
        if goal.chars().count() > MAX_GOAL_CHARS {
            return error_response(
                id,
                "malformed_line",
                format!("thread-goal args.goal must be at most {MAX_GOAL_CHARS} characters"),
            );
        }
        if goal.contains(['\r', '\n']) {
            return error_response(
                id,
                "malformed_line",
                "thread-goal args.goal must be a single line",
            );
        }
        Some(goal.to_string())
    } else {
        None
    };
    let thread = match store.get_thread(thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return error_response(id, "not_found", format!("no thread matches {thread_id}"))
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    let Some(ceiling) = crate::types::PermissionMode::parse(&grant.permission_ceiling) else {
        return error_response(
            id,
            "ceiling",
            "the grant carries an unknown permission ceiling",
        );
    };
    if !thread.permission_mode.within_ceiling(ceiling) {
        return error_response(
            id,
            "ceiling",
            format!(
                "thread {} runs with {} above the grant ceiling {ceiling}",
                thread.id, thread.permission_mode
            ),
        );
    }
    let mut precondition_mismatch = false;
    if let Some(expected) = args.get("expected_goal") {
        precondition_mismatch |= match expected {
            Value::Null => thread.goal.is_some(),
            Value::String(goal) => thread.goal.as_deref() != Some(goal.as_str()),
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "thread-goal args.expected_goal must be a string or null",
                )
            }
        };
    }
    if let Some(expected) = args.get("expected_goal_status") {
        precondition_mismatch |= match expected.as_str() {
            Some(status) => thread.goal_status.as_str() != status,
            None => {
                return error_response(
                    id,
                    "malformed_line",
                    "thread-goal args.expected_goal_status must be a string",
                )
            }
        };
    }
    if let Some(expected) = args.get("expected_goal_paused") {
        precondition_mismatch |= match expected.as_bool() {
            Some(paused) => thread.goal_paused != paused,
            None => {
                return error_response(
                    id,
                    "malformed_line",
                    "thread-goal args.expected_goal_paused must be a boolean",
                )
            }
        };
    }
    if let Some(expected) = args.get("expected_goal_started_at") {
        precondition_mismatch |= match expected {
            Value::Null => thread.goal_started_at.is_some(),
            Value::String(started) => thread.goal_started_at.as_deref() != Some(started.as_str()),
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "thread-goal args.expected_goal_started_at must be a string or null",
                )
            }
        };
    }
    if let Some(expected) = args.get("expected_goal_paused_at") {
        precondition_mismatch |= match expected {
            Value::Null => thread.goal_paused_at.is_some(),
            Value::String(paused_at) => {
                thread.goal_paused_at.as_deref() != Some(paused_at.as_str())
            }
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "thread-goal args.expected_goal_paused_at must be a string or null",
                )
            }
        };
    }
    if precondition_mismatch {
        return error_response(
            id,
            "conflict",
            "the goal changed; refresh the thread and try again",
        );
    }
    let (next_goal, next_status) = match action {
        "set" => (objective, crate::types::GoalStatus::Active),
        "pause" => match thread.goal.clone() {
            Some(goal) => (Some(goal), crate::types::GoalStatus::Paused),
            None => {
                return error_response(
                    id,
                    "conflict",
                    "no goal to pause; set one with action set first",
                )
            }
        },
        "resume" => match thread.goal.clone() {
            Some(goal) => (Some(goal), crate::types::GoalStatus::Active),
            None => {
                return error_response(
                    id,
                    "conflict",
                    "no goal to resume; set one with action set first",
                )
            }
        },
        _ => (None, crate::types::GoalStatus::Active),
    };
    let next_paused = next_status.is_paused();
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let update = match store.set_thread_goal_status_with_audit(
        &thread.id,
        next_goal.as_deref(),
        next_status,
        |previous_goal, previous_paused| {
            crate::audit::grant_event(
                &grant.grant_id,
                &environment,
                Some(&thread.id),
                Some(&thread.id),
                crate::audit::AuditAction::ThreadGoal,
                &json!({
                    "thread_id": thread.id,
                    "action": action,
                    "previous_goal": previous_goal,
                    "previous_paused": previous_paused,
                    "goal": next_goal,
                    "paused": next_paused,
                }),
            )
        },
    ) {
        Ok(result) => result,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "thread": {
                "id": thread.id,
                "goal": next_goal,
                "goal_paused": next_paused,
                "goal_status": next_status.as_str(),
                "goal_started_at": update.clock.started_at,
                "goal_paused_at": update.clock.paused_at,
                "goal_checks": update.checks,
                "goal_last_check": update.last_check,
            },
            "changed": update.changed,
        }),
    )
}

/// Prefixes a prompt with the thread's active goal the way the TUI and
/// schedule triggers do. A paused goal is not injected.
fn goal_prefixed_text(thread: &crate::store::ThreadRow, text: &str) -> String {
    match (&thread.goal, thread.goal_status) {
        (Some(goal), crate::types::GoalStatus::Active) => {
            format!("{}{text}", crate::skill_dispatch::goal_prefix(goal))
        }
        _ => text.to_string(),
    }
}

fn submit_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "submit args must be an object"),
    };
    let thread_id = match args.get("thread") {
        Some(Value::String(thread)) if !thread.is_empty() => thread.as_str(),
        _ => {
            return error_response(
                id,
                "malformed_line",
                "submit args.thread must be a non-empty string",
            )
        }
    };
    let text = match args.get("text") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.as_str(),
        _ => {
            return error_response(
                id,
                "malformed_line",
                "submit args.text must be a non-empty string",
            )
        }
    };
    let skip_handoff = args
        .get("skip_handoff")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let key = match request_key(args, &id) {
        Ok(key) => key,
        Err(error) => return error,
    };
    match store.replay_idempotent_request(key, SUBMIT_OPERATION) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let thread = match store.get_thread(thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return error_response(id, "not_found", format!("no thread matches {thread_id}"))
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    if thread.permission_mode == crate::types::PermissionMode::BypassPermissions {
        return error_response(
            id,
            "ceiling",
            "the thread runs with bypassPermissions; set a safe mode before submitting remotely",
        );
    }
    let ceiling = match crate::types::PermissionMode::parse(&grant.permission_ceiling) {
        Some(ceiling) => ceiling,
        None => {
            return error_response(
                id,
                "ceiling",
                "the grant carries an unknown permission ceiling",
            )
        }
    };
    if !thread.permission_mode.within_ceiling(ceiling) {
        return error_response(
            id,
            "ceiling",
            format!(
                "thread {thread_id} runs with {} above the grant ceiling {ceiling}",
                thread.permission_mode
            ),
        );
    }
    let pending = engine.list_questions(&grant.project_allowlist, Some(thread_id));
    if !pending.is_empty() {
        if !grant.scopes.iter().any(|scope| scope == "approve") {
            return error_response(
                id,
                "not_permitted",
                "answering a pending question needs the approve scope",
            );
        }
        if pending.len() > 1 {
            return error_response(
                id,
                "malformed_line",
                "several questions are pending; use --answer with a request id",
            );
        }
        let row = &pending[0];
        let request_id = match row.get("request_id").and_then(Value::as_str) {
            Some(request) if !request.is_empty() => request,
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "the pending question has no request id",
                )
            }
        };
        let prompts = match row.get("questions").and_then(Value::as_array) {
            Some(prompts) if !prompts.is_empty() => prompts,
            _ => {
                return error_response(id, "malformed_line", "the pending question has no prompts")
            }
        };
        let mut answers = Vec::with_capacity(prompts.len());
        for prompt in prompts {
            let Some(prompt_id) = prompt
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                return error_response(id, "malformed_line", "a pending question prompt has no id");
            };
            answers.push(crate::types::QuestionAnswer {
                id: prompt_id.to_string(),
                answers: vec![text.to_string()],
            });
        }
        match engine.take_question(&grant.project_allowlist, request_id, &answers) {
            Ok((engine_link, taken)) => {
                let body = json!({
                    "request_id": taken.pending.id,
                    "thread_id": taken.pending.thread_id,
                    "prompts": taken.pending.questions.len(),
                    "answered": true,
                    "accepted": true,
                });
                match store.claim_idempotent_request(
                    key,
                    SUBMIT_OPERATION,
                    &taken.pending.thread_id,
                    &body.to_string(),
                ) {
                    Ok(Some(stored)) => {
                        engine_link.put_back_question(taken);
                        return replay_response(id, &stored);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        engine_link.put_back_question(taken);
                        return error_response(id, "idempotency_conflict", error.to_string());
                    }
                }
                let audit = match crate::audit::grant_event(
                    &grant.grant_id,
                    &engine_link.environment(),
                    Some(&taken.pending.id),
                    Some(&taken.pending.thread_id),
                    crate::audit::AuditAction::QuestionAnswer,
                    &crate::audit::question_answer_payload(
                        &taken.pending.id,
                        &taken.pending.questions,
                        &taken.answers,
                    ),
                ) {
                    Ok(audit) => audit,
                    Err(error) => {
                        engine_link.put_back_question(taken);
                        let _ = store.forget_idempotent_request(key, SUBMIT_OPERATION);
                        return error_response(id, "internal", error.to_string());
                    }
                };
                let text = crate::question_reply::answer_transcript(
                    &taken.pending.questions,
                    &taken.answers,
                );
                if let Err(error) =
                    store.add_question_answer_with_audit(&taken.pending.thread_id, &text, &audit)
                {
                    engine_link.put_back_question(taken);
                    let _ = store.forget_idempotent_request(key, SUBMIT_OPERATION);
                    return error_response(id, "internal", error.to_string());
                }
                let _ = taken.pending.respond.send(taken.answers);
                return response(id, body);
            }
            Err(QuestionTakeError::Invalid(error)) => {
                return error_response(
                    id,
                    "malformed_line",
                    format!("{error}; use --answer with a request id"),
                )
            }
            Err(QuestionTakeError::NotFound) => {
                return error_response(
                    id,
                    "not_found",
                    format!("no pending question matches {request_id}"),
                )
            }
        }
    }
    let engine = match engine.engine_for(&cwd) {
        Ok(engine) => engine,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            )
        }
    };
    let body = json!({ "thread_id": thread_id, "accepted": true });
    match store.claim_idempotent_request(key, SUBMIT_OPERATION, thread_id, &body.to_string()) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let goal_prefix = thread.goal.is_some() && thread.goal_status.is_active();
    let text = goal_prefixed_text(&thread, text);
    let audit = match crate::audit::grant_event(
        &grant.grant_id,
        &engine.environment(),
        Some(thread_id),
        Some(thread_id),
        crate::audit::AuditAction::TurnSubmitRequest,
        &json!({
            "thread_id": thread_id,
            "text_len": text.chars().count(),
            "goal": goal_prefix,
            "skip_handoff": skip_handoff,
        }),
    ) {
        Ok(audit) => audit,
        Err(error) => {
            let _ = store.forget_idempotent_request(key, SUBMIT_OPERATION);
            return error_response(id, "internal", error.to_string());
        }
    };
    if let Err(error) = store.append_audit_event(&audit) {
        let _ = store.forget_idempotent_request(key, SUBMIT_OPERATION);
        return error_response(id, "internal", error.to_string());
    }
    let accepted =
        engine.submit_with_handoff(thread_id, &text, thread.permission_mode, skip_handoff);
    // The submit bumped the live generation before this clear, so a
    // publication captured earlier cannot restore the row.
    let _ = store.clear_live_reply(thread_id);
    if !accepted {
        let _ = store.forget_idempotent_request(key, SUBMIT_OPERATION);
        return error_response(id, "internal", "the host engine is not running");
    }
    response(id, body)
}

const RETRY_OPERATION: &str = "retry";

/// Retries one failed or unverified turn through the host engine. The stored
/// prompt is the original first user message of that turn; the request is
/// pinned to the thread's current harness and refused while the thread has
/// open work or a native session that already covers a later turn.
fn retry_request(
    store: &BatonStore,
    home: &std::path::Path,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "retry args must be an object"),
    };
    let thread_id = match args.get("thread") {
        Some(Value::String(thread)) if !thread.is_empty() => thread.as_str(),
        _ => {
            return error_response(
                id,
                "malformed_line",
                "retry args.thread must be a non-empty string",
            )
        }
    };
    let turn = match args.get("turn").and_then(Value::as_i64) {
        Some(turn) if turn >= 1 => turn,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "retry args.turn must be a positive integer",
            )
        }
    };
    let key = match request_key(args, &id) {
        Ok(key) => key,
        Err(error) => return error,
    };
    match store.replay_idempotent_request(key, RETRY_OPERATION) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let thread = match store.get_thread(thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return error_response(id, "not_found", format!("no thread matches {thread_id}"))
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        );
    }
    if thread.permission_mode == crate::types::PermissionMode::BypassPermissions {
        return error_response(
            id,
            "ceiling",
            "the thread runs with bypassPermissions; set a safe mode before retrying remotely",
        );
    }
    let ceiling = match crate::types::PermissionMode::parse(&grant.permission_ceiling) {
        Some(ceiling) => ceiling,
        None => {
            return error_response(
                id,
                "ceiling",
                "the grant carries an unknown permission ceiling",
            )
        }
    };
    if !thread.permission_mode.within_ceiling(ceiling) {
        return error_response(
            id,
            "ceiling",
            format!(
                "thread {thread_id} runs with {} above the grant ceiling {ceiling}",
                thread.permission_mode
            ),
        );
    }
    match store.thread_open_work(thread_id) {
        Ok(None) => {}
        Ok(Some(crate::store::ThreadOpenWork::Queue)) => {
            return error_response(
                id,
                "queue",
                "this thread still has queued messages; send or clear them before retrying",
            )
        }
        Ok(Some(_)) => {
            return error_response(
                id,
                "open_work",
                "this thread still has open work; wait for settlement before retrying",
            )
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    }
    let retryable = match store.list_retryable_turns(thread_id) {
        Ok(rows) => rows,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let Some(row) = retryable.into_iter().find(|row| row.turn == turn) else {
        return error_response(
            id,
            "not_retryable",
            format!("turn {turn} is not failed or unverified with a stored prompt"),
        );
    };
    if let Ok(Some(session)) =
        crate::provider_runtime::current_session(store, home, &thread, thread.current_provider)
    {
        if session.covered_turn > turn {
            return error_response(
                id,
                "session_coverage",
                format!(
                    "the native session already covers turn {}; retrying turn {turn} would run against later context",
                    session.covered_turn
                ),
            );
        }
    }
    let prompt = match store.retry_prompt(thread_id, turn, row.message_id) {
        Ok(Some(prompt)) => prompt,
        Ok(None) => {
            return error_response(
                id,
                "not_retryable",
                format!("turn {turn} has no stored user prompt"),
            )
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let needs_handoff = match crate::provider_runtime::thread_retry_requires_handoff(
        store,
        home,
        &thread,
        Some(turn),
    ) {
        Ok(required) => required,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let engine = match engine.engine_for(&cwd) {
        Ok(engine) => engine,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            )
        }
    };
    let body = json!({
        "thread_id": thread_id,
        "turn": turn,
        "accepted": true,
        "retried": true,
    });
    match store.claim_idempotent_request(key, RETRY_OPERATION, thread_id, &body.to_string()) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let audit = match crate::audit::grant_event(
        &grant.grant_id,
        &engine.environment(),
        Some(thread_id),
        Some(thread_id),
        crate::audit::AuditAction::TurnSubmitRequest,
        &json!({
            "thread_id": thread_id,
            "turn": turn,
            "retry": true,
            "prompt_len": prompt.chars().count(),
        }),
    ) {
        Ok(audit) => audit,
        Err(error) => {
            let _ = store.forget_idempotent_request(key, RETRY_OPERATION);
            return error_response(id, "internal", error.to_string());
        }
    };
    if let Err(error) = store.append_audit_event(&audit) {
        let _ = store.forget_idempotent_request(key, RETRY_OPERATION);
        return error_response(id, "internal", error.to_string());
    }
    let accepted = engine.submit_retry(
        thread_id,
        &prompt,
        thread.permission_mode,
        crate::types::ProviderKey::from(thread.current_provider),
        !needs_handoff,
    );
    let _ = store.clear_live_reply(thread_id);
    if !accepted {
        let _ = store.forget_idempotent_request(key, RETRY_OPERATION);
        return error_response(id, "internal", "the host engine is not running");
    }
    response(id, body)
}

fn approvals_request(
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    if !engine.has_allowed_engine(&grant.project_allowlist) {
        return error_response(
            id,
            "not_permitted",
            "the grant does not allow any served project",
        );
    }
    let thread = match value.get("args") {
        None | Some(Value::Null) => None,
        Some(Value::Object(args)) => match args.get("thread") {
            None | Some(Value::Null) => None,
            Some(Value::String(thread)) if !thread.is_empty() => Some(thread.as_str()),
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "approvals args.thread must be a non-empty string",
                )
            }
        },
        _ => return error_response(id, "malformed_line", "approvals args must be an object"),
    };
    response(
        id,
        json!({ "approvals": engine.list_approvals(&grant.project_allowlist, thread) }),
    )
}

fn respond_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    if !engine.has_allowed_engine(&grant.project_allowlist) {
        return error_response(
            id,
            "not_permitted",
            "the grant does not allow any served project",
        );
    }
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "respond args must be an object"),
    };
    let request_id = match args.get("request") {
        Some(Value::String(request))
            if !request.is_empty()
                && request.chars().count() <= 256
                && !request.chars().any(char::is_control) =>
        {
            request.as_str()
        }
        _ => {
            return error_response(
                id,
                "malformed_line",
                "respond args.request must be a non-empty string of at most 256 characters",
            )
        }
    };
    let choice_id = match args.get("choice") {
        Some(Value::String(choice))
            if !choice.is_empty()
                && choice.chars().count() <= 128
                && !choice.chars().any(char::is_control) =>
        {
            choice.as_str()
        }
        _ => {
            return error_response(
                id,
                "malformed_line",
                "respond args.choice must be a non-empty string of at most 128 characters",
            )
        }
    };
    let key = match request_key(args, &id) {
        Ok(key) => key,
        Err(error) => return error,
    };
    match store.replay_idempotent_request(key, RESPOND_OPERATION) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let Some((engine, taken)) =
        engine.take_approval(&grant.project_allowlist, request_id, choice_id)
    else {
        return match store.replay_idempotent_request(key, RESPOND_OPERATION) {
            Ok(Some(stored)) => replay_response(id, &stored),
            Ok(None) => error_response(
                id,
                "not_found",
                format!("no pending approval matches {request_id} with choice {choice_id}"),
            ),
            Err(error) => error_response(id, "idempotency_conflict", error.to_string()),
        };
    };
    let decision = taken.choice.decision();
    let body = json!({
        "request_id": taken.pending.id,
        "thread_id": taken.pending.thread_id,
        "choice": taken.choice.id,
        "decision": decision.as_str(),
        "answered": true,
    });
    match store.claim_idempotent_request(
        key,
        RESPOND_OPERATION,
        &taken.pending.thread_id,
        &body.to_string(),
    ) {
        Ok(Some(stored)) => {
            engine.put_back_approval(taken);
            return replay_response(id, &stored);
        }
        Ok(None) => {}
        Err(error) => {
            engine.put_back_approval(taken);
            return error_response(id, "idempotency_conflict", error.to_string());
        }
    }
    let audit = match crate::audit::grant_event(
        &grant.grant_id,
        &engine.environment(),
        Some(&taken.pending.id),
        Some(&taken.pending.thread_id),
        crate::audit::AuditAction::ApprovalDecide,
        &json!({
            "request_id": taken.pending.id,
            "kind": taken.pending.kind,
            "decision": decision.as_str(),
            "label": taken.choice.label,
        }),
    ) {
        Ok(audit) => audit,
        Err(error) => {
            engine.put_back_approval(taken);
            let _ = store.forget_idempotent_request(key, RESPOND_OPERATION);
            return error_response(id, "internal", error.to_string());
        }
    };
    if let Err(error) = store.append_audit_event(&audit) {
        engine.put_back_approval(taken);
        let _ = store.forget_idempotent_request(key, RESPOND_OPERATION);
        return error_response(id, "internal", error.to_string());
    }
    let _ = taken.pending.respond.send(decision);
    response(id, body)
}

fn questions_request(
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    if !engine.has_allowed_engine(&grant.project_allowlist) {
        return error_response(
            id,
            "not_permitted",
            "the grant does not allow any served project",
        );
    }
    let thread = match value.get("args") {
        None | Some(Value::Null) => None,
        Some(Value::Object(args)) => match args.get("thread") {
            None | Some(Value::Null) => None,
            Some(Value::String(thread)) if !thread.is_empty() => Some(thread.as_str()),
            _ => {
                return error_response(
                    id,
                    "malformed_line",
                    "questions args.thread must be a non-empty string",
                )
            }
        },
        _ => return error_response(id, "malformed_line", "questions args must be an object"),
    };
    response(
        id,
        json!({ "questions": engine.list_questions(&grant.project_allowlist, thread) }),
    )
}

/// Resolves the thread named by a queue request and enforces the grant's
/// project allowlist before any queue row is listed or changed.
fn queue_target(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> std::result::Result<(crate::store::ThreadRow, Map<String, Value>), Value> {
    let args = match value.get("args") {
        Some(Value::Object(args)) => args.clone(),
        _ => {
            return Err(error_response(
                id,
                "malformed_line",
                "queue args must be an object",
            ))
        }
    };
    let thread_id = match args.get("thread") {
        Some(Value::String(thread))
            if !thread.is_empty()
                && thread.chars().count() <= 256
                && !thread.chars().any(char::is_control) =>
        {
            thread.as_str()
        }
        _ => {
            return Err(error_response(
                id,
                "malformed_line",
                "queue args.thread must be a non-empty string of at most 256 characters",
            ))
        }
    };
    let thread = match store.get_thread(thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return Err(error_response(
                id,
                "not_found",
                format!("no thread matches {thread_id}"),
            ))
        }
        Err(error) => return Err(error_response(id, "internal", error.to_string())),
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return Err(error_response(
            id,
            "not_permitted",
            format!("thread {thread_id} is outside the grant's project allowlist"),
        ));
    }
    Ok((thread, args))
}

fn queue_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let entries = match store.list_queued_message_entries(&thread.id) {
        Ok(entries) => entries,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "thread_id": thread.id,
            "count": entries.len(),
            "queue": entries
                .iter()
                .map(|entry| json!({ "id": entry.id, "text": entry.text }))
                .collect::<Vec<_>>(),
        }),
    )
}

fn queue_add_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let text = match args.get("text") {
        Some(Value::String(text)) if !text.trim().is_empty() && text.len() <= 64 * 1024 => {
            text.as_str()
        }
        Some(Value::String(text)) if text.len() > 64 * 1024 => {
            return error_response(
                id,
                "malformed_line",
                "queue-add args.text is too long (max 65536 bytes)",
            );
        }
        _ => {
            return error_response(
                id,
                "malformed_line",
                "queue-add args.text must be a non-empty string",
            );
        }
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let body = json!({
        "thread_id": thread.id,
        "queued": true,
        "replayed": false,
    });
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::QueueAdd,
        &json!({ "thread_id": thread.id, "bytes": text.len() }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.enqueue_message_with_audit_idempotent(
        &thread.id,
        text,
        key,
        QUEUE_ADD_OPERATION,
        &body.to_string(),
        &event,
    ) {
        Ok(crate::store::QueueAddOutcome::Added { id: queue_id, .. }) => {
            let count = store
                .list_queued_message_entries(&thread.id)
                .map(|entries| entries.len())
                .unwrap_or(0);
            let mut body = body;
            body["queue_id"] = json!(queue_id);
            body["count"] = json!(count);
            response(id, body)
        }
        Ok(crate::store::QueueAddOutcome::Replayed(stored)) => replay_response(id, &stored),
        Ok(crate::store::QueueAddOutcome::Conflict(error)) => {
            error_response(id, "idempotency_conflict", error)
        }
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn queue_clear_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let body = json!({
        "thread_id": thread.id,
        "cleared": true,
        "count": 0,
        "replayed": false,
    });
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::QueueClear,
        &json!({ "thread_id": thread.id, "clear": true }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.clear_queued_messages_with_audit_idempotent(
        &thread.id,
        key,
        QUEUE_CLEAR_OPERATION,
        &body.to_string(),
        &event,
    ) {
        Ok(crate::store::QueueClearOutcome::Cleared { count, .. }) => {
            let mut body = body;
            body["cleared"] = json!(count > 0);
            response(id, body)
        }
        Ok(crate::store::QueueClearOutcome::Replayed(stored)) => replay_response(id, &stored),
        Ok(crate::store::QueueClearOutcome::Conflict(error)) => {
            error_response(id, "idempotency_conflict", error)
        }
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

/// Drains the oldest queued follow-up into the host engine. The queue row is
/// deleted in the same transaction as the idempotency claim, so a retry cannot
/// start the next queued message. The caller must have no running turn.
fn queue_drain_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    if thread.permission_mode == crate::types::PermissionMode::BypassPermissions {
        return error_response(
            id,
            "ceiling",
            "the thread runs with bypassPermissions; set a safe mode before draining remotely",
        );
    }
    let ceiling = match crate::types::PermissionMode::parse(&grant.permission_ceiling) {
        Some(ceiling) => ceiling,
        None => {
            return error_response(
                id,
                "ceiling",
                "the grant carries an unknown permission ceiling",
            );
        }
    };
    if !thread.permission_mode.within_ceiling(ceiling) {
        return error_response(
            id,
            "ceiling",
            format!(
                "thread {} runs with {} above the grant ceiling {ceiling}",
                thread.id, thread.permission_mode
            ),
        );
    }
    let entries = match store.list_queued_message_entries(&thread.id) {
        Ok(entries) => entries,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.thread_open_work(&thread.id) {
        Ok(None) | Ok(Some(crate::store::ThreadOpenWork::Queue)) => {}
        Ok(Some(_)) => {
            return response(
                id,
                json!({
                    "thread_id": thread.id,
                    "drained": false,
                    "busy": true,
                    "count": entries.len(),
                }),
            );
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    }
    let Some(first) = entries.first() else {
        return response(
            id,
            json!({
                "thread_id": thread.id,
                "drained": false,
                "busy": false,
                "count": 0,
            }),
        );
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    let engine = match engine.engine_for(&cwd) {
        Ok(engine) => engine,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            );
        }
    };
    if !engine.is_running() {
        return error_response(id, "internal", "the host engine is not running");
    }
    let body = json!({
        "thread_id": thread.id,
        "queue_id": first.id,
        "text": first.text,
        "drained": true,
        "busy": false,
        "replayed": false,
    });
    let environment = engine.environment();
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::QueueDelete,
        &json!({ "thread_id": thread.id, "queue_id": first.id, "drain": true }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.delete_queued_message_with_audit(
        &thread.id,
        first.id,
        key,
        QUEUE_DRAIN_OPERATION,
        &body.to_string(),
        &event,
    ) {
        Ok(crate::store::QueueDeleteOutcome::Deleted { message, .. }) => {
            let delivered_text = goal_prefixed_text(&thread, &message.text);
            if engine
                .submit_queued(
                    &thread.id,
                    &delivered_text,
                    &message.text,
                    thread.permission_mode,
                )
                .is_none()
            {
                let remaining = store.list_queued_messages(&thread.id).unwrap_or_default();
                let mut restored = vec![message.text.clone()];
                restored.extend(remaining.iter().cloned());
                let _ = store.replace_queued_messages(&thread.id, &restored, remaining.len());
                let _ = store.forget_idempotent_request(key, QUEUE_DRAIN_OPERATION);
                if let Ok(restore) = crate::audit::grant_event(
                    &grant.grant_id,
                    &environment,
                    Some(&thread.id),
                    Some(&thread.id),
                    crate::audit::AuditAction::QueueAdd,
                    &json!({
                        "thread_id": thread.id,
                        "queue_id": message.id,
                        "restored": true,
                    }),
                ) {
                    let _ = store.append_audit_event(&restore);
                }
                return error_response(id, "internal", "the host engine is not running");
            }
            if let Ok(audit) = crate::audit::grant_event(
                &grant.grant_id,
                &environment,
                Some(&thread.id),
                Some(&thread.id),
                crate::audit::AuditAction::TurnSubmitRequest,
                &json!({
                    "thread_id": thread.id,
                    "queue_id": message.id,
                    "drain": true,
                    "text_len": message.text.chars().count(),
                    "goal": thread.goal.is_some() && thread.goal_status.is_active(),
                }),
            ) {
                let _ = store.append_audit_event(&audit);
            }
            let count = store
                .list_queued_message_entries(&thread.id)
                .map(|entries| entries.len())
                .unwrap_or(0);
            let mut body = body;
            body["count"] = json!(count);
            response(id, body)
        }
        Ok(crate::store::QueueDeleteOutcome::Replayed(stored)) => replay_response(id, &stored),
        Ok(crate::store::QueueDeleteOutcome::Missing) => error_response(
            id,
            "not_found",
            format!(
                "no queued message {} matches thread {}",
                first.id, thread.id
            ),
        ),
        Ok(crate::store::QueueDeleteOutcome::Conflict(error)) => {
            error_response(id, "idempotency_conflict", error)
        }
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn queue_delete_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let queue_id = match args.get("id") {
        Some(value) => match value.as_i64().filter(|id| *id > 0) {
            Some(id) => id,
            None => {
                return error_response(
                    id,
                    "malformed_line",
                    "queue-delete args.id must be a positive integer",
                )
            }
        },
        None => return error_response(id, "malformed_line", "queue-delete args.id is required"),
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let body = json!({
        "thread_id": thread.id,
        "queue_id": queue_id,
        "deleted": true,
        "replayed": false,
    });
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::QueueDelete,
        &json!({ "queue_id": queue_id }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.delete_queued_message_with_audit(
        &thread.id,
        queue_id,
        key,
        QUEUE_DELETE_OPERATION,
        &body.to_string(),
        &event,
    ) {
        Ok(crate::store::QueueDeleteOutcome::Deleted { .. }) => response(id, body),
        Ok(crate::store::QueueDeleteOutcome::Replayed(stored)) => replay_response(id, &stored),
        Ok(crate::store::QueueDeleteOutcome::Missing) => error_response(
            id,
            "not_found",
            format!("no queued message {queue_id} matches thread {}", thread.id),
        ),
        Ok(crate::store::QueueDeleteOutcome::Conflict(error)) => {
            error_response(id, "idempotency_conflict", error)
        }
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn queue_edit_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let queue_id = match args.get("id") {
        Some(value) => match value.as_i64().filter(|id| *id > 0) {
            Some(id) => id,
            None => {
                return error_response(
                    id,
                    "malformed_line",
                    "queue-edit args.id must be a positive integer",
                )
            }
        },
        None => return error_response(id, "malformed_line", "queue-edit args.id is required"),
    };
    let text = match args.get("text").and_then(Value::as_str) {
        Some(text) if text.len() > 65536 => {
            return error_response(
                id,
                "malformed_line",
                "queue-edit args.text is too long (max 65536 bytes)",
            )
        }
        Some(text) if !text.trim().is_empty() => text.to_string(),
        _ => {
            return error_response(
                id,
                "malformed_line",
                "queue-edit args.text must be a non-empty string",
            )
        }
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let body = json!({
        "thread_id": thread.id,
        "queue_id": queue_id,
        "text": text,
        "edited": true,
        "replayed": false,
    });
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::QueueEdit,
        &json!({ "queue_id": queue_id }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let body_text = body.to_string();
    match store.edit_queued_message_with_audit(
        &crate::store::QueueEditParams {
            thread_id: &thread.id,
            id: queue_id,
            new_text: &text,
            key,
            operation: QUEUE_EDIT_OPERATION,
            response: &body_text,
        },
        &event,
    ) {
        Ok(crate::store::QueueEditOutcome::Edited { .. }) => response(id, body),
        Ok(crate::store::QueueEditOutcome::Replayed(stored)) => replay_response(id, &stored),
        Ok(crate::store::QueueEditOutcome::Missing) => error_response(
            id,
            "not_found",
            format!("no queued message {queue_id} matches thread {}", thread.id),
        ),
        Ok(crate::store::QueueEditOutcome::Conflict(error)) => {
            error_response(id, "idempotency_conflict", error)
        }
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn steer_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let text = match args.get("text") {
        Some(Value::String(text)) if !text.trim().is_empty() && text.len() <= 64 * 1024 => {
            text.as_str()
        }
        Some(Value::String(text)) if text.len() > 64 * 1024 => {
            return error_response(
                id,
                "malformed_line",
                "steer args.text is too long (max 65536 bytes)",
            )
        }
        _ => {
            return error_response(
                id,
                "malformed_line",
                "steer args.text must be a non-empty string",
            )
        }
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    match store.replay_idempotent_request(key, STEER_OPERATION) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    let engine = match engine.engine_for(&cwd) {
        Ok(engine) => engine,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            )
        }
    };
    if !engine.is_running() {
        return error_response(id, "internal", "the host engine is not running");
    }
    if !engine.steer(&thread.id, text) {
        return error_response(id, "internal", "the host engine is not running");
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    let mut verdict = None;
    while std::time::Instant::now() < deadline {
        if let Some(found) = engine.take_steer_outcome(&thread.id, text) {
            verdict = Some(found);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let (delivered, rejected, reason) = match verdict {
        Some((true, _)) => (true, false, None),
        Some((false, reason)) => (false, true, reason),
        None => (false, false, None),
    };
    let body = json!({
        "thread_id": thread.id,
        "accepted": true,
        "delivered": delivered,
        "rejected": rejected,
        "pending": !delivered && !rejected,
        "reason": reason,
        "replayed": false,
    });
    let environment = engine.environment();
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::TurnSteer,
        &json!({
            "thread_id": thread.id,
            "text_len": text.chars().count(),
            "delivered": delivered,
            "rejected": rejected,
            "reason": reason,
        }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    if let Err(error) = store.append_audit_event(&event) {
        return error_response(id, "internal", error.to_string());
    }
    match store.claim_idempotent_request(key, STEER_OPERATION, &thread.id, &body.to_string()) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    response(id, body)
}

fn steer_status_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let text = match args.get("text") {
        Some(Value::String(text)) if !text.is_empty() && text.len() <= 64 * 1024 => text.as_str(),
        _ => {
            return error_response(
                id,
                "malformed_line",
                "steer-status args.text must be a non-empty string",
            )
        }
    };
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    let engine = match engine.engine_for(&cwd) {
        Ok(engine) => engine,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            )
        }
    };
    let (pending, delivered, rejected, reason) = match engine.take_steer_outcome(&thread.id, text) {
        Some((true, _)) => (false, true, false, None),
        Some((false, reason)) => (false, false, true, reason),
        None => (true, false, false, None),
    };
    response(
        id,
        json!({
            "thread_id": thread.id,
            "pending": pending,
            "delivered": delivered,
            "rejected": rejected,
            "reason": reason,
        }),
    )
}

fn interrupt_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let key = match request_key(&args, &id) {
        Ok(key) => key,
        Err(response) => return response,
    };
    match store.replay_idempotent_request(key, INTERRUPT_OPERATION) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    let engine = match engine.engine_for(&cwd) {
        Ok(engine) => engine,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            )
        }
    };
    if !engine.is_running() {
        return error_response(id, "internal", "the host engine is not running");
    }
    let accepted = engine.interrupt(&thread.id);
    let body = json!({
        "thread_id": thread.id,
        "accepted": accepted,
        "replayed": false,
    });
    let environment = engine.environment();
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::TurnInterrupt,
        &json!({ "thread_id": thread.id, "accepted": accepted }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    if let Err(error) = store.append_audit_event(&event) {
        return error_response(id, "internal", error.to_string());
    }
    match store.claim_idempotent_request(key, INTERRUPT_OPERATION, &thread.id, &body.to_string()) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    response(id, body)
}

fn retryable_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let turns = match store.list_retryable_turns(&thread.id) {
        Ok(turns) => turns,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "thread_id": thread.id,
            "turns": turns
                .iter()
                .map(|row| {
                    json!({
                        "turn": row.turn,
                        "provider": row.provider.as_str(),
                        "model": row.model,
                        "phase": row.phase.as_str(),
                        "error_preview": row.error_preview,
                        "prompt_preview": row.prompt_preview,
                        "prompt_len": row.prompt_len,
                    })
                })
                .collect::<Vec<_>>(),
        }),
    )
}

fn sessions_request(
    store: &BatonStore,
    sources: &crate::local_import::LocalSources,
    id: Value,
    value: &Value,
) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let provider = match args
        .and_then(|args| args.get("provider"))
        .and_then(Value::as_str)
    {
        Some(provider) => match crate::types::ProviderId::parse(provider) {
            Some(provider) => Some(provider),
            None => {
                return error_response(
                    id,
                    "malformed_line",
                    "sessions args.provider must be a built-in harness",
                )
            }
        },
        None => None,
    };
    let imported = match store.native_session_keys() {
        Ok(imported) => imported,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let claude_projects = sources.claude_config_dir.join("projects");
    let codex_sessions = sources.codex_home.join("sessions");
    let session_sources = crate::scanner::SessionSources {
        claude_projects: &claude_projects,
        codex_sessions: &codex_sessions,
        cursor_home: sources.cursor_home.as_deref(),
        grok_home: sources.grok_home.as_deref(),
        gemini_home: sources.gemini_home.as_deref(),
        opencode_bin: sources.opencode_bin.as_deref(),
    };
    let sessions = match crate::scanner::recent_sessions_with_imported(
        &imported,
        session_sources,
        provider,
        50,
    ) {
        Ok(sessions) => sessions,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "sessions": sessions
                .iter()
                .map(|session| {
                    json!({
                        "provider": session.provider.as_str(),
                        "native_session_id": session.native_session_id,
                        "title": session.title,
                        "model": session.model,
                        "cwd": session.cwd,
                        "last_active_ms": session.last_active_ms,
                        "messages": session.messages.len(),
                    })
                })
                .collect::<Vec<_>>(),
        }),
    )
}

fn session_import_request(
    store: &BatonStore,
    home: &Path,
    sources: &crate::local_import::LocalSources,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = match value.get("args").and_then(Value::as_object) {
        Some(args) => args,
        None => {
            return error_response(
                id,
                "malformed_line",
                "session-import args must be an object",
            )
        }
    };
    let provider = match args
        .get("provider")
        .and_then(Value::as_str)
        .and_then(crate::types::ProviderId::parse)
    {
        Some(provider) => provider,
        None => {
            return error_response(
                id,
                "malformed_line",
                "session-import args.provider must be a built-in harness",
            )
        }
    };
    let session_id = match args.get("session_id").and_then(Value::as_str) {
        Some(session) if !session.is_empty() && session.len() <= 256 => session,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "session-import args.session_id must be a non-empty string",
            )
        }
    };
    let fallback_cwd = args
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|cwd| cwd.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| home.to_string_lossy().to_string());
    let imported = match store.native_session_keys() {
        Ok(imported) => imported,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let claude_projects = sources.claude_config_dir.join("projects");
    let codex_sessions = sources.codex_home.join("sessions");
    let session_sources = crate::scanner::SessionSources {
        claude_projects: &claude_projects,
        codex_sessions: &codex_sessions,
        cursor_home: sources.cursor_home.as_deref(),
        grok_home: sources.grok_home.as_deref(),
        gemini_home: sources.gemini_home.as_deref(),
        opencode_bin: sources.opencode_bin.as_deref(),
    };
    let sessions = match crate::scanner::recent_sessions_with_imported(
        &imported,
        session_sources,
        Some(provider),
        crate::scanner::SESSION_SCAN_LIMIT,
    ) {
        Ok(sessions) => sessions,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let Some(mut session) = sessions
        .into_iter()
        .find(|session| session.native_session_id == session_id)
    else {
        return error_response(
            id,
            "not_found",
            format!("no unimported {provider} session matches {session_id}"),
        );
    };
    if let Err(error) = crate::scanner::hydrate_session(&mut session) {
        return error_response(id, "internal", error.to_string());
    }
    let resolved = crate::config::resolve_config(home, Path::new(&fallback_cwd));
    let fallback_model = resolved.for_provider(provider).model.clone();
    let thread = match store.import_discovered_session(&session, &fallback_cwd, &fallback_model) {
        Ok(thread) => thread,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::LocalImport,
        &json!({
            "provider": provider.as_str(),
            "session": session_id,
            "thread_id": thread.id,
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(
        id,
        json!({ "thread": crate::host_commands::thread_json(&thread) }),
    )
}

fn handoff_preview_request(
    store: &BatonStore,
    home: &Path,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let prompt = args.get("prompt").and_then(Value::as_str).unwrap_or("");
    let Some(provider) = thread.provider_key.builtin() else {
        return response(
            id,
            json!({ "thread_id": thread.id, "needed": false, "unseen": 0 }),
        );
    };
    match crate::handoff::preview_from_store(store, &thread, provider, home, prompt) {
        Ok(Some(preview)) => response(
            id,
            json!({
                "thread_id": thread.id,
                "needed": true,
                "payload": preview.payload,
                "unseen": preview.unseen,
            }),
        ),
        Ok(None) => response(
            id,
            json!({ "thread_id": thread.id, "needed": false, "unseen": 0 }),
        ),
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn subagents_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let thread = match args
        .and_then(|args| args.get("thread"))
        .and_then(Value::as_str)
    {
        Some(thread) if !thread.is_empty() => Some(thread),
        _ => None,
    };
    let rows = match thread {
        Some(thread_id) => {
            let thread = match store.get_thread(thread_id) {
                Ok(Some(thread)) => thread,
                Ok(None) => {
                    return error_response(
                        id,
                        "not_found",
                        format!("no thread matches {thread_id}"),
                    )
                }
                Err(error) => return error_response(id, "internal", error.to_string()),
            };
            let cwd =
                std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
            if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
                return error_response(
                    id,
                    "not_permitted",
                    format!("thread {thread_id} is outside the grant's project allowlist"),
                );
            }
            match store.list_subagents(thread_id) {
                Ok(rows) => rows
                    .into_iter()
                    .map(|row| (thread.title.clone(), row))
                    .collect::<Vec<_>>(),
                Err(error) => return error_response(id, "internal", error.to_string()),
            }
        }
        None => match store.list_all_subagents(100) {
            Ok(rows) => rows,
            Err(error) => return error_response(id, "internal", error.to_string()),
        },
    };
    response(
        id,
        json!({
            "subagents": rows
                .iter()
                .map(|(title, row)| {
                    json!({
                        "thread_id": row.thread_id,
                        "thread_title": title,
                        "turn": row.turn,
                        "provider": row.provider,
                        "name": row.name,
                        "detail": row.detail,
                        "effort": row.effort,
                        "status": row.status,
                        "started_at": row.started_at,
                        "finished_at": row.finished_at,
                    })
                })
                .collect::<Vec<_>>(),
        }),
    )
}

const WORKER_AUTO_CLOSE_GRACE_SECS: i64 = 120;

fn worker_auto_close_json(
    task: &crate::store::OrchestrationTaskRow,
    thread_running: bool,
) -> Value {
    if task.keep_open {
        return json!({ "kept": true, "closes_at": Value::Null });
    }
    if thread_running
        || matches!(
            task.status.trim().to_ascii_lowercase().as_str(),
            "queued" | "running"
        )
    {
        return json!({ "kept": false, "closes_at": Value::Null });
    }
    let closes_at = task
        .finished_at
        .as_deref()
        .and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok())
        .map(|finished| {
            (finished.with_timezone(&chrono::Utc)
                + chrono::Duration::seconds(WORKER_AUTO_CLOSE_GRACE_SECS))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        });
    json!({ "kept": false, "closes_at": closes_at })
}

fn orchestration_runs_request(store: &BatonStore, id: Value, value: &Value) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let limit = args
        .and_then(|args| args.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 100) as usize;
    let all = args
        .and_then(|args| args.get("all"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut runs = match store.list_orchestration_runs(500) {
        Ok(runs) => runs,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    if !all {
        runs.retain(|run| run.archived_at.is_none());
    }
    runs.truncate(limit);
    let values: Vec<Value> = runs
        .iter()
        .map(|run| {
            let tasks = store.list_orchestration_tasks(&run.id).unwrap_or_default();
            json!({
                "id": run.id,
                "goal": run.goal,
                "coordinator_provider": run.coordinator_provider.as_str(),
                "coordinator_model": run.coordinator_model,
                "summary": run.summary,
                "status": run.status,
                "created_at": run.created_at,
                "finished_at": run.finished_at,
                "tasks": tasks
                    .iter()
                    .map(|task| {
                        let thread_running = task
                            .thread_id
                            .as_deref()
                            .and_then(|tid| store.count_open_turns(Some(tid)).ok())
                            .unwrap_or(0)
                            > 0;
                        json!({
                            "id": task.id,
                            "title": task.title,
                            "provider": task.provider.as_str(),
                            "model": task.model,
                            "status": task.status,
                            "thread_id": task.thread_id,
                            "worktree_path": task.worktree_path,
                            "branch": task.branch,
                            "prompt": task.prompt,
                            "text": task.text,
                            "error": task.error,
                            "reasoning_effort": task.reasoning_effort,
                            "created_at": task.created_at,
                            "finished_at": task.finished_at,
                            "keep_open": task.keep_open,
                            "auto_close": worker_auto_close_json(task, thread_running),
                        })
                    })
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    response(id, json!({ "runs": values }))
}

fn worker_keep_open_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(args) = value.get("args").and_then(Value::as_object) else {
        return error_response(
            id,
            "malformed_line",
            "worker-keep-open args must be an object",
        );
    };
    let task_id = args
        .get("task")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let thread_id = args
        .get("thread")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let task = if let Some(task_id) = task_id {
        match store.get_orchestration_task(task_id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                return error_response(
                    id,
                    "not_found",
                    format!("no orchestration task matches {task_id}"),
                )
            }
            Err(error) => return error_response(id, "internal", error.to_string()),
        }
    } else if let Some(thread_id) = thread_id {
        match store.orchestration_task_for_thread(thread_id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                return error_response(
                    id,
                    "not_found",
                    format!("no orchestration task matches thread {thread_id}"),
                )
            }
            Err(error) => return error_response(id, "internal", error.to_string()),
        }
    } else {
        return error_response(
            id,
            "malformed_line",
            "worker-keep-open requires args.task or args.thread",
        );
    };
    if let Some(ref tid) = task.thread_id {
        if let Ok(Some(thread)) = store.get_thread(tid) {
            let cwd = Path::new(&thread.cwd);
            if !crate::grants::allows_project(&grant.project_allowlist, cwd) {
                return error_response(
                    id,
                    "not_permitted",
                    format!("the grant does not allow project {}", cwd.display()),
                );
            }
        }
    } else if let Some(ref worktree) = task.worktree_path {
        let cwd = Path::new(worktree);
        if !crate::grants::allows_project(&grant.project_allowlist, cwd) {
            return error_response(
                id,
                "not_permitted",
                format!("the grant does not allow project {}", cwd.display()),
            );
        }
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let event = match crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        task.thread_id.as_deref(),
        Some(&task.id),
        crate::audit::AuditAction::WorkerKeepOpen,
        &json!({ "task_id": task.id, "run_id": task.run_id }),
    ) {
        Ok(event) => event,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    match store.keep_orchestration_task_open_with_audit(&task.id, &event) {
        Ok(Some((changed, _))) => response(
            id,
            json!({
                "task_id": task.id,
                "kept": true,
                "changed": changed,
                "auto_close": { "kept": true, "closes_at": Value::Null },
            }),
        ),
        Ok(None) => error_response(
            id,
            "not_found",
            format!("no orchestration task matches {}", task.id),
        ),
        Err(error) => error_response(id, "internal", error.to_string()),
    }
}

fn audit_request(store: &BatonStore, id: Value, value: &Value) -> Value {
    let args = value.get("args").and_then(Value::as_object);
    let limit = args
        .and_then(|args| args.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let thread = args
        .and_then(|args| args.get("thread"))
        .and_then(Value::as_str)
        .filter(|thread| !thread.is_empty());
    let events = match store.list_audit_events(limit) {
        Ok(events) => events,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "events": events
                .iter()
                .filter(|event| thread.is_none_or(|thread| event.thread_id.as_deref() == Some(thread)))
                .map(|event| {
                    json!({
                        "id": event.id,
                        "actor": event.actor,
                        "action": event.action,
                        "scope": event.scope,
                        "target": event.target,
                        "thread_id": event.thread_id,
                        "result": event.result,
                        "created_at": event.created_at,
                    })
                })
                .collect::<Vec<_>>(),
        }),
    )
}

fn latest_diff_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let messages = match store.list_messages(&thread.id) {
        Ok(messages) => messages,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let diff = messages
        .into_iter()
        .rev()
        .find(|message| message.role == "diff");
    response(
        id,
        json!({
            "thread_id": thread.id,
            "turn": diff.as_ref().map(|message| message.turn),
            "diff": diff.as_ref().map(|message| message.text.clone()),
        }),
    )
}

fn review_note_json(note: &crate::store::ReviewNoteRow) -> Value {
    json!({
        "id": note.id,
        "path": note.path,
        "line": note.line,
        "added": note.added,
        "body": note.body,
        "created_at": note.created_at,
    })
}

/// The latest diff message of a thread with the review fingerprint the store
/// keys unsent notes to. `None` when the thread has no diff message yet.
fn latest_review_diff(
    store: &BatonStore,
    thread_id: &str,
) -> Result<Option<(crate::store::MessageRow, String)>, String> {
    let messages = store
        .list_messages(thread_id)
        .map_err(|error| error.to_string())?;
    let Some(diff) = messages
        .into_iter()
        .rev()
        .find(|message| message.role == "diff")
    else {
        return Ok(None);
    };
    let fingerprint = crate::tui::diff_render::fingerprint(&diff.text);
    Ok(Some((diff, fingerprint)))
}

fn escape_review_comment(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn review_notes_prompt(turn: i64, notes: &[crate::store::ReviewNoteRow]) -> String {
    let mut text = format!("Review the following line-anchored notes from turn {turn}:\n\n");
    for note in notes {
        text.push_str(&format!(
            "File: {}\nLine: {}\nChange: {}\nUser comment: \"{}\"\n\n",
            note.path,
            note.line,
            if note.added { "added" } else { "removed" },
            escape_review_comment(&note.body)
        ));
    }
    text.trim_end().to_string()
}

fn review_notes_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let latest = match latest_review_diff(store, &thread.id) {
        Ok(latest) => latest,
        Err(error) => return error_response(id, "internal", error),
    };
    let Some((diff, fingerprint)) = latest else {
        return response(
            id,
            json!({
                "thread_id": thread.id,
                "turn": null,
                "diff_fingerprint": null,
                "notes": [],
            }),
        );
    };
    let notes = match store.list_unsent_review_notes(&thread.id, diff.turn, &fingerprint) {
        Ok(notes) => notes,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "thread_id": thread.id,
            "turn": diff.turn,
            "diff_fingerprint": fingerprint,
            "notes": notes.iter().map(review_note_json).collect::<Vec<_>>(),
        }),
    )
}

fn review_note_add_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let Some(path) = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| {
            !path.is_empty() && path.chars().count() <= 1024 && !path.chars().any(char::is_control)
        })
    else {
        return error_response(
            id,
            "malformed_line",
            "review-note-add args.path must be a non-empty path",
        );
    };
    let Some(line) = args
        .get("line")
        .and_then(Value::as_u64)
        .filter(|line| *line >= 1 && *line <= 10_000_000)
    else {
        return error_response(
            id,
            "malformed_line",
            "review-note-add args.line must be a positive line number",
        );
    };
    let added = args.get("added").and_then(Value::as_bool).unwrap_or(false);
    let Some(body) = args
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|body| !body.is_empty() && body.chars().count() <= 1000)
    else {
        return error_response(
            id,
            "malformed_line",
            "review-note-add args.body must be 1 to 1000 characters",
        );
    };
    let latest = match latest_review_diff(store, &thread.id) {
        Ok(latest) => latest,
        Err(error) => return error_response(id, "internal", error),
    };
    let Some((diff, fingerprint)) = latest else {
        return error_response(id, "conflict", "there is no diff to review on this thread");
    };
    let in_diff = diff
        .text
        .lines()
        .any(|row| row == format!("+++ b/{path}") || row == format!("--- a/{path}"));
    if !in_diff {
        return error_response(
            id,
            "not_found",
            format!("{path} is not part of the latest diff"),
        );
    }
    let note = crate::store::NewReviewNote {
        path,
        line: line as usize,
        added,
        body,
        diff_fingerprint: &fingerprint,
    };
    let note_id = match store.add_review_note(&thread.id, diff.turn, &note) {
        Ok(note_id) => note_id,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::ReviewNoteAdd,
        &json!({
            "turn": diff.turn,
            "path": path,
            "line": line,
            "added": added,
            "chars": body.chars().count(),
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(
        id,
        json!({
            "thread_id": thread.id,
            "turn": diff.turn,
            "note": {
                "id": note_id,
                "path": path,
                "line": line,
                "added": added,
                "body": body,
            },
        }),
    )
}

fn review_note_delete_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let ids: Vec<i64> = args
        .get("ids")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    if ids.is_empty() || ids.len() > 100 {
        return error_response(
            id,
            "malformed_line",
            "review-note-delete args.ids must be 1 to 100 note ids",
        );
    }
    if let Err(error) = store.delete_review_notes(&thread.id, &ids) {
        return error_response(id, "internal", error.to_string());
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::ReviewNoteDelete,
        &json!({"ids": ids, "count": ids.len()}),
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(id, json!({"thread_id": thread.id, "deleted": ids.len()}))
}

fn review_notes_send_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let latest = match latest_review_diff(store, &thread.id) {
        Ok(latest) => latest,
        Err(error) => return error_response(id, "internal", error),
    };
    let Some((diff, fingerprint)) = latest else {
        return error_response(id, "conflict", "there is no diff to review on this thread");
    };
    let notes = match store.list_unsent_review_notes(&thread.id, diff.turn, &fingerprint) {
        Ok(notes) => notes,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    if notes.is_empty() {
        return error_response(id, "conflict", "no review notes to send");
    }
    let text = review_notes_prompt(diff.turn, &notes);
    let cwd = std::fs::canonicalize(&thread.cwd).unwrap_or_else(|_| thread.cwd.clone().into());
    let link = match engine.engine_for(&cwd) {
        Ok(link) => link,
        Err(error) => {
            return error_response(
                id,
                "wrong_project",
                format!("cannot use project {}: {error}", cwd.display()),
            )
        }
    };
    let steering = store.count_open_turns(Some(&thread.id)).unwrap_or(0) > 0;
    if steering {
        if !link.steer(&thread.id, &text) {
            return error_response(id, "internal", "the host engine is not running");
        }
    } else {
        let accepted = link.submit(&thread.id, &text, thread.permission_mode);
        let _ = store.clear_live_reply(&thread.id);
        if !accepted {
            return error_response(id, "conflict", "the engine refused the turn");
        }
    }
    let ids: Vec<i64> = notes.iter().map(|note| note.id).collect();
    if let Err(error) = store.mark_review_notes_sent(&thread.id, &ids) {
        return error_response(id, "internal", error.to_string());
    }
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &engine.environment(),
        Some(&thread.id),
        Some(&thread.id),
        crate::audit::AuditAction::ReviewNoteSend,
        &json!({
            "turn": diff.turn,
            "count": ids.len(),
            "steering": steering,
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(
        id,
        json!({
            "thread_id": thread.id,
            "turn": diff.turn,
            "count": ids.len(),
            "steering": steering,
            "text": text,
        }),
    )
}

fn checkpoints_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let checkpoints = match store.list_checkpoints(&thread.id) {
        Ok(checkpoints) => checkpoints,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "thread_id": thread.id,
            "checkpoints": checkpoints
                .iter()
                .map(|checkpoint| {
                    json!({
                        "turn": checkpoint.turn,
                        "git_ref": checkpoint.git_ref,
                        "created_at": checkpoint.created_at,
                    })
                })
                .collect::<Vec<_>>(),
        }),
    )
}

fn checkpoint_diff_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, args) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let turn = match args.get("turn").and_then(Value::as_i64) {
        Some(turn) if turn >= 1 => turn,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "checkpoint-diff args.turn must be a positive integer",
            )
        }
    };
    let checkpoint = match store.get_checkpoint(&thread.id, turn) {
        Ok(Some(checkpoint)) => checkpoint,
        Ok(None) => {
            return error_response(
                id,
                "not_found",
                format!("no checkpoint for turn {turn} on thread {}", thread.id),
            )
        }
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let cwd = std::path::PathBuf::from(&thread.cwd);
    let diff = match crate::checkpoints::diff_checkpoint_against_worktree(&cwd, &checkpoint.git_ref)
    {
        Ok(diff) => diff,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let limit = 256 * 1024;
    let truncated = diff.len() > limit;
    let mut end = diff.len().min(limit);
    while !diff.is_char_boundary(end) {
        end -= 1;
    }
    let mut text = diff[..end].to_string();
    if truncated {
        text.push_str("\n[truncated]");
    }
    response(
        id,
        json!({
            "thread_id": thread.id,
            "turn": turn,
            "git_ref": checkpoint.git_ref,
            "diff": text,
            "truncated": truncated,
        }),
    )
}

fn project_root(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> std::result::Result<
    (
        crate::store::ThreadRow,
        std::path::PathBuf,
        Map<String, Value>,
    ),
    Value,
> {
    let (thread, args) = queue_target(store, grant, id.clone(), value)?;
    let cwd = match std::fs::canonicalize(&thread.cwd) {
        Ok(cwd) if cwd.is_dir() => cwd,
        _ => {
            return Err(error_response(
                id,
                "not_found",
                format!("thread {} has no project directory", thread.id),
            ))
        }
    };
    Ok((thread, cwd, args))
}

/// Resolves a read-only project root from an explicit thread or a bare cwd.
fn project_root_or_cwd(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> std::result::Result<(std::path::PathBuf, Map<String, Value>), Value> {
    let args = match value.get("args") {
        Some(Value::Object(args)) => args.clone(),
        _ => {
            return Err(error_response(
                id,
                "malformed_line",
                "queue args must be an object",
            ))
        }
    };
    if args.contains_key("thread") {
        let (_thread, cwd, args) = project_root(store, grant, id, value)?;
        return Ok((cwd, args));
    }
    let raw = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty());
    let raw = match raw {
        Some(cwd) => std::path::PathBuf::from(cwd),
        None => match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(error) => return Err(error_response(id.clone(), "internal", error.to_string())),
        },
    };
    let cwd = match std::fs::canonicalize(&raw) {
        Ok(cwd) if cwd.is_dir() => cwd,
        _ => {
            return Err(error_response(
                id,
                "wrong_project",
                format!("{} is not a directory", raw.display()),
            ))
        }
    };
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return Err(error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        ));
    }
    Ok((cwd, args))
}

fn files_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (cwd, args) = match project_root_or_cwd(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let query = args.get("query").and_then(Value::as_str).unwrap_or("");
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 5000) as usize;
    let include_ignored = args
        .get("include_ignored")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let listing = match crate::files::list_files(
        &cwd,
        crate::files::FileOptions {
            query: Some(query),
            limit,
            include_ignored,
            recent: &[],
        },
    ) {
        Ok(listing) => listing,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "files": listing.files,
            "truncated": listing.truncated,
            "capped": listing.capped,
        }),
    )
}

fn grep_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (cwd, args) = match project_root_or_cwd(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let query = match args.get("query").and_then(Value::as_str) {
        Some(query) if !query.trim().is_empty() => query,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "grep args.query must be a non-empty string",
            )
        }
    };
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 500) as usize;
    let listing = match crate::grep::search(
        &cwd,
        crate::grep::ContentOptions {
            query,
            limit,
            case_sensitive: args
                .get("case_sensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            word: args.get("word").and_then(Value::as_bool).unwrap_or(false),
            regex: args.get("regex").and_then(Value::as_bool).unwrap_or(false),
        },
    ) {
        Ok(listing) => listing,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    response(
        id,
        json!({
            "matches": listing
                .matches
                .iter()
                .map(|found| {
                    json!({
                        "path": found.path,
                        "line": found.line,
                        "text": found.text,
                    })
                })
                .collect::<Vec<_>>(),
            "truncated": listing.truncated,
        }),
    )
}

const FILE_TEXT_PREVIEW_BYTES: usize = 256 * 1024;
const IMAGE_PREVIEW_BYTES: u64 = 512 * 1024;
const IMAGE_PREVIEW_PIXELS: u64 = 64 * 1024 * 1024;
const PDF_PREVIEW_BYTES: u64 = 512 * 1024;
const IMAGE_SNIFF_BYTES: u64 = 32;
const PDF_SNIFF_BYTES: u64 = 1024;
const PDF_MAGIC: &[u8] = b"%PDF-";

fn image_preview_mime(format: image::ImageFormat) -> Option<&'static str> {
    match format {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Gif => Some("image/gif"),
        image::ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

fn read_file_prefix(path: &std::path::Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut reader = std::fs::File::open(path)?.take(limit);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Applies one of the three operate-scope project file mutations: rewrite an
/// existing file at a known revision, create a new file, or delete an existing
/// file at a known revision. Paths stay inside the project, repository
/// metadata is refused, and every success appends one audit row without the
/// file contents.
fn file_mutation_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
    action: crate::audit::AuditAction,
) -> Value {
    let (cwd, args) = match project_root_or_cwd(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let path = match args.get("path").and_then(Value::as_str) {
        Some(path) if !path.is_empty() && path.len() <= 4096 && !path.contains('\0') => path,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "args.path must be a non-empty relative file path",
            )
        }
    };
    let result = match action {
        crate::audit::AuditAction::FileWrite => {
            let Some(text) = args.get("text").and_then(Value::as_str) else {
                return error_response(id, "malformed_line", "file-write args.text is required");
            };
            let Some(expected) = args.get("expected_sha256").and_then(Value::as_str) else {
                return error_response(
                    id,
                    "malformed_line",
                    "file-write args.expected_sha256 is required",
                );
            };
            crate::files::write_project_file(&cwd, path, text, expected)
        }
        crate::audit::AuditAction::FileCreate => {
            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
            crate::files::create_project_file(&cwd, path, text)
        }
        crate::audit::AuditAction::FileDelete => {
            let Some(expected) = args.get("expected_sha256").and_then(Value::as_str) else {
                return error_response(
                    id,
                    "malformed_line",
                    "file-delete args.expected_sha256 is required",
                );
            };
            crate::files::delete_project_file(&cwd, path, expected)
        }
        _ => unreachable!("file_mutation_request only handles file actions"),
    };
    let mutation = match result {
        Ok(mutation) => mutation,
        Err(error) => return error_response(id, error.code(), error.to_string()),
    };
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let thread_id = args.get("thread").and_then(Value::as_str);
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&mutation.path),
        thread_id,
        action,
        &json!({
            "path": mutation.path,
            "bytes": mutation.bytes,
            "sha256": mutation.sha256,
            "project": cwd.display().to_string(),
        }),
    ) {
        if let Err(error) = store.append_audit_event(&event) {
            return error_response(id, "internal", error.to_string());
        }
    }
    response(
        id,
        json!({
            "path": mutation.path,
            "sha256": mutation.sha256,
            "bytes": mutation.bytes,
        }),
    )
}

fn file_read_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (cwd, args) = match project_root_or_cwd(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let path = match args.get("path").and_then(Value::as_str) {
        Some(path) if !path.is_empty() && path.len() <= 4096 => path,
        _ => {
            return error_response(
                id,
                "malformed_line",
                "file-read args.path must be a non-empty string",
            )
        }
    };
    let target = match crate::files::resolve_project_file(&cwd, std::path::Path::new(path)) {
        Ok(target) => target,
        Err(error) => return error_response(id, "not_found", error.to_string()),
    };
    let metadata = match std::fs::metadata(&target) {
        Ok(metadata) => metadata,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let sha256 = crate::files::file_sha256(&target);
    let head = match read_file_prefix(&target, IMAGE_SNIFF_BYTES.max(PDF_SNIFF_BYTES)) {
        Ok(bytes) => bytes,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let detected_image = image::guess_format(&head).ok();
    if head
        .windows(PDF_MAGIC.len())
        .any(|window| window == PDF_MAGIC)
    {
        if metadata.len() > PDF_PREVIEW_BYTES {
            return response(
                id,
                json!({
                    "path": path,
                    "kind": "pdf",
                    "mime_type": "application/pdf",
                    "bytes": metadata.len(),
                    "sha256": sha256,
                    "truncated": true,
                }),
            );
        }
        let bytes = match read_file_prefix(&target, PDF_PREVIEW_BYTES + 1) {
            Ok(bytes) => bytes,
            Err(error) => return error_response(id, "internal", error.to_string()),
        };
        if bytes.len() as u64 > PDF_PREVIEW_BYTES {
            return response(
                id,
                json!({
                    "path": path,
                    "kind": "pdf",
                    "mime_type": "application/pdf",
                    "bytes": metadata.len(),
                    "sha256": sha256,
                    "truncated": true,
                }),
            );
        }
        use base64::Engine;
        let data_url = format!(
            "data:application/pdf;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        );
        return response(
            id,
            json!({
                "path": path,
                "kind": "pdf",
                "mime_type": "application/pdf",
                "bytes": bytes.len(),
                "data_url": data_url,
                "sha256": sha256,
                "truncated": false,
            }),
        );
    }
    if let Some(format) = detected_image {
        if let Some(mime) = image_preview_mime(format) {
            let file = match std::fs::File::open(&target) {
                Ok(file) => file,
                Err(error) => return error_response(id, "internal", error.to_string()),
            };
            let (width, height) =
                match image::ImageReader::with_format(std::io::BufReader::new(file), format)
                    .into_dimensions()
                {
                    Ok(size) => size,
                    Err(error) => {
                        return error_response(
                            id,
                            "malformed_line",
                            format!("this image could not be read: {error}"),
                        )
                    }
                };
            let pixels = u64::from(width).saturating_mul(u64::from(height));
            if metadata.len() > IMAGE_PREVIEW_BYTES || pixels > IMAGE_PREVIEW_PIXELS {
                return response(
                    id,
                    json!({
                        "path": path,
                        "kind": "image",
                        "mime_type": mime,
                        "width": width,
                        "height": height,
                        "bytes": metadata.len(),
                        "sha256": sha256,
                        "truncated": true,
                    }),
                );
            }
            let bytes = match std::fs::read(&target) {
                Ok(bytes) => bytes,
                Err(error) => return error_response(id, "internal", error.to_string()),
            };
            if bytes.len() as u64 > IMAGE_PREVIEW_BYTES {
                return response(
                    id,
                    json!({
                        "path": path,
                        "kind": "image",
                        "mime_type": mime,
                        "width": width,
                        "height": height,
                        "bytes": bytes.len(),
                        "sha256": sha256,
                        "truncated": true,
                    }),
                );
            }
            use base64::Engine;
            let data_url = format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            );
            return response(
                id,
                json!({
                    "path": path,
                    "kind": "image",
                    "mime_type": mime,
                    "width": width,
                    "height": height,
                    "bytes": bytes.len(),
                    "data_url": data_url,
                    "sha256": sha256,
                    "truncated": false,
                }),
            );
        }
    }
    let bytes = match read_file_prefix(&target, (FILE_TEXT_PREVIEW_BYTES + 1) as u64) {
        Ok(bytes) => bytes,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let truncated = bytes.len() > FILE_TEXT_PREVIEW_BYTES;
    let slice = &bytes[..bytes.len().min(FILE_TEXT_PREVIEW_BYTES)];
    if slice.contains(&0) {
        if detected_image.is_some() {
            return error_response(
                id,
                "malformed_line",
                "this image format cannot be previewed; use PNG, JPEG, GIF, or WebP",
            );
        }
        return error_response(id, "malformed_line", "binary files cannot be previewed");
    }
    let valid_utf8 = std::str::from_utf8(slice).is_ok();
    let text = String::from_utf8_lossy(slice).to_string();
    let editable = !truncated && valid_utf8 && sha256.is_some();
    response(
        id,
        json!({
            "path": path,
            "kind": "text",
            "text": text,
            "truncated": truncated,
            "bytes": metadata.len(),
            "sha256": sha256,
            "editable": editable,
        }),
    )
}

fn usage_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (thread, _) = match queue_target(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let rows = match store.list_usage(Some(&thread.id)) {
        Ok(rows) => rows,
        Err(error) => return error_response(id, "internal", error.to_string()),
    };
    let mut input_tokens = 0i64;
    let mut output_tokens = 0i64;
    let mut cache_read_tokens = 0i64;
    let mut cache_creation_tokens = 0i64;
    let mut cost_usd = 0f64;
    for row in &rows {
        input_tokens += row.usage.input_tokens;
        output_tokens += row.usage.output_tokens;
        cache_read_tokens += row.usage.cache_read_tokens;
        cache_creation_tokens += row.usage.cache_creation_tokens;
        cost_usd += row.usage.cost_usd.unwrap_or(0.0);
    }
    response(
        id,
        json!({
            "thread_id": thread.id,
            "totals": {
                "input_tokens": input_tokens,
                "output_tokens": output_tokens,
                "cache_read_tokens": cache_read_tokens,
                "cache_creation_tokens": cache_creation_tokens,
                "cost_usd": cost_usd,
            },
            "rows": rows
                .iter()
                .map(|row| {
                    json!({
                        "turn": row.turn,
                        "provider": row.provider.as_str(),
                        "model": row.model,
                        "input_tokens": row.usage.input_tokens,
                        "output_tokens": row.usage.output_tokens,
                        "cache_read_tokens": row.usage.cache_read_tokens,
                        "cache_creation_tokens": row.usage.cache_creation_tokens,
                        "cost_usd": row.usage.cost_usd,
                        "created_at": row.created_at,
                    })
                })
                .collect::<Vec<_>>(),
        }),
    )
}

fn worktrees_request(
    store: &BatonStore,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (cwd, _args) = match project_root_or_cwd(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&cwd)
        .args(["worktree", "list", "--porcelain"])
        .output();
    let output = match output {
        Ok(output) if output.status.success() => output,
        _ => return response(id, json!({ "worktrees": [] })),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut worktrees = Vec::new();
    let mut current = serde_json::Map::new();
    for line in text.lines() {
        if line.is_empty() {
            if !current.is_empty() {
                worktrees.push(Value::Object(std::mem::take(&mut current)));
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            current.insert("path".into(), json!(path));
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            current.insert("head".into(), json!(head));
        } else if let Some(branch) = line.strip_prefix("branch ") {
            current.insert(
                "branch".into(),
                json!(branch.strip_prefix("refs/heads/").unwrap_or(branch)),
            );
        } else if line == "bare" {
            current.insert("bare".into(), json!(true));
        } else if line == "detached" {
            current.insert("detached".into(), json!(true));
        }
    }
    if !current.is_empty() {
        worktrees.push(Value::Object(current));
    }
    response(id, json!({ "worktrees": worktrees }))
}

fn worktree_create_request(
    store: &BatonStore,
    home: &std::path::Path,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let (cwd, args) = match project_root_or_cwd(store, grant, id.clone(), value) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let branch = args
        .get("branch")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if branch.is_empty() {
        return error_response(id, "invalid_branch", "Enter a branch name");
    }
    let root = match crate::worktree::project_identity_root(&cwd) {
        Some(root) => root,
        None => {
            return error_response(id, "invalid_project", "This folder is not a git repository")
        }
    };
    let created = match crate::worktree::create_named(home, &root, branch) {
        Ok(created) => created,
        Err(error) => {
            let message = error.to_string();
            let message = message
                .trim()
                .strip_prefix("fatal: ")
                .unwrap_or(message.trim());
            return error_response(id, "worktree_create_failed", message.to_string());
        }
    };
    let cwd_text = cwd.to_string_lossy().to_string();
    let path_text = created.path.to_string_lossy().to_string();
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = crate::audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(cwd_text.as_str()),
        None,
        crate::audit::AuditAction::WorktreeCreate,
        &json!({
            "project": cwd_text,
            "path": path_text,
            "branch": created.branch,
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    response(
        id,
        json!({
            "path": path_text,
            "branch": created.branch,
        }),
    )
}

fn answer_request(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    id: Value,
    value: &Value,
) -> Value {
    let Some(engine) = engine else {
        return error_response(
            id,
            "not_implemented",
            "this host has no engine; start baton serve without --stdio",
        );
    };
    if !engine.has_allowed_engine(&grant.project_allowlist) {
        return error_response(
            id,
            "not_permitted",
            "the grant does not allow any served project",
        );
    }
    let args = match value.get("args") {
        Some(Value::Object(args)) => args,
        _ => return error_response(id, "malformed_line", "answer args must be an object"),
    };
    let request_id = match args.get("request") {
        Some(Value::String(request))
            if !request.is_empty()
                && request.chars().count() <= 256
                && !request.chars().any(char::is_control) =>
        {
            request.as_str()
        }
        _ => {
            return error_response(
                id,
                "malformed_line",
                "answer args.request must be a non-empty string of at most 256 characters",
            )
        }
    };
    let answers = match parse_question_answers(args) {
        Ok(answers) => answers,
        Err(error) => return error_response(id, "malformed_line", error),
    };
    let key = match request_key(args, &id) {
        Ok(key) => key,
        Err(error) => return error,
    };
    match store.replay_idempotent_request(key, ANSWER_OPERATION) {
        Ok(Some(stored)) => return replay_response(id, &stored),
        Ok(None) => {}
        Err(error) => return error_response(id, "idempotency_conflict", error.to_string()),
    }
    let (engine, taken) = match engine.take_question(&grant.project_allowlist, request_id, &answers)
    {
        Ok(taken) => taken,
        Err(QuestionTakeError::NotFound) => {
            return match store.replay_idempotent_request(key, ANSWER_OPERATION) {
                Ok(Some(stored)) => replay_response(id, &stored),
                Ok(None) => error_response(
                    id,
                    "not_found",
                    format!("no pending question matches {request_id}"),
                ),
                Err(error) => error_response(id, "idempotency_conflict", error.to_string()),
            }
        }
        Err(QuestionTakeError::Invalid(error)) => {
            return error_response(id, "malformed_line", error)
        }
    };
    let body = json!({
        "request_id": taken.pending.id,
        "thread_id": taken.pending.thread_id,
        "prompts": taken.pending.questions.len(),
        "answered": true,
    });
    match store.claim_idempotent_request(
        key,
        ANSWER_OPERATION,
        &taken.pending.thread_id,
        &body.to_string(),
    ) {
        Ok(Some(stored)) => {
            engine.put_back_question(taken);
            return replay_response(id, &stored);
        }
        Ok(None) => {}
        Err(error) => {
            engine.put_back_question(taken);
            return error_response(id, "idempotency_conflict", error.to_string());
        }
    }
    let audit = match crate::audit::grant_event(
        &grant.grant_id,
        &engine.environment(),
        Some(&taken.pending.id),
        Some(&taken.pending.thread_id),
        crate::audit::AuditAction::QuestionAnswer,
        &crate::audit::question_answer_payload(
            &taken.pending.id,
            &taken.pending.questions,
            &taken.answers,
        ),
    ) {
        Ok(audit) => audit,
        Err(error) => {
            engine.put_back_question(taken);
            let _ = store.forget_idempotent_request(key, ANSWER_OPERATION);
            return error_response(id, "internal", error.to_string());
        }
    };
    let text = crate::question_reply::answer_transcript(&taken.pending.questions, &taken.answers);
    if let Err(error) =
        store.add_question_answer_with_audit(&taken.pending.thread_id, &text, &audit)
    {
        engine.put_back_question(taken);
        let _ = store.forget_idempotent_request(key, ANSWER_OPERATION);
        return error_response(id, "internal", error.to_string());
    }
    let _ = taken.pending.respond.send(taken.answers);
    response(id, body)
}

#[cfg(unix)]
fn same_user(peer_uid: u32, host_uid: u32) -> bool {
    peer_uid == host_uid
}

#[cfg(target_os = "linux")]
fn socket_peer_uid(stream: &UnixStream) -> std::io::Result<u32> {
    use std::os::unix::io::AsRawFd;
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut credentials as *mut libc::ucred as *mut libc::c_void,
            &mut length,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(credentials.uid)
}

#[cfg(target_os = "macos")]
fn socket_peer_uid(stream: &UnixStream) -> std::io::Result<u32> {
    use std::os::unix::io::AsRawFd;
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(uid)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn socket_peer_uid(_stream: &UnixStream) -> std::io::Result<u32> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "peer credentials are unavailable on this platform",
    ))
}

pub(crate) fn response(id: Value, result: Value) -> Value {
    json!({
        "v": PROTOCOL_VERSION,
        "kind": "response",
        "id": id,
        "ok": true,
        "result": result,
    })
}

pub(crate) fn error_response(id: Value, code: &str, message: impl Into<String>) -> Value {
    json!({
        "v": PROTOCOL_VERSION,
        "kind": "response",
        "id": id,
        "ok": false,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

fn claim_json(claim: &HostClaimRow) -> Value {
    json!({
        "host_id": claim.host_id,
        "kind": claim.kind,
        "installation_id": claim.installation_id,
        "pid": claim.pid,
        "process_start": claim.process_start,
        "claimed_at": claim.claimed_at,
        "heartbeat_at": claim.heartbeat_at,
    })
}

fn grant_status_fields(grant: &crate::store::GrantSummary) -> Value {
    json!({
        "permission_ceiling": grant.permission_ceiling,
        "scopes": grant.scopes,
    })
}

fn with_grant_status(payload: &mut Value, grant: Option<&crate::store::GrantSummary>) {
    let Some(grant) = grant else { return };
    let fields = grant_status_fields(grant);
    if let (Some(target), Some(source)) = (payload.as_object_mut(), fields.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// Sums the usage rows the caller can see so the browser status bar can show
/// the usage-tracking prompt before the first turn and the running total after.
fn status_usage(store: &BatonStore, threads: Option<&[crate::store::ThreadRow]>) -> Result<Value> {
    let allowed: Option<std::collections::HashSet<&str>> =
        threads.map(|threads| threads.iter().map(|thread| thread.id.as_str()).collect());
    let mut turns = 0i64;
    let mut input_tokens = 0i64;
    let mut output_tokens = 0i64;
    let mut cost_usd = 0f64;
    for row in store.list_usage(None)? {
        if allowed
            .as_ref()
            .is_some_and(|ids| !ids.contains(row.thread_id.as_str()))
        {
            continue;
        }
        turns += 1;
        input_tokens += row.usage.input_tokens;
        output_tokens += row.usage.output_tokens;
        cost_usd += row.usage.cost_usd.unwrap_or(0.0);
    }
    Ok(json!({
        "turns": turns,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "cost_usd": cost_usd,
    }))
}

fn status(
    store: &BatonStore,
    args: Option<&Value>,
    grant: Option<&crate::store::GrantSummary>,
) -> Result<Value> {
    let thread = match args {
        None | Some(Value::Null) => None,
        Some(Value::Object(args)) => match args.get("thread") {
            None | Some(Value::Null) => None,
            Some(Value::String(thread)) => Some(thread.as_str()),
            Some(_) => anyhow::bail!("status args.thread must be a string or null"),
        },
        Some(_) => anyhow::bail!("status args must be an object"),
    };
    match thread {
        Some(thread) => {
            let Some(row) = store.get_thread(thread)? else {
                return Ok(error_response(
                    Value::Null,
                    "not_found",
                    format!("no thread matches {thread}"),
                ));
            };
            if let Some(grant) = grant {
                if !crate::grants::allows_project(
                    &grant.project_allowlist,
                    std::path::Path::new(&row.cwd),
                ) {
                    return Ok(error_response(
                        Value::Null,
                        "not_permitted",
                        format!("thread {thread} is outside the grant's project allowlist"),
                    ));
                }
            }
            let mut payload = json!({
                "scope": "thread",
                "threads": 1,
                "running_turns": store.count_open_turns(Some(thread))?,
            });
            with_grant_status(&mut payload, grant);
            Ok(response(Value::Null, payload))
        }
        None => {
            let scoped = grant.is_some_and(|grant| !grant.project_allowlist.is_empty());
            if !scoped {
                let mut payload = json!({
                    "scope": "host",
                    "threads": store.list_threads(None)?.len(),
                    "running_turns": store.count_open_turns(None)?,
                    "usage": status_usage(store, None)?,
                });
                with_grant_status(&mut payload, grant);
                return Ok(response(Value::Null, payload));
            }
            let grant = grant.expect("a scoped status carries its grant");
            let rows: Vec<_> = store
                .list_threads(None)?
                .into_iter()
                .filter(|row| {
                    crate::grants::allows_project(
                        &grant.project_allowlist,
                        std::path::Path::new(&row.cwd),
                    )
                })
                .collect();
            let mut running_turns = 0;
            for row in &rows {
                running_turns += store.count_open_turns(Some(&row.id))?;
            }
            let mut payload = json!({
                "scope": "host",
                "threads": rows.len(),
                "running_turns": running_turns,
                "usage": status_usage(store, Some(&rows))?,
            });
            with_grant_status(&mut payload, Some(grant));
            Ok(response(Value::Null, payload))
        }
    }
}

fn message_json(message: &crate::store::MessageRow) -> Value {
    json!({
        "id": message.id,
        "turn": message.turn,
        "role": message.role,
        "provider": message.provider,
        "model": message.model,
        "text": message.text,
        "created_at": message.created_at,
    })
}

fn messages(
    store: &BatonStore,
    args: Option<&Value>,
    grant: Option<&crate::store::GrantSummary>,
    engine: Option<&EnginePool>,
) -> Result<Value> {
    let args = match args {
        None | Some(Value::Null) => anyhow::bail!("messages args must name a thread"),
        Some(Value::Object(args)) => args,
        Some(_) => anyhow::bail!("messages args must be an object"),
    };
    let thread = match args.get("thread") {
        Some(Value::String(thread)) if !thread.is_empty() => thread.as_str(),
        _ => anyhow::bail!("messages args.thread must be a non-empty string"),
    };
    let after = match args.get("after") {
        None | Some(Value::Null) => 0,
        Some(value) => value
            .as_i64()
            .filter(|after| *after >= 0)
            .ok_or_else(|| anyhow::anyhow!("messages args.after must be a non-negative integer"))?,
    };
    let limit = match args.get("limit") {
        None | Some(Value::Null) => 50,
        Some(value) => value
            .as_u64()
            .map(|limit| (limit as usize).clamp(1, 200))
            .ok_or_else(|| anyhow::anyhow!("messages args.limit must be an integer"))?,
    };
    let Some(row) = store.get_thread(thread)? else {
        return Ok(error_response(
            Value::Null,
            "not_found",
            format!("no thread matches {thread}"),
        ));
    };
    if let Some(grant) = grant {
        if !crate::grants::allows_project(&grant.project_allowlist, std::path::Path::new(&row.cwd))
        {
            return Ok(error_response(
                Value::Null,
                "not_permitted",
                format!("thread {thread} is outside the grant's project allowlist"),
            ));
        }
    }
    let rows = store.list_messages_after(thread, after, limit)?;
    let cursor = rows.last().map(|message| message.id).unwrap_or(after);
    let turn_started_at = store.open_turn_started_at(thread)?;
    let rejection = engine
        .and_then(|pool| pool.last_turn_rejection(grant, thread))
        .map(|rejection| {
            json!({
                "seq": rejection.seq,
                "reason": rejection.reason,
                "retry": rejection.retry,
            })
        });
    let (live_text, live_reasoning) = engine
        .and_then(|pool| pool.live_snapshot(grant, thread))
        .unwrap_or((None, None));
    let live = (live_text.is_some() || live_reasoning.is_some()).then(|| {
        let model = rows
            .last()
            .and_then(|message| message.model.clone())
            .or_else(|| row.current_model.clone());
        json!({
            "thread_id": thread,
            "turn": rows.last().map(|message| message.turn).unwrap_or(0),
            "provider": row.provider_key.as_str(),
            "model": model,
            "text": live_text.unwrap_or_default(),
            "reasoning": live_reasoning,
            "streaming": true,
        })
    });
    Ok(response(
        Value::Null,
        json!({
            "thread_id": thread,
            "cursor": cursor,
            "running_turns": store.count_open_turns(Some(thread))?,
            "turn_started_at": turn_started_at,
            "rejection": rejection,
            "messages": rows.iter().map(message_json).collect::<Vec<_>>(),
            "live": live,
        }),
    ))
}

fn threads(
    store: &BatonStore,
    home: &Path,
    grant: &crate::store::GrantSummary,
    args: Option<&Value>,
    engine: Option<&EnginePool>,
) -> Result<Value> {
    let include_archived = args
        .and_then(|args| args.get("include_archived"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let rows = if include_archived {
        store.list_threads_all(None)?
    } else {
        store.list_threads(None)?
    };
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            crate::grants::allows_project(&grant.project_allowlist, std::path::Path::new(&row.cwd))
        })
        .collect();
    let approvals = engine
        .map(|pool| pool.list_approvals(&grant.project_allowlist, None))
        .unwrap_or_default();
    let questions = engine
        .map(|pool| pool.list_questions(&grant.project_allowlist, None))
        .unwrap_or_default();
    let count_by_thread = |rows: &[Value]| {
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for row in rows {
            if let Some(thread_id) = row.get("thread_id").and_then(Value::as_str) {
                *counts.entry(thread_id.to_string()).or_insert(0) += 1;
            }
        }
        counts
    };
    let approvals_by_thread = count_by_thread(&approvals);
    let questions_by_thread = count_by_thread(&questions);
    let mut listed = Vec::with_capacity(rows.len());
    // Resolve each built-in (provider, effective profile, project cwd) once per
    // request: inherited threads share the config and native profile reads
    // instead of doing full filesystem work for every row on a hot listing RPC.
    // The cwd is part of the key because a project `.codex/config.toml` can
    // supply the base Codex model for its own threads. A configured agent
    // resolves its model from one agent-map read per request, matching
    // `provider_runtime::effective_thread_model`.
    let configured_agents = crate::config::configured_agents(home).ok();
    let mut model_cache: std::collections::HashMap<
        (crate::types::ProviderId, Option<String>, String),
        Option<String>,
    > = std::collections::HashMap::new();
    for row in rows {
        let model = match row.current_model.clone() {
            Some(model) => Some(model),
            None if row.provider_key.builtin().is_some() => {
                let provider = row.current_provider;
                let pin = store
                    .thread_effective_profile(&row.id, provider)
                    .ok()
                    .flatten();
                let key = (provider, pin, row.cwd.clone());
                model_cache
                    .entry(key.clone())
                    .or_insert_with(|| {
                        Some(
                            crate::config::resolve_provider_config_pinned(
                                provider,
                                home,
                                Path::new(&key.2),
                                None,
                                None,
                                None,
                                key.1.as_deref(),
                            )
                            .model,
                        )
                    })
                    .clone()
            }
            None => Some(
                configured_agents
                    .as_ref()
                    .and_then(|agents| {
                        agents
                            .get(&row.provider_key)
                            .and_then(|agent| agent.model.clone())
                    })
                    .unwrap_or_else(|| "default".to_string()),
            ),
        };
        let project_root = row.project_root.clone().unwrap_or_else(|| {
            crate::worktree::project_identity_root(std::path::Path::new(&row.cwd))
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_else(|| row.cwd.clone())
        });
        listed.push(json!({
            "id": row.id,
            "title": row.title,
            "cwd": row.cwd,
            "project_root": project_root,
            "provider": row.provider_key.as_str(),
            "model": model,
            "effort": row.reasoning_effort,
            "permission_mode": row.permission_mode.as_str(),
            "goal": row.goal,
            "goal_paused": row.goal_paused,
            "goal_status": row.goal_status.as_str(),
            "goal_started_at": row.goal_started_at,
            "goal_paused_at": row.goal_paused_at,
            "goal_checks": row.goal_checks,
            "goal_last_check": row.goal_last_check,
            "running_turns": store.count_open_turns(Some(&row.id))?,
            "archived": row.archived_at.is_some(),
            "updated_at": row.updated_at,
            "pending_approvals": approvals_by_thread.get(&row.id).copied().unwrap_or(0),
            "pending_questions": questions_by_thread.get(&row.id).copied().unwrap_or(0),
        }));
    }
    Ok(response(Value::Null, json!({ "threads": listed })))
}

/// Dispatches one authenticated remote RPC through the same command handler
/// as the local socket. The LAN bridge blocks local-only commands before
/// reaching this wrapper, so no remote caller can bootstrap or toggle itself.
pub(crate) fn remote_dispatch_rpc(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    line: &str,
    engine: Option<&EnginePool>,
    pty: &crate::pty_host::PtyRegistry,
) -> Value {
    let store = store.lock().unwrap();
    handle_socket_line_full(&store, home, line, engine, pty, None)
}

fn parse_event_cursor(after: Option<&str>) -> Result<(i64, Option<String>), Value> {
    let Some(after) = after else {
        return Ok((0, None));
    };
    let Some((id, digest)) = after.split_once(':') else {
        return Err(json!({
            "ok": false,
            "error": {"code": "bad_cursor", "message": "The event cursor is not valid."}
        }));
    };
    let Ok(id) = id.parse::<i64>() else {
        return Err(json!({
            "ok": false,
            "error": {"code": "bad_cursor", "message": "The event cursor is not valid."}
        }));
    };
    if id < 0 || digest.is_empty() {
        return Err(json!({
            "ok": false,
            "error": {"code": "bad_cursor", "message": "The event cursor is not valid."}
        }));
    }
    Ok((id, Some(after.to_string())))
}

fn event_digest(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let digest = sha2::Sha256::digest(&bytes);
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn remote_event_snapshot(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    thread: Option<&str>,
    after_id: i64,
) -> Result<Value, Value> {
    let (max_id, state) = store.remote_event_state(thread).map_err(
        |error| json!({"ok": false, "error": {"code": "internal", "message": error.to_string()}}),
    )?;
    match thread {
        Some(thread_id) => {
            let Some(row) = store.get_thread(thread_id).map_err(|error| {
                json!({"ok": false, "error": {"code": "internal", "message": error.to_string()}})
            })? else {
                return Err(json!({
                    "ok": false,
                    "error": {"code": "not_found", "message": format!("no thread matches {thread_id}")}
                }));
            };
            if !crate::grants::allows_project(
                &grant.project_allowlist,
                std::path::Path::new(&row.cwd),
            ) {
                return Err(json!({
                    "ok": false,
                    "error": {"code": "not_permitted", "message": "This device cannot read that thread."}
                }));
            }
            let rows = if after_id > 0 {
                store
                    .list_messages_after(thread_id, after_id, 200)
                    .map_err(|error| {
                        json!({"ok": false, "error": {"code": "internal", "message": error.to_string()}})
                    })?
            } else {
                Vec::new()
            };
            let running = store
                .count_open_turns(Some(thread_id))
                .map_err(|error| {
                    json!({"ok": false, "error": {"code": "internal", "message": error.to_string()}})
                })?
                > 0;
            let turn_started_at = store.open_turn_started_at(thread_id).unwrap_or(None);
            let approvals = engine
                .map(|pool| pool.list_approvals(&grant.project_allowlist, Some(thread_id)))
                .unwrap_or_default();
            let questions = engine
                .map(|pool| pool.list_questions(&grant.project_allowlist, Some(thread_id)))
                .unwrap_or_default();
            let (live_text, live_reasoning) = engine
                .and_then(|pool| pool.live_snapshot(Some(grant), thread_id))
                .unwrap_or((None, None));
            let live = (live_text.is_some() || live_reasoning.is_some()).then(|| {
                json!({
                    "thread_id": thread_id,
                    "turn": rows.last().map(|message| message.turn).unwrap_or(0),
                    "provider": row.provider_key.as_str(),
                    "model": rows.last().and_then(|message| message.model.clone()).or_else(|| row.current_model.clone()),
                    "text": live_text.unwrap_or_default(),
                    "reasoning": live_reasoning,
                    "streaming": true,
                })
            });
            let digest = event_digest(&json!({
                "state": state,
                "running": running,
                "turn_started_at": turn_started_at,
                "approvals": approvals,
                "questions": questions,
                "live": live,
            }));
            Ok(json!({
                "ok": true,
                "changed": true,
                "cursor": format!("{max_id}:{digest}"),
                "thread_id": thread_id,
                "running_turns": if running { 1 } else { 0 },
                "turn_started_at": turn_started_at,
                "approvals": approvals,
                "questions": questions,
                "live": live,
                "messages": rows.iter().map(message_json).collect::<Vec<_>>(),
            }))
        }
        None => {
            let approvals = engine
                .map(|pool| pool.list_approvals(&grant.project_allowlist, None))
                .unwrap_or_default();
            let questions = engine
                .map(|pool| pool.list_questions(&grant.project_allowlist, None))
                .unwrap_or_default();
            let digest = event_digest(&json!({
                "state": state,
                "approvals": approvals.len(),
                "questions": questions.len(),
            }));
            Ok(json!({
                "ok": true,
                "changed": true,
                "cursor": format!("{max_id}:{digest}"),
                "threads_changed": true,
            }))
        }
    }
}

/// Bounded long-poll for the mobile app. A cursor encodes the thread's latest
/// message id and a digest of running state, live text, approvals, and
/// questions. Passing the same cursor waits until something changes or the
/// caller's timeout expires.
pub(crate) fn remote_events_poll(
    store: &Arc<Mutex<BatonStore>>,
    engine: Option<&EnginePool>,
    grant: &crate::store::GrantSummary,
    thread: Option<&str>,
    after: Option<&str>,
    timeout: std::time::Duration,
) -> Value {
    let (after_id, after_cursor) = match parse_event_cursor(after) {
        Ok(parsed) => parsed,
        Err(value) => return value,
    };
    let started = std::time::Instant::now();
    loop {
        let value = {
            let store = store.lock().unwrap();
            match remote_event_snapshot(&store, engine, grant, thread, after_id) {
                Ok(value) => value,
                Err(value) => return value,
            }
        };
        let unchanged = after_cursor
            .as_deref()
            .is_some_and(|cursor| value["cursor"].as_str() == Some(cursor));
        if !unchanged || started.elapsed() >= timeout {
            let mut value = value;
            value["changed"] = json!(!unchanged);
            return value;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Handles one protocol line. `None` means the line produced no response.
pub fn handle_line(store: &BatonStore, line: &str) -> Option<Value> {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            return Some(error_response(
                Value::Null,
                "malformed_line",
                format!("invalid JSON: {error}"),
            ))
        }
    };
    let version = value.get("v").and_then(Value::as_u64);
    if version != Some(PROTOCOL_VERSION) {
        return Some(error_response(
            Value::Null,
            "bad_version",
            format!("expected protocol version {PROTOCOL_VERSION}"),
        ));
    }
    let object = match value.as_object() {
        Some(object) => object,
        None => {
            return Some(error_response(
                Value::Null,
                "malformed_line",
                "request must be a JSON object",
            ))
        }
    };
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    if object.get("kind").and_then(Value::as_str) != Some("request") {
        return Some(error_response(
            id,
            "not_implemented",
            "only request messages are supported",
        ));
    }
    let Some(command) = object.get("command").and_then(Value::as_str) else {
        return Some(error_response(
            id,
            "malformed_line",
            "request.command is required",
        ));
    };
    let result = match command {
        "ping" => Some(response(id.clone(), ping_result())),
        "claim-info" => match store.get_host_claim() {
            Ok(claim) => Some(response(
                id.clone(),
                claim.map(|claim| claim_json(&claim)).unwrap_or(Value::Null),
            )),
            Err(error) => Some(error_response(id.clone(), "internal", error.to_string())),
        },
        "status" => match status(store, object.get("args"), None) {
            Ok(mut value) => {
                value["id"] = id.clone();
                Some(value)
            }
            Err(error) => Some(error_response(id.clone(), "internal", error.to_string())),
        },
        "messages" => match messages(store, object.get("args"), None, None) {
            Ok(mut value) => {
                value["id"] = id.clone();
                Some(value)
            }
            Err(error) => Some(error_response(id.clone(), "internal", error.to_string())),
        },
        _ => Some(error_response(
            id.clone(),
            "not_implemented",
            format!("command {command} is not implemented"),
        )),
    };
    result
}

pub async fn stdio_loop(store: &BatonStore) -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        let next = async { lines.next_line().await };
        #[cfg(unix)]
        let line = tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = sigterm.recv() => break,
            line = next => line,
        };
        #[cfg(not(unix))]
        let line = tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            line = next => line,
        };
        let line = match line {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                eprintln!("baton: protocol read failed: {error}");
                break;
            }
        };
        if let Some(value) = handle_line(store, &line) {
            let bytes = format!("{}\n", serde_json::to_string(&value)?);
            if stdout.write_all(bytes.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    }
    Ok(())
}

/// Runs the due-work tick for the host. Schedule rows claim their next run,
/// and pending limit resumes claim their failed turn before either submits.
/// A shutdown signal stops new ticks; the caller awaits this task so an
/// in-flight tick finishes before engines stop.
pub async fn schedule_loop(
    store: Arc<Mutex<BatonStore>>,
    home: PathBuf,
    pool: EnginePool,
    policy: Option<crate::policy::LoadedPolicy>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    // Serve runs on a current-thread runtime shared with socket clients. A
    // scheduler tick that waits on the store lock on that runtime would freeze
    // ping replies and every other socket request until a slow git or task
    // command finishes.
    let reclaim_store = store.clone();
    match tokio::task::spawn_blocking(move || {
        reclaim_store
            .lock()
            .unwrap()
            .reclaim_orphaned_schedule_claims()
    })
    .await
    {
        Ok(Ok(0)) => {}
        Ok(Ok(count)) => eprintln!("baton: reclaimed {count} orphaned schedule claim(s)"),
        Ok(Err(error)) => eprintln!("baton: schedule reclaim failed: {error}"),
        Err(error) => eprintln!("baton: schedule reclaim task failed: {error}"),
    }
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = interval.tick() => {}
        }
        let store = store.clone();
        let home = home.clone();
        let pool = pool.clone();
        let policy = policy.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            if let Err(error) =
                fire_due_schedules_with_policy(&store, &home, &pool, policy.as_ref())
            {
                eprintln!("baton: scheduler: {error}");
            }
            if let Err(error) = fire_due_resumes(&store, &home, &pool) {
                eprintln!("baton: resume scheduler: {error}");
            }
        })
        .await
        {
            eprintln!("baton: scheduler task failed: {error}");
        }
    }
}

/// Background step retention for the host: checks on startup and then every
/// 30 seconds whether `retention::run_due` is due. Keeping this loop separate
/// from `schedule_loop` means a long pruning pass cannot delay schedules.
pub async fn retention_loop(
    store: Arc<Mutex<BatonStore>>,
    home: PathBuf,
    policy: Option<crate::policy::LoadedPolicy>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = interval.tick() => {}
        }
        let store = store.clone();
        let home = home.clone();
        let policy = policy.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            match crate::retention::run_due(&store, &home, policy.as_ref(), chrono::Utc::now()) {
                Ok(Some(pass)) if pass.deleted > 0 => {
                    eprintln!(
                        "baton: retention deleted {} old tool call(s) and reasoning row(s)",
                        pass.deleted
                    );
                }
                Ok(_) => {}
                Err(error) => eprintln!("baton: retention: {error}"),
            }
        })
        .await
        {
            eprintln!("baton: retention task failed: {error}");
        }
    }
}

pub fn fire_due_resumes(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    pool: &EnginePool,
) -> anyhow::Result<()> {
    fire_due_resumes_at(store, home, pool, chrono::Utc::now())
}

fn fire_due_resumes_at(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    pool: &EnginePool,
    now: chrono::DateTime<chrono::Utc>,
) -> anyhow::Result<()> {
    let installation = crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into());
    let due = store.lock().unwrap().due_pending_resumes(now.timestamp())?;
    for row in due {
        let short = &row.thread_id[..8.min(row.thread_id.len())];
        let thread = store.lock().unwrap().get_thread(&row.thread_id)?;
        let Some(thread) = thread else {
            let _ = store.lock().unwrap().remove_pending_resume(&row.thread_id);
            continue;
        };
        if thread.archived_at.is_some() || thread.provider_key != row.provider {
            let _ = store.lock().unwrap().remove_pending_resume(&row.thread_id);
            continue;
        }
        {
            let guard = store.lock().unwrap();
            if guard
                .thread_open_work(&row.thread_id)
                .ok()
                .flatten()
                .is_some()
            {
                continue;
            }
            if !guard
                .list_queued_messages(&row.thread_id)
                .unwrap_or_default()
                .is_empty()
            {
                continue;
            }
        }
        let payload = serde_json::json!({
            "thread_id": row.thread_id,
            "turn": row.turn,
            "due_at": row.due_at,
            "reset_stamp": row.reset_stamp,
        });
        let audit = match crate::audit::event(
            crate::audit::SCHEDULER_ACTOR,
            &installation,
            Some(&row.thread_id),
            Some(&row.thread_id),
            crate::audit::AuditAction::LimitResume,
            &payload,
        ) {
            Ok(audit) => audit,
            Err(error) => {
                eprintln!("baton: limit resume {short} audit failed: {error}; retry skipped");
                continue;
            }
        };
        if let Err(error) = store.lock().unwrap().append_audit_event(&audit) {
            eprintln!("baton: limit resume {short} audit failed: {error}; retry skipped");
            continue;
        }
        if !store
            .lock()
            .unwrap()
            .claim_auto_continuation(&row.thread_id, row.turn)
            .unwrap_or(false)
        {
            let _ = store.lock().unwrap().remove_pending_resume(&row.thread_id);
            continue;
        }
        let link = match pool.engine_for(Path::new(&thread.cwd)) {
            Ok(link) => link,
            Err(error) => {
                eprintln!("baton: limit resume {short} could not start an engine: {error}");
                let _ = store.lock().unwrap().remove_pending_resume(&row.thread_id);
                continue;
            }
        };
        let accepted = link.submit_automatic(&thread.id, &row.prompt, thread.permission_mode);
        let _ = store.lock().unwrap().clear_live_reply(&thread.id);
        if !accepted {
            eprintln!("baton: limit resume {short} was refused by the engine");
        }
        let _ = store.lock().unwrap().remove_pending_resume(&row.thread_id);
    }
    Ok(())
}

/// A due tick was missed when at least one later occurrence was also due
/// before `now`, so no host was running through that tick's period.
pub fn due_tick_was_missed(
    expression: &crate::schedule::CronSchedule,
    fired_for: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Ok(due_at) = chrono::DateTime::parse_from_rfc3339(fired_for) else {
        return false;
    };
    // The cron is a wall-clock expression, so the due time must be read in the
    // host's local zone, exactly like the advancement path.
    let due_local = due_at.with_timezone(&chrono::Local);
    match crate::schedule::next_after_in(expression, due_local) {
        Ok(next_after_due) => now >= next_after_due,
        Err(_) => false,
    }
}

pub fn fire_due_schedules(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    pool: &EnginePool,
) -> anyhow::Result<()> {
    fire_due_schedules_at(store, home, pool, chrono::Utc::now(), None)
}

pub fn fire_due_schedules_with_policy(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    pool: &EnginePool,
    managed: Option<&crate::policy::LoadedPolicy>,
) -> anyhow::Result<()> {
    fire_due_schedules_at(store, home, pool, chrono::Utc::now(), managed)
}

fn fire_due_schedules_at(
    store: &Arc<Mutex<BatonStore>>,
    home: &Path,
    pool: &EnginePool,
    now: chrono::DateTime<chrono::Utc>,
    managed: Option<&crate::policy::LoadedPolicy>,
) -> anyhow::Result<()> {
    let now_local = now.with_timezone(&chrono::Local);
    let now_text = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let policy = crate::config::missed_run_policy_with(home, managed);
    let installation = crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into());
    let due = store.lock().unwrap().due_schedules_at(&now_text)?;
    for row in due {
        let short = &row.id[..8.min(row.id.len())];
        let expression = match crate::schedule::parse(&row.expression) {
            Ok(expression) => expression,
            Err(error) => {
                let retry = (now + chrono::Duration::hours(1))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let _ = store
                    .lock()
                    .unwrap()
                    .defer_schedule(&row.id, &row.next_run_at, &retry);
                eprintln!("baton: schedule {short} has an invalid expression: {error}");
                continue;
            }
        };
        let next = match crate::schedule::next_after_in(&expression, now_local) {
            Ok(next) => next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            Err(error) => {
                let retry = (now + chrono::Duration::hours(1))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let _ = store
                    .lock()
                    .unwrap()
                    .defer_schedule(&row.id, &row.next_run_at, &retry);
                eprintln!("baton: schedule {short} cannot compute its next run: {error}");
                continue;
            }
        };
        let missed = due_tick_was_missed(&expression, &row.next_run_at, now);
        if missed && policy == crate::config::MissedRunPolicy::Skip {
            let payload = serde_json::json!({
                "thread_id": row.thread_id,
                "expression": row.expression,
                "missed_for": row.next_run_at,
                "next_run_at": next,
                "policy": "skip",
            });
            let audit = match crate::audit::event(
                crate::audit::SCHEDULER_ACTOR,
                &installation,
                Some(&row.id),
                Some(&row.thread_id),
                crate::audit::AuditAction::ScheduleSkip,
                &payload,
            ) {
                Ok(audit) => audit,
                Err(error) => {
                    eprintln!(
                        "baton: schedule {short} skip audit failed: {error}; skip not applied"
                    );
                    continue;
                }
            };
            if !store.lock().unwrap().skip_schedule_with_audit(
                &row.id,
                &row.next_run_at,
                &next,
                &audit,
            )? {
                continue;
            }
            let _ = store.lock().unwrap().add_schedule_run(
                &row.id,
                &row.thread_id,
                "cron",
                "skipped",
                Some(&row.next_run_at),
                Some("missed tick skipped by policy"),
            );
            eprintln!("baton: schedule {short} skipped a missed run");
            continue;
        }
        let thread = store.lock().unwrap().get_thread(&row.thread_id)?;
        let Some(thread) = thread else {
            pause_orphaned_schedule(store, &row, &installation, "its thread no longer exists");
            continue;
        };
        if thread.archived_at.is_some() {
            pause_orphaned_schedule(store, &row, &installation, "its thread is archived");
            continue;
        }
        if missed {
            eprintln!("baton: schedule {short} fired a missed run once");
        }
        if !store
            .lock()
            .unwrap()
            .claim_schedule(&row.id, &row.next_run_at, &next, &now_text)?
        {
            continue;
        }
        let payload = serde_json::json!({
            "thread_id": thread.id,
            "expression": row.expression,
            "fired_for": row.next_run_at,
            "next_run_at": next,
            "missed": missed,
        });
        let audit = crate::audit::event(
            crate::audit::SCHEDULER_ACTOR,
            &installation,
            Some(&row.id),
            Some(&thread.id),
            crate::audit::AuditAction::ScheduleTrigger,
            &payload,
        );
        let audit = match audit {
            Ok(audit) => audit,
            Err(error) => {
                release_schedule_claim(store, &row, &next);
                eprintln!(
                    "baton: schedule {short} audit failed: {error}; run not started and the tick is restored"
                );
                continue;
            }
        };
        if let Err(error) = store.lock().unwrap().append_audit_event(&audit) {
            release_schedule_claim(store, &row, &next);
            eprintln!(
                "baton: schedule {short} audit failed: {error}; run not started and the tick is restored"
            );
            continue;
        }
        let link = match pool.engine_for(Path::new(&thread.cwd)) {
            Ok(link) => link,
            Err(error) => {
                release_schedule_claim(store, &row, &next);
                eprintln!(
                    "baton: schedule {short} engine unavailable: {error}; the tick is restored"
                );
                continue;
            }
        };
        let text = goal_prefixed_text(&thread, &row.prompt);
        let accepted = link.submit_automatic(&thread.id, &text, thread.permission_mode);
        let _ = store.lock().unwrap().clear_live_reply(&thread.id);
        if !accepted {
            release_schedule_claim(store, &row, &next);
            let _ = store.lock().unwrap().add_schedule_run(
                &row.id,
                &thread.id,
                "cron",
                "refused",
                Some(&row.next_run_at),
                Some("the engine refused the turn"),
            );
            eprintln!(
                "baton: schedule {short} could not start a turn for {}; the tick is restored",
                &thread.id[..8.min(thread.id.len())]
            );
        } else {
            let _ = store.lock().unwrap().accept_schedule_claim(&row.id, &next);
            let _ = store.lock().unwrap().add_schedule_run(
                &row.id,
                &thread.id,
                "cron",
                "submitted",
                Some(&row.next_run_at),
                None,
            );
            if let Err(error) = store.lock().unwrap().add_notification(
                &thread.id,
                "schedule",
                &format!("scheduled run due: {}", row.expression),
            ) {
                eprintln!("baton: schedule {short} notification failed: {error}");
            }
        }
    }
    Ok(())
}

fn release_schedule_claim(
    store: &Arc<Mutex<BatonStore>>,
    row: &crate::store::ScheduleRow,
    claimed_next_run_at: &str,
) {
    if let Err(error) = store.lock().unwrap().release_schedule_claim(
        &row.id,
        row.last_run_at.as_deref(),
        &row.next_run_at,
        claimed_next_run_at,
    ) {
        eprintln!(
            "baton: schedule {} could not restore its claim: {error}",
            &row.id[..8.min(row.id.len())]
        );
    }
}

fn pause_orphaned_schedule(
    store: &Arc<Mutex<BatonStore>>,
    row: &crate::store::ScheduleRow,
    installation: &str,
    reason: &str,
) {
    let short = &row.id[..8.min(row.id.len())];
    let payload = serde_json::json!({
        "thread_id": row.thread_id,
        "expression": row.expression,
        "reason": reason,
    });
    let audit = match crate::audit::event(
        crate::audit::SCHEDULER_ACTOR,
        installation,
        Some(&row.id),
        Some(&row.thread_id),
        crate::audit::AuditAction::SchedulePause,
        &payload,
    ) {
        Ok(audit) => audit,
        Err(error) => {
            eprintln!("baton: schedule {short} pause audit failed: {error}; schedule stays due");
            return;
        }
    };
    match store
        .lock()
        .unwrap()
        .pause_schedule_with_audit(&row.id, &audit)
    {
        Ok(true) => eprintln!("baton: schedule {short} paused; {reason}"),
        Ok(false) => {}
        Err(error) => eprintln!("baton: schedule {short} pause failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claim::{acquire, ClaimOutcome, SystemProbe};

    #[test]
    fn windows_pipe_names_are_stable_per_user_and_home() {
        let one = windows_pipe_name("billy", r"C:\Users\Billy\.baton");
        let two = windows_pipe_name("billy", r"c:\users\billy\.baton");
        assert_eq!(one, two, "a Windows path is case-insensitive");
        assert!(one.starts_with(r"\\.\pipe\baton-serve-"));
        assert_eq!(one.len(), r"\\.\pipe\baton-serve-".len() + 16);
        assert_ne!(one, windows_pipe_name("other", r"C:\Users\Billy\.baton"));
        assert_ne!(one, windows_pipe_name("billy", r"C:\Users\Billy\.other"));
    }
    use crate::grants::{mint, GrantRequest, Scope};
    use crate::store::{NewOrchestrationRun, NewOrchestrationTask, NewThread};
    use crate::types::ProviderId;

    fn scheduled_thread(store: &BatonStore, work: &std::path::Path) -> crate::store::ThreadRow {
        store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: work.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
    }

    fn due_expression() -> String {
        (chrono::Utc::now() - chrono::Duration::minutes(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn fake_pool_with_link(
        home: &std::path::Path,
        work: &std::path::Path,
    ) -> (
        EnginePool,
        EngineLink,
        tokio::sync::mpsc::UnboundedReceiver<crate::runtime::EngineCommand>,
    ) {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.to_path_buf(),
            work.to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        (EnginePool::from_link(link.clone()), link, receiver)
    }

    fn fake_pool(
        home: &std::path::Path,
        work: &std::path::Path,
    ) -> (
        EnginePool,
        tokio::sync::mpsc::UnboundedReceiver<crate::runtime::EngineCommand>,
    ) {
        let (pool, _link, receiver) = fake_pool_with_link(home, work);
        (pool, receiver)
    }

    #[test]
    fn fire_due_schedules_submits_and_advances() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = due_expression();
        let row = store
            .lock()
            .unwrap()
            .add_schedule(&thread.id, "run it", "* * * * *", &due)
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit {
                thread_id,
                text,
                automatic,
                ..
            }) => {
                assert_eq!(thread_id, thread.id);
                assert_eq!(text, "run it");
                assert!(automatic, "a schedule run is never a human prompt");
            }
            other => panic!("expected a schedule submit, got {:?}", other.is_ok()),
        }
        let notifications = store
            .lock()
            .unwrap()
            .unread_notifications(&thread.id)
            .unwrap();
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].message.contains("scheduled run due"));
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows[0].last_run_at.as_deref(), Some(due.as_str()));
        assert_ne!(rows[0].next_run_at, due);
        assert_eq!(rows[0].claimed_at, None, "an accepted claim is cleared");
        let runs = store
            .lock()
            .unwrap()
            .list_schedule_runs(Some(&row.id), 10)
            .unwrap();
        assert_eq!(runs.len(), 1, "an accepted tick records one run");
        assert_eq!(runs[0].trigger, "cron");
        assert_eq!(runs[0].status, "submitted");
        assert_eq!(runs[0].fired_for.as_deref(), Some(due.as_str()));
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit
            .iter()
            .any(|event| event.action == "schedule.trigger"
                && event.target.as_deref() == Some(&row.id)));
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn fire_due_schedules_restores_a_refused_submit() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = due_expression();
        store
            .lock()
            .unwrap()
            .add_schedule(&thread.id, "run it", "* * * * *", &due)
            .unwrap();
        let (pool, receiver) = fake_pool(home.path(), work.path());
        drop(receiver);
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows[0].next_run_at, due, "the refused tick is due again");
        assert_eq!(rows[0].last_run_at, None, "the schedule does not advance");
        let runs = store.lock().unwrap().list_schedule_runs(None, 10).unwrap();
        assert_eq!(runs.len(), 1, "the refused tick is recorded");
        assert_eq!(runs[0].status, "refused");
        assert_eq!(
            runs[0].error.as_deref(),
            Some("the engine refused the turn")
        );
        assert_eq!(
            rows[0].claimed_at, None,
            "the refused claim clears its lease"
        );
    }

    #[test]
    fn fire_due_schedules_pauses_an_archived_thread() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = due_expression();
        let row = store
            .lock()
            .unwrap()
            .add_schedule(&thread.id, "run it", "* * * * *", &due)
            .unwrap();
        store.lock().unwrap().archive_thread(&thread.id).unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert!(!rows[0].enabled, "an orphaned schedule is paused");
        assert_eq!(rows[0].next_run_at, due, "the pause consumes no tick");
        assert!(receiver.try_recv().is_err(), "no turn is dispatched");
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit
            .iter()
            .any(|event| event.action == "schedule.pause"
                && event.target.as_deref() == Some(&row.id)));
    }

    #[test]
    fn fire_due_schedules_coalesces_a_long_outage_to_one_run() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let now = chrono::Utc::now();
        let due =
            (now - chrono::Duration::hours(3)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        store
            .lock()
            .unwrap()
            .add_schedule(&thread.id, "run it", "0 * * * *", &due)
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_ok(), "the missed run fires once");
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows[0].last_run_at.as_deref(), Some(due.as_str()));
        let next = rows[0]
            .next_run_at
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        assert!(next > now, "{next} {now}");
        assert!(next <= now + chrono::Duration::hours(1), "{next} {now}");
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        assert!(
            receiver.try_recv().is_err(),
            "the skipped occurrences are not replayed"
        );
    }

    #[test]
    fn due_tick_is_missed_only_after_a_later_occurrence_was_due() {
        let expression = crate::schedule::parse("*/15 * * * *").unwrap();
        let fired_for = "2026-11-27T10:15:00.000Z";
        let at = |text: &str| text.parse::<chrono::DateTime<chrono::Utc>>().unwrap();
        assert!(!due_tick_was_missed(
            &expression,
            fired_for,
            at("2026-11-27T10:29:00.000Z")
        ));
        assert!(due_tick_was_missed(
            &expression,
            fired_for,
            at("2026-11-27T10:30:00.000Z")
        ));
        assert!(!due_tick_was_missed(
            &expression,
            "not a timestamp",
            at("2026-11-27T10:30:00.000Z")
        ));
    }

    #[test]
    fn fire_due_schedules_skips_a_missed_run_under_the_skip_policy() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"schedule":{"missedRun":"skip"}}"#,
        )
        .unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let row = store
            .lock()
            .unwrap()
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-30T09:00:00.000Z",
            )
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules_at(
            &store,
            home.path(),
            &pool,
            "2026-11-30T12:03:00.000Z".parse().unwrap(),
            None,
        )
        .unwrap();
        assert!(receiver.try_recv().is_err(), "a missed run is not replayed");
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows[0].last_run_at, None);
        assert_eq!(rows[0].next_run_at, "2026-11-30T12:15:00.000Z");
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "schedule.skip" && event.target.as_deref() == Some(&row.id)
        }));
        assert!(!audit.iter().any(|event| event.action == "schedule.trigger"));
    }

    #[test]
    fn fire_due_schedules_skips_a_missed_run_under_a_locked_policy() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let row = store
            .lock()
            .unwrap()
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-30T09:00:00.000Z",
            )
            .unwrap();
        let policy_path = home.path().join("policy.json");
        std::fs::write(
            &policy_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"scheduleMissedRun":{"value":"skip","locked":true}},"limits":{}}"#,
        )
        .unwrap();
        let policy = crate::policy::load_from(&policy_path).unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules_at(
            &store,
            home.path(),
            &pool,
            "2026-11-30T12:03:00.000Z".parse().unwrap(),
            Some(&policy),
        )
        .unwrap();
        assert!(
            receiver.try_recv().is_err(),
            "the locked policy skips the missed run"
        );
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows[0].last_run_at, None);
        assert_eq!(rows[0].next_run_at, "2026-11-30T12:15:00.000Z");
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "schedule.skip" && event.target.as_deref() == Some(&row.id)
        }));
    }

    #[test]
    fn fire_due_schedules_skips_a_missed_run_under_an_unlocked_default() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let row = store
            .lock()
            .unwrap()
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-30T09:00:00.000Z",
            )
            .unwrap();
        let policy_path = home.path().join("policy.json");
        std::fs::write(
            &policy_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"scheduleMissedRun":{"value":"skip","locked":false}},"limits":{}}"#,
        )
        .unwrap();
        let policy = crate::policy::load_from(&policy_path).unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules_at(
            &store,
            home.path(),
            &pool,
            "2026-11-30T12:03:00.000Z".parse().unwrap(),
            Some(&policy),
        )
        .unwrap();
        assert!(receiver.try_recv().is_err());
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows[0].last_run_at, None);
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "schedule.skip" && event.target.as_deref() == Some(&row.id)
        }));
    }

    #[test]
    fn fire_due_schedules_still_runs_on_time_under_the_skip_policy() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"schedule":{"missedRun":"skip"}}"#,
        )
        .unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        store
            .lock()
            .unwrap()
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-30T12:00:00.000Z",
            )
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules_at(
            &store,
            home.path(),
            &pool,
            "2026-11-30T12:03:00.000Z".parse().unwrap(),
            None,
        )
        .unwrap();
        assert!(receiver.try_recv().is_ok(), "an on-time tick still runs");
    }

    #[test]
    fn fire_due_schedules_defers_an_invalid_expression_without_recording_a_run() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = due_expression();
        store
            .lock()
            .unwrap()
            .add_schedule(&thread.id, "run it", "not a cron", &due)
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err());
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert!(
            rows[0].last_run_at.is_none(),
            "no run happened: {:?}",
            rows[0]
        );
        let next = rows[0]
            .next_run_at
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        let now = chrono::Utc::now();
        assert!(next > now + chrono::Duration::minutes(55), "{next} {now}");
        assert!(next < now + chrono::Duration::minutes(65), "{next} {now}");
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(!audit.iter().any(|event| event.action == "schedule.trigger"));
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        assert!(
            receiver.try_recv().is_err(),
            "the hour deferral stops the row from spinning"
        );
    }

    #[test]
    fn fire_due_schedules_skips_an_archived_thread() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        assert_eq!(
            store.lock().unwrap().archive_thread(&thread.id).unwrap(),
            crate::store::ArchiveOutcome::Archived
        );
        store
            .lock()
            .unwrap()
            .add_schedule(&thread.id, "run it", "* * * * *", &due_expression())
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_schedules(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err());
        assert!(!store
            .lock()
            .unwrap()
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "schedule.trigger"));
    }

    fn pending_resume(
        store: &crate::store::BatonStore,
        thread: &crate::store::ThreadRow,
        due_at: i64,
    ) -> crate::store::PendingResumeRow {
        let row = crate::store::PendingResumeRow {
            thread_id: thread.id.clone(),
            turn: 1,
            provider: thread.provider_key.clone(),
            prompt: "continue me".to_string(),
            due_at,
            reset_stamp: due_at - 60,
            created_at: crate::store::now_iso(),
        };
        store.save_pending_resume(&row).unwrap();
        row
    }

    #[test]
    fn a_due_limit_resume_submits_once_and_removes_the_row() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = chrono::Utc::now().timestamp() - 1;
        pending_resume(&store.lock().unwrap(), &thread, due);
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_resumes(&store, home.path(), &pool).unwrap();
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit {
                thread_id,
                text,
                automatic,
                ..
            }) => {
                assert_eq!(thread_id, thread.id);
                assert_eq!(text, "continue me");
                assert!(automatic, "a limit resume is never a human prompt");
            }
            other => panic!("expected a resume submit, got {:?}", other.is_ok()),
        }
        assert!(store
            .lock()
            .unwrap()
            .list_pending_resumes()
            .unwrap()
            .is_empty());
        assert!(store
            .lock()
            .unwrap()
            .auto_continuation_claimed(&thread.id, 1)
            .unwrap());
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit
            .iter()
            .any(|event| event.action == "resume.limit"
                && event.target.as_deref() == Some(&thread.id)));
        fire_due_resumes(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err(), "the resume fires once");
    }

    #[test]
    fn a_busy_thread_keeps_its_resume_until_it_is_idle() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = chrono::Utc::now().timestamp() - 1;
        pending_resume(&store.lock().unwrap(), &thread, due);
        store
            .lock()
            .unwrap()
            .start_turn_record(&thread.id, 7, ProviderId::Codex, None)
            .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_resumes(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err(), "open work blocks the resume");
        assert_eq!(
            store.lock().unwrap().list_pending_resumes().unwrap().len(),
            1
        );
        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread.id, 7, crate::types::TurnPhase::Completed, None)
            .unwrap();
        fire_due_resumes(&store, home.path(), &pool).unwrap();
        assert!(matches!(
            receiver.try_recv(),
            Ok(crate::runtime::EngineCommand::Submit { .. })
        ));
    }

    #[test]
    fn an_archived_thread_or_changed_provider_drops_its_resume() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let due = chrono::Utc::now().timestamp() - 1;
        pending_resume(&store.lock().unwrap(), &thread, due);
        store.lock().unwrap().archive_thread(&thread.id).unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        fire_due_resumes(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err());
        assert!(store
            .lock()
            .unwrap()
            .list_pending_resumes()
            .unwrap()
            .is_empty());

        store.lock().unwrap().unarchive_thread(&thread.id).unwrap();
        let mut row = pending_resume(&store.lock().unwrap(), &thread, due);
        row.provider = crate::types::ProviderKey::from(ProviderId::Grok);
        store.lock().unwrap().save_pending_resume(&row).unwrap();
        fire_due_resumes(&store, home.path(), &pool).unwrap();
        assert!(receiver.try_recv().is_err(), "a provider change cancels");
        assert!(store
            .lock()
            .unwrap()
            .list_pending_resumes()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn host_tokens_keep_quoted_spaces() {
        assert_eq!(
            host_tokens("schedule add --prompt \"check the tests\" --cron '0 * * * *'"),
            vec![
                "schedule",
                "add",
                "--prompt",
                "check the tests",
                "--cron",
                "0 * * * *"
            ]
        );
        assert_eq!(host_tokens(r#"a\ b "c d""#), vec!["a b", "c d"]);
    }

    #[cfg(unix)]
    #[test]
    fn host_schedule_add_list_remove() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        handle_host_command(
            &store,
            home.path(),
            &format!(
                "schedule add --thread {} --cron \"*/5 * * * *\" --prompt \"check the tests\"",
                thread.id
            ),
        );
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].prompt, "check the tests");
        assert_eq!(rows[0].expression, "*/5 * * * *");
        let id = rows[0].id.clone();
        handle_host_command(&store, home.path(), "schedule list");
        handle_host_command(
            &store,
            home.path(),
            &format!("schedule remove {}", &id[..8]),
        );
        assert!(store.lock().unwrap().list_schedules().unwrap().is_empty());
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "schedule.add"
                && event.actor == crate::audit::HOST_TERMINAL_ACTOR
                && event.target.as_deref() == Some(&id)
        }));
        assert!(audit.iter().any(|event| {
            event.action == "schedule.remove"
                && event.actor == crate::audit::HOST_TERMINAL_ACTOR
                && event.target.as_deref() == Some(&id)
        }));
    }

    #[cfg(unix)]
    #[test]
    fn host_schedule_pause_and_resume() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        handle_host_command(
            &store,
            home.path(),
            &format!(
                "schedule add --thread {} --cron \"*/5 * * * *\" --prompt \"check the tests\"",
                thread.id
            ),
        );
        let id = store.lock().unwrap().list_schedules().unwrap()[0]
            .id
            .clone();
        handle_host_command(&store, home.path(), &format!("schedule pause {}", &id[..8]));
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert!(!rows[0].enabled, "{rows:?}");
        handle_host_command(
            &store,
            home.path(),
            &format!("schedule resume {}", &id[..8]),
        );
        let rows = store.lock().unwrap().list_schedules().unwrap();
        assert!(rows[0].enabled, "{rows:?}");
        let audit = store.lock().unwrap().list_audit_events(10).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "schedule.pause"
                && event.actor == crate::audit::HOST_TERMINAL_ACTOR
                && event.target.as_deref() == Some(&id)
        }));
        assert!(audit.iter().any(|event| {
            event.action == "schedule.resume"
                && event.actor == crate::audit::HOST_TERMINAL_ACTOR
                && event.target.as_deref() == Some(&id)
        }));
    }

    fn claimed_store() -> (tempfile::TempDir, BatonStore) {
        let dir = tempfile::tempdir().unwrap();
        let host_id = uuid::Uuid::new_v4().to_string();
        let store = BatonStore::open_hosted(&dir.path().join("baton.sqlite"), &host_id).unwrap();
        assert!(matches!(
            acquire(&store, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let thread = store
            .create_thread(NewThread {
                title: "protocol".into(),
                cwd: dir.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "open", false)
            .unwrap();
        (dir, store)
    }

    #[cfg(unix)]
    #[test]
    fn read_verbs_follow_the_project_allowlist() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (inside, store) = claimed_store();
        let outside = tempfile::tempdir().unwrap();
        let outside_thread = store
            .create_thread(NewThread {
                title: "outside".into(),
                cwd: outside.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(
                &outside_thread.id,
                1,
                "user",
                Some("codex"),
                None,
                "outside secret prompt",
            )
            .unwrap();
        let inside_thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .expect("the inside thread");
        store
            .add_message(
                &inside_thread.id,
                1,
                "user",
                Some("codex"),
                None,
                "inside prompt",
            )
            .unwrap();
        store
            .add_usage(
                &inside_thread.id,
                1,
                ProviderId::Codex,
                Some("gpt-test"),
                &crate::types::TurnUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cache_read_tokens: 0,
                    cache_creation_tokens: 0,
                    cost_usd: Some(0.01),
                },
            )
            .unwrap();
        store
            .add_usage(
                &outside_thread.id,
                1,
                ProviderId::Codex,
                Some("gpt-test"),
                &crate::types::TurnUsage {
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_read_tokens: 0,
                    cache_creation_tokens: 0,
                    cost_usd: Some(0.5),
                },
            )
            .unwrap();

        let home = tempfile::tempdir().unwrap();
        let mut scoped_request = GrantRequest::new(vec![Scope::Read]);
        scoped_request.project_allowlist = vec![inside
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let scoped = mint(&store, home.path(), &scoped_request).unwrap();
        let open = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: String| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied_status = handle_socket_line(
            &store,
            home.path(),
            &request(
                &scoped,
                1,
                "status",
                format!(r#"{{"thread":"{}"}}"#, outside_thread.id),
            ),
            None,
        );
        assert_eq!(denied_status["error"]["code"], "not_permitted");
        let denied_messages = handle_socket_line(
            &store,
            home.path(),
            &request(
                &scoped,
                2,
                "messages",
                format!(r#"{{"thread":"{}"}}"#, outside_thread.id),
            ),
            None,
        );
        assert_eq!(denied_messages["error"]["code"], "not_permitted");

        let host_status = handle_socket_line(
            &store,
            home.path(),
            &request(&scoped, 3, "status", r#"{"thread":null}"#.to_string()),
            None,
        );
        assert_eq!(host_status["result"]["threads"], 1, "{host_status}");
        assert_eq!(host_status["result"]["running_turns"], 1);
        assert_eq!(host_status["result"]["usage"]["turns"], 1, "{host_status}");
        assert_eq!(host_status["result"]["usage"]["input_tokens"], 10);
        assert_eq!(host_status["result"]["usage"]["output_tokens"], 5);

        let allowed_status = handle_socket_line(
            &store,
            home.path(),
            &request(
                &scoped,
                4,
                "status",
                format!(r#"{{"thread":"{}"}}"#, inside_thread.id),
            ),
            None,
        );
        assert_eq!(
            allowed_status["result"]["scope"], "thread",
            "{allowed_status}"
        );
        let allowed_messages = handle_socket_line(
            &store,
            home.path(),
            &request(
                &scoped,
                5,
                "messages",
                format!(r#"{{"thread":"{}"}}"#, inside_thread.id),
            ),
            None,
        );
        assert_eq!(
            allowed_messages["result"]["messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["text"],
            "inside prompt"
        );

        let scoped_threads = handle_socket_line(
            &store,
            home.path(),
            &request(&scoped, 7, "threads", "null".to_string()),
            None,
        );
        let listed = scoped_threads["result"]["threads"].as_array().unwrap();
        assert_eq!(listed.len(), 1, "{scoped_threads}");
        assert_eq!(listed[0]["id"], inside_thread.id);
        assert_eq!(listed[0]["running_turns"], 1);
        let open_threads = handle_socket_line(
            &store,
            home.path(),
            &request(&open, 8, "threads", "null".to_string()),
            None,
        );
        assert_eq!(
            open_threads["result"]["threads"].as_array().unwrap().len(),
            2,
            "{open_threads}"
        );
        let open_status = handle_socket_line(
            &store,
            home.path(),
            &request(&open, 9, "status", r#"{"thread":null}"#.to_string()),
            None,
        );
        assert_eq!(open_status["result"]["usage"]["turns"], 2, "{open_status}");
        assert_eq!(open_status["result"]["usage"]["input_tokens"], 110);
        assert_eq!(open_status["result"]["usage"]["output_tokens"], 55);

        let open_messages = handle_socket_line(
            &store,
            home.path(),
            &request(
                &open,
                6,
                "messages",
                format!(r#"{{"thread":"{}"}}"#, outside_thread.id),
            ),
            None,
        );
        assert_eq!(
            open_messages["result"]["messages"][0]["text"],
            "outside secret prompt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn threads_include_archived_only_when_requested() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let archived = store
            .create_thread(NewThread {
                title: "archived".into(),
                cwd: _dir.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.archive_thread(&archived.id).unwrap();
        let home = tempfile::tempdir().unwrap();
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = |id: u64, args: String| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"threads","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let active = handle_socket_line(&store, home.path(), &request(1, "null".to_string()), None);
        let active_rows = active["result"]["threads"].as_array().unwrap();
        assert_eq!(active_rows.len(), 1, "{active}");
        assert_eq!(active_rows[0]["archived"], false);

        let all = handle_socket_line(
            &store,
            home.path(),
            &request(2, json!({"include_archived": true}).to_string()),
            None,
        );
        let all_rows = all["result"]["threads"].as_array().unwrap();
        assert_eq!(all_rows.len(), 2, "{all}");
        let archived_row = all_rows
            .iter()
            .find(|row| row["id"] == archived.id)
            .expect("archived thread");
        assert_eq!(archived_row["archived"], true);
        let active_row = all_rows
            .iter()
            .find(|row| row["id"] != archived.id)
            .expect("active thread");
        assert_eq!(active_row["archived"], false);
    }

    #[cfg(unix)]
    #[test]
    fn threads_resolve_a_configured_agent_model() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"agents":{"my-agent":{"command":"/bin/echo","model":"agent-model"},"plain-agent":{"command":"/bin/echo"}}}"#,
        )
        .unwrap();
        let with_model = store
            .create_thread(NewThread {
                title: "with model".into(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: Some(crate::types::ProviderKey::from_stored("my-agent")),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let plain = store
            .create_thread(NewThread {
                title: "plain".into(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: Some(crate::types::ProviderKey::from_stored("plain-agent")),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let listed = handle_socket_line(
            &store,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 1,
                "command": "threads",
                "grant_id": &grant.summary.grant_id,
                "secret": &grant.secret,
                "args": null,
            })
            .to_string(),
            None,
        );
        let rows = listed["result"]["threads"].as_array().unwrap();
        let model_of = |id: &str| {
            rows.iter()
                .find(|row| row["id"] == id)
                .map(|row| row["model"].clone())
        };
        assert_eq!(
            model_of(&with_model.id),
            Some(Value::String("agent-model".into()))
        );
        assert_eq!(
            model_of(&plain.id),
            Some(Value::String("default".into())),
            "a configured agent with no model matches effective_thread_model"
        );
    }

    #[cfg(unix)]
    #[test]
    fn threads_resolve_project_codex_models_per_cwd() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let project_a = tempfile::tempdir().unwrap();
        let project_b = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{}}}}"#,
        )
        .unwrap();
        for (project, model) in [
            (&project_a, "project-a-model"),
            (&project_b, "project-b-model"),
        ] {
            std::fs::create_dir_all(project.path().join(".codex")).unwrap();
            std::fs::write(
                project.path().join(".codex").join("config.toml"),
                format!("model = \"{model}\"\n"),
            )
            .unwrap();
        }
        let a = store
            .create_thread(NewThread {
                title: "project a".into(),
                cwd: project_a.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let b = store
            .create_thread(NewThread {
                title: "project b".into(),
                cwd: project_b.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let listed = handle_socket_line(
            &store,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 1,
                "command": "threads",
                "grant_id": &grant.summary.grant_id,
                "secret": &grant.secret,
                "args": null,
            })
            .to_string(),
            None,
        );
        let rows = listed["result"]["threads"].as_array().unwrap();
        let model_of = |id: &str| {
            rows.iter()
                .find(|row| row["id"] == id)
                .and_then(|row| row["model"].as_str())
                .map(str::to_string)
        };
        assert_eq!(model_of(&a.id).as_deref(), Some("project-a-model"));
        assert_eq!(model_of(&b.id).as_deref(), Some("project-b-model"));
    }

    #[cfg(unix)]
    #[test]
    fn threads_resolve_the_profile_model_for_inherited_threads() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex/work":"profile-model"},"profiles":{"codex":{"work":{}}}}"#,
        )
        .unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "inherited".into(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let listed = handle_socket_line(
            &store,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 1,
                "command": "threads",
                "grant_id": &grant.summary.grant_id,
                "secret": &grant.secret,
                "args": null,
            })
            .to_string(),
            None,
        );
        let row = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == thread.id)
            .expect("the inherited thread");
        assert_eq!(row["model"], "profile-model");
    }

    #[cfg(unix)]
    #[test]
    fn threads_report_pending_approvals_and_questions() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let other = store
            .create_thread(NewThread {
                title: "other".into(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let (pool, link, _receiver) = fake_pool_with_link(home.path(), work.path());
        let (approval_tx, _approval_rx) = tokio::sync::oneshot::channel();
        link.approvals.lock().unwrap().insert(
            thread.id.clone(),
            "req-1".into(),
            "command".into(),
            "run tests".into(),
            Vec::new(),
            approval_tx,
        );
        let (question_tx, _question_rx) = tokio::sync::oneshot::channel();
        link.questions.lock().unwrap().insert(
            thread.id.clone(),
            "q-1".into(),
            Vec::new(),
            question_tx,
        );
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let listed = handle_socket_line(
            &store,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 1,
                "command": "threads",
                "grant_id": &grant.summary.grant_id,
                "secret": &grant.secret,
                "args": {"include_archived": true},
            })
            .to_string(),
            Some(&pool),
        );
        let rows = listed["result"]["threads"].as_array().unwrap();
        let target = rows
            .iter()
            .find(|row| row["id"].as_str() == Some(thread.id.as_str()))
            .expect("pending thread");
        assert_eq!(target["pending_approvals"], 1, "{listed}");
        assert_eq!(target["pending_questions"], 1, "{listed}");
        let other_row = rows
            .iter()
            .find(|row| row["id"].as_str() == Some(other.id.as_str()))
            .expect("other thread");
        assert_eq!(other_row["pending_approvals"], 0);
        assert_eq!(other_row["pending_questions"], 0);
    }

    #[cfg(unix)]
    #[test]
    fn protocol_answers_ping_status_claim_info_and_errors() {
        let (_dir, store) = claimed_store();

        let ping = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":7,"command":"ping"}"#,
        )
        .unwrap();
        assert_eq!(ping["id"], 7);
        assert_eq!(ping["ok"], true);
        assert_eq!(ping["result"]["pong"], true);

        let status = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":8,"command":"status","args":{"thread":null}}"#,
        )
        .unwrap();
        assert_eq!(status["result"]["scope"], "host");
        assert_eq!(status["result"]["threads"], 1);
        assert_eq!(status["result"]["running_turns"], 1);

        let thread = store.list_threads(None).unwrap().remove(0).id;
        let thread_status = handle_line(
            &store,
            &format!(
                r#"{{"v":1,"kind":"request","id":12,"command":"status","args":{{"thread":"{thread}"}}}}"#
            ),
        )
        .unwrap();
        assert_eq!(thread_status["result"]["scope"], "thread");
        assert_eq!(thread_status["result"]["threads"], 1);
        assert_eq!(thread_status["result"]["running_turns"], 1);

        let missing = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":13,"command":"status","args":{"thread":"missing"}}"#,
        )
        .unwrap();
        assert_eq!(missing["id"], 13);
        assert_eq!(missing["error"]["code"], "not_found");

        let claim = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":9,"command":"claim-info"}"#,
        )
        .unwrap();
        assert_eq!(claim["result"]["pid"], std::process::id());

        let malformed = handle_line(&store, "{").unwrap();
        assert_eq!(malformed["id"], Value::Null);
        assert_eq!(malformed["error"]["code"], "malformed_line");

        let version = handle_line(
            &store,
            r#"{"v":2,"kind":"request","id":10,"command":"ping"}"#,
        )
        .unwrap();
        assert_eq!(version["id"], Value::Null);
        assert_eq!(version["error"]["code"], "bad_version");

        let unknown = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":11,"command":"exec"}"#,
        )
        .unwrap();
        assert_eq!(unknown["id"], 11);
        assert_eq!(unknown["error"]["code"], "not_implemented");

        let open_id = store.list_messages(&thread).unwrap()[0].id;
        let first = store
            .add_message(&thread, 1, "user", Some("codex"), None, "first")
            .unwrap();
        let second = store
            .add_message(&thread, 1, "assistant", Some("codex"), None, "second")
            .unwrap();
        let page = handle_line(
            &store,
            &format!(
                r#"{{"v":1,"kind":"request","id":14,"command":"messages","args":{{"thread":"{thread}","after":0,"limit":2}}}}"#
            ),
        )
        .unwrap();
        assert_eq!(page["id"], 14);
        assert_eq!(page["result"]["thread_id"], thread);
        assert_eq!(page["result"]["running_turns"], 1);
        let open_turn = store
            .get_turn_record(&thread, 1)
            .unwrap()
            .expect("open turn record");
        assert_eq!(page["result"]["turn_started_at"], open_turn.started_at);
        assert_eq!(page["result"]["messages"].as_array().unwrap().len(), 2);
        assert_eq!(page["result"]["messages"][0]["id"], open_id);
        assert_eq!(page["result"]["messages"][1]["id"], first);
        assert_eq!(page["result"]["cursor"], first);

        let next = handle_line(
            &store,
            &format!(
                r#"{{"v":1,"kind":"request","id":15,"command":"messages","args":{{"thread":"{thread}","after":{first},"limit":50}}}}"#
            ),
        )
        .unwrap();
        assert_eq!(next["result"]["cursor"], second);
        assert_eq!(next["result"]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(next["result"]["messages"][0]["id"], second);

        let missing = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":16,"command":"messages","args":{"thread":"missing"}}"#,
        )
        .unwrap();
        assert_eq!(missing["error"]["code"], "not_found");
        let malformed = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":17,"command":"messages","args":{}}"#,
        )
        .unwrap();
        assert_eq!(malformed["error"]["code"], "internal");
    }

    #[test]
    fn live_replies_keep_the_latest_sixty_four_kib() {
        let mut live = LiveReplies::default();
        live.append("thread", "first");
        live.append("thread", " second");
        assert_eq!(live.get("thread").as_deref(), Some("first second"));
        live.append("thread", &"x".repeat(MAX_LIVE_TEXT_BYTES + 32));
        let text = live.get("thread").expect("live text");
        assert_eq!(text.len(), MAX_LIVE_TEXT_BYTES);
        assert!(text.bytes().all(|byte| byte == b'x'));
        live.set("thread", "final");
        assert_eq!(live.get("thread").as_deref(), Some("final"));
        live.append_reasoning("thread", "weighing ");
        live.append_reasoning("thread", "the parser");
        assert_eq!(
            live.get_reasoning("thread").as_deref(),
            Some("weighing the parser")
        );
        live.append_reasoning("thread", &"y".repeat(MAX_LIVE_TEXT_BYTES + 32));
        let reasoning = live.get_reasoning("thread").expect("live reasoning");
        assert_eq!(reasoning.len(), MAX_LIVE_TEXT_BYTES);
        assert_eq!(live.get("thread").as_deref(), Some("final"));
        live.clear("thread");
        assert!(live.get("thread").is_none());
        assert!(live.get_reasoning("thread").is_none());
    }

    #[test]
    fn messages_include_live_text_for_a_running_turn() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = scheduled_thread(&store, work.path());
        store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "question")
            .unwrap();
        let (pool, link, _receiver) = fake_pool_with_link(home.path(), work.path());
        link.live
            .lock()
            .unwrap()
            .append(&thread.id, "partial answer");
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = format!(
            r#"{{"v":1,"kind":"request","id":20,"command":"messages","grant_id":"{}","secret":"{}","args":{{"thread":"{}"}}}}"#,
            grant.summary.grant_id, grant.secret, thread.id
        );
        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));
        assert_eq!(page["result"]["live"]["text"], "partial answer");
        assert_eq!(page["result"]["live"]["streaming"], true);
        assert_eq!(page["result"]["live"]["provider"], "codex");
        assert_eq!(page["result"]["live"]["turn"], 1);
        assert!(page["result"]["live"]["reasoning"].is_null());
        assert!(page["result"]["turn_started_at"].is_null());
        link.live.lock().unwrap().clear(&thread.id);
        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));
        assert!(page["result"]["live"].is_null());
    }

    #[test]
    fn live_replies_clear_pre_tool_reasoning_at_flush_boundaries() {
        let mut live = LiveReplies::default();
        live.append_reasoning("thread", "first thought");
        live.append("thread", "answer");
        assert_eq!(live.get("thread").as_deref(), Some("answer"));
        assert!(
            live.get_reasoning("thread").is_none(),
            "the first answer delta persists the pre-tool thought and clears the live copy"
        );

        live.append_reasoning("thread", "second thought");
        live.mark_tool_started("thread");
        assert!(
            live.get_reasoning("thread").is_none(),
            "the first tool start persists the pre-tool thought and clears the live copy"
        );

        live.append_reasoning("thread", "post-tool thought");
        live.append("thread", " more");
        live.mark_tool_started("thread");
        assert_eq!(
            live.get_reasoning("thread").as_deref(),
            Some("post-tool thought"),
            "a post-tool thought stays live until the turn-end write"
        );
        assert_eq!(live.get("thread").as_deref(), Some("answer more"));

        live.clear("thread");
        live.append_reasoning("thread", "next turn thought");
        live.append("thread", "next answer");
        assert!(
            live.get_reasoning("thread").is_none(),
            "settlement resets the tool boundary for the next turn"
        );
    }

    #[test]
    fn live_replies_snapshot_reads_text_and_reasoning_together() {
        let mut live = LiveReplies::default();
        live.append_reasoning("thread", "first thought");
        assert_eq!(
            live.snapshot("thread"),
            (None, Some("first thought".to_string()))
        );
        live.append("thread", "answer");
        assert_eq!(live.snapshot("thread"), (Some("answer".to_string()), None));
        live.mark_tool_started("thread");
        live.append_reasoning("thread", "late thought");
        live.append("thread", " more");
        assert_eq!(
            live.snapshot("thread"),
            (
                Some("answer more".to_string()),
                Some("late thought".to_string())
            )
        );
        assert_eq!(live.snapshot("other"), (None, None));
    }

    #[test]
    fn messages_include_live_reasoning_before_the_answer() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = scheduled_thread(&store, work.path());
        store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "question")
            .unwrap();
        let (pool, link, _receiver) = fake_pool_with_link(home.path(), work.path());
        link.live
            .lock()
            .unwrap()
            .append_reasoning(&thread.id, "weighing the parser");
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = format!(
            r#"{{"v":1,"kind":"request","id":21,"command":"messages","grant_id":"{}","secret":"{}","args":{{"thread":"{}"}}}}"#,
            grant.summary.grant_id, grant.secret, thread.id
        );
        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));
        assert_eq!(page["result"]["live"]["text"], "");
        assert_eq!(page["result"]["live"]["reasoning"], "weighing the parser");
        assert_eq!(page["result"]["live"]["streaming"], true);
        link.live.lock().unwrap().append(&thread.id, "answer");
        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));
        assert_eq!(page["result"]["live"]["text"], "answer");
        assert!(
            page["result"]["live"]["reasoning"].is_null(),
            "the persisted pre-tool thought is not repeated in the live row"
        );
        link.live.lock().unwrap().clear(&thread.id);
        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));
        assert!(page["result"]["live"].is_null());
    }

    #[test]
    fn messages_keep_post_tool_live_reasoning_beside_the_answer() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = scheduled_thread(&store, work.path());
        store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "question")
            .unwrap();
        let (pool, link, _receiver) = fake_pool_with_link(home.path(), work.path());
        {
            let mut live = link.live.lock().unwrap();
            live.mark_tool_started(&thread.id);
            live.append_reasoning(&thread.id, "checking the loader");
            live.append(&thread.id, "answer");
        }
        let grant = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = format!(
            r#"{{"v":1,"kind":"request","id":22,"command":"messages","grant_id":"{}","secret":"{}","args":{{"thread":"{}"}}}}"#,
            grant.summary.grant_id, grant.secret, thread.id
        );
        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));
        assert_eq!(page["result"]["live"]["text"], "answer");
        assert_eq!(page["result"]["live"]["reasoning"], "checking the loader");
    }

    #[test]
    fn a_refused_turn_is_reported_in_messages_until_the_next_submit() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let other = scheduled_thread(&store.lock().unwrap(), work.path());
        let (pool, link, mut receiver) = fake_pool_with_link(home.path(), work.path());
        let sinks = EngineEventSinks {
            steer_outcomes: link.steer_outcomes.clone(),
            pending_drains: link.pending_drains.clone(),
            turn_rejections: link.turn_rejections.clone(),
            store: store.clone(),
            home: home.path().to_path_buf(),
        };
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let page_for = |thread_id: &str| {
            let guard = store.lock().unwrap();
            messages(
                &guard,
                Some(&json!({"thread": thread_id})),
                Some(&grant.summary),
                Some(&pool),
            )
            .unwrap()
        };

        assert_eq!(
            page_for(&thread.id)["result"]["rejection"],
            Value::Null,
            "a host with no refusal reports the field as null"
        );

        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::TurnRejected {
                thread_id: thread.id.clone(),
                text: "do the thing".into(),
                reason: "a turn is already running for this thread".into(),
                retry: false,
                drain_id: None,
            },
        );
        let refused = page_for(&thread.id);
        assert_eq!(
            refused["result"]["rejection"]["reason"],
            "a turn is already running for this thread"
        );
        assert_eq!(refused["result"]["rejection"]["retry"], false);
        let first_seq = refused["result"]["rejection"]["seq"]
            .as_u64()
            .expect("a rejection carries a sequence");
        assert!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&thread.id)
                .unwrap()
                .is_empty(),
            "a refused direct submit stays out of the queue"
        );
        assert_eq!(
            page_for(&other.id)["result"]["rejection"],
            Value::Null,
            "the refusal belongs to the refused thread"
        );

        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::TurnRejected {
                thread_id: thread.id.clone(),
                text: "again".into(),
                reason: "the thread harness changed while retry was confirming".into(),
                retry: true,
                drain_id: None,
            },
        );
        let second = page_for(&thread.id);
        let second_seq = second["result"]["rejection"]["seq"]
            .as_u64()
            .expect("a rejection carries a sequence");
        assert!(second_seq > first_seq, "each refusal gets a fresh sequence");
        assert_eq!(second["result"]["rejection"]["retry"], true);

        assert!(link.submit_with_handoff(
            &thread.id,
            "next",
            crate::types::PermissionMode::Default,
            false
        ));
        assert!(receiver.try_recv().is_ok(), "the submit reaches the engine");
        assert_eq!(
            page_for(&thread.id)["result"]["rejection"],
            Value::Null,
            "a new submit clears the previous refusal"
        );
    }

    #[test]
    fn a_refused_queued_drain_returns_to_the_queue_and_is_reported() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let (pool, link, mut receiver) = fake_pool_with_link(home.path(), work.path());
        let sinks = EngineEventSinks {
            steer_outcomes: link.steer_outcomes.clone(),
            pending_drains: link.pending_drains.clone(),
            turn_rejections: link.turn_rejections.clone(),
            store: store.clone(),
            home: home.path().to_path_buf(),
        };
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();

        let drain_id = link
            .submit_queued(
                &thread.id,
                "queued follow-up",
                "queued follow-up",
                crate::types::PermissionMode::Default,
            )
            .expect("the drain reaches the engine");
        assert!(receiver.try_recv().is_ok());
        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::TurnRejected {
                thread_id: thread.id.clone(),
                text: "queued follow-up".into(),
                reason: "a turn is already running for this thread".into(),
                retry: false,
                drain_id: Some(drain_id),
            },
        );

        let guard = store.lock().unwrap();
        assert_eq!(
            guard.list_queued_messages(&thread.id).unwrap(),
            vec!["queued follow-up".to_string()],
            "the refused queued follow-up goes back to the queue"
        );
        let restored = guard
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "queue.add")
            .count();
        assert_eq!(restored, 1, "the restore is audited");
        let page = messages(
            &guard,
            Some(&json!({"thread": thread.id})),
            Some(&grant.summary),
            Some(&pool),
        )
        .unwrap();
        assert_eq!(
            page["result"]["rejection"]["reason"],
            "a turn is already running for this thread"
        );
    }

    #[test]
    fn a_submit_clears_the_published_live_reply() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "live".into(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.set_live_reply(&thread.id, "old partial").unwrap();
        let (pool, link, mut receiver) = fake_pool_with_link(home.path(), work.path());
        link.live.lock().unwrap().append(&thread.id, "old partial");
        let grant = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let request = format!(
            r#"{{"v":1,"kind":"request","id":30,"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"next","idempotency_key":"k-live"}}}}"#,
            grant.summary.grant_id, grant.secret, thread.id
        );

        let page = handle_socket_line(&store, home.path(), &request, Some(&pool));

        assert!(page["error"].is_null(), "{page}");
        assert!(receiver.try_recv().is_ok(), "the submit reaches the engine");
        assert_eq!(store.live_reply(&thread.id).unwrap(), None);
        assert_eq!(link.live_snapshot(&thread.id), Some((None, None)));
    }

    #[cfg(unix)]
    #[test]
    fn pair_parses_labels_scopes_and_expiry() {
        use crate::grants::Scope;
        use crate::types::PermissionMode;

        let request = parse_pair(Vec::new()).unwrap();
        assert_eq!(request.scopes, vec![Scope::Read, Scope::Operate]);
        assert!(request.label.is_none());
        assert_eq!(request.permission_ceiling, PermissionMode::Default);

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_string_lossy().to_string();
        let request = parse_pair(vec![
            "--label",
            "laptop",
            "--scope",
            "read",
            "--scope",
            "git",
            "--ceiling",
            "acceptEdits",
            "--project",
            &project_path,
            "--expires-days",
            "7",
        ])
        .unwrap();
        assert_eq!(request.scopes, vec![Scope::Read, Scope::Git]);
        assert_eq!(request.label.as_deref(), Some("laptop"));
        assert_eq!(request.permission_ceiling, PermissionMode::AcceptEdits);
        assert_eq!(
            request.project_allowlist,
            vec![project
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .to_string()]
        );
        let expiry = request
            .expires_at
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        let expected = chrono::Utc::now() + chrono::Duration::days(7);
        assert!((expiry - expected).num_seconds().abs() < 60);

        let error = parse_pair(vec!["--scope", "nope"]).unwrap_err();
        assert!(error.to_string().contains("unknown scope"), "{error}");
        let error = parse_pair(vec!["--expires-days", "0"]).unwrap_err();
        assert!(error.to_string().contains("positive"), "{error}");
        let error = parse_pair(vec!["--ceiling", "bypassPermissions"]).unwrap_err();
        assert!(error.to_string().contains("not grantable"), "{error}");
        let error = parse_pair(vec!["--ceiling", "nope"]).unwrap_err();
        assert!(error.to_string().contains("unknown ceiling"), "{error}");
        let error = parse_pair(vec!["--project", "relative"]).unwrap_err();
        assert!(error.to_string().contains("absolute"), "{error}");
        let error = parse_pair(vec!["--bogus"]).unwrap_err();
        assert!(error.to_string().contains("unknown pair option"), "{error}");
    }

    #[test]
    fn local_import_defaults_to_the_manual_limit_and_clamps() {
        let limit = |value: serde_json::Value| local_import_limit(value.as_object());
        assert_eq!(
            local_import_limit(None),
            crate::local_import::DEFAULT_IMPORT_LIMIT
        );
        assert_eq!(limit(json!({})), 50);
        assert_eq!(limit(json!({"limit": 0})), 0);
        assert_eq!(limit(json!({"limit": 7})), 7);
        assert_eq!(limit(json!({"limit": 500})), 500);
        assert_eq!(limit(json!({"limit": 501})), 500);
        assert_eq!(limit(json!({"limit": 10_000})), 500);
        assert_eq!(limit(json!({"limit": -1})), 50);
        assert_eq!(limit(json!({"limit": 1.5})), 50);
        assert_eq!(limit(json!({"limit": "10"})), 50);
        assert_eq!(limit(json!({"limit": null})), 50);
    }

    #[cfg(unix)]
    #[test]
    fn local_import_requires_operate_scope() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = json!({
            "v": 1,
            "kind": "request",
            "id": 1,
            "command": "local-import",
            "grant_id": read.summary.grant_id,
            "secret": read.secret,
            "args": {},
        })
        .to_string();
        let denied = handle_socket_line_with_pty(&store, home.path(), &request, None, &pty);
        assert_eq!(denied["error"]["code"], "not_permitted");
    }

    #[cfg(unix)]
    #[test]
    fn remote_commands_require_scopes_and_revoke_audits() {
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let shared = Arc::new(Mutex::new(store));
        let pty = crate::pty_host::PtyRegistry::default();
        let hub = crate::remote::RemoteHub::new(
            shared.clone(),
            home.path().to_path_buf(),
            None,
            pty.clone(),
        );
        let read = mint(
            &shared.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let operate = mint(
            &shared.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let settings = mint(
            &shared.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            let store = shared.lock().unwrap();
            handle_socket_line_full(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
                Some(&hub),
            )
        };

        let status = request(&read, 1, "remote-status", json!({}));
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["result"]["enabled"], false);
        let devices = request(&read, 2, "remote-devices", json!({}));
        assert_eq!(devices["ok"], true, "{devices}");
        assert_eq!(devices["result"]["devices"], json!([]));

        let denied = request(
            &read,
            3,
            "remote-enable",
            json!({"bind": "127.0.0.1", "port": 0}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        let denied_operate = request(
            &operate,
            4,
            "remote-enable",
            json!({"bind": "127.0.0.1", "port": 0}),
        );
        assert_eq!(
            denied_operate["error"]["code"], "not_permitted",
            "{denied_operate}"
        );

        let enabled = request(
            &settings,
            5,
            "remote-enable",
            json!({"bind": "127.0.0.1", "port": 0}),
        );
        assert_eq!(enabled["ok"], true, "{enabled}");
        let code = enabled["result"]["code"].as_str().unwrap().to_string();
        let port = enabled["result"]["port"].as_u64().unwrap();
        assert!(port > 0, "{enabled}");
        assert!(
            enabled["result"]["pairing_url"]
                .as_str()
                .unwrap()
                .contains(&code),
            "{enabled}"
        );

        let paired = hub
            .pair(
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                &code,
                "Pixel 9",
            )
            .unwrap();
        let listed = request(&read, 6, "remote-devices", json!({}));
        assert_eq!(listed["result"]["devices"][0]["device"], "Pixel 9");

        let dispatched = remote_dispatch_rpc(
            &shared,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 7,
                "command": "threads",
                "args": {},
                "grant_id": &paired.grant_id,
                "secret": &paired.secret,
            })
            .to_string(),
            None,
            &pty,
        );
        assert_eq!(dispatched["ok"], true, "{dispatched}");

        let denied_revoke = request(&read, 8, "remote-revoke", json!({"id": paired.grant_id}));
        assert_eq!(denied_revoke["error"]["code"], "not_permitted");
        let revoked = request(
            &settings,
            9,
            "remote-revoke",
            json!({"id": &paired.grant_id[..8]}),
        );
        assert_eq!(revoked["ok"], true, "{revoked}");
        assert_eq!(revoked["result"]["revoked"], true);
        assert_eq!(revoked["result"]["devices"], json!([]));
        let refused = remote_dispatch_rpc(
            &shared,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 10,
                "command": "threads",
                "args": {},
                "grant_id": &paired.grant_id,
                "secret": &paired.secret,
            })
            .to_string(),
            None,
            &pty,
        );
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(refused["error"]["code"], "revoked", "{refused}");

        let audits = shared.lock().unwrap().list_audit_events(20).unwrap();
        assert!(
            audits.iter().any(|event| {
                event.action == "remote.pair"
                    && event.actor == crate::audit::REMOTE_ACTOR
                    && event.target.as_deref() == Some(paired.grant_id.as_str())
            }),
            "{audits:?}"
        );
        assert!(
            audits.iter().any(|event| {
                event.action == "remote.revoke"
                    && event.actor == settings.summary.grant_id
                    && event.target.as_deref() == Some(paired.grant_id.as_str())
            }),
            "{audits:?}"
        );

        let fresh = request(&settings, 11, "remote-pair-code", json!({}));
        assert_eq!(fresh["ok"], true, "{fresh}");
        let off = request(&settings, 12, "remote-disable", json!({}));
        assert_eq!(off["ok"], true, "{off}");
        assert_eq!(off["result"]["enabled"], false);
        let after_off = request(&settings, 13, "remote-pair-code", json!({}));
        assert_eq!(after_off["ok"], false);
        assert_eq!(after_off["error"]["code"], "remote_off");
        hub.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn skill_publish_requires_operate_and_valid_args() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let targets = request(&read, 1, "skill-targets", json!({}));
        assert_eq!(targets["ok"], true, "{targets}");
        let ids: Vec<&str> = targets["result"]["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|target| target["id"].as_str())
            .collect();
        assert!(ids.contains(&"claude"), "{ids:?}");
        assert!(ids.contains(&"codex"), "{ids:?}");

        let denied = request(
            &read,
            2,
            "skill-publish",
            json!({"skill": "fixture", "from": "claude", "to": "codex"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 3, "skill-publish", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let unsafe_name = request(
            &operate,
            4,
            "skill-publish",
            json!({"skill": "../escape", "from": "claude", "to": "codex"}),
        );
        assert_eq!(unsafe_name["error"]["code"], "malformed_line");
        let missing_from = request(
            &operate,
            5,
            "skill-publish",
            json!({"skill": "fixture", "to": "codex"}),
        );
        assert_eq!(missing_from["error"]["code"], "malformed_line");
        let unknown_target = request(
            &operate,
            6,
            "skill-publish",
            json!({"skill": "fixture", "from": "claude", "to": "nope"}),
        );
        assert_eq!(unknown_target["error"]["code"], "malformed_line");
        let audit = store.list_audit_events(20).unwrap();
        assert!(!audit.iter().any(|event| event.action == "skill.publish"));
    }

    #[cfg(unix)]
    #[test]
    fn skill_publish_updates_an_existing_copy_when_replace_is_set() {
        use crate::grants::{mint, GrantRequest, Scope};

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous = [
            ("CLAUDE_CONFIG_DIR", std::env::var_os("CLAUDE_CONFIG_DIR")),
            ("CODEX_HOME", std::env::var_os("CODEX_HOME")),
        ];
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let claude_dir = root.path().join("claude");
        let codex_dir = root.path().join("codex");
        let source = claude_dir.join("skills").join("publish-fixture");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("SKILL.md"),
            "---\nname: publish-fixture\ndescription: one\n---\n",
        )
        .unwrap();
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", &claude_dir);
        std::env::set_var("CODEX_HOME", &codex_dir);
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |id: u64, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "skill-publish",
                    "grant_id": &operate.summary.grant_id,
                    "secret": &operate.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let conflict = request(
            0,
            json!({
                "skill": "publish-fixture",
                "from": "claude",
                "to": "codex",
                "path": &claude_dir.join("skills").join("other-fixture")
            }),
        );
        let first = request(
            1,
            json!({
                "skill": "publish-fixture",
                "from": "claude",
                "to": "codex",
                "path": &source
            }),
        );
        let again = request(
            2,
            json!({
                "skill": "publish-fixture",
                "from": "claude",
                "to": "codex",
                "path": &source
            }),
        );
        std::fs::write(
            source.join("SKILL.md"),
            "---\nname: publish-fixture\ndescription: two\n---\n",
        )
        .unwrap();
        let bad_replace = request(
            3,
            json!({"skill": "publish-fixture", "from": "claude", "to": "codex", "replace": "yes"}),
        );
        let replaced = request(
            4,
            json!({
                "skill": "publish-fixture",
                "from": "claude",
                "to": "codex",
                "replace": true,
                "path": &source
            }),
        );
        let installed = std::fs::read_to_string(
            codex_dir
                .join("skills")
                .join("publish-fixture")
                .join("SKILL.md"),
        )
        .unwrap();
        let leftovers = std::fs::read_dir(codex_dir.join("skills"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".baton-"))
            .collect::<Vec<_>>();
        for (name, value) in previous {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }

        assert_eq!(conflict["error"]["code"], "conflict", "{conflict}");
        assert_eq!(first["result"]["published"], true, "{first}");
        assert_eq!(again["result"]["already_published"], true, "{again}");
        assert_eq!(bad_replace["error"]["code"], "malformed_line");
        assert_eq!(replaced["ok"], true, "{replaced}");
        assert_eq!(replaced["result"]["updated"], true);
        assert_eq!(replaced["result"]["published"], false);
        assert!(installed.contains("two"), "{installed}");
        assert!(
            leftovers.is_empty(),
            "replace left temp dirs: {leftovers:?}"
        );
        let audit = store.list_audit_events(20).unwrap();
        assert_eq!(
            audit
                .iter()
                .filter(|event| event.action == "skill.publish")
                .count(),
            3
        );
    }

    #[cfg(unix)]
    #[test]
    fn project_choice_create_and_list_round_trip() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let target = work.path().join("new-project");
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let preview = request(
            &read,
            1,
            "project-choice",
            json!({"input": target.to_string_lossy()}),
        );
        assert_eq!(preview["ok"], true, "{preview}");
        assert_eq!(preview["result"]["will_create"], true, "{preview}");
        assert_eq!(preview["result"]["exists"], false, "{preview}");
        assert_eq!(preview["result"]["name"], "new-project", "{preview}");

        let refused = request(
            &read,
            2,
            "project-create",
            json!({"input": target.to_string_lossy()}),
        );
        assert_eq!(refused["error"]["code"], "not_permitted", "{refused}");

        let traversal = request(&operate, 3, "project-create", json!({"input": "../escape"}));
        assert_eq!(traversal["error"]["code"], "invalid_project", "{traversal}");
        assert!(!work.path().parent().unwrap().join("escape").exists());

        let file = work.path().join("plain.txt");
        std::fs::write(&file, "x").unwrap();
        let file_refused = request(
            &operate,
            4,
            "project-choice",
            json!({"input": file.to_string_lossy()}),
        );
        assert_eq!(
            file_refused["error"]["code"], "invalid_project",
            "{file_refused}"
        );

        let created = request(
            &operate,
            5,
            "project-create",
            json!({"input": target.to_string_lossy()}),
        );
        assert_eq!(created["ok"], true, "{created}");
        assert_eq!(created["result"]["created"], true, "{created}");
        assert_eq!(created["result"]["registered"], true, "{created}");
        assert!(target.is_dir());

        let again = request(
            &operate,
            6,
            "project-create",
            json!({"input": target.to_string_lossy()}),
        );
        assert_eq!(again["ok"], true, "{again}");
        assert_eq!(again["result"]["created"], false, "{again}");

        let listed = request(&read, 7, "project-list", json!({}));
        assert_eq!(listed["ok"], true, "{listed}");
        let roots: Vec<&str> = listed["result"]["projects"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|project| project["root"].as_str())
            .collect();
        assert!(
            roots.contains(&created["result"]["path"].as_str().unwrap()),
            "{listed}"
        );
        assert!(store
            .list_audit_events(20)
            .unwrap()
            .iter()
            .any(|event| event.action == "project.create"));
    }

    #[test]
    fn project_scratch_creates_a_private_reused_workspace() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let first = scratch_project_response(&store, None, &grant.summary, json!(1), home.path());
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["result"]["created"], true, "{first}");
        assert_eq!(first["result"]["registered"], true, "{first}");
        let scratch = std::fs::canonicalize(home.path().join("scratch")).unwrap();
        assert_eq!(first["result"]["path"], scratch.to_string_lossy().as_ref());
        assert!(scratch.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&scratch).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        let again = scratch_project_response(&store, None, &grant.summary, json!(2), home.path());
        assert_eq!(again["ok"], true, "{again}");
        assert_eq!(again["result"]["created"], false, "{again}");
        let events = store.list_audit_events(20).unwrap();
        assert!(events
            .iter()
            .any(|event| event.action == "project.create" && event.result == "ok"));
    }

    #[cfg(unix)]
    #[test]
    fn project_pick_folder_starts_polls_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("BATON_FOLDER_PICKER_COMMAND");
        std::env::set_var(
            "BATON_FOLDER_PICKER_COMMAND",
            "printf '/tmp/baton-picked-folder\\n'",
        );
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(&read, 1, "project-pick-folder", json!({}));
        let started = request(&operate, 2, "project-pick-folder", json!({}));
        let pick_id = started["result"]["pick_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let outcome = loop {
            let polled = request(&read, 3, "project-pick-status", json!({"pick_id": pick_id}));
            if polled["result"]["state"] != "pending" || std::time::Instant::now() >= deadline {
                break polled;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let unknown = request(
            &read,
            4,
            "project-pick-status",
            json!({"pick_id": "pick-nope"}),
        );
        match previous {
            Some(value) => std::env::set_var("BATON_FOLDER_PICKER_COMMAND", value),
            None => std::env::remove_var("BATON_FOLDER_PICKER_COMMAND"),
        }

        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        assert_eq!(started["ok"], true, "{started}");
        assert_eq!(outcome["result"]["state"], "done", "{outcome}");
        assert_eq!(outcome["result"]["path"], "/tmp/baton-picked-folder");
        assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
        assert!(store
            .list_audit_events(20)
            .unwrap()
            .iter()
            .any(|event| event.action == "folder.pick"));
    }

    #[cfg(unix)]
    #[test]
    fn openbrowser_ensure_configures_missing_mcp_targets_only() {
        use crate::grants::{mint, GrantRequest, Scope};

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous = [
            ("CLAUDE_CONFIG_DIR", std::env::var_os("CLAUDE_CONFIG_DIR")),
            ("CODEX_HOME", std::env::var_os("CODEX_HOME")),
            ("XDG_CONFIG_HOME", std::env::var_os("XDG_CONFIG_HOME")),
            (
                "BATON_OPENBROWSER_INSTALL_COMMAND",
                std::env::var_os("BATON_OPENBROWSER_INSTALL_COMMAND"),
            ),
        ];
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let codex = root.path().join("codex");
        let xdg = root.path().join("xdg");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::set_permissions(
            root.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", &claude);
        std::env::set_var("CODEX_HOME", &codex);
        std::env::set_var("XDG_CONFIG_HOME", &xdg);
        std::env::set_var("BATON_OPENBROWSER_INSTALL_COMMAND", "true");
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let call = |id: u64| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "openbrowser-ensure",
                    "grant_id": &operate.summary.grant_id,
                    "secret": &operate.secret,
                    "args": {"cwd": root.path().to_string_lossy(), "targets": ["claude_global", "codex", "opencode"]},
                })
                .to_string(),
                None,
                &pty,
            )
        };
        let first = call(1);
        let claude_state = std::fs::read_to_string(claude.join(".claude.json")).unwrap();
        let codex_toml = std::fs::read_to_string(codex.join("config.toml")).unwrap();
        let opencode = std::fs::read_to_string(xdg.join("opencode/opencode.json")).unwrap();
        let second = call(2);
        for (name, value) in previous {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }

        assert_eq!(first["ok"], true, "{first}");
        let actions: Vec<&str> = first["result"]["mcp"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["action"].as_str())
            .collect();
        assert_eq!(
            actions,
            ["configured", "configured", "configured"],
            "{first}"
        );
        assert!(claude_state.contains("openbrowser-ai"), "{claude_state}");
        assert!(codex_toml.contains("openbrowser"), "{codex_toml}");
        assert!(opencode.contains("openbrowser-ai"), "{opencode}");
        let second_actions: Vec<&str> = second["result"]["mcp"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["action"].as_str())
            .collect();
        assert_eq!(
            second_actions,
            ["present", "present", "present"],
            "{second}"
        );
        assert!(store
            .list_audit_events(20)
            .unwrap()
            .iter()
            .any(|event| event.action == "openbrowser.install"));
    }

    #[cfg(unix)]
    #[test]
    fn thread_archive_requires_operate_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(&read, 1, "thread-archive", json!({"thread": &thread.id}));
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, "thread-archive", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let unknown = request(&operate, 3, "thread-archive", json!({"thread": "missing"}));
        assert_eq!(unknown["error"]["code"], "not_found");

        let archived = request(&operate, 4, "thread-archive", json!({"thread": &thread.id}));
        assert_eq!(archived["ok"], true, "{archived}");
        assert_eq!(archived["result"]["thread"]["archived"], true);
        assert_eq!(archived["result"]["changed"], true);
        let again = request(&operate, 5, "thread-archive", json!({"thread": &thread.id}));
        assert_eq!(again["result"]["changed"], false);
        let unarchived = request(
            &operate,
            6,
            "thread-unarchive",
            json!({"thread": &thread.id}),
        );
        assert_eq!(unarchived["result"]["thread"]["archived"], false);
        assert_eq!(unarchived["result"]["changed"], true);

        let audit = store.list_audit_events(20).unwrap();
        assert!(audit.iter().any(|event| event.action == "thread.archive"
            && event.thread_id.as_deref() == Some(&thread.id)));
        assert!(audit.iter().any(|event| event.action == "thread.unarchive"
            && event.thread_id.as_deref() == Some(&thread.id)));
    }

    #[cfg(unix)]
    #[test]
    fn thread_delete_requires_operate_and_audits() {
        use crate::store::NewThread;

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let side = scheduled_thread(&store, work.path());
        store.mark_side_chat(&side.id, &thread.id).unwrap();
        let outside_thread = store
            .create_thread(NewThread {
                title: "outside".into(),
                cwd: outside.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let mut scoped_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        scoped_request.project_allowlist = vec![work.path().to_string_lossy().to_string()];
        let scoped = mint(&store, home.path(), &scoped_request).unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(&read, 1, "thread-delete", json!({"thread": &thread.id}));
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        let missing = request(&operate, 2, "thread-delete", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line", "{missing}");
        let unknown = request(&operate, 3, "thread-delete", json!({"thread": "missing"}));
        assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
        let outside_reply = request(
            &scoped,
            4,
            "thread-delete",
            json!({"thread": &outside_thread.id}),
        );
        assert_eq!(
            outside_reply["error"]["code"], "not_permitted",
            "{outside_reply}"
        );
        assert!(store.get_thread(&outside_thread.id).unwrap().is_some());

        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        let busy = request(&operate, 5, "thread-delete", json!({"thread": &thread.id}));
        assert_eq!(busy["error"]["code"], "conflict", "{busy}");
        assert_eq!(
            busy["error"]["message"], "cannot delete thread: a turn is running",
            "{busy}"
        );
        assert!(store.get_thread(&thread.id).unwrap().is_some());
        assert_eq!(
            store
                .list_audit_events(20)
                .unwrap()
                .iter()
                .filter(|event| event.action == "thread.delete")
                .count(),
            0,
            "refused deletes record no audit row"
        );
        store
            .finish_turn_record(&thread.id, 1, crate::types::TurnPhase::Completed, None)
            .unwrap();

        let deleted = request(&operate, 6, "thread-delete", json!({"thread": &thread.id}));
        assert_eq!(deleted["ok"], true, "{deleted}");
        assert_eq!(deleted["result"]["thread_id"], thread.id);
        assert_eq!(deleted["result"]["deleted"], true);
        let deleted_ids: Vec<&str> = deleted["result"]["deleted_threads"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(deleted_ids.contains(&thread.id.as_str()), "{deleted}");
        assert!(deleted_ids.contains(&side.id.as_str()), "{deleted}");
        assert!(store.get_thread(&thread.id).unwrap().is_none());
        assert!(store.get_thread(&side.id).unwrap().is_none());

        let again = request(&operate, 7, "thread-delete", json!({"thread": &thread.id}));
        assert_eq!(again["error"]["code"], "not_found", "{again}");
        let events: Vec<_> = store
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "thread.delete")
            .collect();
        assert_eq!(events.len(), 1, "a deleted thread writes one audit row");
        assert_eq!(events[0].scope, "operate");
        assert_eq!(events[0].confirmation, "socket_grant");
        assert_eq!(events[0].thread_id.as_deref(), Some(thread.id.as_str()));
        assert_eq!(events[0].result, "ok");
    }

    #[cfg(unix)]
    #[test]
    fn thread_permission_respects_the_grant_ceiling_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};
        use crate::types::PermissionMode;

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let mut accept_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        accept_request.permission_ceiling = PermissionMode::AcceptEdits;
        let accept = mint(&store, home.path(), &accept_request).unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(
            &read,
            1,
            "thread-permission",
            json!({"thread": &thread.id, "mode": "plan"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, "thread-permission", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let bad_mode = request(
            &operate,
            3,
            "thread-permission",
            json!({"thread": &thread.id, "mode": "yolo"}),
        );
        assert_eq!(bad_mode["error"]["code"], "malformed_line");
        let unknown = request(
            &operate,
            4,
            "thread-permission",
            json!({"thread": "missing", "mode": "plan"}),
        );
        assert_eq!(unknown["error"]["code"], "not_found");
        let above = request(
            &operate,
            5,
            "thread-permission",
            json!({"thread": &thread.id, "mode": "acceptEdits"}),
        );
        assert_eq!(above["error"]["code"], "ceiling");

        let plan = request(
            &operate,
            6,
            "thread-permission",
            json!({"thread": &thread.id, "mode": "plan"}),
        );
        assert_eq!(plan["ok"], true, "{plan}");
        assert_eq!(plan["result"]["thread"]["permission_mode"], "plan");
        assert_eq!(plan["result"]["changed"], true);
        let again = request(
            &operate,
            7,
            "thread-permission",
            json!({"thread": &thread.id, "mode": "plan"}),
        );
        assert_eq!(again["result"]["changed"], false);

        let status = request(&operate, 8, "status", json!({}));
        assert_eq!(status["result"]["permission_ceiling"], "default");
        assert!(status["result"]["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope == "operate"));
        let listed = request(&operate, 9, "threads", json!({}));
        let row = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == thread.id.as_str())
            .expect("thread row");
        assert_eq!(row["permission_mode"], "plan");

        let created = request(
            &operate,
            10,
            "thread-create",
            json!({
                "cwd": work.path().to_string_lossy(),
                "provider": "codex",
                "permission_mode": "plan",
            }),
        );
        assert_eq!(created["ok"], true, "{created}");
        assert_eq!(created["result"]["thread"]["permission_mode"], "plan");
        let refused = request(
            &operate,
            11,
            "thread-create",
            json!({
                "cwd": work.path().to_string_lossy(),
                "provider": "codex",
                "permission_mode": "bypassPermissions",
            }),
        );
        assert_eq!(refused["error"]["code"], "ceiling");

        let audit = store.list_audit_events(40).unwrap();
        assert!(audit.iter().any(|event| event.action == "thread.permission"
            && event.thread_id.as_deref() == Some(&thread.id)));

        let accepted = request(
            &accept,
            12,
            "thread-permission",
            json!({"thread": &thread.id, "mode": "acceptEdits"}),
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert_eq!(
            accepted["result"]["thread"]["permission_mode"],
            "acceptEdits"
        );
    }

    #[cfg(unix)]
    #[test]
    fn thread_goal_sets_pauses_resumes_and_clears_with_clock_and_audit() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };
        let stamp = |value: &Value| {
            chrono::DateTime::parse_from_rfc3339(value.as_str().expect("timestamp"))
                .unwrap()
                .with_timezone(&chrono::Utc)
        };

        let denied = request(
            &read,
            1,
            "thread-goal",
            json!({"thread": &thread.id, "action": "set", "goal": "ship it"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, "thread-goal", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let bad_action = request(
            &operate,
            3,
            "thread-goal",
            json!({"thread": &thread.id, "action": "reset", "goal": "ship it"}),
        );
        assert_eq!(bad_action["error"]["code"], "malformed_line");
        let missing_goal = request(
            &operate,
            4,
            "thread-goal",
            json!({"thread": &thread.id, "action": "set"}),
        );
        assert_eq!(missing_goal["error"]["code"], "malformed_line");
        let blank_goal = request(
            &operate,
            5,
            "thread-goal",
            json!({"thread": &thread.id, "action": "set", "goal": "   "}),
        );
        assert_eq!(blank_goal["error"]["code"], "malformed_line");
        let long_goal = request(
            &operate,
            6,
            "thread-goal",
            json!({
                "thread": &thread.id,
                "action": "set",
                "goal": "x".repeat(super::MAX_GOAL_CHARS + 1),
            }),
        );
        assert_eq!(long_goal["error"]["code"], "malformed_line");
        let multiline_goal = request(
            &operate,
            22,
            "thread-goal",
            json!({"thread": &thread.id, "action": "set", "goal": "ship\nnow"}),
        );
        assert_eq!(multiline_goal["error"]["code"], "malformed_line");
        assert!(multiline_goal["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("single line")));
        let unknown = request(
            &operate,
            7,
            "thread-goal",
            json!({"thread": "missing", "action": "set", "goal": "ship it"}),
        );
        assert_eq!(unknown["error"]["code"], "not_found");
        let pause_empty = request(
            &operate,
            8,
            "thread-goal",
            json!({"thread": &thread.id, "action": "pause"}),
        );
        assert_eq!(pause_empty["error"]["code"], "conflict");
        let resume_empty = request(
            &operate,
            9,
            "thread-goal",
            json!({"thread": &thread.id, "action": "resume"}),
        );
        assert_eq!(resume_empty["error"]["code"], "conflict");

        let set = request(
            &operate,
            10,
            "thread-goal",
            json!({"thread": &thread.id, "action": "set", "goal": "  ship the release  "}),
        );
        assert_eq!(set["ok"], true, "{set}");
        assert_eq!(set["result"]["thread"]["goal"], "ship the release");
        assert_eq!(set["result"]["thread"]["goal_paused"], false);
        assert_eq!(set["result"]["thread"]["goal_status"], "active");
        assert_eq!(set["result"]["changed"], true);
        let started = stamp(&set["result"]["thread"]["goal_started_at"]);
        assert!(set["result"]["thread"]["goal_paused_at"].is_null());

        let unchanged = request(
            &operate,
            11,
            "thread-goal",
            json!({"thread": &thread.id, "action": "set", "goal": "ship the release"}),
        );
        assert_eq!(unchanged["result"]["changed"], false);
        assert_eq!(
            unchanged["result"]["thread"]["goal_started_at"],
            set["result"]["thread"]["goal_started_at"]
        );
        let stale = request(
            &operate,
            19,
            "thread-goal",
            json!({
                "thread": &thread.id,
                "action": "pause",
                "expected_goal": "an older objective",
                "expected_goal_paused": false,
                "expected_goal_started_at": set["result"]["thread"]["goal_started_at"],
                "expected_goal_paused_at": null,
            }),
        );
        assert_eq!(stale["error"]["code"], "conflict");
        assert!(stale["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("goal changed")));
        let bad_expected = request(
            &operate,
            23,
            "thread-goal",
            json!({"thread": &thread.id, "action": "pause", "expected_goal": 7}),
        );
        assert_eq!(bad_expected["error"]["code"], "malformed_line");

        let listed = request(&operate, 12, "threads", json!({}));
        let row = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == thread.id.as_str())
            .expect("thread row");
        assert_eq!(row["goal"], "ship the release");
        assert_eq!(row["goal_paused"], false);
        assert_eq!(row["goal_status"], "active");
        assert_eq!(
            row["goal_started_at"],
            set["result"]["thread"]["goal_started_at"]
        );

        std::thread::sleep(std::time::Duration::from_millis(30));
        let paused = request(
            &operate,
            13,
            "thread-goal",
            json!({
                "thread": &thread.id,
                "action": "pause",
                "expected_goal": "ship the release",
                "expected_goal_paused": false,
                "expected_goal_started_at": set["result"]["thread"]["goal_started_at"],
                "expected_goal_paused_at": null,
            }),
        );
        assert_eq!(paused["ok"], true, "{paused}");
        assert_eq!(paused["result"]["thread"]["goal_paused"], true);
        assert_eq!(paused["result"]["thread"]["goal_status"], "paused");
        assert_eq!(paused["result"]["changed"], true);
        let paused_at = stamp(&paused["result"]["thread"]["goal_paused_at"]);
        assert!(paused_at > started);
        assert_eq!(
            paused["result"]["thread"]["goal_started_at"],
            set["result"]["thread"]["goal_started_at"]
        );
        let paused_again = request(
            &operate,
            14,
            "thread-goal",
            json!({"thread": &thread.id, "action": "pause"}),
        );
        assert_eq!(paused_again["result"]["changed"], false);
        assert_eq!(
            paused_again["result"]["thread"]["goal_paused_at"],
            paused["result"]["thread"]["goal_paused_at"]
        );

        std::thread::sleep(std::time::Duration::from_millis(30));
        let resumed = request(
            &operate,
            15,
            "thread-goal",
            json!({"thread": &thread.id, "action": "resume"}),
        );
        assert_eq!(resumed["ok"], true, "{resumed}");
        assert_eq!(resumed["result"]["thread"]["goal_paused"], false);
        assert_eq!(resumed["result"]["thread"]["goal_status"], "active");
        assert_eq!(resumed["result"]["changed"], true);
        let shifted = stamp(&resumed["result"]["thread"]["goal_started_at"]);
        assert!(shifted > started, "{shifted} {started}");
        assert!(resumed["result"]["thread"]["goal_paused_at"].is_null());
        let resumed_again = request(
            &operate,
            16,
            "thread-goal",
            json!({"thread": &thread.id, "action": "resume"}),
        );
        assert_eq!(resumed_again["result"]["changed"], false);
        assert_eq!(
            resumed_again["result"]["thread"]["goal_started_at"],
            resumed["result"]["thread"]["goal_started_at"]
        );

        let cleared = request(
            &operate,
            17,
            "thread-goal",
            json!({"thread": &thread.id, "action": "clear"}),
        );
        assert_eq!(cleared["ok"], true, "{cleared}");
        assert!(cleared["result"]["thread"]["goal"].is_null());
        assert_eq!(cleared["result"]["thread"]["goal_status"], "active");
        assert!(cleared["result"]["thread"]["goal_started_at"].is_null());
        assert!(cleared["result"]["thread"]["goal_paused_at"].is_null());
        assert_eq!(cleared["result"]["changed"], true);
        let cleared_again = request(
            &operate,
            18,
            "thread-goal",
            json!({"thread": &thread.id, "action": "clear"}),
        );
        assert_eq!(cleared_again["result"]["changed"], false);

        let audit = store.list_audit_events(40).unwrap();
        let goal_events: Vec<_> = audit
            .iter()
            .filter(|event| {
                event.action == "thread.goal" && event.thread_id.as_deref() == Some(&thread.id)
            })
            .collect();
        assert_eq!(goal_events.len(), 4, "{goal_events:?}");

        let elevated = scheduled_thread(&store, work.path());
        store
            .set_thread_permission_mode(&elevated.id, crate::types::PermissionMode::AcceptEdits)
            .unwrap();
        let above_ceiling = request(
            &operate,
            20,
            "thread-goal",
            json!({"thread": &elevated.id, "action": "set", "goal": "ship it"}),
        );
        assert_eq!(above_ceiling["error"]["code"], "ceiling");
        let mut accept_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        accept_request.permission_ceiling = crate::types::PermissionMode::AcceptEdits;
        let accept = mint(&store, home.path(), &accept_request).unwrap();
        let allowed = request(
            &accept,
            21,
            "thread-goal",
            json!({"thread": &elevated.id, "action": "set", "goal": "ship it"}),
        );
        assert_eq!(allowed["ok"], true, "{allowed}");
        let audit = store.list_audit_events(40).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "thread.goal"
                && event.thread_id.as_deref() == Some(elevated.id.as_str())
        }));
    }

    #[cfg(unix)]
    #[test]
    fn thread_goal_tracks_a_provider_status_and_resumes_it() {
        use crate::grants::{mint, GrantRequest, Scope};
        use crate::types::GoalStatus;

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &operate.summary.grant_id,
                    "secret": &operate.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        store
            .set_thread_goal_status(&thread.id, Some("ship it"), GoalStatus::Blocked)
            .unwrap();
        let blocked = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(blocked.goal_status, GoalStatus::Blocked);
        assert!(!blocked.goal_paused);
        assert!(
            blocked.goal_paused_at.is_some(),
            "blocked freezes the clock"
        );
        assert_eq!(
            goal_prefixed_text(&blocked, "next"),
            "next",
            "a blocked goal is not injected"
        );

        let listed = request(30, "threads", json!({}));
        let row = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == thread.id.as_str())
            .expect("thread row");
        assert_eq!(row["goal_status"], "blocked");
        assert_eq!(row["goal_paused"], false);

        let stale = request(
            31,
            "thread-goal",
            json!({
                "thread": &thread.id,
                "action": "pause",
                "expected_goal_status": "active",
            }),
        );
        assert_eq!(stale["error"]["code"], "conflict");
        let malformed = request(
            32,
            "thread-goal",
            json!({
                "thread": &thread.id,
                "action": "pause",
                "expected_goal_status": 7,
            }),
        );
        assert_eq!(malformed["error"]["code"], "malformed_line");

        let resumed = request(
            33,
            "thread-goal",
            json!({
                "thread": &thread.id,
                "action": "resume",
                "expected_goal_status": "blocked",
            }),
        );
        assert_eq!(resumed["ok"], true, "{resumed}");
        assert_eq!(resumed["result"]["thread"]["goal_status"], "active");
        assert_eq!(resumed["result"]["thread"]["goal_paused"], false);
        assert!(resumed["result"]["thread"]["goal_paused_at"].is_null());
        let active = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(active.goal_status, GoalStatus::Active);
        assert_eq!(goal_prefixed_text(&active, "next"), "[goal: ship it]\nnext");

        let configured = request(34, "thread-config", json!({"thread": &thread.id}));
        assert_eq!(configured["result"]["thread"]["goal_status"], "active");

        // The goal update transaction returns the stored check fields, so a
        // pause does not depend on a follow-up read that could fail.
        store
            .record_thread_goal_check(&thread.id, "ship it", "coverage is low")
            .unwrap();
        let paused = request(
            35,
            "thread-goal",
            json!({"thread": &thread.id, "action": "pause"}),
        );
        assert_eq!(paused["ok"], true, "{paused}");
        assert_eq!(paused["result"]["thread"]["goal_status"], "paused");
        assert_eq!(paused["result"]["thread"]["goal_checks"], 1);
        assert_eq!(
            paused["result"]["thread"]["goal_last_check"],
            "coverage is low"
        );
    }

    #[cfg(unix)]
    #[test]
    fn headless_engine_persists_a_provider_goal_status() {
        use crate::types::{GoalStatus, ProviderKey};
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let server = work.path().join("fake-acp.py");
        std::fs::write(
            &server,
            r#"#!/usr/bin/env python3
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    ident = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": ident, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": ident, "result": {"sessionId": "goal-session"}})
    elif method in ("session/resume", "session/load", "session/set_model", "session/set_mode", "session/set_config_option"):
        send({"jsonrpc": "2.0", "id": ident, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "goal-session",
            "update": {"sessionUpdate": "goal_updated", "goal_id": "goal-1",
                       "objective": "ship it", "status": "complete"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "goal-session",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "done"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "goal-session",
            "update": {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"}}})
        send({"jsonrpc": "2.0", "id": ident, "result": {"stopReason": "end_turn"}})
"#,
        )
        .unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            home.path().join("config.json"),
            format!(
                r#"{{"agents":{{"goal-agent":{{"command":"{}","model":"fake-1"}}}}}}"#,
                server.display()
            ),
        )
        .unwrap();
        let store = Arc::new(Mutex::new(
            BatonStore::open(&home.path().join("baton.sqlite")).unwrap(),
        ));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "headless goal".into(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: Some(ProviderKey::from_stored("goal-agent")),
                current_provider: ProviderId::Codex,
                current_model: Some("fake-1".into()),
            })
            .unwrap();
        let (link, engine) = start_engine(store.clone(), home.path(), work.path());
        assert!(link
            .sender
            .send(crate::runtime::EngineCommand::Submit {
                thread_id: thread.id.clone(),
                text: "hello".into(),
                display_text: None,
                permission_mode: crate::types::PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .is_ok());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut persisted = None;
        while std::time::Instant::now() < deadline {
            let row = store
                .lock()
                .unwrap()
                .get_thread(&thread.id)
                .unwrap()
                .unwrap();
            if row.goal_status == GoalStatus::Complete {
                persisted = Some(row);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = link.sender.send(crate::runtime::EngineCommand::Quit);
        let _ = engine.join();
        let row = persisted.expect("the headless host persists a provider goal status");
        assert_eq!(row.goal.as_deref(), Some("ship it"));
        assert!(!row.goal_paused);
        assert!(
            row.goal_paused_at.is_some(),
            "complete freezes the goal clock"
        );
        assert_eq!(goal_prefixed_text(&row, "next"), "next");
    }

    #[test]
    fn browser_submit_prefixes_an_active_goal_and_skips_a_paused_goal() {
        use crate::types::GoalStatus;
        let (_dir, store) = claimed_store();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        assert_eq!(goal_prefixed_text(&thread, "next"), "next");
        store
            .set_thread_goal(&thread.id, Some("ship it"), false)
            .unwrap();
        let active = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(goal_prefixed_text(&active, "next"), "[goal: ship it]\nnext");
        store
            .set_thread_goal(&thread.id, Some("ship it"), true)
            .unwrap();
        let paused = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(goal_prefixed_text(&paused, "next"), "next");
        for status in [
            GoalStatus::Blocked,
            GoalStatus::UsageLimited,
            GoalStatus::BudgetLimited,
            GoalStatus::Complete,
        ] {
            store
                .set_thread_goal_status(&thread.id, Some("ship it"), status)
                .unwrap();
            let row = store.get_thread(&thread.id).unwrap().unwrap();
            assert_eq!(
                goal_prefixed_text(&row, "next"),
                "next",
                "{status} must not inject the goal"
            );
        }
        let error = store
            .set_thread_goal(&thread.id, Some("two\nlines"), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("single line"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn attach_stage_writes_an_upload_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "attach-stage",
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(&read, 1, json!({"name": "notes.txt", "data": "aGVsbG8="}));
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, json!({"name": "notes.txt"}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let bad_name = request(
            &operate,
            3,
            json!({"name": "../escape.txt", "data": "aGVsbG8="}),
        );
        assert_eq!(bad_name["error"]["code"], "malformed_line");
        let bad_data = request(&operate, 4, json!({"name": "notes.txt", "data": "%%%"}));
        assert_eq!(bad_data["error"]["code"], "malformed_line");

        let staged = request(
            &operate,
            5,
            json!({"name": "report.pdf", "data": "aGVsbG8="}),
        );
        assert_eq!(staged["ok"], true, "{staged}");
        assert_eq!(staged["result"]["name"], "report.pdf");
        assert_eq!(staged["result"]["kind"], "file");
        assert_eq!(staged["result"]["bytes"], 5);
        let path = staged["result"]["path"].as_str().expect("staged path");
        assert!(path.contains("/attachments/upload-"), "{path}");
        assert_eq!(std::fs::read(path).unwrap(), b"hello");

        let image = request(&operate, 6, json!({"name": "shot.PNG", "data": "cG5n"}));
        assert_eq!(image["ok"], true, "{image}");
        assert_eq!(image["result"]["kind"], "image");
        assert_eq!(image["result"]["name"], "shot.png");

        let audit = store.list_audit_events(20).unwrap();
        assert_eq!(
            audit
                .iter()
                .filter(|event| event.action == "attachment.stage")
                .count(),
            2
        );
    }

    #[cfg(unix)]
    #[test]
    fn tasks_list_and_start_create_a_worktree_thread_and_audit() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::os::unix::fs::PermissionsExt;

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "task@example.com"]);
        git(&["config", "user.name", "task"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("README.md"), "# task\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/example/repo.git",
        ]);
        let gh = repo.path().join("fake-gh");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo","url":"https://github.com/example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
  printf '%s\n' '[{"number":12,"title":"Fix the parser","url":"https://github.com/example/repo/issues/12","body":"The parser drops tokens.","state":"OPEN","labels":[{"name":"bug"}]}]'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
  printf '%s\n' '{"number":12,"title":"Fix the parser","url":"https://github.com/example/repo/issues/12","body":"The parser drops tokens.","state":"OPEN","labels":[{"name":"bug"}]}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  case " $* " in *" --repo github.com/example/repo "*) ;; *) exit 1 ;; esac
  printf '%s\n' '[{"number":34,"title":"Wire PR tab","url":"https://github.com/example/repo/pull/34","state":"OPEN","isDraft":false,"reviewDecision":"APPROVED","reviewRequests":[],"latestReviews":[{"author":{"login":"maya"},"state":"APPROVED"}],"mergeStateStatus":"CLEAN","mergeable":"MERGEABLE","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}],"updatedAt":"2026-12-25T00:00:00Z"}]'
  exit 0
fi
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };
        let cwd = repo.path().to_string_lossy().to_string();

        std::env::set_var("BATON_GH_BIN", &gh);
        let listed = request(&read, 1, "tasks-list", json!({"cwd": cwd}));
        std::env::remove_var("BATON_GH_BIN");
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["repo"], "example/repo");
        assert_eq!(listed["result"]["forge"], "github");
        assert_eq!(listed["result"]["issues"][0]["number"], 12);
        assert_eq!(listed["result"]["issues"][0]["labels"][0], "bug");
        assert_eq!(listed["result"]["pull_requests"][0]["number"], 34);
        assert_eq!(listed["result"]["pull_requests"][0]["review"], "approved");
        assert_eq!(listed["result"]["pull_requests"][0]["reviewers"][0], "maya");
        assert_eq!(listed["result"]["pull_requests"][0]["checks"], "passing");
        assert_eq!(listed["result"]["pull_requests"][0]["merge"], "ready");
        assert!(listed["result"]["pull_requests_error"].is_null());
        assert!(listed["result"]["linear"].as_array().unwrap().is_empty());

        let missing_cwd = request(&read, 2, "tasks-list", json!({"cwd": "/no/such/dir"}));
        assert_eq!(missing_cwd["error"]["code"], "wrong_project");
        let denied = request(
            &read,
            3,
            "task-start",
            json!({"cwd": cwd, "provider": "codex", "number": 12}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(
            &operate,
            4,
            "task-start",
            json!({"cwd": cwd, "provider": "codex"}),
        );
        assert_eq!(missing["error"]["code"], "malformed_line");
        let unknown = request(
            &operate,
            5,
            "task-start",
            json!({"cwd": cwd, "provider": "codex", "number": 99}),
        );
        assert_eq!(unknown["error"]["code"], "not_found");

        std::env::set_var("BATON_GH_BIN", &gh);
        let started = request(
            &operate,
            6,
            "task-start",
            json!({"cwd": cwd, "provider": "codex", "number": 12, "effort": "high"}),
        );
        std::env::remove_var("BATON_GH_BIN");
        assert_eq!(started["ok"], true, "{started}");
        assert_eq!(started["result"]["thread"]["title"], "#12 Fix the parser");
        assert!(
            started["result"]["branch"]
                .as_str()
                .unwrap()
                .ends_with("/issue-12"),
            "{started}"
        );
        assert!(started["result"]["prompt"]
            .as_str()
            .unwrap()
            .contains("Work on issue #12"));
        assert!(started["result"]["thread"]["cwd"]
            .as_str()
            .unwrap()
            .contains("/worktrees/"));
        assert_eq!(started["result"]["thread"]["effort"], "high");
        assert_eq!(started["result"]["thread"]["provider"], "codex");
        let thread_id = started["result"]["thread"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let audit = store.list_audit_events(20).unwrap();
        assert!(audit.iter().any(|event| event.action == "task.start"
            && event.thread_id.as_deref() == Some(thread_id.as_str())));
    }

    #[cfg(unix)]
    #[test]
    fn schedule_trigger_runs_now_and_records_a_run() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let schedule = store
            .add_schedule(
                &thread.id,
                "check the tests",
                "*/15 * * * *",
                &due_expression(),
            )
            .unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                Some(&pool),
                &pty,
            )
        };

        let denied = request(&read, 1, "schedule-trigger", json!({"id": &schedule.id}));
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, "schedule-trigger", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let unknown = request(&operate, 3, "schedule-trigger", json!({"id": "missing"}));
        assert_eq!(unknown["error"]["code"], "not_found");

        let triggered = request(&operate, 4, "schedule-trigger", json!({"id": &schedule.id}));
        assert_eq!(triggered["ok"], true, "{triggered}");
        assert_eq!(triggered["result"]["accepted"], true);
        assert_eq!(triggered["result"]["run"]["trigger"], "manual");
        assert_eq!(triggered["result"]["run"]["status"], "submitted");
        assert_eq!(
            triggered["result"]["schedule"]["last_run"]["id"],
            triggered["result"]["run"]["id"]
        );
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit {
                thread_id,
                text,
                automatic,
                ..
            }) => {
                assert_eq!(thread_id, thread.id);
                assert_eq!(text, "check the tests");
                assert!(automatic, "a manual schedule trigger is not a human prompt");
            }
            other => panic!("expected a manual schedule submit, got {:?}", other.is_ok()),
        }
        let runs = request(&read, 5, "schedule-runs", json!({"schedule": &schedule.id}));
        assert_eq!(runs["ok"], true, "{runs}");
        assert_eq!(runs["result"]["runs"].as_array().unwrap().len(), 1);
        assert_eq!(runs["result"]["runs"][0]["trigger"], "manual");
        let listed = request(&read, 6, "schedule-list", json!({}));
        assert_eq!(
            listed["result"]["schedules"][0]["last_run"]["status"],
            "submitted"
        );
        let audit = store.list_audit_events(20).unwrap();
        assert!(audit.iter().any(|event| event.action == "schedule.trigger"
            && event.actor == operate.summary.grant_id
            && event.target.as_deref() == Some(schedule.id.as_str())
            && event.thread_id.as_deref() == Some(thread.id.as_str())));

        store.archive_thread(&thread.id).unwrap();
        let archived = request(&operate, 7, "schedule-trigger", json!({"id": &schedule.id}));
        assert_eq!(archived["error"]["code"], "conflict");
    }

    #[cfg(unix)]
    #[test]
    fn review_notes_anchor_to_the_latest_diff_and_send() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let diff = "diff --git a/demo.txt b/demo.txt\n--- a/demo.txt\n+++ b/demo.txt\n@@ -1,2 +1,2 @@\n old\n-removed line\n+added line\n";
        store
            .add_message(&thread.id, 1, "diff", None, None, diff)
            .unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (pool, mut receiver) = fake_pool(home.path(), work.path());
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                Some(&pool),
                &pty,
            )
        };

        let listed = request(&read, 1, "review-notes", json!({"thread": &thread.id}));
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["turn"], 1);
        assert_eq!(listed["result"]["notes"].as_array().unwrap().len(), 0);

        let denied = request(
            &read,
            2,
            "review-note-add",
            json!({"thread": &thread.id, "path": "demo.txt", "line": 2, "added": true, "body": "rename this"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(
            &operate,
            3,
            "review-note-add",
            json!({"thread": &thread.id}),
        );
        assert_eq!(missing["error"]["code"], "malformed_line");
        let wrong_path = request(
            &operate,
            4,
            "review-note-add",
            json!({"thread": &thread.id, "path": "other.txt", "line": 1, "added": true, "body": "x"}),
        );
        assert_eq!(wrong_path["error"]["code"], "not_found");
        let empty_body = request(
            &operate,
            5,
            "review-note-add",
            json!({"thread": &thread.id, "path": "demo.txt", "line": 2, "added": true, "body": "   "}),
        );
        assert_eq!(empty_body["error"]["code"], "malformed_line");

        let added = request(
            &operate,
            6,
            "review-note-add",
            json!({"thread": &thread.id, "path": "demo.txt", "line": 2, "added": true, "body": "rename this \"flag\""}),
        );
        assert_eq!(added["ok"], true, "{added}");
        let note_id = added["result"]["note"]["id"].as_i64().unwrap();
        assert_eq!(added["result"]["note"]["path"], "demo.txt");
        let listed = request(&read, 7, "review-notes", json!({"thread": &thread.id}));
        assert_eq!(listed["result"]["notes"].as_array().unwrap().len(), 1);
        assert_eq!(listed["result"]["notes"][0]["id"], note_id);

        let deleted = request(
            &operate,
            8,
            "review-note-delete",
            json!({"thread": &thread.id, "ids": [99999]}),
        );
        assert_eq!(deleted["ok"], true, "{deleted}");

        let sent = request(
            &operate,
            9,
            "review-notes-send",
            json!({"thread": &thread.id}),
        );
        assert_eq!(sent["ok"], true, "{sent}");
        assert_eq!(sent["result"]["count"], 1);
        assert_eq!(sent["result"]["steering"], false);
        let text = sent["result"]["text"].as_str().unwrap();
        assert!(text.contains("File: demo.txt"), "{text}");
        assert!(text.contains("Line: 2"), "{text}");
        assert!(text.contains("Change: added"), "{text}");
        assert!(
            text.contains("User comment: \"rename this \\\"flag\\\"\""),
            "{text}"
        );
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit {
                text: submitted, ..
            }) => {
                assert_eq!(submitted, text)
            }
            other => panic!("expected a review notes submit, got {:?}", other.is_ok()),
        }
        let after = request(&read, 10, "review-notes", json!({"thread": &thread.id}));
        assert_eq!(
            after["result"]["notes"].as_array().unwrap().len(),
            0,
            "sent notes are cleared"
        );
        let again = request(
            &operate,
            11,
            "review-notes-send",
            json!({"thread": &thread.id}),
        );
        assert_eq!(again["error"]["code"], "conflict");
        let audit = store.list_audit_events(20).unwrap();
        for action in ["review.note.add", "review.note.delete", "review.note.send"] {
            assert!(
                audit.iter().any(|event| event.action == action),
                "missing {action}: {audit:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn mcp_restore_returns_the_backup_bytes_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous = [
            ("CLAUDE_CONFIG_DIR", std::env::var_os("CLAUDE_CONFIG_DIR")),
            ("CODEX_HOME", std::env::var_os("CODEX_HOME")),
            ("XDG_CONFIG_HOME", std::env::var_os("XDG_CONFIG_HOME")),
        ];
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let claude_dir = root.path().join("claude");
        let codex_dir = root.path().join("codex");
        let xdg_dir = root.path().join("xdg");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::fs::create_dir_all(xdg_dir.join("opencode")).unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", &claude_dir);
        std::env::set_var("CODEX_HOME", &codex_dir);
        std::env::set_var("XDG_CONFIG_HOME", &xdg_dir);
        let claude_config = claude_dir.join(".claude.json");
        let codex_config = codex_dir.join("config.toml");
        let opencode_config = xdg_dir.join("opencode").join("opencode.json");
        let originals = [
            (&claude_config, "{\"original\":true}"),
            (&codex_config, "model = \"keep\"\n"),
            (&opencode_config, "{\"original\":true}"),
        ];
        for (config, original) in &originals {
            std::fs::write(config, "{\"synced\":true}").unwrap();
            std::fs::write(format!("{}.bak", config.display()), original).unwrap();
        }
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "mcp-restore",
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(&read, 1, json!({"harnesses": ["claude"]}));
        let missing = request(&operate, 2, json!({}));
        let unknown = request(&operate, 3, json!({"harnesses": ["nope"]}));
        let empty = request(&operate, 4, json!({"harnesses": []}));
        let restored = request(
            &operate,
            5,
            json!({"harnesses": ["claude", "codex", "opencode"]}),
        );
        let again = request(&operate, 6, json!({"harnesses": ["claude"]}));
        let after = originals
            .iter()
            .map(|(config, _)| {
                (
                    std::fs::read_to_string(config).unwrap(),
                    std::path::Path::new(&format!("{}.bak", config.display())).exists(),
                )
            })
            .collect::<Vec<_>>();
        for (name, value) in previous {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }

        assert_eq!(denied["error"]["code"], "not_permitted");
        assert_eq!(missing["error"]["code"], "malformed_line");
        assert_eq!(unknown["error"]["code"], "malformed_line");
        assert_eq!(empty["error"]["code"], "malformed_line");
        assert_eq!(restored["ok"], true, "{restored}");
        let rows = restored["result"]["harnesses"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row["restored"] == true), "{restored}");
        assert_eq!(again["error"]["code"], "internal", "{again}");
        for (index, (config, original)) in originals.iter().enumerate() {
            assert_eq!(after[index].0, *original, "{}", config.display());
            assert!(!after[index].1, "{} backup stayed", config.display());
        }
        let audit = store.list_audit_events(20).unwrap();
        assert!(audit
            .iter()
            .any(|event| event.action == "mcp.restore" && event.actor == operate.summary.grant_id));
    }

    #[cfg(unix)]
    #[test]
    fn tasks_list_and_start_support_gitlab_origins() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::os::unix::fs::PermissionsExt;

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous_glab = std::env::var_os("BATON_GLAB_BIN");
        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "task@example.com"]);
        git(&["config", "user.name", "task"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("README.md"), "# task\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        git(&[
            "remote",
            "add",
            "origin",
            "https://gitlab.com/group/project.git",
        ]);
        let glab = repo.path().join("fake-glab");
        std::fs::write(
            &glab,
            r#"#!/bin/sh
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"path_with_namespace":"group/project"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{"iid":21,"title":"Fix the uploader","web_url":"https://gitlab.com/group/project/-/issues/21","description":"uploader drops bytes","state":"opened","labels":["bug"]}]'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"iid":21,"title":"Fix the uploader","web_url":"https://gitlab.com/group/project/-/issues/21","description":"uploader drops bytes","state":"opened","labels":["bug"]}'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[{"iid":41,"title":"Ship merge requests","web_url":"https://gitlab.com/group/project/-/merge_requests/41","state":"opened","draft":false,"reviewers":[{"name":"Maya"}],"detailed_merge_status":"ci_must_pass","merge_status":"can_be_merged","head_pipeline":{"status":"failed"},"updated_at":"2026-12-25T00:00:00Z"}]'
  exit 0
fi
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&glab, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("BATON_GLAB_BIN", &glab);

        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };
        let cwd = repo.path().to_string_lossy().to_string();
        let listed = request(&read, 1, "tasks-list", json!({"cwd": cwd}));
        let missing_target = request(
            &operate,
            2,
            "task-start",
            json!({"cwd": cwd, "provider": "codex"}),
        );
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{}}},"defaultModels":{"codex/work":"before-start-model"}}"#,
        )
        .unwrap();
        let started = request(
            &operate,
            3,
            "task-start",
            json!({"cwd": cwd, "provider": "codex", "gitlab": 21}),
        );
        match previous_glab {
            Some(value) => std::env::set_var("BATON_GLAB_BIN", value),
            None => std::env::remove_var("BATON_GLAB_BIN"),
        }

        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["repo"], "group/project");
        assert_eq!(listed["result"]["forge"], "gitlab");
        assert_eq!(listed["result"]["gitlab"][0]["number"], 21);
        assert_eq!(listed["result"]["gitlab"][0]["title"], "Fix the uploader");
        assert_eq!(listed["result"]["gitlab"][0]["labels"][0], "bug");
        assert_eq!(listed["result"]["pull_requests"][0]["number"], 41);
        assert_eq!(listed["result"]["pull_requests"][0]["reviewers"][0], "Maya");
        assert_eq!(listed["result"]["pull_requests"][0]["checks"], "failing");
        assert_eq!(
            listed["result"]["pull_requests"][0]["merge"],
            "checks_failing"
        );
        assert!(listed["result"]["pull_requests_error"].is_null());
        assert!(listed["result"]["issues"].as_array().unwrap().is_empty());
        assert!(listed["result"]["github_error"]
            .as_str()
            .unwrap()
            .contains("GitLab"));
        assert_eq!(listed["result"]["gitlab_error"], Value::Null);
        assert_eq!(missing_target["error"]["code"], "malformed_line");
        assert_eq!(started["ok"], true, "{started}");
        assert_eq!(started["result"]["thread"]["title"], "#21 Fix the uploader");
        assert_eq!(
            started["result"]["thread"]["model"],
            Value::Null,
            "task-start stores no inherited model: {started}"
        );
        assert!(started["result"]["branch"]
            .as_str()
            .unwrap()
            .ends_with("/gitlab-issue-21"));
        assert!(started["result"]["prompt"]
            .as_str()
            .unwrap()
            .contains("Work on issue #21"));
        let started_id = started["result"]["thread"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{}}},"defaultModels":{"codex/work":"after-start-model"}}"#,
        )
        .unwrap();
        let relisted = request(&read, 4, "threads", Value::Null);
        let relisted_row = relisted["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == started_id)
            .expect("the started task thread");
        assert_eq!(
            relisted_row["model"], "after-start-model",
            "the task thread follows a later profile/defaultModels edit"
        );
        let audit = store.list_audit_events(20).unwrap();
        assert!(audit.iter().any(|event| event.action == "task.start"));
    }

    #[cfg(unix)]
    #[test]
    fn thread_config_updates_harness_model_and_effort() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        // Pin a provider default in this home's config so the resolved model
        // never depends on the developer's own harness settings.
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"defaultModels":{"claude":"claude-opus-5-5"}}"#,
        )
        .unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        store
            .set_thread_goal(&thread.id, Some("ship the release"), false)
            .unwrap();

        let denied = request(
            &read,
            1,
            "thread-config",
            json!({"thread": &thread.id, "provider": "claude", "model": "claude-opus-5-5"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, "thread-config", json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let unknown = request(
            &operate,
            3,
            "thread-config",
            json!({"thread": "missing-thread", "model": "x"}),
        );
        assert_eq!(unknown["error"]["code"], "not_found");
        let bad_provider = request(
            &operate,
            4,
            "thread-config",
            json!({"thread": &thread.id, "provider": "not a provider"}),
        );
        assert_eq!(bad_provider["error"]["code"], "malformed_line");
        let bad_effort = request(
            &operate,
            5,
            "thread-config",
            json!({"thread": &thread.id, "effort": "ultra"}),
        );
        assert_eq!(bad_effort["error"]["code"], "malformed_line");

        let switched = request(
            &operate,
            6,
            "thread-config",
            json!({
                "thread": &thread.id,
                "provider": "claude",
                "model": "claude-opus-5-5",
                "effort": "high",
            }),
        );
        assert_eq!(switched["ok"], true, "{switched}");
        assert_eq!(switched["result"]["thread"]["provider"], "claude");
        assert_eq!(switched["result"]["thread"]["model"], "claude-opus-5-5");
        assert_eq!(switched["result"]["thread"]["effort"], "high");
        assert_eq!(switched["result"]["thread"]["permission_mode"], "default");
        assert_eq!(switched["result"]["thread"]["goal"], "ship the release");
        assert_eq!(switched["result"]["thread"]["goal_paused"], false);
        assert!(switched["result"]["thread"]["goal_started_at"].is_string());
        assert!(switched["result"]["thread"]["goal_paused_at"].is_null());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.provider_key.as_str(), "claude");
        assert_eq!(stored.current_model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(stored.reasoning_effort.as_deref(), Some("high"));

        let listed = request(&read, 7, "threads", json!({"include_archived": true}));
        let row = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"].as_str() == Some(thread.id.as_str()))
            .unwrap();
        assert_eq!(row["provider"], "claude");
        assert_eq!(row["model"], "claude-opus-5-5");
        assert_eq!(row["effort"], "high");

        let model_only = request(
            &operate,
            8,
            "thread-config",
            json!({"thread": &thread.id, "model": "claude-sonnet-5-5"}),
        );
        assert_eq!(model_only["result"]["thread"]["provider"], "claude");
        assert_eq!(model_only["result"]["thread"]["model"], "claude-sonnet-5-5");
        assert_eq!(model_only["result"]["thread"]["effort"], "high");
        let cleared = request(
            &operate,
            9,
            "thread-config",
            json!({"thread": &thread.id, "effort": "default"}),
        );
        assert!(cleared["result"]["thread"]["effort"].is_null(), "{cleared}");
        let after_effort = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(
            after_effort.current_model.as_deref(),
            Some("claude-sonnet-5-5"),
            "an effort-only update keeps the stored model"
        );
        assert!(
            after_effort.model_explicit,
            "an effort-only update keeps the explicit provenance"
        );

        let reset = request(
            &operate,
            10,
            "thread-config",
            json!({"thread": &thread.id, "model": null}),
        );
        assert!(reset["result"]["thread"]["model"].is_null(), "{reset}");
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(
            stored.current_model, None,
            "a null model clears the stored override so the harness default applies"
        );
        assert!(
            !stored.model_explicit,
            "a null model clears the explicit provenance"
        );
        let quiet = request(
            &operate,
            12,
            "thread-config",
            json!({"thread": &thread.id, "effort": "high"}),
        );
        assert!(quiet["result"]["thread"]["model"].is_null(), "{quiet}");
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.current_model, None);
        assert!(
            !stored.model_explicit,
            "an effort-only update keeps a cleared model inherited"
        );
        let listed = request(&read, 11, "threads", json!({"include_archived": true}));
        let row = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"].as_str() == Some(thread.id.as_str()))
            .unwrap();
        let expected = crate::config::resolve_provider_config_pinned(
            ProviderId::Claude,
            home.path(),
            std::path::Path::new(&stored.cwd),
            None,
            None,
            None,
            None,
        )
        .model;
        assert_eq!(
            row["model"], expected,
            "the listing resolves the configured provider default for an inherited model"
        );
        assert_ne!(
            row["model"], "claude-sonnet-5-5",
            "clearing the thread model drops the previous explicit override"
        );

        let audit = store.list_audit_events(20).unwrap();
        assert!(audit.iter().any(|event| {
            event.action == "thread.config"
                && event.actor == operate.summary.grant_id
                && event.thread_id.as_deref() == Some(&thread.id)
        }));
    }

    #[cfg(unix)]
    #[test]
    fn thread_create_clears_default_effort_and_keeps_explicit_effort() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |id: u64, effort: &str| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "thread-create",
                    "grant_id": &operate.summary.grant_id,
                    "secret": &operate.secret,
                    "args": {
                        "cwd": work.path().to_string_lossy(),
                        "provider": "codex",
                        "effort": effort,
                    },
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let cleared = request(1, "default");
        assert_eq!(cleared["ok"], true, "{cleared}");
        assert!(cleared["result"]["thread"]["effort"].is_null(), "{cleared}");
        let cleared_id = cleared["result"]["thread"]["id"].as_str().unwrap();
        assert_eq!(
            store
                .get_thread(cleared_id)
                .unwrap()
                .unwrap()
                .reasoning_effort,
            None
        );

        let explicit = request(2, "high");
        assert_eq!(explicit["ok"], true, "{explicit}");
        assert_eq!(explicit["result"]["thread"]["effort"], "high");
        let explicit_id = explicit["result"]["thread"]["id"].as_str().unwrap();
        assert_eq!(
            store
                .get_thread(explicit_id)
                .unwrap()
                .unwrap()
                .reasoning_effort
                .as_deref(),
            Some("high")
        );
    }

    #[cfg(unix)]
    #[test]
    fn mcp_sync_requires_operate_and_valid_harnesses() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "mcp-sync",
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let denied = request(&read, 1, json!({"harnesses": ["claude"]}));
        assert_eq!(denied["error"]["code"], "not_permitted");
        let missing = request(&operate, 2, json!({}));
        assert_eq!(missing["error"]["code"], "malformed_line");
        let empty = request(&operate, 3, json!({"harnesses": []}));
        assert_eq!(empty["error"]["code"], "malformed_line");
        let unknown = request(&operate, 4, json!({"harnesses": ["claude", "nope"]}));
        assert_eq!(unknown["error"]["code"], "malformed_line");
        let not_string = request(&operate, 5, json!({"harnesses": [7]}));
        assert_eq!(not_string["error"]["code"], "malformed_line");
        // A valid request stops before any harness file write when the
        // registry is empty.
        let empty_registry = request(&operate, 6, json!({"harnesses": ["claude"]}));
        assert_eq!(empty_registry["error"]["code"], "conflict");
        let audit = store.list_audit_events(20).unwrap();
        assert!(!audit.iter().any(|event| event.action == "mcp.sync"));
    }

    #[cfg(unix)]
    #[test]
    fn socket_schedule_lifecycle_requires_operate_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let thread = scheduled_thread(&store, work.path());
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        let listed = request(&read, 1, "schedule-list", json!({}));
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["result"]["schedules"].as_array().unwrap().len(), 0);

        let denied = request(
            &read,
            2,
            "schedule-add",
            json!({"thread": &thread.id, "cron": "*/15 * * * *", "prompt": "check the tests"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let invalid = request(
            &operate,
            3,
            "schedule-add",
            json!({"thread": &thread.id, "cron": "not a cron", "prompt": "check the tests"}),
        );
        assert_eq!(invalid["error"]["code"], "invalid_schedule");
        let missing = request(
            &operate,
            4,
            "schedule-add",
            json!({"thread": "missing-thread", "cron": "*/15 * * * *", "prompt": "x"}),
        );
        assert_eq!(missing["error"]["code"], "not_found");

        let added = request(
            &operate,
            5,
            "schedule-add",
            json!({"thread": &thread.id, "cron": "*/15 * * * *", "prompt": "check the tests"}),
        );
        assert_eq!(added["ok"], true, "{added}");
        let schedule_id = added["result"]["schedule"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(added["result"]["schedule"]["thread_title"], "scheduled");
        assert_eq!(added["result"]["schedule"]["enabled"], true);

        let listed = request(&operate, 6, "schedule-list", json!({}));
        assert_eq!(
            listed["result"]["schedules"][0]["prompt"],
            "check the tests"
        );

        let paused = request(&operate, 7, "schedule-pause", json!({"id": &schedule_id}));
        assert_eq!(paused["ok"], true, "{paused}");
        assert_eq!(paused["result"]["schedule"]["enabled"], false);
        let resumed = request(&operate, 8, "schedule-resume", json!({"id": &schedule_id}));
        assert_eq!(resumed["ok"], true, "{resumed}");
        assert_eq!(resumed["result"]["schedule"]["enabled"], true);
        let removed = request(&operate, 9, "schedule-remove", json!({"id": &schedule_id}));
        assert_eq!(removed["ok"], true, "{removed}");
        assert_eq!(removed["result"]["removed"], true);

        let audit = store.list_audit_events(20).unwrap();
        for action in [
            "schedule.add",
            "schedule.pause",
            "schedule.resume",
            "schedule.remove",
        ] {
            assert!(
                audit.iter().any(|event| {
                    event.action == action
                        && event.actor == operate.summary.grant_id
                        && event.target.as_deref() == Some(&schedule_id)
                        && event.thread_id.as_deref() == Some(&thread.id)
                }),
                "missing {action} audit row: {audit:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn git_settings_writes_require_settings_scope() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .arg("init")
            .arg("-q")
            .status()
            .unwrap()
            .success());
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let settings = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": "git-settings-set",
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": {"cwd": repo.path(), "name": "Baton Test"},
            })
            .to_string()
        };
        let denied =
            handle_socket_line_with_pty(&store, home.path(), &request(&read, 1), None, &pty);
        assert_eq!(denied["error"]["code"], "not_permitted");
        let allowed =
            handle_socket_line_with_pty(&store, home.path(), &request(&settings, 2), None, &pty);
        assert_eq!(allowed["ok"], true, "{allowed}");
        assert_eq!(allowed["result"]["name"], "Baton Test");
    }

    #[cfg(unix)]
    #[test]
    fn profile_use_requires_settings_scope() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"work":{"mode":"subscription"}}}}"#,
        )
        .unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let settings = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": "profile-use",
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": {"provider": "codex", "profile": "work"},
            })
            .to_string()
        };
        let denied =
            handle_socket_line_with_pty(&store, home.path(), &request(&read, 1), None, &pty);
        assert_eq!(denied["error"]["code"], "not_permitted");
        let allowed =
            handle_socket_line_with_pty(&store, home.path(), &request(&settings, 2), None, &pty);
        assert_eq!(allowed["ok"], true, "{allowed}");
    }

    #[cfg(unix)]
    #[test]
    fn auth_rpcs_require_settings_scope_and_options_need_read() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let settings = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, command: &str, id: u64, args: Value| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": args,
            })
            .to_string()
        };
        let options = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&read, "auth-options", 1, json!({})),
            None,
            &pty,
        );
        assert_eq!(options["ok"], true, "{options}");
        for (id, command) in [
            (2, "auth-save"),
            (3, "auth-test"),
            (4, "gateway-models-fetch"),
        ] {
            let denied = handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(&read, command, id, json!({})),
                None,
                &pty,
            );
            assert_eq!(
                denied["error"]["code"], "not_permitted",
                "{command}: {denied}"
            );
        }
        for (id, command) in [
            (5, "auth-save"),
            (6, "auth-test"),
            (7, "gateway-models-fetch"),
        ] {
            let allowed = handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(&settings, command, id, json!({})),
                None,
                &pty,
            );
            assert_eq!(
                allowed["error"]["code"], "malformed_line",
                "{command}: {allowed}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_rpcs_require_settings_to_apply_and_read_to_check() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let settings = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, command: &str, id: u64| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": {},
            })
            .to_string()
        };
        let check = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&read, "update-check", 1),
            None,
            &pty,
        );
        assert_eq!(check["ok"], true, "{check}");
        let denied = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&read, "update-apply", 2),
            None,
            &pty,
        );
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        let allowed = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&settings, "update-apply", 3),
            None,
            &pty,
        );
        assert_eq!(allowed["ok"], true, "{allowed}");
        assert_eq!(allowed["result"]["updated"], false, "{allowed}");
    }

    #[cfg(unix)]
    #[test]
    fn speech_transcribe_requires_operate_scope_and_audits_without_the_audio() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, command: &str, id: u64, args: Value| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": args,
            })
            .to_string()
        };

        let denied = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &read,
                "speech-transcribe",
                1,
                json!({"audio_base64": "UklGRg==", "mime": "audio/wav"}),
            ),
            None,
            &pty,
        );
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");

        let missing = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &operate,
                "speech-transcribe",
                2,
                json!({"mime": "audio/wav"}),
            ),
            None,
            &pty,
        );
        assert_eq!(missing["error"]["code"], "malformed_line", "{missing}");

        // Invalid base64 fails before a backend is chosen, so no audio leaves
        // the host and the audit row carries only counts.
        let invalid = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &operate,
                "speech-transcribe",
                3,
                json!({"audio_base64": "!!!not-base64!!!", "mime": "audio/wav"}),
            ),
            None,
            &pty,
        );
        assert_eq!(invalid["error"]["code"], "invalid_audio", "{invalid}");
        assert!(invalid["error"]["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("base64"));

        let events = store.list_audit_events(10).unwrap();
        let row = events
            .iter()
            .find(|event| event.action == "speech.transcribe")
            .expect("speech audit row");
        assert_eq!(row.scope, crate::audit::OPERATE_SCOPE);
        assert_eq!(row.target.as_deref(), Some("speech"));
        assert_eq!(row.actor, operate.summary.grant_id);
        assert_eq!(row.result, "error", "an invalid clip is a failed request");
        let metadata: Value = serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["backend"], "none");
        assert_eq!(metadata["bytes"], 0);
        assert!(metadata["duration_ms"].as_u64().is_some());
        assert!(!row.metadata.as_deref().unwrap().contains("not-base64"));
        let success = crate::speech::SpeechAudit {
            backend: "whisper".into(),
            bytes: 12,
            duration_ms: 7,
            ok: true,
        };
        assert_eq!(success.result(), "ok");
        let metadata = success.metadata_json();
        assert_eq!(metadata["backend"], "whisper");
        assert_eq!(metadata["bytes"], 12);
        assert_eq!(metadata["duration_ms"], 7);
    }

    #[test]
    fn onboarding_rpcs_gate_login_and_install_scopes() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let settings = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, command: &str, id: u64, args: Value| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": args,
            })
            .to_string()
        };

        for (id, command, args) in [
            (1, "auth-login", json!({"provider": "codex"})),
            (2, "auth-login-cancel", json!({})),
            (3, "harness-install", json!({"provider": "codex"})),
        ] {
            let denied = handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(&read, command, id, args),
                None,
                &pty,
            );
            assert_eq!(
                denied["error"]["code"], "not_permitted",
                "{command}: {denied}"
            );
        }

        for (id, command, args) in [
            (4, "auth-login-status", json!({})),
            (5, "auth-login-cancel", json!({})),
            (6, "harness-install-status", json!({})),
        ] {
            let allowed = handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(&settings, command, id, args),
                None,
                &pty,
            );
            assert_eq!(
                allowed["error"]["code"], "malformed_line",
                "{command}: {allowed}"
            );
        }

        let login = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&settings, "auth-login", 7, json!({})),
            None,
            &pty,
        );
        assert_eq!(login["error"]["code"], "malformed_line", "{login}");

        let cancel = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&settings, "auth-login-cancel", 8, json!({})),
            None,
            &pty,
        );
        assert_eq!(cancel["error"]["code"], "malformed_line", "{cancel}");

        let plan = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &read,
                "harness-install-plan",
                9,
                json!({"provider": "codex"}),
            ),
            None,
            &pty,
        );
        assert_eq!(plan["ok"], true, "{plan}");
        assert_eq!(plan["result"]["provider"], "codex");
        assert!(plan["result"]["os"].is_string());

        let plan_missing = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&read, "harness-install-plan", 10, json!({})),
            None,
            &pty,
        );
        assert_eq!(
            plan_missing["error"]["code"], "malformed_line",
            "{plan_missing}"
        );

        let install_missing = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&operate, "harness-install", 11, json!({})),
            None,
            &pty,
        );
        assert_eq!(
            install_missing["error"]["code"], "malformed_line",
            "{install_missing}"
        );

        let install_arbitrary = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &operate,
                "harness-install",
                12,
                json!({"provider": "codex", "command": "echo pwned"}),
            ),
            None,
            &pty,
        );
        assert_eq!(
            install_arbitrary["error"]["code"], "malformed_line",
            "{install_arbitrary}"
        );

        let install_status = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(&read, "harness-install-status", 13, json!({})),
            None,
            &pty,
        );
        assert_eq!(
            install_status["error"]["code"], "malformed_line",
            "{install_status}"
        );

        let expired = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &read,
                "auth-login-status",
                14,
                json!({"job_id": "job-missing"}),
            ),
            None,
            &pty,
        );
        assert_eq!(expired["error"]["code"], "not_found", "{expired}");
    }

    #[cfg(unix)]
    #[test]
    fn pty_mutations_require_operate_scope() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, command: &str, id: u64, args: Value| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": args,
            })
            .to_string()
        };

        for (id, command, args) in [
            (1, "pty-open", json!({"program": "/bin/sh"})),
            (2, "pty-write", json!({"id": "missing", "data": "eAo="})),
            (3, "pty-close", json!({"id": "missing"})),
            (
                4,
                "pty-resize",
                json!({"id": "missing", "cols": 80, "rows": 24}),
            ),
        ] {
            let denied = handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(&read, command, id, args),
                None,
                &pty,
            );
            assert_eq!(
                denied["error"]["code"], "not_permitted",
                "{command}: {denied}"
            );
        }

        let missing = handle_socket_line_with_pty(
            &store,
            home.path(),
            &request(
                &operate,
                "pty-write",
                5,
                json!({"id": "missing", "data": "eAo="}),
            ),
            None,
            &pty,
        );
        assert_eq!(missing["error"]["code"], "not_found", "{missing}");

        for (id, command) in [(6, "pty-attach"), (7, "pty-snapshot")] {
            let read_ok = handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(&read, command, id, json!({"id": "missing"})),
                None,
                &pty,
            );
            assert_eq!(
                read_ok["error"]["code"], "not_found",
                "{command}: {read_ok}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn tab_actions_require_approval_and_record_undo() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let request = |command: &str, id: u64, args: Value| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": args,
            })
            .to_string()
        };
        let call = |command: &str, id: u64, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(command, id, args),
                None,
                &crate::pty_host::PtyRegistry::default(),
            )
        };

        let refused = call(
            "tab-action",
            1,
            json!({"kind": "close_tab", "target": {"tabId": 7}, "reason": "close", "approved": false}),
        );
        assert_eq!(refused["error"]["code"], "approval_required");
        let refused_matching = call(
            "tab-action",
            2,
            json!({"kind": "close_tabs_matching", "target": {"origin": "https://example.com"}, "reason": "close", "approved": false}),
        );
        assert_eq!(refused_matching["error"]["code"], "approval_required");
        let refused_tabs = call(
            "tab-action",
            21,
            json!({"kind": "close_tabs", "target": {"tabIds": [7, 8]}, "reason": "close", "approved": false}),
        );
        assert_eq!(refused_tabs["error"]["code"], "approval_required");
        for (id, kind, target) in [
            (
                22,
                "close_tabs",
                json!({"tabIds": [7, 8], "urls": ["https://example.com/a", "https://example.com/b"]}),
            ),
            (23, "new_tab", json!({})),
            (24, "focus_tab", json!({"tabId": 7, "windowId": 1})),
            (
                25,
                "update_tab",
                json!({"tabId": 7, "url": "https://example.com/next"}),
            ),
            (26, "rename_tab", json!({"tabId": 7, "title": "Renamed"})),
            (
                27,
                "group_selected",
                json!({"tabIds": [7, 8], "title": "Research", "color": "blue"}),
            ),
            (
                28,
                "update_group",
                json!({
                    "groupId": 3,
                    "title": "Renamed",
                    "previous": {"title": "Research", "color": "blue", "collapsed": false},
                }),
            ),
            (
                29,
                "move_to_group",
                json!({"tabIds": [9], "groupId": 3, "previousGroups": [{"tabId": 9, "groupId": -1}]}),
            ),
            (
                30,
                "ungroup_tabs",
                json!({"tabIds": [7, 8], "previousGroups": [{"tabId": 7, "groupId": 3}, {"tabId": 8, "groupId": 3}]}),
            ),
        ] {
            let accepted = call(
                "tab-action",
                id,
                json!({"kind": kind, "target": target, "reason": "manage", "approved": true}),
            );
            assert!(
                accepted["result"]["actionId"].as_str().is_some(),
                "{kind}: {accepted}"
            );
        }
        let pin = call(
            "tab-action",
            3,
            json!({"kind": "pin_tab", "target": {"tabId": 7, "pinned": true}, "reason": "pin", "approved": true}),
        );
        assert!(pin["result"]["actionId"].as_str().is_some());
        let group = call(
            "tab-action",
            4,
            json!({"kind": "group_tabs", "target": {"tabIds": [7, 8]}, "reason": "group", "approved": true}),
        );
        assert!(group["result"]["actionId"].as_str().is_some());
        let update = call(
            "tab-action",
            31,
            json!({
                "kind": "update_group",
                "target": {
                    "groupId": 3,
                    "title": "Renamed",
                    "previous": {"title": "Research", "color": "blue", "collapsed": false}
                },
                "reason": "rename",
                "approved": true
            }),
        );
        let update_id = update["result"]["actionId"].as_str().unwrap().to_string();
        let update_done = call(
            "tab-action-complete",
            32,
            json!({
                "actionId": update_id,
                "result": {"updated": true, "groupId": 3},
                "undo": {
                    "groupId": 3,
                    "previous": {"title": "Research", "color": "blue", "collapsed": false}
                }
            }),
        );
        assert_eq!(update_done["result"]["ok"], true);
        let update_undo = call("tab-action-undo", 33, json!({"actionId": update_id}));
        assert_eq!(update_undo["result"]["kind"], "update_group");
        assert_eq!(
            update_undo["result"]["undo"]["previous"]["title"],
            "Research"
        );
        assert_eq!(update_undo["result"]["undo"]["previous"]["color"], "blue");
        assert_eq!(
            update_undo["result"]["undo"]["previous"]["collapsed"],
            false
        );

        let opened = call(
            "tab-action",
            2,
            json!({
                "kind": "open_url",
                "target": {"url": "https://example.com"},
                "reason": "open",
                "approved": true,
            }),
        );
        let action_id = opened["result"]["actionId"].as_str().unwrap().to_string();
        let completed = call(
            "tab-action-complete",
            5,
            json!({"actionId": action_id, "result": {"tabId": 9}, "undo": {"tabId": 9}}),
        );
        assert_eq!(completed["result"]["ok"], true);

        let undo = call("tab-action-undo", 6, json!({"actionId": action_id}));
        assert_eq!(undo["result"]["kind"], "open_url");
        assert_eq!(undo["result"]["undo"]["tabId"], 9);
        let done = call(
            "tab-action-undo-complete",
            7,
            json!({"actionId": action_id, "result": {"closed": true}}),
        );
        assert_eq!(done["result"]["ok"], true);
        let again = call("tab-action-undo", 8, json!({"actionId": action_id}));
        assert_eq!(again["error"]["code"], "not_found");

        let actions = store
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .map(|event| event.action)
            .collect::<Vec<_>>();
        for expected in [
            "tab.action",
            "tab.action.complete",
            "tab.action.undo",
            "tab.action.undo.complete",
        ] {
            assert!(
                actions.iter().any(|action| action == expected),
                "{expected}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn tab_grants_scope_snapshot_reads_and_redact() {
        use crate::config::{AuthMode, BatonConfigFile, ProviderAuthFile};
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let mut providers = std::collections::BTreeMap::new();
        providers.insert(
            "codex".to_string(),
            ProviderAuthFile {
                mode: Some(AuthMode::Api),
                api_key: Some("sk-test-secret-123456".to_string()),
                ..Default::default()
            },
        );
        crate::config::save_config_file(
            home.path(),
            &BatonConfigFile {
                providers,
                ..Default::default()
            },
        )
        .unwrap();
        let grant = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Settings]),
        )
        .unwrap();
        let request = |command: &str, id: u64, args: Value| {
            json!({
                "v": 1,
                "kind": "request",
                "id": id,
                "command": command,
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": args,
            })
            .to_string()
        };
        let call = |command: &str, id: u64, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &request(command, id, args),
                None,
                &crate::pty_host::PtyRegistry::default(),
            )
        };

        let created = call(
            "tab-grant-create",
            1,
            json!({"origin": "https://example.com/path"}),
        );
        assert_eq!(created["result"]["origin"], "https://example.com");
        let listed = call("tab-grants", 2, json!({}));
        assert_eq!(listed["result"]["origins"], json!(["https://example.com"]));

        let snapshot = call(
            "tab-snapshot",
            3,
            json!({
                "url": "https://example.com/page",
                "title": "Example",
                "text": "hello sk-test-secret-123456",
            }),
        );
        assert_eq!(snapshot["result"]["text"], "hello [redacted]");
        assert_eq!(snapshot["result"]["truncated"], false);
        assert_eq!(snapshot["result"]["trust"], "untrusted_page");
        assert_eq!(snapshot["result"]["injection_signals"], json!([]));

        let metadata = call(
            "tab-metadata-read",
            4,
            json!({"tabs": [
                {"windowId": 1, "url": "https://example.com/a"},
                {"windowId": 2, "url": "file:///tmp/a"},
            ]}),
        );
        assert_eq!(metadata["result"]["count"], 2);

        let revoked = call(
            "tab-grant-revoke",
            5,
            json!({"origin": "https://example.com"}),
        );
        assert_eq!(revoked["result"]["revoked"], true);
        let denied = call(
            "tab-snapshot",
            6,
            json!({"url": "https://example.com/page", "title": "Example", "text": "again"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        let active = call(
            "tab-snapshot",
            7,
            json!({
                "url": "https://example.com/page",
                "title": "Example",
                "text": "active tab",
                "via": "activeTab",
            }),
        );
        assert_eq!(active["result"]["text"], "active tab");
        assert_eq!(active["result"]["via"], "activeTab");

        let invalid = call(
            "tab-grant-create",
            8,
            json!({"origin": "file:///etc/passwd"}),
        );
        assert_eq!(invalid["error"]["code"], "malformed_line");

        let actions = store
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .map(|event| event.action)
            .collect::<Vec<_>>();
        for expected in [
            "tab.grant.create",
            "tab.metadata.read",
            "tab.snapshot.read",
            "tab.grant.revoke",
        ] {
            assert!(
                actions.iter().any(|action| action == expected),
                "{expected}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn submit_requires_operate_scope_and_a_thread_in_the_project() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let thread = store.list_threads(None).unwrap().remove(0);
        let inside = store
            .create_thread(NewThread {
                title: "inside".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let outside = store
            .create_thread(NewThread {
                title: "outside".into(),
                cwd: "/elsewhere".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let request = |grant: &crate::grants::MintedGrant, thread: &str, id: u64, key: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{thread}","text":"remote hello","idempotency_key":"{key}"}}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied = handle_socket_line(
            &store,
            home.path(),
            &request(&read, &inside.id, 1, "k-denied"),
            Some(&engine),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");
        assert!(receiver.try_recv().is_err());

        let missing = handle_socket_line(
            &store,
            home.path(),
            &request(&operate, "missing", 2, "k-missing"),
            Some(&engine),
        );
        assert_eq!(missing["error"]["code"], "not_found");

        let elsewhere = handle_socket_line(
            &store,
            home.path(),
            &request(&operate, &outside.id, 3, "k-elsewhere"),
            Some(&engine),
        );
        assert_eq!(elsewhere["error"]["code"], "wrong_project");

        let malformed = handle_socket_line(
            &store,
            home.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":4,"command":"submit","grant_id":"{}","secret":"{}","args":{{}}}}"#,
                operate.summary.grant_id, operate.secret
            ),
            Some(&engine),
        );
        assert_eq!(malformed["error"]["code"], "malformed_line");

        let missing_key = handle_socket_line(
            &store,
            home.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":5,"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"remote hello"}}}}"#,
                operate.summary.grant_id, operate.secret, inside.id
            ),
            Some(&engine),
        );
        assert_eq!(missing_key["error"]["code"], "malformed_line");

        let long_key = "x".repeat(129);
        let long = handle_socket_line(
            &store,
            home.path(),
            &request(&operate, &inside.id, 6, &long_key),
            Some(&engine),
        );
        assert_eq!(long["error"]["code"], "malformed_line");

        let accepted = handle_socket_line(
            &store,
            home.path(),
            &request(&operate, &inside.id, 7, "k-accepted"),
            Some(&engine),
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert_eq!(accepted["result"]["accepted"], true);
        assert_eq!(accepted["result"].get("replayed"), None);
        let command = receiver.try_recv().expect("the engine receives the submit");
        match command {
            crate::runtime::EngineCommand::Submit {
                thread_id, text, ..
            } => {
                assert_eq!(thread_id, inside.id);
                assert_eq!(text, "remote hello");
            }
            _ => panic!("expected a submit command"),
        }
        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(&operate, &inside.id, 8, "k-accepted"),
            Some(&engine),
        );
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["result"]["accepted"], true);
        assert_eq!(replay["result"]["replayed"], true);
        assert_eq!(replay["result"]["thread_id"], inside.id);
        assert!(
            receiver.try_recv().is_err(),
            "a replay must not start a second turn"
        );
        let events = store.list_audit_events(10).unwrap();
        let event = events
            .iter()
            .find(|event| event.action == "turn.submit_request")
            .expect("the remote request writes its row");
        assert_eq!(
            events
                .iter()
                .filter(|event| event.action == "turn.submit_request")
                .count(),
            1,
            "a replay must not write a second request row"
        );
        assert_eq!(event.actor, operate.summary.grant_id);
        assert_eq!(event.confirmation, crate::audit::SOCKET_GRANT_CONFIRMATION);
        assert_eq!(event.scope, crate::audit::OPERATE_SCOPE);
        assert_eq!(event.target.as_deref(), Some(inside.id.as_str()));
        assert_eq!(event.thread_id.as_deref(), Some(inside.id.as_str()));
        assert_ne!(thread.id, inside.id);
    }

    #[cfg(unix)]
    #[test]
    fn queue_list_and_delete_require_scope_and_audit_once() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let thread = store.list_threads(None).unwrap().remove(0);
        for text in ["first", "second", "third"] {
            store.enqueue_message(&thread.id, text).unwrap();
        }
        let entries = store.list_queued_message_entries(&thread.id).unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut outside_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        outside_request.project_allowlist = vec![outside
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let outside = mint(&store, home.path(), &outside_request).unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link);
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let listed = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                1,
                "queue",
                &format!(r#"{{"thread":"{}"}}"#, thread.id),
            ),
            Some(&engine),
        );
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["count"], 3);
        assert_eq!(listed["result"]["queue"][1]["id"], entries[1].id);
        assert_eq!(listed["result"]["queue"][1]["text"], "second");

        let denied_scope = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                2,
                "queue-delete",
                &format!(
                    r#"{{"thread":"{}","id":{},"idempotency_key":"queue-read"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(denied_scope["error"]["code"], "not_permitted");

        let denied_project = handle_socket_line(
            &store,
            home.path(),
            &request(
                &outside,
                3,
                "queue",
                &format!(r#"{{"thread":"{}"}}"#, thread.id),
            ),
            Some(&engine),
        );
        assert_eq!(denied_project["error"]["code"], "not_permitted");

        let malformed = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                4,
                "queue-delete",
                &format!(
                    r#"{{"thread":"{}","id":0,"idempotency_key":"queue-bad"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(malformed["error"]["code"], "malformed_line");

        let deleted = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                5,
                "queue-delete",
                &format!(
                    r#"{{"thread":"{}","id":{},"idempotency_key":"queue-delete-1"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(deleted["ok"], true, "{deleted}");
        assert_eq!(deleted["result"]["deleted"], true);
        assert_eq!(deleted["result"]["queue_id"], entries[1].id);
        assert_eq!(deleted["result"]["replayed"], false);

        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                6,
                "queue-delete",
                &format!(
                    r#"{{"thread":"{}","id":{},"idempotency_key":"queue-delete-1"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["result"]["replayed"], true);

        let missing = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                7,
                "queue-delete",
                &format!(
                    r#"{{"thread":"{}","id":{},"idempotency_key":"queue-delete-2"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(missing["error"]["code"], "not_found");
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["first", "third"]
        );
        let audit: Vec<_> = store
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "queue.delete")
            .collect();
        assert_eq!(audit.len(), 1, "the replay and missing request add no row");
        assert_eq!(audit[0].actor, operate.summary.grant_id);
        assert_eq!(audit[0].scope, crate::audit::OPERATE_SCOPE);
        assert_eq!(audit[0].target.as_deref(), Some(thread.id.as_str()));
        assert_eq!(audit[0].thread_id.as_deref(), Some(thread.id.as_str()));

        let replayed_other = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                8,
                "queue-delete",
                &format!(
                    r#"{{"thread":"{}","id":{},"idempotency_key":"queue-delete-1"}}"#,
                    thread.id, entries[0].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(replayed_other["ok"], true, "{replayed_other}");
        assert_eq!(replayed_other["result"]["replayed"], true);
        assert_eq!(replayed_other["result"]["queue_id"], entries[1].id);
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["first", "third"],
            "a reused key cannot delete another queue row"
        );
    }

    #[cfg(unix)]
    #[test]
    fn queue_edit_updates_one_row_in_place_replays_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queue edit".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.enqueue_message(&thread.id, "first").unwrap();
        store.enqueue_message(&thread.id, "second").unwrap();
        store.enqueue_message(&thread.id, "third").unwrap();
        let entries = store.list_queued_message_entries(&thread.id).unwrap();

        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link);
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                1,
                "queue-edit",
                &format!(
                    r#"{{"thread":"{}","id":{},"text":"edited","idempotency_key":"qe-read"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let blank = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                2,
                "queue-edit",
                &format!(
                    r#"{{"thread":"{}","id":{},"text":"   ","idempotency_key":"qe-blank"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(blank["error"]["code"], "malformed_line");

        let edited = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                3,
                "queue-edit",
                &format!(
                    r#"{{"thread":"{}","id":{},"text":"second revised","idempotency_key":"qe-1"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(edited["ok"], true, "{edited}");
        assert_eq!(edited["result"]["edited"], true);
        assert_eq!(edited["result"]["queue_id"], entries[1].id);
        assert_eq!(edited["result"]["text"], "second revised");
        assert_eq!(edited["result"]["replayed"], false);

        let replayed = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                4,
                "queue-edit",
                &format!(
                    r#"{{"thread":"{}","id":{},"text":"should not overwrite","idempotency_key":"qe-1"}}"#,
                    thread.id, entries[1].id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(replayed["ok"], true, "{replayed}");
        assert_eq!(replayed["result"]["replayed"], true);
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["first", "second revised", "third"]
        );

        let missing = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                5,
                "queue-edit",
                &format!(
                    r#"{{"thread":"{}","id":99999,"text":"missing","idempotency_key":"qe-missing"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(missing["error"]["code"], "not_found");

        let audit: Vec<_> = store
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "queue.edit")
            .collect();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].actor, operate.summary.grant_id);
        assert_eq!(audit[0].scope, crate::audit::OPERATE_SCOPE);
    }

    #[cfg(unix)]
    #[test]
    fn queue_add_clear_and_drain_require_scope_and_audit_once() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let seeded = store.list_threads(None).unwrap().remove(0);
        let thread = store
            .create_thread(NewThread {
                title: "queue controls".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        assert_ne!(thread.id, seeded.id);
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link);
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                1,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"first","idempotency_key":"queue-add-read"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let malformed = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                2,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"  ","idempotency_key":"queue-add-empty"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(malformed["error"]["code"], "malformed_line");

        let added = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                3,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"first","idempotency_key":"queue-add-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(added["ok"], true, "{added}");
        assert_eq!(added["result"]["queued"], true);
        assert_eq!(added["result"]["count"], 1);
        let queue_id = added["result"]["queue_id"].as_i64().unwrap();
        assert!(queue_id > 0);

        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                4,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"first","idempotency_key":"queue-add-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["result"]["replayed"], true);
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["first".to_string()],
            "a replay cannot enqueue twice"
        );

        let second = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                5,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"second","idempotency_key":"queue-add-2"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(second["result"]["count"], 2, "{second}");

        let denied_drain = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                6,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-drain-read"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(denied_drain["error"]["code"], "not_permitted");

        let drained = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                7,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-drain-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(drained["ok"], true, "{drained}");
        assert_eq!(drained["result"]["drained"], true);
        assert_eq!(drained["result"]["queue_id"], queue_id);
        assert_eq!(drained["result"]["text"], "first");
        assert_eq!(drained["result"]["count"], 1);
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit {
                text, drain_queued, ..
            }) => {
                assert_eq!(text, "first");
                assert!(drain_queued, "a drained turn bypasses its own queue row");
            }
            other => panic!(
                "expected a queued submit, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }

        let drain_replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                8,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-drain-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(drain_replay["ok"], true, "{drain_replay}");
        assert_eq!(drain_replay["result"]["replayed"], true);
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["second".to_string()],
            "a drain replay cannot consume the next row"
        );
        assert!(receiver.try_recv().is_err(), "a replay starts no turn");

        let drained_second = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                9,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-drain-2"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(
            drained_second["result"]["text"], "second",
            "{drained_second}"
        );
        assert_eq!(drained_second["result"]["count"], 0);
        assert!(matches!(
            receiver.try_recv(),
            Ok(crate::runtime::EngineCommand::Submit { .. })
        ));

        let empty = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                10,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-drain-3"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(empty["ok"], true, "{empty}");
        assert_eq!(empty["result"]["drained"], false);
        assert_eq!(empty["result"]["count"], 0);

        let third = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                11,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"third","idempotency_key":"queue-add-3"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(third["result"]["count"], 1, "{third}");
        let cleared = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                12,
                "queue-clear",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-clear-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(cleared["ok"], true, "{cleared}");
        assert_eq!(cleared["result"]["cleared"], true);
        assert_eq!(cleared["result"]["count"], 0);
        assert!(store.list_queued_messages(&thread.id).unwrap().is_empty());

        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "running", false)
            .unwrap();
        let busy = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                13,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"queue-drain-busy"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(busy["ok"], true, "{busy}");
        assert_eq!(busy["result"]["drained"], false);
        assert_eq!(busy["result"]["busy"], true);
        assert_eq!(busy["result"]["count"], 0);

        let actions: Vec<String> = store
            .list_audit_events(30)
            .unwrap()
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert_eq!(
            actions
                .iter()
                .filter(|action| *action == "queue.add")
                .count(),
            3
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| *action == "queue.delete")
                .count(),
            2,
            "two drains record queue.delete rows"
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| *action == "queue.clear")
                .count(),
            1
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| *action == "turn.submit_request")
                .count(),
            2
        );
    }

    #[cfg(unix)]
    #[test]
    fn queue_drain_prefixes_an_active_goal_and_keeps_the_queued_text() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "goal queue".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let pending_drains = link.pending_drains.clone();
        let engine = EnginePool::from_link(link);
        let request = |id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                operate.summary.grant_id, operate.secret
            )
        };

        let add = handle_socket_line(
            &store,
            home.path(),
            &request(
                1,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"follow up","idempotency_key":"goal-queue-add"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(add["ok"], true, "{add}");
        store
            .set_thread_goal(&thread.id, Some("ship the release"), false)
            .unwrap();

        let drained = handle_socket_line(
            &store,
            home.path(),
            &request(
                2,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"goal-queue-drain"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(drained["ok"], true, "{drained}");
        assert_eq!(drained["result"]["drained"], true);
        assert_eq!(
            drained["result"]["text"], "follow up",
            "the response reports the queued text, not the delivered prefix"
        );
        assert!(
            store.list_queued_messages(&thread.id).unwrap().is_empty(),
            "a drain removes the queued row once"
        );
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit { text, drain_id, .. }) => {
                assert_eq!(text, "[goal: ship the release]\nfollow up");
                let pending = pending_drains.lock().unwrap();
                let drain = pending
                    .get(&drain_id.expect("a drain carries its identity"))
                    .expect("the drain is pending");
                assert_eq!(drain.thread_id, thread.id);
                assert_eq!(
                    drain.queued_text, "follow up",
                    "the pending drain keeps the queued text so a refused drain restores it"
                );
            }
            other => panic!(
                "expected a queued submit, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }

        store
            .set_thread_goal(&thread.id, Some("ship the release"), true)
            .unwrap();
        let add_paused = handle_socket_line(
            &store,
            home.path(),
            &request(
                3,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"paused follow up","idempotency_key":"goal-queue-add-paused"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(add_paused["ok"], true, "{add_paused}");
        let drained_paused = handle_socket_line(
            &store,
            home.path(),
            &request(
                4,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"goal-queue-drain-paused"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(drained_paused["ok"], true, "{drained_paused}");
        assert_eq!(drained_paused["result"]["text"], "paused follow up");
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit { text, .. }) => {
                assert_eq!(text, "paused follow up", "a paused goal adds no prefix");
            }
            other => panic!(
                "expected a queued submit, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }
    }

    #[test]
    fn a_stale_echo_for_an_earlier_submit_keeps_a_pending_drain() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = scheduled_thread(&store.lock().unwrap(), work.path());
        let (_pool, link, mut receiver) = fake_pool_with_link(home.path(), work.path());
        let sinks = EngineEventSinks {
            steer_outcomes: link.steer_outcomes.clone(),
            pending_drains: link.pending_drains.clone(),
            turn_rejections: link.turn_rejections.clone(),
            store: store.clone(),
            home: home.path().to_path_buf(),
        };

        // A direct submit and a later queued drain carry the same delivered
        // text when a goal is active. The direct turn's echo can arrive after
        // the drain is registered; it must not clear the drain because it has
        // no drain identity.
        let drain_id = link
            .submit_queued(
                &thread.id,
                "[goal: ship]\ncontinue",
                "continue",
                crate::types::PermissionMode::Default,
            )
            .expect("the drain reaches the engine");
        assert!(receiver.try_recv().is_ok());
        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::UserEcho {
                thread_id: thread.id.clone(),
                turn: 1,
                text: "[goal: ship]\ncontinue".into(),
                provider: crate::types::ProviderKey::from(ProviderId::Codex),
                model: None,
                drain_id: None,
            },
        );
        assert!(
            sinks.pending_drains.lock().unwrap().contains_key(&drain_id),
            "a direct submit's echo leaves the drain pending"
        );
        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::TurnRejected {
                thread_id: thread.id.clone(),
                text: "[goal: ship]\ncontinue".into(),
                reason: "a turn is already running for this thread".into(),
                retry: false,
                drain_id: Some(drain_id),
            },
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&thread.id)
                .unwrap(),
            vec!["continue".to_string()],
            "the rejected drain restores the queued text despite the stale echo"
        );

        // A drain's own echo clears only its own record, so a later rejection
        // does not restore the same row twice.
        let second_id = link
            .submit_queued(
                &thread.id,
                "[goal: ship]\ncontinue",
                "continue",
                crate::types::PermissionMode::Default,
            )
            .expect("the second drain reaches the engine");
        assert_ne!(second_id, drain_id, "every drain gets a fresh identity");
        assert!(receiver.try_recv().is_ok());
        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::UserEcho {
                thread_id: thread.id.clone(),
                turn: 2,
                text: "[goal: ship]\ncontinue".into(),
                provider: crate::types::ProviderKey::from(ProviderId::Codex),
                model: None,
                drain_id: Some(second_id),
            },
        );
        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::TurnRejected {
                thread_id: thread.id.clone(),
                text: "[goal: ship]\ncontinue".into(),
                reason: "a turn is already running for this thread".into(),
                retry: false,
                drain_id: Some(second_id),
            },
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&thread.id)
                .unwrap(),
            vec!["continue".to_string()],
            "an accepted drain is not restored by a later rejection"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_goal_prefixed_drain_restores_the_queued_text_and_prefixes_once() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (home_dir, store) = claimed_store();
        let store = Arc::new(Mutex::new(store));
        let home = home_dir.path();
        let root = tempfile::tempdir().unwrap();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "goal queue retry".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let operate = mint(
            &store.lock().unwrap(),
            home,
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let sinks = EngineEventSinks {
            steer_outcomes: link.steer_outcomes.clone(),
            pending_drains: link.pending_drains.clone(),
            turn_rejections: link.turn_rejections.clone(),
            store: store.clone(),
            home: home.to_path_buf(),
        };
        let engine = EnginePool::from_link(link);
        let request = |id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                operate.summary.grant_id, operate.secret
            )
        };

        let add = handle_socket_line(
            &store.lock().unwrap(),
            home,
            &request(
                1,
                "queue-add",
                &format!(
                    r#"{{"thread":"{}","text":"follow up","idempotency_key":"goal-queue-retry-add"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(add["ok"], true, "{add}");
        store
            .lock()
            .unwrap()
            .set_thread_goal(&thread.id, Some("ship the release"), false)
            .unwrap();

        let first = handle_socket_line(
            &store.lock().unwrap(),
            home,
            &request(
                2,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"goal-queue-retry-drain-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(first["result"]["drained"], true, "{first}");
        let (delivered, drain_id) = match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit { text, drain_id, .. }) => {
                (text, drain_id.expect("a drain carries its identity"))
            }
            other => panic!(
                "expected a queued submit, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        };
        assert_eq!(delivered, "[goal: ship the release]\nfollow up");

        // The engine refused the drained turn (for example, the previous turn
        // still owns the thread). The queue must get its original text back.
        handle_engine_event(
            &sinks,
            crate::runtime::EngineEvent::TurnRejected {
                thread_id: thread.id.clone(),
                text: delivered,
                reason: "a turn is already running for this thread".into(),
                retry: false,
                drain_id: Some(drain_id),
            },
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&thread.id)
                .unwrap(),
            vec!["follow up".to_string()],
            "the refused drain restores the queued text without the goal prefix"
        );

        let second = handle_socket_line(
            &store.lock().unwrap(),
            home,
            &request(
                3,
                "queue-drain",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"goal-queue-retry-drain-2"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(second["result"]["drained"], true, "{second}");
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit { text, .. }) => {
                assert_eq!(
                    text, "[goal: ship the release]\nfollow up",
                    "the second drain prefixes the restored text exactly once"
                );
            }
            other => panic!(
                "expected a queued submit, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }
    }

    #[cfg(unix)]
    #[test]
    fn steer_and_interrupt_require_scope_and_record_audit() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "steer controls".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let outcomes = link.steer_outcomes.clone();
        let engine = EnginePool::from_link(link);
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                1,
                "steer",
                &format!(
                    r#"{{"thread":"{}","text":"focus","idempotency_key":"steer-read"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        outcomes.lock().unwrap().push(SteerOutcomeRecord {
            thread_id: thread.id.clone(),
            text: "focus".into(),
            delivered: true,
            reason: None,
        });
        let steered = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                2,
                "steer",
                &format!(
                    r#"{{"thread":"{}","text":"focus","idempotency_key":"steer-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(steered["ok"], true, "{steered}");
        assert_eq!(steered["result"]["accepted"], true);
        assert_eq!(steered["result"]["delivered"], true);
        assert_eq!(steered["result"]["rejected"], false);
        assert_eq!(steered["result"]["pending"], false);
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Steer { thread_id, text }) => {
                assert_eq!(thread_id, thread.id);
                assert_eq!(text, "focus");
            }
            other => panic!(
                "expected a steer command, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }

        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                3,
                "steer",
                &format!(
                    r#"{{"thread":"{}","text":"focus","idempotency_key":"steer-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["result"]["replayed"], true);
        assert!(receiver.try_recv().is_err(), "a replay steers nothing");

        let pending = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                4,
                "steer",
                &format!(
                    r#"{{"thread":"{}","text":"later","idempotency_key":"steer-2"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(pending["ok"], true, "{pending}");
        assert_eq!(pending["result"]["pending"], true);
        assert!(matches!(
            receiver.try_recv(),
            Ok(crate::runtime::EngineCommand::Steer { .. })
        ));
        outcomes.lock().unwrap().push(SteerOutcomeRecord {
            thread_id: thread.id.clone(),
            text: "later".into(),
            delivered: true,
            reason: None,
        });
        let status = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                5,
                "steer-status",
                &format!(r#"{{"thread":"{}","text":"later"}}"#, thread.id),
            ),
            Some(&engine),
        );
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["result"]["pending"], false);
        assert_eq!(status["result"]["delivered"], true);
        let consumed = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                6,
                "steer-status",
                &format!(r#"{{"thread":"{}","text":"later"}}"#, thread.id),
            ),
            Some(&engine),
        );
        assert_eq!(consumed["result"]["pending"], true);

        let denied_interrupt = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                7,
                "interrupt",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"interrupt-read"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(denied_interrupt["error"]["code"], "not_permitted");

        let interrupted = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                8,
                "interrupt",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"interrupt-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(interrupted["ok"], true, "{interrupted}");
        assert_eq!(interrupted["result"]["accepted"], true);
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Interrupt { thread_id }) => {
                assert_eq!(thread_id, thread.id);
            }
            other => panic!(
                "expected an interrupt command, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }
        let interrupt_replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &operate,
                9,
                "interrupt",
                &format!(
                    r#"{{"thread":"{}","idempotency_key":"interrupt-1"}}"#,
                    thread.id
                ),
            ),
            Some(&engine),
        );
        assert_eq!(interrupt_replay["ok"], true, "{interrupt_replay}");
        assert_eq!(interrupt_replay["result"]["replayed"], true);
        assert!(receiver.try_recv().is_err(), "a replay interrupts nothing");

        let actions: Vec<String> = store
            .list_audit_events(10)
            .unwrap()
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert_eq!(
            actions
                .iter()
                .filter(|action| *action == "turn.steer")
                .count(),
            2
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| *action == "turn.interrupt")
                .count(),
            1
        );
    }

    #[cfg(unix)]
    fn local_sources(root: &std::path::Path) -> crate::local_import::LocalSources {
        crate::local_import::LocalSources {
            claude_config_dir: root.join("claude"),
            codex_home: root.join("codex"),
            opencode_config_dir: root.join("opencode"),
            cursor_home: None,
            grok_home: None,
            gemini_home: None,
            opencode_bin: None,
            claude_skills_root: root.join("claude/skills"),
            codex_skills_root: root.join("codex/skills"),
            extra_skill_roots: Vec::new(),
            mcp_sources: crate::sync::HarnessMcpSources::from_baton_home(&root.join("baton")),
        }
    }

    #[cfg(unix)]
    #[test]
    fn retryable_lists_failed_turns_and_sessions_import_one_thread() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let sources = local_sources(root.path());
        std::fs::create_dir_all(sources.claude_config_dir.join("projects/fixture")).unwrap();
        std::fs::write(
            sources
                .claude_config_dir
                .join("projects/fixture/session.jsonl"),
            [
                serde_json::json!({
                    "type": "user",
                    "sessionId": "resume-fixture",
                    "cwd": root.path().to_string_lossy(),
                    "message": {"content": "Resume fixture prompt"},
                })
                .to_string(),
                serde_json::json!({
                    "type": "assistant",
                    "message": {"content": "Resume fixture reply"},
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();

        let listed = sessions_request(&store, &sources, json!(1), &json!({"args": {}}));
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["sessions"][0]["provider"], "claude");
        assert_eq!(
            listed["result"]["sessions"][0]["native_session_id"],
            "resume-fixture"
        );

        let imported = session_import_request(
            &store,
            home.path(),
            &sources,
            None,
            &operate.summary,
            json!(2),
            &json!({"args": {
                "provider": "claude",
                "session_id": "resume-fixture",
                "cwd": root.path().to_string_lossy(),
            }}),
        );
        assert_eq!(imported["ok"], true, "{imported}");
        let thread_id = imported["result"]["thread"]["id"].as_str().unwrap();
        let messages = store.list_messages(thread_id).unwrap();
        assert!(messages
            .iter()
            .any(|message| message.text == "Resume fixture prompt"));
        assert!(messages
            .iter()
            .any(|message| message.text == "Resume fixture reply"));
        let listed_again = sessions_request(&store, &sources, json!(3), &json!({"args": {}}));
        assert_eq!(
            listed_again["result"]["sessions"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0),
            0,
            "an imported session is no longer offered"
        );
        let audit: Vec<_> = store
            .list_audit_events(10)
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "local.import")
            .collect();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].actor, operate.summary.grant_id);

        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        store
            .set_turn_phase(&thread.id, 1, crate::types::TurnPhase::Failed)
            .unwrap();
        let retryable = retryable_request(
            &store,
            &read.summary,
            json!(4),
            &json!({"args": {"thread": thread.id}}),
        );
        assert_eq!(retryable["ok"], true, "{retryable}");
        assert_eq!(retryable["result"]["turns"][0]["turn"], 1);
        assert_eq!(retryable["result"]["turns"][0]["phase"], "failed");
        assert_eq!(retryable["result"]["turns"][0]["prompt_preview"], "open");
    }

    #[cfg(unix)]
    #[test]
    fn handoff_preview_and_skip_submit_use_the_existing_path() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        let preview = handoff_preview_request(
            &store,
            home.path(),
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id, "prompt": "next step"}}),
        );
        assert_eq!(preview["ok"], true, "{preview}");
        assert_eq!(preview["result"]["needed"], true);
        assert!(preview["result"]["unseen"].as_u64().unwrap() >= 1);
        assert!(preview["result"]["payload"]
            .as_str()
            .unwrap()
            .contains("next step"));

        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link);
        let submit_thread = store
            .create_thread(NewThread {
                title: "handoff submit".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let request = format!(
            r#"{{"v":1,"kind":"request","id":2,"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"continue","skip_handoff":true,"idempotency_key":"handoff-skip-1"}}}}"#,
            operate.summary.grant_id, operate.secret, submit_thread.id
        );
        let submitted = handle_socket_line(&store, home.path(), &request, Some(&engine));
        assert_eq!(submitted["ok"], true, "{submitted}");
        match receiver.try_recv() {
            Ok(crate::runtime::EngineCommand::Submit {
                skip_handoff, text, ..
            }) => {
                assert!(skip_handoff);
                assert_eq!(text, "continue");
            }
            other => panic!(
                "expected a submit command, got {}",
                if other.is_ok() {
                    "another command"
                } else {
                    "no command"
                }
            ),
        }
        let audit = store.list_audit_events(10).unwrap();
        assert!(audit
            .iter()
            .any(|event| event.action == "turn.submit_request"));
    }

    #[cfg(unix)]
    #[test]
    fn activity_reads_subagents_runs_and_audit_rows() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        store
            .add_subagent(
                &thread.id,
                1,
                "codex",
                Some("call-1"),
                "Explore",
                Some("map the repo"),
                Some("high"),
                "done",
                "2026-12-23T00:00:00Z",
                Some("2026-12-23T00:01:00Z"),
            )
            .unwrap();
        let subagents = subagents_request(
            &store,
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id}}),
        );
        assert_eq!(subagents["ok"], true, "{subagents}");
        assert_eq!(subagents["result"]["subagents"][0]["name"], "Explore");
        assert_eq!(subagents["result"]["subagents"][0]["status"], "done");

        let runs = orchestration_runs_request(&store, json!(2), &json!({"args": {}}));
        assert_eq!(runs["ok"], true, "{runs}");
        assert_eq!(runs["result"]["runs"].as_array().map(Vec::len), Some(0));

        let event = crate::audit::event(
            crate::audit::HOST_TERMINAL_ACTOR,
            "test",
            Some(&thread.id),
            Some(&thread.id),
            crate::audit::AuditAction::TurnSubmitRequest,
            &json!({"thread_id": thread.id}),
        )
        .unwrap();
        store.append_audit_event(&event).unwrap();
        let audit = audit_request(&store, json!(3), &json!({"args": {"limit": 10}}));
        assert_eq!(audit["ok"], true, "{audit}");
        assert!(audit["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["action"] == "turn.submit_request"));
        let filtered = audit_request(
            &store,
            json!(4),
            &json!({"args": {"thread": thread.id, "limit": 10}}),
        );
        assert!(filtered["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["thread_id"] == thread.id));
    }

    #[cfg(unix)]
    #[test]
    fn orchestration_runs_expose_worker_pane_fields() {
        let (_dir, store) = claimed_store();
        let thread = store
            .create_thread(NewThread {
                title: "worker-pane-idle".into(),
                cwd: "/tmp/eu-promo-checkout".into(),
                provider_key: None,
                current_provider: crate::types::ProviderId::Codex,
                current_model: Some("gpt-6.2-sol".into()),
            })
            .unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-worker-pane",
                "split the fix between two workers",
                crate::types::ProviderId::Codex,
                "gpt-6.2-sol",
                None,
                "{}",
                false,
            ))
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-worker-pane",
                run_id: "run-worker-pane",
                position: 1,
                title: "tax-rules",
                provider: &crate::types::ProviderId::Codex.into(),
                model: "gpt-6.2-sol",
                prompt: "Make EU promo codes apply after regional VAT",
                worktree_path: Some("/tmp/eu-promo-checkout"),
                branch: Some("fix/eu-promo-checkout"),
                commit_sha: None,
                thread_id: Some(&thread.id),
                status: "completed",
                text: Some("Done. Sent the result to the coordinator."),
                error: None,
                created_at: "2026-12-25T12:00:00.000Z",
                finished_at: Some("2026-12-25T12:00:38.000Z"),
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: Some("high"),
            })
            .unwrap();

        let runs = orchestration_runs_request(&store, json!(1), &json!({"args": {}}));
        assert_eq!(runs["ok"], true, "{runs}");
        let task = &runs["result"]["runs"][0]["tasks"][0];
        assert_eq!(task["id"], "task-worker-pane");
        assert_eq!(
            task["prompt"],
            "Make EU promo codes apply after regional VAT"
        );
        assert_eq!(task["text"], "Done. Sent the result to the coordinator.");
        assert_eq!(task["error"], serde_json::Value::Null);
        assert_eq!(task["reasoning_effort"], "high");
        assert_eq!(task["created_at"], "2026-12-25T12:00:00.000Z");
        assert_eq!(task["finished_at"], "2026-12-25T12:00:38.000Z");
        assert_eq!(task["thread_id"], thread.id);
        assert_eq!(task["branch"], "fix/eu-promo-checkout");
        assert_eq!(task["keep_open"], false);
        assert_eq!(task["auto_close"]["kept"], false);
        assert_eq!(task["auto_close"]["closes_at"], "2026-12-25T12:02:38.000Z");
    }

    #[cfg(unix)]
    #[test]
    fn worker_keep_open_requires_operate_clears_deadline_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-lifetime",
                "worker lifetime test",
                crate::types::ProviderId::Codex,
                "gpt-6.2-sol",
                None,
                "{}",
                false,
            ))
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-lifetime",
                run_id: "run-lifetime",
                position: 0,
                title: "promo-tests",
                provider: &crate::types::ProviderId::Codex.into(),
                model: "gpt-6.2-sol",
                prompt: "add regression tests",
                worktree_path: Some(&thread.cwd),
                branch: Some("fix/eu-promo"),
                commit_sha: None,
                thread_id: Some(&thread.id),
                status: "completed",
                text: Some("done"),
                error: None,
                created_at: "2026-12-25T12:00:00.000Z",
                finished_at: Some("2026-12-25T12:00:38.000Z"),
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        let req = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied = handle_socket_line(
            &store,
            home.path(),
            &req(&read, 1, "worker-keep-open", r#"{"task":"task-lifetime"}"#),
            None,
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let kept = handle_socket_line(
            &store,
            home.path(),
            &req(
                &operate,
                2,
                "worker-keep-open",
                r#"{"task":"task-lifetime"}"#,
            ),
            None,
        );
        assert_eq!(kept["ok"], true, "{kept}");
        assert_eq!(kept["result"]["kept"], true);
        assert_eq!(kept["result"]["changed"], true);
        assert_eq!(kept["result"]["auto_close"]["kept"], true);
        assert_eq!(
            kept["result"]["auto_close"]["closes_at"],
            serde_json::Value::Null
        );

        let again = handle_socket_line(
            &store,
            home.path(),
            &req(
                &operate,
                3,
                "worker-keep-open",
                r#"{"task":"task-lifetime"}"#,
            ),
            None,
        );
        assert_eq!(again["ok"], true, "{again}");
        assert_eq!(again["result"]["changed"], false);

        let runs = orchestration_runs_request(&store, json!(4), &json!({"args": {}}));
        let task = &runs["result"]["runs"][0]["tasks"][0];
        assert_eq!(task["keep_open"], true);
        assert_eq!(task["auto_close"]["kept"], true);
        assert_eq!(task["auto_close"]["closes_at"], serde_json::Value::Null);

        let audit: Vec<_> = store
            .list_audit_events(20)
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "worker.keep_open")
            .collect();
        assert_eq!(audit.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn changes_reads_latest_diff_and_checkpoints() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        store
            .add_message(
                &thread.id,
                1,
                "diff",
                Some("codex"),
                None,
                "diff --git a/demo.txt b/demo.txt",
            )
            .unwrap();
        store
            .add_checkpoint(&thread.id, 1, "refs/baton/checkpoints/demo")
            .unwrap();
        let diff = latest_diff_request(
            &store,
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id}}),
        );
        assert_eq!(diff["ok"], true, "{diff}");
        assert_eq!(diff["result"]["turn"], 1);
        assert_eq!(diff["result"]["diff"], "diff --git a/demo.txt b/demo.txt");
        let checkpoints = checkpoints_request(
            &store,
            &read.summary,
            json!(2),
            &json!({"args": {"thread": thread.id}}),
        );
        assert_eq!(checkpoints["ok"], true, "{checkpoints}");
        assert_eq!(checkpoints["result"]["checkpoints"][0]["turn"], 1);
        assert_eq!(
            checkpoints["result"]["checkpoints"][0]["git_ref"],
            "refs/baton/checkpoints/demo"
        );
        let missing = checkpoint_diff_request(
            &store,
            &read.summary,
            json!(3),
            &json!({"args": {"thread": thread.id, "turn": 99}}),
        );
        assert_eq!(missing["error"]["code"], "not_found");
    }

    #[cfg(unix)]
    #[test]
    fn files_search_and_read_stay_inside_the_project() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/main.rs"),
            "fn main() { println!(\"hello project\"); }\n",
        )
        .unwrap();
        let read_file = file_read_request(
            &store,
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id, "path": "src/main.rs"}}),
        );
        assert_eq!(read_file["ok"], true, "{read_file}");
        assert_eq!(read_file["result"]["kind"], "text");
        assert!(read_file["result"]["text"]
            .as_str()
            .unwrap()
            .contains("hello project"));
        let escaped = file_read_request(
            &store,
            &read.summary,
            json!(2),
            &json!({"args": {"thread": thread.id, "path": "../outside"}}),
        );
        assert_eq!(escaped["error"]["code"], "not_found");
        std::fs::write(dir.path().join("binary.dat"), [0u8, 1, 2]).unwrap();
        let binary = file_read_request(
            &store,
            &read.summary,
            json!(3),
            &json!({"args": {"thread": thread.id, "path": "binary.dat"}}),
        );
        assert_eq!(binary["error"]["code"], "malformed_line");

        if crate::doctor::find_executable("rg").is_some() {
            let files = files_request(
                &store,
                &read.summary,
                json!(4),
                &json!({"args": {"thread": thread.id, "query": "main"}}),
            );
            assert_eq!(files["ok"], true, "{files}");
            assert!(files["result"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|path| path == "src/main.rs"));
            let grep = grep_request(
                &store,
                &read.summary,
                json!(5),
                &json!({"args": {"thread": thread.id, "query": "hello project"}}),
            );
            assert_eq!(grep["ok"], true, "{grep}");
            assert!(grep["result"]["matches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|found| found["path"] == "src/main.rs" && found["line"] == 1));
        }
    }

    #[cfg(unix)]
    #[test]
    fn file_read_returns_bounded_image_previews_and_text_kinds() {
        let (dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();

        let image_path = dir.path().join("pixel.png");
        let image = image::RgbaImage::from_fn(2, 3, |x, y| {
            image::Rgba([(x * 80) as u8, (y * 60) as u8, 120, 255])
        });
        image
            .save_with_format(&image_path, image::ImageFormat::Png)
            .unwrap();
        let image_bytes = std::fs::metadata(&image_path).unwrap().len();
        assert!(image_bytes <= IMAGE_PREVIEW_BYTES);

        let preview = file_read_request(
            &store,
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id, "path": "pixel.png"}}),
        );
        assert_eq!(preview["ok"], true, "{preview}");
        assert_eq!(preview["result"]["kind"], "image");
        assert_eq!(preview["result"]["mime_type"], "image/png");
        assert_eq!(preview["result"]["width"], 2);
        assert_eq!(preview["result"]["height"], 3);
        assert_eq!(preview["result"]["bytes"], image_bytes);
        assert_eq!(preview["result"]["truncated"], false);
        assert!(preview["result"]["data_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(preview["result"].get("text").is_none());
        assert!(preview.to_string().len() < crate::native_host::MAX_HOST_TO_CHROME_BYTES);

        let mut padded = std::fs::read(&image_path).unwrap();
        padded.resize((IMAGE_PREVIEW_BYTES + 1) as usize, 0);
        std::fs::write(dir.path().join("large.png"), padded).unwrap();
        let large = file_read_request(
            &store,
            &read.summary,
            json!(2),
            &json!({"args": {"thread": thread.id, "path": "large.png"}}),
        );
        assert_eq!(large["ok"], true, "{large}");
        assert_eq!(large["result"]["kind"], "image");
        assert_eq!(large["result"]["truncated"], true);
        assert_eq!(large["result"]["width"], 2);
        assert_eq!(large["result"]["height"], 3);
        assert!(large["result"].get("data_url").is_none());
        assert!(large["result"]["bytes"].as_u64().unwrap() > IMAGE_PREVIEW_BYTES);

        std::fs::write(dir.path().join("people.csv"), "name,role\nAda,engineer\n").unwrap();
        let csv = file_read_request(
            &store,
            &read.summary,
            json!(3),
            &json!({"args": {"thread": thread.id, "path": "people.csv"}}),
        );
        assert_eq!(csv["ok"], true, "{csv}");
        assert_eq!(csv["result"]["kind"], "text");
        assert!(csv["result"]["text"]
            .as_str()
            .unwrap()
            .contains("Ada,engineer"));

        let pdf_bytes = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n";
        std::fs::write(dir.path().join("report.pdf"), pdf_bytes).unwrap();
        let pdf = file_read_request(
            &store,
            &read.summary,
            json!(6),
            &json!({"args": {"thread": thread.id, "path": "report.pdf"}}),
        );
        assert_eq!(pdf["ok"], true, "{pdf}");
        assert_eq!(pdf["result"]["kind"], "pdf");
        assert_eq!(pdf["result"]["mime_type"], "application/pdf");
        assert_eq!(pdf["result"]["bytes"], pdf_bytes.len());
        assert_eq!(pdf["result"]["truncated"], false);
        assert!(pdf["result"]["data_url"]
            .as_str()
            .unwrap()
            .starts_with("data:application/pdf;base64,"));
        assert!(pdf["result"].get("text").is_none());
        assert!(pdf.to_string().len() < crate::native_host::MAX_HOST_TO_CHROME_BYTES);

        let mut large_pdf = b"%PDF-1.4\n".to_vec();
        large_pdf.resize((PDF_PREVIEW_BYTES + 1) as usize, b' ');
        std::fs::write(dir.path().join("large.pdf"), &large_pdf).unwrap();
        let large_pdf_preview = file_read_request(
            &store,
            &read.summary,
            json!(7),
            &json!({"args": {"thread": thread.id, "path": "large.pdf"}}),
        );
        assert_eq!(large_pdf_preview["ok"], true, "{large_pdf_preview}");
        assert_eq!(large_pdf_preview["result"]["kind"], "pdf");
        assert_eq!(large_pdf_preview["result"]["truncated"], true);
        assert!(large_pdf_preview["result"].get("data_url").is_none());
        assert_eq!(large_pdf_preview["result"]["bytes"], PDF_PREVIEW_BYTES + 1);

        let mut prefixed_pdf = b"% leading comment\n".to_vec();
        prefixed_pdf.extend_from_slice(pdf_bytes);
        std::fs::write(dir.path().join("prefixed.pdf"), &prefixed_pdf).unwrap();
        let prefixed = file_read_request(
            &store,
            &read.summary,
            json!(8),
            &json!({"args": {"thread": thread.id, "path": "prefixed.pdf"}}),
        );
        assert_eq!(prefixed["ok"], true, "{prefixed}");
        assert_eq!(prefixed["result"]["kind"], "pdf");

        let mut late_pdf = vec![b'x'; (PDF_SNIFF_BYTES + 1) as usize];
        late_pdf.extend_from_slice(pdf_bytes);
        std::fs::write(dir.path().join("late.pdf"), &late_pdf).unwrap();
        let late = file_read_request(
            &store,
            &read.summary,
            json!(9),
            &json!({"args": {"thread": thread.id, "path": "late.pdf"}}),
        );
        assert_eq!(late["ok"], true, "{late}");
        assert_eq!(late["result"]["kind"], "text");

        let mut bmp = b"BM".to_vec();
        bmp.resize(64, 0);
        std::fs::write(dir.path().join("diagram.bmp"), bmp).unwrap();
        let unsupported = file_read_request(
            &store,
            &read.summary,
            json!(4),
            &json!({"args": {"thread": thread.id, "path": "diagram.bmp"}}),
        );
        assert_eq!(unsupported["ok"], false, "{unsupported}");
        assert!(unsupported["error"]["message"]
            .as_str()
            .unwrap()
            .contains("image format cannot be previewed"));

        std::fs::write(
            dir.path().join("bm-notes.txt"),
            "BM: a note that only looks like an image header\n",
        )
        .unwrap();
        let header_like_text = file_read_request(
            &store,
            &read.summary,
            json!(5),
            &json!({"args": {"thread": thread.id, "path": "bm-notes.txt"}}),
        );
        assert_eq!(header_like_text["ok"], true, "{header_like_text}");
        assert_eq!(header_like_text["result"]["kind"], "text");
    }

    #[test]
    fn image_preview_limit_fits_the_chrome_native_message_budget() {
        let base64 = (IMAGE_PREVIEW_BYTES.div_ceil(3) * 4) as usize;
        let worst_case = base64 + 4096 + 512;
        assert!(worst_case < crate::native_host::MAX_HOST_TO_CHROME_BYTES);
        let pdf_base64 = (PDF_PREVIEW_BYTES.div_ceil(3) * 4) as usize;
        assert!(pdf_base64 + 4096 + 512 < crate::native_host::MAX_HOST_TO_CHROME_BYTES);
        assert_eq!(
            image_preview_mime(image::ImageFormat::Png),
            Some("image/png")
        );
        assert_eq!(
            image_preview_mime(image::ImageFormat::Jpeg),
            Some("image/jpeg")
        );
        assert_eq!(
            image_preview_mime(image::ImageFormat::Gif),
            Some("image/gif")
        );
        assert_eq!(
            image_preview_mime(image::ImageFormat::WebP),
            Some("image/webp")
        );
        assert_eq!(image_preview_mime(image::ImageFormat::Bmp), None);
    }

    #[test]
    fn files_search_and_read_accept_a_cwd_without_a_thread() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        if crate::doctor::find_executable("rg").is_some() {
            let files = files_request(
                &store,
                &read.summary,
                json!(1),
                &json!({"args": {"cwd": dir.path(), "query": ""}}),
            );
            assert_eq!(files["ok"], true, "{files}");
            assert!(files["result"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|path| path == "src/main.rs"));
            let grep = grep_request(
                &store,
                &read.summary,
                json!(2),
                &json!({"args": {"cwd": dir.path(), "query": "fn main"}}),
            );
            assert_eq!(grep["ok"], true, "{grep}");
            assert!(grep["result"]["matches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|found| found["path"] == "src/main.rs" && found["line"] == 1));
        }
        let read_file = file_read_request(
            &store,
            &read.summary,
            json!(3),
            &json!({"args": {"cwd": dir.path(), "path": "src/main.rs"}}),
        );
        assert_eq!(read_file["ok"], true, "{read_file}");
        assert!(read_file["result"]["text"]
            .as_str()
            .unwrap()
            .contains("fn main"));

        let mut request = GrantRequest::new(vec![Scope::Read]);
        request.project_allowlist = vec![home.path().to_string_lossy().to_string()];
        let scoped = mint(&store, home.path(), &request).unwrap();
        let denied = files_request(
            &store,
            &scoped.summary,
            json!(4),
            &json!({"args": {"cwd": dir.path(), "query": ""}}),
        );
        assert_eq!(denied["ok"], false, "{denied}");
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        let missing = file_read_request(
            &store,
            &scoped.summary,
            json!(5),
            &json!({"args": {"cwd": dir.path().join("nope"), "path": "src/main.rs"}}),
        );
        assert_eq!(missing["ok"], false, "{missing}");
        assert_eq!(missing["error"]["code"], "wrong_project", "{missing}");
    }

    #[test]
    fn file_mutations_require_operate_stay_inside_the_project_and_audit() {
        let (dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };

        for command in ["file-create", "file-write", "file-delete"] {
            let denied = request(
                &read,
                1,
                command,
                json!({"thread": thread.id, "path": "a.txt"}),
            );
            assert_eq!(
                denied["error"]["code"], "not_permitted",
                "{command}: {denied}"
            );
        }

        let missing_path = request(&operate, 2, "file-create", json!({"thread": thread.id}));
        assert_eq!(
            missing_path["error"]["code"], "malformed_line",
            "{missing_path}"
        );
        let missing_folder = request(
            &operate,
            3,
            "file-create",
            json!({"thread": thread.id, "path": "notes/todo.txt"}),
        );
        assert_eq!(
            missing_folder["error"]["code"], "not_found",
            "{missing_folder}"
        );

        let created = request(
            &operate,
            4,
            "file-create",
            json!({"thread": thread.id, "path": "notes.txt", "text": "one\n"}),
        );
        assert_eq!(created["ok"], true, "{created}");
        assert_eq!(created["result"]["path"], "notes.txt");
        assert_eq!(created["result"]["bytes"], 4);
        let first_sha = created["result"]["sha256"].as_str().unwrap().to_string();
        assert_eq!(first_sha, crate::files::sha256_hex(b"one\n"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "one\n"
        );

        let duplicate = request(
            &operate,
            5,
            "file-create",
            json!({"thread": thread.id, "path": "notes.txt"}),
        );
        assert_eq!(duplicate["error"]["code"], "conflict", "{duplicate}");
        let missing_sha = request(
            &operate,
            6,
            "file-write",
            json!({"thread": thread.id, "path": "notes.txt", "text": "two\n"}),
        );
        assert_eq!(
            missing_sha["error"]["code"], "malformed_line",
            "{missing_sha}"
        );
        let stale = request(
            &operate,
            7,
            "file-write",
            json!({
                "thread": thread.id,
                "path": "notes.txt",
                "text": "two\n",
                "expected_sha256": "0".repeat(64),
            }),
        );
        assert_eq!(stale["error"]["code"], "conflict", "{stale}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "one\n"
        );
        let written = request(
            &operate,
            8,
            "file-write",
            json!({
                "thread": thread.id,
                "path": "notes.txt",
                "text": "two\n",
                "expected_sha256": first_sha,
            }),
        );
        assert_eq!(written["ok"], true, "{written}");
        let second_sha = written["result"]["sha256"].as_str().unwrap().to_string();
        assert_eq!(second_sha, crate::files::sha256_hex(b"two\n"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "two\n"
        );

        let preview = file_read_request(
            &store,
            &operate.summary,
            json!(9),
            &json!({"args": {"thread": thread.id, "path": "notes.txt"}}),
        );
        assert_eq!(preview["ok"], true, "{preview}");
        assert_eq!(preview["result"]["editable"], true, "{preview}");
        assert_eq!(preview["result"]["sha256"], second_sha, "{preview}");

        for (id, path) in [
            (10, "../outside.txt"),
            (11, "/etc/passwd"),
            (12, ".git/config"),
            (13, "sub/../notes.txt"),
        ] {
            let escaped = request(
                &operate,
                id,
                "file-write",
                json!({
                    "thread": thread.id,
                    "path": path,
                    "text": "x",
                    "expected_sha256": second_sha,
                }),
            );
            assert_eq!(
                escaped["error"]["code"], "malformed_line",
                "{path}: {escaped}"
            );
        }
        let delete_missing = request(
            &operate,
            14,
            "file-delete",
            json!({"thread": thread.id, "path": "ghost.txt", "expected_sha256": second_sha}),
        );
        assert_eq!(
            delete_missing["error"]["code"], "not_found",
            "{delete_missing}"
        );
        let stale_delete = request(
            &operate,
            15,
            "file-delete",
            json!({
                "thread": thread.id,
                "path": "notes.txt",
                "expected_sha256": first_sha,
            }),
        );
        assert_eq!(stale_delete["error"]["code"], "conflict", "{stale_delete}");
        assert!(dir.path().join("notes.txt").exists());
        let deleted = request(
            &operate,
            16,
            "file-delete",
            json!({
                "thread": thread.id,
                "path": "notes.txt",
                "expected_sha256": second_sha,
            }),
        );
        assert_eq!(deleted["ok"], true, "{deleted}");
        assert!(!dir.path().join("notes.txt").exists());

        let audits = store.list_audit_events(50).unwrap();
        for action in ["file.create", "file.write", "file.delete"] {
            assert_eq!(
                audits.iter().filter(|event| event.action == action).count(),
                1,
                "missing audit row for {action}"
            );
        }

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("secret.txt"), "keep").unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                dir.path().join("link.txt"),
            )
            .unwrap();
            let through_link = request(
                &operate,
                17,
                "file-write",
                json!({
                    "thread": thread.id,
                    "path": "link.txt",
                    "text": "x",
                    "expected_sha256": crate::files::sha256_hex(b"keep"),
                }),
            );
            assert_eq!(
                through_link["error"]["code"], "malformed_line",
                "{through_link}"
            );
            assert_eq!(
                std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
                "keep"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn usage_reports_rows_and_totals() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        store
            .add_usage(
                &thread.id,
                1,
                ProviderId::Codex,
                Some("gpt-test"),
                &crate::types::TurnUsage {
                    input_tokens: 100,
                    output_tokens: 40,
                    cache_read_tokens: 10,
                    cache_creation_tokens: 5,
                    cost_usd: Some(0.25),
                },
            )
            .unwrap();
        let usage = usage_request(
            &store,
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id}}),
        );
        assert_eq!(usage["ok"], true, "{usage}");
        assert_eq!(usage["result"]["totals"]["input_tokens"], 100);
        assert_eq!(usage["result"]["totals"]["output_tokens"], 40);
        assert_eq!(usage["result"]["totals"]["cache_read_tokens"], 10);
        assert_eq!(usage["result"]["totals"]["cache_creation_tokens"], 5);
        assert_eq!(usage["result"]["totals"]["cost_usd"], 0.25);
        assert_eq!(usage["result"]["rows"][0]["model"], "gpt-test");
    }

    #[test]
    fn status_reports_host_usage_totals() {
        let (_dir, store) = claimed_store();
        let thread = store.list_threads(None).unwrap().remove(0).id;
        let before = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":1,"command":"status","args":{"thread":null}}"#,
        )
        .unwrap();
        assert_eq!(before["result"]["usage"]["turns"], 0, "{before}");
        assert_eq!(before["result"]["usage"]["cost_usd"], 0.0);

        store
            .add_usage(
                &thread,
                1,
                ProviderId::Codex,
                Some("gpt-test"),
                &crate::types::TurnUsage {
                    input_tokens: 100,
                    output_tokens: 40,
                    cache_read_tokens: 10,
                    cache_creation_tokens: 5,
                    cost_usd: Some(0.25),
                },
            )
            .unwrap();
        store
            .add_usage(
                &thread,
                2,
                ProviderId::Codex,
                Some("gpt-test"),
                &crate::types::TurnUsage {
                    input_tokens: 50,
                    output_tokens: 10,
                    cache_read_tokens: 0,
                    cache_creation_tokens: 0,
                    cost_usd: None,
                },
            )
            .unwrap();
        let after = handle_line(
            &store,
            r#"{"v":1,"kind":"request","id":2,"command":"status","args":{"thread":null}}"#,
        )
        .unwrap();
        assert_eq!(after["result"]["usage"]["turns"], 2, "{after}");
        assert_eq!(after["result"]["usage"]["input_tokens"], 150);
        assert_eq!(after["result"]["usage"]["output_tokens"], 50);
        assert_eq!(after["result"]["usage"]["cost_usd"], 0.25);
    }

    #[cfg(unix)]
    #[test]
    fn worktrees_list_the_project_worktrees() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let thread = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("README.md"), "worktree fixture\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-q", "-m", "fixture"]);
        let linked = dir.path().join("linked");
        git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            linked.to_str().unwrap(),
        ]);
        let listed = worktrees_request(
            &store,
            &read.summary,
            json!(1),
            &json!({"args": {"thread": thread.id}}),
        );
        assert_eq!(listed["ok"], true, "{listed}");
        let worktrees = listed["result"]["worktrees"].as_array().unwrap();
        assert_eq!(worktrees.len(), 2);
        assert!(worktrees
            .iter()
            .any(|worktree| worktree["branch"] == "feature"));
        let canonical = dir.path().canonicalize().unwrap();
        assert!(worktrees.iter().any(|worktree| {
            worktree["path"].as_str() == Some(canonical.to_string_lossy().as_ref())
        }));
    }

    #[test]
    fn worktree_create_makes_a_named_worktree_and_audits() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(project.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(project.path().join("README.md"), "worktree fixture\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-q", "-m", "fixture"]);

        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let pty = crate::pty_host::PtyRegistry::default();
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: Value| {
            handle_socket_line_with_pty(
                &store,
                home.path(),
                &json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": args,
                })
                .to_string(),
                None,
                &pty,
            )
        };
        let cwd = project.path().to_string_lossy().to_string();

        let listed = request(&read, 1, "worktrees", json!({"cwd": &cwd}));
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["worktrees"].as_array().unwrap().len(), 1);

        let denied = request(
            &read,
            2,
            "worktree-create",
            json!({"cwd": &cwd, "branch": "feature/modal"}),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let invalid = request(
            &operate,
            3,
            "worktree-create",
            json!({"cwd": &cwd, "branch": "bad branch name"}),
        );
        assert_eq!(invalid["ok"], false, "{invalid}");
        assert_eq!(invalid["error"]["code"], "worktree_create_failed");

        let created = request(
            &operate,
            4,
            "worktree-create",
            json!({"cwd": &cwd, "branch": "feature/modal"}),
        );
        assert_eq!(created["ok"], true, "{created}");
        let path = created["result"]["path"].as_str().unwrap();
        assert!(std::path::Path::new(path).is_dir());
        assert_eq!(created["result"]["branch"], "feature/modal");

        let duplicate = request(
            &operate,
            5,
            "worktree-create",
            json!({"cwd": &cwd, "branch": "feature/modal"}),
        );
        assert_eq!(duplicate["ok"], false, "{duplicate}");

        let after = request(&read, 6, "worktrees", json!({"cwd": &cwd}));
        assert_eq!(after["result"]["worktrees"].as_array().unwrap().len(), 2);

        let audit = store.list_audit_events(20).unwrap();
        assert!(audit
            .iter()
            .any(|event| event.action == "worktree.create" && event.scope == "operate"));

        let not_git = tempfile::tempdir().unwrap();
        let plain = request(
            &operate,
            7,
            "worktree-create",
            json!({"cwd": not_git.path().to_string_lossy(), "branch": "feature/none"}),
        );
        assert_eq!(plain["error"]["code"], "invalid_project", "{plain}");
    }

    #[cfg(unix)]
    #[test]
    fn submit_refuses_a_bypass_thread() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "bypass".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_permission_mode(&thread.id, crate::types::PermissionMode::BypassPermissions)
            .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let refused = handle_socket_line(
            &store,
            home.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":1,"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"run","idempotency_key":"k-bypass"}}}}"#,
                operate.summary.grant_id, operate.secret, thread.id
            ),
            Some(&engine),
        );
        assert_eq!(refused["error"]["code"], "ceiling");
        assert!(!store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "turn.submit_request"));
    }

    #[cfg(unix)]
    #[test]
    fn submit_refuses_a_thread_above_the_grant_ceiling() {
        use crate::grants::{mint, GrantRequest, Scope};
        use crate::types::PermissionMode;

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let accepted_thread = store
            .create_thread(NewThread {
                title: "accept edits".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_permission_mode(&accepted_thread.id, PermissionMode::AcceptEdits)
            .unwrap();
        let default_thread = store
            .create_thread(NewThread {
                title: "default".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let mut default_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        default_request.permission_ceiling = PermissionMode::Default;
        let default_grant = mint(&store, home.path(), &default_request).unwrap();
        let mut accept_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        accept_request.permission_ceiling = PermissionMode::AcceptEdits;
        let accept_grant = mint(&store, home.path(), &accept_request).unwrap();
        let mut plan_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        plan_request.permission_ceiling = PermissionMode::Plan;
        let plan_grant = mint(&store, home.path(), &plan_request).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let request = |grant: &crate::grants::MintedGrant, thread: &str, id: u64| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{thread}","text":"remote hello","idempotency_key":"k-{id}"}}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let above = handle_socket_line(
            &store,
            home.path(),
            &request(&default_grant, &accepted_thread.id, 1),
            Some(&engine),
        );
        assert_eq!(above["error"]["code"], "ceiling");
        assert!(receiver.try_recv().is_err());

        let below = handle_socket_line(
            &store,
            home.path(),
            &request(&plan_grant, &default_thread.id, 2),
            Some(&engine),
        );
        assert_eq!(below["error"]["code"], "ceiling");
        assert!(receiver.try_recv().is_err());

        let accepted = handle_socket_line(
            &store,
            home.path(),
            &request(&accept_grant, &accepted_thread.id, 3),
            Some(&engine),
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert!(receiver.try_recv().is_ok());
    }

    #[test]
    fn a_finished_turn_drops_its_pending_approvals() {
        let mut approvals = RemoteApprovals::default();
        let (first, mut first_receiver) = tokio::sync::oneshot::channel();
        let (second, _second_receiver) = tokio::sync::oneshot::channel();
        approvals.insert(
            "thread-1".into(),
            "req-1".into(),
            "command".into(),
            "first".into(),
            Vec::new(),
            first,
        );
        approvals.insert(
            "thread-2".into(),
            "req-2".into(),
            "command".into(),
            "second".into(),
            Vec::new(),
            second,
        );
        approvals.clear_thread("thread-1");
        assert!(first_receiver.try_recv().is_err());
        let listed = approvals.list(None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["request_id"], "req-2");
    }

    #[cfg(unix)]
    #[test]
    fn approvals_require_approve_scope_and_answer_once() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let approve = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Approve]),
        )
        .unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut wrong_request = GrantRequest::new(vec![Scope::Read, Scope::Approve]);
        wrong_request.project_allowlist = vec![outside
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let wrong = mint(&store, home.path(), &wrong_request).unwrap();
        let thread = store.list_threads(None).unwrap().remove(0);
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let (respond, mut decision_receiver) = tokio::sync::oneshot::channel();
        link.approvals.lock().unwrap().insert(
            thread.id.clone(),
            "req-1".into(),
            "command".into(),
            "run tests".into(),
            Vec::new(),
            respond,
        );
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied_list = handle_socket_line(
            &store,
            home.path(),
            &request(&wrong, 1, "approvals", "{}"),
            Some(&engine),
        );
        assert_eq!(denied_list["error"]["code"], "not_permitted");
        let denied_answer = handle_socket_line(
            &store,
            home.path(),
            &request(
                &wrong,
                2,
                "respond",
                r#"{"request":"req-1","choice":"accept","idempotency_key":"k-wrong-project"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(denied_answer["error"]["code"], "not_permitted");

        let listed = handle_socket_line(
            &store,
            home.path(),
            &request(&read, 1, "approvals", "{}"),
            Some(&engine),
        );
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["approvals"][0]["request_id"], "req-1");
        assert_eq!(
            listed["result"]["approvals"][0]["choices"][0]["id"],
            "accept"
        );

        let denied = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                2,
                "respond",
                r#"{"request":"req-1","choice":"accept","idempotency_key":"k-read"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let wrong = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                3,
                "respond",
                r#"{"request":"req-1","choice":"missing","idempotency_key":"k-wrong"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(wrong["error"]["code"], "not_found");
        assert!(engine.list_approvals(&[], None).len() == 1);

        let accepted = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                4,
                "respond",
                r#"{"request":"req-1","choice":"accept","idempotency_key":"k-respond"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert_eq!(accepted["result"]["answered"], true);
        assert_eq!(accepted["result"]["decision"], "accept");
        assert_eq!(
            decision_receiver.try_recv().unwrap(),
            crate::types::ApprovalDecision::Accept
        );
        assert!(engine.list_approvals(&[], None).is_empty());

        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                5,
                "respond",
                r#"{"request":"req-1","choice":"accept","idempotency_key":"k-respond"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["result"]["replayed"], true);

        let again = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                6,
                "respond",
                r#"{"request":"req-1","choice":"accept","idempotency_key":"k-other"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(again["error"]["code"], "not_found");

        let events = store.list_audit_events(20).unwrap();
        let event = events
            .iter()
            .find(|event| event.action == "approval.decide")
            .expect("the answer writes its row");
        assert_eq!(event.actor, approve.summary.grant_id);
        assert_eq!(event.confirmation, crate::audit::SOCKET_GRANT_CONFIRMATION);
        assert_eq!(event.scope, crate::audit::APPROVE_SCOPE);
        assert_eq!(event.target.as_deref(), Some("req-1"));
        assert_eq!(event.thread_id.as_deref(), Some(thread.id.as_str()));
        assert_eq!(
            events
                .iter()
                .filter(|event| event.action == "approval.decide")
                .count(),
            1,
            "a replay does not write a second row"
        );
    }

    #[test]
    fn remote_question_json_is_redacted_and_keeps_the_option_id() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let secret = "sk-live-abcdef123456";
        std::fs::write(
            home.path().join("config.json"),
            format!(r#"{{"codex":{{"api_key":"{secret}"}}}}"#),
        )
        .unwrap();
        let secrets = event_secrets(home.path(), root.path());
        let (respond, _answer) = tokio::sync::oneshot::channel();
        let mut event = crate::adapters::TurnEvent::QuestionRequest {
            id: "q-1".into(),
            questions: vec![crate::types::QuestionPrompt {
                id: "p1".into(),
                header: "Pick".into(),
                question: format!("which {secret}"),
                options: vec![crate::types::QuestionOption {
                    id: String::new(),
                    label: format!("use {secret}"),
                    description: format!("about {secret}"),
                }],
                allow_custom: false,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            }],
            source: None,
            respond,
        };
        crate::runtime::redact_turn_event(&mut event, &secrets);
        let (questions, respond) = match event {
            crate::adapters::TurnEvent::QuestionRequest {
                questions, respond, ..
            } => (questions, respond),
            _ => panic!("expected a question event"),
        };
        let mut pending = RemoteQuestions::default();
        pending.insert("thread-1".into(), "q-1".into(), questions, respond);
        let listed = pending.list(None);
        let rendered = serde_json::to_string(&listed).unwrap();
        assert!(!rendered.contains(secret), "{rendered}");
        assert!(rendered.contains(crate::redact::PLACEHOLDER), "{rendered}");
        assert_eq!(listed[0]["questions"][0]["options"][0]["id"], "option-0");
    }

    #[test]
    fn a_finished_turn_drops_its_pending_questions() {
        let mut questions = RemoteQuestions::default();
        let (first, mut first_receiver) = tokio::sync::oneshot::channel();
        questions.insert("thread-1".into(), "q-1".into(), Vec::new(), first);
        questions.clear_thread("thread-1");
        assert!(first_receiver.try_recv().is_err());
        assert!(questions.list(None).is_empty());
    }

    #[test]
    fn remote_question_take_enforces_the_multi_select_cap() {
        let mut pending = RemoteQuestions::default();
        let (respond, _answer) = tokio::sync::oneshot::channel();
        pending.insert(
            "thread-1".into(),
            "q-1".into(),
            vec![crate::types::QuestionPrompt {
                id: "files".into(),
                header: "Files".into(),
                question: "Which files?".into(),
                options: vec![
                    crate::types::QuestionOption::with_id("a", "Alpha", ""),
                    crate::types::QuestionOption::with_id("b", "Beta", ""),
                ],
                allow_custom: false,
                multi_select: true,
                max_selections: Some(1),
                secret: false,
                single_line: false,
            }],
            respond,
        );
        let listed = pending.list(Some("thread-1"));
        assert_eq!(listed[0]["questions"][0]["max_selections"], 1);
        let over = pending.take(
            "q-1",
            &[crate::types::QuestionAnswer {
                id: "files".into(),
                answers: vec!["a".into(), "b".into()],
            }],
        );
        assert!(matches!(over, Err(QuestionTakeError::Invalid(_))));
        assert_eq!(
            pending.list(None).len(),
            1,
            "a refused answer leaves the question pending"
        );
        let taken = pending
            .take(
                "q-1",
                &[crate::types::QuestionAnswer {
                    id: "files".into(),
                    answers: vec!["a".into()],
                }],
            )
            .unwrap_or_else(|_| panic!("one option is within the cap"));
        assert_eq!(taken.answers[0].answers, vec!["a".to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn submit_answers_a_single_free_text_question() {
        use crate::grants::{mint, GrantRequest, Scope};
        use crate::types::{QuestionAnswer, QuestionPrompt};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let grant = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate, Scope::Approve]),
        )
        .unwrap();
        let thread = store.list_threads(None).unwrap().remove(0);
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let (respond, mut answer_receiver) = tokio::sync::oneshot::channel();
        link.questions.lock().unwrap().insert(
            thread.id.clone(),
            "q-submit".into(),
            vec![QuestionPrompt {
                id: "name".into(),
                header: "Name".into(),
                question: "What name?".into(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            }],
            respond,
        );
        let request = format!(
            r#"{{"v":1,"kind":"request","id":1,"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"blue","idempotency_key":"submit-answer"}}}}"#,
            grant.summary.grant_id, grant.secret, thread.id
        );
        let response = handle_socket_line(&store, home.path(), &request, Some(&engine));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["answered"], true);
        assert_eq!(response["result"]["accepted"], true);
        assert_eq!(response["result"]["request_id"], "q-submit");
        assert_eq!(
            answer_receiver.try_recv().unwrap(),
            vec![QuestionAnswer {
                id: "name".into(),
                answers: vec!["blue".into()]
            }]
        );
        assert!(engine.list_questions(&[], None).is_empty());
        assert!(store
            .list_audit_events(20)
            .unwrap()
            .iter()
            .any(|event| event.action == "question.answer"));

        let operate = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let (respond, _receiver) = tokio::sync::oneshot::channel();
        link.questions.lock().unwrap().insert(
            thread.id.clone(),
            "q-denied".into(),
            vec![QuestionPrompt {
                id: "note".into(),
                header: "Note".into(),
                question: "Anything else?".into(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            }],
            respond,
        );
        let denied = format!(
            r#"{{"v":1,"kind":"request","id":2,"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"private","idempotency_key":"submit-denied"}}}}"#,
            operate.summary.grant_id, operate.secret, thread.id
        );
        let denied = handle_socket_line(&store, home.path(), &denied, Some(&engine));
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        assert_eq!(engine.list_questions(&[], None).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn questions_require_approve_scope_and_answer_once() {
        use crate::grants::{mint, GrantRequest, Scope};
        use crate::types::{QuestionAnswer, QuestionOption, QuestionPrompt};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let approve = mint(
            &store,
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Approve]),
        )
        .unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut wrong_request = GrantRequest::new(vec![Scope::Read, Scope::Approve]);
        wrong_request.project_allowlist = vec![outside
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let wrong = mint(&store, home.path(), &wrong_request).unwrap();
        let thread = store.list_threads(None).unwrap().remove(0);
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let (respond, mut answer_receiver) = tokio::sync::oneshot::channel();
        let prompts = vec![
            QuestionPrompt {
                id: "features".into(),
                header: "Features".into(),
                question: "Which features?".into(),
                options: vec![
                    QuestionOption {
                        id: String::new(),
                        label: "CI".into(),
                        description: String::new(),
                    },
                    QuestionOption {
                        id: String::new(),
                        label: "Installer".into(),
                        description: String::new(),
                    },
                ],
                allow_custom: false,
                multi_select: true,
                max_selections: None,
                secret: false,
                single_line: false,
            },
            QuestionPrompt {
                id: "note".into(),
                header: "Note".into(),
                question: "Anything else?".into(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: true,
                single_line: false,
            },
        ];
        link.questions.lock().unwrap().insert(
            thread.id.clone(),
            "q-1".into(),
            prompts.clone(),
            respond,
        );
        let request = |grant: &crate::grants::MintedGrant, id: u64, command: &str, args: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"{command}","grant_id":"{}","secret":"{}","args":{args}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let denied_list = handle_socket_line(
            &store,
            home.path(),
            &request(&wrong, 1, "questions", "{}"),
            Some(&engine),
        );
        assert_eq!(denied_list["error"]["code"], "not_permitted");
        let denied_answer = handle_socket_line(
            &store,
            home.path(),
            &request(
                &wrong,
                2,
                "answer",
                r#"{"request":"q-1","answers":{"features":["CI"],"note":""},"idempotency_key":"q-wrong-project"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(denied_answer["error"]["code"], "not_permitted");

        let listed = handle_socket_line(
            &store,
            home.path(),
            &request(&read, 1, "questions", "{}"),
            Some(&engine),
        );
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["questions"][0]["request_id"], "q-1");
        assert_eq!(
            listed["result"]["questions"][0]["questions"][0]["options"][0]["label"],
            "CI"
        );

        let denied = handle_socket_line(
            &store,
            home.path(),
            &request(
                &read,
                2,
                "answer",
                r#"{"request":"q-1","answers":{"features":["CI"],"note":"x"},"idempotency_key":"q-read"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(denied["error"]["code"], "not_permitted");

        let missing = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                3,
                "answer",
                r#"{"request":"q-1","answers":{"features":["CI"]},"idempotency_key":"q-missing"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(missing["error"]["code"], "malformed_line");

        let unknown = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                4,
                "answer",
                r#"{"request":"q-1","answers":{"features":["Android"],"note":"x"},"idempotency_key":"q-unknown"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(unknown["error"]["code"], "malformed_line");

        let accepted = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                5,
                "answer",
                r#"{"request":"q-1","answers":{"features":["CI","Installer"],"note":"private"},"idempotency_key":"q-answer"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert_eq!(accepted["result"]["answered"], true);
        assert_eq!(accepted["result"]["prompts"], 2);
        let answers = answer_receiver.try_recv().unwrap();
        assert_eq!(
            answers,
            vec![
                QuestionAnswer {
                    id: "features".into(),
                    answers: vec!["CI".into(), "Installer".into()]
                },
                QuestionAnswer {
                    id: "note".into(),
                    answers: vec!["private".into()]
                }
            ]
        );
        assert!(engine.list_questions(&[], None).is_empty());

        let messages = store.list_messages(&thread.id).unwrap();
        let answer_row = messages.last().expect("the answered card is a row");
        assert_eq!(answer_row.role, "user");
        assert!(
            answer_row.text.contains("Which features?"),
            "{}",
            answer_row.text
        );
        assert!(
            answer_row.text.contains("CI, Installer"),
            "{}",
            answer_row.text
        );
        assert!(
            answer_row.text.contains("Anything else?"),
            "{}",
            answer_row.text
        );
        assert!(answer_row.text.contains("***"), "{}", answer_row.text);
        assert!(!answer_row.text.contains("private"), "{}", answer_row.text);

        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                6,
                "answer",
                r#"{"request":"q-1","answers":{"features":["CI"],"note":""},"idempotency_key":"q-answer"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["result"]["replayed"], true);

        let again = handle_socket_line(
            &store,
            home.path(),
            &request(
                &approve,
                7,
                "answer",
                r#"{"request":"q-1","answers":{"features":["CI"],"note":""},"idempotency_key":"q-other"}"#,
            ),
            Some(&engine),
        );
        assert_eq!(again["error"]["code"], "not_found");

        let events = store.list_audit_events(20).unwrap();
        let event = events
            .iter()
            .find(|event| event.action == "question.answer")
            .expect("the answer writes its row");
        assert_eq!(event.actor, approve.summary.grant_id);
        assert_eq!(event.confirmation, crate::audit::SOCKET_GRANT_CONFIRMATION);
        assert_eq!(event.scope, crate::audit::APPROVE_SCOPE);
        assert_eq!(event.target.as_deref(), Some("q-1"));
        assert_eq!(event.thread_id.as_deref(), Some(thread.id.as_str()));
        let expected = crate::audit::payload_digest(&crate::audit::question_answer_payload(
            "q-1",
            &prompts,
            &[
                QuestionAnswer {
                    id: "features".into(),
                    answers: vec!["CI".into(), "Installer".into()],
                },
                QuestionAnswer {
                    id: "note".into(),
                    answers: vec!["private".into()],
                },
            ],
        ))
        .unwrap();
        assert_eq!(event.payload_digest, expected);
        assert_eq!(
            events
                .iter()
                .filter(|event| event.action == "question.answer")
                .count(),
            1,
            "a replay does not write a second row"
        );
        assert_eq!(
            store.list_messages(&thread.id).unwrap().len(),
            2,
            "the seeded prompt plus one answer row; a replay adds none"
        );
    }

    #[cfg(unix)]
    #[test]
    fn submit_refuses_a_project_outside_the_grant_allowlist() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let sibling = tempfile::tempdir().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "allowed".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let mut wrong_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        wrong_request.project_allowlist = vec![sibling
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let wrong = mint(&store, home.path(), &wrong_request).unwrap();
        let mut right_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        right_request.project_allowlist = vec![root
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let right = mint(&store, home.path(), &right_request).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let request = |grant: &crate::grants::MintedGrant, id: u64| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"submit","grant_id":"{}","secret":"{}","args":{{"thread":"{}","text":"remote hello","idempotency_key":"k-{id}"}}}}"#,
                grant.summary.grant_id, grant.secret, thread.id
            )
        };

        let refused = handle_socket_line(&store, home.path(), &request(&wrong, 1), Some(&engine));
        assert_eq!(refused["error"]["code"], "not_permitted");
        assert!(receiver.try_recv().is_err());

        let accepted = handle_socket_line(&store, home.path(), &request(&right, 2), Some(&engine));
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert!(receiver.try_recv().is_ok());
    }

    #[test]
    fn retry_requires_a_failed_turn_and_replays_one_key() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "retry".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(
                &thread.id,
                1,
                "user",
                Some("codex"),
                None,
                "original prompt",
            )
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("m"))
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, crate::types::TurnPhase::Failed, Some("boom"))
            .unwrap();
        let mut grant_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        grant_request.project_allowlist = vec![root
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let grant = mint(&store, home.path(), &grant_request).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link.clone());
        let request = |id: u64, key: &str, thread_id: &str, turn: i64| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"retry","grant_id":"{}","secret":"{}","args":{{"thread":"{thread_id}","turn":{turn},"idempotency_key":"{key}"}}}}"#,
                grant.summary.grant_id, grant.secret
            )
        };

        let first = handle_socket_line(
            &store,
            home.path(),
            &request(1, "r-1", &thread.id, 1),
            Some(&engine),
        );
        assert_eq!(first["ok"], true, "{first}");
        match receiver.try_recv().expect("the retry reaches the engine") {
            crate::runtime::EngineCommand::Submit {
                text,
                retry,
                automatic: false,
                skip_handoff,
                expected_provider,
                ..
            } => {
                assert_eq!(text, "original prompt");
                assert!(retry);
                assert!(skip_handoff);
                assert_eq!(
                    expected_provider,
                    Some(crate::types::ProviderKey::from(ProviderId::Codex))
                );
            }
            _ => panic!("expected a submit command"),
        }
        let replay = handle_socket_line(
            &store,
            home.path(),
            &request(2, "r-1", &thread.id, 1),
            Some(&engine),
        );
        assert_eq!(replay["result"]["replayed"], true, "{replay}");
        assert!(
            receiver.try_recv().is_err(),
            "a replay starts no second turn"
        );

        let missing = handle_socket_line(
            &store,
            home.path(),
            &request(3, "r-2", &thread.id, 2),
            Some(&engine),
        );
        assert_eq!(missing["error"]["code"], "not_retryable", "{missing}");

        store.enqueue_message(&thread.id, "queued").unwrap();
        let queued = handle_socket_line(
            &store,
            home.path(),
            &request(4, "r-3", &thread.id, 1),
            Some(&engine),
        );
        assert_eq!(queued["error"]["code"], "queue", "{queued}");

        let covered = store
            .create_thread(NewThread {
                title: "covered".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(&covered.id, 1, "user", Some("codex"), None, "old prompt")
            .unwrap();
        store
            .start_turn_record(&covered.id, 1, ProviderId::Codex, Some("m"))
            .unwrap();
        store
            .finish_turn_record(
                &covered.id,
                1,
                crate::types::TurnPhase::Failed,
                Some("boom"),
            )
            .unwrap();
        store
            .upsert_provider_session(&covered.id, ProviderId::Codex, "native-covered", None, None)
            .unwrap();
        store
            .mark_provider_session_covered(&covered.id, ProviderId::Codex, 2)
            .unwrap();
        let refused = handle_socket_line(
            &store,
            home.path(),
            &request(5, "r-4", &covered.id, 1),
            Some(&engine),
        );
        assert_eq!(refused["error"]["code"], "session_coverage", "{refused}");
    }

    #[test]
    fn remote_retry_honors_session_binding_changes() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"work":{},"personal":{}}}}"#,
        )
        .unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "retry profile".into(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(
                &thread.id,
                1,
                "user",
                Some("codex"),
                None,
                "original prompt",
            )
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("m"))
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, crate::types::TurnPhase::Failed, Some("boom"))
            .unwrap();
        let mut grant_request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        grant_request.project_allowlist = vec![root
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let grant = mint(&store, home.path(), &grant_request).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let link = EngineLink::new(
            sender,
            home.path().to_path_buf(),
            root.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let engine = EnginePool::from_link(link);
        let request = |id: u64, key: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"retry","grant_id":"{}","secret":"{}","args":{{"thread":"{}","turn":1,"idempotency_key":"{key}"}}}}"#,
                grant.summary.grant_id, grant.secret, thread.id
            )
        };
        let expect_skip =
            |receiver: &mut tokio::sync::mpsc::UnboundedReceiver<crate::runtime::EngineCommand>,
             expected: bool,
             why: &str| {
                match receiver.try_recv().expect("the retry reaches the engine") {
                    crate::runtime::EngineCommand::Submit { skip_handoff, .. } => {
                        assert_eq!(skip_handoff, expected, "{why}")
                    }
                    _ => panic!("expected a submit command"),
                }
            };

        // A session opened under work is stale for a thread pinned to personal.
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "personal")
            .unwrap();
        store
            .upsert_provider_session_with_profile(
                &thread.id,
                ProviderId::Codex,
                "native-work",
                None,
                None,
                Some("work"),
            )
            .unwrap();
        let first =
            handle_socket_line(&store, home.path(), &request(1, "r-profile"), Some(&engine));
        assert_eq!(first["ok"], true, "{first}");
        expect_skip(&mut receiver, false, "a stale binding carries the handoff");

        // Returning to the session's own profile without a turn keeps it valid.
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let second = handle_socket_line(&store, home.path(), &request(2, "r-back"), Some(&engine));
        assert_eq!(second["ok"], true, "{second}");
        expect_skip(&mut receiver, true, "the matching session needs no handoff");

        // A turn on personal replaced the session; returning to work is stale.
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "personal")
            .unwrap();
        store
            .upsert_provider_session_with_profile(
                &thread.id,
                ProviderId::Codex,
                "native-personal",
                None,
                None,
                Some("personal"),
            )
            .unwrap();
        store
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let third = handle_socket_line(&store, home.path(), &request(3, "r-away"), Some(&engine));
        assert_eq!(third["ok"], true, "{third}");
        expect_skip(
            &mut receiver,
            false,
            "a session replaced on another profile needs a fresh handoff",
        );

        // Deleting the profile that opened the session detaches it into a
        // stale row; the next remote retry still carries the handoff.
        store
            .clear_profile_references(ProviderId::Codex, "personal")
            .unwrap();
        let fourth =
            handle_socket_line(&store, home.path(), &request(4, "r-delete"), Some(&engine));
        assert_eq!(fourth["ok"], true, "{fourth}");
        expect_skip(
            &mut receiver,
            false,
            "a deleted profile's detached session needs a fresh handoff",
        );
    }

    #[test]
    fn pool_interactions_follow_the_project_allowlist() {
        let home = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let (first_sender, _first_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (second_sender, _second_receiver) = tokio::sync::mpsc::unbounded_channel();
        let first_link = EngineLink::new(
            first_sender,
            home.path().to_path_buf(),
            first.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let second_link = EngineLink::new(
            second_sender,
            home.path().to_path_buf(),
            second.path().to_path_buf(),
            Arc::new(Mutex::new(RemoteApprovals::default())),
            Arc::new(Mutex::new(RemoteQuestions::default())),
        );
        let (first_approval, _first_decision) = tokio::sync::oneshot::channel();
        first_link.approvals.lock().unwrap().insert(
            "thread-a".into(),
            "approval-a".into(),
            "command".into(),
            "first".into(),
            Vec::new(),
            first_approval,
        );
        let (second_approval, _second_decision) = tokio::sync::oneshot::channel();
        second_link.approvals.lock().unwrap().insert(
            "thread-b".into(),
            "approval-b".into(),
            "command".into(),
            "second".into(),
            Vec::new(),
            second_approval,
        );
        let (second_question, _second_answers) = tokio::sync::oneshot::channel();
        second_link.questions.lock().unwrap().insert(
            "thread-b".into(),
            "question-b".into(),
            Vec::new(),
            second_question,
        );
        let pool = EnginePool::from_links(vec![first_link, second_link]);
        let first_root = first
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let second_root = second
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let missing = first.path().join("missing").to_string_lossy().to_string();

        let allowed_first = std::slice::from_ref(&first_root);
        let allowed_second = std::slice::from_ref(&second_root);
        assert!(pool.has_allowed_engine(allowed_first));
        assert!(!pool.has_allowed_engine(&[missing]));
        let listed = pool.list_approvals(allowed_first, None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["request_id"], "approval-a");
        assert_eq!(pool.list_questions(allowed_first, None).len(), 0);
        assert_eq!(
            pool.list_questions(allowed_second, None)[0]["request_id"],
            "question-b"
        );
        assert!(
            pool.take_approval(allowed_first, "approval-b", "accept")
                .is_none(),
            "a request from an excluded project is not visible"
        );
        assert!(
            pool.take_approval(allowed_second, "approval-b", "accept")
                .is_some(),
            "the allowed project can answer its own request"
        );
    }

    #[cfg(unix)]
    #[test]
    fn renew_parses_a_grant_id_and_days() {
        let (grant_id, days) = parse_renew(vec!["00000000-0000-4000-8000-000000000000"]).unwrap();
        assert_eq!(grant_id, "00000000-0000-4000-8000-000000000000");
        assert_eq!(days, crate::grants::DEFAULT_GRANT_DAYS);

        let (grant_id, days) = parse_renew(vec!["grant", "--days", "7"]).unwrap();
        assert_eq!(grant_id, "grant");
        assert_eq!(days, 7);

        let error = parse_renew(Vec::new()).unwrap_err();
        assert!(error.to_string().contains("needs a grant id"), "{error}");
        let error = parse_renew(vec!["a", "b"]).unwrap_err();
        assert!(
            error.to_string().contains("exactly one grant id"),
            "{error}"
        );
        let error = parse_renew(vec!["a", "--days"]).unwrap_err();
        assert!(
            error.to_string().contains("--days needs a number"),
            "{error}"
        );
        let error = parse_renew(vec!["a", "--bogus"]).unwrap_err();
        assert!(
            error.to_string().contains("unknown renew option"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn trust_needs_the_trust_scope_and_writes_the_digest_with_an_audit_row() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join("baton.json"),
            r#"{"worktree":{"setup":["echo setup"]}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let mut request = GrantRequest::new(vec![Scope::Trust]);
        request.project_allowlist = vec![project
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()];
        let trust = mint(&store, home.path(), &request).unwrap();
        let body = |grant: &crate::grants::MintedGrant, id: u64| {
            let project = project.path().canonicalize().unwrap();
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"trust","grant_id":"{}","secret":"{}","args":{{"project":{}}}}}"#,
                grant.summary.grant_id,
                grant.secret,
                serde_json::to_string(&project.to_string_lossy().to_string()).unwrap()
            )
        };
        let denied = handle_socket_line(&store, home.path(), &body(&read, 1), None);
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");

        let allowed = handle_socket_line(&store, home.path(), &body(&trust, 2), None);
        assert_eq!(allowed["result"]["trusted"], true, "{allowed}");
        let root = project
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let stored = store
            .project_trust_digest(&root)
            .unwrap()
            .expect("the trust row is stored");
        assert_eq!(
            Some(stored.as_str()),
            allowed["result"]["config_sha256"].as_str()
        );
        let audit = store.list_audit_events(10).unwrap();
        let row = audit
            .iter()
            .find(|event| event.action == "project.trust")
            .expect("the trust write is audited");
        assert_eq!(row.actor, trust.summary.grant_id);
        assert_eq!(row.target.as_deref(), Some(root.as_str()));

        let outside = tempfile::tempdir().unwrap();
        let elsewhere = format!(
            r#"{{"v":1,"kind":"request","id":3,"command":"trust","grant_id":"{}","secret":"{}","args":{{"project":{}}}}}"#,
            trust.summary.grant_id,
            trust.secret,
            serde_json::to_string(&outside.path().to_string_lossy().to_string()).unwrap()
        );
        let refused = handle_socket_line(&store, home.path(), &elsewhere, None);
        assert_eq!(refused["error"]["code"], "not_permitted", "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn a_client_without_the_trust_scope_queues_a_request_instead() {
        use crate::grants::{mint, GrantRequest, Scope};

        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join("baton.json"),
            r#"{"worktree":{"setup":["echo setup"]}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let root = project
            .path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let read = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let mut request = GrantRequest::new(vec![Scope::Read, Scope::Operate]);
        request.label = Some("laptop".into());
        request.project_allowlist = vec![root.clone()];
        let client = mint(&store, home.path(), &request).unwrap();
        let body = |grant: &crate::grants::MintedGrant, id: u64, project: &str| {
            format!(
                r#"{{"v":1,"kind":"request","id":{id},"command":"trust-request","grant_id":"{}","secret":"{}","args":{{"project":{}}}}}"#,
                grant.summary.grant_id,
                grant.secret,
                serde_json::to_string(project).unwrap()
            )
        };

        let refused = handle_socket_line(&store, home.path(), &body(&read, 1, &root), None);
        assert_eq!(refused["error"]["code"], "not_permitted", "{refused}");

        let queued = handle_socket_line(&store, home.path(), &body(&client, 2, &root), None);
        assert_eq!(queued["result"]["requested"], true, "{queued}");
        assert_eq!(queued["result"]["status"], "pending");
        let first_id = queued["result"]["id"]
            .as_i64()
            .expect("the queue names its row");
        assert!(
            store.project_trust_digest(&root).unwrap().is_none(),
            "a request never writes trust"
        );

        let again = handle_socket_line(&store, home.path(), &body(&client, 3, &root), None);
        assert_eq!(again["result"]["requested"], false, "{again}");
        assert_eq!(again["result"]["id"].as_i64(), Some(first_id));
        let pending = store.pending_trust_requests().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].actor,
            format!("laptop ({})", client.summary.grant_id)
        );

        let outside = tempfile::tempdir().unwrap();
        let refused = handle_socket_line(
            &store,
            home.path(),
            &body(&client, 4, &outside.path().to_string_lossy()),
            None,
        );
        assert_eq!(refused["error"]["code"], "not_permitted", "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn socket_lines_require_a_live_read_grant() {
        use crate::grants::{mint, revoke, GrantRequest, Scope};

        let dir = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let read = mint(&store, dir.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let operate = mint(&store, dir.path(), &GrantRequest::new(vec![Scope::Operate])).unwrap();

        let ping = handle_socket_line(
            &store,
            dir.path(),
            r#"{"v":1,"kind":"request","id":1,"command":"ping"}"#,
            None,
        );
        assert_eq!(ping["result"]["pong"], true);

        let bare = handle_socket_line(
            &store,
            dir.path(),
            r#"{"v":1,"kind":"request","id":2,"command":"status"}"#,
            None,
        );
        assert_eq!(bare["error"]["code"], "unauthenticated");

        let with = handle_socket_line(
            &store,
            dir.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":3,"command":"status","grant_id":"{}","secret":"{}"}}"#,
                read.summary.grant_id, read.secret
            ),
            None,
        );
        assert_eq!(with["ok"], true, "{with}");
        assert_eq!(with["result"]["scope"], "host");

        let wrong = handle_socket_line(
            &store,
            dir.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":4,"command":"status","grant_id":"{}","secret":"wrong"}}"#,
                read.summary.grant_id
            ),
            None,
        );
        assert_eq!(wrong["error"]["code"], "bad_secret");

        let narrow = handle_socket_line(
            &store,
            dir.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":5,"command":"status","grant_id":"{}","secret":"{}"}}"#,
                operate.summary.grant_id, operate.secret
            ),
            None,
        );
        assert_eq!(narrow["error"]["code"], "not_permitted");

        revoke(&store, dir.path(), &read.summary.grant_id).unwrap();
        let revoked = handle_socket_line(
            &store,
            dir.path(),
            &format!(
                r#"{{"v":1,"kind":"request","id":6,"command":"status","grant_id":"{}","secret":"{}"}}"#,
                read.summary.grant_id, read.secret
            ),
            None,
        );
        assert_eq!(revoked["error"]["code"], "revoked");
    }

    #[cfg(unix)]
    #[test]
    fn peer_credentials_accept_only_the_host_user() {
        let host = unsafe { libc::getuid() };
        assert!(same_user(host, host));
        assert!(!same_user(host.wrapping_add(1), host));
    }
    #[cfg(unix)]
    #[test]
    fn finish_host_settles_dead_owner_work_before_release() {
        let (dir, store) = claimed_store();
        let host_id = store.get_host_claim().unwrap().unwrap().host_id;
        let thread_id = store.list_threads(None).unwrap().remove(0).id;
        {
            let db = rusqlite::Connection::open(dir.path().join("baton.sqlite")).unwrap();
            db.execute(
                "UPDATE turns SET owner_pid = ?1, owner_start = NULL",
                rusqlite::params![u32::MAX],
            )
            .unwrap();
        }
        finish_host(&store, &host_id, Ok(())).unwrap();
        let turn = store.get_turn_record(&thread_id, 1).unwrap().unwrap();
        assert_eq!(turn.phase, crate::types::TurnPhase::Unverified);
        assert!(store.get_host_claim().unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn finish_host_releases_the_claim_when_the_loop_failed() {
        let (_dir, store) = claimed_store();
        let host_id = store.get_host_claim().unwrap().unwrap().host_id;
        let thread_id = store.list_threads(None).unwrap().remove(0).id;
        let error =
            finish_host(&store, &host_id, Err(anyhow::anyhow!("stdout closed"))).unwrap_err();
        assert_eq!(error.to_string(), "stdout closed");
        let turn = store.get_turn_record(&thread_id, 1).unwrap().unwrap();
        assert_eq!(turn.phase, crate::types::TurnPhase::Unverified);
        assert_eq!(turn.error.as_deref(), Some("host shut down"));
        assert!(store.get_host_claim().unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn finish_host_cancels_its_own_work_before_release() {
        let (_dir, store) = claimed_store();
        let claim = store.get_host_claim().unwrap().unwrap();
        let thread_id = store.list_threads(None).unwrap().remove(0).id;
        store
            .create_orchestration_run_owned(
                &NewOrchestrationRun::new(
                    "run-host",
                    "host goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                Some(claim.pid),
                Some(&claim.process_start),
            )
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-host",
                run_id: "run-host",
                position: 1,
                title: "host task",
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "do host",
                worktree_path: Some("/tmp/host-worktree"),
                branch: None,
                commit_sha: None,
                thread_id: Some(&thread_id),
                status: "queued",
                text: None,
                error: None,
                created_at: "2026-11-26T00:00:00.000Z",
                finished_at: None,
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();

        finish_host(&store, &claim.host_id, Ok(())).unwrap();
        let turn = store.get_turn_record(&thread_id, 1).unwrap().unwrap();
        assert_eq!(turn.phase, crate::types::TurnPhase::Unverified);
        assert_eq!(turn.error.as_deref(), Some("host shut down"));
        let tasks = store.list_orchestration_tasks("run-host").unwrap();
        assert_eq!(tasks[0].status, "cancelled");
        assert_eq!(tasks[0].error.as_deref(), Some("host shut down"));
        let run = store
            .find_orchestration_runs("run-host")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(run.status, "cancelled");
        assert!(store.get_host_claim().unwrap().is_none());
    }

    #[test]
    fn git_workflow_mutations_require_operate_scope_and_status_allows_read() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read_only = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = |command: &str, args: Value| {
            let line = serde_json::to_string(&json!({
                "v": 1,
                "kind": "request",
                "id": 1,
                "grant_id": read_only.summary.grant_id,
                "secret": read_only.secret,
                "command": command,
                "args": args,
            }))
            .unwrap();
            handle_socket_line(&store, home.path(), &line, None)
        };

        let status = request("git-workflow-status", json!({"cwd": home.path()}));
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["result"]["is_repo"], false);

        let branches = request("git-branches", json!({"cwd": home.path()}));
        assert_eq!(branches["ok"], true, "{branches}");
        assert_eq!(branches["result"]["is_repo"], false);

        for command in [
            "git-push",
            "git-pr-create",
            "git-pr-review",
            "git-pr-merge",
            "git-switch-branch",
        ] {
            let denied = request(command, json!({"cwd": home.path()}));
            assert_eq!(denied["ok"], false, "{command}: {denied}");
            assert_eq!(
                denied["error"]["code"], "not_permitted",
                "{command}: {denied}"
            );
        }
    }

    #[test]
    fn models_command_scopes_profile_and_rejects_unsafe_profile_name() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let home = tempfile::tempdir().unwrap();
        let read_only = mint(&store, home.path(), &GrantRequest::new(vec![Scope::Read])).unwrap();
        let request = |args: Value| {
            let line = serde_json::to_string(&json!({
                "v": 1,
                "kind": "request",
                "id": 1,
                "grant_id": read_only.summary.grant_id,
                "secret": read_only.secret,
                "command": "models",
                "args": args,
            }))
            .unwrap();
            handle_socket_line(&store, home.path(), &line, None)
        };

        let default_reply = request(json!({
            "provider": "codex",
            "profile": "default",
            "cwd": home.path(),
        }));
        assert_eq!(default_reply["ok"], true, "{default_reply}");
        assert_eq!(default_reply["result"]["provider"], "codex");
        assert_eq!(default_reply["result"]["profile"], "default");
        assert!(default_reply["result"]["model_efforts"].is_object());

        let rejected = request(json!({
            "provider": "codex",
            "profile": "../escape",
            "cwd": home.path(),
        }));
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["error"]["code"], "malformed_line", "{rejected}");
    }

    #[cfg(unix)]
    #[test]
    fn a_local_import_on_the_socket_does_not_hold_back_the_requests_behind_it() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::os::unix::ffi::OsStrExt;

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let names = [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "CURSOR_HOME",
            "GROK_HOME",
            "GEMINI_HOME",
            "XDG_CONFIG_HOME",
            "BATON_OPENCODE_BIN",
        ];
        let previous: Vec<(&str, Option<std::ffi::OsString>)> = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect();
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let codex = root.path().join("codex");
        let sessions = codex.join("sessions").join("2026").join("12").join("26");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&claude).unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", &claude);
        std::env::set_var("CODEX_HOME", &codex);
        std::env::set_var("CURSOR_HOME", root.path().join("cursor"));
        std::env::set_var("GROK_HOME", root.path().join("grok"));
        std::env::set_var("GEMINI_HOME", root.path().join("gemini"));
        std::env::set_var("XDG_CONFIG_HOME", root.path().join("xdg"));
        std::env::set_var("BATON_OPENCODE_BIN", "/definitely/missing/opencode");

        let fifo =
            sessions.join("rollout-2026-12-26T00-00-00-00000000-0000-0000-0000-000000000001.jsonl");
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0, "mkfifo");

        let (_dir, store) = claimed_store();
        let store = std::sync::Arc::new(std::sync::Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                HostStoreTarget::from_store(&store),
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            for (id, command) in [(1u64, "local-import"), (2, "ping"), (3, "status")] {
                let line = json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": grant.summary.grant_id,
                    "secret": grant.secret,
                })
                .to_string();
                write.write_all(line.as_bytes()).await.unwrap();
                write.write_all(b"\n").await.unwrap();
            }
            write.flush().await.unwrap();

            let mut first = String::new();
            let mut second = String::new();
            let answered = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                reader.read_line(&mut first).await.unwrap();
                reader.read_line(&mut second).await.unwrap();
            })
            .await;
            // Release the blocked scan before asserting so a failure cannot leave
            // the blocking task parked on the fifo.
            if let Ok(mut writer) = std::fs::OpenOptions::new().write(true).open(&fifo) {
                use std::io::Write;
                let _ = writer.write_all(b"{}\n");
            }
            assert!(
                answered.is_ok(),
                "requests behind local-import are answered while it scans: {first} {second}"
            );
            let mut ids: Vec<u64> = [&first, &second]
                .iter()
                .map(|line| {
                    serde_json::from_str::<Value>(line).unwrap()["id"]
                        .as_u64()
                        .unwrap()
                })
                .collect();
            ids.sort_unstable();
            assert_eq!(ids, vec![2, 3], "{first} {second}");

            let mut third = String::new();
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                reader.read_line(&mut third),
            )
            .await
            .expect("local-import answers after the fifo closes");
            let report: Value = serde_json::from_str(&third).unwrap();
            assert_eq!(report["id"], 1, "{report}");
            assert_eq!(report["ok"], true, "{report}");

            drop(write);
            tokio::time::timeout(std::time::Duration::from_secs(10), task)
                .await
                .expect("the socket client ends when the client closes")
                .unwrap()
                .unwrap();
        });

        for (name, value) in previous {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn boot_and_chooser_requests_answer_while_the_store_worker_is_blocked() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::sync::{mpsc, Arc, Mutex};

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous_picker = std::env::var_os("BATON_FOLDER_PICKER_COMMAND");
        std::env::set_var(
            "BATON_FOLDER_PICKER_COMMAND",
            "printf '/tmp/baton-picked\\n'",
        );

        let (_dir, store) = claimed_store();
        let store = Arc::new(Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let scoped = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let read_only = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let host_target = HostStoreTarget::from_store(&store);
        assert!(host_target.is_some(), "claimed_store is file-backed");

        // Hold the ordered worker's mutex, as a slow git, task, or provider
        // request does while the chooser is booting.
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let locker_store = store.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_store.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .unwrap();
        let outcome = runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                host_target,
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            let request =
                |id: u64, command: &str, grant: &crate::grants::MintedGrant, args: Value| {
                    json!({
                        "v": 1,
                        "kind": "request",
                        "id": id,
                        "command": command,
                        "grant_id": &grant.summary.grant_id,
                        "secret": &grant.secret,
                        "args": args,
                    })
                    .to_string()
                };
            let chosen = home.path().to_string_lossy().to_string();
            for line in [
                request(1, "status", &scoped, json!({})),
                request(2, "profiles", &scoped, json!({})),
                request(3, "harnesses", &scoped, json!({})),
                request(4, "project-list", &scoped, json!({"limit": 8})),
                request(5, "project-choice", &scoped, json!({"input": chosen})),
                request(6, "project-pick-folder", &scoped, json!({})),
                request(
                    9,
                    "harness-install-plan",
                    &scoped,
                    json!({"provider": "codex"}),
                ),
                request(10, "auth-options", &scoped, json!({})),
            ] {
                write.write_all(line.as_bytes()).await.unwrap();
                write.write_all(b"\n").await.unwrap();
            }
            write.flush().await.unwrap();

            let read_replies = async {
                let mut replies = std::collections::HashMap::new();
                let mut pick_id = String::new();
                for _ in 0..8 {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let value: Value = serde_json::from_str(&line).unwrap();
                    let id = value["id"].as_u64().unwrap();
                    if id == 6 {
                        pick_id = value["result"]["pick_id"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                    }
                    replies.insert(id, value);
                }
                for line in [
                    request(
                        7,
                        "project-pick-status",
                        &scoped,
                        json!({"pick_id": pick_id.clone()}),
                    ),
                    request(8, "project-pick-folder", &read_only, json!({})),
                ] {
                    write.write_all(line.as_bytes()).await.unwrap();
                    write.write_all(b"\n").await.unwrap();
                }
                write.flush().await.unwrap();
                for _ in 0..2 {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let value: Value = serde_json::from_str(&line).unwrap();
                    replies.insert(value["id"].as_u64().unwrap(), value);
                }
                (replies, pick_id)
            };
            match tokio::time::timeout(std::time::Duration::from_secs(5), read_replies).await {
                Ok((replies, pick_id)) => {
                    drop(write);
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), task).await;
                    Ok((replies, pick_id))
                }
                Err(elapsed) => Err(elapsed),
            }
        });
        // Release the blocked worker before asserting: unwinding here would
        // drop the runtime first, which waits on the blocking store request
        // while the locker thread waits on release_tx.
        let _ = release_tx.send(());
        locker.join().unwrap();
        let (replies, pick_id) =
            outcome.expect("boot and chooser requests answer while the store worker is blocked");
        match previous_picker {
            Some(value) => std::env::set_var("BATON_FOLDER_PICKER_COMMAND", value),
            None => std::env::remove_var("BATON_FOLDER_PICKER_COMMAND"),
        }

        for id in [1, 2, 3, 4, 5, 6, 9, 10] {
            let reply = replies
                .get(&id)
                .unwrap_or_else(|| panic!("missing reply {id}: {replies:?}"));
            assert_eq!(reply["ok"], true, "reply {id} should succeed: {reply}");
        }
        assert_eq!(
            replies[&10]["result"]["sources"].as_array().map(Vec::len),
            Some(6),
            "auth-options must list all six sources: {}",
            replies[&10]
        );
        assert!(!pick_id.is_empty(), "project-pick-folder returns a pick id");
        assert_eq!(replies[&7]["ok"], true, "{}", replies[&7]);
        assert_eq!(
            replies[&8]["error"]["code"], "not_permitted",
            "{}",
            replies[&8]
        );
        let events = store.lock().unwrap().list_audit_events(50).unwrap();
        assert!(
            events.iter().any(|event| event.action == "folder.pick"),
            "project-pick-folder must persist its audit row off the worker: {events:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn off_loop_openbrowser_install_keeps_ping_and_status_responsive() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::io::Write as _;
        use std::os::unix::ffi::OsStrExt;

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("BATON_OPENBROWSER_INSTALL_COMMAND");
        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("install.fifo");
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0, "mkfifo");
        std::env::set_var(
            "BATON_OPENBROWSER_INSTALL_COMMAND",
            format!("cat '{}' >/dev/null", fifo.display()),
        );

        let (_dir, store) = claimed_store();
        let store = std::sync::Arc::new(std::sync::Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let read_only = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let denied = handle_unlocked_onboarding_shared(
            &store,
            None,
            home.path(),
            None,
            &json!({
                "v": 1,
                "kind": "request",
                "id": 9,
                "command": "openbrowser-ensure",
                "grant_id": read_only.summary.grant_id,
                "secret": read_only.secret,
            })
            .to_string(),
        );

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (answered, install_reply, task_finished, audited) = runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                HostStoreTarget::from_store(&store),
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            for (id, command) in [(1u64, "openbrowser-install"), (2, "ping"), (3, "status")] {
                let line = json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": command,
                    "grant_id": grant.summary.grant_id,
                    "secret": grant.secret,
                    "args": {"kind": "cli", "cwd": root.path().to_string_lossy()},
                })
                .to_string();
                write.write_all(line.as_bytes()).await.unwrap();
                write.write_all(b"\n").await.unwrap();
            }
            write.flush().await.unwrap();

            let mut first = String::new();
            let mut second = String::new();
            let answered = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                reader.read_line(&mut first).await.unwrap();
                reader.read_line(&mut second).await.unwrap();
            })
            .await
            .is_ok();
            let mut ids: Vec<u64> = [&first, &second]
                .iter()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter_map(|value| value["id"].as_u64())
                .collect();
            ids.sort_unstable();

            if let Ok(mut writer) = std::fs::OpenOptions::new().write(true).open(&fifo) {
                let _ = writer.write_all(b"done\n");
            }
            let mut third = String::new();
            let install_reply = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                reader.read_line(&mut third),
            )
            .await
            .ok()
            .and_then(|_| serde_json::from_str::<Value>(&third).ok());

            drop(write);
            let task_finished = tokio::time::timeout(std::time::Duration::from_secs(10), task)
                .await
                .is_ok();
            let audited = store
                .lock()
                .unwrap()
                .list_audit_events(20)
                .unwrap()
                .iter()
                .any(|event| event.action == "openbrowser.install");
            (
                ids == vec![2, 3] && answered,
                install_reply,
                task_finished,
                audited,
            )
        });

        match previous {
            Some(value) => std::env::set_var("BATON_OPENBROWSER_INSTALL_COMMAND", value),
            None => std::env::remove_var("BATON_OPENBROWSER_INSTALL_COMMAND"),
        }

        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        assert!(
            answered,
            "ping and status must answer while openbrowser-install is blocked"
        );
        let install_reply = install_reply.expect("openbrowser-install answered after release");
        assert_eq!(install_reply["id"], 1, "{install_reply}");
        assert_eq!(install_reply["ok"], true, "{install_reply}");
        assert!(
            task_finished,
            "socket client should finish after the client closes"
        );
        assert!(audited, "openbrowser install should append an audit row");
    }

    #[test]
    fn socket_ping_envelopes_match_the_socket_protocol() {
        let pong = ping_line_response(r#"{"v":1,"kind":"request","id":11,"command":"ping"}"#);
        assert_eq!(pong["id"], 11, "{pong}");
        assert_eq!(pong["result"]["pong"], true, "{pong}");
        assert_eq!(pong["result"]["protocol"], PROTOCOL_VERSION);

        let bad_version =
            ping_line_response(r#"{"v":2,"kind":"request","id":12,"command":"ping"}"#);
        assert_eq!(bad_version["error"]["code"], "bad_version", "{bad_version}");
        assert_eq!(
            bad_version["error"]["message"], "unsupported protocol version",
            "{bad_version}"
        );

        let legacy = ping_line_response(r#"{"v":1,"id":13,"command":"ping"}"#);
        assert_eq!(legacy["id"], 13, "{legacy}");
        assert_eq!(legacy["ok"], true, "{legacy}");
        assert_eq!(legacy["result"]["pong"], true, "{legacy}");
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_ping_answers_while_the_store_lock_is_held() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::sync::{mpsc, Arc, Mutex};

        let (_dir, store) = claimed_store();
        let store = Arc::new(Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let host_target = HostStoreTarget::from_store(&store);

        // Hold the store the way a slow git, task, or provider request does,
        // on its own thread so the guard never crosses an await.
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let locker_store = store.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_store.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
        });
        locked_rx.recv().unwrap();

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (answered, reply) = runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                host_target,
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            let line = json!({
                "v": 1,
                "kind": "request",
                "id": 7,
                "command": "ping",
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
            })
            .to_string();
            write.write_all(line.as_bytes()).await.unwrap();
            write.write_all(b"\n").await.unwrap();
            write.flush().await.unwrap();
            let mut reply = String::new();
            let answered = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                reader.read_line(&mut reply),
            )
            .await
            .is_ok();
            if answered {
                drop(write);
                tokio::time::timeout(std::time::Duration::from_secs(10), task)
                    .await
                    .expect("the socket client ends when the client closes")
                    .unwrap()
                    .unwrap();
            }
            (answered, reply)
        });
        let _ = release_tx.send(());
        locker.join().unwrap();

        assert!(
            answered,
            "a ping must answer while another request holds the store: {reply}"
        );
        let ping: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(ping["id"], 7, "{ping}");
        assert_eq!(ping["ok"], true, "{ping}");
        assert_eq!(ping["result"]["pong"], true, "{ping}");
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_ping_overtakes_a_request_waiting_on_a_held_store() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::sync::{mpsc, Arc, Mutex};

        let (_dir, store) = claimed_store();
        let thread_id = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .next()
            .expect("the protocol thread")
            .id;
        let store = Arc::new(Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let host_target = HostStoreTarget::from_store(&store);

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let locker_store = store.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_store.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .unwrap();
        let (first_answered, first_reply, second_reply) = runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                host_target,
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            let status = json!({
                "v": 1,
                "kind": "request",
                "id": 8,
                "command": "usage",
                "grant_id": grant.summary.grant_id,
                "secret": grant.secret,
                "args": {"thread": &thread_id},
            })
            .to_string();
            let ping = json!({
                "v": 1,
                "kind": "request",
                "id": 9,
                "command": "ping",
            })
            .to_string();
            write.write_all(status.as_bytes()).await.unwrap();
            write.write_all(b"\n").await.unwrap();
            write.write_all(ping.as_bytes()).await.unwrap();
            write.write_all(b"\n").await.unwrap();
            write.flush().await.unwrap();

            let mut first_reply = String::new();
            let first_answered = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                reader.read_line(&mut first_reply),
            )
            .await
            .is_ok();

            // Let the request that waited on the held store finish.
            let _ = release_tx.send(());
            let mut second_reply = String::new();
            if first_answered {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    reader.read_line(&mut second_reply),
                )
                .await;
            }
            drop(write);
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), task).await;
            (first_answered, first_reply, second_reply)
        });
        let _ = release_tx.send(());
        locker.join().unwrap();

        assert!(
            first_answered,
            "a ping behind a request waiting on the store must answer: {first_reply}"
        );
        let pong: Value = serde_json::from_str(&first_reply).unwrap();
        assert_eq!(pong["id"], 9, "{pong}");
        assert_eq!(pong["result"]["pong"], true, "{pong}");
        let status: Value = serde_json::from_str(&second_reply).unwrap();
        assert_eq!(status["id"], 8, "{status}");
        assert_eq!(status["ok"], true, "{status}");
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_keeps_store_requests_in_arrival_order() {
        use crate::grants::{mint, GrantRequest, Scope};
        use std::sync::{mpsc, Arc, Mutex};

        let (_dir, store) = claimed_store();
        let thread_id = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|thread| thread.title == "protocol")
            .expect("the protocol thread")
            .id;
        let store = Arc::new(Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let grant = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read, Scope::Operate]),
        )
        .unwrap();
        let host_target = HostStoreTarget::from_store(&store);

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let locker_store = store.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_store.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .unwrap();
        let (first_answer, first_reply, second_reply, third_reply) = runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                host_target,
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            let config = |id: u64, model: &str| {
                json!({
                    "v": 1,
                    "kind": "request",
                    "id": id,
                    "command": "thread-config",
                    "grant_id": &grant.summary.grant_id,
                    "secret": &grant.secret,
                    "args": {"thread": &thread_id, "model": model},
                })
                .to_string()
            };
            let first = config(1, "first-model");
            let second = config(2, "second-model");
            let ping = json!({
                "v": 1,
                "kind": "request",
                "id": 3,
                "command": "ping",
            })
            .to_string();
            for line in [&first, &second, &ping] {
                write.write_all(line.as_bytes()).await.unwrap();
                write.write_all(b"\n").await.unwrap();
            }
            write.flush().await.unwrap();

            let mut first_reply = String::new();
            let first_answer = matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    reader.read_line(&mut first_reply),
                )
                .await,
                Ok(Ok(n)) if n > 0
            );

            // Seeing the ping reply proves both earlier config lines were read
            // and queued while the store was held. Release the store so the
            // worker can apply them in that arrival order.
            let _ = release_tx.send(());
            let mut second_reply = String::new();
            let mut third_reply = String::new();
            if first_answer {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    reader.read_line(&mut second_reply),
                )
                .await;
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    reader.read_line(&mut third_reply),
                )
                .await;
            }
            drop(write);
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), task).await;
            (first_answer, first_reply, second_reply, third_reply)
        });
        let _ = release_tx.send(());
        locker.join().unwrap();

        assert!(
            first_answer,
            "a ping must answer while both config requests wait: {first_reply}"
        );
        let pong: Value = serde_json::from_str(&first_reply).unwrap();
        assert_eq!(pong["id"], 3, "{pong}");
        assert_eq!(pong["result"]["pong"], true, "{pong}");
        let first_config: Value = serde_json::from_str(&second_reply).unwrap();
        assert_eq!(first_config["id"], 1, "{first_config}");
        assert_eq!(first_config["ok"], true, "{first_config}");
        let second_config: Value = serde_json::from_str(&third_reply).unwrap();
        assert_eq!(second_config["id"], 2, "{second_config}");
        assert_eq!(second_config["ok"], true, "{second_config}");
        let stored = store
            .lock()
            .unwrap()
            .get_thread(&thread_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.current_model.as_deref(),
            Some("second-model"),
            "the last selection in arrival order must win"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_scheduler_tick_does_not_block_a_socket_ping_while_the_store_is_held() {
        use std::sync::{mpsc, Arc, Mutex};

        let (_dir, store) = claimed_store();
        let store = Arc::new(Mutex::new(store));
        let host_target = HostStoreTarget::from_store(&store);
        let home = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let pool = EnginePool::new(store.clone(), home.path());
        let (_stop, shutdown) = tokio::sync::watch::channel(false);
        let scheduler = runtime.spawn(schedule_loop(
            store.clone(),
            home.path().to_path_buf(),
            pool,
            None,
            shutdown,
        ));
        // Let the start-up reclaim and first due-work tick finish while the
        // store is free.
        runtime.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let locker_store = store.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_store.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(6));
        });
        locked_rx.recv().unwrap();

        let started = std::time::Instant::now();
        let (answered, reply) = runtime.block_on(async {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            // A long store request holds the store across the next scheduler
            // interval. On a current-thread runtime a synchronous store lock in
            // schedule_loop would freeze this sleep, the socket reader, and the
            // ping behind it until the lock is released.
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            let (server, client) = tokio::net::UnixStream::pair().unwrap();
            let task = tokio::spawn(serve_socket_client(
                store.clone(),
                server,
                None,
                home.path().to_path_buf(),
                crate::pty_host::PtyRegistry::default(),
                host_target,
                None,
            ));
            let (read, mut write) = client.into_split();
            let mut reader = BufReader::new(read);
            let ping = json!({
                "v": 1,
                "kind": "request",
                "id": 15,
                "command": "ping",
            })
            .to_string();
            write.write_all(ping.as_bytes()).await.unwrap();
            write.write_all(b"\n").await.unwrap();
            write.flush().await.unwrap();
            let mut reply = String::new();
            let answered = matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    reader.read_line(&mut reply),
                )
                .await,
                Ok(Ok(n)) if n > 0
            );
            drop(write);
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), task).await;
            (answered, reply)
        });
        let elapsed = started.elapsed();
        scheduler.abort();
        let _ = release_tx.send(());
        locker.join().unwrap();

        assert!(
            answered && elapsed < std::time::Duration::from_secs(4),
            "a ping must answer while the scheduler waits on a held store: answered={answered} elapsed={elapsed:?} reply={reply}"
        );
        let pong: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(pong["id"], 15, "{pong}");
        assert_eq!(pong["result"]["pong"], true, "{pong}");
    }

    #[test]
    fn a_stopped_pool_refuses_to_start_an_engine() {
        use std::sync::{Arc, Mutex};

        let (_dir, store) = claimed_store();
        let store = Arc::new(Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let pool = EnginePool::new(store, home.path());
        pool.stop_all();
        let error = pool
            .engine_for(project.path())
            .err()
            .expect("a stopped pool must not start another engine");
        assert!(error.to_string().contains("stopped"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn scheduler_shutdown_waits_for_the_tick_in_flight() {
        use std::sync::{mpsc, Arc, Mutex};

        let (_dir, store) = claimed_store();
        let store = Arc::new(Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let pool = EnginePool::new(store.clone(), home.path());
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let mut scheduler = runtime.spawn(schedule_loop(
            store.clone(),
            home.path().to_path_buf(),
            pool,
            None,
            shutdown,
        ));
        // Let the start-up reclaim and first due-work tick finish while the
        // store is free.
        runtime.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let locker_store = store.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_store.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(6));
        });
        locked_rx.recv().unwrap();
        // Hold the store across the next interval so the tick's blocking work
        // is active when shutdown starts.
        runtime.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        });
        stop.send(true).unwrap();
        let joined_while_held = runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut scheduler)
                .await
                .is_ok()
        });
        let _ = release_tx.send(());
        locker.join().unwrap();
        let joined_after_release = runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), &mut scheduler)
                .await
                .is_ok()
        });

        assert!(
            !joined_while_held,
            "shutdown must wait for the in-flight scheduler tick"
        );
        assert!(
            joined_after_release,
            "the scheduler must stop once the in-flight tick finishes"
        );
    }

    #[test]
    fn the_off_loop_local_import_verifies_the_operate_scope() {
        use crate::grants::{mint, GrantRequest, Scope};

        let (_dir, store) = claimed_store();
        let store = std::sync::Arc::new(std::sync::Mutex::new(store));
        let home = tempfile::tempdir().unwrap();
        let read_only = mint(
            &store.lock().unwrap(),
            home.path(),
            &GrantRequest::new(vec![Scope::Read]),
        )
        .unwrap();
        let denied = handle_local_import_shared(
            &store,
            None,
            home.path(),
            &json!({
                "v": 1,
                "kind": "request",
                "id": 7,
                "command": "local-import",
                "grant_id": read_only.summary.grant_id,
                "secret": read_only.secret,
            })
            .to_string(),
            None,
        );
        assert_eq!(denied["ok"], false, "{denied}");
        assert_eq!(denied["error"]["code"], "not_permitted", "{denied}");
        let unsigned = handle_local_import_shared(
            &store,
            None,
            home.path(),
            &json!({"v": 1, "kind": "request", "id": 8, "command": "local-import"}).to_string(),
            None,
        );
        assert_eq!(unsigned["error"]["code"], "unauthenticated", "{unsigned}");
    }
}
