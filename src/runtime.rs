use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::adapters::{
    BatonAdapter, ModelListInput, SteerHandle, SteerOutcome, SteerRequest, TurnEvent,
    TurnStartInput,
};
use crate::checkpoints::{capture_checkpoint_from_snapshot, capture_checkpoint_tree_from_snapshot};
use crate::config::{provider_auth_env, resolve_config};
use crate::handoff::{derive_title, git_status_summary};
use crate::store::{BatonStore, NewThread, SubmitRefused, ThreadRow};
use crate::types::{PermissionMode, ProviderId, RateLimitInfo, TurnPhase, TurnUsage};

pub type SharedStore = Arc<Mutex<BatonStore>>;
pub type SharedAdapter = Arc<tokio::sync::Mutex<Box<dyn BatonAdapter>>>;
pub type ThreadTurnEventSender = std::sync::mpsc::Sender<(String, TurnEvent)>;

/// Late events (a predicted next prompt, or a background roster clear from an
/// idle pump) share the TUI channel with the turn's forwarder thread. They
/// wait here until the forwarder has sent everything the turn queued, so an
/// older running roster can never land after a newer clear.
struct LateEventQueue {
    drained: bool,
    pending: Vec<(String, TurnEvent)>,
    sender: ThreadTurnEventSender,
}

/// Runs every pending trusted setup for the turn's checkout before the
/// provider starts. A marker survives cancellation or failure, so the next
/// turn retries the same exact checkout instead of silently continuing on a
/// half-prepared worktree.
async fn retry_pending_worktree_setup(
    store: &SharedStore,
    home: &std::path::Path,
    cwd: &std::path::Path,
    thread_id: &str,
    cancel_receiver: &mut tokio::sync::watch::Receiver<bool>,
    turn_event_sender: &ThreadTurnEventSender,
) -> Result<()> {
    let pending = crate::project_setup::pending_setups_for_root(home, cwd)?;
    if pending.is_empty() {
        return Ok(());
    }
    send_turn_notice(
        turn_event_sender,
        thread_id,
        format!(
            "worktree setup is pending for {} checkout(s); running the trusted setup",
            pending.len()
        ),
    );
    for item in pending {
        let decision = {
            let guard = store.lock().unwrap();
            crate::project_setup::trusted_setup(&guard, &item.source_root)?
        };
        let setup = match decision {
            crate::project_setup::SetupDecision::Trusted(setup) => setup,
            crate::project_setup::SetupDecision::NoConfig => {
                let _ = crate::project_setup::clear_pending(home, &item.worktree);
                continue;
            }
            crate::project_setup::SetupDecision::Untrusted { sha256 } => {
                anyhow::bail!(
                    "pending worktree setup for {} needs trust for config {}",
                    item.worktree.display(),
                    &sha256[..12.min(sha256.len())]
                );
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_watch = cancel.clone();
        let mut receiver = cancel_receiver.clone();
        let watcher = tokio::spawn(async move {
            while !*receiver.borrow() {
                if receiver.changed().await.is_err() {
                    break;
                }
            }
            if *receiver.borrow() {
                cancel_for_watch.store(true, Ordering::Relaxed);
            }
        });
        let shell = crate::shell::default_shell();
        let run_dir = item.worktree.clone();
        let report = tokio::task::spawn_blocking(move || {
            crate::project_setup::run_with_cancel(
                &shell,
                &run_dir,
                &setup,
                Some(cancel.as_ref()),
                |_| {},
            )
        })
        .await;
        watcher.abort();
        let report = report
            .map_err(|error| anyhow::anyhow!("pending worktree setup task failed: {error}"))?;
        let warning = {
            let guard = store.lock().unwrap();
            crate::project_setup::write_audit(
                &guard,
                home,
                crate::audit::HOST_ENGINE_ACTOR,
                &item.source_root,
                &report,
                Some(&item.worktree),
            )
        };
        if let Some(warning) = warning {
            send_turn_notice(
                turn_event_sender,
                thread_id,
                format!("pending worktree setup audit warning: {warning}"),
            );
        }
        if report.status != "completed" {
            anyhow::bail!(
                "pending worktree setup {} for {}; it will retry on the next turn",
                report.status,
                item.worktree.display()
            );
        }
        if let Some(warning) = crate::project_setup::clear_pending(home, &item.worktree) {
            send_turn_notice(
                turn_event_sender,
                thread_id,
                format!("pending worktree setup warning: {warning}"),
            );
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnHookPhase {
    Before,
    After,
}

impl TurnHookPhase {
    fn label(self) -> &'static str {
        match self {
            TurnHookPhase::Before => "turn.before",
            TurnHookPhase::After => "turn.after",
        }
    }
}

/// Runs the trusted repository turn hooks in the thread checkout. The command
/// list comes from the same `baton.json` digest as worktree setup. An untrusted
/// config is named once and skipped; a before failure refuses the turn and an
/// after failure is reported without changing the completed turn.
fn send_turn_notice(turn_event_sender: &ThreadTurnEventSender, thread_id: &str, text: String) {
    // TurnEvent on the engine channel is ignored by the TUI; the thread
    // channel is the one path the TUI, serve, and baton exec all read.
    let _ = turn_event_sender.send((thread_id.to_string(), TurnEvent::Notice { text }));
}

async fn run_turn_hooks(
    store: &SharedStore,
    cwd: &std::path::Path,
    project_root: Option<&str>,
    thread_id: &str,
    phase: TurnHookPhase,
    cancel_receiver: &mut tokio::sync::watch::Receiver<bool>,
    turn_event_sender: &ThreadTurnEventSender,
) -> Result<()> {
    let hooks = match crate::project_config::read_turn_hooks(cwd)? {
        Some(hooks) => hooks,
        None => return Ok(()),
    };
    let trust_root = project_root
        .map(std::path::PathBuf::from)
        .or_else(|| crate::worktree::project_identity_root(cwd))
        .unwrap_or_else(|| cwd.to_path_buf());
    let trust_root = std::fs::canonicalize(&trust_root).unwrap_or(trust_root);
    let trust_root_text = trust_root.to_string_lossy().to_string();
    let trusted = store
        .lock()
        .unwrap()
        .project_trust_digest(&trust_root_text)?;
    if trusted.as_deref() != Some(hooks.sha256.as_str()) {
        if phase == TurnHookPhase::Before {
            send_turn_notice(
                turn_event_sender,
                thread_id,
                format!(
                    "project turn hooks are not trusted; run `baton project trust {}`",
                    trust_root.display()
                ),
            );
        }
        return Ok(());
    }
    let commands = match phase {
        TurnHookPhase::Before => &hooks.before,
        TurnHookPhase::After => &hooks.after,
    };
    if commands.is_empty() {
        return Ok(());
    }
    let count = commands.len();
    let noun = if count == 1 { "command" } else { "commands" };
    send_turn_notice(
        turn_event_sender,
        thread_id,
        format!(
            "running {} ({count} {noun}) from {}",
            phase.label(),
            hooks.path.display()
        ),
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_watch = cancel.clone();
    let mut receiver = cancel_receiver.clone();
    let watcher = tokio::spawn(async move {
        while !*receiver.borrow() {
            if receiver.changed().await.is_err() {
                break;
            }
        }
        if *receiver.borrow() {
            cancel_for_watch.store(true, Ordering::Relaxed);
        }
    });
    let shell = crate::shell::default_shell();
    let run_dir = cwd.to_path_buf();
    let setup = crate::project_config::ProjectSetup {
        path: hooks.path.clone(),
        commands: commands.clone(),
        sha256: hooks.sha256.clone(),
    };
    let task = tokio::task::spawn_blocking(move || {
        crate::project_setup::run_with_cancel(
            &shell,
            &run_dir,
            &setup,
            Some(cancel.as_ref()),
            |_| {},
        )
    });
    let heartbeat = turn_event_sender.clone();
    let heartbeat_thread = thread_id.to_string();
    let report = await_hook(
        task,
        phase,
        HOOK_FIRST_NOTICE,
        HOOK_REPEAT_NOTICE,
        |elapsed| {
            send_turn_notice(
                &heartbeat,
                &heartbeat_thread,
                format!("{} still running after {elapsed}s", phase.label()),
            );
        },
    )
    .await;
    watcher.abort();
    let report = report?;
    if report.status != "completed" {
        anyhow::bail!("{} {} for {}", phase.label(), report.status, cwd.display());
    }
    Ok(())
}

const HOOK_FIRST_NOTICE: std::time::Duration = std::time::Duration::from_secs(5);
const HOOK_REPEAT_NOTICE: std::time::Duration = std::time::Duration::from_secs(30);

/// Waits for a hook task and reports elapsed seconds while it runs. A slow
/// hook otherwise looks like a slow provider, because the start notice never
/// changes.
async fn await_hook<T>(
    mut task: tokio::task::JoinHandle<T>,
    phase: TurnHookPhase,
    first: std::time::Duration,
    repeat: std::time::Duration,
    mut notify: impl FnMut(u64),
) -> Result<T> {
    let started = std::time::Instant::now();
    let mut next = first;
    loop {
        tokio::select! {
            joined = &mut task => {
                return joined.map_err(|error| anyhow::anyhow!("{} task failed: {error}", phase.label()));
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(started + next)) => {
                notify(started.elapsed().as_secs());
                next += repeat;
            }
        }
    }
}

pub enum EngineCommand {
    Submit {
        thread_id: String,
        /// The prompt the provider receives. A question follow-up can carry a
        /// secret answer, so this text is never what the transcript stores.
        text: String,
        /// What the store, prompt history, and transcript show instead of
        /// `text`. None means the two are the same.
        display_text: Option<String>,
        permission_mode: PermissionMode,
        skip_handoff: bool,
        /// The user explicitly declined a handoff (handoff preview `n`, CLI
        /// `--no-handoff`, or a browser submit with skip_handoff). The runtime
        /// must not add one back on a binding change.
        handoff_declined: bool,
        expected_provider: Option<crate::types::ProviderKey>,
        retry: bool,
        /// Submitted by the scheduler or an automatic resume rather than a
        /// person. Background turns never ask for a predicted next prompt.
        automatic: bool,
        drain_queued: bool,
        /// Host-assigned identity for a queued drain, echoed on `UserEcho`
        /// and `TurnRejected` so the host correlates the drain it sent by
        /// identity instead of message text.
        drain_id: Option<u64>,
    },
    Steer {
        thread_id: String,
        text: String,
    },
    ListModels {
        thread_id: String,
        provider: ProviderId,
        request_id: u64,
        /// Profile chosen in the `/switch` flow: `Some("")` is the provider
        /// entry, `Some(name)` is a named profile, and `None` follows the
        /// thread's effective profile.
        profile: Option<String>,
    },
    /// Builds the exact payload a different provider would receive, off the
    /// UI thread, so the preview frame paints before `git status` runs.
    PreviewHandoff {
        thread_id: String,
        provider: ProviderId,
        request_id: u64,
        prompt: String,
    },
    ReadRateLimits {
        thread_id: String,
        cwd: String,
        provider: ProviderId,
        request_id: u64,
    },
    /// Spends one banked reset credit and, when it succeeds, refreshes the
    /// same resolved profile binding's limits for the remaining count.
    RedeemResetCredit {
        thread_id: String,
        cwd: String,
        provider: ProviderId,
        request_id: u64,
        idempotency_key: String,
        credit_id: Option<String>,
    },
    /// Reads the signed-in member's account usage without starting a turn.
    ReadAccountUsage {
        thread_id: String,
        cwd: String,
        provider: ProviderId,
        request_id: u64,
    },
    Interrupt {
        thread_id: String,
    },
    /// Starts a harness runtime before the first turn. The engine answers
    /// immediately and bootstraps on its own task. The provider and cwd ride
    /// in the command because a new thread may not be persisted yet.
    Warm {
        thread_id: String,
        provider: crate::types::ProviderKey,
        cwd: String,
    },
    /// Archives a finished Codex worker thread through the adapter runtime
    /// that still holds its writer lock, falling back to the Codex CLI when
    /// no runtime is loaded or Codex refuses the request.
    ArchiveWorkerThread {
        thread_id: String,
    },
    Quit,
}

/// One completed reset-credit attempt and the same binding's refreshed limits
/// when the provider spent a credit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetCreditRedemption {
    pub outcome: crate::types::RateLimitResetCreditOutcome,
    pub info: Option<Box<RateLimitInfo>>,
    pub refresh_error: Option<String>,
}

pub enum EngineEvent {
    UserEcho {
        thread_id: String,
        turn: i64,
        text: String,
        provider: crate::types::ProviderKey,
        model: Option<String>,
        drain_id: Option<u64>,
    },
    TurnQueued {
        thread_id: String,
        provider: crate::types::ProviderKey,
    },
    TurnStarted {
        thread_id: String,
    },
    Turn(TurnEvent),
    SteerDelivered {
        thread_id: String,
        text: String,
    },
    SteerRejected {
        thread_id: String,
        text: String,
        reason: String,
    },
    ModelsLoaded {
        thread_id: String,
        provider: ProviderId,
        request_id: u64,
        models: Vec<String>,
        /// Model id -> the reasoning efforts the harness reported for it.
        efforts: std::collections::BTreeMap<String, Vec<String>>,
        live: usize,
        cached: usize,
        cached_age: Option<std::time::Duration>,
        error: Option<String>,
    },
    HandoffLoaded {
        thread_id: String,
        request_id: u64,
        preview: Option<Box<crate::handoff::HandoffPreview>>,
        error: Option<String>,
    },
    RateLimitsLoaded {
        provider: ProviderId,
        request_id: u64,
        /// The profile the read used, captured before the async query so a
        /// later selection change cannot misattribute the result.
        profile: Option<String>,
        /// The native Codex profile digest the read resolved, captured with
        /// the same config snapshot so a later file edit cannot relabel it.
        codex_profile_digest: Option<String>,
        info: Option<Box<RateLimitInfo>>,
        error: Option<String>,
    },
    AccountUsageLoaded {
        provider: ProviderId,
        request_id: u64,
        info: Option<Box<crate::types::AccountUsageInfo>>,
        error: Option<String>,
    },
    ResetCreditRedeemed {
        provider: ProviderId,
        request_id: u64,
        /// The profile the consume used, captured before the async query so
        /// a later selection change cannot misattribute the result.
        profile: Option<String>,
        /// The native Codex profile digest the consume resolved with the same
        /// config snapshot, matching `RateLimitsLoaded`.
        codex_profile_digest: Option<String>,
        redemption: Result<ResetCreditRedemption, String>,
    },
    TurnRejected {
        thread_id: String,
        text: String,
        reason: String,
        retry: bool,
        drain_id: Option<u64>,
    },
    TurnFinished {
        thread_id: String,
        ok: bool,
        error: Option<String>,
        phase: TurnPhase,
    },
}

struct TurnOutcome {
    final_text: String,
    usage: Option<TurnUsage>,
    native_session_id: Option<String>,
    rollout_path: Option<String>,
}

/// Durable state for one turn. Early returns, panics in the provider task, or
/// a closed stream still leave a terminal phase instead of a silent gap.
struct TurnLedger {
    store: SharedStore,
    thread_id: String,
    turn: i64,
    settled: bool,
}

impl TurnLedger {
    fn submitted(store: &SharedStore, thread_id: &str, turn: i64) -> TurnLedger {
        TurnLedger {
            store: store.clone(),
            thread_id: thread_id.to_string(),
            turn,
            settled: false,
        }
    }

    fn settle(&mut self, phase: TurnPhase, error: Option<&str>) {
        if self.settled {
            return;
        }
        if let Ok(store) = self.store.lock() {
            let _ = store.finish_turn_record(&self.thread_id, self.turn, phase, error);
        }
        self.settled = true;
    }

    fn set_phase(&mut self, phase: TurnPhase) {
        if self.settled {
            return;
        }
        if let Ok(store) = self.store.lock() {
            let _ = store.set_turn_phase(&self.thread_id, self.turn, phase);
        }
    }
}

impl Drop for TurnLedger {
    fn drop(&mut self) {
        if !self.settled {
            // A dropped ledger means the task ended without a provider
            // verdict. Do not claim the provider failed.
            self.settle(
                TurnPhase::Unverified,
                Some("turn ended without a terminal state"),
            );
        }
    }
}

/// Owns the engine's in-memory claim on a thread for the whole spawned task.
/// `run_turn` normally calls `finish`, but a panic or a dropped future still
/// releases the thread, its cancellation slot, and tells the UI the turn is
/// unverified. Without this guard a panicking adapter leaves `active_threads`
/// permanently set and every later submit is rejected.
struct TurnRunGuard {
    store: SharedStore,
    active_threads: Arc<Mutex<HashSet<String>>>,
    turn_cancellations: Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>>,
    engine_event_sender: std::sync::mpsc::Sender<EngineEvent>,
    thread_id: String,
    expected_turn: i64,
    finished: bool,
}

impl TurnRunGuard {
    fn new(
        store: SharedStore,
        active_threads: Arc<Mutex<HashSet<String>>>,
        turn_cancellations: Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>>,
        engine_event_sender: std::sync::mpsc::Sender<EngineEvent>,
        thread_id: String,
        expected_turn: i64,
    ) -> Self {
        Self {
            store,
            active_threads,
            turn_cancellations,
            engine_event_sender,
            thread_id,
            expected_turn,
            finished: false,
        }
    }

    fn finish(&mut self, phase: TurnPhase, error: Option<String>) {
        self.release_claim();
        self.finished = true;
        let ok = matches!(phase, TurnPhase::Completed);
        let _ = self.engine_event_sender.send(EngineEvent::TurnFinished {
            thread_id: self.thread_id.clone(),
            ok,
            error,
            phase,
        });
    }

    fn abandon(&mut self) {
        self.release_claim();
        self.finished = true;
    }

    fn release_claim(&self) {
        self.turn_cancellations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.thread_id);
        self.active_threads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.thread_id);
    }
}

impl Drop for TurnRunGuard {
    fn drop(&mut self) {
        if self.finished {
            // `finish` already released the claim. A new turn for this thread
            // may have inserted its own cancellation sender since then; do not
            // remove that newer claim.
            return;
        }
        self.release_claim();
        let record = self
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_turn_record(&self.thread_id, self.expected_turn)
            .ok()
            .flatten();
        let Some(record) = record.filter(record_is_owned_here) else {
            return;
        };
        let (phase, error) = (record.phase, record.error);
        let ok = matches!(phase, TurnPhase::Completed);
        let _ = self.engine_event_sender.send(EngineEvent::TurnFinished {
            thread_id: self.thread_id.clone(),
            ok,
            error,
            phase,
        });
    }
}

fn record_is_owned_here(record: &crate::store::TurnRow) -> bool {
    let pid = std::process::id();
    record.owner_pid == Some(pid) && record.owner_start == crate::process::current_process_start()
}

const QUIT_DISPOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// A retry can land in the gap between the failed turn's terminal phase
/// commit and the finishing guard's claim release. Poll briefly for that
/// release before refusing the retry.
const RETRY_CLAIM_WAIT_STEP: Duration = Duration::from_millis(20);
const RETRY_CLAIM_WAIT_STEPS: usize = 25;

fn phase_for_error(error: &str) -> TurnPhase {
    if error.to_ascii_lowercase().contains("interrupt") {
        TurnPhase::Interrupted
    } else {
        TurnPhase::Failed
    }
}

/// The exact turn a provider adapter is running. Steering is validated
/// against this claim, not just against the thread, so a steer cannot land in
/// a later turn for the same thread.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProviderClaim {
    thread_id: String,
    turn: i64,
}

type ProviderClaims = Arc<Mutex<HashMap<crate::types::ProviderKey, ProviderClaim>>>;

/// Marks the turn that currently owns a provider adapter. This keeps steering
/// and interrupts from reaching another thread's live turn.
struct ProviderOwnerGuard {
    claims: ProviderClaims,
    provider: crate::types::ProviderKey,
    claim: ProviderClaim,
}

impl ProviderOwnerGuard {
    fn claim(
        claims: ProviderClaims,
        provider: crate::types::ProviderKey,
        thread_id: &str,
        turn: i64,
    ) -> Self {
        let claim = ProviderClaim {
            thread_id: thread_id.to_string(),
            turn,
        };
        claims
            .lock()
            .unwrap()
            .insert(provider.clone(), claim.clone());
        Self {
            claims,
            provider,
            claim,
        }
    }
}

impl Drop for ProviderOwnerGuard {
    fn drop(&mut self) {
        if let Ok(mut claims) = self.claims.lock() {
            if claims.get(&self.provider) == Some(&self.claim) {
                claims.remove(&self.provider);
            }
        }
    }
}

/// One tool invocation of a turn, kept for the conversation history.
struct ToolRecord {
    id: Option<String>,
    label: String,
    outcome: ToolOutcome,
}

/// How a recorded tool call settled. A declined call was refused before it
/// ran, so it has no exit code and is not a failure.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ToolOutcome {
    Running,
    Done,
    Failed,
    Declined,
}

/// Persists the thinking a turn streamed as its own transcript row. The live
/// block only shows a bounded preview while the turn runs; a settled thread
/// keeps the full text so a reload or another surface can show it. Before the
/// first tool call the row lands at once, ahead of the text and the tool it
/// produced. After a tool call the row waits for the turn-end pass that writes
/// the tool rows, so the row lands after the tool it followed.
struct ReasoningSink<'a> {
    store: &'a SharedStore,
    late: &'a Arc<Mutex<Vec<String>>>,
    turn: i64,
    key: &'a str,
    model: &'a str,
    secrets: &'a [String],
}

impl ReasoningSink<'_> {
    fn flush(&self, after_tool: bool, thread_id: &str, text: &mut String) -> Result<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            text.clear();
            return Ok(());
        }
        // Per-event redaction cannot see a secret split across two deltas, so
        // the assembled buffer is scrubbed again before it is persisted.
        let clean = crate::redact::redact(trimmed, self.secrets);
        if after_tool {
            self.late
                .lock()
                .map_err(|_| anyhow::anyhow!("reasoning queue lock poisoned"))?
                .push(clean.into_owned());
        } else {
            let store = self
                .store
                .lock()
                .map_err(|_| anyhow::anyhow!("store lock poisoned"))?;
            store.add_message(
                thread_id,
                self.turn,
                "reasoning",
                Some(self.key),
                Some(self.model),
                clean.as_ref(),
            )?;
        }
        text.clear();
        Ok(())
    }
}

fn record_reasoning_error(slot: &Arc<Mutex<Option<String>>>, error: anyhow::Error) {
    let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_none() {
        *slot = Some(error.to_string());
    }
}

/// Pairs ToolStarted/ToolCompleted events the same way the live TUI list does:
/// a completion settles the most recent still-running record with that label.
/// A tool start opens a reply boundary only when it is a new running tool.
/// A progress update for a tool that is still running keeps the reply open,
/// an empty id cannot match, and an id whose tool already settled starts a
/// new tool when a provider reuses it.
fn tool_start_is_new(records: &[ToolRecord], id: Option<&str>) -> bool {
    match id {
        Some(id) => !records.iter().rev().any(|record| {
            record.outcome == ToolOutcome::Running && record.id.as_deref() == Some(id)
        }),
        None => true,
    }
}

fn record_tool_event(records: &mut Vec<ToolRecord>, event: &TurnEvent) {
    match event {
        TurnEvent::ToolStarted { id, tool, detail } => {
            let label = match detail {
                Some(detail) => format!("{tool} {detail}"),
                None => tool.clone(),
            };
            if let Some(id) = id.as_deref() {
                if let Some(record) = records.iter_mut().rev().find(|record| {
                    record.outcome == ToolOutcome::Running && record.id.as_deref() == Some(id)
                }) {
                    record.label = label;
                    return;
                }
            }
            records.push(ToolRecord {
                id: id.clone(),
                label,
                outcome: ToolOutcome::Running,
            });
        }
        TurnEvent::ToolCompleted {
            id,
            tool,
            detail,
            exit_code,
            declined,
        } => {
            let label = match detail {
                Some(detail) => format!("{tool} {detail}"),
                None => tool.clone(),
            };
            let outcome = if *declined {
                ToolOutcome::Declined
            } else if exit_code.is_some_and(|code| code != 0) {
                ToolOutcome::Failed
            } else {
                ToolOutcome::Done
            };
            // Prefer the provider's call id. Two identical commands running at
            // once must not settle each other's row.
            let matched = match id.as_deref() {
                Some(id) => records.iter_mut().rev().find(|record| {
                    record.outcome == ToolOutcome::Running && record.id.as_deref() == Some(id)
                }),
                None => {
                    let position = records
                        .iter()
                        .rposition(|record| {
                            record.outcome == ToolOutcome::Running && record.label == label
                        })
                        .or_else(|| {
                            // A completed row may carry more detail than its
                            // start row, such as a failed command's error line.
                            let prefix = format!("{tool} ");
                            records.iter().rposition(|record| {
                                record.outcome == ToolOutcome::Running
                                    && (record.label.as_str() == tool.as_str()
                                        || record.label.starts_with(&prefix))
                            })
                        });
                    position.map(|index| &mut records[index])
                }
            };
            match matched {
                Some(record) => {
                    // The completion may carry more detail than the start row,
                    // such as a failed command's last output line.
                    record.label = label;
                    record.outcome = outcome;
                }
                None => records.push(ToolRecord {
                    id: id.clone(),
                    label,
                    outcome,
                }),
            }
        }
        _ => {}
    }
}

#[derive(Clone)]
struct SubagentRecord {
    call_id: Option<String>,
    name: String,
    detail: Option<String>,
    effort: Option<String>,
    status: String,
    started_at: String,
    finished_at: Option<String>,
}

fn subagent_stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Records one subagent event and returns the index of the affected row so
/// the caller can persist exactly the row that changed.
fn record_subagent_event(records: &mut Vec<SubagentRecord>, event: &TurnEvent) -> usize {
    match event {
        TurnEvent::SubagentStarted {
            id,
            name,
            detail,
            effort,
        } => {
            if let Some(id) = id.as_deref() {
                if let Some(index) = records.iter().rposition(|record| {
                    record.status == "running" && record.call_id.as_deref() == Some(id)
                }) {
                    let record = &mut records[index];
                    record.name = name.clone();
                    record.detail = detail.clone();
                    if effort.is_some() {
                        record.effort = effort.clone();
                    }
                    return index;
                }
            }
            records.push(SubagentRecord {
                call_id: id.clone(),
                name: name.clone(),
                detail: detail.clone(),
                effort: effort.clone(),
                status: "running".to_string(),
                started_at: subagent_stamp(),
                finished_at: None,
            });
            records.len() - 1
        }
        TurnEvent::SubagentFinished {
            id,
            name,
            status,
            detail,
            effort,
        } => {
            let matched = match id.as_deref() {
                Some(id) => records.iter().rposition(|record| {
                    record.status == "running" && record.call_id.as_deref() == Some(id)
                }),
                None => records
                    .iter()
                    .rposition(|record| record.status == "running" && record.name == *name),
            };
            match matched {
                Some(index) => {
                    let record = &mut records[index];
                    record.status = status.clone();
                    record.finished_at = Some(subagent_stamp());
                    if detail.is_some() {
                        record.detail = detail.clone();
                    }
                    if effort.is_some() {
                        record.effort = effort.clone();
                    }
                    index
                }
                None => {
                    let now = subagent_stamp();
                    records.push(SubagentRecord {
                        call_id: id.clone(),
                        name: name.clone(),
                        detail: detail.clone(),
                        effort: effort.clone(),
                        status: status.clone(),
                        started_at: now.clone(),
                        finished_at: Some(now),
                    });
                    records.len() - 1
                }
            }
        }
        _ => records.len().saturating_sub(1),
    }
}

fn write_subagent_record(
    store: &BatonStore,
    thread_id: &str,
    turn: i64,
    provider: crate::types::ProviderKey,
    record: &SubagentRecord,
    settle: bool,
) -> Result<()> {
    // A turn that ends with a child still running leaves an honest
    // `unknown` row instead of a stale `running` that never updates.
    let status = if settle && record.status == "running" {
        "unknown"
    } else {
        record.status.as_str()
    };
    store.upsert_subagent(
        thread_id,
        turn,
        provider.as_str(),
        record.call_id.as_deref(),
        &record.name,
        record.detail.as_deref(),
        record.effort.as_deref(),
        status,
        &record.started_at,
        record.finished_at.as_deref(),
    )
}

fn persist_subagent_records(
    store: &BatonStore,
    thread_id: &str,
    turn: i64,
    provider: crate::types::ProviderKey,
    records: &[SubagentRecord],
) -> Result<()> {
    for record in records {
        write_subagent_record(store, thread_id, turn, provider.clone(), record, true)?;
    }
    Ok(())
}

/// Writes the turn's tool rows. The caller runs after `start_turn` returned, so
/// a record without a result was cut off by the terminal event or the adapter
/// error. Mark it stopped so a reloaded transcript never shows an active tool
/// for a settled turn.
fn persist_tool_records(
    store: &BatonStore,
    thread_id: &str,
    turn: i64,
    provider: crate::types::ProviderKey,
    records: &[ToolRecord],
) -> Result<()> {
    for record in records {
        let (marker, label) = match record.outcome {
            ToolOutcome::Done => ("✓", record.label.clone()),
            ToolOutcome::Failed => (crate::store::FAILED_TOOL_MARKER, record.label.clone()),
            ToolOutcome::Declined => ("⊘", record.label.clone()),
            ToolOutcome::Running => ("■", format!("{} (stopped)", record.label)),
        };
        store.add_message(
            thread_id,
            turn,
            "tool",
            Some(provider.as_str()),
            None,
            &format!("{marker} {label}"),
        )?;
    }
    Ok(())
}

/// Replaces a configured secret in every provider-originated display string
/// before the event reaches the TUI, the `--json` stream, or the stored reply:
/// text, tool names and details, approval and question text, plan text,
/// subagent names and details, final text, and errors. Structural identifiers
/// (ids, session ids, and paths) are not rewritten because routing and
/// persistence depend on them. Question options always get their stable ids
/// first, so an answer still routes by id and the adapter keeps the raw
/// provider label.
pub(crate) fn redact_turn_event(event: &mut TurnEvent, secrets: &[String]) {
    fn scrub(value: &mut String, secrets: &[String]) {
        if let std::borrow::Cow::Owned(clean) = crate::redact::redact(value, secrets) {
            *value = clean;
        }
    }
    fn scrub_option(value: &mut Option<String>, secrets: &[String]) {
        if let Some(value) = value {
            scrub(value, secrets);
        }
    }
    if let TurnEvent::QuestionRequest { questions, .. } = event {
        for question in questions.iter_mut() {
            question.assign_option_ids();
            if !secrets.is_empty() {
                scrub(&mut question.header, secrets);
                scrub(&mut question.question, secrets);
                for option in &mut question.options {
                    scrub(&mut option.label, secrets);
                    scrub(&mut option.description, secrets);
                }
            }
        }
    }
    if secrets.is_empty() {
        return;
    }
    match event {
        TurnEvent::TextDelta { text }
        | TurnEvent::ReasoningDelta { text }
        | TurnEvent::AssistantText { text } => scrub(text, secrets),
        TurnEvent::Notice { text } => scrub(text, secrets),
        TurnEvent::PromptSuggestion { text } => scrub(text, secrets),
        TurnEvent::RetryActivity { message, .. } => scrub(message, secrets),
        TurnEvent::ThreadGoal {
            goal: Some(goal), ..
        } => scrub(goal, secrets),
        TurnEvent::GoalCheck { objective, reason } => {
            scrub(objective, secrets);
            scrub(reason, secrets);
        }
        TurnEvent::ModelKept { .. } => {}
        TurnEvent::ToolStarted { tool, detail, .. }
        | TurnEvent::ToolCompleted { tool, detail, .. } => {
            scrub(tool, secrets);
            scrub_option(detail, secrets)
        }
        TurnEvent::ToolInput { input, .. } => scrub(input, secrets),
        TurnEvent::DiffPatch { text, .. } => scrub(text, secrets),
        TurnEvent::ApprovalRequest {
            summary, choices, ..
        } => {
            scrub(summary, secrets);
            for choice in choices {
                scrub(&mut choice.label, secrets);
            }
        }
        TurnEvent::PlanUpdated {
            explanation,
            entries,
            ..
        } => {
            scrub_option(explanation, secrets);
            for entry in entries {
                scrub(&mut entry.content, secrets);
            }
        }
        TurnEvent::SubagentStarted { name, detail, .. }
        | TurnEvent::SubagentFinished { name, detail, .. } => {
            scrub(name, secrets);
            scrub_option(detail, secrets)
        }
        TurnEvent::BackgroundTasks { tasks } => {
            for task in tasks {
                scrub_option(&mut task.description, secrets);
            }
        }
        TurnEvent::TurnCompleted { final_text, .. } => scrub(final_text, secrets),
        TurnEvent::TurnInterrupted { reason } => scrub_option(reason, secrets),
        TurnEvent::TurnFailed { error } => scrub(error, secrets),
        _ => {}
    }
}

pub fn build_adapters(
    store: &SharedStore,
    home: &std::path::Path,
    cwd: &std::path::Path,
) -> Vec<SharedAdapter> {
    // ACP advertises the session promptSuggestions capability at initialize,
    // which runs once per process, so the flag is read when the adapters are
    // built and reaches the next process that starts.
    let prompt_suggestions = crate::config::prompt_suggestions(home);
    let process_recorder =
        crate::process::ProcessRecorder::new(store.clone(), cwd.to_string_lossy().to_string());
    let claude_recorder = process_recorder.clone();
    let grok_recorder = process_recorder.clone();
    let cwd_for_grok = cwd.to_path_buf();
    let (grok_program, grok_leading) = crate::config::configured_command_override(ProviderId::Grok)
        .unwrap_or_else(|| ("grok".to_string(), Vec::new()));
    let grok_spawn_program = grok_program.clone();
    let grok_spawn_leading = grok_leading.clone();
    let grok_launch_program = crate::doctor::resolved_program(&grok_spawn_program);
    let grok_spawner = Arc::new(
        move |auth_env: &[(String, String)]| -> anyhow::Result<crate::adapters::TransportHalves> {
            let mut command = tokio::process::Command::new(&grok_launch_program);
            command.args(&grok_spawn_leading);
            command.args(["agent", "stdio"]);
            command.current_dir(&cwd_for_grok);
            command.env("GROK_OAUTH2_REFERRER", "baton");
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::null());
            for (key, value) in auth_env {
                command.env(key, value);
            }
            crate::provider_runtime::spawn_tracked_provider(
                command,
                ProviderId::Grok,
                &grok_recorder,
            )
        },
    );
    let antigravity_recorder = process_recorder.clone();
    let cwd_for_antigravity = cwd.to_path_buf();
    let antigravity_home = home.join("antigravity");
    let antigravity_gemini = antigravity_home.join("gemini");
    // A stable per-home log lets a failed turn read why agy exited. agy
    // rewrites it on spawn, so only the latest process is described.
    let antigravity_log = antigravity_home
        .join("antigravity-acp")
        .join("log")
        .join("acp-server-baton.log");
    let antigravity_log_for_spawn = antigravity_log.clone();
    // A command override replaces the built-in agy program for the chat and
    // the usage read. It is read once at runtime start, like the keymap.
    let (antigravity_program, antigravity_leading) = crate::config::load_config_file(home)
        .and_then(|file| crate::config::command_override(&file, ProviderId::Antigravity))
        .unwrap_or_else(|| ("agy".to_string(), Vec::new()));
    let antigravity_spawn_program = antigravity_program.clone();
    let antigravity_spawn_leading = antigravity_leading.clone();
    let antigravity_launch_program = crate::doctor::resolved_program(&antigravity_spawn_program);
    let antigravity_spawner = Arc::new(
        move |auth_env: &[(String, String)]| -> anyhow::Result<crate::adapters::TransportHalves> {
            std::fs::create_dir_all(&antigravity_gemini)?;
            if let Err(error) = crate::antigravity_profile::prepare(&antigravity_gemini) {
                if std::env::var_os("BATON_DEBUG_ACP").is_some() {
                    eprintln!("baton antigravity profile: {error}");
                }
            }
            // The agy CLI serves ACP itself. The explicit gemini dir and app
            // data dir keep baton's profile isolated from the user's IDE.
            let mut command = tokio::process::Command::new(&antigravity_launch_program);
            command.args(&antigravity_spawn_leading);
            command.arg("acp");
            command.arg("--gemini-dir").arg(&antigravity_gemini);
            command.arg("--app-data-dir").arg("antigravity-acp");
            if let Some(log_dir) = antigravity_log_for_spawn.parent() {
                std::fs::create_dir_all(log_dir)?;
            }
            // A fresh log per spawn keeps an old disk-full line from being
            // mistaken for this process's cause.
            let _ = std::fs::File::create(&antigravity_log_for_spawn);
            command.arg("--log-file").arg(&antigravity_log_for_spawn);
            command.current_dir(&cwd_for_antigravity);
            command.env("AGY_ACP_FORCE_FILE_STORAGE", "1");
            command.env("GEMINI_HOME", &antigravity_gemini);
            if !auth_env
                .iter()
                .any(|(key, _)| key == "GEMINI_API_KEY" || key == "GOOGLE_API_KEY")
            {
                command.env_remove("GEMINI_API_KEY");
                command.env_remove("GOOGLE_API_KEY");
            }
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::null());
            for (key, value) in auth_env {
                command.env(key, value);
            }
            crate::provider_runtime::spawn_tracked_provider(
                command,
                ProviderId::Antigravity,
                &antigravity_recorder,
            )
        },
    );
    let cursor_recorder = process_recorder.clone();
    let cwd_for_cursor = cwd.to_path_buf();
    let (cursor_program, cursor_leading) =
        crate::config::configured_command_override(ProviderId::Cursor)
            .unwrap_or_else(|| ("cursor-agent".to_string(), Vec::new()));
    let cursor_spawn_program = cursor_program.clone();
    let cursor_spawn_leading = cursor_leading.clone();
    let cursor_launch_program = crate::doctor::resolved_program(&cursor_spawn_program);
    let cursor_spawner = Arc::new(
        move |auth_env: &[(String, String)]| -> anyhow::Result<crate::adapters::TransportHalves> {
            // Cursor's ACP authenticate opens a browser login. Fail fast with
            // a clear hint instead of hanging a headless turn.
            if auth_env.is_empty() {
                let mut status_command = std::process::Command::new(&cursor_launch_program);
                status_command.args(&cursor_spawn_leading).arg("status");
                crate::windows_path::bound_windows_child_path_std(&mut status_command);
                let status = status_command.output()?;
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&status.stdout),
                    String::from_utf8_lossy(&status.stderr)
                );
                if !status.status.success() || text.to_ascii_lowercase().contains("not logged in") {
                    anyhow::bail!(
                        "{} is not logged in; run `{} login`, then retry",
                        cursor_spawn_program,
                        cursor_spawn_program
                    );
                }
            }
            let mut command = tokio::process::Command::new(&cursor_launch_program);
            command.args(&cursor_spawn_leading);
            command.arg("acp");
            command.current_dir(&cwd_for_cursor);
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::null());
            for (key, value) in auth_env {
                command.env(key, value);
            }
            crate::provider_runtime::spawn_tracked_provider(
                command,
                ProviderId::Cursor,
                &cursor_recorder,
            )
        },
    );
    let mut adapters: Vec<SharedAdapter> = vec![
        Arc::new(tokio::sync::Mutex::new(
            Box::new(crate::adapters::claude::ClaudeAdapter::new(
                crate::adapters::claude::ClaudeAdapter::real_spawner_with_recorder(claude_recorder),
            )) as Box<dyn crate::adapters::BatonAdapter>,
        )),
        crate::provider_runtime::build_codex_adapter(store, cwd),
        Arc::new(tokio::sync::Mutex::new(Box::new(
            crate::adapters::acp::AcpAdapter::new_cursor(cursor_spawner)
                .with_prompt_suggestions(prompt_suggestions),
        )
            as Box<dyn crate::adapters::BatonAdapter>)),
        Arc::new(tokio::sync::Mutex::new(Box::new(
            crate::adapters::acp::AcpAdapter::new_grok(grok_spawner)
                .with_prompt_suggestions(prompt_suggestions),
        )
            as Box<dyn crate::adapters::BatonAdapter>)),
        crate::provider_runtime::build_opencode_adapter(store, cwd),
        Arc::new(tokio::sync::Mutex::new(Box::new(
            crate::adapters::acp::AcpAdapter::new_antigravity_with_argv(
                antigravity_spawner,
                std::iter::once(std::ffi::OsString::from(antigravity_program))
                    .chain(
                        antigravity_leading
                            .into_iter()
                            .map(std::ffi::OsString::from),
                    )
                    .collect(),
                antigravity_home.join("gemini"),
                Some(antigravity_log),
            )
            .with_prompt_suggestions(prompt_suggestions),
        )
            as Box<dyn crate::adapters::BatonAdapter>)),
    ];
    // One generic ACP adapter per configured agent. The command is spawned
    // directly, never through a shell, so the config cannot inject one.
    if let Ok(agents) = crate::config::configured_agents(home) {
        for agent in agents.into_values() {
            let command = agent.command.clone();
            let args = agent.args.clone();
            let env = agent.env.clone();
            let cwd_for_agent = cwd.to_path_buf();
            let spawner = Arc::new(
                move |auth_env: &[(String, String)]| -> anyhow::Result<
                    crate::adapters::TransportHalves,
                > {
                    let mut child = tokio::process::Command::new(&command);
                    child.args(&args);
                    child.current_dir(&cwd_for_agent);
                    child.stdin(std::process::Stdio::piped());
                    child.stdout(std::process::Stdio::piped());
                    child.stderr(std::process::Stdio::null());
                    for (key, value) in &env {
                        child.env(key, value);
                    }
                    for (key, value) in auth_env {
                        child.env(key, value);
                    }
                    crate::windows_path::bound_windows_child_path_tokio(&mut child);
                    let child = child.spawn()?;
                    crate::adapters::child_halves(child)
                },
            );
            adapters.push(Arc::new(tokio::sync::Mutex::new(Box::new(
                crate::adapters::acp::AcpAdapter::configured_with_command(
                    agent.key,
                    &agent.command,
                    spawner,
                )
                .with_prompt_suggestions(prompt_suggestions),
            )
                as Box<dyn crate::adapters::BatonAdapter>)));
        }
    }
    adapters
}

pub struct EngineInput {
    pub home: std::path::PathBuf,
    pub adapters: Vec<SharedAdapter>,
    pub interrupt_handles: Vec<(crate::types::ProviderKey, Arc<dyn Fn() + Send + Sync>)>,
    pub steer_handles: Vec<(crate::types::ProviderKey, SteerHandle)>,
    pub command_receiver: tokio::sync::mpsc::UnboundedReceiver<EngineCommand>,
    pub engine_event_sender: std::sync::mpsc::Sender<EngineEvent>,
    pub turn_event_sender: ThreadTurnEventSender,
}

pub async fn run_engine(store: SharedStore, input: EngineInput) -> Result<()> {
    let EngineInput {
        home,
        adapters,
        interrupt_handles,
        steer_handles,
        mut command_receiver,
        engine_event_sender,
        turn_event_sender,
    } = input;
    let active_threads: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let adapter_indices: Arc<HashMap<crate::types::ProviderKey, usize>> = Arc::new({
        let mut indices = HashMap::new();
        for (index, adapter) in adapters.iter().enumerate() {
            if let Ok(adapter) = adapter.try_lock() {
                indices.insert(adapter.id(), index);
            }
        }
        indices
    });
    let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
    let warm_in_flight: Arc<Mutex<HashSet<crate::types::ProviderKey>>> =
        Arc::new(Mutex::new(HashSet::new()));
    let turn_cancellations: Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    // A harness signals here when it keeps streaming after its last turn
    // settled. The engine opens an inferred wake turn for that thread.
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let wake_sender: crate::adapters::WakeTurnSender = {
        let wake_tx = wake_tx.clone();
        std::sync::Arc::new(move |thread_id: String| {
            let _ = wake_tx.send(thread_id);
        })
    };
    loop {
        let command = tokio::select! {
            command = command_receiver.recv() => match command {
                Some(command) => command,
                None => break,
            },
            thread_id = wake_rx.recv() => {
                if let Some(thread_id) = thread_id {
                    start_wake_turn(
                        &home,
                        &store,
                        &adapters,
                        &adapter_indices,
                        &provider_claims,
                        &turn_cancellations,
                        &active_threads,
                        &engine_event_sender,
                        &turn_event_sender,
                        &wake_sender,
                        thread_id,
                    );
                }
                continue;
            }
        };
        match command {
            EngineCommand::Quit => {
                // Wake queued turns, ask the provider owners to stop, then
                // dispose without letting one stuck adapter hold the process
                // open forever.
                let cancellations = turn_cancellations
                    .lock()
                    .unwrap()
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                for cancel in cancellations {
                    let _ = cancel.send(true);
                }
                let claims = provider_claims.lock().unwrap().clone();
                for provider in claims.keys() {
                    if let Some((_, handle)) = interrupt_handles
                        .iter()
                        .find(|(candidate, _)| candidate == provider)
                    {
                        handle();
                    }
                }
                for adapter in &adapters {
                    if let Ok(mut adapter) =
                        tokio::time::timeout(QUIT_DISPOSE_TIMEOUT, adapter.lock()).await
                    {
                        let _ = adapter.dispose().await;
                    }
                }
                break;
            }
            EngineCommand::Steer { thread_id, text } => {
                // A configured agent's claim and steer handle are keyed by its
                // stored name, not by the built-in fallback the thread row
                // carries for display.
                let resolved = {
                    let store = store.lock().unwrap();
                    store.get_thread(&thread_id).ok().flatten().map(|thread| {
                        let model = thread.current_model.clone().unwrap_or_else(|| {
                            crate::models::default_model(thread.current_provider).to_string()
                        });
                        (
                            thread.provider_key,
                            thread.current_provider,
                            model,
                            thread.cwd,
                        )
                    })
                };
                let claim = resolved
                    .as_ref()
                    .and_then(|(key, _, _, _)| provider_claims.lock().unwrap().get(key).cloned());
                let handle = resolved.as_ref().and_then(|(key, _, _, _)| {
                    steer_handles
                        .iter()
                        .find(|(candidate, _)| candidate == key)
                        .map(|(_, handle)| handle.clone())
                });
                let Some((provider_key, provider, model, thread_cwd)) = resolved else {
                    let _ = engine_event_sender.send(EngineEvent::SteerRejected {
                        thread_id,
                        text,
                        reason: "thread not found".into(),
                    });
                    continue;
                };
                let Some(claim) = claim else {
                    let _ = engine_event_sender.send(EngineEvent::SteerRejected {
                        thread_id,
                        text,
                        reason: "no live turn for this harness".into(),
                    });
                    continue;
                };
                let Some(handle) = handle else {
                    let _ = engine_event_sender.send(EngineEvent::SteerRejected {
                        thread_id,
                        text,
                        reason: "this harness does not support steering".into(),
                    });
                    continue;
                };
                if claim.thread_id != thread_id {
                    let _ = engine_event_sender.send(EngineEvent::SteerRejected {
                        thread_id,
                        text,
                        reason: "another thread owns this harness".into(),
                    });
                    continue;
                }
                // Delivery is asynchronous and turn-scoped. The echo and the
                // stored message wait for the harness verdict so the
                // transcript never claims a steer that was not delivered.
                let turn = claim.turn;
                let sender = engine_event_sender.clone();
                let store = store.clone();
                // The provider reads the expanded quote; the echo, stored
                // message, and a rejection keep the raw citation link.
                let expanded_steer =
                    crate::assistant_citations::expand_assistant_citations_for_provider(&text);
                let steer_text = match skill_dispatch() {
                    SkillDispatch::Disabled => expanded_steer,
                    SkillDispatch::CurrentMessage if provider_key.builtin().is_some() => {
                        crate::skill_dispatch::prompt_for_provider_from_in(
                            provider,
                            &expanded_steer,
                            None,
                            std::path::Path::new(&thread_cwd),
                        )
                    }
                    SkillDispatch::From(offset) if provider_key.builtin().is_some() => {
                        let mentions_from =
                            crate::assistant_citations::expanded_offset_for_raw_prompt(
                                &text,
                                offset.min(text.len()),
                            );
                        crate::skill_dispatch::prompt_for_provider_at(
                            provider,
                            &expanded_steer,
                            mentions_from,
                            std::path::Path::new(&thread_cwd),
                        )
                    }
                    SkillDispatch::CurrentMessage | SkillDispatch::From(_) => expanded_steer,
                };
                tokio::spawn(async move {
                    let outcome = handle(SteerRequest {
                        thread_id: thread_id.clone(),
                        turn,
                        text: steer_text,
                    })
                    .await;
                    if outcome == SteerOutcome::Delivered {
                        {
                            let store = store.lock().unwrap();
                            let _ = store.add_message(
                                &thread_id,
                                turn,
                                "user",
                                Some(provider.as_str()),
                                Some(&model),
                                &text,
                            );
                        }
                        let _ = sender.send(EngineEvent::SteerDelivered {
                            thread_id: thread_id.clone(),
                            text: text.clone(),
                        });
                        let _ = sender.send(EngineEvent::UserEcho {
                            thread_id,
                            turn,
                            text,
                            provider: provider_key,
                            model: Some(model),
                            drain_id: None,
                        });
                    } else {
                        let reason = match outcome {
                            SteerOutcome::StaleTurn => {
                                "the turn ended before the harness took the message".to_string()
                            }
                            SteerOutcome::Unavailable(reason) => reason,
                            SteerOutcome::Delivered => unreachable!(),
                        };
                        let _ = sender.send(EngineEvent::SteerRejected {
                            thread_id,
                            text,
                            reason,
                        });
                    }
                });
            }
            EngineCommand::ListModels {
                thread_id,
                provider,
                request_id,
                profile,
            } => {
                let store = store.clone();
                let home = home.clone();
                let adapters = adapters.clone();
                let sender = engine_event_sender.clone();
                tokio::spawn(async move {
                    let result = load_provider_models(
                        &store,
                        &home,
                        &adapters,
                        &thread_id,
                        provider,
                        profile.as_deref(),
                    )
                    .await;
                    let (models, efforts, live, cached, cached_age, error) = match result {
                        Ok(catalog) => (
                            catalog.models,
                            catalog.efforts,
                            catalog.live,
                            catalog.cached,
                            catalog.cached_age,
                            catalog.error,
                        ),
                        Err(error) => (
                            Vec::new(),
                            Default::default(),
                            0,
                            0,
                            None,
                            Some(error.to_string()),
                        ),
                    };
                    let _ = sender.send(EngineEvent::ModelsLoaded {
                        thread_id,
                        provider,
                        request_id,
                        models,
                        efforts,
                        live,
                        cached,
                        cached_age,
                        error,
                    });
                });
            }
            EngineCommand::PreviewHandoff {
                thread_id,
                provider,
                request_id,
                prompt,
            } => {
                let store = store.clone();
                let home = home.clone();
                let sender = engine_event_sender.clone();
                let event_thread_id = thread_id.clone();
                tokio::spawn(async move {
                    let built = tokio::task::spawn_blocking(move || {
                        let thread = {
                            let guard = store.lock().unwrap();
                            match guard.get_thread(&thread_id) {
                                Ok(Some(thread)) => thread,
                                Ok(None) => {
                                    return Err(format!("thread not found: {thread_id}"));
                                }
                                Err(error) => return Err(error.to_string()),
                            }
                        };
                        let inputs = {
                            let guard = store.lock().unwrap();
                            crate::handoff::preview_inputs(&guard, &thread, provider, &home)
                                .map_err(|error| error.to_string())?
                        };
                        Ok(inputs.map(|inputs| {
                            Box::new(crate::handoff::preview_from_inputs(
                                &thread, provider, &prompt, inputs,
                            ))
                        }))
                    })
                    .await
                    .unwrap_or_else(|error| Err(error.to_string()));
                    let (preview, error) = match built {
                        Ok(preview) => (preview, None),
                        Err(error) => (None, Some(error)),
                    };
                    let _ = sender.send(EngineEvent::HandoffLoaded {
                        thread_id: event_thread_id,
                        request_id,
                        preview,
                        error,
                    });
                });
            }
            EngineCommand::ReadRateLimits {
                thread_id,
                cwd,
                provider,
                request_id,
            } => {
                // Keep the tri-state pin: Some("") forces the provider entry,
                // Some(name) a named profile, None follows the global choice.
                // The event reports the resolved profile and digest from one
                // resolve, so a default-pinned thread never borrows a named
                // profile's snapshot under the default label.
                let pin = store
                    .lock()
                    .unwrap()
                    .thread_effective_profile(&thread_id, provider)
                    .ok()
                    .flatten();
                let home = home.clone();
                let adapters = adapters.clone();
                let adapter_indices = adapter_indices.clone();
                let sender = engine_event_sender.clone();
                tokio::spawn(async move {
                    let config = crate::config::resolve_provider_config_pinned(
                        provider,
                        &home,
                        std::path::Path::new(&cwd),
                        None,
                        None,
                        None,
                        pin.as_deref(),
                    );
                    let profile = config.profile.clone();
                    let codex_profile_digest = config.model_cache_tag().map(str::to_string);
                    let result =
                        load_provider_rate_limits(&config, &adapters, &adapter_indices).await;
                    let (info, error) = match result {
                        Ok(info) => (info, None),
                        Err(error) => (None, Some(error.to_string())),
                    };
                    let _ = sender.send(EngineEvent::RateLimitsLoaded {
                        provider,
                        request_id,
                        profile,
                        codex_profile_digest,
                        info: info.map(Box::new),
                        error,
                    });
                });
            }
            EngineCommand::RedeemResetCredit {
                thread_id,
                cwd,
                provider,
                request_id,
                idempotency_key,
                credit_id,
            } => {
                let pin = store
                    .lock()
                    .unwrap()
                    .thread_effective_profile(&thread_id, provider)
                    .ok()
                    .flatten();
                let home = home.clone();
                let adapters = adapters.clone();
                let adapter_indices = adapter_indices.clone();
                let sender = engine_event_sender.clone();
                tokio::spawn(async move {
                    let config = crate::config::resolve_provider_config_pinned(
                        provider,
                        &home,
                        std::path::Path::new(&cwd),
                        None,
                        None,
                        None,
                        pin.as_deref(),
                    );
                    let profile = config.profile.clone();
                    let codex_profile_digest = config.model_cache_tag().map(str::to_string);
                    let redemption = load_provider_redeem_reset_credit(
                        &config,
                        &adapters,
                        &adapter_indices,
                        &idempotency_key,
                        credit_id.as_deref(),
                    )
                    .await
                    .map_err(|error| error.to_string());
                    let _ = sender.send(EngineEvent::ResetCreditRedeemed {
                        provider,
                        request_id,
                        profile,
                        codex_profile_digest,
                        redemption,
                    });
                });
            }
            EngineCommand::ReadAccountUsage {
                thread_id,
                cwd,
                provider,
                request_id,
            } => {
                // Keep the tri-state pin: Some("") forces the provider entry,
                // Some(name) a named profile, None follows the global choice.
                let profile = store
                    .lock()
                    .unwrap()
                    .thread_effective_profile(&thread_id, provider)
                    .ok()
                    .flatten();
                let home = home.clone();
                let adapters = adapters.clone();
                let adapter_indices = adapter_indices.clone();
                let sender = engine_event_sender.clone();
                tokio::spawn(async move {
                    let result = load_provider_account_usage(
                        &home,
                        &adapters,
                        &adapter_indices,
                        &cwd,
                        provider,
                        profile.as_deref(),
                    )
                    .await;
                    let (info, error) = match result {
                        Ok(info) => (info, None),
                        Err(error) => (None, Some(error.to_string())),
                    };
                    let _ = sender.send(EngineEvent::AccountUsageLoaded {
                        provider,
                        request_id,
                        info: info.map(Box::new),
                        error,
                    });
                });
            }
            EngineCommand::Warm {
                thread_id,
                provider,
                cwd,
            } => {
                let key = provider;
                let first = warm_in_flight
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(key.clone());
                if !first {
                    continue;
                }
                let adapters = adapters.clone();
                let adapter_indices = adapter_indices.clone();
                let home = home.clone();
                let store = store.clone();
                let in_flight = warm_in_flight.clone();
                let warm_thread = thread_id.clone();
                tokio::spawn(async move {
                    warm_adapter(
                        &store,
                        &home,
                        &adapters,
                        &adapter_indices,
                        &key,
                        &cwd,
                        &warm_thread,
                    )
                    .await;
                    in_flight
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&key);
                });
            }
            EngineCommand::ArchiveWorkerThread { thread_id } => {
                let adapters = adapters.clone();
                let adapter_indices = adapter_indices.clone();
                let home = home.clone();
                let store = store.clone();
                tokio::spawn(async move {
                    let (session, title) = {
                        let guard = store.lock().unwrap();
                        let session = guard
                            .get_provider_session(&thread_id, ProviderId::Codex)
                            .ok()
                            .flatten();
                        let title = guard
                            .get_thread(&thread_id)
                            .ok()
                            .flatten()
                            .map(|thread| thread.title);
                        (session, title)
                    };
                    let Some(session) = session else {
                        return;
                    };
                    let key: crate::types::ProviderKey = ProviderId::Codex.into();
                    let archived = match adapter_indices
                        .get(&key)
                        .and_then(|index| adapters.get(*index))
                    {
                        Some(adapter) => adapter
                            .lock()
                            .await
                            .archive_session(&session.native_session_id, title.as_deref())
                            .await
                            .unwrap_or(false),
                        None => false,
                    };
                    if archived {
                        return;
                    }
                    // The runtime is gone or Codex refused the RPC. The Codex
                    // CLI reaches the same home without a loaded writer.
                    let host_id = store.lock().unwrap().host_id().map(str::to_string);
                    crate::orchestrate::archive_codex_worker_thread_soon(home, host_id, thread_id);
                });
            }
            EngineCommand::Interrupt { thread_id } => {
                // A configured agent stores its own key while `current_provider`
                // keeps the built-in fallback. Interrupt must follow the key, or
                // the agent that owns the turn never receives its cancel.
                let provider = store
                    .lock()
                    .unwrap()
                    .get_thread(&thread_id)
                    .ok()
                    .flatten()
                    .map(|thread| thread.provider_key);
                if let Some(provider) = provider {
                    let owner = provider_claims
                        .lock()
                        .unwrap()
                        .get(&provider)
                        .map(|claim| claim.thread_id.clone());
                    let cancel = turn_cancellations.lock().unwrap().get(&thread_id).cloned();
                    if let Some(cancel) = cancel {
                        let _ = cancel.send(true);
                    }
                    if owner.as_deref() == Some(thread_id.as_str()) {
                        if let Some((_, handle)) = interrupt_handles
                            .iter()
                            .find(|(candidate, _)| *candidate == provider)
                        {
                            handle();
                        }
                    }
                }
            }
            EngineCommand::Submit {
                thread_id,
                text,
                display_text,
                permission_mode,
                skip_handoff,
                handoff_declined,
                expected_provider,
                retry,
                automatic,
                drain_queued,
                drain_id,
            } => {
                let rejected_text = || display_text.clone().unwrap_or_else(|| text.clone());
                if let Some(expected_provider) = expected_provider.clone() {
                    let current = store
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .get_thread(&thread_id);
                    match current {
                        Ok(Some(thread)) if thread.provider_key == expected_provider => {}
                        Ok(Some(thread)) => {
                            let _ = engine_event_sender.send(EngineEvent::TurnRejected {
                                thread_id,
                                text: rejected_text(),
                                reason: format!(
                                    "the thread harness changed to {} while retry was confirming",
                                    thread.provider_key
                                ),
                                retry,
                                drain_id,
                            });
                            continue;
                        }
                        Ok(None) => {
                            let _ = engine_event_sender.send(EngineEvent::TurnRejected {
                                thread_id,
                                text: rejected_text(),
                                reason: "the thread no longer exists while retry was confirming"
                                    .into(),
                                retry,
                                drain_id,
                            });
                            continue;
                        }
                        Err(error) => {
                            let _ = engine_event_sender.send(EngineEvent::TurnRejected {
                                thread_id,
                                text: rejected_text(),
                                reason: format!(
                                    "cannot read the thread for retry admission: {error}"
                                ),
                                retry,
                                drain_id,
                            });
                            continue;
                        }
                    }
                }
                let mut accepted = active_threads.lock().unwrap().insert(thread_id.clone());
                if !accepted && retry {
                    for _ in 0..RETRY_CLAIM_WAIT_STEPS {
                        tokio::time::sleep(RETRY_CLAIM_WAIT_STEP).await;
                        if active_threads.lock().unwrap().insert(thread_id.clone()) {
                            accepted = true;
                            break;
                        }
                    }
                }
                if !accepted {
                    let _ = engine_event_sender.send(EngineEvent::TurnRejected {
                        thread_id,
                        text: rejected_text(),
                        reason: "a turn is already running for this thread".into(),
                        retry,
                        drain_id,
                    });
                    continue;
                }
                let (cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
                turn_cancellations
                    .lock()
                    .unwrap()
                    .insert(thread_id.clone(), cancel_sender);
                tokio::spawn(run_turn(TurnRun {
                    store: store.clone(),
                    home: home.clone(),
                    adapters: adapters.clone(),
                    adapter_indices: adapter_indices.clone(),
                    provider_claims: provider_claims.clone(),
                    turn_cancellations: turn_cancellations.clone(),
                    cancel_receiver,
                    thread_id,
                    text,
                    display_text,
                    permission_mode,
                    skip_handoff,
                    handoff_declined,
                    expected_provider,
                    retry,
                    automatic,
                    drain_queued,
                    drain_id,
                    engine_event_sender: engine_event_sender.clone(),
                    turn_event_sender: turn_event_sender.clone(),
                    active_threads: active_threads.clone(),
                    wake: false,
                    wake_sender: wake_sender.clone(),
                }));
            }
        }
    }
    Ok(())
}

/// Opens an inferred wake turn for a thread whose harness started work on its
/// own. A live turn for the thread, a changed harness, or an adapter that has
/// already drained the self-started update is left alone.
#[allow(clippy::too_many_arguments)]
fn start_wake_turn(
    home: &std::path::Path,
    store: &SharedStore,
    adapters: &[SharedAdapter],
    adapter_indices: &Arc<HashMap<crate::types::ProviderKey, usize>>,
    provider_claims: &ProviderClaims,
    turn_cancellations: &Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>>,
    active_threads: &Arc<Mutex<HashSet<String>>>,
    engine_event_sender: &std::sync::mpsc::Sender<EngineEvent>,
    turn_event_sender: &ThreadTurnEventSender,
    wake_sender: &crate::adapters::WakeTurnSender,
    thread_id: String,
) {
    if active_threads.lock().unwrap().contains(&thread_id) {
        return;
    }
    let resolved = store
        .lock()
        .unwrap()
        .get_thread(&thread_id)
        .ok()
        .flatten()
        .map(|thread| (thread.provider_key, thread.permission_mode));
    let Some((key, permission_mode)) = resolved else {
        return;
    };
    let Some(&index) = adapter_indices.get(&key) else {
        return;
    };
    let pending = match adapters[index].try_lock() {
        Ok(adapter) => adapter.has_pending_wake(&thread_id),
        Err(_) => false,
    };
    if !pending || !active_threads.lock().unwrap().insert(thread_id.clone()) {
        return;
    }
    let (cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
    turn_cancellations
        .lock()
        .unwrap()
        .insert(thread_id.clone(), cancel_sender);
    tokio::spawn(run_turn(TurnRun {
        store: store.clone(),
        home: home.to_path_buf(),
        adapters: adapters.to_vec(),
        adapter_indices: adapter_indices.clone(),
        provider_claims: provider_claims.clone(),
        turn_cancellations: turn_cancellations.clone(),
        cancel_receiver,
        thread_id,
        text: String::new(),
        display_text: None,
        permission_mode,
        skip_handoff: true,
        handoff_declined: true,
        expected_provider: Some(key),
        retry: false,
        automatic: true,
        drain_queued: false,
        drain_id: None,
        engine_event_sender: engine_event_sender.clone(),
        turn_event_sender: turn_event_sender.clone(),
        active_threads: active_threads.clone(),
        wake: true,
        wake_sender: wake_sender.clone(),
    }));
}

/// The adapter that serves a stored provider name. A name with no adapter is
/// refused by name, so a configured agent that is not installed reads as that
/// agent instead of becoming a fallback to a built-in harness.
fn adapter_index_for(
    indices: &HashMap<crate::types::ProviderKey, usize>,
    key: &crate::types::ProviderKey,
) -> Result<usize> {
    indices
        .get(key)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("no adapter for {key}"))
}

/// Best-effort bootstrap for one harness. A busy adapter is skipped because
/// its turn warms the runtime anyway, and a warm failure is left for the next
/// turn's normal start path to report.
async fn warm_adapter(
    store: &SharedStore,
    home: &std::path::Path,
    adapters: &[SharedAdapter],
    adapter_indices: &HashMap<crate::types::ProviderKey, usize>,
    key: &crate::types::ProviderKey,
    cwd: &str,
    thread_id: &str,
) {
    let Some(index) = adapter_indices.get(key).copied() else {
        return;
    };
    let Ok(mut adapter) = adapters[index].try_lock() else {
        return;
    };
    let auth_env = match key.builtin() {
        Some(provider) => {
            let pinned = store.lock().ok().and_then(|store| {
                store
                    .thread_effective_profile(thread_id, provider)
                    .ok()
                    .flatten()
            });
            let config = crate::config::resolve_provider_config_pinned(
                provider,
                home,
                std::path::Path::new(cwd),
                None,
                None,
                None,
                pinned.as_deref(),
            );
            provider_auth_env(&config)
        }
        None => Vec::new(),
    };
    let _ = adapter
        .warm(crate::adapters::WarmInput {
            cwd: cwd.to_string(),
            auth_env,
        })
        .await;
}

/// Everything one spawned turn owns: the shared handles, the thread and its
/// text, and the admission flags the engine loop resolved before the spawn.
struct TurnRun {
    store: SharedStore,
    home: std::path::PathBuf,
    adapters: Vec<SharedAdapter>,
    adapter_indices: Arc<HashMap<crate::types::ProviderKey, usize>>,
    provider_claims: ProviderClaims,
    turn_cancellations: Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>>,
    cancel_receiver: tokio::sync::watch::Receiver<bool>,
    thread_id: String,
    text: String,
    display_text: Option<String>,
    permission_mode: PermissionMode,
    skip_handoff: bool,
    handoff_declined: bool,
    expected_provider: Option<crate::types::ProviderKey>,
    retry: bool,
    automatic: bool,
    drain_queued: bool,
    drain_id: Option<u64>,
    engine_event_sender: std::sync::mpsc::Sender<EngineEvent>,
    turn_event_sender: ThreadTurnEventSender,
    active_threads: Arc<Mutex<HashSet<String>>>,
    /// Set for an inferred turn the harness started on its own: no user
    /// prompt, no handoff, and no prompt suggestion.
    wake: bool,
    wake_sender: crate::adapters::WakeTurnSender,
}

async fn run_turn(run: TurnRun) {
    let TurnRun {
        store,
        home,
        adapters,
        adapter_indices,
        provider_claims,
        turn_cancellations,
        cancel_receiver,
        thread_id,
        text,
        display_text,
        permission_mode,
        skip_handoff,
        handoff_declined,
        expected_provider,
        retry,
        automatic,
        drain_queued,
        drain_id,
        engine_event_sender,
        turn_event_sender,
        active_threads,
        wake,
        wake_sender,
    } = run;
    // A rejection keeps the text for a retry. A masked follow-up must never
    // put a secret answer into the queue or the notice.
    let rejected_text = display_text.clone().unwrap_or_else(|| text.clone());
    let expected_turn = store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .next_turn_number(&thread_id)
        .unwrap_or(0);
    let mut guard = TurnRunGuard::new(
        store.clone(),
        active_threads.clone(),
        turn_cancellations.clone(),
        engine_event_sender.clone(),
        thread_id.clone(),
        expected_turn,
    );
    let result = execute_turn(ExecuteTurn {
        store: &store,
        home: &home,
        adapters: &adapters,
        adapter_indices: &adapter_indices,
        provider_claims: &provider_claims,
        cancel_receiver,
        thread_id: &thread_id,
        text: &text,
        display_text: display_text.as_deref(),
        permission_mode,
        skip_handoff,
        handoff_declined,
        expected_provider,
        allow_prompt_suggestions: !retry && !automatic,
        drain_queued,
        drain_id,
        engine_event_sender: &engine_event_sender,
        turn_event_sender: &turn_event_sender,
        wake,
        wake_sender: Some(&wake_sender),
    })
    .await;
    if let Err(error) = &result {
        if let Some(refused) = error.downcast_ref::<SubmitRefused>() {
            guard.abandon();
            if wake {
                return;
            }
            let _ = engine_event_sender.send(EngineEvent::TurnRejected {
                thread_id,
                text: rejected_text,
                reason: refused.to_string(),
                retry,
                drain_id,
            });
            return;
        }
    }
    let record = if expected_turn > 0 {
        store
            .lock()
            .unwrap()
            .get_turn_record(&thread_id, expected_turn)
            .unwrap_or(None)
    } else {
        None
    };
    let Some(record) = record.filter(record_is_owned_here) else {
        if wake {
            guard.abandon();
            return;
        }
        // The turn never produced a record, so nothing else will ever report
        // it. Name the failure and keep the text in the queue.
        let reason = result
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_else(|| "the turn did not start".to_string());
        guard.abandon();
        let _ = engine_event_sender.send(EngineEvent::TurnRejected {
            thread_id,
            text: rejected_text,
            reason,
            retry,
            drain_id,
        });
        return;
    };
    let phase = record.phase;
    let error = record
        .error
        .clone()
        .or_else(|| result.as_ref().err().map(ToString::to_string));
    guard.finish(phase, error);
}

/// Asks one provider for its live model catalog without blocking the engine
/// command loop. A busy adapter is reported as busy, not waited on: a picker
/// should keep its static fallback rather than stall behind a turn.
async fn load_provider_models(
    store: &SharedStore,
    home: &std::path::Path,
    adapters: &[SharedAdapter],
    thread_id: &str,
    provider: ProviderId,
    profile: Option<&str>,
) -> Result<crate::models::ModelCatalog> {
    let cwd = {
        let store = store.lock().unwrap();
        store
            .get_thread(thread_id)?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {thread_id}"))?
            .cwd
    };
    let pinned = match profile {
        Some(profile) => Some(profile.to_string()),
        None => store
            .lock()
            .unwrap()
            .thread_effective_profile(thread_id, provider)?,
    };
    let provider_config = crate::config::resolve_provider_config_pinned(
        provider,
        home,
        std::path::Path::new(&cwd),
        None,
        None,
        None,
        pinned.as_deref(),
    );
    let profile = provider_config.profile.clone();
    let profile = profile.as_deref();
    let cache_tag = provider_config.model_cache_tag();
    let cached = crate::models::read_cached_catalog_tagged(home, provider, profile, cache_tag);
    if provider == ProviderId::Claude {
        let models = crate::harness_config::read_claude_model_catalog(
            &crate::paths::claude_global_settings_dir(),
        );
        if !models.is_empty() {
            return Ok(finish_catalog(
                home,
                provider,
                profile,
                cache_tag,
                models
                    .into_iter()
                    .map(crate::models::ModelListing::id_only)
                    .collect(),
                cached,
            ));
        }
    }
    let input = ModelListInput {
        cwd,
        auth_env: provider_auth_env(&provider_config),
    };
    for adapter in adapters {
        if let Ok(mut adapter) = adapter.try_lock() {
            if adapter.id() == crate::types::ProviderKey::from(provider) {
                let models = tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    adapter.list_models(input),
                )
                .await;
                return match models {
                    Ok(Ok(models)) => Ok(finish_catalog(
                        home, provider, profile, cache_tag, models, cached,
                    )),
                    Ok(Err(error)) => Ok(cached_catalog(
                        home,
                        provider,
                        profile,
                        cache_tag,
                        cached,
                        error.to_string(),
                    )),
                    Err(_) => Ok(cached_catalog(
                        home,
                        provider,
                        profile,
                        cache_tag,
                        cached,
                        format!("{provider} model catalog timed out"),
                    )),
                };
            }
        }
    }
    Ok(cached_catalog(
        home,
        provider,
        profile,
        cache_tag,
        cached,
        format!("{provider} is busy"),
    ))
}

/// Reads a rate-limit snapshot while the harness is idle. A busy adapter is
/// reported instead of waited on, so a running turn never stalls the report.
async fn load_provider_rate_limits(
    config: &crate::config::EffectiveProviderConfig,
    adapters: &[SharedAdapter],
    adapter_indices: &HashMap<crate::types::ProviderKey, usize>,
) -> Result<Option<RateLimitInfo>> {
    let provider = config.provider;
    let auth_env = provider_auth_env(config);
    let index = adapter_indices
        .get(&crate::types::ProviderKey::from(provider))
        .copied()
        .ok_or_else(|| anyhow::anyhow!("{provider} is not available"))?;
    let mut adapter = adapters[index]
        .try_lock()
        .map_err(|_| anyhow::anyhow!("{provider} is busy; try again when the harness is idle"))?;
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        adapter.read_rate_limits(&auth_env),
    )
    .await
    .map_err(|_| anyhow::anyhow!("{provider} rate-limit read timed out"))?
}

/// Spends one banked reset credit while the harness is idle and, when the
/// provider spent one, refreshes the same binding's limits so the caller can
/// show the remaining count without resolving a second profile.
async fn load_provider_redeem_reset_credit(
    config: &crate::config::EffectiveProviderConfig,
    adapters: &[SharedAdapter],
    adapter_indices: &HashMap<crate::types::ProviderKey, usize>,
    idempotency_key: &str,
    credit_id: Option<&str>,
) -> Result<ResetCreditRedemption> {
    let provider = config.provider;
    if provider != ProviderId::Codex {
        anyhow::bail!("reset credit redemption is available for Codex only");
    }
    if idempotency_key.trim().is_empty() {
        anyhow::bail!("reset credit redemption needs an idempotency key");
    }
    if credit_id.is_some_and(|value| value.trim().is_empty()) {
        anyhow::bail!("reset credit id must not be empty");
    }
    let auth_env = provider_auth_env(config);
    let index = adapter_indices
        .get(&crate::types::ProviderKey::from(provider))
        .copied()
        .ok_or_else(|| anyhow::anyhow!("{provider} is not available"))?;
    let mut adapter = adapters[index]
        .try_lock()
        .map_err(|_| anyhow::anyhow!("{provider} is busy; try again when the harness is idle"))?;
    let outcome = tokio::time::timeout(
        Duration::from_secs(15),
        adapter.consume_rate_limit_reset_credit(&auth_env, idempotency_key, credit_id),
    )
    .await
    .map_err(|_| anyhow::anyhow!("{provider} reset credit redemption timed out"))?
    .map_err(|error| anyhow::anyhow!("{provider} reset credit redemption failed: {error}"))?;
    let mut info = None;
    let mut refresh_error = None;
    if matches!(
        outcome,
        crate::types::RateLimitResetCreditOutcome::Reset
            | crate::types::RateLimitResetCreditOutcome::AlreadyRedeemed
    ) {
        match tokio::time::timeout(Duration::from_secs(20), adapter.read_rate_limits(&auth_env))
            .await
        {
            Ok(Ok(snapshot)) => info = snapshot.map(Box::new),
            Ok(Err(error)) => refresh_error = Some(error.to_string()),
            Err(_) => refresh_error = Some(format!("{provider} rate-limit read timed out")),
        }
    }
    Ok(ResetCreditRedemption {
        outcome,
        info,
        refresh_error,
    })
}

/// Reads the member usage summary while the harness is idle. It shares the
/// rate-limit resolver so a named profile and its auth environment apply.
async fn load_provider_account_usage(
    home: &std::path::Path,
    adapters: &[SharedAdapter],
    adapter_indices: &HashMap<crate::types::ProviderKey, usize>,
    cwd: &str,
    provider: ProviderId,
    profile: Option<&str>,
) -> Result<Option<crate::types::AccountUsageInfo>> {
    let config = crate::config::resolve_provider_config_pinned(
        provider,
        home,
        std::path::Path::new(cwd),
        None,
        None,
        None,
        profile,
    );
    let auth_env = provider_auth_env(&config);
    let index = adapter_indices
        .get(&crate::types::ProviderKey::from(provider))
        .copied()
        .ok_or_else(|| anyhow::anyhow!("{provider} is not available"))?;
    let mut adapter = adapters[index]
        .try_lock()
        .map_err(|_| anyhow::anyhow!("{provider} is busy; try again when the harness is idle"))?;
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        adapter.read_account_usage(&auth_env),
    )
    .await
    .map_err(|_| anyhow::anyhow!("{provider} account-usage read timed out"))?
}

/// A shorter live list does not replace a fuller cached one, so a degraded
/// probe cannot shrink what the picker knows.
fn finish_catalog(
    home: &std::path::Path,
    provider: ProviderId,
    profile: Option<&str>,
    cache_tag: Option<&str>,
    live: Vec<crate::models::ModelListing>,
    cached: Vec<String>,
) -> crate::models::ModelCatalog {
    let mut efforts = std::collections::BTreeMap::new();
    let mut live_ids: Vec<String> = Vec::new();
    for listing in live {
        let id = listing.id.trim().to_string();
        if id.is_empty() || id.chars().any(char::is_control) {
            continue;
        }
        if !live_ids.iter().any(|known| known == &id) {
            live_ids.push(id.clone());
        }
        if !listing.efforts.is_empty() {
            efforts.insert(id, listing.efforts);
        }
    }
    if !live_ids.is_empty() && live_ids.len() >= cached.len() {
        let _ = crate::models::write_cached_catalog_tagged(
            home, provider, profile, cache_tag, &live_ids,
        );
    }
    let cached_only = cached
        .iter()
        .filter(|model| !live_ids.iter().any(|live_model| live_model == model.trim()))
        .count();
    let cached_age =
        crate::models::read_cached_catalog_age_tagged(home, provider, profile, cache_tag);
    let models = crate::models::merge_catalogs(provider, live_ids.clone(), &cached);
    crate::models::ModelCatalog {
        models,
        efforts,
        live: live_ids.len(),
        cached: cached_only,
        cached_age,
        error: None,
    }
}

fn cached_catalog(
    home: &std::path::Path,
    provider: ProviderId,
    profile: Option<&str>,
    cache_tag: Option<&str>,
    cached: Vec<String>,
    error: String,
) -> crate::models::ModelCatalog {
    let cached_age =
        crate::models::read_cached_catalog_age_tagged(home, provider, profile, cache_tag);
    let models = crate::models::merge_catalogs(provider, Vec::new(), &cached);
    crate::models::ModelCatalog {
        models,
        efforts: std::collections::BTreeMap::new(),
        live: 0,
        cached: cached.len(),
        cached_age,
        error: Some(error),
    }
}

/// The markdown prompt of a pinned role. A pinned thread fails closed when
/// the role cannot be loaded, so a broken config cannot silently drop it.
fn role_prompt(home: &std::path::Path, role: &str) -> Result<String> {
    let id = crate::roles::RoleId::parse(role)
        .ok_or_else(|| anyhow::anyhow!("unknown pinned role {role}"))?;
    let registry = crate::roles::load(home)
        .map_err(|error| anyhow::anyhow!("cannot load pinned role {role}: {error:#}"))?;
    Ok(registry.get(id).prompt.clone())
}

/// A managed auto-memory setting is enforced for Claude turns Baton starts.
/// The TUI shows the same precedence, so the row and the child environment do
/// not disagree. Sessions started outside Baton are outside this control.
fn auto_memory_policy_env(
    policy: Option<&crate::policy::LoadedPolicy>,
    cwd: &std::path::Path,
    env: &crate::memory_files::MemoryEnvironment,
) -> Option<(&'static str, &'static str)> {
    let policy = policy?;
    policy.setting_bool(crate::policy::SETTING_AUTO_MEMORY)?;
    let mut state = crate::memory_files::auto_memory_state(cwd, env);
    if !crate::memory_files::apply_policy_to_auto_memory(&mut state, Some(policy)) {
        return None;
    }
    Some((
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        if state.enabled { "0" } else { "1" },
    ))
}

/// Claude's built-in reset commands switch the native session id mid-stream.
/// A later turn can then wait forever for frames from the session it replaced.
fn claude_builtin_reset(prompt: &str) -> Option<&'static str> {
    let prompt = prompt.trim_start();
    let rest = prompt.strip_prefix('/')?;
    for command in ["clear", "reset", "new"] {
        if rest == command {
            return Some(command);
        }
        if let Some(tail) = rest.strip_prefix(command) {
            if tail.chars().next().is_some_and(char::is_whitespace) {
                return Some(command);
            }
        }
    }
    None
}

/// Record a named profile (or the provider entry, keyed as "") as signed out
/// when the harness rejected its stored credential. The marker feeds the
/// preflight that moves new work off the profile; the match is narrow so a
/// timeout or an unrelated failure never marks a healthy profile.
fn record_turn_profile_sign_out(
    store: &SharedStore,
    provider: crate::types::ProviderId,
    turn_profile: Option<&str>,
    codex_profile_digest: Option<&str>,
    error: &str,
) {
    if !crate::profile_cooldown::is_sign_out_error(error) {
        return;
    }
    if let Ok(store) = store.lock() {
        let _ = store.mark_profile_signed_out_for(
            provider,
            crate::profile_cooldown::key(turn_profile.unwrap_or("default")),
            codex_profile_digest,
        );
    }
}

/// A successful turn proves the stored credential works, so a stale sign-out
/// marker for the same profile is cleared.
fn clear_turn_profile_sign_out(
    store: &SharedStore,
    provider: crate::types::ProviderId,
    turn_profile: Option<&str>,
    codex_profile_digest: Option<&str>,
) {
    if let Ok(store) = store.lock() {
        let _ = store.clear_profile_signed_out_for(
            provider,
            crate::profile_cooldown::key(turn_profile.unwrap_or("default")),
            codex_profile_digest,
        );
    }
}

/// Everything `execute_turn` needs to run one turn.
struct ExecuteTurn<'a> {
    store: &'a SharedStore,
    home: &'a std::path::Path,
    adapters: &'a [SharedAdapter],
    adapter_indices: &'a HashMap<crate::types::ProviderKey, usize>,
    provider_claims: &'a ProviderClaims,
    cancel_receiver: tokio::sync::watch::Receiver<bool>,
    thread_id: &'a str,
    text: &'a str,
    display_text: Option<&'a str>,
    permission_mode: PermissionMode,
    skip_handoff: bool,
    handoff_declined: bool,
    expected_provider: Option<crate::types::ProviderKey>,
    allow_prompt_suggestions: bool,
    drain_queued: bool,
    drain_id: Option<u64>,
    engine_event_sender: &'a std::sync::mpsc::Sender<EngineEvent>,
    turn_event_sender: &'a ThreadTurnEventSender,
    wake: bool,
    wake_sender: Option<&'a crate::adapters::WakeTurnSender>,
}

fn effective_reasoning_effort(
    provider: ProviderId,
    model: &str,
    effort: Option<String>,
    model_source: &crate::config::ModelSource,
    codex_listing: Option<&crate::models::ModelListing>,
) -> Option<String> {
    let effort = effort.filter(|value| !crate::types::is_effort_clear(value));
    if provider == ProviderId::Codex {
        if let (Some(effort), Some(listing)) = (effort.as_deref(), codex_listing) {
            if !listing.efforts.is_empty() {
                return crate::models::codex_effort_to_run(
                    effort,
                    &listing.efforts,
                    listing.default_effort.as_deref(),
                );
            }
        }
        return effort;
    }
    if provider != ProviderId::Antigravity {
        return effort;
    }
    crate::models::antigravity_inherited_effort(
        model,
        effort.as_deref(),
        model_source.harness_model(),
    )
    .or(effort)
}

/// The model catalog row for a Codex model from the profile's
/// `model_catalog_json`, when the profile names one that lists the model.
fn codex_model_listing(
    provider: ProviderId,
    codex_profile: Option<&str>,
    model: &str,
) -> Option<crate::models::ModelListing> {
    if provider != ProviderId::Codex {
        return None;
    }
    codex_model_listing_in(&crate::paths::codex_global_home(), codex_profile, model)
}

fn codex_model_listing_in(
    codex_home: &std::path::Path,
    codex_profile: Option<&str>,
    model: &str,
) -> Option<crate::models::ModelListing> {
    let path = crate::config::codex_model_catalog_path(codex_home, codex_profile)?;
    crate::models::read_codex_model_catalog(&path)
        .into_iter()
        .find(|listing| listing.id == model)
}

async fn execute_turn(input: ExecuteTurn<'_>) -> Result<()> {
    let ExecuteTurn {
        store,
        home,
        adapters,
        adapter_indices,
        provider_claims,
        mut cancel_receiver,
        thread_id,
        text,
        display_text,
        permission_mode,
        mut skip_handoff,
        handoff_declined,
        expected_provider,
        allow_prompt_suggestions,
        drain_queued,
        drain_id,
        engine_event_sender,
        turn_event_sender,
        wake,
        wake_sender,
    } = input;
    if wake {
        skip_handoff = true;
    }
    // A machine that sleeps mid-turn kills the work; hold the platform
    // inhibitor for the whole attempt, including setup and cleanup.
    let _keep_awake = crate::keep_awake::KeepAwake::acquire();
    let (key, cwd, thread_title, thread_model, mut reasoning_effort, project_root, thread_role) = {
        let store = store.lock().unwrap();
        let thread = store
            .get_thread(thread_id)?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {thread_id}"))?;
        if expected_provider
            .as_ref()
            .is_some_and(|expected| &thread.provider_key != expected)
        {
            anyhow::bail!("the thread harness changed before the turn started");
        }
        (
            thread.provider_key,
            thread.cwd,
            thread.title,
            thread.current_model,
            thread.reasoning_effort,
            thread.project_root,
            thread.role,
        )
    };
    let managed_policy = crate::policy::load_async().await?;
    if let Some(reason) = managed_policy
        .as_ref()
        .and_then(|policy| policy.provider_denial(&key))
    {
        anyhow::bail!("{reason}");
    }
    // A built-in harness has config, profiles, and skill dispatch. A configured
    // agent supplies its own command, environment, and model, so those steps
    // are skipped rather than guessed.
    let builtin = key.builtin();
    let mut project_root = project_root;
    if crate::worktree::project_root_needs_refresh(
        std::path::Path::new(&cwd),
        project_root.as_deref(),
    ) {
        if let Some(refreshed) = crate::worktree::project_identity_root(std::path::Path::new(&cwd))
        {
            let refreshed = refreshed.to_string_lossy().to_string();
            store
                .lock()
                .unwrap()
                .set_thread_project_root(thread_id, &refreshed)?;
            project_root = Some(refreshed);
        }
    }
    let adapter_index = adapter_index_for(adapter_indices, &key)?;

    let config = resolve_config(home, std::path::Path::new(&cwd));
    let (turn_profile, codex_profile, codex_profile_digest, model, mut auth_env, agent_api_key) =
        match builtin {
            Some(provider) => {
                let (stored_pin, requested_pin) = {
                    let store = store.lock().unwrap();
                    (
                        store.get_thread_profile(thread_id, provider)?,
                        store.thread_effective_profile(thread_id, provider)?,
                    )
                };
                let provider_config = crate::config::resolve_provider_config_pinned(
                    provider,
                    home,
                    std::path::Path::new(&cwd),
                    None,
                    None,
                    None,
                    requested_pin.as_deref(),
                );
                if provider == ProviderId::Codex {
                    // Orchestration children carry the parent's launch digest;
                    // check it against the same snapshot that supplies the
                    // model, profile flags, and markers for this turn.
                    crate::config::check_codex_profile_digest_guard(
                        provider_config.model_cache_tag(),
                    )?;
                    // The guard belongs to this process only; a provider child
                    // (and any nested Baton turn it starts) must not inherit it.
                    std::env::remove_var(crate::config::BATON_COORDINATOR_CODEX_PROFILE_DIGEST_ENV);
                }
                let effective_pin = provider_config.profile.as_deref().unwrap_or("");
                if stored_pin.as_deref() != Some(effective_pin) {
                    store
                        .lock()
                        .unwrap()
                        .set_thread_profile(thread_id, provider, effective_pin)?;
                }
                let model = thread_model
                    .clone()
                    .unwrap_or_else(|| provider_config.model.clone());
                let model = if provider == ProviderId::Antigravity {
                    crate::models::antigravity_model_id(&model).unwrap_or(model)
                } else {
                    model
                };
                let codex_listing =
                    codex_model_listing(provider, provider_config.codex_profile.as_deref(), &model);
                reasoning_effort = effective_reasoning_effort(
                    provider,
                    &model,
                    reasoning_effort,
                    &provider_config.model_source,
                    codex_listing.as_ref(),
                );
                let api_key = provider_config.api_key.clone();
                (
                    provider_config.profile.clone(),
                    provider_config.codex_profile.clone(),
                    provider_config.codex_profile_digest.clone(),
                    model,
                    provider_auth_env(&provider_config),
                    api_key,
                )
            }
            None => {
                // A configured agent already carries its environment and model.
                let model = thread_model
                    .clone()
                    .or_else(|| {
                        crate::config::configured_agents(home)
                            .ok()
                            .and_then(|agents| {
                                agents.get(&key).and_then(|agent| agent.model.clone())
                            })
                    })
                    .unwrap_or_else(|| "default".to_string());
                (None, None, None, model, Vec::new(), None)
            }
        };
    if key.builtin() == Some(ProviderId::Claude) {
        if let Some((name, value)) = auto_memory_policy_env(
            managed_policy.as_ref(),
            std::path::Path::new(&cwd),
            &crate::memory_files::MemoryEnvironment::from_env(),
        ) {
            auth_env.retain(|(existing, _)| existing != name);
            auth_env.push((name.to_string(), value.to_string()));
        }
    }
    let memories = store
        .lock()
        .unwrap()
        .list_memories(&crate::memory::project_key_with_root(
            &cwd,
            project_root.as_deref(),
        ))?;
    // The provider reads `text`; the store, echo, queue, and title read the
    // display form, so a masked follow-up never persists a secret answer.
    let stored_text = display_text.unwrap_or(text);
    // The provider reads the expanded quote; the store, echo, queue, and title
    // keep the raw citation link so earlier quotes survive a round trip.
    let memory_expanded = crate::memory::expand_memories(&memories, text);
    let expanded_prompt =
        crate::assistant_citations::expand_assistant_citations_for_provider(&memory_expanded);
    if builtin == Some(ProviderId::Claude) {
        if let Some(command) = claude_builtin_reset(&expanded_prompt) {
            anyhow::bail!(
                "Claude /{command} resets the native session and cannot be sent as a prompt; start a new thread instead"
            );
        }
    }
    let (prompt_text, dispatch_prompt) = if wake {
        (String::new(), None)
    } else {
        match thread_role.as_deref() {
            Some(role) => (
                format!("{}\n\n{expanded_prompt}", role_prompt(home, role)?),
                Some(expanded_prompt),
            ),
            None => (expanded_prompt, None),
        }
    };

    let mut secret_values = crate::config::redaction_keys(home, &config);
    if let Some(key) = agent_api_key.as_deref() {
        secret_values.push(key.to_string());
    }
    let secrets = crate::redact::collect(secret_values.iter().map(String::as_str));

    let (windowed, turn, session) = {
        let store = store.lock().unwrap();
        let current = store
            .get_thread(thread_id)?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {thread_id}"))?;
        if expected_provider
            .as_ref()
            .is_some_and(|expected| &current.provider_key != expected)
        {
            anyhow::bail!("the thread harness changed before the turn started");
        }
        if wake {
            // A wake turn has no user prompt: it reuses the harness and model
            // the thread last ran under and stores a turn row with no message.
            let latest = store.list_turn_records(thread_id)?.pop();
            let turn = store.next_turn_number(thread_id)?;
            let model = latest
                .as_ref()
                .and_then(|record| record.model.clone())
                .or_else(|| current.current_model.clone());
            let profile = latest
                .as_ref()
                .and_then(|record| record.profile.clone())
                .or_else(|| turn_profile.clone());
            store.start_turn_record_with_profile(
                thread_id,
                turn,
                current.provider_key.clone(),
                model.as_deref(),
                profile.as_deref(),
            )?;
            (None, turn, None)
        } else {
            let mut session = store.get_provider_session(thread_id, &key)?;
            if session.as_ref().is_some_and(|row| {
                !crate::provider_runtime::session_binding_matches_parts(
                    row,
                    turn_profile.as_deref(),
                    codex_profile.as_deref(),
                    codex_profile_digest.as_deref(),
                )
            }) {
                // Treat the stale row as absent for this turn but keep it in the
                // store as the binding marker. A failed spawn would otherwise
                // erase the only evidence that the next retry needs the handoff.
                session = None;
                // A binding change starts a new native thread. Implicit retry and
                // auto-continuation paths ask for no handoff, but a fresh thread
                // needs the prior context; an explicit user opt-out is honored.
                skip_handoff = handoff_declined;
            }
            let covered_turn = session.as_ref().map(|row| row.covered_turn).unwrap_or(0);
            let windowed = if skip_handoff {
                None
            } else {
                crate::handoff::windowed_messages(&store, thread_id, covered_turn, &secrets, None)?
            };
            let audit = crate::audit::event(
                crate::audit::HOST_ENGINE_ACTOR,
                &crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
                Some(thread_id),
                Some(thread_id),
                crate::audit::AuditAction::TurnSubmit,
                &serde_json::json!({
                    "thread_id": thread_id,
                    "provider": key.as_str(),
                    "model": model,
                    "profile": turn_profile,
                    "drain_queued": drain_queued,
                }),
            )?;
            let turn = store
                .submit_turn_with_audit(
                    thread_id,
                    &key,
                    crate::store::TurnSelection {
                        model: Some(&model),
                        profile: turn_profile.as_deref(),
                    },
                    stored_text,
                    drain_queued,
                    &audit,
                )?
                .0;
            (windowed, turn, session)
        }
    };

    let mut turn_ledger = TurnLedger::submitted(store, thread_id, turn);

    if !wake {
        let _ = engine_event_sender.send(EngineEvent::UserEcho {
            thread_id: thread_id.to_string(),
            turn,
            text: stored_text.to_string(),
            provider: key.clone(),
            model: Some(model.clone()),
            drain_id,
        });
    }
    let _ = Instant::now();

    if !wake && thread_title == "New thread" {
        let title = derive_title(stored_text);
        store
            .lock()
            .unwrap()
            .rename_thread_if_placeholder(thread_id, &title)?;
    }

    let mut prompt = prompt_text.clone();
    // A native session has already read the turns up to its marker, and the
    // store window holds only the newest unseen rows plus the latest
    // instruction, so a long thread never materializes every old tool row.
    if !skip_handoff {
        if let Some(windowed) = windowed {
            let git_status = git_status_summary(std::path::Path::new(&cwd), 50);
            let intro = if session.is_some() {
                crate::handoff::RESUME_INTRO
            } else {
                crate::handoff::NEW_HARNESS_INTRO
            };
            let handoff = crate::handoff::build_handoff_with_intro_and_omitted(
                &cwd,
                &thread_title,
                &windowed.messages,
                git_status.as_deref(),
                None,
                intro,
                windowed.omitted,
            );
            prompt = crate::handoff::wrap_prompt_with_handoff(&handoff, &prompt_text);
        }
    }
    if !wake {
        if let Some(provider) = builtin {
            let current = dispatch_prompt.as_deref().unwrap_or(&prompt_text);
            match skill_dispatch() {
                SkillDispatch::Disabled => {}
                SkillDispatch::CurrentMessage => {
                    prompt = crate::skill_dispatch::prompt_for_provider_from_in(
                        provider,
                        &prompt,
                        Some(crate::skill_dispatch::current_message(current)),
                        std::path::Path::new(&cwd),
                    );
                }
                SkillDispatch::From(offset) => {
                    let mentions_from = expanded_skill_dispatch_offset(&memories, text, offset)
                        .and_then(|expanded_offset| {
                            prompt.rfind(current).map(|base| base + expanded_offset)
                        })
                        .unwrap_or(prompt.len());
                    prompt = crate::skill_dispatch::prompt_for_provider_at(
                        provider,
                        &prompt,
                        mentions_from,
                        std::path::Path::new(&cwd),
                    );
                }
            }
        }
    }
    if !wake && builtin == Some(ProviderId::Claude) {
        if let Some(command) = claude_builtin_reset(&prompt) {
            anyhow::bail!(
                "Claude /{command} resets the native session and cannot be sent as a prompt; start a new thread instead"
            );
        }
    }

    // A delegated worker, a retry, a scheduled run, or an automatic resume
    // has no one typing, so it never pays for a predicted next prompt.
    let prompt_suggestions = !wake
        && allow_prompt_suggestions
        && crate::config::prompt_suggestions(home)
        && store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .orchestration_task_for_thread(thread_id)
            .map(|task| task.is_none())
            .unwrap_or(false);
    let cwd_for_checkpoint = cwd.clone();
    let input = TurnStartInput {
        thread_id: thread_id.to_string(),
        turn,
        cwd,
        model: model.clone(),
        effort: reasoning_effort,
        prompt,
        permission_mode,
        auth_env,
        prompt_suggestions,
    };

    let adapter = &adapters[adapter_index];
    let mut adapter_guard = match adapter.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            turn_ledger.set_phase(TurnPhase::Queued);
            let _ = engine_event_sender.send(EngineEvent::TurnQueued {
                thread_id: thread_id.to_string(),
                provider: key.clone(),
            });
            let guard = tokio::select! {
                guard = adapter.lock() => guard,
                _ = cancel_receiver.changed() => {
                    let message = "interrupted while queued".to_string();
                    turn_ledger.settle(TurnPhase::Interrupted, Some(&message));
                    return Err(anyhow::anyhow!(message));
                }
            };
            guard
        }
    };
    let _provider_owner =
        ProviderOwnerGuard::claim(provider_claims.clone(), key.clone(), thread_id, turn);
    if *cancel_receiver.borrow() {
        let message = "interrupted while queued".to_string();
        turn_ledger.settle(TurnPhase::Interrupted, Some(&message));
        return Err(anyhow::anyhow!(message));
    }
    turn_ledger.set_phase(TurnPhase::Running);
    let _ = engine_event_sender.send(EngineEvent::TurnStarted {
        thread_id: thread_id.to_string(),
    });
    retry_pending_worktree_setup(
        store,
        home,
        std::path::Path::new(&cwd_for_checkpoint),
        thread_id,
        &mut cancel_receiver,
        turn_event_sender,
    )
    .await?;
    if !wake {
        if let Err(error) = run_turn_hooks(
            store,
            std::path::Path::new(&cwd_for_checkpoint),
            project_root.as_deref(),
            thread_id,
            TurnHookPhase::Before,
            &mut cancel_receiver,
            turn_event_sender,
        )
        .await
        {
            let message = error.to_string();
            turn_ledger.settle(TurnPhase::Failed, Some(&message));
            return Err(error);
        }
    }

    // Snapshot the worktree before the turn so its own edits can be diffed.
    // A clean tree is exactly HEAD, so its commit id is the start snapshot and
    // the tree build is skipped.
    let start_path = std::path::PathBuf::from(&cwd_for_checkpoint);
    let start_snapshot = if start_path.exists() && crate::worktree::has_git_marker(&start_path) {
        crate::checkpoints::worktree_snapshot(&start_path)
            .ok()
            .or_else(|| crate::checkpoints::full_scan_snapshot(&start_path).ok())
    } else {
        None
    };
    let start_clean = start_snapshot
        .as_ref()
        .map(|snapshot| snapshot.state.clean)
        .unwrap_or(false);
    let start_head = start_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.state.head.clone());
    let start_reference = match start_snapshot.as_ref() {
        Some(snapshot) if snapshot.state.clean && snapshot.state.head.is_some() => {
            snapshot.state.head.clone()
        }
        // A path that is not a git worktree has no diff to checkpoint; creating
        // one would spend a git init and commit on a turn that cannot use it.
        Some(snapshot) if start_path.exists() => {
            capture_checkpoint_tree_from_snapshot(&start_path, snapshot).ok()
        }
        _ => None,
    };

    let (event_sender, event_receiver) = std::sync::mpsc::channel::<TurnEvent>();
    let tui_sender = turn_event_sender.clone();
    let event_thread_id = thread_id.to_string();
    let outcome_slot: Arc<Mutex<Option<TurnOutcome>>> = Arc::new(Mutex::new(None));
    let last_flushed_reply_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let failure_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let reasoning_error_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let interrupted_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let tools_slot: Arc<Mutex<Vec<ToolRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let subagents_slot: Arc<Mutex<Vec<SubagentRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let harness_diff_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let harness_fallback_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let reasoning_late_slot: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let profile_for_forwarder = turn_profile.clone();
    let codex_profile_for_forwarder = codex_profile.clone();
    let codex_profile_digest_for_forwarder = codex_profile_digest.clone();
    let key_for_forwarder = key.clone();
    let outcome_for_thread = outcome_slot.clone();
    let last_flushed_reply_for_thread = last_flushed_reply_slot.clone();
    let failure_for_thread = failure_slot.clone();
    let reasoning_error_for_thread = reasoning_error_slot.clone();
    let interrupted_for_thread = interrupted_slot.clone();
    let tools_for_thread = tools_slot.clone();
    let reasoning_late_for_thread = reasoning_late_slot.clone();
    let subagents_for_thread = subagents_slot.clone();
    let harness_diff_for_thread = harness_diff_slot.clone();
    let harness_fallback_for_thread = harness_fallback_slot.clone();
    let store_for_forwarder = store.clone();
    let model_for_forwarder = model.clone();
    let secrets_for_forwarder = secrets.clone();
    let late_event_queue = std::sync::Arc::new(std::sync::Mutex::new(LateEventQueue {
        drained: false,
        pending: Vec::new(),
        sender: turn_event_sender.clone(),
    }));
    let late_event_queue_for_forwarder = late_event_queue.clone();
    let forwarder = std::thread::spawn(move || {
        let mut pre_tool_text = String::new();
        // Bytes appended to `pre_tool_text` by deltas since the last complete
        // snapshot: a snapshot replaces exactly this suffix of its own message.
        let mut pre_tool_streamed_len = 0usize;
        let mut reasoning_text = String::new();
        let mut saw_tool = false;
        let reasoning = ReasoningSink {
            store: &store_for_forwarder,
            late: &reasoning_late_for_thread,
            turn,
            key: key_for_forwarder.as_str(),
            model: &model_for_forwarder,
            secrets: &secrets_for_forwarder,
        };
        for mut event in event_receiver {
            // Redaction can rewrite a secret inside a goal name, but the store
            // matches checks against the objective it already holds, so keep
            // the original label for that comparison only.
            let goal_check_objective = match &event {
                TurnEvent::GoalCheck { objective, .. } => Some(objective.clone()),
                _ => None,
            };
            redact_turn_event(&mut event, &secrets_for_forwarder);
            if let TurnEvent::RateLimits {
                profile,
                codex_profile_digest,
                ..
            } = &mut event
            {
                // Snapshot the profile and digest the turn resolved, so a
                // profile edit in flight cannot relabel the limits it reported.
                // A base turn snapshots `ProviderEntry`, which keeps `None`
                // distinct from an adapter's `Unspecified`.
                *profile = crate::adapters::TurnProfileSnapshot::from_profile(
                    profile_for_forwarder.clone(),
                );
                *codex_profile_digest = codex_profile_digest_for_forwarder.clone();
            }
            match &event {
                TurnEvent::ProviderTurnId { id } => {
                    if let Ok(store) = store_for_forwarder.lock() {
                        let _ = store.set_turn_provider_id(&event_thread_id, turn, id);
                    }
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::ProviderSession {
                    native_session_id,
                    rollout_path,
                } => {
                    if let Ok(store) = store_for_forwarder.lock() {
                        let _ = store.upsert_provider_session_with_binding(
                            &event_thread_id,
                            key_for_forwarder.clone(),
                            native_session_id,
                            Some(model_for_forwarder.clone()),
                            rollout_path.clone(),
                            profile_for_forwarder.as_deref(),
                            codex_profile_for_forwarder.as_deref(),
                            codex_profile_digest_for_forwarder.as_deref(),
                        );
                    }
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::ThreadGoal { goal, status } => {
                    let folded = goal.as_deref().map(crate::store::single_line_goal);
                    if let Ok(store) = store_for_forwarder.lock() {
                        let _ = store.set_thread_goal_status(
                            &event_thread_id,
                            folded.as_deref(),
                            *status,
                        );
                    }
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::GoalCheck { objective, reason } => {
                    let label = goal_check_objective
                        .as_deref()
                        .unwrap_or(objective.as_str());
                    if let Ok(store) = store_for_forwarder.lock() {
                        let _ = store.record_thread_goal_check(&event_thread_id, label, reason);
                    }
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::TurnCompleted {
                    final_text,
                    usage,
                    native_session_id,
                    rollout_path,
                } => {
                    if let Err(error) =
                        reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text)
                    {
                        record_reasoning_error(&reasoning_error_for_thread, error);
                    }
                    pre_tool_text.clear();
                    *outcome_for_thread.lock().unwrap() = Some(TurnOutcome {
                        final_text: final_text.clone(),
                        usage: *usage,
                        native_session_id: native_session_id.clone(),
                        rollout_path: rollout_path.clone(),
                    });
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                    break;
                }
                TurnEvent::TurnInterrupted { reason } => {
                    if let Err(error) =
                        reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text)
                    {
                        record_reasoning_error(&reasoning_error_for_thread, error);
                    }
                    pre_tool_text.clear();
                    *interrupted_for_thread.lock().unwrap() =
                        Some(reason.clone().unwrap_or_else(|| "turn interrupted".into()));
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                    break;
                }
                TurnEvent::TurnFailed { error } => {
                    if let Err(error) =
                        reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text)
                    {
                        record_reasoning_error(&reasoning_error_for_thread, error);
                    }
                    pre_tool_text.clear();
                    *failure_for_thread.lock().unwrap() = Some(error.clone());
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                    break;
                }
                TurnEvent::SubagentStarted { .. } | TurnEvent::SubagentFinished { .. } => {
                    let record = {
                        let mut records = subagents_for_thread.lock().unwrap();
                        let index = record_subagent_event(&mut records, &event);
                        records[index].clone()
                    };
                    if let Ok(store) = store_for_forwarder.lock() {
                        let _ = write_subagent_record(
                            &store,
                            &event_thread_id,
                            turn,
                            key_for_forwarder.clone(),
                            &record,
                            false,
                        );
                    }
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::ReasoningDelta { text } => {
                    reasoning_text.push_str(text);
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::TextDelta { text } => {
                    if let Err(error) =
                        reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text)
                    {
                        record_reasoning_error(&reasoning_error_for_thread, error);
                    }
                    if !text.is_empty() && saw_tool {
                        *last_flushed_reply_for_thread.lock().unwrap() = None;
                    }
                    pre_tool_text.push_str(text);
                    pre_tool_streamed_len += text.len();
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::AssistantText { text } => {
                    if let Err(error) =
                        reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text)
                    {
                        record_reasoning_error(&reasoning_error_for_thread, error);
                    }
                    if !text.is_empty() {
                        // A complete snapshot replaces the streamed prefix of
                        // its own message, so an earlier message buffered since
                        // the last tool stays intact for the next boundary.
                        let keep = pre_tool_text.len().saturating_sub(pre_tool_streamed_len);
                        pre_tool_text.truncate(keep);
                        pre_tool_text.push_str(text);
                        pre_tool_streamed_len = 0;
                        // A complete message is a new assistant reply even when
                        // its text matches the reply already flushed at a tool.
                        if saw_tool {
                            *last_flushed_reply_for_thread.lock().unwrap() = None;
                        }
                    }
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::DiffPatch { text, fallback } => {
                    let slot = if *fallback {
                        &harness_fallback_for_thread
                    } else {
                        &harness_diff_for_thread
                    };
                    append_harness_diff(&mut slot.lock().unwrap(), text);
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                TurnEvent::ToolStarted { .. } => {
                    if let Err(error) =
                        reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text)
                    {
                        record_reasoning_error(&reasoning_error_for_thread, error);
                    }
                    saw_tool = true;
                    let starts_tool = match &event {
                        TurnEvent::ToolStarted { id, .. } => {
                            tool_start_is_new(&tools_for_thread.lock().unwrap(), id.as_deref())
                        }
                        _ => true,
                    };
                    if starts_tool && !pre_tool_text.is_empty() {
                        // Per-event redaction cannot see a secret split across
                        // two deltas, so scrub the assembled buffer again
                        // before it is persisted and compared with the
                        // completion's redacted final text.
                        let clean = crate::redact::redact(&pre_tool_text, &secrets_for_forwarder)
                            .into_owned();
                        if let Ok(store) = store_for_forwarder.lock() {
                            if store
                                .add_message(
                                    &event_thread_id,
                                    turn,
                                    "assistant",
                                    Some(key_for_forwarder.as_str()),
                                    Some(&model_for_forwarder),
                                    clean.as_str(),
                                )
                                .is_ok()
                            {
                                *last_flushed_reply_for_thread.lock().unwrap() = Some(clean);
                            }
                        }
                        pre_tool_text.clear();
                        pre_tool_streamed_len = 0;
                    }
                    record_tool_event(&mut tools_for_thread.lock().unwrap(), &event);
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
                _ => {
                    record_tool_event(&mut tools_for_thread.lock().unwrap(), &event);
                    let _ = tui_sender.send((event_thread_id.clone(), event));
                }
            }
        }
        if let Err(error) = reasoning.flush(saw_tool, &event_thread_id, &mut reasoning_text) {
            record_reasoning_error(&reasoning_error_for_thread, error);
        }
        // The turn's queue is drained: open the gate and send what waited
        // behind it under the same lock late senders take, so no late event
        // can overtake the roster this turn last queued.
        let mut late = late_event_queue_for_forwarder
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let pending = std::mem::take(&mut late.pending);
        late.drained = true;
        for (event_thread, event) in pending {
            let _ = late.sender.send((event_thread, event));
        }
    });

    let session_ref = session.map(|session| crate::types::NativeSessionRef {
        native_session_id: session.native_session_id,
        rollout_path: session.rollout_path,
    });
    // A provider can compute a predicted next prompt after the turn has
    // already settled. The closure carries this turn's thread and redaction
    // keys, so a late event reaches the TUI exactly like an in-turn one, and
    // waits behind the turn's queue until the forwarder has drained it.
    let late_event_sender: crate::adapters::LateTurnEventSender = {
        let late_event_queue = late_event_queue.clone();
        let late_thread_id = thread_id.to_string();
        std::sync::Arc::new(move |mut event: TurnEvent| {
            redact_turn_event(&mut event, &secrets);
            let mut late = late_event_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if late.drained {
                let _ = late.sender.send((late_thread_id.clone(), event));
            } else {
                late.pending.push((late_thread_id.clone(), event));
            }
        })
    };
    adapter_guard.set_late_event_sender(late_event_sender);
    if let Some(wake_sender) = wake_sender {
        adapter_guard.set_wake_sender(wake_sender.clone());
    }
    let adapter_result = if wake {
        adapter_guard
            .wake_turn(
                crate::adapters::WakeTurnInput {
                    thread_id: thread_id.to_string(),
                    turn,
                    cwd: cwd_for_checkpoint.clone(),
                    cancel: cancel_receiver.clone(),
                },
                event_sender,
            )
            .await
    } else {
        adapter_guard.start_turn(input, session_ref, event_sender).await
    };
    let _ = forwarder.join();
    let harness_diff = combine_harness_diffs(
        harness_diff_slot.lock().unwrap().clone(),
        harness_fallback_slot.lock().unwrap().clone(),
    );
    let checkpoint = TurnCheckpoint {
        cwd: &cwd_for_checkpoint,
        start_clean,
        start_head: start_head.as_deref(),
        start_reference: start_reference.as_deref(),
        harness_diff: harness_diff.as_deref(),
    };
    // A provider that lost its saved conversation must not resume the same id
    // on the next turn. Clear it here, before any later branch settles the turn.
    if let Err(error) = &adapter_result {
        if let Some(missing) = error.downcast_ref::<crate::adapters::ProviderSessionMissing>() {
            let _ = store
                .lock()
                .unwrap()
                .clear_provider_session(thread_id, &missing.provider);
        }
    }

    let tool_records = tools_slot.lock().unwrap().drain(..).collect::<Vec<_>>();
    if !tool_records.is_empty() {
        let result = {
            let store = store.lock().unwrap();
            persist_tool_records(&store, thread_id, turn, key.clone(), &tool_records)
        };
        if let Err(error) = result {
            // Keep the turn nonterminal until its checkpoint lands, so a
            // concurrent delete can never remove the thread in between.
            let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
            turn_ledger.settle(TurnPhase::Failed, Some(&error.to_string()));
            return Err(error);
        }
    }

    let late_reasoning: Vec<String> = reasoning_late_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .drain(..)
        .collect();
    if !late_reasoning.is_empty() {
        let result: Result<()> = {
            let store = store.lock().unwrap();
            late_reasoning.iter().try_for_each(|text| {
                store
                    .add_message(
                        thread_id,
                        turn,
                        "reasoning",
                        Some(key.as_str()),
                        Some(&model),
                        text,
                    )
                    .map(|_| ())
            })
        };
        if let Err(error) = result {
            let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
            turn_ledger.settle(TurnPhase::Failed, Some(&error.to_string()));
            return Err(error);
        }
    }

    let subagent_records = subagents_slot.lock().unwrap().drain(..).collect::<Vec<_>>();
    if !subagent_records.is_empty() {
        let result = {
            let store = store.lock().unwrap();
            persist_subagent_records(&store, thread_id, turn, key.clone(), &subagent_records)
        };
        if let Err(error) = result {
            let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
            turn_ledger.settle(TurnPhase::Failed, Some(&error.to_string()));
            return Err(error);
        }
    }

    let reasoning_error = reasoning_error_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(error) = reasoning_error {
        let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
        turn_ledger.settle(TurnPhase::Failed, Some(&error));
        return Err(anyhow::anyhow!(error));
    }

    if let Some(reason) = interrupted_slot.lock().unwrap().take() {
        let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
        turn_ledger.settle(TurnPhase::Interrupted, Some(&reason));
        return Err(anyhow::anyhow!(reason));
    }

    if let Some(error) = failure_slot.lock().unwrap().take() {
        if let Some(provider) = builtin {
            record_turn_profile_sign_out(
                store,
                provider,
                turn_profile.as_deref(),
                codex_profile_digest.as_deref(),
                &error,
            );
        }
        let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
        turn_ledger.settle(phase_for_error(&error), Some(&error));
        return Err(anyhow::anyhow!("{error}"));
    }

    // A provider that closes its stream without a terminal event is not a
    // successful turn. Surface it as an error instead of storing an empty
    // assistant reply and telling every caller the turn worked.
    let outcome = match outcome_slot.lock().unwrap().take() {
        Some(outcome) => outcome,
        None => {
            let (phase, message) = match adapter_result {
                Ok(()) => (
                    TurnPhase::Unverified,
                    "provider ended without a result".to_string(),
                ),
                Err(error) => (TurnPhase::Failed, format!("provider turn failed: {error}")),
            };
            if let Some(provider) = builtin {
                record_turn_profile_sign_out(
                    store,
                    provider,
                    turn_profile.as_deref(),
                    codex_profile_digest.as_deref(),
                    &message,
                );
            }
            let _ = record_turn_checkpoint(store, thread_id, turn, &checkpoint);
            turn_ledger.settle(phase, Some(&message));
            return Err(anyhow::anyhow!(message));
        }
    };

    if !wake {
        if let Err(error) = run_turn_hooks(
            store,
            std::path::Path::new(&cwd_for_checkpoint),
            project_root.as_deref(),
            thread_id,
            TurnHookPhase::After,
            &mut cancel_receiver,
            turn_event_sender,
        )
        .await
        {
            let _ = engine_event_sender.send(EngineEvent::Turn(TurnEvent::Notice {
                text: format!("turn.after hook failed: {error}"),
            }));
        }
    }

    {
        {
            let store = store.lock().unwrap();
            // A tool boundary stores the text streamed before it as a pre-tool
            // reply. When the turn ends with that same text as its final answer,
            // storing it again would leave two copies of one reply.
            let already_stored = last_flushed_reply_slot
                .lock()
                .map(|last| last.as_deref() == Some(outcome.final_text.as_str()))
                .unwrap_or(false);
            if !already_stored {
                store.add_message(
                    thread_id,
                    turn,
                    "assistant",
                    Some(key.as_str()),
                    Some(&model),
                    &outcome.final_text,
                )?;
            }
            if let Some(usage) = outcome.usage {
                let (cost_usd, cost_source) =
                    crate::usage_pricing::price_turn(home, &model, &usage);
                let priced = crate::types::TurnUsage { cost_usd, ..usage };
                store.add_usage_with_source(
                    thread_id,
                    turn,
                    &key,
                    Some(&model),
                    &priced,
                    cost_source,
                )?;
            }
            if let Some(native_session_id) = outcome.native_session_id.as_ref() {
                store.upsert_provider_session_with_binding(
                    thread_id,
                    &key,
                    native_session_id,
                    Some(model.clone()),
                    outcome.rollout_path.clone(),
                    turn_profile.as_deref(),
                    codex_profile.as_deref(),
                    codex_profile_digest.as_deref(),
                )?;
                store.mark_provider_session_covered(thread_id, &key, turn)?;
            }
        }
        record_turn_checkpoint(store, thread_id, turn, &checkpoint)?;
    }
    if let Some(provider) = builtin {
        clear_turn_profile_sign_out(
            store,
            provider,
            turn_profile.as_deref(),
            codex_profile_digest.as_deref(),
        );
    }
    turn_ledger.settle(TurnPhase::Completed, None);
    // Non-TUI consumers (baton exec) read the final text from the engine
    // event channel; the TUI ignores EngineEvent::Turn.
    let _ = engine_event_sender.send(EngineEvent::Turn(TurnEvent::TurnCompleted {
        final_text: outcome.final_text,
        usage: outcome.usage,
        native_session_id: outcome.native_session_id,
        rollout_path: outcome.rollout_path,
    }));
    Ok(())
}

/// Capture the turn's own changes, including a failed or interrupted turn.
/// A checkpoint is the only way back to the files a failed turn left behind.
struct TurnCheckpoint<'a> {
    cwd: &'a str,
    start_clean: bool,
    start_head: Option<&'a str>,
    start_reference: Option<&'a str>,
    harness_diff: Option<&'a str>,
}

fn record_turn_checkpoint(
    store: &SharedStore,
    thread_id: &str,
    turn: i64,
    checkpoint: &TurnCheckpoint<'_>,
) -> Result<()> {
    let cwd_path = std::path::PathBuf::from(checkpoint.cwd);
    let start_clean = checkpoint.start_clean;
    let start_head = checkpoint.start_head;
    let start_reference = checkpoint.start_reference;
    let harness_diff = checkpoint.harness_diff;
    let mut recorded = false;
    if cwd_path.exists() && crate::worktree::has_git_marker(&cwd_path) {
        let end_snapshot = crate::checkpoints::worktree_snapshot(&cwd_path)
            .ok()
            .or_else(|| crate::checkpoints::full_scan_snapshot(&cwd_path).ok());
        let end_state = end_snapshot.as_ref().map(|snapshot| &snapshot.state);
        if !turn_unchanged(start_clean, start_head, end_state) {
            if let Some(snapshot) = end_snapshot.as_ref() {
                let reference = crate::checkpoints::checkpoint_ref(thread_id, turn);
                capture_checkpoint_from_snapshot(
                    &cwd_path,
                    &reference,
                    &format!("baton checkpoint {thread_id} turn {turn}"),
                    snapshot,
                )?;
                store
                    .lock()
                    .unwrap()
                    .add_checkpoint(thread_id, turn, &reference)?;
                // The turn's own changes, kept in the conversation as a diff.
                if let Some(start) = start_reference {
                    if let Ok(diff) =
                        crate::checkpoints::diff_checkpoints(&cwd_path, start, &reference)
                    {
                        if !diff.trim().is_empty() {
                            let capped = cap_diff(&diff);
                            store
                                .lock()
                                .unwrap()
                                .add_message(thread_id, turn, "diff", None, None, &capped)?;
                            recorded = true;
                        }
                    }
                }
            }
        }
    }
    // A harness patch is the fallback when the checkout has no diff of its
    // own, such as a turn that reported a patch outside a git worktree.
    if !recorded {
        if let Some(text) = harness_diff.map(str::trim).filter(|text| !text.is_empty()) {
            let capped = cap_diff(text);
            store
                .lock()
                .unwrap()
                .add_message(thread_id, turn, "diff", None, None, &capped)?;
        }
    }
    Ok(())
}

/// A turn that neither edits the tree nor moves HEAD has nothing to restore or
/// show, so it skips the checkpoint write entirely.
fn turn_unchanged(
    start_clean: bool,
    start_head: Option<&str>,
    end: Option<&crate::checkpoints::WorktreeState>,
) -> bool {
    start_clean
        && end
            .map(|state| state.clean && state.head.as_deref() == start_head)
            .unwrap_or(false)
}

/// Where a prompt may dispatch a skill. A role contract is pinned, so only
/// an explicit worker task may rewrite a mention.
#[derive(Clone, Copy)]
enum SkillDispatch {
    Disabled,
    CurrentMessage,
    From(usize),
}

/// Maps a caller's raw byte offset through memory and citation expansion so a
/// worker's protected role prefix still ends at the same place in the prompt
/// the provider receives.
fn expanded_skill_dispatch_offset(
    memories: &[crate::store::MemoryRow],
    raw: &str,
    offset: usize,
) -> Option<usize> {
    if offset > raw.len() {
        return None;
    }
    let clamped = offset.min(raw.len());
    let boundary = (0..=clamped)
        .rev()
        .find(|index| raw.is_char_boundary(*index))
        .unwrap_or(0);
    let memory_expanded = crate::memory::expand_memories(memories, raw);
    let memory_prefix = crate::memory::expand_memories(memories, &raw[..boundary]);
    Some(crate::assistant_citations::expanded_offset_for_raw_prompt(
        &memory_expanded,
        memory_prefix.len(),
    ))
}

fn skill_dispatch() -> SkillDispatch {
    if std::env::var_os("BATON_DISABLE_SKILL_DISPATCH").is_some() {
        return SkillDispatch::Disabled;
    }
    match std::env::var("BATON_SKILL_DISPATCH_FROM") {
        Ok(value) => value
            .trim()
            .parse()
            .map(SkillDispatch::From)
            .unwrap_or(SkillDispatch::Disabled),
        Err(_) => SkillDispatch::CurrentMessage,
    }
}

/// Appends one provider patch to a turn's accumulator, keeping a newline
/// between patches so two headers never merge.
fn append_harness_diff(slot: &mut Option<String>, text: &str) {
    match slot {
        Some(existing) => {
            existing.push_str(text);
            if !existing.ends_with('\n') {
                existing.push('\n');
            }
        }
        None => *slot = Some(text.to_string()),
    }
}

/// Native and `metadata.files` patches come first so a newly accepted provider
/// patch format cannot push a previously reviewable change past the line cap.
fn combine_harness_diffs(primary: Option<String>, fallback: Option<String>) -> Option<String> {
    match (primary, fallback) {
        (Some(mut primary), Some(fallback)) => {
            if !primary.ends_with('\n') {
                primary.push('\n');
            }
            primary.push_str(&fallback);
            Some(primary)
        }
        (primary, fallback) => primary.or(fallback),
    }
}

/// Keeps stored diffs bounded: the first 400 lines plus a truncation marker.
fn cap_diff(diff: &str) -> String {
    const MAX_LINES: usize = 400;
    let mut lines = diff.lines();
    let mut capped: Vec<&str> = lines.by_ref().take(MAX_LINES).collect();
    if let Some(_more) = lines.next() {
        capped.push("[...diff truncated]");
    }
    let mut text = capped.join("\n");
    text.push('\n');
    text
}

pub fn ensure_persisted(store: &BatonStore, thread: &mut ThreadRow) -> Result<()> {
    if store.get_thread(&thread.id)?.is_none() {
        let desired_permission = thread.permission_mode;
        let mut created = store.create_thread_with_id_and_mode(
            NewThread {
                title: thread.title.clone(),
                cwd: thread.cwd.clone(),
                // A configured agent lives in provider_key. Dropping it here
                // persisted the thread as its built-in fallback and the turn
                // ran the wrong harness.
                provider_key: Some(thread.provider_key.clone()),
                current_provider: thread.current_provider,
                current_model: thread.current_model.clone(),
            },
            thread.id.clone(),
            thread.session_mode,
        )?;
        if desired_permission != created.permission_mode {
            store.set_thread_permission_mode(&created.id, desired_permission)?;
            created.permission_mode = desired_permission;
        }
        if thread.reasoning_effort.is_some() {
            store.set_thread_effort(&created.id, thread.reasoning_effort.as_deref())?;
            created.reasoning_effort = thread.reasoning_effort.clone();
        }
        if thread.role.is_some() {
            store.set_thread_role(&created.id, thread.role.as_deref())?;
            created.role = thread.role.clone();
        }
        *thread = created;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn antigravity_picked_family_inherits_the_configured_level() {
        let source = crate::config::ModelSource::Harness("gemini-4-neon-xhigh".to_string());
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Antigravity,
                "gemini-4-neon",
                None,
                &source,
                None
            )
            .as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Antigravity,
                "gemini-4-neon",
                Some("low".to_string()),
                &source,
                None
            )
            .as_deref(),
            Some("low")
        );
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Antigravity,
                "gemini-4-carbon",
                None,
                &source,
                None
            ),
            None
        );
        let label_source = crate::config::ModelSource::Harness("gemini-4-carbon-high".to_string());
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Antigravity,
                "Gemini 4 Carbon",
                None,
                &label_source,
                None
            )
            .as_deref(),
            Some("high")
        );
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Codex,
                "gpt-6.3-astra",
                None,
                &source,
                None
            ),
            None
        );
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Codex,
                "gpt-6.3-astra",
                Some("default".to_string()),
                &source,
                None
            ),
            None,
            "the UI clear sentinel never reaches the provider"
        );
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Codex,
                "gpt-6.3-astra",
                Some("off".to_string()),
                &source,
                None
            ),
            None
        );
    }

    #[test]
    fn a_codex_turn_replaces_the_effort_the_profile_model_catalog_does_not_list() {
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            codex_home.path().join("config.toml"),
            "model = \"sample/deepseek-ai/DeepSeek-V4.1-Flash-1017\"\nmodel_catalog_json = \"litellm-model-catalog.json\"\n",
        )
        .unwrap();
        std::fs::write(
            codex_home.path().join("litellm-model-catalog.json"),
            r#"{"models":[{"slug":"sample/deepseek-ai/DeepSeek-V4.1-Flash-1017","default_reasoning_level":"max","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"},{"effort":"xhigh"},{"effort":"max"}]}]}"#,
        )
        .unwrap();
        let source = crate::config::ModelSource::Fallback;
        let listing = super::codex_model_listing_in(
            codex_home.path(),
            None,
            "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
        )
        .expect("the profile catalog lists the model");

        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Codex,
                "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                Some("persistent".to_string()),
                &source,
                Some(&listing),
            )
            .as_deref(),
            Some("max"),
            "persistent runs as the model default instead of reaching the gateway"
        );
        assert_eq!(
            super::effective_reasoning_effort(
                ProviderId::Codex,
                "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                Some("high".to_string()),
                &source,
                Some(&listing),
            )
            .as_deref(),
            Some("high"),
            "a level the model lists reaches the gateway unchanged"
        );
        assert_eq!(
            super::codex_model_listing_in(codex_home.path(), None, "unlisted-model"),
            None
        );
    }

    #[test]
    fn sign_out_errors_mark_the_turn_profile_and_success_clears_it() {
        let store: SharedStore = std::sync::Arc::new(std::sync::Mutex::new(
            crate::store::BatonStore::memory().unwrap(),
        ));
        record_turn_profile_sign_out(
            &store,
            crate::types::ProviderId::Codex,
            Some("work"),
            Some("b90a7eabd017798e"),
            "401 Unauthorized",
        );
        let rows = store.lock().unwrap().list_profile_sign_outs().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].profile, "work");
        // A timeout is not a rejected credential and must not mark the profile.
        record_turn_profile_sign_out(
            &store,
            crate::types::ProviderId::Codex,
            Some("work"),
            Some("b90a7eabd017798e"),
            "connection timed out",
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_profile_sign_outs()
                .unwrap()
                .len(),
            1
        );
        // The provider entry is keyed by the empty profile.
        record_turn_profile_sign_out(
            &store,
            crate::types::ProviderId::Claude,
            None,
            None,
            "not logged in",
        );
        let rows = store.lock().unwrap().list_profile_sign_outs().unwrap();
        assert!(rows
            .iter()
            .any(|row| row.provider == crate::types::ProviderId::Claude && row.profile.is_empty()));
        // A success under another digest must not clear this sign-out.
        clear_turn_profile_sign_out(
            &store,
            crate::types::ProviderId::Codex,
            Some("work"),
            Some("0000000000000000"),
        );
        let rows = store.lock().unwrap().list_profile_sign_outs().unwrap();
        assert!(rows.iter().any(|row| {
            row.provider == crate::types::ProviderId::Codex && row.profile == "work"
        }));
        clear_turn_profile_sign_out(
            &store,
            crate::types::ProviderId::Codex,
            Some("work"),
            Some("b90a7eabd017798e"),
        );
        let rows = store.lock().unwrap().list_profile_sign_outs().unwrap();
        assert!(!rows
            .iter()
            .any(|row| row.provider == crate::types::ProviderId::Codex));
    }

    #[tokio::test]
    async fn build_adapters_includes_one_configured_agent_per_name() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"agents":{"my-agent":{"command":"/bin/cat","model":"m-1"}}}"#,
        )
        .unwrap();
        let store: SharedStore = std::sync::Arc::new(std::sync::Mutex::new(
            crate::store::BatonStore::memory().unwrap(),
        ));
        let adapters = build_adapters(&store, home.path(), home.path());
        let mut ids = Vec::new();
        for adapter in &adapters {
            ids.push(adapter.lock().await.id().to_string());
        }
        assert!(ids.contains(&"codex".to_string()), "{ids:?}");
        assert!(
            ids.contains(&"my-agent".to_string()),
            "the configured agent has its own adapter: {ids:?}"
        );
        assert_eq!(
            ids.len(),
            crate::types::ProviderId::all().len() + 1,
            "one adapter per built-in harness plus each configured agent"
        );
    }

    #[test]
    fn a_non_builtin_provider_key_keeps_its_name_and_has_no_builtin() {
        let key = crate::types::ProviderKey::parse("my-agent").expect("valid name");
        assert_eq!(key.to_string(), "my-agent");
        assert!(
            key.builtin().is_none(),
            "a configured agent must not resolve to a built-in harness"
        );
        let builtin = crate::types::ProviderKey::from(ProviderId::Codex);
        assert_eq!(builtin.builtin(), Some(ProviderId::Codex));
    }

    #[test]
    fn an_unknown_provider_in_the_adapter_map_is_refused_by_name() {
        let codex = crate::types::ProviderKey::from(ProviderId::Codex);
        let indices = HashMap::from([(codex.clone(), 0usize)]);
        assert_eq!(adapter_index_for(&indices, &codex).unwrap(), 0);

        let agent = crate::types::ProviderKey::parse("my-agent").expect("valid name");
        let error = adapter_index_for(&indices, &agent).unwrap_err().to_string();
        assert_eq!(error, "no adapter for my-agent", "{error}");
    }

    #[tokio::test]
    async fn a_turn_that_never_starts_reports_its_error() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "never starts".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters: Vec::new(),
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: engine_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hi".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        let receiver = engine_receiver;
        let event = tokio::task::spawn_blocking(move || {
            receiver.recv_timeout(std::time::Duration::from_secs(10))
        })
        .await
        .unwrap()
        .expect("a turn that cannot start must report an event");
        match event {
            EngineEvent::TurnRejected {
                reason, ref text, ..
            } => {
                assert!(
                    reason.contains("no adapter"),
                    "the reason names the failure: {reason}"
                );
                assert_eq!(text, "hi", "the text is kept for the retry");
            }
            _ => panic!("expected a rejection event"),
        }
        let _ = command_sender.send(EngineCommand::Quit);
        let _ = engine.await;
    }

    struct WakeScriptAdapter {
        wake_sender: Option<crate::adapters::WakeTurnSender>,
        pending: Arc<Mutex<Option<String>>>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for WakeScriptAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        fn set_wake_sender(&mut self, sender: crate::adapters::WakeTurnSender) {
            self.wake_sender = Some(sender);
        }

        fn has_pending_wake(&self, thread_id: &str) -> bool {
            self.pending.lock().unwrap().as_deref() == Some(thread_id)
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "first answer".into(),
                usage: None,
                native_session_id: Some("native-1".into()),
                rollout_path: None,
            });
            let sender = self.wake_sender.clone();
            let pending = self.pending.clone();
            let thread_id = input.thread_id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                *pending.lock().unwrap() = Some(thread_id.clone());
                if let Some(sender) = sender {
                    sender(thread_id);
                }
            });
            Ok(())
        }

        async fn wake_turn(
            &mut self,
            _input: crate::adapters::WakeTurnInput,
            emit: TurnEventSender,
        ) -> Result<()> {
            *self.pending.lock().unwrap() = None;
            let _ = emit.send(TurnEvent::TextDelta {
                text: "self started".into(),
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "self started".into(),
                usage: None,
                native_session_id: Some("native-1".into()),
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_self_started_update_opens_an_inferred_turn_without_a_user_message() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "wake".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let pending: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            WakeScriptAdapter {
                wake_sender: None,
                pending: pending.clone(),
            },
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: engine_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        let first = wait_engine_event(&engine_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { ok: true, .. })
        })
        .await;
        assert!(matches!(first, EngineEvent::TurnFinished { .. }));
        let started = wait_engine_event(&engine_receiver, |event| {
            matches!(event, EngineEvent::TurnStarted { .. })
        })
        .await;
        assert!(
            matches!(
                &started,
                EngineEvent::TurnStarted { thread_id } if thread_id == &thread.id
            ),
            "the wake turn starts for its thread"
        );
        let finished = wait_engine_event(&engine_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { .. })
        })
        .await;
        assert!(
            matches!(
                &finished,
                EngineEvent::TurnFinished { thread_id, ok: true, .. }
                    if thread_id == &thread.id
            ),
            "the wake turn finishes cleanly"
        );
        let events: Vec<(String, TurnEvent)> = turn_receiver.try_iter().collect();
        assert!(
            events.iter().any(|(thread_id, event)| {
                thread_id == &thread.id
                    && matches!(event, TurnEvent::TextDelta { text } if text == "self started")
            }),
            "the wake turn streams into the TUI: {events:?}"
        );
        {
            let store = store.lock().unwrap();
            let records = store.list_turn_records(&thread.id).unwrap();
            assert_eq!(records.len(), 2, "the wake turn gets its own row: {records:?}");
            assert_eq!(records[1].turn, 2);
            assert_eq!(records[1].phase, TurnPhase::Completed);
            assert_eq!(records[1].model.as_deref(), Some("m"));
            let messages = store.list_recent_messages(&thread.id, 50).unwrap();
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| message.role == "user")
                    .count(),
                1,
                "a wake turn stores no user message: {messages:?}"
            );
            assert!(
                messages
                    .iter()
                    .any(|message| message.turn == 2 && message.text == "self started"),
                "the self-started reply is stored under the inferred turn: {messages:?}"
            );
        }
        let _ = command_sender.send(EngineCommand::Quit);
        let _ = engine.await;
    }

    #[test]
    fn provider_text_is_redacted_before_it_leaves_the_turn() {
        use super::*;
        let secrets = crate::redact::collect(["sk-live-abcdef123456"]);
        let mut events = vec![
            TurnEvent::TextDelta {
                text: "key sk-live-abcdef123456".into(),
            },
            TurnEvent::ToolStarted {
                id: None,
                tool: "shell sk-live-abcdef123456".into(),
                detail: None,
            },
            TurnEvent::ToolCompleted {
                id: None,
                tool: "shell".into(),
                detail: Some("curl -H 'Authorization: sk-live-abcdef123456'".into()),
                exit_code: Some(1),
                declined: false,
            },
            TurnEvent::SubagentStarted {
                id: None,
                name: "reviewer sk-live-abcdef123456".into(),
                detail: None,
                effort: None,
            },
            TurnEvent::SubagentFinished {
                id: None,
                name: "reviewer sk-live-abcdef123456".into(),
                status: "completed".into(),
                detail: Some("sk-live-abcdef123456".into()),
                effort: None,
            },
            TurnEvent::PlanUpdated {
                provider: ProviderId::Codex.into(),
                plan_id: None,
                turn_id: None,
                entries: vec![crate::types::PlanEntry {
                    content: "use sk-live-abcdef123456".into(),
                    ..Default::default()
                }],
                explanation: Some("sk-live-abcdef123456".into()),
            },
            TurnEvent::BackgroundTasks {
                tasks: vec![crate::adapters::BackgroundTask {
                    id: "bg-1".into(),
                    kind: crate::adapters::BackgroundTaskKind::Command,
                    description: Some("sign in with sk-live-abcdef123456".into()),
                    awaited: true,
                    needs_user_action: true,
                    outcome: None,
                }],
            },
            TurnEvent::TurnCompleted {
                final_text: "the key is sk-live-abcdef123456".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            },
            TurnEvent::TurnFailed {
                error: "401 for sk-live-abcdef123456".into(),
            },
        ];
        for event in &mut events {
            redact_turn_event(event, &secrets);
        }
        let rendered = format!("{events:?}");
        assert!(!rendered.contains("sk-live-abcdef123456"), "{rendered}");
        assert!(rendered.contains(crate::redact::PLACEHOLDER), "{rendered}");
    }

    #[test]
    fn question_options_get_stable_ids_without_secrets() {
        use super::*;
        let (respond, _answer) = tokio::sync::oneshot::channel();
        let mut event = TurnEvent::QuestionRequest {
            id: "q1".into(),
            questions: vec![crate::types::QuestionPrompt {
                id: "p1".into(),
                header: "Pick".into(),
                question: "which".into(),
                options: vec![
                    crate::types::QuestionOption {
                        id: String::new(),
                        label: "one".into(),
                        description: String::new(),
                    },
                    crate::types::QuestionOption {
                        id: String::new(),
                        label: "two".into(),
                        description: String::new(),
                    },
                ],
                allow_custom: false,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            }],
            source: None,
            respond,
        };
        redact_turn_event(&mut event, &[]);
        match event {
            TurnEvent::QuestionRequest { questions, .. } => {
                assert_eq!(questions[0].options[0].id, "option-0");
                assert_eq!(questions[0].options[1].id, "option-1");
            }
            _ => panic!("expected a question event"),
        }
    }

    #[test]
    fn question_labels_are_redacted_and_keep_their_id() {
        use super::*;
        let secret = "sk-live-abcdef123456";
        let secrets = crate::redact::collect([secret]);
        let (respond, _answer) = tokio::sync::oneshot::channel();
        let mut event = TurnEvent::QuestionRequest {
            id: "q1".into(),
            questions: vec![crate::types::QuestionPrompt {
                id: "p1".into(),
                header: format!("Pick {secret}"),
                question: format!("which {secret}"),
                options: vec![crate::types::QuestionOption {
                    id: String::new(),
                    label: format!("use {secret}"),
                    description: format!("description {secret}"),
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
        redact_turn_event(&mut event, &secrets);
        match event {
            TurnEvent::QuestionRequest { questions, .. } => {
                assert_eq!(questions[0].options[0].id, "option-0");
                let rendered = format!("{questions:?}");
                assert!(!rendered.contains(secret), "{rendered}");
                assert!(rendered.contains(crate::redact::PLACEHOLDER), "{rendered}");
            }
            _ => panic!("expected a question event"),
        }
    }

    #[test]
    fn approval_choice_labels_are_redacted() {
        use super::*;
        let secret = "sk-live-abcdef123456";
        let secrets = crate::redact::collect([secret]);
        let (respond, _answer) = tokio::sync::oneshot::channel();
        let mut event = TurnEvent::ApprovalRequest {
            id: "a1".into(),
            kind: "command".into(),
            summary: format!("run with {secret}"),
            choices: vec![crate::types::ApprovalChoice {
                id: "accept".into(),
                label: format!("allow {secret}"),
                kind: "allow".into(),
            }],
            respond,
        };
        redact_turn_event(&mut event, &secrets);
        match event {
            TurnEvent::ApprovalRequest {
                summary, choices, ..
            } => {
                assert!(!summary.contains(secret), "{summary}");
                assert!(!choices[0].label.contains(secret), "{choices:?}");
                assert_eq!(choices[0].id, "accept");
                assert!(choices[0].label.contains(crate::redact::PLACEHOLDER));
            }
            _ => panic!("expected an approval event"),
        }
    }

    #[test]
    fn an_empty_secret_list_leaves_provider_text_alone() {
        use super::*;
        let mut event = TurnEvent::TextDelta {
            text: "nothing to hide".into(),
        };
        redact_turn_event(&mut event, &[]);
        match event {
            TurnEvent::TextDelta { text } => assert_eq!(text, "nothing to hide"),
            _ => panic!("expected a delta"),
        }
    }

    use super::*;
    use crate::adapters::TurnEventSender;

    #[test]
    fn ensure_persisted_keeps_a_drafts_configured_agent() {
        let store = BatonStore::memory().unwrap();
        let agent = crate::types::ProviderKey::parse("fake").unwrap();
        let mut draft = store.draft_thread(NewThread {
            title: "agent".into(),
            cwd: "/work".into(),
            provider_key: Some(agent.clone()),
            current_provider: ProviderId::Codex,
            current_model: Some("fake-model".into()),
        });
        ensure_persisted(&store, &mut draft).unwrap();
        assert_eq!(draft.provider_key, agent);
        let stored = store
            .get_thread(&draft.id)
            .unwrap()
            .expect("thread persisted");
        assert_eq!(
            stored.provider_key, agent,
            "the configured agent survives persistence"
        );
    }

    #[test]
    fn ensure_persisted_keeps_a_drafts_role() {
        let store = BatonStore::memory().unwrap();
        let mut draft = store.draft_thread(NewThread {
            title: "New thread".into(),
            cwd: "/work".into(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: Some("m".into()),
        });
        draft.role = Some("orchestrator".into());
        ensure_persisted(&store, &mut draft).unwrap();
        assert_eq!(draft.role.as_deref(), Some("orchestrator"));
        let stored = store.get_thread(&draft.id).unwrap().unwrap();
        assert_eq!(stored.role.as_deref(), Some("orchestrator"));
    }

    #[test]
    fn ensure_persisted_keeps_a_drafts_permission_mode() {
        let store = BatonStore::memory().unwrap();
        let mut thread = store.draft_thread(NewThread {
            title: "permissions".to_string(),
            cwd: "/tmp/project".to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        });
        thread.permission_mode = PermissionMode::BypassPermissions;
        thread.reasoning_effort = Some("high".to_string());
        ensure_persisted(&store, &mut thread).unwrap();
        assert_eq!(thread.permission_mode, PermissionMode::BypassPermissions);
        let stored = store
            .get_thread(&thread.id)
            .unwrap()
            .expect("thread persisted");
        assert_eq!(stored.permission_mode, PermissionMode::BypassPermissions);
        assert_eq!(stored.reasoning_effort.as_deref(), Some("high"));
    }

    #[test]
    fn a_short_live_catalog_does_not_shrink_the_cache() {
        let home = tempfile::tempdir().unwrap();
        let fuller = [
            "gpt-6.1-sol".to_string(),
            "gpt-6.2-sol".to_string(),
            "gpt-7-preview".to_string(),
        ];
        crate::models::write_cached_catalog(home.path(), ProviderId::Codex, &fuller).unwrap();
        let cached = crate::models::read_cached_catalog(home.path(), ProviderId::Codex);
        let catalog = finish_catalog(
            home.path(),
            ProviderId::Codex,
            None,
            None,
            vec![crate::models::ModelListing::id_only("gpt-6.1-sol")],
            cached,
        );
        assert_eq!(catalog.live, 1);
        assert!(catalog.cached >= 1, "the cached-only models are counted");
        assert!(catalog.models.contains(&"gpt-7-preview".to_string()));
        assert!(catalog.error.is_none());
        let after = crate::models::read_cached_catalog(home.path(), ProviderId::Codex);
        assert!(
            after.contains(&"gpt-7-preview".to_string()),
            "the fuller cache survives a short live probe"
        );
    }

    struct ListModelsAdapter {
        provider: ProviderId,
        outcome: Result<Vec<String>, String>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for ListModelsAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.provider.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn list_models(
            &mut self,
            _input: ModelListInput,
        ) -> Result<Vec<crate::models::ModelListing>> {
            match &self.outcome {
                Ok(models) => Ok(models
                    .iter()
                    .cloned()
                    .map(crate::models::ModelListing::id_only)
                    .collect()),
                Err(error) => anyhow::bail!(error.clone()),
            }
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            _emit: TurnEventSender,
        ) -> Result<()> {
            anyhow::bail!("the model list adapter does not run turns")
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    async fn picker_catalog_for_profile(
        outcome: Result<Vec<String>, String>,
    ) -> (tempfile::TempDir, crate::models::ModelCatalog) {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles": {"codex": {"work": {"mode": "api"}}}}"#,
        )
        .unwrap();
        crate::models::write_cached_catalog(
            home.path(),
            ProviderId::Codex,
            &["default-only".to_string()],
        )
        .unwrap();
        crate::models::write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            &["work-only".to_string()],
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ListModelsAdapter {
                provider: ProviderId::Codex,
                outcome,
            },
        )
            as Box<dyn BatonAdapter>))];
        let catalog = load_provider_models(
            &store,
            home.path(),
            &adapters,
            &thread.id,
            ProviderId::Codex,
            None,
        )
        .await
        .unwrap();
        (home, catalog)
    }

    #[tokio::test]
    async fn a_pinned_profile_loads_its_own_cache_on_the_picker_path() {
        let (home, catalog) = picker_catalog_for_profile(Ok(vec!["live-one".to_string()])).await;
        assert!(catalog.models.contains(&"live-one".to_string()));
        assert!(catalog.models.contains(&"work-only".to_string()));
        assert!(
            !catalog.models.contains(&"default-only".to_string()),
            "the default profile cache must not leak into a pinned profile"
        );
        assert!(catalog.error.is_none());
        assert_eq!(
            crate::models::read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["default-only".to_string()],
            "the default cache is untouched"
        );
        assert!(crate::models::read_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("work")
        )
        .contains(&"live-one".to_string()));
    }

    #[tokio::test]
    async fn a_busy_picker_probe_keeps_the_profile_cache() {
        let (_home, catalog) = picker_catalog_for_profile(Err("adapter busy".to_string())).await;
        assert_eq!(catalog.error.as_deref(), Some("adapter busy"));
        assert!(catalog.models.contains(&"work-only".to_string()));
        assert!(!catalog.models.contains(&"default-only".to_string()));
    }

    #[tokio::test]
    async fn a_list_models_profile_override_reads_the_selected_profiles_cache() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles": {"codex": {"work": {"mode": "api"}}}}"#,
        )
        .unwrap();
        // Two cached entries stay put against the one-model live probe below,
        // so each call proves which cache file it read rather than observing a
        // previous call's overwrite.
        crate::models::write_cached_catalog(
            home.path(),
            ProviderId::Codex,
            &["default-only".to_string(), "default-extra".to_string()],
        )
        .unwrap();
        crate::models::write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            &["work-only".to_string(), "work-extra".to_string()],
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ListModelsAdapter {
                provider: ProviderId::Codex,
                outcome: Ok(vec!["live-work".to_string()]),
            },
        )
            as Box<dyn BatonAdapter>))];

        let work = load_provider_models(
            &store,
            home.path(),
            &adapters,
            &thread.id,
            ProviderId::Codex,
            Some("work"),
        )
        .await
        .unwrap();
        assert!(work.models.contains(&"live-work".to_string()));
        assert!(work.models.contains(&"work-only".to_string()));
        assert!(work.models.contains(&"work-extra".to_string()));
        assert!(
            !work.models.contains(&"default-only".to_string()),
            "the override reads the chosen profile's cache: {:?}",
            work.models
        );

        let entry = load_provider_models(
            &store,
            home.path(),
            &adapters,
            &thread.id,
            ProviderId::Codex,
            Some(""),
        )
        .await
        .unwrap();
        assert!(entry.models.contains(&"default-only".to_string()));
        assert!(entry.models.contains(&"default-extra".to_string()));
        assert!(!entry.models.contains(&"work-only".to_string()));

        let follow = load_provider_models(
            &store,
            home.path(),
            &adapters,
            &thread.id,
            ProviderId::Codex,
            None,
        )
        .await
        .unwrap();
        assert!(follow.models.contains(&"default-only".to_string()));
        assert!(follow.models.contains(&"default-extra".to_string()));
        assert!(
            !follow.models.contains(&"work-only".to_string()),
            "no override follows the unpinned thread to the default profile: {:?}",
            follow.models
        );
    }

    #[test]
    fn finish_catalog_keeps_the_reported_model_efforts() {
        let home = tempfile::tempdir().unwrap();
        let live = vec![
            crate::models::ModelListing {
                id: "gpt-6.4".to_string(),
                efforts: vec!["low".to_string(), "ultra".to_string()],
                default_effort: None,
            },
            crate::models::ModelListing::id_only("gpt-plain"),
        ];
        let catalog = finish_catalog(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            None,
            live,
            Vec::new(),
        );
        assert_eq!(
            catalog.efforts.get("gpt-6.4").cloned(),
            Some(vec!["low".to_string(), "ultra".to_string()])
        );
        assert!(!catalog.efforts.contains_key("gpt-plain"));
        assert!(catalog.models.contains(&"gpt-6.4".to_string()));
    }

    #[test]
    fn a_failed_live_probe_still_offers_the_cached_and_known_models() {
        let home = tempfile::tempdir().unwrap();
        crate::models::write_cached_catalog(home.path(), ProviderId::Grok, &["grok-5".to_string()])
            .unwrap();
        let cached = crate::models::read_cached_catalog(home.path(), ProviderId::Grok);
        let catalog = cached_catalog(
            home.path(),
            ProviderId::Grok,
            None,
            None,
            cached,
            "timed out".to_string(),
        );
        assert_eq!(catalog.error.as_deref(), Some("timed out"));
        assert_eq!(catalog.live, 0);
        assert!(catalog.models.contains(&"grok-5".to_string()));
        assert!(
            catalog.models.contains(&"grok-4.6".to_string()),
            "the static catalog still appears"
        );
    }

    #[test]
    fn only_an_unchanged_clean_turn_skips_the_checkpoint() {
        let clean = crate::checkpoints::WorktreeState {
            clean: true,
            head: Some("a".to_string()),
        };
        assert!(turn_unchanged(true, Some("a"), Some(&clean)));
        assert!(
            !turn_unchanged(true, Some("a"), None),
            "a failed status check falls back to a snapshot"
        );
        let dirty = crate::checkpoints::WorktreeState {
            clean: false,
            head: Some("a".to_string()),
        };
        assert!(!turn_unchanged(true, Some("a"), Some(&dirty)));
        let committed = crate::checkpoints::WorktreeState {
            clean: true,
            head: Some("b".to_string()),
        };
        assert!(!turn_unchanged(true, Some("a"), Some(&committed)));
        assert!(
            !turn_unchanged(false, Some("a"), Some(&clean)),
            "a dirty start still needs the end snapshot"
        );
    }

    #[derive(Clone, Copy)]
    enum AdapterMode {
        Silent,
        Complete,
        Fail,
        FailAfterEdit,
        InterruptAfterEdit,
        Interrupt,
        Slow,
        Panic,
        Subagents,
        PreTool,
        PreToolTail,
        PreToolRepeat,
        PreToolSnapshot,
        PreToolSplitSecret,
        ToolProgressUpdate,
        SnapshotAtBoundary,
        SnapshotThenTextAfterBoundary,
        TwoSnapshotsBeforeTool,
        Reasoning,
    }

    struct ScriptAdapter {
        mode: AdapterMode,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for ScriptAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            match self.mode {
                AdapterMode::Silent => drop(emit),
                AdapterMode::Complete => {
                    let _ = emit.send(TurnEvent::ProviderTurnId {
                        id: "provider-turn-1".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "done".into(),
                        usage: None,
                        native_session_id: Some("native-1".into()),
                        rollout_path: None,
                    });
                }
                AdapterMode::Fail => {
                    let _ = emit.send(TurnEvent::ProviderSession {
                        native_session_id: "native-fail".into(),
                        rollout_path: None,
                    });
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: "provider died".into(),
                    });
                }
                AdapterMode::FailAfterEdit => {
                    std::fs::write(
                        std::path::Path::new(&input.cwd).join("partial.txt"),
                        "partial work\n",
                    )
                    .unwrap();
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: "provider died after edits".into(),
                    });
                }
                AdapterMode::InterruptAfterEdit => {
                    std::fs::write(
                        std::path::Path::new(&input.cwd).join("partial.txt"),
                        "partial work\n",
                    )
                    .unwrap();
                    let _ = emit.send(TurnEvent::TurnInterrupted {
                        reason: Some("stopped by user".into()),
                    });
                }
                AdapterMode::Interrupt => {
                    let _ = emit.send(TurnEvent::TurnInterrupted {
                        reason: Some("stopped by user".into()),
                    });
                }
                AdapterMode::Slow => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "slow done".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::Subagents => {
                    let _ = emit.send(TurnEvent::SubagentStarted {
                        id: Some("s1".into()),
                        name: "Explore".into(),
                        detail: Some("parser".into()),
                        effort: Some("medium".into()),
                    });
                    let _ = emit.send(TurnEvent::SubagentFinished {
                        id: Some("s1".into()),
                        name: "Explore".into(),
                        status: "done".into(),
                        detail: Some("found the parser".into()),
                        effort: Some("xhigh".into()),
                    });
                    let _ = emit.send(TurnEvent::SubagentStarted {
                        id: Some("s2".into()),
                        name: "review".into(),
                        detail: None,
                        effort: None,
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "delegated".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::PreTool => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "pre-tool".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "shell".into(),
                        detail: Some("echo hi".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "shell".into(),
                        detail: Some("echo hi".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "post-tool".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "post-tool".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::PreToolTail => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "pre-tool".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "pre-tool".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::PreToolRepeat => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "same reply".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "same reply".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "same reply".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::PreToolSnapshot => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "same reply".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::AssistantText {
                        text: "same reply".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "same reply".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::PreToolSplitSecret => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "review-synthetic-".into(),
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "credential".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "review-synthetic-credential".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::ToolProgressUpdate => {
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "Read".into(),
                        detail: Some("README.md".into()),
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "Hello wor".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "Read".into(),
                        detail: Some("README.md".into()),
                    });
                    let _ = emit.send(TurnEvent::TextDelta { text: "ld".into() });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "Read".into(),
                        detail: Some("README.md".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "Hello world".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::SnapshotAtBoundary => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "prefix".into(),
                    });
                    let _ = emit.send(TurnEvent::AssistantText {
                        text: "prefix rest".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "prefix rest".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::SnapshotThenTextAfterBoundary => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "prefix".into(),
                    });
                    let _ = emit.send(TurnEvent::AssistantText {
                        text: "prefix rest".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "after".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "after".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::TwoSnapshotsBeforeTool => {
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "First".into(),
                    });
                    let _ = emit.send(TurnEvent::AssistantText {
                        text: "First full".into(),
                    });
                    let _ = emit.send(TurnEvent::TextDelta { text: "Sec".into() });
                    let _ = emit.send(TurnEvent::AssistantText {
                        text: "Second full".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("compacting context".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "compact".into(),
                        detail: Some("context compacted".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "after".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "after".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::Reasoning => {
                    let _ = emit.send(TurnEvent::ReasoningDelta {
                        text: "Weighing the parser first.".into(),
                    });
                    let _ = emit.send(TurnEvent::ToolStarted {
                        id: Some("t1".into()),
                        tool: "shell".into(),
                        detail: Some("echo hi".into()),
                    });
                    let _ = emit.send(TurnEvent::ToolCompleted {
                        id: Some("t1".into()),
                        tool: "shell".into(),
                        detail: Some("echo hi".into()),
                        exit_code: Some(0),
                        declined: false,
                    });
                    let _ = emit.send(TurnEvent::ReasoningDelta {
                        text: "Then the tests.".into(),
                    });
                    let _ = emit.send(TurnEvent::TextDelta {
                        text: "answer".into(),
                    });
                    let _ = emit.send(TurnEvent::TurnCompleted {
                        final_text: "answer".into(),
                        usage: None,
                        native_session_id: None,
                        rollout_path: None,
                    });
                }
                AdapterMode::Panic => panic!("scripted adapter panic"),
            }
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    async fn run_scripted_turn(mode: AdapterMode) -> (SharedStore, String, Result<()>) {
        let home = tempfile::tempdir().unwrap();
        let result = run_scripted_turn_in(mode, home.path()).await;
        result
    }

    async fn run_scripted_turn_in(
        mode: AdapterMode,
        cwd: &std::path::Path,
    ) -> (SharedStore, String, Result<()>) {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = cwd.to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ScriptAdapter { mode },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let result = execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "hello",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await;
        (store, thread.id, result)
    }

    struct GoalCheckAdapter {
        objective: String,
        reason: String,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for GoalCheckAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Claude.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::GoalCheck {
                objective: self.objective.clone(),
                reason: self.reason.clone(),
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "checked".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    async fn run_goal_check_turn(
        store: &SharedStore,
        home: &std::path::Path,
        thread_id: &str,
        objective: &str,
        reason: &str,
    ) -> Vec<(String, TurnEvent)> {
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            GoalCheckAdapter {
                objective: objective.to_string(),
                reason: reason.to_string(),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Claude), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store,
            home,
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id,
            text: "hello",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .unwrap();
        turn_receiver.try_iter().collect()
    }

    #[tokio::test]
    async fn a_forwarded_goal_check_persists_once_for_every_host() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "goal check".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_goal_status(
                &thread.id,
                Some("ship the parser"),
                crate::types::GoalStatus::Active,
            )
            .unwrap();
        let forwarded = run_goal_check_turn(
            &store,
            home.path(),
            &thread.id,
            "ship the parser",
            "Tests are still failing.",
        )
        .await;
        let row = store
            .lock()
            .unwrap()
            .get_thread(&thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.goal_checks, 1,
            "the shared forwarder counts one check once"
        );
        assert_eq!(
            row.goal_last_check.as_deref(),
            Some("Tests are still failing.")
        );
        let checks = forwarded
            .iter()
            .filter(|(_, event)| matches!(event, TurnEvent::GoalCheck { .. }))
            .count();
        assert_eq!(checks, 1, "the TUI receiver sees one GoalCheck event");

        // A check named for another objective is dropped before it can count,
        // though the event still reaches the TUI, which reloads the row.
        let forwarded = run_goal_check_turn(
            &store,
            home.path(),
            &thread.id,
            "some other objective",
            "Stale reason.",
        )
        .await;
        let row = store
            .lock()
            .unwrap()
            .get_thread(&thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(row.goal_checks, 1);
        assert_eq!(
            row.goal_last_check.as_deref(),
            Some("Tests are still failing.")
        );
        assert_eq!(
            forwarded
                .iter()
                .filter(|(_, event)| matches!(event, TurnEvent::GoalCheck { .. }))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_goal_check_matches_the_original_objective_and_redacts_the_event() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"claude":{"api_key":"sk-live-abcdef123456"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "goal check secret".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_goal_status(
                &thread.id,
                Some("ship sk-live-abcdef123456"),
                crate::types::GoalStatus::Active,
            )
            .unwrap();
        let forwarded = run_goal_check_turn(
            &store,
            home.path(),
            &thread.id,
            "ship sk-live-abcdef123456",
            "tests still fail",
        )
        .await;
        let row = store
            .lock()
            .unwrap()
            .get_thread(&thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(row.goal_checks, 1, "the check matched the stored objective");
        assert_eq!(row.goal_last_check.as_deref(), Some("tests still fail"));
        let event = forwarded
            .iter()
            .find_map(|(_, event)| match event {
                TurnEvent::GoalCheck { objective, reason } => {
                    Some((objective.clone(), reason.clone()))
                }
                _ => None,
            })
            .expect("the TUI sees the goal check");
        assert!(!event.0.contains("sk-live-abcdef123456"), "{event:?}");
        assert!(event.0.contains(crate::redact::PLACEHOLDER), "{event:?}");
        assert_eq!(event.1, "tests still fail");
    }

    struct CapturingAdapter {
        provider: ProviderId,
        prompt: Arc<Mutex<Option<String>>>,
        session_id: Option<String>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for CapturingAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.provider.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn list_models(
            &mut self,
            _input: ModelListInput,
        ) -> Result<Vec<crate::models::ModelListing>> {
            Ok(Vec::new())
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            *self.prompt.lock().unwrap() = Some(input.prompt);
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "done".into(),
                usage: None,
                native_session_id: self.session_id.clone(),
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    async fn run_capture_turn(
        store: &Arc<Mutex<BatonStore>>,
        home: &std::path::Path,
        adapters: &[SharedAdapter],
        adapter_indices: &HashMap<crate::types::ProviderKey, usize>,
        thread_id: &str,
        text: &str,
        display_text: Option<&str>,
    ) -> Result<()> {
        let home_path = home.to_path_buf();
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store,
            home: &home_path,
            adapters,
            adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id,
            text,
            display_text,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
    }

    #[tokio::test]
    async fn memories_expand_for_the_harness_but_the_raw_prompt_is_stored() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "memories".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let project = crate::memory::project_key(&cwd);
        store
            .lock()
            .unwrap()
            .add_memory("project", &project, "Use tabs")
            .unwrap();
        store
            .lock()
            .unwrap()
            .add_memory("global", &project, "Answer briefly")
            .unwrap();
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let result = execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "hello $memories",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await;
        assert!(result.is_ok());
        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(prompt.contains("[memories]"), "{prompt}");
        assert!(prompt.contains("- (project) Use tabs"), "{prompt}");
        assert!(prompt.contains("- (global) Answer briefly"), "{prompt}");
        assert!(!prompt.contains("$memories"), "{prompt}");
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message.role == "user" && message.text == "hello $memories"),
            "the transcript keeps the raw prompt"
        );
    }

    #[tokio::test]
    async fn a_masked_follow_up_reaches_the_harness_but_stores_the_masked_text() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "masked".into(),
                cwd,
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let result = execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "token hunter2",
            display_text: Some("token ***"),
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(
            captured.lock().unwrap().as_deref(),
            Some("token hunter2"),
            "the provider receives the real value"
        );
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        let user = messages
            .iter()
            .find(|message| message.role == "user")
            .expect("user message");
        assert_eq!(user.text, "token ***");
        assert!(!user.text.contains("hunter2"));
        let echo = engine_receiver
            .try_iter()
            .find_map(|event| match event {
                EngineEvent::UserEcho { text, .. } => Some(text),
                _ => None,
            })
            .expect("user echo");
        assert_eq!(echo, "token ***");
    }

    #[test]
    fn claude_payload_uses_native_skill_syntax_and_keeps_the_transcript_token() {
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
                    None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
                }
            }
        }

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let claude_root = tempfile::tempdir().unwrap();
        let skill_dir = claude_root.path().join("skills").join("review");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "---\nname: review\n---\n").unwrap();
        let _restore = RestoreEnv(std::env::var_os("CLAUDE_CONFIG_DIR"));
        std::env::set_var("CLAUDE_CONFIG_DIR", claude_root.path());

        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "skills".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("m".into()),
            })
            .unwrap();
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Claude,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Claude), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "$review this change",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        }));
        assert!(result.is_ok());
        assert_eq!(
            captured.lock().unwrap().as_deref(),
            Some("/review this change")
        );
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(messages
            .iter()
            .any(|message| message.role == "user" && message.text == "$review this change"));
    }

    fn runtime_citation(text: &str, comment: Option<&str>, prose: &str) -> String {
        let citation = crate::assistant_citations::AssistantCitation {
            environment_id: "environment-1".into(),
            thread_id: "thread-1".into(),
            message_id: "message-1".into(),
            text: text.into(),
            comment: comment.map(str::to_string),
            start: 0,
            end: text.encode_utf16().count() as u64,
            prefix: String::new(),
            suffix: String::new(),
        };
        let marker = crate::assistant_citations::serialize_assistant_citation(&citation);
        format!("{prose}{marker}")
    }

    #[tokio::test]
    async fn citations_expand_for_the_harness_but_the_raw_link_is_stored_and_echoed() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "citations".into(),
                cwd,
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let raw = runtime_citation(
            "The earlier answer named $review and <tag>.",
            Some("what did it mean?"),
            "Explain this: ",
        );
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let result = execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: &raw,
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await;
        assert!(result.is_ok());
        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains("Explain this: [assistant-quote-1]"),
            "{prompt}"
        );
        assert!(prompt.contains("<assistant_citations>"), "{prompt}");
        assert!(prompt.contains("\\u003ctag\\u003e"), "{prompt}");
        assert!(!prompt.contains("t3-citation://"), "{prompt}");
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message.role == "user" && message.text == raw),
            "the transcript keeps the raw citation link"
        );
        let echo = engine_receiver
            .try_iter()
            .find_map(|event| match event {
                EngineEvent::UserEcho { text, .. } => Some(text),
                _ => None,
            })
            .expect("user echo");
        assert_eq!(echo, raw);
    }

    #[test]
    fn a_quoted_skill_mention_does_not_dispatch_while_a_comment_mention_does() {
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
                    None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
                }
            }
        }

        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let claude_root = tempfile::tempdir().unwrap();
        let skill_dir = claude_root.path().join("skills").join("review");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "---\nname: review\n---\n").unwrap();
        let _restore = RestoreEnv(std::env::var_os("CLAUDE_CONFIG_DIR"));
        std::env::set_var("CLAUDE_CONFIG_DIR", claude_root.path());

        async fn captured_claude_turn(
            store: &SharedStore,
            home: &std::path::Path,
            thread_id: &str,
            text: &str,
        ) -> String {
            let captured = Arc::new(Mutex::new(None));
            let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
                CapturingAdapter {
                    provider: ProviderId::Claude,
                    prompt: captured.clone(),
                    session_id: None,
                },
            )
                as Box<dyn BatonAdapter>))];
            let adapter_indices =
                HashMap::from([(crate::types::ProviderKey::from(ProviderId::Claude), 0)]);
            let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
            let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
            let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
            let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
            let result = execute_turn(ExecuteTurn {
                store,
                home,
                adapters: &adapters,
                adapter_indices: &adapter_indices,
                provider_claims: &provider_claims,
                cancel_receiver,
                thread_id,
                text,
                display_text: None,
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                allow_prompt_suggestions: true,
                drain_queued: false,
                engine_event_sender: &engine_sender,
                turn_event_sender: &turn_sender,
                wake: false,
                wake_sender: None,
                drain_id: None,
            })
            .await;
            assert!(result.is_ok(), "{result:?}");
            let prompt = captured.lock().unwrap().clone().expect("prompt captured");
            prompt
        }

        let home = tempfile::tempdir().unwrap();
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let new_thread = |title: &str| {
            store
                .lock()
                .unwrap()
                .create_thread(NewThread {
                    title: title.into(),
                    cwd: cwd.clone(),
                    provider_key: None,
                    current_provider: ProviderId::Claude,
                    current_model: Some("m".into()),
                })
                .unwrap()
        };

        let quoted_thread = new_thread("quoted");
        let quoted_raw = runtime_citation(
            "The earlier reply asked you to run $review on it.",
            None,
            "What did it mean? ",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let quoted_prompt = runtime.block_on(captured_claude_turn(
            &store,
            home.path(),
            &quoted_thread.id,
            &quoted_raw,
        ));
        assert!(!quoted_prompt.starts_with("/review"), "{quoted_prompt}");
        assert!(
            quoted_prompt.contains("<assistant_citations>"),
            "{quoted_prompt}"
        );
        assert!(
            quoted_prompt.contains("run $review on it"),
            "{quoted_prompt}"
        );

        let commented_thread = new_thread("commented");
        let commented_raw = runtime_citation(
            "The earlier reply asked you to run $review on it.",
            Some("then run $review for me"),
            "What did it mean? ",
        );
        let commented_prompt = runtime.block_on(captured_claude_turn(
            &store,
            home.path(),
            &commented_thread.id,
            &commented_raw,
        ));
        assert!(
            commented_prompt.starts_with("/review "),
            "{commented_prompt}"
        );
        assert!(
            commented_prompt.contains("then run $review for me"),
            "{commented_prompt}"
        );
        let expanded =
            crate::assistant_citations::expand_assistant_citations_for_provider(&commented_raw);
        let block_start = expanded
            .find("\n\n<assistant_citations>")
            .expect("expanded prompt carries the citation block");
        assert!(
            commented_prompt.ends_with(&expanded[block_start..]),
            "the citation JSON stays intact: {commented_prompt}"
        );
    }

    #[tokio::test]
    async fn a_steer_citation_expands_for_the_harness_and_the_raw_link_stays_in_the_transcript() {
        let observed = Arc::new(Mutex::new(Vec::<SteerRequest>::new()));
        let observed_handle = observed.clone();
        let steer: SteerHandle = Arc::new(move |request: SteerRequest| {
            let observed_handle = observed_handle.clone();
            Box::pin(async move {
                observed_handle.lock().unwrap().push(request);
                SteerOutcome::Delivered
            })
        });
        let (store, thread, release, command_sender, event_receiver, engine, mut started) =
            steer_test_engine(steer).await;
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started).await, thread.id);

        let raw = runtime_citation("The reply said $review.", Some("why?"), "Explain: ");
        command_sender
            .send(EngineCommand::Steer {
                thread_id: thread.id.clone(),
                text: raw.clone(),
            })
            .unwrap();
        wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::SteerDelivered { text, .. } if text == &raw),
        )
        .await;
        wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::UserEcho { text, .. } if text == &raw),
        )
        .await;
        {
            let requests = observed.lock().unwrap();
            assert_eq!(requests.len(), 1);
            let delivered = &requests[0].text;
            assert!(
                delivered.contains("[assistant-quote-1]"),
                "the harness receives the marker: {delivered}"
            );
            assert!(
                delivered.contains("<assistant_citations>"),
                "the harness receives the citation block: {delivered}"
            );
            assert!(
                !delivered.contains("t3-citation://"),
                "the harness never sees the raw link: {delivered}"
            );
        }
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message.role == "user" && message.text == raw),
            "the transcript keeps the raw citation link"
        );

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &thread.id)
        })
        .await;
        // A rejected steer returns the raw link so the TUI can queue or resend it.
        command_sender
            .send(EngineCommand::Steer {
                thread_id: thread.id.clone(),
                text: raw.clone(),
            })
            .unwrap();
        wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::SteerRejected { text, .. } if text == &raw),
        )
        .await;
        assert_eq!(observed.lock().unwrap().len(), 1);
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[test]
    fn a_worker_dispatch_offset_maps_through_memory_and_citation_expansion() {
        let memories = Vec::new();
        let marker = runtime_citation("The earlier reply said $review.", None, "");
        let task = format!("first {marker} then run $review please");
        let preamble = "worker preamble\n\nrole contract";
        let raw = format!("{preamble}\n\n{task}");
        let offset = raw.len() - task.len();
        let expanded_offset =
            expanded_skill_dispatch_offset(&memories, &raw, offset).expect("mapped offset");
        let expanded = crate::assistant_citations::expand_assistant_citations_for_provider(&raw);
        assert!(
            expanded[expanded_offset..].starts_with("first [assistant-quote-1] then run $review"),
            "{}",
            &expanded[expanded_offset..]
        );
        assert_eq!(
            expanded_skill_dispatch_offset(&memories, &raw, raw.len() + 1),
            None
        );
    }

    #[tokio::test]
    async fn a_returning_provider_receives_only_turns_it_has_not_seen() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "handoff".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    2,
                    "user",
                    Some("claude"),
                    Some("m"),
                    "claude question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    2,
                    "assistant",
                    Some("claude"),
                    Some("m"),
                    "claude answer",
                )
                .unwrap();
            store
                .upsert_provider_session(
                    &thread.id,
                    ProviderId::Codex,
                    "s1",
                    Some("m".into()),
                    None,
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("s1".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(prompt.contains(crate::handoff::RESUME_INTRO), "{prompt}");
        assert!(prompt.contains("claude question"), "{prompt}");
        assert!(prompt.contains("claude answer"), "{prompt}");
        assert!(
            !prompt.contains("first question"),
            "turns the provider already saw must not be resent: {prompt}"
        );
        let covered = store
            .lock()
            .unwrap()
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .covered_turn;
        assert_eq!(covered, 3, "a completed turn advances the marker");
    }

    #[tokio::test]
    async fn a_turn_record_keeps_the_profile_that_ran_it() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"work":{}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "profile turn".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");
        let turn = store
            .lock()
            .unwrap()
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(turn.profile.as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn a_session_from_another_profile_is_not_resumed() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"personal":{"mode":"subscription"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "profile handoff".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session_with_profile(
                    &thread.id,
                    ProviderId::Codex,
                    "old-work",
                    Some("m".into()),
                    None,
                    Some("work"),
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
            store
                .set_thread_profile(&thread.id, ProviderId::Codex, "personal")
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("new-personal".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains(crate::handoff::NEW_HARNESS_INTRO),
            "a different profile starts a new native session: {prompt}"
        );
        assert!(
            !prompt.contains(crate::handoff::RESUME_INTRO),
            "the old profile's native session must not be resumed: {prompt}"
        );
        assert!(
            prompt.contains("first question") && prompt.contains("first answer"),
            "the new session receives the full handoff: {prompt}"
        );
        let session = store
            .lock()
            .unwrap()
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(session.native_session_id, "new-personal");
        assert_eq!(session.profile.as_deref(), Some("personal"));
    }

    #[tokio::test]
    async fn a_changed_codex_profile_binding_clears_the_native_session() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"profile-a"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "binding handoff".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session_with_binding(
                    &thread.id,
                    ProviderId::Codex,
                    "old-native",
                    Some("m".into()),
                    None,
                    None,
                    Some("profile-b"),
                    Some("invalid"),
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("new-native".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "next",
            None,
        )
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains(crate::handoff::NEW_HARNESS_INTRO),
            "a changed codex profile starts a new native thread: {prompt}"
        );
        assert!(
            !prompt.contains(crate::handoff::RESUME_INTRO),
            "the old codex profile's session must not be resumed: {prompt}"
        );
        assert!(
            prompt.contains("first question") && prompt.contains("first answer"),
            "the new session receives the handoff window: {prompt}"
        );
        let session = store
            .lock()
            .unwrap()
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(session.native_session_id, "new-native");
        assert_eq!(session.codex_profile.as_deref(), Some("profile-a"));
        assert_eq!(session.codex_profile_digest.as_deref(), Some("invalid"));
    }

    #[tokio::test]
    async fn a_base_session_is_kept_after_a_legacy_null_binding() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.json"), "{}").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "legacy binding".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(&thread.id, 1, "user", Some("codex"), Some("m"), "first")
                .unwrap();
            store
                .add_message(&thread.id, 2, "user", Some("codex"), Some("m"), "another")
                .unwrap();
            store
                .upsert_provider_session(
                    &thread.id,
                    ProviderId::Codex,
                    "legacy-native",
                    Some("m".into()),
                    None,
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("legacy-native".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "next",
            None,
        )
        .await
        .expect("turn completes");
        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains(crate::handoff::RESUME_INTRO),
            "a NULL binding is base and keeps its native session: {prompt}"
        );
        let session = store
            .lock()
            .unwrap()
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(session.native_session_id, "legacy-native");
        assert_eq!(session.codex_profile, None);
        assert_eq!(session.codex_profile_digest, None);
    }

    #[tokio::test]
    async fn a_binding_change_forces_the_handoff_on_a_retry() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"profile-a"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "retry binding".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session_with_binding(
                    &thread.id,
                    ProviderId::Codex,
                    "old-native",
                    Some("m".into()),
                    None,
                    None,
                    Some("profile-b"),
                    Some("invalid"),
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("new-native".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "retry",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: true,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");
        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains(crate::handoff::NEW_HARNESS_INTRO),
            "a retry across a binding change still carries the handoff: {prompt}"
        );
        assert!(
            prompt.contains("first question") && prompt.contains("first answer"),
            "the retried prompt keeps the prior context: {prompt}"
        );
    }

    fn binding_change_retry_fixture(
        home: &std::path::Path,
        store: &Arc<Mutex<BatonStore>>,
    ) -> crate::store::ThreadRow {
        std::fs::write(
            home.join("config.json"),
            r#"{"codex":{"codexProfile":"profile-a"}}"#,
        )
        .unwrap();
        let cwd = home.to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "retry binding".into(),
                cwd,
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session_with_binding(
                    &thread.id,
                    ProviderId::Codex,
                    "old-native",
                    Some("m".into()),
                    None,
                    None,
                    Some("profile-b"),
                    Some("invalid"),
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }
        thread
    }

    async fn execute_test_turn(
        store: &Arc<Mutex<BatonStore>>,
        home: &std::path::Path,
        adapter: SharedAdapter,
        thread_id: &str,
        text: &str,
        skip_handoff: bool,
        handoff_declined: bool,
    ) -> Result<()> {
        let adapters: Vec<SharedAdapter> = vec![adapter];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store,
            home,
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id,
            text,
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff,
            handoff_declined,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
    }

    #[test]
    fn an_absent_session_before_a_later_retry_needs_the_handoff() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.json"), "{}").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "absent session".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("m"))
                .unwrap();
            store
                .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
                .unwrap();
        }
        assert!(
            !crate::provider_runtime::thread_retry_requires_handoff(
                &store.lock().unwrap(),
                home.path(),
                &thread,
                Some(1)
            )
            .unwrap(),
            "a first-turn retry with no session has no prior context to send"
        );
        assert!(
            crate::provider_runtime::thread_retry_requires_handoff(
                &store.lock().unwrap(),
                home.path(),
                &thread,
                Some(2)
            )
            .unwrap(),
            "a later retry with no surviving session must carry the handoff"
        );
    }

    #[tokio::test]
    async fn an_explicit_no_handoff_is_honored_on_a_binding_change() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = binding_change_retry_fixture(home.path(), &store);
        let captured = Arc::new(Mutex::new(None));
        let adapter: SharedAdapter = Arc::new(tokio::sync::Mutex::new(Box::new(CapturingAdapter {
            provider: ProviderId::Codex,
            prompt: captured.clone(),
            session_id: Some("new-native".into()),
        })
            as Box<dyn BatonAdapter>));
        execute_test_turn(
            &store,
            home.path(),
            adapter,
            &thread.id,
            "retry",
            true,
            true,
        )
        .await
        .expect("turn completes");
        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            !prompt.contains(crate::handoff::NEW_HARNESS_INTRO)
                && !prompt.contains("first question")
                && !prompt.contains("first answer"),
            "an explicit no-handoff choice must not be overridden: {prompt}"
        );
        assert_eq!(prompt.trim(), "retry");
    }

    #[tokio::test]
    async fn a_failed_binding_turn_keeps_the_retry_handoff_signal() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = binding_change_retry_fixture(home.path(), &store);
        let adapter: SharedAdapter = Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
            mode: AdapterMode::FailAfterEdit,
        })
            as Box<dyn BatonAdapter>));
        let result = execute_test_turn(
            &store,
            home.path(),
            adapter,
            &thread.id,
            "first retry",
            false,
            false,
        )
        .await;
        assert!(
            result.is_err(),
            "the adapter failure settles as a failed turn"
        );
        let stale = store
            .lock()
            .unwrap()
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .expect("the stale row must survive a failed spawn");
        assert_eq!(stale.native_session_id, "old-native");
        assert_eq!(stale.codex_profile.as_deref(), Some("profile-b"));
        assert!(
            crate::provider_runtime::thread_retry_requires_handoff(
                &store.lock().unwrap(),
                home.path(),
                &thread,
                Some(2)
            )
            .unwrap(),
            "a failed turn before thread/start keeps the stale binding marker"
        );

        // A turn that starts a fresh session but fails before completing
        // leaves a matching row with covered_turn 0; retrying still needs the
        // handoff because the new thread never received the prior context.
        let adapter: SharedAdapter = Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
            mode: AdapterMode::Fail,
        })
            as Box<dyn BatonAdapter>));
        let result = execute_test_turn(
            &store,
            home.path(),
            adapter,
            &thread.id,
            "second retry",
            false,
            false,
        )
        .await;
        assert!(
            result.is_err(),
            "the adapter failure settles as a failed turn"
        );
        let fresh = store
            .lock()
            .unwrap()
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .expect("the new session row");
        assert_eq!(fresh.native_session_id, "native-fail");
        assert_eq!(fresh.covered_turn, 0);
        assert!(
            crate::provider_runtime::thread_retry_requires_handoff(
                &store.lock().unwrap(),
                home.path(),
                &thread,
                Some(2)
            )
            .unwrap(),
            "an uncovered fresh session still needs the handoff"
        );
    }

    struct ModelRecordingAdapter {
        provider: ProviderId,
        model: Arc<Mutex<Option<String>>>,
        auth_env: Arc<Mutex<Vec<(String, String)>>>,
        session_id: Option<String>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for ModelRecordingAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.provider.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn list_models(
            &mut self,
            _input: ModelListInput,
        ) -> Result<Vec<crate::models::ModelListing>> {
            Ok(Vec::new())
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            *self.model.lock().unwrap() = Some(input.model);
            *self.auth_env.lock().unwrap() = input.auth_env;
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "done".into(),
                usage: None,
                native_session_id: self.session_id.clone(),
                rollout_path: None,
            });
            Ok(())
        }

        async fn read_account_usage(
            &mut self,
            auth_env: &[(String, String)],
        ) -> Result<Option<crate::types::AccountUsageInfo>> {
            *self.auth_env.lock().unwrap() = auth_env.to_vec();
            Ok(None)
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn thread_model_overrides_the_codex_profile_model() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex/work":"profile-model"},"profiles":{"codex":{"work":{"mode":"subscription"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "model".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let model = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ModelRecordingAdapter {
                provider: ProviderId::Codex,
                model: model.clone(),
                auth_env: Arc::new(Mutex::new(Vec::new())),
                session_id: Some("native".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "first",
            None,
        )
        .await
        .expect("first turn");
        assert_eq!(
            model.lock().unwrap().clone().as_deref(),
            Some("profile-model"),
            "the active Baton profile defaultModels wins without a thread model"
        );

        // An external config edit applies to a thread with no stored model, so
        // nothing stale freezes the previous profile default.
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"defaultModels":{"codex/work":"profile-model-v2"},"profiles":{"codex":{"work":{"mode":"subscription"}}}}"#,
        )
        .unwrap();
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "second",
            None,
        )
        .await
        .expect("second turn");
        assert_eq!(
            model.lock().unwrap().clone().as_deref(),
            Some("profile-model-v2"),
            "an external profile edit applies when the thread stores no model"
        );

        store
            .lock()
            .unwrap()
            .set_thread_model(&thread.id, "thread-model")
            .unwrap();
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "third",
            None,
        )
        .await
        .expect("third turn");
        assert_eq!(
            model.lock().unwrap().clone().as_deref(),
            Some("thread-model"),
            "an explicit thread model overrides the profile model"
        );
    }

    #[tokio::test]
    async fn a_named_profile_pin_carries_the_codex_profile_markers() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"mode":"subscription","codexProfile":"baton-test-missing-profile"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "markers".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let model = Arc::new(Mutex::new(None));
        let auth_env = Arc::new(Mutex::new(Vec::new()));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ModelRecordingAdapter {
                provider: ProviderId::Codex,
                model: model.clone(),
                auth_env: auth_env.clone(),
                session_id: Some("native".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "hello",
            None,
        )
        .await
        .expect("turn completes");
        let env = auth_env.lock().unwrap().clone();
        assert!(
            env.contains(&(
                crate::config::BATON_INTERNAL_CODEX_PROFILE_ENV.to_string(),
                "baton-test-missing-profile".to_string()
            )),
            "{env:?}"
        );
        assert!(
            env.contains(&(
                crate::config::BATON_INTERNAL_CODEX_PROFILE_DIGEST_ENV.to_string(),
                "invalid".to_string()
            )),
            "{env:?}"
        );
    }

    #[tokio::test]
    async fn a_thread_keeps_its_profile_after_the_global_switch() {
        let home = tempfile::tempdir().unwrap();
        let write_config = |active: &str| {
            std::fs::write(
                home.path().join("config.json"),
                format!(
                    r#"{{"activeProfiles":{{"codex":"{active}"}},"profiles":{{"codex":{{"work":{{"mode":"subscription"}},"personal":{{"mode":"subscription"}}}}}}}}"#
                ),
            )
            .unwrap();
        };
        write_config("work");
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread_a = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "thread a".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("a-session".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread_a.id,
            "first",
            None,
        )
        .await
        .expect("first turn");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_thread_profile(&thread_a.id, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work")
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_provider_session(&thread_a.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .profile
                .as_deref(),
            Some("work")
        );

        write_config("personal");
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread_a.id,
            "second",
            None,
        )
        .await
        .expect("second turn keeps the pin");

        let thread_b = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "thread b".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread_b.id,
            "third",
            None,
        )
        .await
        .expect("new thread turn");

        let store = store.lock().unwrap();
        assert_eq!(
            store
                .get_thread_profile(&thread_a.id, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work"),
            "the existing thread keeps its account"
        );
        assert_eq!(
            store
                .get_provider_session(&thread_a.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .profile
                .as_deref(),
            Some("work")
        );
        assert_eq!(
            store
                .get_thread_profile(&thread_b.id, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("personal"),
            "a new thread adopts the new global profile"
        );
        assert_eq!(
            store
                .get_provider_session(&thread_b.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .profile
                .as_deref(),
            Some("personal")
        );
    }

    #[tokio::test]
    async fn a_legacy_session_profile_is_adopted_and_pinned() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"work":{"mode":"subscription"},"personal":{"mode":"subscription"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "legacy profile".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session_with_profile(
                    &thread.id,
                    ProviderId::Codex,
                    "legacy-work",
                    Some("m".into()),
                    None,
                    Some("work"),
                )
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("legacy-work".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains(crate::handoff::RESUME_INTRO),
            "a legacy profile is adopted instead of starting a new session: {prompt}"
        );
        assert!(prompt.contains("first question"), "{prompt}");
        let store = store.lock().unwrap();
        assert_eq!(
            store
                .get_thread_profile(&thread.id, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work"),
            "the legacy session's profile becomes the pin"
        );
        assert_eq!(
            store
                .get_provider_session(&thread.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .profile
                .as_deref(),
            Some("work")
        );
    }

    #[tokio::test]
    async fn a_detached_session_profile_follows_the_global_choice() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"work":{"mode":"subscription"},"personal":{"mode":"subscription"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "detached profile".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session_with_profile(
                    &thread.id,
                    ProviderId::Codex,
                    "deleted-profile-session",
                    Some("m".into()),
                    None,
                    Some(""),
                )
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("fresh-session".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "next",
            None,
        )
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.contains(crate::handoff::NEW_HARNESS_INTRO),
            "a detached session starts a fresh thread with a handoff: {prompt}"
        );
        let store = store.lock().unwrap();
        assert_eq!(
            store
                .get_thread_profile(&thread.id, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("personal"),
            "the unpinned thread follows the global active choice"
        );
        assert_eq!(
            store
                .get_provider_session(&thread.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .profile
                .as_deref(),
            Some("personal")
        );
    }

    #[tokio::test]
    async fn a_skipped_handoff_sends_the_raw_prompt() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "handoff".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    2,
                    "user",
                    Some("claude"),
                    Some("m"),
                    "claude question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    2,
                    "assistant",
                    Some("claude"),
                    Some("m"),
                    "claude answer",
                )
                .unwrap();
            store
                .upsert_provider_session(
                    &thread.id,
                    ProviderId::Codex,
                    "s1",
                    Some("m".into()),
                    None,
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("s1".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: true,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert_eq!(prompt, "next", "a skipped handoff sends the prompt alone");
    }

    #[tokio::test]
    async fn a_pinned_role_prepends_its_prompt_to_the_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "role".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_role(&thread.id, Some("orchestrator"))
            .unwrap();

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: true,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            prompt.starts_with("You are Baton's orchestrator."),
            "{prompt}"
        );
        assert!(prompt.ends_with("\n\nnext"), "{prompt}");
    }

    #[tokio::test]
    async fn a_claude_reset_prompt_is_refused_before_the_provider_starts() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "claude reset".into(),
                cwd,
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("m".into()),
            })
            .unwrap();
        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Claude,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Claude), 0)]);
        for text in ["/clear", "/clear now", "/reset", "/new topic", " /clear"] {
            let error = run_capture_turn(
                &store,
                home.path(),
                &adapters,
                &adapter_indices,
                &thread.id,
                text,
                None,
            )
            .await
            .expect_err("a Claude reset prompt is refused");
            assert!(
                error.to_string().contains("resets the native session"),
                "{text}: {error}"
            );
            assert!(
                captured.lock().unwrap().is_none(),
                "{text}: provider started"
            );
        }
        run_capture_turn(
            &store,
            home.path(),
            &adapters,
            &adapter_indices,
            &thread.id,
            "please explain /clear",
            None,
        )
        .await
        .expect("a normal prompt still starts");
        assert_eq!(
            captured.lock().unwrap().as_deref(),
            Some("please explain /clear")
        );
    }

    #[tokio::test]
    async fn a_pinned_role_that_cannot_load_fails_the_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "role".into(),
                cwd,
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_role(&thread.id, Some("orchestrator"))
            .unwrap();
        std::fs::write(home.path().join("roles.json"), "{not json").unwrap();

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let error = execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: true,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect_err("a broken role config stops the turn");

        assert!(
            error.to_string().contains("cannot load pinned role"),
            "{error}"
        );
        assert!(captured.lock().unwrap().is_none(), "provider never started");
    }

    #[tokio::test]
    async fn a_pinned_role_prompt_cannot_trigger_skill_dispatch() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let skill = project.join(".claude/skills/demo/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "---\nname: demo\n---\n").unwrap();
        let roles = home.path().join("roles");
        std::fs::create_dir_all(&roles).unwrap();
        std::fs::write(
            roles.join("orchestrator.md"),
            "You are Baton's orchestrator. Mention $demo only as policy.",
        )
        .unwrap();

        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "role".into(),
                cwd: project.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_role(&thread.id, Some("orchestrator"))
            .unwrap();

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Claude,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Claude), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: true,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(prompt.contains("$demo"), "{prompt}");
        assert!(!prompt.starts_with("/demo"), "{prompt}");
        assert!(prompt.ends_with("\n\nnext"), "{prompt}");
    }

    #[tokio::test]
    async fn a_handoff_redacts_configured_secrets() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"api_key":"sk-live-abcdef123456"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "redact".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("claude"),
                    Some("m"),
                    "the token is sk-live-abcdef123456, do not repeat it",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("claude"),
                    Some("m"),
                    "noted",
                )
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert!(
            !prompt.contains("sk-live-abcdef123456"),
            "the configured key must not reach another provider: {prompt}"
        );
        assert!(prompt.contains(crate::redact::PLACEHOLDER), "{prompt}");
    }

    #[tokio::test]
    async fn a_provider_that_has_seen_every_turn_gets_the_raw_prompt() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let cwd = home.path().to_string_lossy().to_string();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "handoff".into(),
                cwd: cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let store = store.lock().unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    Some("m"),
                    "first question",
                )
                .unwrap();
            store
                .add_message(
                    &thread.id,
                    1,
                    "assistant",
                    Some("codex"),
                    Some("m"),
                    "first answer",
                )
                .unwrap();
            store
                .upsert_provider_session(
                    &thread.id,
                    ProviderId::Codex,
                    "s1",
                    Some("m".into()),
                    None,
                )
                .unwrap();
            store
                .mark_provider_session_covered(&thread.id, ProviderId::Codex, 1)
                .unwrap();
        }

        let captured = Arc::new(Mutex::new(None));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            CapturingAdapter {
                provider: ProviderId::Codex,
                prompt: captured.clone(),
                session_id: Some("s1".into()),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "next",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("turn completes");

        let prompt = captured.lock().unwrap().clone().expect("prompt captured");
        assert_eq!(prompt, "next", "a fully caught-up session gets no handoff");
    }

    struct IdleAdapter;

    #[async_trait::async_trait]
    impl BatonAdapter for IdleAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn list_models(
            &mut self,
            input: ModelListInput,
        ) -> Result<Vec<crate::models::ModelListing>> {
            Ok(vec![crate::models::ModelListing::id_only(format!(
                "live:{}",
                input.cwd
            ))])
        }

        async fn read_rate_limits(
            &mut self,
            _auth_env: &[(String, String)],
        ) -> Result<Option<RateLimitInfo>> {
            Ok(Some(RateLimitInfo {
                plan_type: Some("plus".into()),
                primary: Some(crate::types::RateLimitWindow {
                    used_percent: 12,
                    window_duration_mins: Some(300),
                    resets_at: None,
                }),
                secondary: None,
                credits_balance: None,
                credits_unlimited: false,
                windows: Vec::new(),
                spend: None,
                local_usage: None,
                reset_credits: None,
                reported_at: "2026-11-26T03:00:00Z".into(),
            }))
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            _emit: TurnEventSender,
        ) -> Result<()> {
            Ok(())
        }

        async fn read_account_usage(
            &mut self,
            _auth_env: &[(String, String)],
        ) -> Result<Option<crate::types::AccountUsageInfo>> {
            Ok(Some(crate::types::AccountUsageInfo {
                lifetime_tokens: Some(1_234_567),
                peak_daily_tokens: Some(45_678),
                longest_turn_secs: Some(754),
                current_streak_days: Some(3),
                longest_streak_days: Some(12),
                daily: vec![crate::types::AccountUsageDay {
                    date: "2026-12-20".into(),
                    tokens: 900,
                }],
            }))
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct GateAdapter {
        key: crate::types::ProviderKey,
        started: tokio::sync::mpsc::UnboundedSender<String>,
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for GateAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.key.clone()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = self.started.send(input.thread_id.clone());
            self.release.notified().await;
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: format!("done {}", input.thread_id),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn gate_shared(
        provider: ProviderId,
        started: &tokio::sync::mpsc::UnboundedSender<String>,
        release: &Arc<tokio::sync::Notify>,
    ) -> SharedAdapter {
        gate_shared_key(provider.into(), started, release)
    }

    fn gate_shared_key(
        key: crate::types::ProviderKey,
        started: &tokio::sync::mpsc::UnboundedSender<String>,
        release: &Arc<tokio::sync::Notify>,
    ) -> SharedAdapter {
        Arc::new(tokio::sync::Mutex::new(Box::new(GateAdapter {
            key,
            started: started.clone(),
            release: release.clone(),
        }) as Box<dyn BatonAdapter>))
    }

    struct LiveSubagentAdapter {
        started: tokio::sync::mpsc::UnboundedSender<String>,
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for LiveSubagentAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::SubagentStarted {
                id: Some("s1".into()),
                name: "Explore".into(),
                detail: Some("parser".into()),
                effort: Some("medium".into()),
            });
            let _ = self.started.send(input.thread_id.clone());
            self.release.notified().await;
            let _ = emit.send(TurnEvent::SubagentFinished {
                id: Some("s1".into()),
                name: "Explore".into(),
                status: "done".into(),
                detail: Some("found the parser".into()),
                effort: Some("xhigh".into()),
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "delegated".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    async fn next_started(receiver: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(3), receiver.recv())
            .await
            .expect("adapter turn starts")
            .expect("adapter start channel")
    }

    async fn wait_engine_event(
        receiver: &std::sync::mpsc::Receiver<EngineEvent>,
        mut matches: impl FnMut(&EngineEvent) -> bool,
    ) -> EngineEvent {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                while let Ok(event) = receiver.try_recv() {
                    if matches(&event) {
                        return event;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("engine event arrives")
    }

    async fn steer_test_engine(
        steer: SteerHandle,
    ) -> (
        SharedStore,
        ThreadRow,
        Arc<tokio::sync::Notify>,
        tokio::sync::mpsc::UnboundedSender<EngineCommand>,
        std::sync::mpsc::Receiver<EngineEvent>,
        tokio::task::JoinHandle<Result<()>>,
        tokio::sync::mpsc::UnboundedReceiver<String>,
    ) {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (started_sender, started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Codex, &started_sender, &release)];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: vec![(crate::types::ProviderKey::from(ProviderId::Codex), steer)],
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        (
            store,
            thread,
            release,
            command_sender,
            event_receiver,
            engine,
            started_receiver,
        )
    }

    #[tokio::test]
    async fn steering_is_scoped_to_the_owner_and_turn() {
        let observed = Arc::new(Mutex::new(Vec::<SteerRequest>::new()));
        let observed_handle = observed.clone();
        let steer: SteerHandle = Arc::new(move |request: SteerRequest| {
            let observed_handle = observed_handle.clone();
            Box::pin(async move {
                observed_handle.lock().unwrap().push(request);
                SteerOutcome::Delivered
            })
        });
        let (store, thread, release, command_sender, event_receiver, engine, mut started) =
            steer_test_engine(steer).await;
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started).await, thread.id);

        command_sender
            .send(EngineCommand::Steer {
                thread_id: thread.id.clone(),
                text: "try this".into(),
            })
            .unwrap();
        wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::SteerDelivered { text, .. } if text == "try this"),
        )
        .await;
        wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::UserEcho { text, .. } if text == "try this"),
        )
        .await;
        {
            let requests = observed.lock().unwrap();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].thread_id, thread.id);
            assert_eq!(requests[0].turn, 1, "a steer is scoped to the running turn");
            assert_eq!(requests[0].text, "try this");
        }

        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(messages.iter().any(|message| message.text == "hello"));
        assert!(messages.iter().any(|message| message.text == "try this"));

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &thread.id)
        })
        .await;

        command_sender
            .send(EngineCommand::Steer {
                thread_id: thread.id.clone(),
                text: "queue me".into(),
            })
            .unwrap();
        wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::SteerRejected { text, .. } if text == "queue me"),
        )
        .await;

        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_configured_agent_steer_reports_the_harness_cannot_steer() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let key = crate::types::ProviderKey::parse("nosteer").expect("configured agent key");
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/tmp".into(),
                provider_key: Some(key.clone()),
                current_provider: ProviderId::Claude,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (started_sender, mut started) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared_key(key, &started_sender, &release)];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started).await, thread.id);

        command_sender
            .send(EngineCommand::Steer {
                thread_id: thread.id.clone(),
                text: "try this".into(),
            })
            .unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(
                event,
                EngineEvent::SteerRejected { reason, .. }
                    if reason == "this harness does not support steering"
            )
        })
        .await;

        release.notify_one();
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_stale_turn_steer_is_rejected_and_not_recorded() {
        let steer: SteerHandle =
            Arc::new(|_request: SteerRequest| Box::pin(async { SteerOutcome::StaleTurn }));
        let (store, thread, release, command_sender, event_receiver, engine, mut started) =
            steer_test_engine(steer).await;
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started).await, thread.id);

        command_sender
            .send(EngineCommand::Steer {
                thread_id: thread.id.clone(),
                text: "too late".into(),
            })
            .unwrap();
        let rejected = wait_engine_event(
            &event_receiver,
            |event| matches!(event, EngineEvent::SteerRejected { text, .. } if text == "too late"),
        )
        .await;
        match rejected {
            EngineEvent::SteerRejected { reason, .. } => {
                assert!(
                    reason.contains("turn ended"),
                    "the rejection explains the stale turn: {reason}"
                );
            }
            _ => unreachable!(),
        }
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(
            !messages.iter().any(|message| message.text == "too late"),
            "a steer the harness did not take must not appear in history"
        );

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &thread.id)
        })
        .await;
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn interrupt_follows_a_configured_agent_key() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let key = crate::types::ProviderKey::parse("fake").unwrap();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "fake".into(),
                cwd: "/tmp/fake".into(),
                provider_key: Some(key.clone()),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared_key(key.clone(), &started_sender, &release)];
        let fake_interrupted = Arc::new(AtomicBool::new(false));
        let claude_interrupted = Arc::new(AtomicBool::new(false));
        let fake_flag = fake_interrupted.clone();
        let claude_flag = claude_interrupted.clone();
        let handles: Vec<(crate::types::ProviderKey, Arc<dyn Fn() + Send + Sync>)> = vec![
            (
                key.clone(),
                Arc::new(move || fake_flag.store(true, Ordering::SeqCst)),
            ),
            (
                crate::types::ProviderKey::from(ProviderId::Claude),
                Arc::new(move || claude_flag.store(true, Ordering::SeqCst)),
            ),
        ];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: handles,
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started_receiver).await, thread.id);

        command_sender
            .send(EngineCommand::Interrupt {
                thread_id: thread.id.clone(),
            })
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !fake_interrupted.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the configured agent interrupt handle never ran"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(!claude_interrupted.load(Ordering::SeqCst));

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &thread.id)
        })
        .await;
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_missing_provider_session_is_cleared_before_the_next_turn() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct MissingThenComplete {
            calls: AtomicUsize,
            sessions: Arc<Mutex<Vec<Option<String>>>>,
        }

        #[async_trait::async_trait]
        impl BatonAdapter for MissingThenComplete {
            fn id(&self) -> crate::types::ProviderKey {
                ProviderId::Codex.into()
            }

            fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
                Arc::new(|| {})
            }

            async fn start_turn(
                &mut self,
                _input: TurnStartInput,
                session: Option<crate::types::NativeSessionRef>,
                emit: TurnEventSender,
            ) -> Result<()> {
                self.sessions
                    .lock()
                    .unwrap()
                    .push(session.map(|session| session.native_session_id));
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let missing = crate::adapters::ProviderSessionMissing {
                        provider: ProviderId::Codex.into(),
                        session: "s-old".into(),
                    };
                    let _ = emit.send(TurnEvent::TurnFailed {
                        error: missing.to_string(),
                    });
                    return Err(anyhow::Error::new(missing));
                }
                let _ = emit.send(TurnEvent::TurnCompleted {
                    final_text: "fresh".into(),
                    usage: None,
                    native_session_id: Some("fresh-1".into()),
                    rollout_path: None,
                });
                Ok(())
            }

            async fn dispose(&mut self) -> Result<()> {
                Ok(())
            }
        }

        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "missing".into(),
                cwd: "/tmp/missing".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .upsert_provider_session(&thread.id, ProviderId::Codex, "s-old", None, None)
            .unwrap();
        let sessions = Arc::new(Mutex::new(Vec::new()));
        let adapter: SharedAdapter =
            Arc::new(tokio::sync::Mutex::new(Box::new(MissingThenComplete {
                calls: AtomicUsize::new(0),
                sessions: sessions.clone(),
            })));
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters: vec![adapter],
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        let submit = |text: &str| EngineCommand::Submit {
            display_text: None,
            thread_id: thread.id.clone(),
            text: text.into(),
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            retry: false,
            automatic: false,
            drain_queued: false,
            drain_id: None,
        };

        command_sender.send(submit("first")).unwrap();
        let failed = wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: false, .. } if thread_id == &thread.id)
        })
        .await;
        assert!(
            matches!(failed, EngineEvent::TurnFinished { error: Some(error), .. } if error.contains("lost its saved conversation")),
            "the failure names the lost conversation"
        );
        assert!(
            store
                .lock()
                .unwrap()
                .get_provider_session(&thread.id, ProviderId::Codex)
                .unwrap()
                .is_none(),
            "the missing session is cleared before the next turn"
        );

        command_sender.send(submit("second")).unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &thread.id)
        })
        .await;
        assert_eq!(
            *sessions.lock().unwrap(),
            vec![Some("s-old".to_string()), None]
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_provider_session(&thread.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .native_session_id,
            "fresh-1"
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn interrupt_only_targets_the_owning_provider() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let claude_thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "claude".into(),
                cwd: "/tmp/claude".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Claude, &started_sender, &release)];
        let codex_interrupted = Arc::new(AtomicBool::new(false));
        let (claude_tx, mut claude_rx) = tokio::sync::mpsc::unbounded_channel();
        let codex_flag = codex_interrupted.clone();
        let handles: Vec<(crate::types::ProviderKey, Arc<dyn Fn() + Send + Sync>)> = vec![
            (
                crate::types::ProviderKey::from(ProviderId::Codex),
                Arc::new(move || codex_flag.store(true, Ordering::SeqCst)),
            ),
            (
                crate::types::ProviderKey::from(ProviderId::Claude),
                Arc::new(move || {
                    let _ = claude_tx.send(());
                }),
            ),
        ];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: handles,
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: claude_thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started_receiver).await, claude_thread.id);

        command_sender
            .send(EngineCommand::Interrupt {
                thread_id: claude_thread.id.clone(),
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), claude_rx.recv())
            .await
            .expect("claude interrupt arrives")
            .expect("claude interrupt channel");
        assert!(!codex_interrupted.load(Ordering::SeqCst));

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &claude_thread.id)
        })
        .await;
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    /// A minimal adapter that answers to any stored name, so a test can run a
    /// thread whose provider is not a built-in harness.
    struct NamedAdapter {
        key: crate::types::ProviderKey,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for NamedAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.key.clone()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "agent done".into(),
                usage: None,
                native_session_id: Some("agent-session".into()),
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_thread_pinned_to_a_configured_agent_runs_its_turn() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let key = crate::types::ProviderKey::parse("my-agent").expect("valid name");
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "agent".into(),
                cwd: "/tmp".into(),
                provider_key: Some(key.clone()),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        assert_eq!(
            thread.provider_key, key,
            "the thread keeps the configured name"
        );

        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            NamedAdapter { key: key.clone() },
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));

        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: Some(key.clone()),
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &thread.id)
        })
        .await;
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;

        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        let answer = messages
            .iter()
            .find(|message| message.role == "assistant")
            .expect("the agent answered");
        assert_eq!(answer.text, "agent done");
        assert_eq!(
            answer.provider.as_deref(),
            Some("my-agent"),
            "the transcript records the configured name"
        );
    }

    #[tokio::test]
    async fn queues_a_second_thread_on_the_same_provider() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let first = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "first".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let second = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "second".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Codex, &started_sender, &release)];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));

        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: first.id.clone(),
                text: "first prompt".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started_receiver).await, first.id);

        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: second.id.clone(),
                text: "second prompt".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnQueued { thread_id, provider }
                if thread_id == &second.id
                    && provider == &crate::types::ProviderKey::from(ProviderId::Codex))
        })
        .await;
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_turn_record(&second.id, 1)
                .unwrap()
                .expect("second turn record")
                .phase,
            TurnPhase::Queued
        );

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &first.id)
        })
        .await;
        assert_eq!(next_started(&mut started_receiver).await, second.id);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_turn_record(&second.id, 1)
                .unwrap()
                .expect("second turn record")
                .phase,
            TurnPhase::Running
        );

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &second.id)
        })
        .await;

        for thread in [&first, &second] {
            assert_eq!(
                store
                    .lock()
                    .unwrap()
                    .get_turn_record(&thread.id, 1)
                    .unwrap()
                    .expect("turn record")
                    .phase,
                TurnPhase::Completed
            );
            assert!(store
                .lock()
                .unwrap()
                .list_messages(&thread.id)
                .unwrap()
                .iter()
                .any(|message| message.role == "assistant"));
        }

        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn interrupting_a_queued_turn_does_not_touch_the_provider_owner() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let first = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "first".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let second = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "second".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Codex, &started_sender, &release)];
        let interrupts = Arc::new(AtomicUsize::new(0));
        let interrupt_flag = interrupts.clone();
        let handles: Vec<(crate::types::ProviderKey, Arc<dyn Fn() + Send + Sync>)> = vec![(
            crate::types::ProviderKey::from(ProviderId::Codex),
            Arc::new(move || {
                interrupt_flag.fetch_add(1, Ordering::SeqCst);
            }),
        )];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: handles,
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));

        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: first.id.clone(),
                text: "first prompt".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started_receiver).await, first.id);
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: second.id.clone(),
                text: "second prompt".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnQueued { thread_id, .. } if thread_id == &second.id)
        })
        .await;

        command_sender
            .send(EngineCommand::Interrupt {
                thread_id: second.id.clone(),
            })
            .unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, phase: TurnPhase::Interrupted, .. } if thread_id == &second.id)
        })
        .await;
        assert_eq!(interrupts.load(Ordering::SeqCst), 0);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_turn_record(&first.id, 1)
                .unwrap()
                .expect("first turn record")
                .phase,
            TurnPhase::Running
        );

        release.notify_one();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, ok: true, .. } if thread_id == &first.id)
        })
        .await;
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[test]
    fn a_dropped_turn_ledger_is_unverified() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("m"))
            .unwrap();
        let ledger = TurnLedger::submitted(&store, &thread.id, 1);
        drop(ledger);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_turn_record(&thread.id, 1)
                .unwrap()
                .expect("turn record")
                .phase,
            TurnPhase::Unverified
        );
    }

    #[tokio::test]
    async fn quit_does_not_wait_forever_for_a_stuck_adapter() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Codex, &started_sender, &release)];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "hello".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        assert_eq!(next_started(&mut started_receiver).await, thread.id);

        command_sender.send(EngineCommand::Quit).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), engine)
            .await
            .expect("quit returns after the dispose timeout")
            .expect("engine task")
            .expect("engine result");
        release.notify_one();
    }

    struct TaggedAdapter {
        provider: ProviderId,
        reply: &'static str,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for TaggedAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.provider.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::TextDelta {
                text: self.reply.to_string(),
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: self.reply.to_string(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct WarmCountingAdapter {
        warms: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for WarmCountingAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn warm(&mut self, _input: crate::adapters::WarmInput) -> Result<()> {
            self.warms.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(120)).await;
            Ok(())
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            _emit: TurnEventSender,
        ) -> Result<()> {
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// A loaded test machine can take longer than a fixed sleep to start the
    /// engine loop, so wait for the first warm before timing the burst.
    async fn wait_for_warms(warms: &std::sync::atomic::AtomicUsize, expected: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while warms.load(std::sync::atomic::Ordering::SeqCst) < expected {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the warm count never reached {expected}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_warm_burst_bootstraps_each_harness_once() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "warm".into(),
                cwd: "/tmp/warm".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let warms = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            WarmCountingAdapter {
                warms: warms.clone(),
            },
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));

        for _ in 0..3 {
            command_sender
                .send(EngineCommand::Warm {
                    thread_id: thread.id.clone(),
                    provider: ProviderId::Codex.into(),
                    cwd: "/tmp/warm".into(),
                })
                .unwrap();
        }
        wait_for_warms(&warms, 1).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            warms.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the in-flight warm is shared by the burst"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        command_sender
            .send(EngineCommand::Warm {
                thread_id: thread.id.clone(),
                provider: ProviderId::Codex.into(),
                cwd: "/tmp/warm".into(),
            })
            .unwrap();
        wait_for_warms(&warms, 2).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            warms.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "a warm after the first settles starts a new bootstrap"
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        tokio::time::timeout(Duration::from_secs(5), engine)
            .await
            .expect("the engine exits")
            .expect("the engine task joins")
            .expect("the engine loop returns");
    }

    type ArchivedCalls = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

    struct ArchiveRecordingAdapter {
        archived: ArchivedCalls,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for ArchiveRecordingAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn archive_session(
            &mut self,
            native_session_id: &str,
            name: Option<&str>,
        ) -> Result<bool> {
            self.archived
                .lock()
                .unwrap()
                .push((native_session_id.to_string(), name.map(str::to_string)));
            Ok(true)
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            _emit: TurnEventSender,
        ) -> Result<()> {
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archive_worker_thread_uses_the_loaded_codex_adapter() {
        use super::*;
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "worker".into(),
                cwd: "/tmp/worker".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .upsert_provider_session(
                &thread.id,
                ProviderId::Codex,
                "0195f3c2-7a10-7c34-9a1b-2f6d8e0c4b11",
                None,
                None,
            )
            .unwrap();
        let archived: ArchivedCalls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ArchiveRecordingAdapter {
                archived: archived.clone(),
            },
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));

        command_sender
            .send(EngineCommand::ArchiveWorkerThread {
                thread_id: thread.id.clone(),
            })
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while archived.lock().unwrap().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the archive never reached the Codex adapter"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            archived.lock().unwrap().as_slice(),
            [(
                "0195f3c2-7a10-7c34-9a1b-2f6d8e0c4b11".to_string(),
                Some("worker".to_string()),
            )]
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        tokio::time::timeout(Duration::from_secs(5), engine)
            .await
            .expect("the engine exits")
            .expect("the engine task joins")
            .expect("the engine loop returns");
    }

    #[tokio::test]
    async fn preview_handoff_builds_the_payload_in_the_engine() {
        let home = tempfile::tempdir().unwrap();
        let store: SharedStore = std::sync::Arc::new(std::sync::Mutex::new(
            crate::store::BatonStore::memory().unwrap(),
        ));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "handoff".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        {
            let guard = store.lock().unwrap();
            guard
                .add_message(&thread.id, 1, "user", Some("codex"), None, "hello")
                .unwrap();
            guard
                .add_message(&thread.id, 1, "assistant", Some("codex"), None, "hi")
                .unwrap();
        }
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: home.path().to_path_buf(),
                adapters: Vec::new(),
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::PreviewHandoff {
                thread_id: thread.id.clone(),
                provider: ProviderId::Claude,
                request_id: 7,
                prompt: "next".into(),
            })
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut loaded = None;
        while std::time::Instant::now() < deadline {
            if let Ok(EngineEvent::HandoffLoaded {
                thread_id,
                request_id,
                preview,
                error,
            }) = event_receiver.try_recv()
            {
                assert_eq!(thread_id, thread.id);
                assert_eq!(request_id, 7);
                assert!(error.is_none(), "{error:?}");
                loaded = preview;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let payload = loaded.expect("the preview event arrives").payload;
        assert!(payload.contains("hello"), "{payload}");
        assert!(payload.contains("next"), "{payload}");
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_turn_events_keep_their_thread_id() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let codex_thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "codex".into(),
                cwd: "/tmp/codex".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let claude_thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "claude".into(),
                cwd: "/tmp/claude".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![
            Arc::new(tokio::sync::Mutex::new(Box::new(TaggedAdapter {
                provider: ProviderId::Codex,
                reply: "codex-reply",
            })
                as Box<dyn BatonAdapter>)),
            Arc::new(tokio::sync::Mutex::new(Box::new(TaggedAdapter {
                provider: ProviderId::Claude,
                reply: "claude-reply",
            })
                as Box<dyn BatonAdapter>)),
        ];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        for thread_id in [&codex_thread.id, &claude_thread.id] {
            command_sender
                .send(EngineCommand::Submit {
                    display_text: None,
                    thread_id: thread_id.clone(),
                    text: "hello".into(),
                    permission_mode: PermissionMode::Default,
                    skip_handoff: false,
                    handoff_declined: false,
                    expected_provider: None,
                    retry: false,
                    automatic: false,
                    drain_queued: false,
                    drain_id: None,
                })
                .unwrap();
        }
        let mut completed = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline && completed.len() < 2 {
            if let Ok((thread_id, TurnEvent::TurnCompleted { final_text, .. })) =
                turn_receiver.try_recv()
            {
                completed.push((thread_id, final_text));
            } else {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        assert_eq!(completed.len(), 2);
        assert!(completed.contains(&(codex_thread.id.clone(), "codex-reply".to_string())));
        assert!(completed.contains(&(claude_thread.id.clone(), "claude-reply".to_string())));
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_lists_models_for_the_requested_thread() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "models".into(),
                cwd: "/tmp/models".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            IdleAdapter,
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::ListModels {
                thread_id: thread.id.clone(),
                provider: ProviderId::Codex,
                request_id: 7,
                profile: None,
            })
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::ModelsLoaded { .. }) = event_receiver.try_recv() {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("model event arrives");
        match event {
            EngineEvent::ModelsLoaded {
                thread_id,
                provider,
                request_id,
                models,
                efforts: _,
                live,
                cached: _,
                cached_age: _,
                error,
            } => {
                assert_eq!(live, 1, "one live model came from the adapter");
                assert_eq!(thread_id, thread.id);
                assert_eq!(provider, ProviderId::Codex);
                assert_eq!(request_id, 7);
                assert_eq!(models.first().map(String::as_str), Some("live:/tmp/models"));
                for known in crate::models::catalog(ProviderId::Codex) {
                    assert!(
                        models.contains(&(*known).to_string()),
                        "known model {known} is missing from {models:?}"
                    );
                }
                assert_eq!(
                    models.len(),
                    1 + crate::models::catalog(ProviderId::Codex).len()
                );
                assert!(error.is_none());
            }
            _ => unreachable!(),
        }
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_reads_rate_limits_without_a_turn() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "limits".into(),
                cwd: "/tmp/limits".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            IdleAdapter,
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::ReadRateLimits {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 9,
            })
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::RateLimitsLoaded { .. }) = event_receiver.try_recv()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rate-limit event arrives");
        match event {
            EngineEvent::RateLimitsLoaded {
                provider,
                request_id,
                profile,
                codex_profile_digest: _,
                info,
                error,
            } => {
                assert_eq!(provider, ProviderId::Codex);
                assert_eq!(request_id, 9);
                assert_eq!(profile, None);
                assert!(error.is_none());
                let info = info.expect("adapter returned a snapshot");
                assert_eq!(info.plan_type.as_deref(), Some("plus"));
                assert_eq!(info.primary.expect("primary").used_percent, 12);
            }
            _ => unreachable!(),
        }
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn rate_limit_read_keeps_a_provider_entry_pin_while_a_named_profile_is_active() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"mode":"subscription","codexProfile":"baton-test-missing-profile"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "limits pin".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        // An explicit provider-entry pin is "" and must not follow the active
        // named profile.
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "")
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            IdleAdapter,
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));

        let read = |request_id: u64| {
            let command_sender = command_sender.clone();
            let thread_id = thread.id.clone();
            let cwd = thread.cwd.clone();
            async move {
                command_sender
                    .send(EngineCommand::ReadRateLimits {
                        thread_id,
                        cwd,
                        provider: ProviderId::Codex,
                        request_id,
                    })
                    .unwrap();
            }
        };
        read(9).await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::RateLimitsLoaded { .. }) = event_receiver.try_recv()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rate-limit event arrives");
        match event {
            EngineEvent::RateLimitsLoaded {
                profile,
                codex_profile_digest,
                info,
                ..
            } => {
                assert_eq!(profile, None, "the provider-entry pin wins");
                assert_eq!(codex_profile_digest, None, "the base config has no digest");
                assert!(info.is_some());
            }
            _ => unreachable!(),
        }

        // A named pin resolves the named profile and its digest together.
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        read(10).await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::RateLimitsLoaded { .. }) = event_receiver.try_recv()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rate-limit event arrives");
        match event {
            EngineEvent::RateLimitsLoaded {
                profile,
                codex_profile_digest,
                ..
            } => {
                assert_eq!(profile.as_deref(), Some("work"));
                assert_eq!(codex_profile_digest.as_deref(), Some("invalid"));
            }
            _ => unreachable!(),
        }
        // An unpinned thread follows the global active profile at resolve time.
        let unpinned = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "unpinned".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        command_sender
            .send(EngineCommand::ReadRateLimits {
                thread_id: unpinned.id.clone(),
                cwd: unpinned.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 11,
            })
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::RateLimitsLoaded { .. }) = event_receiver.try_recv()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rate-limit event arrives");
        match event {
            EngineEvent::RateLimitsLoaded {
                profile,
                codex_profile_digest,
                ..
            } => {
                assert_eq!(profile.as_deref(), Some("work"));
                assert_eq!(codex_profile_digest.as_deref(), Some("invalid"));
            }
            _ => unreachable!(),
        }

        // A legacy thread with a session profile and no pin follows the session.
        let legacy = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "legacy".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .upsert_provider_session_with_profile(
                &legacy.id,
                ProviderId::Codex,
                "native",
                Some("m".into()),
                None,
                Some("work"),
            )
            .unwrap();
        command_sender
            .send(EngineCommand::ReadRateLimits {
                thread_id: legacy.id.clone(),
                cwd: legacy.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 12,
            })
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::RateLimitsLoaded { .. }) = event_receiver.try_recv()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rate-limit event arrives");
        match event {
            EngineEvent::RateLimitsLoaded {
                profile,
                codex_profile_digest,
                ..
            } => {
                assert_eq!(profile.as_deref(), Some("work"));
                assert_eq!(codex_profile_digest.as_deref(), Some("invalid"));
            }
            _ => unreachable!(),
        }
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    type ResetCreditOutcomeResult =
        std::result::Result<crate::types::RateLimitResetCreditOutcome, String>;
    type ResetCreditConsumeLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

    struct ResetCreditAdapter {
        key: crate::types::ProviderKey,
        outcome: ResetCreditOutcomeResult,
        snapshot: Option<RateLimitInfo>,
        snapshot_error: Option<String>,
        consumed: ResetCreditConsumeLog,
        reads: Arc<Mutex<usize>>,
    }

    impl ResetCreditAdapter {
        fn new(outcome: ResetCreditOutcomeResult) -> Self {
            Self {
                key: ProviderId::Codex.into(),
                outcome,
                snapshot: None,
                snapshot_error: None,
                consumed: Arc::new(Mutex::new(Vec::new())),
                reads: Arc::new(Mutex::new(0)),
            }
        }
    }

    #[async_trait::async_trait]
    impl BatonAdapter for ResetCreditAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            self.key.clone()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn consume_rate_limit_reset_credit(
            &mut self,
            _auth_env: &[(String, String)],
            idempotency_key: &str,
            credit_id: Option<&str>,
        ) -> Result<crate::types::RateLimitResetCreditOutcome> {
            self.consumed
                .lock()
                .unwrap()
                .push((idempotency_key.to_string(), credit_id.map(str::to_string)));
            match &self.outcome {
                Ok(outcome) => Ok(*outcome),
                Err(error) => anyhow::bail!("{error}"),
            }
        }

        async fn read_rate_limits(
            &mut self,
            _auth_env: &[(String, String)],
        ) -> Result<Option<RateLimitInfo>> {
            *self.reads.lock().unwrap() += 1;
            if let Some(error) = &self.snapshot_error {
                anyhow::bail!("{error}");
            }
            Ok(self.snapshot.clone())
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            _emit: TurnEventSender,
        ) -> Result<()> {
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn reset_credit_snapshot(available_count: i64) -> RateLimitInfo {
        RateLimitInfo {
            plan_type: Some("plus".into()),
            primary: Some(crate::types::RateLimitWindow {
                used_percent: 0,
                window_duration_mins: Some(300),
                resets_at: None,
            }),
            secondary: None,
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            local_usage: None,
            reset_credits: Some(crate::types::RateLimitResetCredits {
                available_count,
                next_expires_at: None,
                credits: Vec::new(),
            }),
            reported_at: "2026-11-26T03:00:00Z".into(),
        }
    }

    async fn await_reset_credit_event(
        event_receiver: &std::sync::mpsc::Receiver<EngineEvent>,
    ) -> EngineEvent {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                match event_receiver.try_recv() {
                    Ok(event @ EngineEvent::ResetCreditRedeemed { .. }) => break event,
                    Ok(_) => {}
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                }
            }
        })
        .await
        .expect("reset-credit event arrives")
    }

    fn reset_credit_engine(
        adapter: ResetCreditAdapter,
    ) -> (
        SharedStore,
        tokio::sync::mpsc::UnboundedSender<EngineCommand>,
        std::sync::mpsc::Receiver<EngineEvent>,
        tokio::task::JoinHandle<Result<()>>,
    ) {
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(
            Box::new(adapter) as Box<dyn BatonAdapter>,
        ))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        (store, command_sender, event_receiver, engine)
    }

    #[tokio::test]
    async fn engine_redeem_reset_refreshes_the_same_binding_after_a_reset() {
        let mut adapter =
            ResetCreditAdapter::new(Ok(crate::types::RateLimitResetCreditOutcome::Reset));
        adapter.snapshot = Some(reset_credit_snapshot(1));
        let consumed = adapter.consumed.clone();
        let reads = adapter.reads.clone();
        let (store, command_sender, event_receiver, engine) = reset_credit_engine(adapter);
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "redeem".into(),
                cwd: "/tmp/redeem".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        command_sender
            .send(EngineCommand::RedeemResetCredit {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 4,
                idempotency_key: "key-1".into(),
                credit_id: Some("credit-1".into()),
            })
            .unwrap();
        match await_reset_credit_event(&event_receiver).await {
            EngineEvent::ResetCreditRedeemed {
                provider,
                request_id,
                profile,
                redemption,
                ..
            } => {
                assert_eq!(provider, ProviderId::Codex);
                assert_eq!(request_id, 4);
                assert_eq!(profile, None);
                let redemption = redemption.expect("a successful redemption");
                assert_eq!(
                    redemption.outcome,
                    crate::types::RateLimitResetCreditOutcome::Reset
                );
                assert_eq!(redemption.refresh_error, None);
                let info = redemption.info.expect("refreshed limits");
                assert_eq!(
                    info.reset_credits.expect("reset credits").available_count,
                    1
                );
            }
            _ => unreachable!(),
        }
        assert_eq!(
            *consumed.lock().unwrap(),
            vec![("key-1".to_string(), Some("credit-1".to_string()))]
        );
        assert_eq!(*reads.lock().unwrap(), 1, "the limits refresh runs once");
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_redeem_without_a_reset_skips_the_refresh() {
        for outcome in [
            crate::types::RateLimitResetCreditOutcome::NothingToReset,
            crate::types::RateLimitResetCreditOutcome::NoCredit,
        ] {
            let mut adapter = ResetCreditAdapter::new(Ok(outcome));
            adapter.snapshot = Some(reset_credit_snapshot(0));
            let reads = adapter.reads.clone();
            let (store, command_sender, event_receiver, engine) = reset_credit_engine(adapter);
            let thread = store
                .lock()
                .unwrap()
                .create_thread(NewThread {
                    title: "redeem".into(),
                    cwd: "/tmp/redeem".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            command_sender
                .send(EngineCommand::RedeemResetCredit {
                    thread_id: thread.id.clone(),
                    cwd: thread.cwd.clone(),
                    provider: ProviderId::Codex,
                    request_id: 5,
                    idempotency_key: "key-2".into(),
                    credit_id: None,
                })
                .unwrap();
            match await_reset_credit_event(&event_receiver).await {
                EngineEvent::ResetCreditRedeemed { redemption, .. } => {
                    let redemption = redemption.expect("a completed redemption");
                    assert_eq!(redemption.outcome, outcome);
                    assert!(redemption.info.is_none());
                    assert_eq!(redemption.refresh_error, None);
                }
                _ => unreachable!(),
            }
            assert_eq!(*reads.lock().unwrap(), 0, "no refresh for {outcome:?}");
            command_sender.send(EngineCommand::Quit).unwrap();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
        }
    }

    #[tokio::test]
    async fn engine_redeem_reports_a_refresh_failure_after_a_reset() {
        let mut adapter = ResetCreditAdapter::new(Ok(
            crate::types::RateLimitResetCreditOutcome::AlreadyRedeemed,
        ));
        adapter.snapshot_error = Some("refresh refused".into());
        let reads = adapter.reads.clone();
        let (store, command_sender, event_receiver, engine) = reset_credit_engine(adapter);
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "redeem".into(),
                cwd: "/tmp/redeem".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        command_sender
            .send(EngineCommand::RedeemResetCredit {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 6,
                idempotency_key: "key-3".into(),
                credit_id: Some("credit-3".into()),
            })
            .unwrap();
        match await_reset_credit_event(&event_receiver).await {
            EngineEvent::ResetCreditRedeemed { redemption, .. } => {
                let redemption = redemption.expect("the spend itself succeeded");
                assert_eq!(
                    redemption.outcome,
                    crate::types::RateLimitResetCreditOutcome::AlreadyRedeemed
                );
                assert!(redemption.info.is_none());
                let error = redemption.refresh_error.expect("refresh error surfaced");
                assert!(error.contains("refresh refused"), "{error}");
            }
            _ => unreachable!(),
        }
        assert_eq!(*reads.lock().unwrap(), 1);
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_redeem_failure_returns_the_error_without_a_refresh() {
        let adapter =
            ResetCreditAdapter::new(Err("codex reset credit redemption failed: boom".into()));
        let reads = adapter.reads.clone();
        let (store, command_sender, event_receiver, engine) = reset_credit_engine(adapter);
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "redeem".into(),
                cwd: "/tmp/redeem".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        command_sender
            .send(EngineCommand::RedeemResetCredit {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 7,
                idempotency_key: "key-4".into(),
                credit_id: Some("credit-4".into()),
            })
            .unwrap();
        match await_reset_credit_event(&event_receiver).await {
            EngineEvent::ResetCreditRedeemed { redemption, .. } => {
                let error = redemption.expect_err("consume failure is an error");
                assert!(error.contains("boom"), "{error}");
            }
            _ => unreachable!(),
        }
        assert_eq!(
            *reads.lock().unwrap(),
            0,
            "a failed consume never refreshes"
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_redeem_refuses_another_provider_and_an_empty_key() {
        let adapter = ResetCreditAdapter::new(Ok(crate::types::RateLimitResetCreditOutcome::Reset));
        let consumed = adapter.consumed.clone();
        let (store, command_sender, event_receiver, engine) = reset_credit_engine(adapter);
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "redeem".into(),
                cwd: "/tmp/redeem".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        command_sender
            .send(EngineCommand::RedeemResetCredit {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Claude,
                request_id: 8,
                idempotency_key: "key-5".into(),
                credit_id: None,
            })
            .unwrap();
        match await_reset_credit_event(&event_receiver).await {
            EngineEvent::ResetCreditRedeemed { redemption, .. } => {
                let error = redemption.expect_err("claude has no reset credits");
                assert!(error.contains("Codex only"), "{error}");
            }
            _ => unreachable!(),
        }
        command_sender
            .send(EngineCommand::RedeemResetCredit {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 9,
                idempotency_key: "  ".into(),
                credit_id: None,
            })
            .unwrap();
        match await_reset_credit_event(&event_receiver).await {
            EngineEvent::ResetCreditRedeemed { redemption, .. } => {
                let error = redemption.expect_err("an empty key is refused");
                assert!(error.contains("idempotency key"), "{error}");
            }
            _ => unreachable!(),
        }
        assert!(consumed.lock().unwrap().is_empty(), "nothing was consumed");
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_redeem_uses_the_thread_profile_pin() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{"mode":"subscription","codexProfile":"baton-test-missing-profile"}}}}"#,
        )
        .unwrap();
        let mut adapter =
            ResetCreditAdapter::new(Ok(crate::types::RateLimitResetCreditOutcome::Reset));
        adapter.snapshot = Some(reset_credit_snapshot(0));
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(
            Box::new(adapter) as Box<dyn BatonAdapter>,
        ))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "redeem profile".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        command_sender
            .send(EngineCommand::RedeemResetCredit {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 10,
                idempotency_key: "key-6".into(),
                credit_id: None,
            })
            .unwrap();
        match await_reset_credit_event(&event_receiver).await {
            EngineEvent::ResetCreditRedeemed {
                profile,
                codex_profile_digest,
                ..
            } => {
                assert_eq!(profile.as_deref(), Some("work"));
                assert_eq!(codex_profile_digest.as_deref(), Some("invalid"));
            }
            _ => unreachable!(),
        }
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_reads_account_usage_without_a_turn() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "account usage".into(),
                cwd: "/tmp/account-usage".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            IdleAdapter,
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store,
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::ReadAccountUsage {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 4,
            })
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(event @ EngineEvent::AccountUsageLoaded { .. }) =
                    event_receiver.try_recv()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("account usage event arrives");
        match event {
            EngineEvent::AccountUsageLoaded {
                provider,
                request_id,
                info,
                error,
            } => {
                assert_eq!(provider, ProviderId::Codex);
                assert_eq!(request_id, 4);
                assert!(error.is_none());
                let info = info.expect("adapter returned account usage");
                assert_eq!(info.lifetime_tokens, Some(1_234_567));
                assert_eq!(info.current_streak_days, Some(3));
                assert_eq!(info.daily.len(), 1);
            }
            _ => unreachable!(),
        }
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_reads_account_usage_for_the_thread_effective_profile() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"codex":{"mode":"api","api_key":"base-key"},"profiles":{"codex":{"work":{"mode":"api","api_key":"work-key"},"personal":{"mode":"api","api_key":"personal-key"}}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "account usage profile".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        let auth_env = Arc::new(Mutex::new(Vec::new()));
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ModelRecordingAdapter {
                provider: ProviderId::Codex,
                model: Arc::new(Mutex::new(None)),
                auth_env: auth_env.clone(),
                session_id: None,
            },
        )
            as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::ReadAccountUsage {
                thread_id: thread.id.clone(),
                cwd: thread.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 9,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if event_receiver
                    .try_recv()
                    .is_ok_and(|event| matches!(event, EngineEvent::AccountUsageLoaded { .. }))
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("account usage event arrives");
        let captured = auth_env.lock().unwrap().clone();
        assert!(
            captured.contains(&("OPENAI_API_KEY".to_string(), "work-key".to_string())),
            "account usage must resolve the pinned profile, not the global active one: {captured:?}"
        );
        assert!(
            !captured.contains(&("OPENAI_API_KEY".to_string(), "personal-key".to_string())),
            "{captured:?}"
        );

        // An explicit provider-entry pin must stay the provider entry instead
        // of falling through to the global active profile.
        let base_pin = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "account usage default pin".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_profile(&base_pin.id, ProviderId::Codex, "")
            .unwrap();
        auth_env.lock().unwrap().clear();
        command_sender
            .send(EngineCommand::ReadAccountUsage {
                thread_id: base_pin.id.clone(),
                cwd: base_pin.cwd.clone(),
                provider: ProviderId::Codex,
                request_id: 10,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if event_receiver.try_recv().is_ok_and(|event| {
                    matches!(
                        event,
                        EngineEvent::AccountUsageLoaded { request_id: 10, .. }
                    )
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("default-pin account usage event arrives");
        let captured = auth_env.lock().unwrap().clone();
        assert!(
            captured.contains(&("OPENAI_API_KEY".to_string(), "base-key".to_string())),
            "a provider-entry pin must resolve the provider entry: {captured:?}"
        );
        assert!(
            !captured.contains(&("OPENAI_API_KEY".to_string(), "personal-key".to_string())),
            "{captured:?}"
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn engine_rejects_overlapping_turns_for_one_thread() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> =
            vec![Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
                mode: AdapterMode::Slow,
            })
                as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        for text in ["first", "second"] {
            command_sender
                .send(EngineCommand::Submit {
                    display_text: None,
                    thread_id: thread.id.clone(),
                    text: text.into(),
                    permission_mode: PermissionMode::Default,
                    skip_handoff: false,
                    handoff_declined: false,
                    expected_provider: None,
                    retry: false,
                    automatic: false,
                    drain_queued: false,
                    drain_id: None,
                })
                .unwrap();
        }

        let mut rejected = None;
        let mut finished = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline && (rejected.is_none() || finished == 0) {
            while let Ok(event) = event_receiver.try_recv() {
                match event {
                    EngineEvent::TurnRejected { text, .. } => rejected = Some(text),
                    EngineEvent::TurnFinished { .. } => finished += 1,
                    _ => {}
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(rejected.as_deref(), Some("second"));
        assert_eq!(
            finished, 1,
            "only the accepted turn finishes (rejected: {rejected:?})"
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn retry_admission_rejects_a_changed_provider_before_starting() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "retry".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Claude, &started_sender, &release)];
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "retry seed".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: true,
                handoff_declined: false,
                expected_provider: Some(crate::types::ProviderKey::from(ProviderId::Claude)),
                retry: true,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();

        let event = wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnRejected { retry: true, .. })
        })
        .await;
        match event {
            EngineEvent::TurnRejected {
                text,
                reason,
                retry,
                ..
            } => {
                assert_eq!(text, "retry seed");
                assert!(retry);
                assert!(reason.contains("harness changed"), "{reason}");
            }
            _ => panic!("expected a retry rejection"),
        }
        assert!(store
            .lock()
            .unwrap()
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .is_none());
        assert!(store
            .lock()
            .unwrap()
            .list_messages(&thread.id)
            .unwrap()
            .is_empty());
        assert!(started_receiver.try_recv().is_err());
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_retry_waits_for_the_finishing_turn_claim_to_clear() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "retry".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters = vec![gate_shared(ProviderId::Codex, &started_sender, &release)];
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: std::path::PathBuf::from("/tmp"),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        let submit = |retry: bool| EngineCommand::Submit {
            display_text: None,
            thread_id: thread.id.clone(),
            text: "first".into(),
            permission_mode: PermissionMode::Default,
            skip_handoff: true,
            handoff_declined: false,
            expected_provider: None,
            retry,
            automatic: false,
            drain_queued: false,
            drain_id: None,
        };
        command_sender.send(submit(false)).unwrap();
        assert_eq!(next_started(&mut started_receiver).await, thread.id);

        command_sender.send(submit(true)).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        release.notify_one();

        assert_eq!(
            next_started(&mut started_receiver).await,
            thread.id,
            "the retry is admitted once the finishing turn releases its claim"
        );
        release.notify_one();

        let mut finished = 0usize;
        let mut rejected = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && finished < 2 {
            while let Ok(event) = event_receiver.try_recv() {
                match event {
                    EngineEvent::TurnFinished {
                        thread_id,
                        ok: true,
                        ..
                    } if thread_id == thread.id => finished += 1,
                    EngineEvent::TurnRejected { reason, .. } => rejected.push(reason),
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(rejected.is_empty(), "{rejected:?}");
        assert_eq!(finished, 2);
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_turn_without_a_terminal_event_is_unverified() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Silent).await;
        let error = result.expect_err("a silent adapter must fail the turn");
        assert!(error.to_string().contains("without a result"), "{error}");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        assert!(
            !messages.iter().any(|message| message.role == "assistant"),
            "no empty assistant reply may be stored"
        );
        let turn = store
            .lock()
            .unwrap()
            .get_turn_record(&thread_id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(turn.phase, TurnPhase::Unverified);
    }

    #[tokio::test]
    async fn a_panicking_turn_releases_the_thread_and_reports_unverified() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "panic".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> =
            vec![Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
                mode: AdapterMode::Panic,
            })
                as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        for text in ["first", "second"] {
            command_sender
                .send(EngineCommand::Submit {
                    display_text: None,
                    thread_id: thread.id.clone(),
                    text: text.into(),
                    permission_mode: PermissionMode::Default,
                    skip_handoff: false,
                    handoff_declined: false,
                    expected_provider: None,
                    retry: false,
                    automatic: false,
                    drain_queued: false,
                    drain_id: None,
                })
                .unwrap();
            let event = wait_engine_event(&event_receiver, |event| {
                matches!(
                    event,
                    EngineEvent::TurnFinished { thread_id, phase, .. }
                        if thread_id == &thread.id && *phase == TurnPhase::Unverified
                )
            })
            .await;
            assert!(matches!(
                event,
                EngineEvent::TurnFinished {
                    ok: false,
                    phase: TurnPhase::Unverified,
                    ..
                }
            ));
        }
        assert!(
            !event_receiver
                .try_iter()
                .any(|event| matches!(event, EngineEvent::TurnRejected { .. })),
            "the second submit must be accepted after the first panic"
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_refused_submit_reports_the_open_turn_without_finishing_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "owned".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("m"))
            .unwrap();
        let adapters: Vec<SharedAdapter> =
            vec![Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
                mode: AdapterMode::Complete,
            })
                as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "second".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            })
            .unwrap();
        let event = wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnRejected { .. })
        })
        .await;
        match event {
            EngineEvent::TurnRejected { reason, .. } => {
                assert!(reason.contains("already running"), "{reason}");
            }
            _ => unreachable!(),
        }
        assert!(
            !event_receiver
                .try_iter()
                .any(|event| matches!(event, EngineEvent::TurnFinished { .. })),
            "a refused submit must not settle another turn"
        );
        let record = store
            .lock()
            .unwrap()
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .expect("the original turn still exists");
        assert_eq!(record.phase, TurnPhase::Running);
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[tokio::test]
    async fn a_queued_drain_submit_is_admitted_with_remaining_queue_rows() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "drain".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .enqueue_message(&thread.id, "queued one")
            .unwrap();
        store
            .lock()
            .unwrap()
            .enqueue_message(&thread.id, "queued two")
            .unwrap();
        let adapters: Vec<SharedAdapter> =
            vec![Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
                mode: AdapterMode::Complete,
            })
                as Box<dyn BatonAdapter>))];
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        command_sender
            .send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: "queued one".into(),
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                retry: false,
                automatic: false,
                drain_queued: true,
                drain_id: None,
            })
            .unwrap();
        wait_engine_event(&event_receiver, |event| {
            matches!(event, EngineEvent::TurnFinished { thread_id, phase, .. }
                if thread_id == &thread.id && *phase == TurnPhase::Completed)
        })
        .await;
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].text, "queued one");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].text, "done");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&thread.id)
                .unwrap()
                .len(),
            2
        );
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[test]
    fn finished_guard_does_not_remove_a_newer_turn_claim() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let active = Arc::new(Mutex::new(HashSet::from(["thread-1".to_string()])));
        let cancellations: Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (old_sender, _old_receiver) = tokio::sync::watch::channel(false);
        cancellations
            .lock()
            .unwrap()
            .insert("thread-1".into(), old_sender);
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let mut guard = TurnRunGuard::new(
            store,
            active.clone(),
            cancellations.clone(),
            event_sender,
            "thread-1".into(),
            1,
        );
        guard.finish(TurnPhase::Completed, None);
        assert!(matches!(
            event_receiver.try_recv(),
            Ok(EngineEvent::TurnFinished { .. })
        ));
        assert!(!active.lock().unwrap().contains("thread-1"));

        // A new turn for the same thread can start as soon as finish releases
        // the claim, before the old guard's Drop runs.
        active.lock().unwrap().insert("thread-1".into());
        let (new_sender, _new_receiver) = tokio::sync::watch::channel(false);
        cancellations
            .lock()
            .unwrap()
            .insert("thread-1".into(), new_sender);
        drop(guard);
        assert!(active.lock().unwrap().contains("thread-1"));
        assert!(cancellations.lock().unwrap().contains_key("thread-1"));
        assert!(
            event_receiver.try_recv().is_err(),
            "finish must emit exactly one terminal event"
        );
    }

    #[tokio::test]
    async fn a_completed_turn_is_recorded() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Complete).await;
        result.expect("turn completes");
        let turn = store
            .lock()
            .unwrap()
            .get_turn_record(&thread_id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(turn.phase, TurnPhase::Completed);
        assert!(turn.ended_at.is_some());
        assert_eq!(turn.provider_turn_id.as_deref(), Some("provider-turn-1"));
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        assert!(messages
            .iter()
            .any(|message| message.role == "assistant" && message.text == "done"));
        let events = store.lock().unwrap().list_audit_events(10).unwrap();
        let submit = events
            .iter()
            .find(|event| event.action == "turn.submit")
            .expect("the engine writes one turn.submit row");
        assert_eq!(submit.actor, crate::audit::HOST_ENGINE_ACTOR);
        assert_eq!(submit.scope, crate::audit::OPERATE_SCOPE);
        assert_eq!(submit.target.as_deref(), Some(thread_id.as_str()));
        assert_eq!(submit.confirmation, crate::audit::HOST_SESSION_CONFIRMATION);
        assert_eq!(submit.thread_id.as_deref(), Some(thread_id.as_str()));
        assert_eq!(
            events.len(),
            1,
            "one accepted turn writes one row: {events:?}"
        );
    }

    #[tokio::test]
    async fn live_subagent_rows_are_persisted_while_the_turn_runs() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "live subagents".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            LiveSubagentAdapter {
                started: started_sender,
                release: release.clone(),
            },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let home_path = home.path().to_path_buf();
        let thread_id = thread.id.clone();
        let turn_store = store.clone();
        let turn = tokio::spawn(async move {
            execute_turn(ExecuteTurn {
                store: &turn_store,
                home: &home_path,
                adapters: &adapters,
                adapter_indices: &adapter_indices,
                provider_claims: &provider_claims,
                cancel_receiver,
                thread_id: &thread_id,
                text: "delegate",
                display_text: None,
                permission_mode: PermissionMode::Default,
                skip_handoff: false,
                handoff_declined: false,
                expected_provider: None,
                allow_prompt_suggestions: true,
                drain_queued: false,
                engine_event_sender: &engine_sender,
                turn_event_sender: &turn_sender,
                wake: false,
                wake_sender: None,
                drain_id: None,
            })
            .await
        });
        let started = tokio::time::timeout(Duration::from_secs(3), started_receiver.recv())
            .await
            .expect("adapter starts")
            .expect("started channel");
        assert_eq!(started, thread.id);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let live = loop {
            let rows = store.lock().unwrap().list_subagents(&thread.id).unwrap();
            if !rows.is_empty() {
                break rows;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the live subagent row never appeared"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].status, "running");
        assert_eq!(live[0].call_id.as_deref(), Some("s1"));
        assert_eq!(live[0].detail.as_deref(), Some("parser"));
        assert_eq!(live[0].effort.as_deref(), Some("medium"));
        assert!(live[0].finished_at.is_none());

        release.notify_one();
        turn.await
            .expect("turn task joins")
            .expect("turn completes");
        let rows = store.lock().unwrap().list_subagents(&thread.id).unwrap();
        assert_eq!(
            rows.len(),
            1,
            "live persistence and the turn-end pass share one row"
        );
        assert_eq!(rows[0].status, "done");
        assert_eq!(rows[0].detail.as_deref(), Some("found the parser"));
        assert_eq!(rows[0].effort.as_deref(), Some("xhigh"));
        assert!(rows[0].finished_at.is_some());
    }

    #[tokio::test]
    async fn subagent_events_are_persisted_with_the_turn() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Subagents).await;
        result.expect("scripted subagent turn completes");
        let rows = store.lock().unwrap().list_subagents(&thread_id).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "Explore");
        assert_eq!(rows[0].status, "done");
        assert_eq!(rows[0].detail.as_deref(), Some("found the parser"));
        assert_eq!(
            rows[0].effort.as_deref(),
            Some("xhigh"),
            "the effective effort at completion supersedes the requested one"
        );
        assert!(rows[0].finished_at.is_some());
        assert_eq!(rows[1].name, "review");
        assert_eq!(
            rows[1].status, "unknown",
            "a child still running at turn end is not reported as running forever"
        );
        assert!(rows[1].finished_at.is_none());
    }

    #[tokio::test]
    async fn a_pre_tool_reply_is_persisted_before_its_tool() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::PreTool).await;
        result.expect("pre-tool turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let pre = messages
            .iter()
            .position(|message| message.role == "assistant" && message.text == "pre-tool")
            .expect("the pre-tool reply is persisted");
        let tool = messages
            .iter()
            .position(|message| message.role == "tool")
            .expect("the tool row is persisted");
        let post = messages
            .iter()
            .position(|message| message.role == "assistant" && message.text == "post-tool")
            .expect("the final reply is persisted");
        assert!(pre < tool, "{messages:?}");
        assert!(tool < post, "{messages:?}");
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.text == "pre-tool")
                .count(),
            1,
            "the pre-tool reply is stored once"
        );
    }

    #[tokio::test]
    async fn a_reply_flushed_at_a_tool_boundary_is_not_stored_twice() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::PreToolTail).await;
        result.expect("pre-tool turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.text == "pre-tool")
                .count(),
            1,
            "the reply flushed at the tool boundary is stored once: {messages:?}"
        );
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "assistant")
                .count(),
            1,
            "the final answer does not repeat the flushed reply: {messages:?}"
        );
    }

    #[tokio::test]
    async fn a_new_reply_after_a_tool_boundary_is_stored_even_when_its_text_matches() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::PreToolRepeat).await;
        result.expect("repeated pre-tool turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "assistant" && message.text == "same reply")
                .count(),
            2,
            "text streamed after the tool boundary is a new message: {messages:?}"
        );
    }

    #[tokio::test]
    async fn a_snapshot_message_after_a_tool_boundary_is_stored_even_when_its_text_matches() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::PreToolSnapshot).await;
        result.expect("snapshot pre-tool turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "assistant" && message.text == "same reply")
                .count(),
            2,
            "a complete message after the tool boundary is a new reply: {messages:?}"
        );
    }

    #[tokio::test]
    async fn a_tool_progress_update_does_not_split_the_reply() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::ToolProgressUpdate).await;
        result.expect("tool progress turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let assistants: Vec<&str> = messages
            .iter()
            .filter(|message| message.role == "assistant")
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            assistants,
            vec!["Hello world"],
            "a progress update for the running tool must not flush or split the reply"
        );
    }

    #[tokio::test]
    async fn a_snapshot_before_a_tool_boundary_is_stored_once() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::SnapshotAtBoundary).await;
        result.expect("snapshot boundary turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let assistants: Vec<&str> = messages
            .iter()
            .filter(|message| message.role == "assistant")
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            assistants,
            vec!["prefix rest"],
            "the snapshot replaces the streamed prefix and the boundary stores it once"
        );
    }

    #[tokio::test]
    async fn text_after_a_snapshot_boundary_is_a_separate_reply() {
        let (store, thread_id, result) =
            run_scripted_turn(AdapterMode::SnapshotThenTextAfterBoundary).await;
        result.expect("snapshot then text turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let assistants: Vec<&str> = messages
            .iter()
            .filter(|message| message.role == "assistant")
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            assistants,
            vec!["prefix rest", "after"],
            "the boundary closes the snapshot and later text is its own reply"
        );
    }

    #[tokio::test]
    async fn two_snapshot_messages_before_a_tool_are_stored_together() {
        let (store, thread_id, result) =
            run_scripted_turn(AdapterMode::TwoSnapshotsBeforeTool).await;
        result.expect("two snapshot turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let assistants: Vec<&str> = messages
            .iter()
            .filter(|message| message.role == "assistant")
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            assistants,
            vec!["First fullSecond full", "after"],
            "a snapshot replaces only its own message's streamed prefix"
        );
    }

    #[tokio::test]
    async fn a_secret_split_across_deltas_is_redacted_before_a_tool_boundary() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"inactive":{"mode":"api","api_key":"review-synthetic-credential"}}}}"#,
        )
        .unwrap();
        let repo = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: repo.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let adapters: Vec<SharedAdapter> =
            vec![Arc::new(tokio::sync::Mutex::new(Box::new(ScriptAdapter {
                mode: AdapterMode::PreToolSplitSecret,
            })
                as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "hello",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
        .expect("split-secret turn completes");
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        let rendered = format!("{messages:?}");
        assert!(
            !rendered.contains("review-synthetic-credential"),
            "the assembled secret never reaches the store: {rendered}"
        );
        let assistants: Vec<&str> = messages
            .iter()
            .filter(|message| message.role == "assistant")
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            assistants,
            vec![crate::redact::PLACEHOLDER],
            "the flushed reply is stored once and compares equal to the redacted completion"
        );
    }

    #[tokio::test]
    async fn reasoning_deltas_are_stored_in_the_order_the_turn_produced_them() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Reasoning).await;
        result.expect("reasoning turn completes");
        let messages = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let roles: Vec<&str> = messages
            .iter()
            .map(|message| message.role.as_str())
            .collect();
        assert_eq!(
            roles,
            vec!["user", "reasoning", "tool", "reasoning", "assistant"],
            "{messages:?}"
        );
        assert_eq!(messages[1].text, "Weighing the parser first.");
        assert_eq!(messages[1].turn, 1);
        assert_eq!(messages[1].provider.as_deref(), Some("codex"));
        assert_eq!(messages[3].text, "Then the tests.");
        assert_eq!(messages[4].text, "answer");
    }

    async fn execute_turn_with_adapter(
        store: &SharedStore,
        home: &std::path::Path,
        thread_id: &str,
        adapter: Box<dyn BatonAdapter>,
        turn_sender: &ThreadTurnEventSender,
    ) -> Result<()> {
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(adapter))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        execute_turn(ExecuteTurn {
            store,
            home,
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id,
            text: "hello",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await
    }

    fn install_reasoning_write_trigger(path: &std::path::Path) {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TRIGGER refuse_reasoning_insert BEFORE INSERT ON messages
             WHEN NEW.role = 'reasoning'
             BEGIN
                 SELECT RAISE(ABORT, 'reasoning write refused');
             END;",
        )
        .unwrap();
    }

    fn drop_reasoning_write_trigger(path: &std::path::Path) {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch("DROP TRIGGER refuse_reasoning_insert")
            .unwrap();
    }

    struct WaitingReasoningAdapter {
        release: tokio::sync::oneshot::Receiver<()>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for WaitingReasoningAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::ReasoningDelta {
                text: "kept thought".into(),
            });
            let _ = emit.send(TurnEvent::TextDelta {
                text: "answer".into(),
            });
            let _ = (&mut self.release).await;
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "answer".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct LateReasoningEditAdapter;

    #[async_trait::async_trait]
    impl BatonAdapter for LateReasoningEditAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            std::fs::write(
                std::path::Path::new(&input.cwd).join("partial.txt"),
                "partial work\n",
            )
            .unwrap();
            let _ = emit.send(TurnEvent::ToolStarted {
                id: Some("t1".into()),
                tool: "shell".into(),
                detail: Some("echo hi".into()),
            });
            let _ = emit.send(TurnEvent::ToolCompleted {
                id: Some("t1".into()),
                tool: "shell".into(),
                detail: Some("echo hi".into()),
                exit_code: Some(0),
                declined: false,
            });
            let _ = emit.send(TurnEvent::ReasoningDelta {
                text: "late thought".into(),
            });
            let _ = emit.send(TurnEvent::TextDelta {
                text: "answer".into(),
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "answer".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct LateSuggestionAdapter {
        late: Option<crate::adapters::LateTurnEventSender>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for LateSuggestionAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        fn set_late_event_sender(&mut self, sender: crate::adapters::LateTurnEventSender) {
            self.late = Some(sender);
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            assert!(
                input.prompt_suggestions,
                "the home config enables prompt suggestions"
            );
            let _ = emit.send(TurnEvent::TextDelta {
                text: "answer".into(),
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "answer".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            // The suggestion lands after start_turn returns and carries the
            // configured secret, so the late path proves it redacts too.
            if let Some(late) = self.late.take() {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    late(TurnEvent::PromptSuggestion {
                        text: "use sk-live-abcdef123456 next".into(),
                    });
                });
            }
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct LateRosterClearAdapter {
        late: Option<crate::adapters::LateTurnEventSender>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for LateRosterClearAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        fn set_late_event_sender(&mut self, sender: crate::adapters::LateTurnEventSender) {
            self.late = Some(sender);
        }

        async fn start_turn(
            &mut self,
            _input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = emit.send(TurnEvent::BackgroundTasks {
                tasks: vec![crate::adapters::BackgroundTask {
                    id: "bg-1".into(),
                    kind: crate::adapters::BackgroundTaskKind::Command,
                    description: Some("sleep 60".into()),
                    awaited: false,
                    needs_user_action: false,
                    outcome: None,
                }],
            });
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "answer".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            // The idle pump sees the exit before the turn returns, so the
            // clear reaches the late sender while the running roster is still
            // queued for the forwarder thread.
            if let Some(late) = self.late.take() {
                late(TurnEvent::BackgroundTasks { tasks: Vec::new() });
            }
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    struct SuggestionGateAdapter {
        started: tokio::sync::mpsc::UnboundedSender<bool>,
    }

    #[async_trait::async_trait]
    impl BatonAdapter for SuggestionGateAdapter {
        fn id(&self) -> crate::types::ProviderKey {
            ProviderId::Codex.into()
        }

        fn interrupt_handle(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }

        async fn start_turn(
            &mut self,
            input: TurnStartInput,
            _session: Option<crate::types::NativeSessionRef>,
            emit: TurnEventSender,
        ) -> Result<()> {
            let _ = self.started.send(input.prompt_suggestions);
            let _ = emit.send(TurnEvent::TurnCompleted {
                final_text: "answer".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            });
            Ok(())
        }

        async fn dispose(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_late_prompt_suggestion_reaches_the_tui_redacted() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"api_key":"sk-live-abcdef123456"},"promptSuggestions":true}"#,
        )
        .unwrap();
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        execute_turn_with_adapter(
            &store,
            home.path(),
            &thread.id,
            Box::new(LateSuggestionAdapter { late: None }),
            &turn_sender,
        )
        .await
        .expect("turn completes");
        let mut suggestion = None;
        for _ in 0..50 {
            match turn_receiver.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok((_, TurnEvent::PromptSuggestion { text })) => {
                    suggestion = Some(text);
                    break;
                }
                Ok(_) => continue,
                Err(_) => continue,
            }
        }
        assert_eq!(
            suggestion.as_deref(),
            Some("use [redacted] next"),
            "a late suggestion reaches the TUI with the turn's secrets redacted"
        );
    }

    #[tokio::test]
    async fn a_late_roster_clear_lands_after_the_turns_queued_roster() {
        let home = tempfile::tempdir().unwrap();
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        execute_turn_with_adapter(
            &store,
            home.path(),
            &thread.id,
            Box::new(LateRosterClearAdapter { late: None }),
            &turn_sender,
        )
        .await
        .expect("turn completes");
        let rosters: Vec<usize> = turn_receiver
            .try_iter()
            .filter_map(|(_, event)| match event {
                TurnEvent::BackgroundTasks { tasks } => Some(tasks.len()),
                _ => None,
            })
            .collect();
        assert_eq!(
            rosters,
            vec![1, 0],
            "the queued running roster lands before the late clear, so the row ends clear"
        );
    }

    #[tokio::test]
    async fn retries_and_automatic_turns_never_request_prompt_suggestions() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"promptSuggestions":true}"#,
        )
        .unwrap();
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let (command_sender, command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let (started_sender, mut started_receiver) = tokio::sync::mpsc::unbounded_channel();
        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            SuggestionGateAdapter {
                started: started_sender,
            },
        )
            as Box<dyn BatonAdapter>))];
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let engine = tokio::spawn(run_engine(
            store.clone(),
            EngineInput {
                home: home.path().to_path_buf(),
                adapters,
                interrupt_handles: Vec::new(),
                steer_handles: Vec::new(),
                command_receiver,
                engine_event_sender: event_sender,
                turn_event_sender: turn_sender,
            },
        ));
        for (label, retry, automatic, expected) in [
            ("human", false, false, true),
            ("retry", true, false, false),
            ("automatic", false, true, false),
        ] {
            command_sender
                .send(EngineCommand::Submit {
                    display_text: None,
                    thread_id: thread.id.clone(),
                    text: label.into(),
                    permission_mode: PermissionMode::Default,
                    skip_handoff: true,
                    handoff_declined: false,
                    expected_provider: None,
                    retry,
                    automatic,
                    drain_queued: false,
                    drain_id: None,
                })
                .unwrap();
            wait_engine_event(&event_receiver, |event| {
                matches!(event, EngineEvent::TurnFinished { ok: true, .. })
            })
            .await;
            let seen =
                tokio::time::timeout(std::time::Duration::from_secs(3), started_receiver.recv())
                    .await
                    .expect("adapter turn starts")
                    .expect("adapter start channel");
            assert_eq!(seen, expected, "{label} turn");
        }
        command_sender.send(EngineCommand::Quit).unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), engine).await;
    }

    #[test]
    fn reasoning_sink_keeps_its_buffer_when_persistence_fails() {
        use super::*;
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let poison = store.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poison.lock().unwrap();
            panic!("poison the store lock");
        })
        .join();
        let late = Arc::new(Mutex::new(Vec::new()));
        let sink = ReasoningSink {
            store: &store,
            late: &late,
            turn: 1,
            key: "codex",
            model: "m",
            secrets: &[],
        };
        let mut text = "kept thought".to_string();
        let error = sink
            .flush(false, "thread", &mut text)
            .expect_err("the store lock is poisoned");
        assert!(error.to_string().contains("store lock poisoned"), "{error}");
        assert_eq!(text, "kept thought");
        sink.flush(true, "thread", &mut text)
            .expect("late transfer does not need the store");
        assert!(text.is_empty());
        assert_eq!(
            late.lock().unwrap().as_slice(),
            ["kept thought".to_string()]
        );
    }

    #[test]
    fn reasoning_sink_redacts_a_secret_split_across_deltas() {
        use super::*;
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        let secrets = crate::redact::collect(["sk-test-example1234"]);
        let late = Arc::new(Mutex::new(Vec::new()));
        let sink = ReasoningSink {
            store: &store,
            late: &late,
            turn: 1,
            key: "codex",
            model: "m",
            secrets: &secrets,
        };
        // Two deltas "sk-test-" and "example1234" both pass per-event
        // redaction; the assembled buffer is what persistence must scrub.
        let mut text = "using sk-test-example1234 now".to_string();
        sink.flush(false, &thread.id, &mut text).unwrap();
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, "reasoning");
        assert_eq!(messages[0].text, "using [redacted] now");
        let mut late_text = "late sk-test-example1234".to_string();
        sink.flush(true, &thread.id, &mut late_text).unwrap();
        assert_eq!(
            late.lock().unwrap().as_slice(),
            ["late [redacted]".to_string()]
        );
    }

    #[tokio::test]
    async fn reasoning_flush_failure_reaches_the_turn_owner_and_keeps_the_buffer() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let db_path = home.path().join("store.sqlite");
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::open(&db_path).unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: repo.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        install_reasoning_write_trigger(&db_path);
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        let thread_id_for_turn = thread.id.clone();
        let store_for_turn = store.clone();
        let home_path = home.path().to_path_buf();
        let turn = tokio::spawn(async move {
            execute_turn_with_adapter(
                &store_for_turn,
                &home_path,
                &thread_id_for_turn,
                Box::new(WaitingReasoningAdapter {
                    release: release_receiver,
                }),
                &turn_sender,
            )
            .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let mut saw_text_delta = false;
        while tokio::time::Instant::now() < deadline {
            while let Ok((_, event)) = turn_receiver.try_recv() {
                if matches!(event, TurnEvent::TextDelta { .. }) {
                    saw_text_delta = true;
                    break;
                }
            }
            if saw_text_delta {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            saw_text_delta,
            "the forwarder never reached the first flush boundary"
        );
        drop_reasoning_write_trigger(&db_path);
        release_sender.send(()).unwrap();
        let error = turn
            .await
            .expect("turn task joins")
            .expect_err("a reasoning persistence error fails the turn");
        assert!(
            error.to_string().contains("reasoning write refused"),
            "{error}"
        );
        let record = store
            .lock()
            .unwrap()
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(record.phase, TurnPhase::Failed);
        assert!(
            record
                .error
                .as_deref()
                .is_some_and(|error| error.contains("reasoning write refused")),
            "{:?}",
            record.error
        );
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message.role == "reasoning" && message.text == "kept thought"),
            "the failed flush preserved its buffer until the terminal retry: {messages:?}"
        );
        assert!(
            !messages.iter().any(|message| message.role == "assistant"),
            "the failed turn stores no answer: {messages:?}"
        );
    }

    #[tokio::test]
    async fn late_reasoning_write_failure_records_the_checkpoint_and_settles_failed() {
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
        git(&["config", "user.email", "checkpoint@example.com"]);
        git(&["config", "user.name", "checkpoint"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("README.md"), "# repo\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);

        let db_path = home.path().join("store.sqlite");
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::open(&db_path).unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "t".into(),
                cwd: repo.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        install_reasoning_write_trigger(&db_path);
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let error = execute_turn_with_adapter(
            &store,
            home.path(),
            &thread.id,
            Box::new(LateReasoningEditAdapter),
            &turn_sender,
        )
        .await
        .expect_err("the late reasoning row is refused");
        assert!(
            error.to_string().contains("reasoning write refused"),
            "{error}"
        );
        let record = store
            .lock()
            .unwrap()
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(record.phase, TurnPhase::Failed);
        assert!(
            record
                .error
                .as_deref()
                .is_some_and(|error| error.contains("reasoning write refused")),
            "{:?}",
            record.error
        );
        let checkpoint = store.lock().unwrap().get_checkpoint(&thread.id, 1).unwrap();
        assert!(
            checkpoint.is_some(),
            "a late reasoning failure still records the turn's completed edits"
        );
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert!(
            messages.iter().any(|message| message.role == "tool"),
            "the tool rows persisted before the reasoning failure: {messages:?}"
        );
        assert!(
            !messages.iter().any(|message| message.role == "reasoning"),
            "{messages:?}"
        );
    }

    #[tokio::test]
    async fn a_provider_session_is_persisted_even_when_the_turn_fails() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Fail).await;
        assert!(result.is_err());
        let session = store
            .lock()
            .unwrap()
            .get_provider_session(&thread_id, ProviderId::Codex)
            .unwrap()
            .expect("session persisted before the failure");
        assert_eq!(session.native_session_id, "native-fail");
    }

    #[tokio::test]
    async fn an_interrupted_turn_is_recorded_as_interrupted() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Interrupt).await;
        let error = result.expect_err("interrupted turn");
        assert_eq!(error.to_string(), "stopped by user");
        let turn = store
            .lock()
            .unwrap()
            .get_turn_record(&thread_id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(turn.phase, TurnPhase::Interrupted);
        assert_eq!(turn.error.as_deref(), Some("stopped by user"));
    }

    #[tokio::test]
    async fn a_failed_turn_keeps_its_checkpoint() {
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
        git(&["config", "user.email", "checkpoint@example.com"]);
        git(&["config", "user.name", "checkpoint"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("README.md"), "# repo\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);

        let (store, thread_id, result) =
            run_scripted_turn_in(AdapterMode::FailAfterEdit, repo.path()).await;
        assert!(result.is_err(), "the scripted provider fails");
        let checkpoint = store
            .lock()
            .unwrap()
            .get_checkpoint(&thread_id, 1)
            .unwrap()
            .expect("a failed turn keeps the files it left behind");
        assert!(
            checkpoint.git_ref.contains("checkpoints"),
            "{}",
            checkpoint.git_ref
        );
        let diff = store
            .lock()
            .unwrap()
            .list_messages(&thread_id)
            .unwrap()
            .into_iter()
            .find(|message| message.role == "diff")
            .map(|message| message.text)
            .unwrap_or_default();
        assert!(diff.contains("partial.txt"), "{diff}");
    }

    async fn checkpoint_phase_shows_the_turn_still_open(mode: AdapterMode, expected: TurnPhase) {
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
        git(&["config", "user.email", "checkpoint@example.com"]);
        git(&["config", "user.name", "checkpoint"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path().join("README.md"), "# repo\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);

        let home = tempfile::tempdir().unwrap();
        let db_path = home.path().join("baton.sqlite");
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::open(&db_path).unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "checkpoint ordering".into(),
                cwd: repo.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m".into()),
            })
            .unwrap();
        {
            let db = rusqlite::Connection::open(&db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE phase_at_diff (phase TEXT);
                 CREATE TRIGGER capture_phase_before_diff BEFORE INSERT ON messages
                 WHEN NEW.role = 'diff'
                 BEGIN
                   INSERT INTO phase_at_diff (phase)
                   SELECT phase FROM turns WHERE thread_id = NEW.thread_id AND turn = NEW.turn;
                 END;",
            )
            .unwrap();
        }

        let adapters: Vec<SharedAdapter> = vec![Arc::new(tokio::sync::Mutex::new(Box::new(
            ScriptAdapter { mode },
        )
            as Box<dyn BatonAdapter>))];
        let adapter_indices =
            HashMap::from([(crate::types::ProviderKey::from(ProviderId::Codex), 0)]);
        let provider_claims: ProviderClaims = Arc::new(Mutex::new(HashMap::new()));
        let (_cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        let (engine_sender, _engine_receiver) = std::sync::mpsc::channel();
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let result = execute_turn(ExecuteTurn {
            store: &store,
            home: home.path(),
            adapters: &adapters,
            adapter_indices: &adapter_indices,
            provider_claims: &provider_claims,
            cancel_receiver,
            thread_id: &thread.id,
            text: "hello",
            display_text: None,
            permission_mode: PermissionMode::Default,
            skip_handoff: false,
            handoff_declined: false,
            expected_provider: None,
            allow_prompt_suggestions: true,
            drain_queued: false,
            engine_event_sender: &engine_sender,
            turn_event_sender: &turn_sender,
            wake: false,
            wake_sender: None,
            drain_id: None,
        })
        .await;
        assert!(result.is_err(), "the scripted turn ends in error");

        let db = rusqlite::Connection::open(&db_path).unwrap();
        let phases: Vec<String> = db
            .prepare("SELECT phase FROM phase_at_diff ORDER BY rowid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            phases,
            vec!["running".to_string()],
            "the thread stays deletable only after its checkpoint lands"
        );
        let record = store
            .lock()
            .unwrap()
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(record.phase, expected);
    }

    #[tokio::test]
    async fn a_failed_turn_records_its_checkpoint_before_settling() {
        checkpoint_phase_shows_the_turn_still_open(AdapterMode::FailAfterEdit, TurnPhase::Failed)
            .await;
    }

    #[tokio::test]
    async fn an_interrupted_turn_records_its_checkpoint_before_settling() {
        checkpoint_phase_shows_the_turn_still_open(
            AdapterMode::InterruptAfterEdit,
            TurnPhase::Interrupted,
        )
        .await;
    }

    #[test]
    fn a_harness_patch_is_the_diff_when_the_checkout_has_none() {
        let store: SharedStore =
            std::sync::Arc::new(std::sync::Mutex::new(BatonStore::memory().unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "patch".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let outside = tempfile::tempdir().unwrap();
        record_turn_checkpoint(
            &store,
            &thread.id,
            1,
            &TurnCheckpoint {
                cwd: outside.path().to_str().unwrap(),
                start_clean: false,
                start_head: None,
                start_reference: None,
                harness_diff: Some("diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-old\n+new\n"),
            },
        )
        .unwrap();
        let messages = store.lock().unwrap().list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, "diff");
        assert!(
            messages[0].text.contains("@@ -1 +1 @@"),
            "{}",
            messages[0].text
        );
    }

    #[test]
    fn a_fallback_patch_cannot_evict_a_primary_patch_from_the_capped_diff() {
        let primary: String = (0..400).map(|i| format!("+line {i}\n")).collect();
        let mut primary_slot = None;
        append_harness_diff(&mut primary_slot, &primary);
        let mut fallback_slot = None;
        append_harness_diff(&mut fallback_slot, "diff --git a/b.rs b/b.rs\n+y\n");
        let combined = combine_harness_diffs(primary_slot, fallback_slot).unwrap();
        let capped = cap_diff(&combined);
        assert!(capped.contains("+line 0"), "{capped}");
        assert!(capped.contains("[...diff truncated]"));
        assert!(
            !capped.contains("b.rs"),
            "the fallback follows the 400-line budget: {capped}"
        );
        assert_eq!(
            combine_harness_diffs(None, Some("only".into())).as_deref(),
            Some("only")
        );
    }

    #[test]
    fn a_refused_harness_diff_fails_the_checkpoint() {
        let home = tempfile::tempdir().unwrap();
        let db = home.path().join("baton.sqlite");
        let store: SharedStore =
            std::sync::Arc::new(std::sync::Mutex::new(BatonStore::open(&db).unwrap()));
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "refused".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        {
            let db = rusqlite::Connection::open(&db).unwrap();
            db.execute_batch(
                "CREATE TRIGGER refuse_diff BEFORE INSERT ON messages WHEN NEW.role = 'diff' BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();
        }
        let outside = tempfile::tempdir().unwrap();
        let error = record_turn_checkpoint(
            &store,
            &thread.id,
            1,
            &TurnCheckpoint {
                cwd: outside.path().to_str().unwrap(),
                start_clean: false,
                start_head: None,
                start_reference: None,
                harness_diff: Some("diff --git a/a.rs b/a.rs\n"),
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("refused"), "{error}");
    }

    #[tokio::test]
    async fn a_failed_turn_is_recorded() {
        let (store, thread_id, result) = run_scripted_turn(AdapterMode::Fail).await;
        let error = result.expect_err("turn fails");
        assert_eq!(error.to_string(), "provider died");
        let turn = store
            .lock()
            .unwrap()
            .get_turn_record(&thread_id, 1)
            .unwrap()
            .expect("turn record");
        assert_eq!(turn.phase, TurnPhase::Failed);
        assert_eq!(turn.error.as_deref(), Some("provider died"));
    }

    #[test]
    fn tool_events_pair_into_ordered_records() {
        let mut records = Vec::new();
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("c1".into()),
                tool: "shell".into(),
                detail: Some("cargo test".into()),
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("c2".into()),
                tool: "edit".into(),
                detail: Some("src/lib.rs".into()),
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolCompleted {
                id: Some("c1".into()),
                tool: "shell".into(),
                detail: Some("cargo test".into()),
                exit_code: Some(101),
                declined: false,
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolCompleted {
                id: Some("c2".into()),
                tool: "edit".into(),
                detail: Some("src/lib.rs".into()),
                exit_code: None,
                declined: false,
            },
        );
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].label, "shell cargo test");
        assert_eq!(
            records[0].outcome,
            ToolOutcome::Failed,
            "non-zero exit marks the record failed"
        );
        assert_eq!(records[1].label, "edit src/lib.rs");
        assert_eq!(records[1].outcome, ToolOutcome::Done);

        // a declined call settles without an exit code and is not a failure
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("c4".into()),
                tool: "shell".into(),
                detail: Some("rm -rf build".into()),
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolCompleted {
                id: Some("c4".into()),
                tool: "shell".into(),
                detail: Some("rm -rf build".into()),
                exit_code: None,
                declined: true,
            },
        );
        assert_eq!(records.len(), 3);
        assert_eq!(records[2].label, "shell rm -rf build");
        assert_eq!(records[2].outcome, ToolOutcome::Declined);

        // a completion with no running match becomes its own record
        record_tool_event(
            &mut records,
            &TurnEvent::ToolCompleted {
                id: Some("c3".into()),
                tool: "shell".into(),
                detail: Some("ls".into()),
                exit_code: Some(0),
                declined: false,
            },
        );
        {
            let mut records = vec![ToolRecord {
                id: None,
                label: "shell cargo test".into(),
                outcome: ToolOutcome::Running,
            }];
            record_tool_event(
                &mut records,
                &TurnEvent::ToolCompleted {
                    id: None,
                    tool: "shell".into(),
                    detail: Some("cargo test | error: boom".into()),
                    exit_code: Some(1),
                    declined: false,
                },
            );
            assert_eq!(records.len(), 1, "one started row settles in place");
            assert_eq!(records[0].label, "shell cargo test | error: boom");
            assert_eq!(records[0].outcome, ToolOutcome::Failed);
        }
        assert_eq!(records.len(), 4);
        assert_eq!(records[3].label, "shell ls");
        assert_eq!(records[3].outcome, ToolOutcome::Done);
    }

    #[test]
    fn subagent_events_pair_into_records() {
        let mut records = Vec::new();
        record_subagent_event(
            &mut records,
            &TurnEvent::SubagentStarted {
                id: Some("s1".into()),
                name: "Explore".into(),
                detail: Some("parser".into()),
                effort: None,
            },
        );
        record_subagent_event(
            &mut records,
            &TurnEvent::SubagentStarted {
                id: Some("s1".into()),
                name: "Explore".into(),
                detail: Some("parser".into()),
                effort: Some("medium".into()),
            },
        );
        assert_eq!(records.len(), 1, "a repeated start updates the same child");
        assert_eq!(records[0].status, "running");
        assert_eq!(records[0].effort.as_deref(), Some("medium"));
        assert!(records[0].finished_at.is_none());
        record_subagent_event(
            &mut records,
            &TurnEvent::SubagentFinished {
                id: Some("s1".into()),
                name: "Explore".into(),
                status: "done".into(),
                detail: Some("found the parser".into()),
                effort: Some("persistent".into()),
            },
        );
        assert_eq!(records[0].status, "done");
        assert_eq!(records[0].detail.as_deref(), Some("found the parser"));
        assert_eq!(
            records[0].effort.as_deref(),
            Some("persistent"),
            "a completion effort replaces the start value"
        );
        assert!(records[0].finished_at.is_some());

        record_subagent_event(
            &mut records,
            &TurnEvent::SubagentFinished {
                id: None,
                name: "review".into(),
                status: "interrupted".into(),
                detail: None,
                effort: None,
            },
        );
        assert_eq!(
            records.len(),
            2,
            "a finish without a start becomes its own record"
        );
        assert_eq!(records[1].status, "interrupted");
        assert!(records[1].finished_at.is_some());
    }

    #[test]
    fn repeated_tool_started_updates_the_same_call_id() {
        let mut records = Vec::new();
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("call-1".into()),
                tool: "read".into(),
                detail: None,
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("call-1".into()),
                tool: "read".into(),
                detail: Some("/work".into()),
            },
        );
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].label, "read /work");
    }

    #[test]
    fn identical_tool_labels_pair_by_call_id() {
        let mut records = Vec::new();
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("call-1".into()),
                tool: "shell".into(),
                detail: Some("ls".into()),
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolStarted {
                id: Some("call-2".into()),
                tool: "shell".into(),
                detail: Some("ls".into()),
            },
        );
        record_tool_event(
            &mut records,
            &TurnEvent::ToolCompleted {
                id: Some("call-2".into()),
                tool: "shell".into(),
                detail: Some("ls".into()),
                exit_code: Some(1),
                declined: false,
            },
        );

        assert_eq!(
            records[0].outcome,
            ToolOutcome::Running,
            "the first call is still running"
        );
        assert_eq!(
            records[1].outcome,
            ToolOutcome::Failed,
            "the second call settled by id"
        );
    }

    #[test]
    fn tool_records_persist_as_transcript_messages() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let records = vec![
            ToolRecord {
                id: None,
                label: "shell cargo test".into(),
                outcome: ToolOutcome::Failed,
            },
            ToolRecord {
                id: None,
                label: "edit src/lib.rs".into(),
                outcome: ToolOutcome::Done,
            },
            ToolRecord {
                id: None,
                label: "shell rm -rf build".into(),
                outcome: ToolOutcome::Declined,
            },
        ];
        persist_tool_records(
            &store,
            &thread.id,
            1,
            crate::types::ProviderKey::from(ProviderId::Codex),
            &records,
        )
        .unwrap();
        store
            .add_message(&thread.id, 1, "assistant", Some("codex"), None, "done")
            .unwrap();

        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0].role, "tool");
        assert_eq!(messages[0].text, "✗ shell cargo test");
        assert_eq!(messages[1].text, "✓ edit src/lib.rs");
        assert_eq!(messages[2].text, "⊘ shell rm -rf build");
        assert_eq!(
            messages[3].role, "assistant",
            "tool history lands before the reply"
        );
    }

    #[test]
    fn an_unfinished_tool_persists_as_a_stopped_row() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "t".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let records = vec![
            ToolRecord {
                id: None,
                label: "bash sleep 99".into(),
                outcome: ToolOutcome::Running,
            },
            ToolRecord {
                id: None,
                label: "edit src/lib.rs".into(),
                outcome: ToolOutcome::Done,
            },
        ];

        persist_tool_records(
            &store,
            &thread.id,
            1,
            crate::types::ProviderKey::from(ProviderId::Codex),
            &records,
        )
        .unwrap();

        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages[0].text, "■ bash sleep 99 (stopped)");
        assert_eq!(messages[1].text, "✓ edit src/lib.rs");
    }

    fn memory_policy(
        root: &std::path::Path,
        value: bool,
        locked: bool,
    ) -> crate::policy::LoadedPolicy {
        let path = root.join(format!("memory-policy-{value}-{locked}.json"));
        let policy = serde_json::json!({
            "schemaVersion": 1,
            "organization": "Example Corp",
            "settings": {"autoMemory": {"value": value, "locked": locked}},
            "limits": {}
        });
        std::fs::write(&path, policy.to_string()).unwrap();
        crate::policy::load_from(&path).unwrap()
    }

    #[test]
    fn a_locked_auto_memory_policy_controls_the_claude_turn_environment() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = crate::memory_files::MemoryEnvironment::for_test(
            root.path().join("claude"),
            root.path().join("codex"),
            root.path().to_path_buf(),
        );

        assert_eq!(
            auto_memory_policy_env(
                Some(&memory_policy(root.path(), false, true)),
                &project,
                &env
            ),
            Some(("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"))
        );
        assert_eq!(
            auto_memory_policy_env(
                Some(&memory_policy(root.path(), true, true)),
                &project,
                &env
            ),
            Some(("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "0"))
        );
    }

    #[test]
    fn an_unlocked_auto_memory_default_yields_to_a_user_setting() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let claude = root.path().join("claude");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&claude).unwrap();
        let env = crate::memory_files::MemoryEnvironment::for_test(
            claude.clone(),
            root.path().join("codex"),
            root.path().to_path_buf(),
        );
        let policy = memory_policy(root.path(), false, false);

        assert_eq!(
            auto_memory_policy_env(Some(&policy), &project, &env),
            Some(("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"))
        );

        std::fs::write(
            claude.join("settings.json"),
            r#"{"autoMemoryEnabled":true}"#,
        )
        .unwrap();
        assert_eq!(auto_memory_policy_env(Some(&policy), &project, &env), None);
    }

    #[test]
    fn an_unlocked_auto_memory_default_does_not_guess_over_malformed_settings() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let claude = root.path().join("claude");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(claude.join("settings.json"), "{").unwrap();
        let env = crate::memory_files::MemoryEnvironment::for_test(
            claude,
            root.path().join("codex"),
            root.path().to_path_buf(),
        );

        assert_eq!(
            auto_memory_policy_env(
                Some(&memory_policy(root.path(), false, false)),
                &project,
                &env
            ),
            None
        );
    }

    #[cfg(unix)]
    fn trust_setup(store: &BatonStore, source_root: &std::path::Path) {
        let setup = crate::project_config::read(source_root).unwrap();
        let root = std::fs::canonicalize(source_root)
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

    #[cfg(unix)]
    async fn prepare_pending_setup(
        command: &str,
    ) -> (
        tempfile::TempDir,
        tempfile::TempDir,
        tempfile::TempDir,
        SharedStore,
    ) {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join(crate::project_config::CONFIG_FILE),
            format!(r#"{{"worktree":{{"setup":[{command:?}]}}}}"#),
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        trust_setup(&store, source.path());
        let store: SharedStore = Arc::new(Mutex::new(store));
        assert!(
            crate::project_setup::mark_pending(home.path(), source.path(), worktree.path())
                .is_none()
        );
        (home, source, worktree, store)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pending_worktree_setup_runs_before_the_turn_and_clears() {
        let (home, source, worktree, store) =
            prepare_pending_setup("printf retried > setup.txt").await;
        let (cancel_sender, mut cancel_receiver) = tokio::sync::watch::channel(false);
        let (turn_sender, turn_receiver) = std::sync::mpsc::channel();
        let result = retry_pending_worktree_setup(
            &store,
            home.path(),
            worktree.path(),
            "thread",
            &mut cancel_receiver,
            &turn_sender,
        )
        .await;
        drop(cancel_sender);
        result.expect("the pending setup succeeds");
        assert_eq!(
            std::fs::read_to_string(worktree.path().join("setup.txt")).unwrap(),
            "retried"
        );
        assert!(
            crate::project_setup::pending_setup(home.path(), worktree.path())
                .unwrap()
                .is_none(),
            "the marker clears only after setup completes"
        );
        let events: Vec<(String, TurnEvent)> = turn_receiver.try_iter().collect();
        assert!(events.iter().any(|(thread, event)| {
            thread == "thread"
                && matches!(event, TurnEvent::Notice { text } if text.contains("setup is pending"))
        }));
        drop(source);
    }

    #[cfg(unix)]
    fn trust_turn_hooks(store: &BatonStore, project: &std::path::Path) {
        let hooks = crate::project_config::read_turn_hooks(project)
            .unwrap()
            .expect("turn hooks");
        let root = std::fs::canonicalize(project)
            .unwrap()
            .to_string_lossy()
            .to_string();
        let event = crate::audit::event(
            crate::audit::LOCAL_CLI_ACTOR,
            "test",
            Some(&root),
            None,
            crate::audit::AuditAction::ProjectTrust,
            &serde_json::json!({ "config_sha256": hooks.sha256 }),
        )
        .unwrap();
        store
            .set_project_trust(&root, Some(&hooks.sha256), &crate::store::now_iso(), &event)
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn turn_hooks_run_before_and_after_in_the_checkout() {
        let _home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(crate::project_config::CONFIG_FILE),
            r#"{"turn":{"before":["printf before > before.txt"],"after":["printf after > after.txt"]}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        trust_turn_hooks(&store, project.path());
        let store: SharedStore = Arc::new(Mutex::new(store));
        let (_sender, mut receiver) = tokio::sync::watch::channel(false);
        let (_events, _event_receiver) = std::sync::mpsc::channel::<EngineEvent>();
        let (turn_events, turn_event_receiver) = std::sync::mpsc::channel();
        run_turn_hooks(
            &store,
            project.path(),
            None,
            "thread",
            TurnHookPhase::Before,
            &mut receiver,
            &turn_events,
        )
        .await
        .expect("before hook");
        assert_eq!(
            std::fs::read_to_string(project.path().join("before.txt")).unwrap(),
            "before"
        );
        let tui_sent: Vec<(String, TurnEvent)> = turn_event_receiver.try_iter().collect();
        assert!(
            tui_sent.iter().any(|(thread, event)| {
                thread == "thread"
                    && matches!(event, TurnEvent::Notice { text } if text.contains("running turn.before"))
            }),
            "{tui_sent:?}"
        );
        run_turn_hooks(
            &store,
            project.path(),
            None,
            "thread",
            TurnHookPhase::After,
            &mut receiver,
            &turn_events,
        )
        .await
        .expect("after hook");
        assert_eq!(
            std::fs::read_to_string(project.path().join("after.txt")).unwrap(),
            "after"
        );
    }

    #[tokio::test]
    async fn a_long_hook_reports_its_elapsed_time() {
        let task = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            7
        });
        let mut notices = Vec::new();
        let value = await_hook(
            task,
            TurnHookPhase::Before,
            std::time::Duration::from_millis(5),
            std::time::Duration::from_millis(15),
            |elapsed| notices.push(elapsed),
        )
        .await
        .expect("hook task");
        assert_eq!(value, 7);
        assert!(notices.len() >= 2, "{notices:?}");
        assert!(
            notices.windows(2).all(|pair| pair[1] >= pair[0]),
            "{notices:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_untrusted_turn_hook_is_skipped_and_named() {
        let _home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(crate::project_config::CONFIG_FILE),
            r#"{"turn":{"before":["printf nope > before.txt"]}}"#,
        )
        .unwrap();
        let store: SharedStore = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let (_sender, mut receiver) = tokio::sync::watch::channel(false);
        let (_events, _event_receiver) = std::sync::mpsc::channel::<EngineEvent>();
        let (turn_events, turn_event_receiver) = std::sync::mpsc::channel();
        run_turn_hooks(
            &store,
            project.path(),
            None,
            "thread",
            TurnHookPhase::Before,
            &mut receiver,
            &turn_events,
        )
        .await
        .expect("untrusted hooks are skipped");
        assert!(!project.path().join("before.txt").exists());
        let tui_sent: Vec<(String, TurnEvent)> = turn_event_receiver.try_iter().collect();
        assert!(
            tui_sent.iter().any(|(thread, event)| {
                thread == "thread"
                    && matches!(event, TurnEvent::Notice { text } if text.contains("not trusted"))
            }),
            "{tui_sent:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_before_hook_refuses_the_turn() {
        let _home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(crate::project_config::CONFIG_FILE),
            r#"{"turn":{"before":["exit 7"]}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        trust_turn_hooks(&store, project.path());
        let store: SharedStore = Arc::new(Mutex::new(store));
        let (_sender, mut receiver) = tokio::sync::watch::channel(false);
        let (_events, _event_receiver) = std::sync::mpsc::channel::<EngineEvent>();
        let (turn_events, _turn_event_receiver) = std::sync::mpsc::channel();
        let error = run_turn_hooks(
            &store,
            project.path(),
            None,
            "thread",
            TurnHookPhase::Before,
            &mut receiver,
            &turn_events,
        )
        .await
        .expect_err("a failed before hook refuses the turn");
        assert!(
            error.to_string().contains("turn.before failed"),
            "{error:#}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_pending_worktree_setup_keeps_the_marker_for_the_next_turn() {
        let (home, source, worktree, store) = prepare_pending_setup("exit 7").await;
        let (_cancel_sender, mut cancel_receiver) = tokio::sync::watch::channel(false);
        let (turn_sender, _turn_receiver) = std::sync::mpsc::channel();
        let error = retry_pending_worktree_setup(
            &store,
            home.path(),
            worktree.path(),
            "thread",
            &mut cancel_receiver,
            &turn_sender,
        )
        .await
        .expect_err("a failed setup refuses the turn");
        assert!(error.to_string().contains("failed"), "{error:#}");
        assert!(
            crate::project_setup::pending_setup(home.path(), worktree.path())
                .unwrap()
                .is_some(),
            "the marker survives the failed setup"
        );
        drop(source);
    }
}
